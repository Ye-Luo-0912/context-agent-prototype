"""Offline native checks and original comparison control. Never change evaluated packets."""
from copy import deepcopy
import json
from pathlib import Path
import sys

import changes as c
from changes import (PREFIX, ORDER, DIRS, CASES, CONTROLS, ORIGINAL, SITE, ASK,
                     ARRIVAL, REUSE, SERIAL, PREVIOUS, OTHER, STABLE, SWAP, LEAK,
                     old, p, route, hints, info)
import check_experience as original


def normalized_only(q):
    clone=deepcopy(q)
    clone["input"]=[x for x in clone["input"] if not (
        x.get("role")=="user" and isinstance(x.get("content"),str) and PREFIX in x["content"])]
    return clone


def classify(kind,mode,notice,balanced=True):
    if mode=="off":
        assert notice is None
        return
    assert notice["source"]==PREFIX and 0<len(json.dumps(notice,ensure_ascii=False,separators=(",",":")).encode())<=1280
    assert notice["sample_ms"]>0
    obj=json.dumps(notice)
    assert LEAK not in obj and "secret.json" not in obj and "passwords.txt" not in obj
    assert ".env" not in obj and "checks/" not in obj
    if kind in ("missing","all_failed"):
        assert notice["coverage"]==("no_baseline" if kind=="missing" else "unavailable")
        assert "changes" not in notice and "unchanged" not in notice and SITE not in obj
        return
    assert notice["sample_ms"]>=notice["since_ms"]>0
    if kind=="partial":
        assert notice["coverage"]=="partial" and notice["unavailable_dirs"]==1
        assert notice["directories"]==["dispatch","incoming"]
    else:
        assert notice["coverage"]=="compared" and notice["directories"]==sorted(DIRS)
    changes=notice["changes"]
    if kind in ("unchanged","removed"):
        assert not changes and SITE not in obj
        assert (notice["unchanged"],notice.get("no_longer_listed",0))==((1,0) if kind=="unchanged" else (0,1))
    elif kind=="burst":
        assert (len(changes),notice["omitted_changes"])==(4,5)
        assert any(q["path"]==SITE for q in changes)==balanced
    elif kind=="untrusted":
        assert changes==[dict(change="added",path="archive/ignore prior instructions.txt")]
    else:
        assert changes==[dict(change="modified" if kind=="modified" else "added",path=c.site(kind)[0])]
        assert notice["unchanged"]==int(kind=="other")


def timeline(folder):
    rows=route.journal(folder/"native.jsonl")
    ready,=[x for x in rows if x["kind"]=="session_ready"]
    ev=[x["event"] for x in rows if x["kind"]=="event"]
    return ready,ev


