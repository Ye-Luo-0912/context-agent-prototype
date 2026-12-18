"""Store only case and assistant text in the grading deck. No supplier calls."""
import argparse
from pathlib import Path
import secrets
from reply_cases import ORDER, HERE, p
from measure_replies import charges


def mask(root):
    cases=[]
    for case,mode in ORDER:
        name=case+"-"+mode
        rows=p.load_json(root/name/"record.json")["stages"]
        assert len(rows)==12
        entries=charges(root/"ledger.jsonl",name,rows[-1])
        assert len(entries)==len(p.load_json(root/name/"receipts.json"))
        cases.append((name,case,rows[-1]["answers"]))
    secrets.SystemRandom().shuffle(cases)
    mapping={f"D{i:02}":n for i,(n,_,_) in enumerate(cases,1)}
    deck=[dict(id=k,case=c,answers=a)for k,(_,c,a)in zip(mapping,cases,strict=True)]
    assert not (root/"labels.json").exists() and not (HERE/"answers.json").exists()
    p.write_json(root/"labels.json",mapping)
    p.write_json(HERE/"answers.json",deck)


if __name__=="__main__":
    cli=argparse.ArgumentParser()
    cli.add_argument("--work",type=Path,required=True)
    mask(cli.parse_args().work.resolve(strict=True)/"measured")
