"""Shuffle delivered text before scoring and keep the joining keys out of the review file."""
import argparse
from pathlib import Path
from random import SystemRandom

from finish import HERE, JOBS, p, previous_audit, trial


def mask(work):
    batch=[]
    for case, flag in JOBS:
        name=trial.identity(case,flag)
        folder=work/name
        native=previous_audit.events(folder/"cold/native.jsonl")
        answers=[e["content"] for e in native if e["type"]=="assistant_message"]
        row=p.load_json(folder/"record.json")["stages"]["cold"]
        assert answers==row["answers"]
        batch.append((name,{"case":case,"answer":answers}))
    keys={}
    SystemRandom().shuffle(batch)
    for i,(name,item) in enumerate(batch,5):
        item["id"]=f"B{i}"
        keys[name]=item["id"]
    dest=HERE/"blind.json"
    assert not (work/"keys.json").exists() and not dest.exists()
    p.write_json(work/"keys.json",keys)
    p.write_json(dest,[item for _,item in batch])


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    a=argparse.ArgumentParser()
    a.add_argument("--work",type=Path,required=True)
    mask(a.parse_args().work)