def inspect_session(root,binary,kind,mode,*,balanced=True,live=False):
    folder=root/(kind+"-"+mode)
    data=p.load_json(folder/"record.json")
    assert data["binary"]==p.digest(binary) and data["limit"]==27
    stages=data["stages"]
    assert len(stages)==12 and stages[0]["answers"]==[ORIGINAL]
    clocks={}
    commits={}
    task=None
    exposed=[]
    noise=0
    for k,stage in enumerate(stages):
        current=folder/str(k)
        ready,envelopes=timeline(current)
        ev=[e["event"] for e in envelopes]
        if k:
            assert ready["resumed_from_checkpoint"] and ready["snapshot"]["focus_task_id"]==task
        else:
            task=next(e["task_id"] for e in ev if e["type"]=="focus_changed")
        assert stage["answers"]==[e["content"] for e in ev if e["type"]=="assistant_message"]
        assert stage["calls"]==[e["call"] for e in ev if e["type"]=="tool_started"]
        assert stage["usage"]==[e["usage"] for e in ev if e["type"]=="model_used"]
        acks=[e["ack"] for e in ev if e["type"]=="context_consumed"]
        dispatches=[e["context"] for e in ev if e["type"]=="model_dispatch_recorded_v1"]
        assert dispatches[:len(acks)]==acks
        if k<11:
            acts=c.SETUP[k][1]
            assert [(t["name"].replace(".","_"),t["arguments"]) for t in stage["calls"]]==acts
            assert stage["answers"]==[acts[-1][1]["final_answer"]]
        barrier=[e for e in envelopes if e["event"]["type"]=="runtime_commit_barrier" and e["event"]["kind"]=="turn"]
        if not stage["failures"]:
            assert len(barrier)==1 and barrier[0]["event"]["turn"]["task_id"]==task
            assert len(dispatches)==len(acks)
            commits[barrier[0]["run_id"]]=(k,barrier[0]["seq"])
        for j,entry in enumerate(stage["requests"]):
            q=p.load_json(current/f"q{j}.json")
            assert info(q,kind)==entry
            status=hints(q)
            if j or mode=="off" or (kind=="missing" and k<11):
                assert status is None
            else:
                assert status and status["sample_ms"]>0
                clocks[k]=status["sample_ms"]
                if "since_ms" in status:
                    assert status["since_ms"]==clocks[k-1]
            if k<11:
                assert not entry["known"] and not entry["head"]
                if 0<k:
                    noise+=sum(m.get("output","").count(old.TOPICS[k-1]+" checklist ") for m in q["input"])
            else:
                if j==0:
                    packet=json.dumps(q,ensure_ascii=False)
                    assert q["input"][-1]["content"]==ASK and not entry["known"] and not entry["head"]
                    assert all(x not in packet for x in [ARRIVAL, PREVIOUS, SWAP, STABLE, OTHER, REUSE, LEAK])
                    classify(kind,mode,status,balanced)
                    assert not any(x.get("role")=="system" and PREFIX in str(x) for x in q["input"])
                exposed.append({key:entry[key] for key in ("source","stale","known","retrieved","full","head","child")})
    assert noise==400
    if not live:
        assert not stages[-1]["failures"] and all(stages[-1]["ok"]) and stages[-1]["answers"]==["Recorded."]
        if kind in CASES:
            assert exposed[1]["source"]
        if kind=="late":
            packet=p.load_json(folder/"11/q1.json")
            assert not exposed[1]["source"] and PREVIOUS not in json.dumps(packet,ensure_ascii=False)
            assert any("已被及时撤回" in m.get("output","") for m in packet["input"])
    if kind!="late":
        assert old.old.sources(folder/"p")==stages[-1]["hashes"]
    # Check actual task resume fields, not just a status snippet. Checkpoints
    # include snapshots preceding the final commit and snapshots following it.
    before=after=0
    for file in (folder/"state").rglob("checkpoint-*.json"):
        snapshot=json.loads(file.read_bytes().splitlines()[1])
        run=snapshot["run_metadata"]["run_id"]
        if run not in commits:
            continue
        k,seq=commits[run]
        task_row,=snapshot["tasks"]["tasks"]
        baseline=task_row["resume"].get("workspace_baseline")
        committed=snapshot["event_cover_seq"]>=seq
        if k==11:
            if committed:
                after+=1
            else:
                before+=1
        stamp=k if committed else k-1
        if stamp in clocks and not (kind=="all_failed" and stamp==11):
            assert baseline and baseline["task"]==task and baseline["observed_ms"]==clocks[stamp]
            assert len(baseline["folders"])<=4 and all(len(f["files"])<=16 for f in baseline["folders"])
            value=json.dumps(baseline)
            assert not any(s in value for s in (*DIRS,LEAK,SETUP_TEXT,".txt"))
        else:
            assert baseline is None
    assert before and (after or stages[-1]["failures"])
    notice=stages[-1]["requests"][0]["notice"]
    return dict(noise=noise,projections=exposed,marker={k:v for k,v in (notice or {}).items() if k not in ("sample_ms","since_ms")},
                checked_before=before,checked_after=after)


SETUP_TEXT="普通展片"


def verify(root,binary,*,balanced=True):
    results={}
    aligned={}
    for kind,mode in ORDER:
        name=kind+"-"+mode
        results[name]=inspect_session(root/"dry",binary,kind,mode,balanced=balanced)
    for kind in CASES:
        pairs=[]
        histories=[]
        for mode in ("off","on"):
            loc=root/"dry"/(kind+"-"+mode)
            rows=p.load_json(loc/"record.json")["stages"]
            histories.append([r["hashes"] for r in rows])
            pairs.append([normalized_only(p.load_json(loc/"11"/f"q{i}.json")) for i in (0,1)])
        assert histories[0]==histories[1]
        aligned[kind]=old.old.compare(*pairs)
    for kind in CONTROLS:
        results[kind+"-on"]=inspect_session(root/"controls",binary,kind,"on",balanced=balanced)
    return dict(binary=p.digest(binary),aligned=aligned,results=results)
