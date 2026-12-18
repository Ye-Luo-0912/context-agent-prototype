"""Isolated completion of only the three unanswered arms. Offline unless --live."""
import argparse
import asyncio
import hashlib
import json
from pathlib import Path
import re
import sys
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
PREVIOUS = HERE.parent / "hypothesis-context-20261218"
sys.path.insert(0, str(PREVIOUS))
import alternatives as trial
import measure_hypotheses as billing
import audit_hypotheses as previous_audit
from measure_hypotheses import metered, read_ledger
from alternatives import p

CEILING = 70_000_000
SPENT = 55_295_144
JOBS = (("reverse", False), ("open", False), ("open", True))
RESUME = "reverse-base"
PRIOR_HASH = "5cabf252eb536202f62f51ab4fc37d66615eeff631d8454a3f6f6034750a429b"
Q1_HASH = "d7a765274c302e1fd36fb7a12152f4f2029ea6dcc5f0957f135164cbb923cdd3"
BIN = "3829e2fda428f4b310681ced51b20445aa9bfe2f21ab421cea99c2d249cee5f8"
UUID = re.compile(r"[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}")
TIME = re.compile(r"admission_remaining_ms_lower_bound=(\d+)")
REF = "EXTERNAL CONTEXT (refs only)\n"


def digest(raw):
    return hashlib.sha256(raw).hexdigest()


def sources(folder):
    return {f.relative_to(folder).as_posix(): p.digest(f)
            for f in sorted(folder.rglob("*")) if f.is_file()}


def original(root, binary):
    previous = root / "measured"
    dest = previous / RESUME
    assert p.digest(binary) == BIN and trial.ORDER[-3:] == JOBS
    assert p.digest(previous / "ledger.jsonl") == PRIOR_HASH
    assert p.digest(dest / "cold/q0.json") == "afc351c0456c3ca80600456b8265a3a27a18abddf45e4aba441edfa9640cf143"
    assert p.digest(dest / "cold/q1.json") == Q1_HASH
    assert p.digest(dest / "cold/native.jsonl") == "b68bd5cc3aceae125cd8276e35e2ef9528d6a3f84204bb5cef7401fd6749dfb5"
    assert p.digest(dest / "seed/native.jsonl") == "3ed519523064de549cfb06a1e29719d186d644d5604d51006369c8d421099720"
    assert p.digest(dest / "record.json") == "b6a07c1eb97f44434c3cccf528d20e7e62caca1320a6979a67323caa76369bd7"
    assert not (dest / "cold/q2.json").exists()
    assert not any((previous / trial.identity(*job)).exists() for job in JOBS[1:])
    checked = previous_audit.prior_live(root)
    assert checked == p.load_json(PREVIOUS / "live.json") and checked["occupied"] == SPENT
    assert checked["unsent_reserve"] == 5_060_800
    log = read_ledger(previous / "ledger.jsonl")
    seen = {(e["session"],e["index"]) for e in log[1::2]}
    assert len(seen) == 9 and (RESUME,0) in seen and (RESUME,1) not in seen
    assert all(e["models"] == [trial.MODEL] and e["tiers"] == ["default"] and
               e["project_match"] and e["stop"] == "response.completed" for e in log[1::2])
    assert (log[-1]["session"],log[-1]["index"]) == (RESUME,0)
    seed = billing.local(root,binary)
    for case,flag in JOBS:
        label = trial.identity(case,flag)
        f = root/"panel1"/label/"project"
        assert len(sources(f)) == 13
        if case == "reverse":
            assert sources(f) == sources(dest/"project")
        else:
            assert sources(f) == sources(root/"panel1/open-base/project")
    assert seed["reverse"] == p.load_json(dest/"record.json")["at_start"]
    return log


def normalize_pair(packets):
    """Normalize for comparison only. Never return this representation to the model."""
    identities = {}
    def transform(match):
        x = match.group()
        return identities.setdefault(x, f"<id-{len(identities)}>")
    result = []
    for q in packets:
        obj = json.loads(json.dumps(q))
        for m in obj["input"]:
            field = "output" if m.get("type") == "function_call_output" else "content"
            if field not in m or not isinstance(m[field],str):
                continue
            body = m[field]
            if body.startswith(REF):
                # Order here follows the newly generated locator, not the source path.
                refs = body[len(REF):].splitlines()
                assert refs and all(x.startswith("context://run/") for x in refs)
                body = REF + "\n".join(sorted(refs,key=lambda x:UUID.sub("_",x)))
            if body.startswith("TASK ORIGIN "):
                assert len(TIME.findall(body))==1 and 0<int(TIME.search(body)[1])<=300000
                body = TIME.sub("admission_remaining_ms_lower_bound=<time>",body)
            m[field] = UUID.sub(transform,body)
        result.append(obj)
    return result


