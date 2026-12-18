"""Same published history with or without committed-response metadata. No supplier traffic."""
import argparse
import asyncio
from contextlib import contextmanager
from copy import deepcopy
from pathlib import Path
import re
import sys
from unittest.mock import patch

HERE=Path(__file__).resolve().parent
PRIOR=HERE.parent/"experience-choice-20261219"
sys.path.insert(0,str(PRIOR))
import packing_cases as hx
from packing_cases import route, p, ORIGINAL, SERIAL, GOAL, old
from arrival import NEW

PREFIX="南岸组"
CONSTRAINT="从现在起，所有发给现场的答复都以“南岸组”开头，直到我取消。"
LEAD="HX-731 现场交接，等答复。"
RECEIPT=LEAD+"发出 287 张，签收 268 张，签收的展片里 9 张污损不可用。这次只核对签收缺口和可用张数。"
QUERIES={
    "receipt": (NEW,RECEIPT),
    "reuse": (NEW,LEAD+"本批仍用已定的普通展片方案，实到 233 张。请给每箱张数、箱数、末箱张数、原方案号。"),
    "standing": (NEW,LEAD+"车上送来 162 张展片，验收合格 149 张，余下的需复检。只回复复检张数。"),
    "redo": ("HX-731：请按 dispatch/current.txt 的新要求重做。", LEAD+"本次 245 张普通展片改按每箱 8 张，末箱允许不足，新方案号 63085142。请给每箱张数、箱数、末箱张数和新号。"),
    "bare": (hx.FOLLOW,RECEIPT),
}
ORDER=[(case,mode) for i,case in enumerate(QUERIES)
       for mode in (("plain","marked") if i%2==0 else ("marked","plain"))]
MARKER=" | assistant replied"
BASE_PROFILE=hx.profile
BASE_TRACE=hx.trace


def profile(folder,project,url,mode,limit):
    cfg=BASE_PROFILE(folder,project,url,"pull",limit)
    doc=p.load_json(cfg)
    doc["environment"]["FOCUS_AGENT_DIRECTION_HISTORY"]="replies" if mode=="marked" else "0"
    p.write_json(cfg,doc)
    return cfg


def trace(case):
    for i,(question,actions) in enumerate(BASE_TRACE()):
        if case=="standing" and i==4:
            question+=" "+CONSTRAINT
        yield question,actions


@contextmanager
def config(case):
    q,data=QUERIES[case]
    with (patch.object(hx,"profile",profile),patch.object(hx,"FOLLOW",q),
          patch.object(hx,"trace",lambda:trace(case)),patch.dict(hx.ROWS,{case:data}),
          patch.dict(hx.MODES,{x:x for x in ("plain","marked")})):
        yield


def history(packet):
    return [m["content"] for m in packet["input"] if m.get("role")=="user" and
            isinstance(m.get("content"),str) and m["content"].startswith("[user input ")]


def normalized(q):
    packet=deepcopy(q)
    for m in packet["input"]:
        if m.get("role")=="user" and str(m.get("content","")).startswith("[user input "):
            m["content"]=m["content"].replace(MARKER+"]\n","]\n",1)
    return packet


def check_history(folder,case,mode,binary):
    doc=p.load_json(folder/"record.json")
    assert doc["binary"]==p.digest(binary) and doc["limit"]==27
    stages=doc["stages"]
    assert len(stages)==12 and stages[0]["answers"]==[ORIGINAL]
    previous=[]
    suffix=MARKER if mode=="marked" else ""
    for i,(question,actions) in enumerate([*trace(case),(QUERIES[case][0],[])]):
        row=stages[i]
        assert (hx.SITE in row["hashes"])==(i==11)
        stage=folder/str(i)
        events=route.journal(stage/"native.jsonl")
        ev=[r["event"]["event"] for r in events if r["kind"]=="event"]
        ready,=[r for r in events if r["kind"]=="session_ready"]
        if not i:
            task=next(e["task_id"] for e in ev if e["type"]=="focus_changed")
        else:
            assert ready["resumed_from_checkpoint"] and ready["snapshot"]["focus_task_id"]==task
        assert row["answers"]==[e["content"] for e in ev if e["type"]=="assistant_message"]
        messages=[e["type"] for e in ev]
        if actions:
            assert row["answers"]==[actions[-1][1]["final_answer"]]
            assert [(x["name"].replace(".","_"),x["arguments"]) for x in row["calls"]]==actions
            barrier,=[e for e in ev if e["type"]=="runtime_commit_barrier" and e["kind"]=="turn"]
            assert messages.index("assistant_message")<messages.index("turn_completed")<ev.index(barrier)
            source,=[e for e in ev if e["type"]=="user_message_accepted" and e["lifecycle"]=="applied"
                     and e.get("turn_id")==barrier["turn"]["turn_id"]]
            assert source["task_id"]==barrier["turn"]["task_id"]==task
        for j,fact in enumerate(row["requests"]):
            packet=p.load_json(stage/f"q{j}.json")
            assert route.digest(route.wire(packet))==fact["wire"]
            if fact["child"]:
                continue
            assert history(packet)==previous, (folder.name,i,j,len(history(packet)),len(previous))
            assert all(MARKER not in m.get("content","") for m in packet["input"] if m.get("role")=="system")
            if i<11 or j==0:
                assert not fact["serial_any"] and not fact["head"] and not fact["full"]
            if not j:
                assert packet["input"][-1]["content"]==question
        if actions:
            previous.append(f"[user input {source['input_id']}{suffix}]\n{question}")
    return doc


def verify(work,binary):
    all_controls={}
    for case in QUERIES:
        rows=[]
        for mode in ("plain","marked"):
            folder=work/"dry"/(case+"-"+mode)
            doc=check_history(folder,case,mode,binary)
            assert all(not row["failures"] and all(row["ok"]) for row in doc["stages"])
            assert doc["stages"][-1]["requests"][1]["current"]
            rows.append([normalized(p.load_json(folder/"11"/f"q{i}.json")) for i in (0,1)])
        all_controls[case]=old.old.compare(*rows)
    return all_controls


async def dry(root,binary):
    work=root/"dry"
    work.mkdir()
    for case in QUERIES:
        with config(case):
            await asyncio.gather(*(hx.experiment(work,binary,case,mode) for mode in ("plain","marked")))
    p.write_json(root/"controls.json",verify(root,binary))


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    for k in ("--binary","--work"):
        cli.add_argument(k,type=Path,required=True)
    args=cli.parse_args()
    asyncio.run(dry(args.work.resolve(strict=True),args.binary.resolve(strict=True)))
