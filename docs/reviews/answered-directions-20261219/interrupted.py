"""Real process interruption before the durable turn barrier, with a local model."""
import argparse
import asyncio
from pathlib import Path
import json

from reply_cases import MARKER, hx, p, route, old, profile

CASES=("crash","legacy","normal")
QUESTIONS=("Work A. Keep identifiers stable.", "Check topic B.", "Return to the first question.")
ANSWERS=("Answer A was visible.", "Answer B was visible.", "Follow-up delivered.")


async def run(root,binary,case,suffix=False):
    folder=root/case
    folder.mkdir()
    project=folder/"p"
    project.mkdir()
    task=None
    results=[]

    def respond(q):
        p.write_json(stage/"q.json",q)
        return hx.trial.script(i,[old.final(ANSWERS[i],"Local control.")])

    with hx.diagnose(respond) as (nonce,url):
        for i,question in enumerate(QUESTIONS):
            stage=folder/str(i)
            stage.mkdir()
            mode="plain" if not i and case=="legacy" else "marked"
            settings=profile(folder,project,url,mode,12)
            crash=case=="crash" and i==0
            env={"FOCUS_AGENT_FAILPOINTS":"turn-before-commit-barrier"} if crash else {}
            try:
                turn=await p.native_turn(binary,stage,project,settings,nonce,"boundary",question,
                                         hx.allow,expected_task=task,process_env=env,timeout=80)
            except AssertionError as exc:
                # The autonomous decision cannot be reconciled after this kill.
                # native_turn normally expects a successful steer. Check the exact
                # refusal and the original channel before accepting this result.
                expected={"error":"recovery required: autonomous budget recovery is required before continuing this task",
                          "id":"correct","kind":"reply","ok":False}
                if case!="crash" or i!=1 or exc.args!=(expected,):
                    raise
                packets=route.journal(stage/"native.jsonl")
                ready,=[v for v in packets if v["kind"]=="session_ready"]
                assert ready["resumed_from_checkpoint"] and ready["snapshot"]["focus_task_id"]==task
                assert expected in packets and not (stage/"q.json").exists()
                results.append(dict(budget_recovery_required=True,dispatched=False))
                break
            assert not (case=="crash" and i==1)
            if i:
                assert turn["ready"]["resumed_from_checkpoint"] and turn["task_id"]==task
            task=turn["task_id"]
            ev=p.events(turn)
            visible=any(x["type"]=="assistant_message" for x in ev)
            barrier=any(x["type"]=="runtime_commit_barrier" and x["kind"]=="turn" for x in ev)
            assert turn["code"]==(9 if crash else 0), (i,turn["code"])
            assert barrier!=crash
            if crash:
                assert "turn-before-commit-barrier" in (stage/"stderr.txt").read_text("utf8",errors="replace")
                stamps=[task["current_directive"] for file in (folder/"state").rglob("checkpoint-*.json")
                        for task in json.loads(file.read_bytes().splitlines()[1])["tasks"]["tasks"]
                        if task.get("current_directive")]
                assert visible and stamps and all(not row.get("committed_reply") for row in stamps)
            rendered=[m["content"] for m in p.load_json(stage/"q.json")["input"]
                      if m.get("role")=="user" and m["content"].startswith("[user input ")]
            assert len(rendered)==i,(case,i,len(rendered))
            flags=[]
            for j,past in enumerate(rendered):
                header,body=past.split("\n",1)
                expected=j>0 or case=="normal"
                assert body==QUESTIONS[j]+("\n[assistant replied]" if suffix and expected else "")
                assert (MARKER in header)==(not suffix and expected)
                flags.append(expected)
            results.append(dict(exit=turn["code"],observed=visible,barrier=barrier,flags=flags))
    return results


async def check(args):
    binary=args.binary.resolve(strict=True)
    root=args.work.resolve(strict=True)/("suffix-boundaries" if args.suffix else "boundaries")
    root.mkdir()
    result={}
    for case in CASES:
        result[case]=await run(root,binary,case,args.suffix)
        print(case,result[case],flush=True)
    p.write_json(root/"checks.json",result)


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    cli.add_argument("--suffix",action="store_true")
    for arg in ("--work","--binary"):
        cli.add_argument(arg,type=Path,required=True)
    asyncio.run(check(cli.parse_args()))