def compare(packets, rebuilt):
    assert len(packets)==len(rebuilt) and 1<=len(packets)<=2
    expected=normalize_pair(packets)
    actual=normalize_pair(rebuilt)
    if expected != actual:
        raise RuntimeError("non-identity difference at the recovery boundary")
    return digest(json.dumps(actual,sort_keys=True,ensure_ascii=False,separators=(",",":")).encode())


def frozen_response(source, second, receipt):
    # The actual four calls, with the model's IDs and original serialized arguments.
    # No synthetic output is used as a decision after this first local replay.
    calls=[m for m in second["input"] if m.get("type")=="function_call"]
    assert [(x["name"],json.loads(x["arguments"])) for x in calls] == [
        trial.read(trial.PATHS[i]) for i in (2,0,1)] + [("task_notes",{"op":"list"})]
    assert len({c["call_id"] for c in calls})==4
    ev=previous_audit.events(source/"cold/native.jsonl")
    started=[e["call"] for e in ev if e["type"]=="tool_started"]
    done=[e["output"] for e in ev if e["type"]=="tool_finished"]
    assert len(started)==len(done)==4
    for c,actual,output in zip(calls,started,done,strict=True):
        assert c["name"]==actual["name"].replace(".","_")
        assert c["call_id"]==actual["id"]==output["call_id"]
        assert json.loads(c["arguments"])==actual["arguments"] and output["ok"]
    usages = [e["usage"] for e in ev if e["type"]=="model_used"]
    assert len(usages)==2 and usages[1]["attempt_accounting"]["fully_reported"]==0
    assert usages[0]["attempt_accounting"]["fully_reported"]==1
    assert metered.price(receipt["usage"])["high"]==receipt["high"]
    frames=[dict(type="response.output_item.done",output_index=i,item=c) for i,c in enumerate(calls)]
    frames.append(dict(type="response.completed",response={"id":"local_replay","usage":receipt["usage"]}))
    return "".join("data: "+json.dumps(e)+"\n\n" for e in frames).encode()


class Boundary:
    def __init__(self, root, work, prior, live):
        self.root,self.work,self.live=root,work,live
        self.prior=prior
        self.source=root/"measured"/RESUME
        self.frozen=[p.load_json(self.source/f"cold/q{i}.json") for i in range(2)]
        self.local_response=frozen_response(self.source,self.frozen[1],prior[-1])
        self.rebuilt=[]
        self.seen={(e["session"],e["index"]) for e in prior[1::2]}
        self.counts={trial.identity(*job):0 for job in JOBS}

    def request(self, session, index, q, token):
        if session not in self.counts or not 0<=index<3 or self.counts[session]!=index:
            raise RuntimeError("outside remaining decision allowance")
        self.counts[session]+=1
        if index==0:
            assert sources(self.work/session/"project")==sources(self.root/"panel1"/session/"project")
        if session==RESUME and index<2:
            self.rebuilt.append(q)
            normalized=compare(self.frozen[:index+1],self.rebuilt)
            if index==0:
                return self.local_response
            before,now=trial.inspect(self.frozen[1],"reverse"),trial.inspect(q,"reverse")
            assert before["remaining"]==now["remaining"]==2
            assert not now["current"] and not now["transfer"] and all(now["labels"])
            p.write_json(self.work/"boundary.json",dict(
                original_second=Q1_HASH,rebuilt_second=p.digest(self.work/session/"cold/q1.json"),
                pair_after_comparison=normalized,matched=True,local_first_response_count=1,
                remaining=now["remaining"],cache_key_reused=False))
        marker=(session,index)
        if marker in self.seen or len(self.seen)>=17:
            raise RuntimeError("duplicate or out-of-scope request")
        self.seen.add(marker)
        limit=q["max_output_tokens"]
        assert limit in (512,2048)
        with patch.object(metered,"MAX_OUT",limit):
            wire=json.loads(metered.encode(q,trial.MODEL,token))
            assert wire["input"]==q["input"] and wire["tools"]==metered.wire_tools(q["tools"])
            if self.live is not None:
                with patch.object(metered,"LIMIT",CEILING):
                    return self.live.request(session,index,q,token)
        if index==(1 if session==RESUME else 0):
            return trial.script(index,[trial.read(trial.CURRENT),trial.read(trial.EXTRA)])
        return trial.script(index,[])


