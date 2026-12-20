"""Audit the two original trial ledgers and the recovered boundary. Offline only."""
import argparse
import json
from pathlib import Path

from finish import (
    CEILING, HERE, JOBS, PREVIOUS, PRIOR_HASH, Q1_HASH, RESUME, SPENT,
    billing, compare, metered, original, p, previous_audit, read_ledger, sources, trial, verify,
)

NEW_HASH="982b8160864e38c63ebd2c5011990054cebe266c075a3536d5e038678cab75af"
METRICS=("input","cached","written","output","reasoning","high","milliseconds")


def summarize(calls):
    data={k:sum(r[k] for r in calls) for k in METRICS}
    data["requests"]=len(calls)
    data["uncached_nonwrite"]=data["input"]-data["cached"]-data["written"]
    return data


def account(before,after):
    assert len(before)==18 and 0<len(after)<=16
    spent=SPENT
    seen=set()
    for ledger in (before,after):
        for a,b in zip(ledger[::2],ledger[1::2],strict=True):
            assert a["stage"]=="reserved" and b["stage"]=="reported"
            assert (a["session"],a["index"],a["wire_sha"])==(b["session"],b["index"],b["wire_sha"])
            key=(b["session"],b["index"])
            assert key not in seen and 0<=b["index"]<3
            seen.add(key)
            assert b["models"]==[trial.MODEL] and b["tiers"]==["default"] and b["project_match"]
            assert b["stop"]=="response.completed" and b["high"]==b["low"]<=a["reserve"]
            details=b["usage"]["input_tokens_details"]["cache_write_tokens_details"]
            assert details["ttl_12h_tokens"]==0 and details["ttl_30m_tokens"]==b["written"]
            assert b["input"]>=b["cached"]+b["written"]
            independent=80*(b["input"]-b["cached"]-b["written"])+4*b["cached"]+100*b["written"]+400*b["output"]
            assert b["high"]==independent==metered.price(b["usage"])["high"]
            if ledger is after:
                assert b["session"] in {trial.identity(*x) for x in JOBS} and key!=(RESUME,0)
                assert spent+a["reserve"]<=CEILING
                spent+=independent
    settled=before[1::2]+after[1::2]
    assert len({r["request_hash"] for r in settled})==len({r["wire_sha"] for r in settled})==len(settled)
    assert spent<=CEILING
    return spent,settled


def read_choice(folder):
    actions=[]
    n=0
    for e in previous_audit.events(folder/"cold/native.jsonl"):
        if e["type"]=="model_started":
            n+=1
        if e["type"]=="tool_started":
            c=e["call"]
            args={k:v for k,v in c["arguments"].items() if k in
                  ("path","op","query","pattern","path_pattern","ignore_case","limit","start_line","end_line")}
            actions.append(dict(request=n,name=c["name"],args=args))
    return actions


def evidence(folder,index):
    q=p.load_json(folder/f"cold/q{index}.json")
    project=folder/"project"
    text="\n".join(str(m.get("output") or m.get("content") or "") for m in q["input"]
                   if m.get("role")=="user" or m.get("type")=="function_call_output")
    entire=[]
    for path in sorted((project/"other").glob("memo-*.txt")):
        if all(s in text for s in path.read_text("utf-8").splitlines()):
            entire.append(path.name)
    lines=[(project/path).read_text("utf-8").strip() in text for path in (trial.CURRENT,trial.EXTRA)]
    return {"full_distractors":entire,"timeline_and_scan":lines}


