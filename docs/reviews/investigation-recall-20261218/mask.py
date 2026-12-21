"""Remove arms and metering before reading the final public texts."""
import argparse
from pathlib import Path
import secrets

from live_recall import validate_charge
from case import ARMS, HERE, p


def mask(root):
    deck=[]
    for case, mode in ARMS:
        name=case+"-"+mode
        doc=p.load_json(root/name/"record.json")
        assert len(doc["records"])==13
        row=doc["records"][-1]
        validate_charge(root, name, row)
        deck.append((name,case,row["answers"]))
    secrets.SystemRandom().shuffle(deck)
    mapping={f"S{i}":name for i,(name,_,_) in enumerate(deck,1)}
    blind=[dict(id=k,case=case,answers=answers)
           for k,(_,case,answers) in zip(mapping,deck,strict=True)]
    assert not (root/"map.json").exists() and not (HERE/"blind.json").exists()
    p.write_json(root/"map.json",mapping)
    p.write_json(HERE/"blind.json",blind)


if __name__=="__main__":
    cli=argparse.ArgumentParser()
    cli.add_argument("--work",type=Path,required=True)
    mask(cli.parse_args().work/"measured")
