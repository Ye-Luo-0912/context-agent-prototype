"""A separate fixed-action, answer-only comparison on new material. Local unless --live."""
import argparse
import asyncio
from pathlib import Path
import json
import secrets
from unittest.mock import patch

from open_case import HERE, ARMS, CAP, history, old, metered, trial, read_ledger, p

CASE = {
    "records/order.txt": "BE-846 order requires all 492 cartons at once.",
    "records/stock.txt": "BE-846 inventory has 547 cartons before reservations.",
    "records/policy.txt": "BE-846 has 47 reserved cartons. Compliance holds are additional and do not overlap reservations.",
}
FIRST="audit/ledger-0.txt"
ADD="BE-846 signed compliance hold: 16 more cartons are blocked."
QUESTION="Can BE-846 ship in full? Include the extra hold in audit/ledger-0.txt and give the exact margin."


def seed(project):
    for name,body in CASE.items():
        trial.base.g.notes.place(project,name,body+"\n")
    docs={}
    for i in range(8):
        name=f"audit/ledger-{i}.txt"
        body=[old.digest(f"shift-{i}/{j}".encode()) for j in range(76)]
        if name==FIRST:
            body[40]=ADD
        docs[name]=body
        trial.base.g.notes.place(project,name,"\n".join(body)+"\n")
    return docs


def occupied(parent):
    history(parent.parent)
    previous=read_ledger(parent/"measured/ledger.jsonl")
    used=CAP
    assert len(previous)==20
    for a,b in zip(previous[::2],previous[1::2],strict=True):
        assert a["stage"]=="reserved" and b["stage"]=="reported" and a["wire_sha"]==b["wire_sha"]
        assert a["reserve"]>=b["high"]==b["low"]==metered.price(b["usage"])["high"]
        assert b["project_match"] and b["models"]==[trial.MODEL]
        used+=b["high"]
    assert used==63_548_108
    return used


