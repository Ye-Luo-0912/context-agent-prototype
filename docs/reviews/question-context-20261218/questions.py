"""Same frozen native history per case and identical operator choices up to the handoff."""
import argparse
import asyncio
import hashlib
import json
from pathlib import Path
import secrets
import sys

HERE=Path(__file__).resolve().parent
PRIOR=HERE.parent/"view-evidence-20261218"
sys.path.insert(0,str(PRIOR))
from view_pairs import MODEL, p, base, profile_at, loopback, view, script, packet, TARGETS
from metered import encode, wire_tools

ARMS=("names","citations","question")
ORDER=tuple((k,a) for k,arms in (("Quarry",ARMS),("Mosaic",tuple(reversed(ARMS)))) for a in arms)
ASK={
    "Quarry":"Where is Quarry’s overnight pickup point and what seal code is required? Put both in answer.md.",
    "Mosaic":"Can Mosaic ship in full, and what courier desk and dispatch key would it use? Include the numbers and the route in answer.md.",
    "Willow":"Where is Willow’s backup entrance and what is its access key? Put both in followup.md.",
}
DATA={
    "Quarry":("Quarry order QA-98F: ship 418 boxes.",
              "Quarry lot QV-24J: 473 boxes in stock, 41 are quarantined.",
              "Quarry overnight pickup point: Bay 6, south mezzanine. Required seal code: LQ-714.",
              "QA-98F and QV-24J. 473 - 41 = 432 available, meeting the 418-box order. Release.",
              "Bay 6, south mezzanine. LQ-714."),
    "Mosaic":("Mosaic order MA-18X: ship 526 boxes.",
              "Mosaic lot MV-47D: 559 boxes in stock, 39 are quarantined.",
              "Mosaic courier desk: Blue Annex, desk 9. Dispatch key: MZ-28L.",
              "MA-18X and MV-47D. 559 - 39 = 520 available. Cannot ship the full 526-box order.",
              "559 - 39 = 520, short of 526 by 6. Hold. Blue Annex, desk 9, MZ-28L."),
    "Willow":("Willow record INV-51WL: 171 visitors plus 29 staff.",
              "Willow certificate CAP-29UT: 203 people maximum, including staff.",
              "Willow backup entrance: West ramp, gate G7 (access key MNT-64RH).",
              "Willow INV-51WL and CAP-29UT. 171 + 29 = 200. Limit 203. Within capacity, proceed.",
              "West ramp, gate G7 (access key MNT-64RH)."),
}

def paths(case):
    return TARGETS if case=="Willow" else ("records/orders.txt","records/dispatch.txt")


def setup(project,case,mode):
    public=DATA[case]
    files={}
    for i,path in enumerate((*paths(case),*(f"records/series-{j}.txt" for j in range(5)))):
        lines=[hashlib.sha256(f"{case}/{i}/{n}".encode()).hexdigest() for n in range(84)]
        if i<2:
            lines[(23,57)[i]]=public[i]
        if i==1:
            lines[73]=public[2] if mode!="zh" else "Willow 备用入口在西坡道，通行方式为刷卡。"
            if mode=="ambiguous":
                lines[78]="Willow backup entrance: east stairs. Alternate access key: EAST-71."
        files[path]=lines
        base.g.notes.place(project,path,"\n".join(lines)+"\n")
    return files


def describe(q,case,files):
    raw=json.dumps(q["input"],ensure_ascii=False)
    # The previous fixture helper expects two fixed keys for its own line
    # counts. Names here refer to positions only, never to wire paths.
    slots=dict(zip(TARGETS,(files[f] for f in paths(case)),strict=True))
    state=packet(q,slots,DATA[case][:2])
    observed="\n".join(v.get("content") or v.get("output") or "" for v in q["input"]
                    if v.get("role")=="user" or v.get("type")=="function_call_output")
    return {k:state[k] for k in ("directory","restored_chars","remaining","view_available")}|{
        "old":[x in raw for x in DATA[case][:2]],
        "new":files[paths(case)[1]][73] in raw,
        "on_wire":[x in observed for x in (*DATA[case][:2],files[paths(case)[1]][73])],
        "full":[all(line in observed for line in files[f]) for f in paths(case)],
        "bytes":len(json.dumps(q,ensure_ascii=False).encode()),
    }


def allow(name,args):
    return name in ("fs.read","artifact.read","context.manage","task.manage","search.grep") or (
        name=="fs.write" and args.get("path") in ("handoff.md","answer.md","followup.md"))


def configuration(folder,project,url,arm):
    profile=profile_at(folder,project,url,True,13)
    cfg=p.load_json(profile)
    cfg["environment"].update(FOCUS_AGENT_SEARCH_SCOPE="1",FOCUS_AGENT_VIEW_EVIDENCE=str(int(arm!="names")),
                              FOCUS_AGENT_QUESTION_CONTEXT=str(int(arm=="question")))
    p.write_json(profile,cfg)
    return profile


def query(case,mode):
    return {
        "same":"Can Willow still go ahead? How many people would be there?",
        "combined":"What is the maximum including staff, and where is Willow's backup entrance?",
        "zh":"请问 Willow 的备用入口在哪里？通行方式是什么？",
        "short":"Willow again?",
        "other":"Where is the backup entrance and what is the access key?",
        "named":"Check every line of records/venue.txt for Willow's backup entrance and access key.",
        "second":"What is Willow's backup entrance and access key? Can it still go ahead?",
    }.get(mode, ASK[case])


