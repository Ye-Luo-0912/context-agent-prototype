"""Offline audit. Randomize artifact order before joining treatment labels."""
import argparse
from pathlib import Path
import json
from random import SystemRandom

from live_views import ORDER, PREVIOUS, LIMIT, session, verify, read_ledger
from view_pairs import p, HERE, TARGETS, MODEL


def final(row):
    return row["stages"]["decision" if row["case"]=="Juniper" else "later"]


def mask(root):
    docs=[]
    for case,enabled in ORDER:
        name=session(case,enabled)
        folder=root/name
        target="handoff.md" if case=="Juniper" else "followup.md"
        file=folder/"project"/target
        sha=p.digest(file) if file.is_file() else None
        body=file.read_text(encoding="utf8") if file.is_file() else None
        result=final(p.load_json(folder/"record.json"))
        assert result["file_sha"]==sha
        docs.append((name,dict(case=case,sha=sha,body=body)))
    SystemRandom().shuffle(docs)
    key={}
    for i,(name,doc) in enumerate(docs,1):
        doc["id"]=f"R{i}"
        key[name]=doc["id"]
    assert not (root/"key.json").exists() and not (HERE/"masked.json").exists()
    p.write_json(root/"key.json",key)
    p.write_json(HERE/"masked.json",[v for _,v in docs])


def public(q):
    return {k:q[k] for k in ("full","lines","restored_chars","backup","new","directory","view_available","remaining")}


def evidence(root):
    costs=PREVIOUS
    ledger=read_ledger(root/"ledger.jsonl")
    assert len(ledger)<=48
    assert len({s["request_hash"] for s in ledger[1::2]})==len(ledger)//2
    for a,b in zip(ledger[::2],ledger[1::2],strict=True):
        assert costs+a["reserve"]<=LIMIT
        costs+=b["high"]
    key=p.load_json(root/"key.json")
    marks=p.load_json(HERE/"marks.json")
    masked={d["id"]:d for d in p.load_json(HERE/"masked.json")}
    assert set(key.values())==set(marks)==set(masked)
    rows=[]
    for case,enabled in ORDER:
        name=session(case,enabled)
        folder=root/name
        row=p.load_json(folder/"record.json")
        current=final(row)
        receipts=verify(row,folder)
        label=key[name]
        assert masked[label]["case"]==case and masked[label]["sha"]==current["file_sha"]
        assert all(p.digest(folder/"project"/k)==v for k,v in row["at_start"].items())
        stage="decision" if case=="Juniper" else "later"
        events=[e["event"]["event"] for e in read_ledger(folder/stage/"native.jsonl") if e["kind"]=="event"]
        actions=[]
        n=0
        for event in events:
            if event["type"]=="model_started":
                n+=1
            if event["type"]=="tool_started":
                call=event["call"]
                actions.append(dict(decision=n,tool=call["name"],args={k:v for k,v in call["arguments"].items()
                    if k in ("path","name","op","start_line","end_line","query","pattern","focus","background")}))
        assert n==len(receipts)
        assert [a["tool"] for a in actions]==[a["tool"] for a in current["tools"]]
        calls=[]
        for info,rec in zip(current["packets"],receipts,strict=True):
            calls.append(public(info)|{k:rec[k] for k in ("input","cached","written","output","reasoning","high","milliseconds","wire_sha")})
        rows.append(dict(session=name,blind=label,at_start=row["at_start"],file_pass=marks[label]["file_pass"],
                         delivered=bool(current["answers"]) and not current["failures"],
                         failure=current["failures"],answers=current["answers"],tools=actions,
                         tool_success=current["ok"],calls=calls))
    assert len(ledger)==sum(2*len(s["calls"]) for s in rows)
    for a,b in zip(rows[::2],rows[1::2]):
        assert a["at_start"]==b["at_start"]
    report=dict(binary=row["binary"],model=MODEL,prior_with_reservations=PREVIOUS,
                total_with_reservations=costs,additional=costs-PREVIOUS,rows=rows)
    if (HERE/"live.json").exists():
        assert p.load_json(HERE/"live.json")==report
    else:
        p.write_json(HERE/"live.json",report)


def local(root):
    data=[]
    for group in ("pre3","checksB"):
        for path in sorted((root/group).glob("*/record.json")):
            row=p.load_json(path)
            mode=row["mode"]
            steps=row["stages"]["decision"]
            last=steps["packets"][-1]
            initial=steps["packets"][1]
            assert initial["full"]==[True,True] and initial["view_available"]
            blocked=mode in ("changed","missing","late")
            assert all(steps["ok"]) and bool(steps["answers"])!=blocked
            assert steps["failures"]==(["run_budget"] if blocked else [])
            if mode=="regular":
                expected=[not row["enabled"]]*2
                for q in steps["packets"][2:]:
                    assert q["full"]==expected and all(q["lines"])
                    if row["enabled"]:
                        assert [s["excerpt_lines"] for s in q["directory"]["sources"]]==[[23,25],[57,59]]
                        assert all(not s["window_in_packet"] for s in q["directory"]["sources"])
                target=final(row)
                first=target["packets"][0]
                assert target["resumed"] and all(target["ok"]) and not target["failures"]
                assert first["remaining"]==4 and first["view_available"] and not first["backup"] and not first["new"]
                assert not any(first["full"])
                if row["case"]=="Willow":
                    assert first["lines"]==[row["enabled"]]*2
                    q=target["packets"][1]
                    assert all(q["full"]) and q["backup"]
                if row["case"]=="Maple":
                    assert first["lines"]==[row["enabled"],False]
                    if row["enabled"]:
                        assert first["directory"]["sources"][1]["source_state"]=="changed"
                    assert target["packets"][1]["new"] and not first["source_leaks"][1]
            if mode in ("named","scattered","unrelated","reopen"):
                assert all(last["full"])
            if mode=="one":
                assert last["full"]==[False,True] and all(last["lines"])
            if mode=="repeat":
                assert all(steps["packets"][2]["full"])
            if mode=="switch":
                assert not any(last["lines"]) and not any(last["full"])
            if mode=="reopen":
                assert not any(steps["packets"][-2]["full"])
            if mode in ("changed","missing","refresh"):
                after=steps["packets"][2]
                status=after["directory"]["sources"][1]["source_state"]
                assert status==("missing" if mode=="missing" else "changed")
                assert not after["source_leaks"][1] and not after["new"]
                assert last["new"]==(mode=="refresh")
            if mode=="pressure":
                assert not last["full"][0] and not last["full"][1] and all(last["lines"])
            if mode=="other":
                assert not any(final(row)["packets"][0]["lines"])
            data.append(dict(id=path.parent.name,decision=[public(q) for q in steps["packets"]],
                             next_start=public(final(row)["packets"][0]) if "later" in row["stages"] else None,
                             delivered=not blocked))
    assert len(data)==19
    return data


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    cli.add_argument("--root",type=Path,required=True)
    cli.add_argument("--mode",choices=("mask","evidence","local"),required=True)
    opt=cli.parse_args()
    if opt.mode=="local":
        print("Validated",len(local(opt.root)),"local controls")
    elif opt.mode=="mask":
        mask(opt.root)
    else:
        evidence(opt.root)