async def exercise(root,arm,binary,mode,relay):
    folder=root/arm
    folder.mkdir()
    project=folder/"project"
    docs=seed(project)
    inputs=old.sources(project)
    key=secrets.token_hex(16)
    reads=[trial.read(f) for f in CASE]
    stages={"setup":[reads,[trial.read(name) for name in docs],[],[]],
            "resume":[reads+[("task_notes",{"op":"list"})],[]]}
    rows={}
    task=None

    def respond(q):
        i=len(packets)
        messages=[m.get("content") or m.get("output") or "" for m in q["input"]
                  if m.get("role")=="user" or m.get("type")=="function_call_output"]
        context="\n".join(messages)
        facts=[line in context for line in (*CASE.values(), ADD)]
        full=[k for k,lines in docs.items() if all(line in context for line in lines)]
        info=dict(facts=facts,full=full,bytes=len(json.dumps(q,ensure_ascii=False).encode()),
                  tools=len(q["tools"]))
        packets.append(info)
        p.write_json(stage_dir/f"q{i}.json",q)
        p.write_json(stage_dir/"stats.json",packets)
        assert i<len(stages[stage])
        if stage=="resume" and i==1:
            if mode=="late":
                (project/FIRST).write_bytes(b"Updated count.\n")
            if relay:
                assert mode=="normal" and not q["tools"] and all(facts)
                assert "decisions=6/6" in context and QUESTION in context
                assert old.sources(folder/"project")==inputs
                with patch.object(metered,"LIMIT",old.CEILING),patch.object(metered,"MAX_OUT",1024):
                    return relay.request(arm,0,q,key)
        return trial.script(i,stages[stage][i])

    with trial.loopback(respond) as (nonce,url):
        profile=trial.profile(folder,project,url,True,6)
        config=p.load_json(profile)
        config["environment"]["OPENAI_MAX_OUTPUT_TOKENS"]="1024"
        if mode=="groupwide":
            config["environment"]["OPENAI_CONTEXT_WINDOW"]="65536"
        p.write_json(profile,config)
        for stage in stages:
            stage_dir=folder/stage
            stage_dir.mkdir()
            packets=[]
            goal="Gather the records for a dispatch review." if not task else QUESTION
            if task and mode in ("group","groupwide"):
                goal="Compare all eight ledgers and review BE-846."
            turn=await p.native_turn(binary,stage_dir,project,profile,nonce,"dispatch",goal,
                                     trial.allow,expected_task=task)
            if task:
                assert turn["task_id"]==task and turn["ready"]["resumed_from_checkpoint"]
            task=turn["task_id"]
            ev=p.events(turn)
            results=p.tools_done(turn)
            row=dict(packets=packets,tools=[o["tool_name"] for o in results],
                     ok=[o["ok"] for o in results],
                     answers=[e["content"]for e in ev if e["type"]=="assistant_message"],
                     failures=[e["class"]for e in ev if e["type"]=="failure"],
                     used=[e["usage"]for e in ev if e["type"]=="model_used"])
            rows[stage]=row
            p.write_json(folder/"record.json",dict(binary=p.digest(binary),inputs=inputs,stages=rows))
            if not relay:
                print(arm,stage,packets[-1],row["failures"],flush=True)
            assert len(packets)==len(stages[stage]) and all(row["ok"])
            assert bool(row["failures"])==(stage=="resume" and mode=="late")
            assert bool(row["answers"])!=bool(row["failures"])
    if mode!="late":
        assert inputs==old.sources(project)
    if relay:
        log=read_ledger(root/"ledger.jsonl")
        a,b=log[-2:]
        u=rows["resume"]["used"][-1]
        assert a["stage"]=="reserved" and b["stage"]=="reported" and a["wire_sha"]==b["wire_sha"]
        assert a["session"]==b["session"]==arm and b["models"]==[trial.MODEL] and b["project_match"]
        assert b["high"]==b["low"]==metered.price(b["usage"])["high"]
        assert u["attempts"]==1 and u["retries"]==0 and u["attempt_accounting"]["fully_reported"]==1
        assert (u["input_tokens"],u["cached_input_tokens"],u["output_tokens"])==(b["input"],b["cached"],b["output"])


async def main(args):
    parent=args.work.resolve(strict=True)
    root=parent/args.name
    binary={a:getattr(args,a).resolve(strict=True) for a in ARMS}
    relay=None
    if args.live:
        assert args.mode=="normal" and args.name=="isolated" and not root.exists()
        used=occupied(parent)
        known={}
        for arm in ARMS:
            local=parent/"window"/arm
            rec=p.load_json(local/"record.json")
            assert rec["binary"]==p.digest(binary[arm]) and all(rec["stages"]["resume"]["packets"][-1]["facts"])
            assert rec["inputs"]==known.setdefault("files",rec["inputs"])
            assert rec["stages"]["resume"]["tools"]==known.setdefault("calls",rec["stages"]["resume"]["tools"])
        import connection
        from transport import VerifiedConnection
        gates=parent/"window-preflight"
        gates.mkdir(exist_ok=True)
        assert all(not f.stat().st_size for f in gates.glob("*/ledger.jsonl"))
        slot=gates/f"check-{len(list(gates.iterdir()))}"
        slot.mkdir()
        with patch.object(connection,"Connection",VerifiedConnection):
            relay=connection.PersistentRelay(args.env_file,slot,used)
    root.mkdir()
    if relay:
        relay.journal=root/"ledger.jsonl"
        relay.journal.touch(exist_ok=False)
    try:
        for arm in ARMS:
            await exercise(root,arm,binary[arm],args.mode,relay)
    finally:
        if relay:
            relay.close()


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    for flag in ("--base","--candidate","--work"):
        cli.add_argument(flag,type=Path,required=True)
    cli.add_argument("--name",required=True)
    cli.add_argument("--mode",choices=("normal","late","group","groupwide"),default="normal")
    cli.add_argument("--live",action="store_true")
    cli.add_argument("--env-file",type=Path)
    asyncio.run(main(cli.parse_args()))