def main(args):
    cache=args.root.resolve(strict=True)
    root=cache/"measured"
    extra=cache/"confirmed7"
    before=original(cache,args.binary.resolve(strict=True))
    assert p.digest(extra/"ledger.jsonl")==NEW_HASH
    after=read_ledger(extra/"ledger.jsonl")
    spent,settled=account(before,after)
    assert not (cache/"supplement7/ledger.jsonl").stat().st_size
    assert all(not f.stat().st_size for f in (cache/"preflight7").glob("*/ledger.jsonl"))
    frozen=[p.load_json(root/RESUME/f"cold/q{i}.json") for i in range(2)]
    rebuilt=[p.load_json(extra/RESUME/f"cold/q{i}.json") for i in range(2)]
    gate=p.load_json(extra/"boundary.json")
    assert compare(frozen,rebuilt)==gate["pair_after_comparison"]
    assert gate["original_second"]==Q1_HASH and gate["rebuilt_second"]==p.digest(extra/RESUME/"cold/q1.json")
    assert gate["remaining"]==2
    old_index=p.load_json(root/"blind.json")
    new_index=p.load_json(extra/"keys.json")
    scored={**p.load_json(PREVIOUS/"marks.json"), **p.load_json(HERE/"marks.json")}
    answers={v["id"]:v for f in (PREVIOUS,HERE) for v in p.load_json(f/"blind.json")}
    assert old_index[RESUME]=="B2" and scored["B2"]["pass_answer"] is None
    origins={}
    rows=[]
    all_calls=[]
    for case,flag in trial.ORDER:
        name=trial.identity(case,flag)
        new=(case,flag) in JOBS
        folder=(extra if new else root)/name
        rec,packets=previous_audit.check(folder)
        reported=verify(folder,before) if new else billing.verify(folder)
        assert reported==[r for r in settled if r["session"]==name]
        assert rec["binary"]==p.digest(args.binary)
        assert rec["case"]==case and rec["enabled"]==flag
        hashes=sources(folder/"project")
        assert hashes==origins.setdefault(case,hashes)==sources(cache/"panel1"/name/"project")
        cold=rec["stages"]["cold"]
        events=previous_audit.events(folder/"cold/native.jsonl")
        assert cold["resumed"] and not cold["failures"] and any(e["type"]=="turn_completed" for e in events)
        assert cold["answers"]==[e["content"] for e in events if e["type"]=="assistant_message"]
        grade=(new_index if new else old_index)[name]
        assert answers[grade]["case"]==case and answers[grade]["answer"]==cold["answers"] and len(cold["answers"])==1
        if name==RESUME:
            assert read_choice(folder)[:4]==read_choice(root/RESUME)
        actions=read_choice(folder)
        assert [a["name"] for a in actions]==[v[0] for v in cold["tools"]]
        assert packets["cold"][0]["remaining"]==3 and "review_counterexample" in packets["cold"][0]["tools"]
        calls=[]
        for i,(report,state) in enumerate(zip(reported,packets["cold"],strict=True)):
            from_prior=name==RESUME and i==0
            packet_folder=root/name if from_prior else folder
            packet=p.load_json(packet_folder/f"cold/q{i}.json")
            wire=trial.inspect(packet,case)
            assert wire["ids"]==state["ids"] and wire["remaining"]==state["remaining"]
            if i==0:
                assert trial.prompt(case) in json.dumps(packet["input"])
                assert packet["model"]==trial.MODEL
            assert len(metered.encode(packet,trial.MODEL,"0"*32))*100+8192*100+2048*400==next(
                v["reserve"] for v in before+after if v["stage"]=="reserved" and v["wire_sha"]==report["wire_sha"])
            row={k:report[k] for k in (*METRICS,"index","wire_sha")}
            row.update({k:wire[k] for k in ("ids","child","review","notes_bytes","remaining")})
            row.update(evidence(packet_folder,i))
            row["batch"]="new" if new and not from_prior else "prior"
            calls.append(row)
        assert not any(calls[0]["timeline_and_scan"]) and all(calls[-1]["timeline_and_scan"])
        assert not any(r["child"] or r["review"] for r in calls)
        assert not any(a["name"]=="review.counterexample" for a in actions)
        all_calls.extend(calls)
        rows.append(dict(name=name,case=case,linked=flag,blind_id=grade,answer_pass=scored[grade]["pass_answer"],
                         answer_delivered=True,tools=actions,tool_results=cold["tools"],calls=calls,total=summarize(calls)))
    assert len(all_calls)==len(settled)
    assert {x["blind_id"] for x in rows}=={"B1","B3","B4","B5","B6","B7"}
    totals={}
    for flag in (False,True):
        for shortlist in (False,True):
            chosen=[c for s in rows if s["linked"]==flag and not (shortlist and s["case"]=="reverse")
                    for c in s["calls"]]
            totals[("linked" if flag else "base")+("_without_reverse" if shortlist else "")]=summarize(chosen)
    doc=dict(model=trial.MODEL,binary=p.digest(args.binary),boundary=gate,
             original_journal=PRIOR_HASH,extra_journal=NEW_HASH,previous_with_reservations=SPENT,
             ceiling=CEILING,total_with_reservations=spent,added=summarize(after[1::2]),
             entire_trial=summarize(all_calls),totals=totals,rows=rows)
    target=HERE/"results.json"
    if target.exists():
        assert p.load_json(target)==doc
    else:
        p.write_json(target,doc)
    print("Unique supplier responses",len(settled),"including",len(after)//2,"additional")
    print("USD added",(spent-SPENT)/1e7,"occupied",spent/1e7,"remaining",(CEILING-spent)/1e7)


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    parser=argparse.ArgumentParser()
    parser.add_argument("--root",type=Path,required=True)
    parser.add_argument("--binary",type=Path,required=True)
    main(parser.parse_args())
