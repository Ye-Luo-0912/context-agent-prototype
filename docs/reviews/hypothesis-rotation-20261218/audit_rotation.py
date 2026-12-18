"""Recheck native messages, custody, acknowledgements and billing. No transport."""
import argparse
from pathlib import Path
import json
import re
import sys
from unittest.mock import patch

from pairs import billed, CASES, observe
from remaining import CAP, TIME
import rotation as rot
from rotation import p, read_ledger, HERE, IDEA, VIEW
import runpy
_original = runpy.run_path(str(rot.PRIOR/"audit.py"))
native_matches, timeline = _original["native_matches"], _original["timeline"]
sys.path.insert(0, str(HERE.parent/"view-evidence-20261218"))
from local_summary import tests


def check(folder, expected, live=False):
    doc = p.load_json(folder/"record.json")
    assert doc["binary"] == expected
    rows = doc["records"]
    assert len(rows) in (12, 13)
    case, arm = folder.name.split("-")
    short = len(rows) == 12
    assert short == (case in ("ideas", "off", "mixed", "other"))
    steps = list(rot.trace(short, case))
    saved = []
    receipts = 0
    work = 0
    count = 0
    task = None
    retained = []
    for i, row in enumerate(rows):
        stage = folder/str(i)
        ev, start = timeline(stage)
        if i:
            assert start["resumed_from_checkpoint"] and start["snapshot"]["focus_task_id"] == task
        else:
            task = next(e["task_id"] for e in ev if e["type"] == "focus_changed")
        acks = [e["ack"] for e in ev if e["type"] == "context_consumed"]
        assert [e["content"] for e in ev if e["type"] == "assistant_message"] == row["answer"]
        assert not row["failures"] and len(row["answer"]) == 1
        assert [e["usage"] for e in ev if e["type"] == "model_used"] == row["usage"]
        assert len(acks) == len(row["requests"]) == len(row["usage"])
        done = [(e["call"]["name"].replace(".", "_"), e["call"]["arguments"])
                for e in ev if e["type"] == "tool_started"]
        if i < len(steps):
            assert steps[i][1] == done and all(row["ok"])
        else:
            assert all(p.digest(folder/"p"/name) == digest for name,digest in row["hashes"].items())
        noise = 0 < i < len(steps) if short else 1 < i < len(steps)
        for j, (ack, info) in enumerate(zip(acks,row["requests"],strict=True)):
            q = p.load_json(stage/f"q{j}.json")
            assert q["model"] == rot.trial.MODEL and q["max_output_tokens"] == 512
            assert q["reasoning"] == {"effort":"low"}
            assert info == (observe(q) if live else rot.inspect_packet(q))
            text = json.dumps(q["input"], ensure_ascii=False)
            if noise:
                count += 1
                retained.append(info["view"] or info["idea"])
                work += sum(len(m.get("output") or "") for m in q["input"] if m.get("type")=="function_call_output")
                if j == 1:
                    topic = rot.TOPICS[i - (1 if short else 2)]
                    receipts += text.count(topic+" checklist ")
                if case in (*rot.CHANGES,"clock"):
                    assert not info["idea_prefix"] and not info["view_prefix"]
                    assert "11:50" not in text and "12:12" not in text and "12:13" not in text
            if i == len(steps):
                for attr, answer in [("idea",IDEA), ("view",VIEW)]:
                    hits = [m for m in q["input"] if isinstance(m.get("content"), str)
                            and answer in m["content"]]
                    if info[attr]:
                        assert len(hits) == 1 and hits[0]["role"] == "user"
                        ident = info[attr+"_id"]
                        assert ident and ident in ack["item_ids"] and ident not in ack["external_item_ids"]
                if j == 0:
                    assert len(q["tools"]) == 6
                    if case in (*rot.CHANGES, "clock"):
                        assert info["view"] == info["old_time"] == info["view_prefix"] == (arm=="candidate")
                        assert info["old_split"] == info["view"] and not info["idea_prefix"]
                        assert not info["alternatives"] and (("12:13" in text) == (arm=="candidate"))
                        with patch.dict(rot.CHANGES, clock=TIME):
                            assert q["input"][-1]["content"] == rot.update(case) + " What should we tell the team?"
                saved.append({k: info[k] for k in ("idea","view","alternatives","idea_prefix",
                                                  "view_prefix","old_time","working")})
    assert count == 20 and receipts == 400
    return dict(noise_requests=count, receipt_rows=receipts, search_output_chars=work,
                old_full_in_noise=sum(retained), followup=saved)


def local(work, logs, linux):
    binaries = dict(base=linux/"base",candidate=linux/"candidate")
    if work != linux:
        binaries = dict(base=work.parent/"history-return-20261218/candidate.exe",candidate=logs/"candidate.exe")
    rot.verify(work/"dry", binaries)
    with patch.object(rot, "CHANGES", {"clock":TIME}):
        rot.verify(work/"clock-pair", binaries)
    artifacts = {k:p.digest(v) for k,v in binaries.items()}
    rows = {}
    for case in [*rot.CHANGES,*rot.CONTROLS,"clock"]:
        root = work/("clock-pair" if case == "clock" else "dry")
        for arm in binaries:
            name=case+"-"+arm
            rows[name] = check(root/name, artifacts[arm])
    for name, row in rows.items():
        case, arm = name.split("-")
        first = row["followup"][0]
        if case == "ideas":
            assert first["idea"] == first["alternatives"] == (arm=="candidate")
        if case in ("off", "mixed", "other"):
            assert not first["idea"]
    regression = tests(logs/"tests.log")
    assert regression["suites"] == 21 and not regression["failed"]
    assert "Finished" in (logs/"lint.log").read_text("utf-8")
    return dict(binaries=artifacts, tests=regression, rows=rows)


