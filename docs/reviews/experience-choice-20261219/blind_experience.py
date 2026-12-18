"""Deliver only the public answer and case to the reviewer. No tool traces or labels."""
import argparse
from pathlib import Path
import secrets

from live_magpie import ORDER, p, charges
from packing_cases import HERE


def mask(folder,identities,targets):
    deck=[]
    for case,arm in identities:
        name=case+"-"+arm
        doc=p.load_json(folder/name/"record.json")
        assert len(doc["stages"])==12
        last=doc["stages"][-1]
        charges(folder/"ledger.jsonl",name,last)
        assert len(p.load_json(folder/name/"receipts.json"))==len(last["requests"])
        deck.append((case,name,last["answers"]))
    secrets.SystemRandom().shuffle(deck)
    mapping={f"E{j:02}":name for j,(_,name,_) in enumerate(deck,1)}
    samples=[dict(id=k,case=c,answers=a)for k,(c,_,a)in zip(mapping,deck,strict=True)]
    assert not targets.exists() and not (folder/"labels.json").exists()
    p.write_json(folder/"labels.json",mapping)
    p.write_json(targets,samples)


if __name__=="__main__":
    cli=argparse.ArgumentParser()
    cli.add_argument("--work",type=Path,required=True)
    args=cli.parse_args()
    mask(args.work/"measured",ORDER,HERE/"answers.json")
