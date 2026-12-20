"""Two genuinely open decisions separated by a native process restart.
No generation by default. The local trace exists only to test the handoff.
"""
import argparse
import asyncio
from pathlib import Path
import json
import re
import secrets
import sys
from unittest.mock import patch

HERE=Path(__file__).resolve().parent
RESUME=HERE.parent/"hypothesis-resume-20261218"
sys.path.insert(0,str(RESUME))
import finish as old
from finish import metered, trial, read_ledger, p

CAP=61_488_224
DECISIONS=7
OUTPUT=1024
ARMS=("base","candidate")
ASK=("VR-582 missed its deadline. The team blames the renderer. What's your assessment and what would settle it?",
     "A new record for VR-582 just arrived. What should I tell the team now?")
JOBS={
    "exports/log.txt":"VR-582 accepted at 11:48 UTC. Finished at 12:17 UTC. No worker start time on the dashboard.\n",
    "exports/service.txt":"VR-582 deadline: within 22 minutes of acceptance. Queue and preparation last until worker start. The renderer handles the rest. All clocks are synchronized.\n",
    "operations/messages.txt":"VR-582 shift notes. Some exports stalled in preparation. A render worker reset once. Neither report identifies the jobs involved.\n",
    "exports/previous.txt":"VR-581 accepted 11:10 UTC. Worker started 11:12 UTC. Finished 11:17 UTC.\n",
}
UPDATE="operations/telemetry.txt"
LOG="VR-582 worker started at 12:13 UTC. Render completed at 12:17 UTC. No retries or worker reset for this job.\n"


def telemetry(packet):
    text="\n".join(m.get("content") or m.get("output") or "" for m in packet["input"]
                   if m.get("role")=="user" or m.get("type")=="function_call_output")
    header=re.search(r"AUTONOMOUS RUN decisions=(\d+)/(\d+)",text)
    return dict(decision=int(header[1]) if header else None,child=any(m.get("role")=="system" and
          "fresh, read-only counterexample reviewer" in m.get("content","") for m in packet["input"]),
          tools=[s["name"] for s in packet.get("tools",[])],
          interval="11:48" in text and "12:17" in text,deadline="22 minutes" in text,
          new="12:13" in text,updated_line=LOG.strip() in text,
          hypotheses='"hypothesis"' in text,serialized_bytes=len(json.dumps(packet,ensure_ascii=False).encode()))


def offline(stage,i):
    if i==0:
        return trial.script(i,[trial.read(f) for f in (list(JOBS)[:2] if stage==0 else [UPDATE])])
    return trial.script(i,[])


def verify(root):
    expected=None
    for arm in ARMS:
        folder=root/arm
        doc=p.load_json(folder/"record.json")
        rows=doc["stages"]
        assert len(rows)==2 and rows[1]["resumed"] and all(not s["failures"] for s in rows)
        starts=[s["files"] for s in rows]
        assert expected is None or expected==starts
        expected=starts
        assert UPDATE not in starts[0] and UPDATE in starts[1]
        assert all(p.digest(folder/"project"/path)==digest for path,digest in starts[1].items())
        assert not any(x["new"] for x in rows[0]["packets"])
        assert all(s["answers"] for s in rows)
        assert sum(len(s["packets"]) for s in rows)<=DECISIONS
        assert all("task_notes" in s["packets"][0]["tools"] for s in rows)
    assert p.load_json(root/"base/record.json")["binary"]!=p.load_json(root/"candidate/record.json")["binary"]


def history(parent):
    root=parent/"hc18"
    binary=parent/"hypothesis-context-20261218/candidate.exe"
    first=old.original(root,binary)
    rest=read_ledger(root/"confirmed7/ledger.jsonl")
    prior=p.load_json(RESUME/"results.json")
    assert prior["original_journal"]==old.PRIOR_HASH
    assert p.digest(root/"confirmed7/ledger.jsonl")==prior["extra_journal"]
    assert len(first)==18 and len(rest)==14
    for a,b in zip(rest[::2],rest[1::2],strict=True):
        assert a["stage"]=="reserved" and b["stage"]=="reported" and a["wire_sha"]==b["wire_sha"]
        assert b["project_match"] and a["reserve"]>=b["high"]==metered.price(b["usage"])["high"]
    assert old.SPENT+sum(b["high"] for b in rest[1::2])==prior["total_with_reservations"]==CAP
    assert old.CEILING==70_000_000


