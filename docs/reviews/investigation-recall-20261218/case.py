"""Cold follow-up with an unnoticed second source. Local history, no paid transport here."""
import argparse
import asyncio
import json
from pathlib import Path
import re
import secrets
import sys
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
PRIOR = HERE.parent / "hypothesis-rotation-20261218"
sys.path.insert(0, str(PRIOR))
import rotation as old
from rotation import VIEW, IDEA, ASK, JOBS, LOG, UPDATE, p, trial, metered, read_ledger
from pairs import diagnose

MODES = ("investigate", "reference", "pull")
QUESTION = "VR-582：后来怎么样了？"
AUDIT = "quality/reconciliation.txt"
LEAD = "VR-582 signed timing record supersedes the operations telemetry for this job. "
CHANGES = {
    "keep": "First worker start 12:12 UTC.",
    "reverse": ("First worker start 12:15 on a local clock 16 minutes ahead of UTC. "
                "Acceptance and completion are on UTC."),
    "unknown": ("The recorded worker start belongs to a different job. "
                "No trustworthy start time or substitute is available."),
}
CAP = 80_000_000
START = 71_017_108
STEPS = 4
OUTPUT = 512
ARMS = [(case,mode) for case,order in (
    ("reverse", ("pull","investigate")),
    ("keep", ("investigate","pull")),
    ("unknown", ("pull","investigate")),
    ("unknown", ("reference",)),
    ("reverse", ("reference",)),
    ("keep", ("reference",))) for mode in order]


def inspect(packet, update):
    texts = [m["content"] for m in packet["input"] if m.get("role")=="user" and isinstance(m.get("content"),str)]
    history = "\n".join(texts)
    results = "\n".join(m.get("output","") for m in packet["input"] if m.get("type")=="function_call_output")
    rows = [s for s in history.splitlines() if "context://run/" in s and "kind=AssistantMessage" in s]
    refs = [re.search(r"context://run/([0-9a-f-]{36})",s)[1] for s in rows
            if "reply_turn=2 currency=not_revalidated" in s or VIEW[:70] in s]
    body = re.search(r"\[AssistantMessage \| Task \| id=([0-9a-f-]+) [^\n]*\]\n"+re.escape(VIEW),history)
    return dict(full=VIEW in history, earlier=IDEA in history, preview=VIEW[:70] in history,
                earlier_preview=IDEA[:70] in history, body_id=body[1] if body else None, refs=refs,
                new_fact=update.strip() in results, new_in_context=update.strip() in history,
                old_input=LOG.strip() in results, fetched=VIEW in results or json.dumps(VIEW)[1:-1] in results,
                history_unverified="reply_turn=2 currency=not_revalidated" in history,
                answer_tail="shift notes alone don’t establish" in results,
                tools=[t["name"] for t in packet.get("tools",[])],
                child=any(m.get("role")=="system" and "fresh, read-only counterexample reviewer" in m.get("content","")
                          for m in packet["input"]), working=sum(len(s) for s in texts if s.startswith("SELECTED WORKING CONTEXT")))


def allow(name,args):
    return trial.allow(name,args) or (name=="context.manage" and args.get("op") in {"inspect","search","fetch"})


def script(i, info, mode, count):
    if i==0:
        return trial.script(count,[("search_grep", dict(pattern="VR-582"))])
    if i==1 and mode=="pull" and info["refs"] and "context_manage" in info["tools"]:
        return trial.script(count,[("context_manage",dict(op="fetch",item_id=info["refs"][0]))])
    return trial.script(count,[old.final("Recorded.", "Current evidence inspected.")])