KEYS = ("input","cached","written","output","reasoning","high","milliseconds")


def live(work, binaries):
    prior = billed(work)
    root = work/"pairs"
    labels = p.load_json(root/"map.json")
    marks = p.load_json(HERE/"marks.json")
    answers = {e["label"]:e for e in p.load_json(HERE/"blind.json")}
    assert len(answers) == len(labels) == len(marks) == 6
    ledger = read_ledger(root/"ledger.jsonl")
    costs = {}
    total = prior
    ids = {read_ledger(work/"remaining/ledger.jsonl")[1]["request_hash"]}
    for a,b in zip(ledger[::2],ledger[1::2],strict=True):
        assert total + a["reserve"] <= CAP
        assert b["request_hash"] not in ids
        ids.add(b["request_hash"])
        assert (a["wire_sha"],a["index"],a["session"]) == (b["wire_sha"],b["index"],b["session"])
        assert b["project_match"] and b["tiers"] == ["default"]
        assert b["usage"]["input_tokens_details"]["cache_write_tokens_details"]["ttl_12h_tokens"] == 0
        fresh = b["input"] - b["cached"] - b["written"]
        assert fresh >= 0 and b["high"] == fresh*80 + b["written"]*100 + b["cached"]*4 + b["output"]*400
        total += b["high"]
        costs.setdefault(a["session"],[]).append((a,b))
    assert list(costs) == [f"{c}-{a}" for c,a in CASES]
    rows = {}
    for case,arm in CASES:
        name = case+"-"+arm
        folder = root/name
        record = p.load_json(folder/"record.json")
        dry = work/("clock-pair" if case=="clock" else "dry")/name
        original = p.load_json(dry/"record.json")
        assert record["binary"] == original["binary"] == binaries[arm]
        assert record["limit"] == original["limit"] == 28
        for j,(a,b) in enumerate(zip(record["records"],original["records"],strict=True)):
            assert a["hashes"] == b["hashes"]
            if j < 12:
                assert a["answer"] == b["answer"] and a["calls"] == b["calls"]
        follow = record["records"][-1]
        rot.check_turn(root,name,follow)
        facts = check(folder,binaries[arm],True)
        label, = [k for k,v in labels.items() if v==name]
        assert answers[label]["case"] == case and answers[label]["text"] == follow["answer"][0]
        events,_ = timeline(folder/"12")
        bills = []
        for i,((a,b),usage) in enumerate(zip(costs[name],follow["usage"],strict=True)):
            q = p.load_json(folder/"12"/f"q{i}.json")
            native_matches(q,usage,b,a)
            bills.append({k:b[k] for k in (*KEYS,"wire_sha")})
        rows[name] = dict(label=label, grade=marks[label], visible=facts["followup"],
                          tools=follow["calls"], ok=follow["ok"],
                          reviews=sum(e["type"]=="autonomous_execution_reviewed" for e in events),
                          bills=bills)
    totals = {}
    for arm in ("base","candidate"):
        group=[v for k,v in rows.items() if k.endswith("-"+arm)]
        charges=[e for g in group for e in g["bills"]]
        cold=[g["bills"][0] for g in group]
        amounts=lambda bs: {k:sum(e[k] for e in bs) for k in KEYS}
        totals[arm]=dict(requests=len(charges), all=amounts(charges), cold_first=amounts(cold),
                         reviews=sum(g["reviews"] for g in group))
    assert total == prior+sum(v["all"]["high"] for v in totals.values())
    paid=read_ledger(work/"remaining/ledger.jsonl")
    failed=work/"remaining/change-candidate"
    native_matches(p.load_json(failed/"12/q0.json"),p.load_json(failed/"record.json")["records"][-1]["usage"][0],paid[1],paid[0])
    return dict(known_previous_plus_reservations=rot.USED, unknown_reserved=2405400,
                interrupted_paid={k:paid[1][k] for k in KEYS},
                previous_with_both_stops=prior, paired_price=total-prior, total_with_reservations=total,
                cap=CAP, journal=p.digest(root/"ledger.jsonl"), totals=totals, pairs=rows)


def main(args):
    win=local(args.work,args.logs,args.ubuntu)
    linux=local(args.ubuntu,args.ubuntu,args.ubuntu)
    assert win["rows"]==linux["rows"]
    measurements=live(args.work,win["binaries"])
    controls=dict(windows=win,ubuntu={k:v for k,v in linux.items() if k!="rows"},
                  identical_local_rows=True)
    for name,result in (("controls",controls),("measurements",measurements)):
        path=HERE/(name+".json")
        if args.write:
            assert not path.exists()
            p.write_json(path,result)
        else:
            assert p.load_json(path)==result
        print(name,"verified")


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    for arg in ("--work","--logs","--ubuntu"):
        cli.add_argument(arg,type=Path,required=True)
    cli.add_argument("--write",action="store_true")
    main(cli.parse_args())
