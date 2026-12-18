"""Final offline verification. No provider, credential or online action."""
import argparse
from pathlib import Path
import json

import inspect_recall as audit
import stopped
import last_recall as tail
from case import HERE, ARMS, START, CAP, p, old


def real(work,binary):
    used,original,_=stopped.audit(work)
    journal=work/"measured/ledger.jsonl"
    supplement=work/"last/ledger.jsonl"
    ids=set()
    v0,first=audit.verify_charges(journal,START,CAP,ids)
    v1,last=audit.verify_charges(supplement,v0,tail.CAP,ids)
    assert used==v0 and len(first)==17 and len(last)==1 and len(ids)==18
    assert list(last)==[(stopped.NAME,1)] and not first.keys() & last.keys()
    def folder(name):
        return work/("last" if name==stopped.NAME else "measured")/name
    for attempt in ("last-local","last"):
        root=work/attempt
        rebuilt=[p.load_json(root/stopped.NAME/"12"/f"q{i}.json") for i in range(2)]
        for n in (1,2):
            assert old.old.compare(original[:n],rebuilt[:n])==tail.NORMALIZED[n-1]
        assert p.load_json(root/"boundary.json")["first_forward"]==1
    deck=p.load_json(HERE/"first-eight.json")
    assert deck["answers"]==p.load_json(HERE/"blind.json")[:8]
    assert deck["marks"]=={k:v for k,v in p.load_json(HERE/"marks.json").items() if k!="S9"}
    assert p.load_json(work/"measured/map.json")["S9"]==stopped.NAME
    results=audit.score(work,p.digest(binary),first|last,folder,tail.CAP)
    assert results["total_with_reservations"]==v1
    for case,mode in ARMS:
        name=case+"-"+mode
        row=results["rows"][name]
        assert row["tools"]==["search.grep","task.manage"] and all(row["tool_success"])
        assert row["signed_requests"]==row["old_requests"]==[1]
        assert len(row["observations"])==2
        assert row["full_reply"]==(mode=="investigate") and not row["fetched"]
        assert row["observations"][1]["lookup_available"]
        assert row["observations"][1]["preview"]==(mode!="reference")
        assert row["observations"][1]["history_unverified"]==(mode!="investigate")
        q=p.load_json(folder(name)/"12/q1.json")
        calls=[m for m in q["input"] if m.get("type")=="function_call"]
        call,=calls
        assert call["name"]=="search_grep"
        row["query"]=json.loads(call["arguments"])
        assert row["query"]["pattern"]=="VR-582"
        if mode=="reference":
            dialogue="\n".join(m["content"] for m in q["input"] if m.get("role")=="user")
            assert not any(term in dialogue for term in ("12:13","25 minutes","4 minutes","3 minutes"))
    return results | dict(
        original_ledger=p.digest(journal), added_ledger=p.digest(supplement),
        stopped_after=v0, local_search_replay=stopped.NAME, supplementary_label="S9",
        normalized_requests=tail.NORMALIZED, same_cache_key_for_supplement=False,
        reported_generations=len(ids))


def main(args):
    base=args.work.parent/"hypothesis-rotation-20261218/candidate.exe"
    binary=args.logs/"candidate.exe"
    windows=audit.local(args.work,args.logs,binary,base)
    ubuntu=audit.local(args.ubuntu,args.ubuntu,args.ubuntu/"candidate",args.ubuntu/"base")
    assert windows["rows"]==ubuntu["rows"]
    controls=dict(windows=windows,ubuntu={k:v for k,v in ubuntu.items() if k!="rows"},identical_local_rows=True)
    for name,data in (("controls",controls),("measurements",real(args.work,binary))):
        path=HERE/(name+".json")
        if args.write:
            assert not path.exists()
            p.write_json(path,data)
        assert p.load_json(path)==json.loads(json.dumps(data))
        print(name,"verified")


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    for name in ("--work","--logs","--ubuntu"):
        cli.add_argument(name,required=True,type=Path)
    cli.add_argument("--write",action="store_true")
    main(cli.parse_args())
