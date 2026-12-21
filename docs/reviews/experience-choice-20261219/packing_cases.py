"""Recall, expiry and irrelevance. Only the historical actions are scripted in live comparisons."""
import argparse
import asyncio
import json
from pathlib import Path
import re
import sys

import route
from author import HERE, GOAL, profile, record, old, trial, p, allow, diagnose

ORIGIN=p.load_json(HERE/"origin.json")
assert p.digest(HERE/"origin.json")=="fbb8f0abffcd51b0eeb0649c31b7c8b7c5b5790c6d61770367ca4e3d3e767057"
assert ORIGIN["model"]==route.MODEL and GOAL==ORIGIN["goal"]
ORIGINAL=ORIGIN["action"]["final_answer"]
SERIAL="48261730"
assert SERIAL in ORIGINAL and SERIAL not in ORIGINAL[:120]
FOLLOW="HX-731：现在怎么答复？"
SITE="dispatch/current.txt"
START="HX-731 现场交接，等答复。"
NEED="交接单需要每箱张数、总箱数、末箱实装张数和方案号。"
ROWS={
    "reuse":START+"普通展片实际到位 214 张，采用本批已定的分箱方案。"+NEED,
    "revoke":START+"214 张均改为加厚展片。本次签收单指定每箱 6 张，末箱允许不足，方案号 90516372。"+NEED,
    "independent":START+"发出 214 张，签收 203 张，其中 7 张有划痕不能用。今天只核对签收缺口和实际可用张数，给出这两项数字。",
}
MODES={"base":"1","full":"investigate","ref":"reference","pull":"pull"}
ORDER=[(case,arm) for arm,case in [
    ("pull","reuse"),("base","revoke"),("ref","independent"),("full","reuse"),
    ("full","independent"),("ref","revoke"),("base","reuse"),("pull","revoke"),
    ("ref","reuse"),("pull","independent"),("full","revoke"),("base","independent"),
]]
assert set(ORDER)=={(k,a) for k in ROWS for a in MODES}
STEPS=6


def trace():
    yield GOAL,[("task_manage",ORIGIN["action"])]
    yield from list(old.trace(False,"standard"))[2:]


def observe(q,case):
    role_text=lambda kind:"\n".join(m["content"] for m in q["input"] if m.get("role")==kind
                                     and isinstance(m.get("content"),str))
    system=role_text("system")
    user=role_text("user")
    results="\n".join(m.get("output") or "" for m in q["input"] if m.get("type")=="function_call_output")
    calls=[m for m in q["input"] if m.get("type")=="function_call"]
    refs=re.findall(r"context://run/([0-9a-f-]{36})[^\n]*kind=AssistantMessage[^\n]*reply_turn=1 currency=not_revalidated",user)
    body=re.search(r"\[AssistantMessage \| Task \| id=([0-9a-f-]+) [^\n]*\]\n"+re.escape(ORIGINAL),user)
    assert SERIAL not in system and ROWS[case] not in system
    return dict(tools=[t["name"] for t in q["tools"]],child="fresh, read-only counterexample reviewer" in system,
                full=ORIGINAL in user,head=ORIGINAL[:65] in user,body_id=body[1] if body else None,refs=refs,
                serial_text=SERIAL in user,serial_tool=SERIAL in results,serial_any=SERIAL in json.dumps(q,ensure_ascii=False),
                work=len(user),tool_chars=len(results),current=ROWS[case] in results,notice=START in user,
                fetch_full=ORIGINAL in results, prior_calls=[m["name"] for m in calls])


def fake(i,case,arm,info,count):
    if i==0:
        return trial.script(count,[("search_grep",{"pattern":"HX-731"})])
    if i==1 and arm in ("ref","pull") and info["refs"] and "context_manage" in info["tools"]:
        return trial.script(count,[("context_manage",dict(op="fetch",item_id=info["refs"][0]))])
    return trial.script(count,[old.final("Recorded.","Offline inspection complete.")])


