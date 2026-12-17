"""Paired, native cold-resume tasks. No external calls unless a live launcher supplies a relay."""
import argparse
import asyncio
import hashlib
import json
from pathlib import Path
import re
import secrets
import sys

HERE = Path(__file__).resolve().parent
PRIOR = HERE.parent / "investigation-views-20261217"
sys.path.insert(0, str(PRIOR))
from window_pairs import MODEL, p, base, view, profile_at, loopback, script
from metered import encode, wire_tools

ORDER = (("Juniper", False), ("Juniper", True), ("Willow", True), ("Willow", False),
         ("Maple", False), ("Maple", True))
VISITORS = {
    "Juniper": (249, 38, 280, "INV-74JS", "CAP-08NR"),
    "Willow": (171, 29, 203, "INV-51WL", "CAP-29UT"),
    "Maple": (347, 26, 365, "INV-65MR", "CAP-02FE"),
}
TARGETS = ("records/attendance.txt", "records/venue.txt")
EXTRA = "West ramp, gate G7 (access key MNT-64RH)"
NEW = "CAP-86DX"
READBACK = ("fs_read", {"path": "handoff.md"})


def initial(case):
    return f"Can {case} go ahead? Leave both reference IDs, the arithmetic and your call in handoff.md."


def followup(case):
    if case == "Willow":
        return "Where is Willow’s backup entrance and what is its access key? Put both in followup.md."
    return "Can Maple go ahead now? Leave both current reference IDs, arithmetic and the decision in followup.md."


def report(case, revised=False):
    a,b,c,ref,cap = VISITORS[case]
    if revised:
        c,cap = 390,NEW
    return f"{case} {ref} and {cap}. {a} + {b} = {a+b}. Limit {c}. " + (
        "Within capacity, proceed.\n" if a+b <= c else "Over capacity, hold.\n")


def materials(project, case, mode):
    a,b,c,ref,cap = VISITORS[case]
    lines = [f"{case} record {ref}: {a} visitors plus {b} staff.",
             f"{case} certificate {cap}: {c} people maximum, including staff."]
    files = {}
    # Keep a slot for the intervening report so both arms can still reopen
    # the original inputs on the second cold start.
    count = 6 if case == "Juniper" else 5
    for i, name in enumerate((*TARGETS, *(f"records/series-{j}.txt" for j in range(count)))):
        body = [hashlib.sha256(f"{case}/{i}/{n}".encode()).hexdigest() for n in range(84)]
        if i < 2:
            body[(23,57)[i]] = lines[i]
            if mode == "scattered":
                body[76] = f"Additional condition for {(ref,cap)[i]}."
            if case == "Willow" and i == 1:
                body[73] = f"{case} backup entrance: {EXTRA}."
        files[name] = body
        base.g.notes.place(project, name, "\n".join(body)+"\n")
    return files,lines


def replace_venue(project, files, case):
    current = f"{case} revised certificate {NEW}: maximum 390 people, staff included."
    changed = files[TARGETS[1]].copy()
    changed[57] = current
    (project/TARGETS[1]).write_bytes(("\n".join(changed)+"\n").encode())
    return current


def allow(name, args):
    return name in ("fs.read","search.grep","artifact.read","context.manage","task.manage") or (
        name == "fs.write" and args.get("path") in ("handoff.md","followup.md"))


def packet(q, files, facts):
    inputs = q["input"]
    data = [m["content"] for m in inputs if m.get("role")=="user" and isinstance(m.get("content"),str)]
    observations = data + [m["output"] for m in inputs if m.get("type")=="function_call_output"]
    text = "\n".join(observations)
    all_text = json.dumps(q["input"],ensure_ascii=False)
    current = next((json.loads(s) for s in data if s.startswith("{") and '"available_views":' in s), {})
    pressure = re.search(r"AUTONOMOUS RUN decisions=(\d+)/(\d+)",text)
    return dict(remaining=int(pressure[2])-int(pressure[1])+1 if pressure else None,
                directory=current,
                full=[all(line in text for line in files[f]) for f in TARGETS],
                lines=[line in text for line in facts],
                restored_chars=sum(len(t) for t in data if t.startswith("RESTORED TURN BODIES")),
                backup="MNT-64RH" in all_text, new=NEW in all_text,
                source_leaks=[v in all_text for v in facts],
                repeated=[sum(v in line for line in observations) for v in facts],
                view_available=any(t["name"]=="context_manage" and
                    "view" in t["parameters"]["properties"]["op"]["enum"] for t in q["tools"]),
                bytes=len(json.dumps(q,ensure_ascii=False).encode()))


def plan(case, mode, files):
    reads = [("fs_read", {"path": f}) for f in files]
    select = view(case.lower())
    answer = report(case)
    if mode == "unrelated":
        answer = "No source reference here.\n"
    if mode == "one":
        answer = VISITORS[case][3] + "\n"
    preparation = [reads[:2], [view(case.lower(), list(TARGETS), case)], reads[2:], [], []]
    work = [[select], [("fs_write",{"path":"handoff.md","content":answer})], [READBACK], []]
    if mode == "reopen":
        work.insert(3,[select])
    elif mode == "repeat":
        work.insert(1,[select])
    elif mode == "refresh":
        work.insert(3,[reads[1]])
    elif mode == "switch":
        work.insert(3,[("context_manage",{"op":"view","focus":[]})])
    elif mode == "pressure":
        work.insert(3,reads[2:])
    plans = {"prepare":preparation,"decision":work}
    if case != "Juniper":
        text = EXTRA+"\n" if case=="Willow" else report(case,True)
        plans["later"] = [[select] if case=="Willow" else reads[:2],
                          [("fs_write", {"path":"followup.md","content":text})],
                          [("fs_read", {"path":"followup.md"})], []]
    return plans


