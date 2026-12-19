"""Independent transition controls on a real local agent process, including exit(9)."""
import argparse
import asyncio
import json
from pathlib import Path
from changes import DIRS, FLAG, LEAK, SITE, hx, old, p, rc, hints, route


async def check(parent,binary,crash):
    root=parent/("crash" if crash else "sequence")
    root.mkdir()
    project=root/"p"
    project.mkdir()
    task=None
    observations=[]
    def reply(q):
        assert LEAK not in json.dumps(q,ensure_ascii=False)
        p.write_json(current/"request.json",q)
        return hx.trial.script(k,[old.final("Seen.","Process control.")])
    with hx.diagnose(reply) as (nonce,url):
        for k in range(2 if crash else 8):
            current=root/str(k)
            current.mkdir()
            cfg=rc.profile(root,project,url,"marked",16)
            params=p.load_json(cfg)
            if k!=5:
                params["environment"][FLAG]=json.dumps(DIRS if k!=7 else ["new-location"])
            p.write_json(cfg,params)
            if k==1:
                hx.trial.base.g.notes.place(project,SITE,LEAK+" A\n")
            elif k==3:
                hx.trial.base.g.notes.place(project,SITE,LEAK+" B\n")
            elif k==4:
                (project/SITE).unlink()
            kill=crash and k==1
            env={"FOCUS_AGENT_FAILPOINTS":"turn-before-commit-barrier"} if kill else {}
            turn=await p.native_turn(binary,current,project,cfg,nonce,"sampling",f"Follow-up {k}",hx.allow,
                                     expected_task=task,process_env=env,timeout=70)
            if task:
                assert turn["ready"]["resumed_from_checkpoint"] and turn["task_id"]==task
            task=turn["task_id"]
            q=p.load_json(current/"request.json")
            notice=hints(q)
            observations.append(notice)
            ev=p.events(turn)
            committed=any(e["type"]=="runtime_commit_barrier" and e["kind"]=="turn" for e in ev)
            assert kill!=committed and turn["code"]==(9 if kill else 0)
            if kill:
                assert "turn-before-commit-barrier" in (current/"stderr.txt").read_text("utf8",errors="replace")
                assert any(e["type"]=="assistant_message" for e in ev)
                snapshots=[]
                for path in (root/"state").rglob("checkpoint-*.json"):
                    data=json.loads(path.read_bytes().splitlines()[1])
                    for t in data["tasks"]["tasks"]:
                        if t["directive_history"]["prior"]:
                            snapshots.append(t["resume"].get("workspace_baseline"))
                assert snapshots and all(s["observed_ms"]==observations[0]["sample_ms"] for s in snapshots)
    assert observations[0]["coverage"]=="no_baseline"
    assert observations[1]["changes"]==[{"change":"added","path":SITE}]
    assert observations[1]["since_ms"]==observations[0]["sample_ms"]
    if not crash:
        assert observations[2]["changes"]==[] and observations[2]["unchanged"]==1
        assert observations[3]["changes"]==[{"change":"modified","path":SITE}]
        assert observations[4]["no_longer_listed"]==1 and SITE not in json.dumps(observations[4])
        assert observations[5] is None
        assert observations[6]["coverage"]==observations[7]["coverage"]=="no_baseline"
    return dict(crash_before_commit=crash,notices=observations)


async def main(args):
    root=args.work.resolve(strict=True)/"boundaries"
    root.mkdir()
    binary=args.binary.resolve(strict=True)
    for crash in (True,False):
        result=await check(root,binary,crash)
        p.write_json(root/("crash.json" if crash else "sequence.json"),result)
        print("verified","interrupted" if crash else "sequence")


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    for flag in ("--work","--binary"):
        cli.add_argument(flag,type=Path,required=True)
    asyncio.run(main(cli.parse_args()))