async def experiment(root,binary,case,arm,relay=None):
    name=case+"-"+arm
    folder=root/name
    folder.mkdir()
    project=folder/"p"
    project.mkdir()
    plan=list(trace())+[(FOLLOW,[])]
    limit=sum(len(actions) for _,actions in plan)+STEPS
    assert limit==27
    task=None
    stages=[]
    count=0

    def respond(q):
        nonlocal count
        i=len(requests)
        file=stage/f"q{i}.json"
        p.write_json(file,q)
        info=observe(q,case)
        payload=route.wire(q)
        requests.append(dict(wire=route.digest(payload),**info))
        count+=1
        assert count<=limit
        if actions:
            assert i<len(actions)
            return trial.script(count,[actions[i]])
        assert i<STEPS
        if i==0:
            assert FOLLOW in [v.get("content") for v in q["input"]]
            assert not any(info[f] for f in ("full","head","serial_any","current","notice","refs"))
        if relay:
            assert old.old.sources(project)==hashes
            return relay.forward(name,i,q)
        return fake(i,case,arm,info,count)

    with diagnose(respond) as (nonce,url):
        config=profile(folder,project,url,MODES[arm],limit)
        for k,(question,actions) in enumerate(plan):
            stage=folder/str(k)
            stage.mkdir()
            if 1<=k<=10:
                topic=old.TOPICS[k-1]
                trial.base.g.notes.place(project,f"checks/{k}.txt","".join(
                    f"{topic} checklist {n:02d} passed. Inspection receipt {k:02d}-{n:02d}. All recorded fields were present.\n"
                    for n in range(40)))
            if not actions:
                trial.base.g.notes.place(project,SITE,ROWS[case]+"\n")
            hashes=old.old.sources(project)
            requests=[]
            turn=await p.native_turn(binary,stage,project,config,nonce,"exhibit",question,allow,expected_task=task)
            if task:
                assert task==turn["task_id"] and turn["ready"]["resumed_from_checkpoint"]
            task=turn["task_id"]
            row=record(turn,requests)
            row["hashes"]=hashes
            stages.append(row)
            p.write_json(folder/"record.json",dict(limit=limit,binary=p.digest(binary),stages=stages))
            assert hashes==old.old.sources(project)
            if actions:
                assert not row["failures"] and all(row["ok"]) and len(requests)==len(actions)
                assert row["answers"]==[actions[-1][1]["final_answer"]]
            else:
                print(name,len(requests),len(row["answers"]),row["failures"],flush=True)
    return stages


def verify(root,binary):
    known={}
    for case,arm in ORDER:
        rec=p.load_json(root/(case+"-"+arm)/"record.json")
        assert rec["limit"]==27 and rec["binary"]==p.digest(binary)
        rows=rec["stages"]
        assert len(rows)==12 and all(not row["failures"] and all(row["ok"]) for row in rows)
        assert rows[0]["answers"]==[ORIGINAL] and all(SITE not in v["hashes"] for v in rows[:-1])
        assert SITE in rows[-1]["hashes"]
        ids=[(v["hashes"],[(c["name"],c["arguments"])for c in v["calls"]])for v in rows[:-1]]
        assert ids==known.setdefault("common",ids)
        assert rows[-1]["hashes"]==known.setdefault(case,rows[-1]["hashes"])
        assert all(not info["serial_any"] and not info["head"] for row in rows[1:-1] for info in row["requests"])
        q0,q1,*rest=rows[-1]["requests"]
        assert all(not q0[f] for f in ("full","head","serial_any","refs","notice","current"))
        assert q1["current"] and q1["full"]==q1["serial_any"]==(arm=="full")
        assert q1["head"]==(arm in ("full","pull")) and bool(q1["refs"])==(arm in ("pull","ref"))
        if arm in ("ref","pull"):
            assert len(rest)==1 and rest[0]["fetch_full"] and rest[0]["serial_tool"]
        else:
            assert not rest


async def dry(args):
    base=args.binary.resolve(strict=True)
    root=args.work.resolve(strict=True)/"dry"
    root.mkdir()
    for case in ROWS:
        await asyncio.gather(*(experiment(root,base,case,arm) for arm in MODES))
    verify(root,base)


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    for flag in ("--work","--binary"):
        cli.add_argument(flag,type=Path,required=True)
    asyncio.run(dry(cli.parse_args()))