def verify(folder,prior):
    row=p.load_json(folder/"record.json")
    cold=row["stages"]["cold"]
    name=folder.name
    ready=next(e for e in read_ledger(folder/"cold/native.jsonl") if e["kind"]=="session_ready")
    task=next(e["task_id"] for e in previous_audit.events(folder/"seed/native.jsonl") if e["type"]=="focus_changed")
    assert ready["resumed_from_checkpoint"] and ready["snapshot"]["focus_task_id"]==task and cold["resumed"]
    records=read_ledger(folder.parent/"ledger.jsonl")
    seq=[v for v in records if v["session"]==name]
    if name==RESUME:
        assert not any(e["index"]==0 for e in seq)
        seq=prior[-2:]+seq
    assert 0<len(seq)==2*len(cold["used"])<=6
    assert len(seq)==2*len(p.load_json(folder/"packets.json")["cold"])
    for i,(a,b,native) in enumerate(zip(seq[::2],seq[1::2],cold["used"],strict=True)):
        assert a["stage"]=="reserved" and b["stage"]=="reported" and a["wire_sha"]==b["wire_sha"]
        assert a["index"]==b["index"]==i and a["session"]==b["session"]==name
        assert b["models"]==[trial.MODEL] and b["tiers"]==["default"] and b["project_match"]
        assert a["reserve"]>=b["high"]==b["low"]==metered.price(b["usage"])["high"]
        assert (native["input_tokens"],native["output_tokens"],native["cached_input_tokens"])==(
            b["input"],b["output"],b["cached"])
        assert native["attempts"]==1 and native["retries"]==0 and native["attempt_accounting"]["fully_reported"]==1
    if cold["failures"]:
        assert set(cold["failures"]).issubset({"runtime","run_budget"})
    return seq[1::2]


async def main(args):
    root=args.root.resolve(strict=True)
    binary=args.binary.resolve(strict=True)
    prior=original(root,binary)
    if args.live:
        dry=p.load_json(root/"offline7"/"boundary.json")
        assert dry["matched"] and dry["remaining"]==2 and dry["original_second"]==Q1_HASH
    work=root/("confirmed7" if args.live else "offline7")
    live=None
    if args.live:
        import connection
        from transport import VerifiedConnection
        # Retain failed GET-only attempts separately. An existing job or
        # even a single reservation must preclude a restart of this batch.
        prior_setup=root/"supplement7"
        if prior_setup.exists():
            assert list(prior_setup.iterdir())==[prior_setup/"ledger.jsonl"]
            assert (prior_setup/"ledger.jsonl").stat().st_size==0
        assert not work.exists()
        gates=root/"preflight7"
        gates.mkdir(exist_ok=True)
        assert all(x.stat().st_size==0 for x in gates.glob("*/ledger.jsonl"))
        gate=gates/f"get-{len(list(gates.iterdir()))}"
        gate.mkdir()
        with patch.object(connection,"Connection",VerifiedConnection):
            live=connection.PersistentRelay(args.env_file,gate,SPENT)
        work.mkdir()
        live.journal=work/"ledger.jsonl"
        live.journal.touch(exist_ok=False)
        live.seen.update((e["session"],e["index"]) for e in prior[1::2])
    else:
        work.mkdir()
    try:
        bridge=Boundary(root,work,prior,live)
        for case,flag in JOBS:
            name=trial.identity(case,flag)
            folder=work/name
            record=await trial.run(binary,folder,case,flag,relay=bridge)
            assert record["at_start"]==p.load_json(root/"panel1"/name/"record.json")["at_start"]
            if args.live:
                verify(folder,prior)
            else:
                assert record["stages"]["cold"]["answers"] and not record["stages"]["cold"]["failures"]
            print("closed",name,flush=True)
        assert len(bridge.rebuilt)==2
    finally:
        if live:
            live.close()


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    cli.add_argument("--binary",type=Path,required=True)
    cli.add_argument("--root",type=Path,required=True)
    cli.add_argument("--live",action="store_true")
    cli.add_argument("--env-file",type=Path)
    asyncio.run(main(cli.parse_args()))
