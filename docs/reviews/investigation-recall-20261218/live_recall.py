"""Validate the frozen predecessor and new offline comparison first. No POST without --live."""
import argparse
import asyncio
from pathlib import Path
from unittest.mock import patch

from case import ARMS, CAP, CHANGES, MODES, OUTPUT, PRIOR, START, STEPS, AUDIT
from case import metered, old, p, read_ledger, run, trial
from pairs import billed


def prior_totals(work):
    root = work.parent/"rot18"
    used = billed(root)
    report = p.load_json(PRIOR/"measurements.json")
    file = root/"pairs/ledger.jsonl"
    assert p.digest(file)==report["journal"]=="e23dd52b2ff24449901313a27a6008f2ac42f792f7d26231ae4fc9e5edd3d379"
    log = read_ledger(file)
    assert len(log)==14
    for a,b in zip(log[::2],log[1::2],strict=True):
        assert a["stage"]=="reserved" and b["stage"]=="reported"
        assert a["wire_sha"]==b["wire_sha"] and a["reserve"]>=b["high"]
        assert b["project_match"] and b["models"]==[trial.MODEL] and b["tiers"]==["default"]
        assert b["high"]==b["low"]==metered.price(b["usage"])["high"]
        used += b["high"]
    assert used == START == report["total_with_reservations"] and report["cap"]==CAP


def verify(work,binary):
    digest = p.digest(binary)
    original = {}
    for case,mode in ARMS:
        folder = work/"dry"/(case+"-"+mode)
        doc = p.load_json(folder/"record.json")
        rows = doc["records"]
        assert doc["binary"]==digest and len(rows)==13 and doc["limit"]==25+STEPS
        assert all(len(x["answers"])==1 and not x["failures"] and all(x["ok"]) for x in rows)
        assert all(AUDIT not in x["hashes"] for x in rows[:-1]) and AUDIT in rows[-1]["hashes"]
        for row in rows[2:12]:
            assert all(not info["preview"] and not info["earlier_preview"] for info in row["requests"])
        control=[(x["hashes"],x["calls"] if i<12 else None) for i,x in enumerate(rows)]
        # Tool ids are per-run and not part of the fixture.
        shape=[(h,[(t["name"],t["arguments"]) for t in (cs or [])]) for h,cs in control]
        assert shape==original.setdefault(case,shape)
        f,g,*rest=rows[-1]["requests"]
        assert not any(f[k] for k in ("preview","earlier_preview","refs","new_fact","old_input","new_in_context"))
        assert len(f["tools"])==6 and "context_manage" not in f["tools"]
        assert g["new_fact"] and g["old_input"] and not g["earlier"]
        assert g["full"]==(mode=="investigate")
        assert bool(g["refs"])==g["history_unverified"]==(mode!="investigate")
        assert g["preview"]==(mode!="reference")
        assert "context_manage" in g["tools"]
        if mode=="pull":
            assert len(rest)==1 and rest[0]["fetched"] and rest[0]["answer_tail"]
        else:
            assert not rest


class VerifiedCalls:
    def __init__(self,root,settings):
        self.root, self.settings, self.used = root,settings,START
        self.journal = root/"ledger.jsonl"
        self.journal.touch(exist_ok=False)
        self.sent = set()
        self.project = None

    def request(self,name,index,q,token):
        import connection
        from transport import VerifiedConnection
        key = name,index
        assert key not in self.sent and name in {c+"-"+m for c,m in ARMS}
        assert 0<=index<STEPS and len(self.sent)<len(ARMS)*STEPS
        assert metered.LIMIT==CAP and metered.MAX_OUT==OUTPUT
        reservation=(len(metered.encode(q,trial.MODEL,token))+8192)*100 + 400*OUTPUT
        if self.used+reservation>CAP:
            raise RuntimeError("no room for the next reservation")
        gate = self.root/f"check-{name}-{index}"
        gate.mkdir()
        with patch.object(connection,"Connection",VerifiedConnection):
            relay=connection.PersistentRelay(self.settings,gate,self.used)
        try:
            project=relay.headers["OpenAI-Project"]
            if self.project is None:
                self.project=project
            assert project==self.project
            relay.journal=self.journal
            self.sent.add(key)
            raw=relay.request(name,index,q,token)
            assert not relay.blocked and relay.used<=CAP
            self.used=relay.used
            return raw
        finally:
            relay.close()


def validate_charge(root, name, row):
    events = [e for e in read_ledger(root/"ledger.jsonl") if e["session"]==name]
    assert len(events)==2*len(row["requests"]) and events
    for i,(a,b) in enumerate(zip(events[::2],events[1::2],strict=True)):
        assert a["stage"]=="reserved" and b["stage"]=="reported"
        assert a["index"]==b["index"]==i and a["wire_sha"]==b["wire_sha"]
        assert b["project_match"] and b["models"]==[trial.MODEL] and b["tiers"]==["default"]
        assert b["stop"]=="response.completed" and b["high"]==b["low"]==metered.price(b["usage"])["high"]
    if not any(k["child"] for k in row["requests"]):
        for u,b in zip(row["usage"],events[1::2],strict=True):
            assert u["attempts"]==1 and u["retries"]==0 and u["attempt_accounting"]["fully_reported"]==1
            assert (u["input_tokens"],u["cached_input_tokens"],u["cache_write_input_tokens"],u["output_tokens"])==(
                b["input"],b["cached"],b["written"],b["output"])
    return events


async def main(args):
    work=args.work.resolve(strict=True)
    binary=args.candidate.resolve(strict=True)
    verify(work,binary)
    prior_totals(work)
    if not args.live:
        print("ready")
        return
    actual=work/"measured"
    actual.mkdir()
    relay=VerifiedCalls(actual,args.env_file)
    for case,mode in ARMS:
        rows=await run(actual,binary,case,mode,relay)
        validate_charge(actual,case+"-"+mode,rows[-1])


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    cli.add_argument("--candidate",type=Path,required=True)
    cli.add_argument("--work",type=Path,required=True)
    cli.add_argument("--live",action="store_true")
    cli.add_argument("--env-file",type=Path)
    asyncio.run(main(cli.parse_args()))