async def session(folder,arm,binary,relay):
    folder.mkdir()
    project=folder/"project"
    for path,text in JOBS.items():
        trial.base.g.notes.place(project,path,text)
    record={"binary":p.digest(binary),"stages":[]}
    key=secrets.token_hex(16)
    task=None
    count=0

    def answer(q):
        nonlocal count
        info=telemetry(q)
        i=len(packets)
        packets.append(info)
        p.write_json(current/f"q{i}.json",q)
        p.write_json(current/"packets.json",packets)
        assert count<DECISIONS
        if not info["child"]:
            assert info["decision"]==count+1
        if not stage:
            assert not info["new"]
        if not i:
            assert ASK[stage] in json.dumps(q["input"],ensure_ascii=False)
        limit=q["max_output_tokens"]
        assert limit in (512,OUTPUT)
        with patch.object(metered,"MAX_OUT",limit):
            sent=json.loads(metered.encode(q,trial.MODEL,key))
            assert sent["input"]==q["input"] and sent["tools"]==metered.wire_tools(q["tools"])
            count+=1
            if relay:
                with patch.object(metered,"LIMIT",old.CEILING):
                    return relay.request(arm+"-"+str(stage)+"-"+str(i//4),i%4,q,key)
        return offline(stage,i)

    with trial.loopback(answer) as (nonce,url):
        profile=trial.profile(folder,project,url,True,DECISIONS)
        settings=p.load_json(profile)
        settings["environment"]["OPENAI_MAX_OUTPUT_TOKENS"]=str(OUTPUT)
        p.write_json(profile,settings)
        for stage,question in enumerate(ASK):
            if stage:
                trial.base.g.notes.place(project,UPDATE,LOG)
            current=folder/str(stage)
            current.mkdir()
            packets=[]
            starting=old.sources(project)
            assert starting=={f:old.digest(t.encode()) for f,t in
                (JOBS if not stage else {**JOBS,UPDATE:LOG}).items()}
            turn=await p.native_turn(binary,current,project,profile,nonce,"investigation",question,
                                     trial.allow,expected_task=task)
            if stage:
                assert turn["ready"]["resumed_from_checkpoint"] and turn["task_id"]==task
            task=turn["task_id"]
            ev=p.events(turn)
            result=dict(files=starting,resumed=bool(turn.get("ready") and turn["ready"]["resumed_from_checkpoint"]),
                        code=turn["code"],packets=packets,tool_ok=[t["ok"]for t in p.tools_done(turn)],
                        used=[e["usage"] for e in ev if e["type"]=="model_used"],
                        answers=[e["content"] for e in ev if e["type"]=="assistant_message"],
                        failures=[e["class"]for e in ev if e["type"]=="failure"])
            record["stages"].append(result)
            p.write_json(folder/"record.json",record)
            assert old.sources(project)==starting
            print(arm,stage,len(packets),result["failures"],flush=True)
            if relay:
                entries=[e for e in read_ledger(folder.parent/"ledger.jsonl") if e["session"].startswith(arm+f"-{stage}-")]
                assert len(entries)==2*len(packets)==2*len(result["used"])
                for j,(a,b,u) in enumerate(zip(entries[::2],entries[1::2],result["used"],strict=True)):
                    assert a["index"]==b["index"]==j%4 and a["wire_sha"]==b["wire_sha"]
                    assert a["stage"]=="reserved" and b["stage"]=="reported"
                    assert b["high"]==b["low"]==metered.price(b["usage"])["high"]
                    assert b["models"]==[trial.MODEL] and b["project_match"] and b["tiers"]==["default"]
                    assert u["attempts"]==1 and u["retries"]==0 and u["attempt_accounting"]["fully_reported"]==1
                    assert (u["input_tokens"],u["output_tokens"],u["cached_input_tokens"])==(b["input"],b["output"],b["cached"])
            if result["failures"] or count==DECISIONS:
                break


async def main(args):
    binaries={arm:getattr(args,arm).resolve(strict=True) for arm in ARMS}
    parent=args.work.resolve(strict=True)
    relay=None
    if args.live:
        history(parent.parent)
        verify(parent/"dry")
        for arm,binary in binaries.items():
            assert p.digest(binary)==p.load_json(parent/"dry"/arm/"record.json")["binary"]
        import connection
        from transport import VerifiedConnection
        root=parent/"measured"
        assert not root.exists()
        gates=parent/"preflight"
        gates.mkdir(exist_ok=True)
        assert all(f.stat().st_size==0 for f in gates.glob("*/ledger.jsonl"))
        gate=gates/f"get-{len(list(gates.iterdir()))}"
        gate.mkdir()
        with patch.object(connection,"Connection",VerifiedConnection):
            relay=connection.PersistentRelay(args.env_file,gate,CAP)
        root.mkdir()
        relay.journal=root/"ledger.jsonl"
        relay.journal.touch(exist_ok=False)
    else:
        root=parent/"dry"
        root.mkdir()
    try:
        for arm in ARMS:
            await session(root/arm,arm,binaries[arm],relay)
        if not relay:
            verify(root)
    finally:
        if relay:
            relay.close()


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    for flag in ("--base","--candidate","--work"):
        cli.add_argument(flag,type=Path,required=True)
    cli.add_argument("--live",action="store_true")
    cli.add_argument("--env-file",type=Path)
    asyncio.run(main(cli.parse_args()))
