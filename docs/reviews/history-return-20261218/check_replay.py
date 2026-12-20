"""Verify complete native packets, typed consumption and original tool sequences offline."""
import argparse
from pathlib import Path
import re

from fixed_replay import fixed_actions as fixed
from fixed_actions import p
from measure_hypotheses import read_ledger

HERE=Path(__file__).resolve().parent


def check(folder,row):
    native=read_ledger(folder/"native.jsonl")
    events=[e["event"]["event"] for e in native if e["kind"]=="event"]
    assert next(x for x in native if x["kind"]=="session_ready")["resumed_from_checkpoint"]
    acks=[e["ack"] for e in events if e["type"]=="context_consumed"]
    sends=[e["context"] for e in events if e["type"]=="model_dispatch_recorded_v1"]
    selected=[e["selected"] for e in events if e["type"]=="context_prepared"]
    assert len(acks)==len(sends)==len(selected)==3
    assert all(a==s for a,s in zip(acks,sends))
    assert any(t["type"]=="turn_completed" for t in events)
    assert fixed.actions(folder.parent)==[c for step in fixed.PLAN[row["trace"]] for c in step]
    all_packets=[]
    identifiers={}
    for i,ack in enumerate(acks):
        q=p.load_json(folder/f"q{i}.json")
        messages=q["input"]
        txt="\n".join(t["content"] for t in messages if t.get("role")=="user" and isinstance(t.get("content"),str))
        all_text="\n".join((t.get("content") or t.get("output") or "") for t in messages)
        if i==2:
            assert all((folder.parent/"project"/f).read_text("utf8").strip() in all_text
                       for f in (fixed.CURRENT,fixed.EXTRA))
        emitted=[]
        refs=[]
        for j in range(8):
            path=f"other/memo-{j}.txt"
            lines=(folder.parent/"project"/path).read_text("utf8").splitlines()
            whole=all(line in all_text for line in lines)
            if whole:
                emitted.append(j)
            for line in txt.splitlines():
                if f"path={path} " in line and line.startswith("context://run/"):
                    reference=line.split(" | ")[0].rsplit("/",1)[1]
                    assert reference in ack["external_item_ids"]
                    assert identifiers.setdefault(j,reference)==reference
                    refs.append(j)
            if j in identifiers:
                id=identifiers[j]
                assert (id in ack["item_ids"])==whole
                assert (id in ack["external_item_ids"])==(j in refs)
                assert id not in ack["foreground_item_ids"]
                if not whole:
                    assert all(id!=e["item_id"] for e in selected[i])
                else:
                    score=next(x["breakdown"] for x in selected[i] if x["item_id"]==id)
                    assert score["focus_match"]==0 and abs(score["entity_affinity"]-0.18)<1e-5
        assert emitted==row["packets"][i]["full_unrelated_logs"]
        exposed=[x["path"] for x in ack["file_body_windows"]]
        expected=sorted(fixed.PATHS) if row["trace"]=="archives" and i else []
        assert sorted(exposed)==expected
        assert all(w["complete"] and w["covers_file"] for w in ack["file_body_windows"])
        all_packets.append({"body":emitted,"memo_refs":sorted(refs),"native_reads":len(exposed),
                            "selected_chars":row["packets"][i]["selected_chars"],
                            "input_json_bytes":row["packets"][i]["input_json_bytes"]})
    return all_packets


def collect(root):
    results=[]
    for where in ("before","after"):
        for row in p.load_json(root/where/"summary.json"):
            label=row["trace"]+("-linked" if row["linked"] else "-base")
            folder=root/where/label
            reports=check(folder/"cold",row)
            if row["trace"]=="archives":
                assert all(z["body"]==([0,1] if where=="before" else []) for z in reports[1:])
                if where=="after":
                    assert all({0,1}<=set(z["memo_refs"]) for z in reports[1:])
            else:
                assert all(not z["body"] for z in reports)
            results.append({"binary":p.load_json(folder/"record.json")["binary"],
                            "version":where,"trace":label,"requests":reports})
    assert len(results)==8
    return results


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    cli.add_argument("--work",type=Path,required=True)
    args=cli.parse_args()
    print("Verified",len(collect(args.work)),"fixed-action sessions")
