"""Shuffle version labels before looking at the two-turn outputs."""
import argparse
from pathlib import Path
from random import SystemRandom

from open_case import ARMS, HERE, p, read_ledger


def mask(source):
    items=[]
    for name in ARMS:
        folder=source/name
        data=p.load_json(folder/"record.json")
        replies=[]
        for i,row in enumerate(data["stages"]):
            events=[e["event"]["event"] for e in read_ledger(folder/str(i)/"native.jsonl") if e["kind"]=="event"]
            actual=[e["content"] for e in events if e["type"]=="assistant_message"]
            assert actual==row["answers"]
            replies.append(actual)
        items.append((name,{"answers":replies}))
    SystemRandom().shuffle(items)
    mapping={}
    for i,(arm,row) in enumerate(items,1):
        row["id"]=f"A{i}"
        mapping[arm]=row["id"]
    assert not (source/"map.json").exists() and not (HERE/"blind.json").exists()
    p.write_json(source/"map.json",mapping)
    p.write_json(HERE/"blind.json",[doc for _,doc in items])


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    cli.add_argument("--work",type=Path,required=True)
    mask(cli.parse_args().work)