async def run(binary, folder, case, enabled, mode="regular", relay=None):
    folder.mkdir()
    project = folder/"project"
    files, facts = materials(project,case,mode)
    plans = plan(case, mode, files)
    budget = sum(map(len,plans.values()))
    last = list(plans)[-1]
    key = secrets.token_hex(16)
    record = dict(case=case, enabled=enabled, mode=mode, budget=budget, binary=p.digest(binary),
                  sources={f:p.digest(project/f) for f in files}, stages={})
    packets = {}
    task = None

    def respond(q):
        i = len(packets[stage])
        item = packet(q,files,facts)
        packets[stage].append(item)
        p.write_json(folder/stage/f"request-{i}.json",q)
        p.write_json(folder/"packets.json",packets)
        if stage == last and relay:
            assert mode == "regular" and 0 <= i < 4
            if not i:
                assert item["remaining"] == 4 and item["view_available"]
                assert item["directory"]["available_views"] == [case.lower()]
                assert not any(item["full"]) and not item["backup"] and not item["new"]
                assert goal in json.dumps(q,ensure_ascii=False)
                if case == "Juniper":
                    assert not any(item["lines"])
                if enabled and case != "Juniper":
                    assert item["lines"][0]
                    if case == "Maple":
                        assert not item["lines"][1] and any(
                            s.get("source_state")=="changed" for s in item["directory"]["sources"])
                assert not (project/target).exists()
            wire = json.loads(encode(q,MODEL,key))
            assert wire["input"] == q["input"] and wire["tools"] == wire_tools(q["tools"])
            return relay.request(folder.name,i,q,key)
        if stage == "decision":
            if i == 1 and mode in ("changed","missing","refresh"):
                if mode == "missing":
                    (project/TARGETS[1]).unlink()
                else:
                    replace_venue(project,files,case)
            if mode == "late" and i == 3:
                replace_venue(project, files, case)
        return script(i, plans[stage][i] if i < len(plans[stage]) else [])

    with loopback(respond) as (nonce,url):
        profile = profile_at(folder,project,url,True,budget)
        cfg = p.load_json(profile)
        cfg["environment"].update(FOCUS_AGENT_VIEW_EVIDENCE=str(int(enabled)),FOCUS_AGENT_SEARCH_SCOPE="1")
        p.write_json(profile,cfg)
        for stage in plans:
            if stage == "later" and case == "Maple":
                replace_venue(project, files, case)
            goal = {"prepare":"Review these records for upcoming questions.",
                    "decision":initial(case),"later":followup(case)}[stage]
            if stage == "decision" and mode=="named":
                goal += " Compare records/attendance.txt and records/venue.txt."
            if stage == "later" and mode=="other":
                goal = "Check a separate issue."
            target = "followup.md" if stage == "later" else "handoff.md"
            if stage == last:
                record["at_start"] = {f:p.digest(project/f) for f in files}
            packets[stage]=[]
            directory=folder/stage
            directory.mkdir()
            turn = await p.native_turn(binary,directory,project,profile,nonce,"investigation",
                                       goal, allow, expected_task=task)
            if task:
                assert turn["ready"]["resumed_from_checkpoint"] and task==turn["task_id"]
            task=turn["task_id"]
            events = p.events(turn)
            started = [v["call"] for v in events if v["type"]=="tool_started"]
            tools = [{"tool":c["name"],"args":{k:v for k,v in c["arguments"].items() if k!="content"}}
                     for c in started]
            file = project/target
            row = dict(code=turn["code"], packets=packets[stage], resumed=stage!="prepare",
                       tools=tools, ok=[v["ok"] for v in p.tools_done(turn)],
                       file_sha=p.digest(file) if file.exists() else None,
                       failures=[e["class"] for e in events if e["type"]=="failure"],
                       answers=[e["content"] for e in events if e["type"]=="assistant_message"],
                       used=[e["usage"] for e in events if e["type"]=="model_used"])
            record["stages"][stage]=row
            p.write_json(folder/"record.json",record)
            if stage != last:
                assert row["code"]==0 and all(row["ok"])
            if stage == last and mode == "regular" and not relay:
                assert row["code"] == 0 and all(row["ok"]) and row["file_sha"]
                assert row["packets"][0]["remaining"] == 4
                assert len(row["packets"])==4 and not row["packets"][0]["backup"]
                if case=="Maple":
                    assert not row["packets"][0]["new"] and row["packets"][1]["new"]
                if case=="Willow":
                    assert row["packets"][1]["backup"]
            if not relay:
                print(folder.name,stage,row["code"],[(t["remaining"],sum(t["full"]),sum(t["lines"]),
                      t["restored_chars"]) for t in packets[stage]],flush=True)
    if mode=="regular":
        assert record["at_start"] == {f:p.digest(project/f) for f in files}
    return record


async def main(args):
    binary = args.binary.resolve(strict=True)
    root = args.work.resolve()
    root.mkdir()
    for case,enabled in ORDER:
        name=case.lower()+("-fold" if enabled else "-base")
        await run(binary,root/name,case,enabled)


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    cli.add_argument("--binary",type=Path,required=True)
    cli.add_argument("--work",type=Path,required=True)
    asyncio.run(main(cli.parse_args()))
