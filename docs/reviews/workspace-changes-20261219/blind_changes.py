"""Strip arm and usage. Only public text and the independent case condition are graded."""
import argparse
import secrets
from pathlib import Path
from changes import ORDER, HERE, p
from live_changes import charges


def mask(root,order,destination):
    deck=[]
    for kind,mode in order:
        name=kind+"-"+mode
        rows=p.load_json(root/name/"record.json")["stages"]
        assert len(rows)==12
        results=charges(root/"ledger.jsonl",name,rows[-1])
        assert len(results)==len(p.load_json(root/name/"receipts.json"))
        deck.append((name,kind,rows[-1]["answers"]))
    secrets.SystemRandom().shuffle(deck)
    mapping={f"W{i:02}":name for i,(name,_,_) in enumerate(deck,1)}
    samples=[dict(id=k,case=c,answers=a) for k,(_,c,a) in zip(mapping,deck,strict=True)]
    assert not destination.exists() and not (root/"labels.json").exists()
    p.write_json(root/"labels.json",mapping)
    p.write_json(destination,samples)


if __name__=="__main__":
    cli=argparse.ArgumentParser()
    cli.add_argument("--work",type=Path,required=True)
    mask(cli.parse_args().work/"measured",ORDER,HERE/"answers.json")