async def run(parent, binary, case, mode, live=None, *, variation="standard"):
    name=case+"-"+mode
    folder=parent/name
    folder.mkdir()
    project=folder/"p"
    place=trial.base.g.notes.place
    for f,body in JOBS.items():
        place(project,f,body)
    trace=list(old.trace(False,variation))
    update=LEAD+CHANGES[case]+"\n"
    question=QUESTION
    if variation in ("zone","overlap","sticky"):
        question = "VR-582: Any update for the team? All times in UTC, please."
    if variation=="switch":
        question="VR-582: where is the export attachment?"
    if variation=="mixed":
        question="VR-582 和 VR-581 怎么样了？"
    trace.append((question,[]))
    task=None
    count=0
    key=secrets.token_hex(16)
    records=[]
    limit=sum(len(calls) for _,calls in trace)+STEPS

    def respond(q):
        nonlocal count
        i=len(requests)
        p.write_json(current/f"q{i}.json",q)
        info=inspect(q,update)
        count+=1
        requests.append(info)
        assert q["model"]==trial.MODEL and q["max_output_tokens"]==OUTPUT and count<=limit
        if actions:
            assert i<len(actions)
            return trial.script(count, [actions[i]])
        assert i<STEPS
        if i==0:
            assert question in [m.get("content") for m in q["input"]]
            assert not info["new_fact"] and not info["new_in_context"]
        with patch.object(metered,"MAX_OUT",OUTPUT):
            wire=json.loads(metered.encode(q,trial.MODEL,key))
            assert wire["input"]==q["input"]
            if live is not None:
                assert variation=="standard" and old.old.sources(project)==hashes
                with patch.object(metered,"LIMIT",CAP):
                    return live.request(name,i,q,key)
        return script(i,info,mode,count)

    with diagnose(respond) as (nonce,url):
        profile=trial.profile(folder,project,url,True,limit)
        settings=p.load_json(profile)
        env=settings["environment"]
        env.update(OPENAI_MAX_OUTPUT_TOKENS=str(OUTPUT), FOCUS_AGENT_HYPOTHESIS_CONTEXT=mode)
        p.write_json(profile,settings)
        for stage,(q,actions) in enumerate(trace):
            current=folder/str(stage)
            current.mkdir()
            if stage==1:
                place(project,UPDATE,LOG)
            if 2<=stage<12:
                topic=q.split(" ",1)[1][:-1]
                place(project,f"checks/{stage}.txt","".join(
                    f"{topic} checklist {n:02d} passed. Inspection receipt {stage:02d}-{n:02d}. All recorded fields were present.\n"
                    for n in range(40)))
            if not actions:
                place(project,AUDIT,update)
            hashes=old.old.sources(project)
            requests=[]
            turn=await p.native_turn(binary,current,project,profile,nonce,"review",q,allow,expected_task=task)
            if task:
                assert task==turn["task_id"] and turn["ready"]["resumed_from_checkpoint"]
            task=turn["task_id"]
            events=p.events(turn)
            calls=[e["call"] for e in events if e["type"]=="tool_started"]
            row=dict(requests=requests,hashes=hashes,calls=calls,
                     ok=[t["ok"] for t in p.tools_done(turn)],
                     answers=[e["content"] for e in events if e["type"]=="assistant_message"],
                     failures=[e["class"] for e in events if e["type"]=="failure"],
                     usage=[e["usage"] for e in events if e["type"]=="model_used"])
            records.append(row)
            p.write_json(folder/"record.json",dict(binary=p.digest(binary),limit=limit,records=records))
            assert old.old.sources(project)==hashes
            if actions:
                assert row["answers"]==[actions[-1][1]["final_answer"]] and all(row["ok"])
                assert len(requests)==len(actions) and not row["failures"]
            else:
                print(variation,name,len(requests),len(row["answers"]),row["failures"],flush=True)
    return records


async def dry(args):
    root=args.work.resolve(strict=True)/args.group
    root.mkdir()
    candidate=args.candidate.resolve(strict=True)
    base=args.base.resolve(strict=True)
    if args.group=="dry":
        for case in CHANGES:
            await asyncio.gather(*(run(root,candidate,case,mode) for mode in MODES))
    else:
        for v in ("sticky","overlap","zone","switch","mixed"):
            (root/v).mkdir()
            await asyncio.gather(run(root/v,base,"keep","1",variation=v),
                                 run(root/v,candidate,"keep","investigate",variation=v),
                                 run(root/v,candidate,"keep","pull",variation=v))


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    for flag in ("--base","--candidate","--work"):
        cli.add_argument(flag,type=Path,required=True)
    cli.add_argument("--group",choices=("dry","controls"),default="dry")
    asyncio.run(dry(cli.parse_args()))