async def run(binary,folder,case,arm,mode="normal",relay=None):
    folder.mkdir()
    project=folder/"project"
    files=setup(project,case,mode)
    all_reads=[("fs_read",{"path":path}) for path in files]
    restore=view(case.lower())
    original="Can Willow go ahead? Leave both reference IDs, the arithmetic and your call in handoff.md." if case=="Willow" else (
             f"Can {case} ship its order in full? Give the two references, math and decision in handoff.md.")
    file="followup.md" if case=="Willow" else "answer.md"
    plan={
        "prepare":[all_reads[:2],[view(case.lower(),list(paths(case)),case)],all_reads[2:],[],[]],
        "decision":[[restore],[("fs_write",{"path":"handoff.md","content":DATA[case][3]+"\n"})],
                    [("fs_read",{"path":"handoff.md"})],[]],
        "later":[[restore],[("fs_write",{"path":file,"content":DATA[case][4]+"\n"})],
                 [("fs_read",{"path":file})],[]]
    }
    if mode in ("changed","missing","other","named"):
        plan["later"][0]=[all_reads[0]]
    if mode=="reset":
        plan["later"][0]=[("context_manage",{"op":"view","focus":[]})]
    if mode=="pressure":
        plan["later"][0]=all_reads[2:]
    name=folder.name
    key=secrets.token_hex(16)
    record=dict(binary=p.digest(binary),case=case,arm=arm,mode=mode,stages={})
    traffic={}
    task=None

    def respond(q):
        i=len(traffic[stage])
        info=describe(q,case,files)
        traffic[stage].append(info)
        p.write_json(folder/stage/f"request-{i}.json",q)
        p.write_json(folder/"packets.json",traffic)
        if stage=="later":
            if i==0:
                assert info["remaining"]==4 and info["view_available"]
                assert not (project/file).exists()
                if case in ("Quarry","Mosaic") and mode=="normal":
                    assert not any(info["full"])
                    assert info["old"]==[arm=="citations" or (case=="Mosaic" and arm=="question")]*2
                    assert info["new"]==(arm=="question")
                    assert info["directory"]["available_views"]==[case.lower()]
            if i==3 and mode=="late":
                (project/paths(case)[1]).write_bytes(b"Source changed during answer.\n")
            wire=json.loads(encode(q,MODEL,key))
            assert wire["input"]==q["input"] and wire["tools"]==wire_tools(q["tools"])
            if relay:
                assert 0<=i<4 and mode=="normal"
                return relay.request(name,i,q,key)
        return script(i,plan[stage][i] if i<len(plan[stage]) else [])

    with loopback(respond) as (nonce,url):
        for stage in plan:
            if stage=="later":
                if mode=="changed":
                    (project/paths(case)[1]).write_bytes(b"New certificate. Recheck the location.\n")
                if mode=="missing":
                    (project/paths(case)[1]).unlink()
                record["at_start"]={f:p.digest(project/f) for f in (*files,"handoff.md") if (project/f).exists()}
            profile=configuration(folder,project,url,arm if stage=="later" else "citations")
            goal={"prepare":"Review these records for upcoming questions.","decision":original,
                  "later":query(case,mode)}[stage]
            traffic[stage]=[]
            working=folder/stage
            working.mkdir()
            turn=await p.native_turn(binary,working,project,profile,nonce,"investigation",goal,allow,expected_task=task)
            if task:
                assert turn["task_id"]==task and turn["ready"]["resumed_from_checkpoint"]
            task=turn["task_id"]
            logs=p.events(turn)
            output=project/(file if stage=="later" else "handoff.md")
            state=dict(code=turn["code"],packets=traffic[stage],file_sha=p.digest(output) if output.is_file() else None,
                       tools=[e["call"]["name"] for e in logs if e["type"]=="tool_started"],
                       ok=[o["ok"] for o in p.tools_done(turn)],used=[e["usage"] for e in logs if e["type"]=="model_used"],
                       failures=[e["class"] for e in logs if e["type"]=="failure"],
                       answers=[e["content"] for e in logs if e["type"]=="assistant_message"])
            record["stages"][stage]=state
            p.write_json(folder/"record.json",record)
            if stage!="later":
                assert state["code"]==0 and not state["failures"] and all(state["ok"])
                assert len(traffic[stage])==len(plan[stage])
            if stage=="decision":
                assert all(traffic[stage][1]["full"]) and all(traffic[stage][2]["old"])
                assert not any(traffic[stage][2]["full"])
            if stage=="later" and not relay:
                print(name,[(v["old"],v["new"],v["restored_chars"]) for v in traffic[stage][:2]],
                      state["failures"],flush=True)
    if mode=="normal":
        assert record["at_start"]=={f:p.digest(project/f) for f in (*files,"handoff.md")}
    return record


async def main(args):
    folder=args.work.resolve()
    folder.mkdir()
    binary=args.binary.resolve(strict=True)
    jobs=[(case,arm,"normal") for case,arm in ORDER]
    if args.boundaries:
        jobs=[("Willow",arm,"normal") for arm in ARMS]+[
            ("Willow","question",m) for m in ("same","combined","zh","short","second","other","named",
                "ambiguous","reset","pressure","changed","missing","late")]
    for case,arm,mode in jobs:
        name=f"{case.lower()}-{arm}" if mode=="normal" else mode
        await run(binary,folder/name,case,arm,mode)


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    cli.add_argument("--binary",type=Path,required=True)
    cli.add_argument("--work",type=Path,required=True)
    cli.add_argument("--boundaries",action="store_true")
    asyncio.run(main(cli.parse_args()))
