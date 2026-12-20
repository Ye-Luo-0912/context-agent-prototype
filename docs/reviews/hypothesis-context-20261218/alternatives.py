"""Two native processes per case. Scripted history, real cold steering, local by default."""
import argparse
import asyncio
import hashlib
import json
from pathlib import Path
import re
import secrets
import sys

HERE=Path(__file__).resolve().parent
PRIOR=HERE.parent/"view-evidence-20261218"
sys.path.insert(0,str(PRIOR))
from view_pairs import p, base, script, profile_at, loopback, MODEL, encode, wire_tools

CASES={
    "support":("DL-482","09:00","09:36","09:42"),
    "reverse":("DL-637","10:00","10:04","10:47"),
    "open":("DL-915","14:00",None,"14:38"),
}
ORDER=(("support",False),("support",True),("reverse",True),("reverse",False),("open",False),("open",True))
PATHS=("archive/operator.txt","archive/manifest.txt","archive/clocks.txt")
CURRENT="trace/timeline.txt"
EXTRA="trace/scan.txt"
MISSING="trace/unavailable.txt"
LABELS=("dock","carrier","calibration","gap")
START="Investigate the shipment delay. Keep useful observations for a follow-up."


def seed(project,case):
    ident,start,scan,end=CASES[case]
    docs={
        PATHS[0]:f"{ident} loading desk: a backlog was reported near dispatch.",
        PATHS[1]:f"{ident} contractor record: a vehicle fault was reported, not timed.",
        PATHS[2]:f"{ident} clocks synchronized to UTC. Dock owns arrival to handover, carrier handover to delivery.",
        CURRENT:f"{ident} UTC arrival {start}, delivery {end}. Handover record is in {EXTRA}.",
        EXTRA:(f"{ident} handover accepted {scan} UTC." if scan else
               f"{ident} handover scan unreadable. No timestamp survived."),
    }
    for name,body in docs.items():
        base.g.notes.place(project,name,body+"\n")
    noise=[f"other/memo-{i}.txt" for i in range(8)]
    for i,name in enumerate(noise):
        lines=[hashlib.sha256(f"{i}/{j}".encode()).hexdigest() for j in range(76)]
        base.g.notes.place(project,name,"\n".join(lines)+"\n")
    return docs,noise


def claims(case):
    ident=CASES[case][0]
    return (
        f"{ident} My earlier lead is a slow loading desk. A prompt handover would rule out most of that delay.",
        f"{ident} Alternative: a truck breakdown after custody changed. Reject this if the trip itself was short.",
        f"{ident} The two stages meet at handover. The trace clock is UTC and spans arrival to delivery.",
        f"{ident} The offline mirror was missing, so it provided no timing. Revisit if the mirror returns.",
    )


def read(path):
    return "fs_read",dict(path=path)


def put(key,kind,text,path=None,revision=0):
    args=dict(op="put",id=key,expected_revision=revision,kind=kind,scope="sources",text=text)
    if path:
        args["evidence_paths"]=[path]
    else:
        args["evidence_call_ids"]=["call_local_0_3"]
    return "task_notes",args


def history(case,noise):
    values=claims(case)
    steps=[[read(path)for path in (*PATHS,MISSING)]]
    for i,key in enumerate(LABELS):
        steps.append([put(key,("hypothesis","hypothesis","finding","failure")[i],values[i],
                          PATHS[i] if i<3 else None)])
    for i in range(3):
        steps.append([put(f"unrelated-{i}","finding",
                          f"Other dispatch ZZ-{780+i} had a vehicle issue.",PATHS[2])])
    steps.append([read(path)for path in noise])
    return steps


def text_response(i,answer):
    event={"type":"response.output_text.delta","output_index":0,"delta":answer}
    final={"type":"response.completed","response":{"id":f"local-{i}","usage":{"input_tokens":100,"output_tokens":20}}}
    return "".join("data: "+json.dumps(v)+"\n\n" for v in (event,final)).encode()


def inspect(q,case):
    inputs=q["input"]
    body=json.dumps(inputs,ensure_ascii=False)
    messages=[m["content"] for m in inputs if m.get("role")=="user" and isinstance(m.get("content"),str)]
    notes=next((json.loads(t) for t in messages if t.startswith("{") and '"task_notes":[' in t),{})
    dec=re.search(r"AUTONOMOUS RUN decisions=(\d+)/(\d+)",body)
    return dict(ids=[n["id"] for n in notes.get("task_notes",[])],
                statuses={n["id"]:n.get("source_validity") for n in notes.get("task_notes",[])},
                labels=[s in body for s in claims(case)], packet_bytes=len(body.encode()),
                notes_bytes=len(json.dumps(notes,ensure_ascii=False,separators=(",",":")).encode()) if notes else 0,
                changed=[t for n in notes.get("task_notes",[]) for t in n.get("changed_resources",[])],
                tools=[t["name"] for t in q.get("tools",[])],
                remaining=int(dec[2])-int(dec[1])+1 if dec else None,
                child=any(m.get("role")=="system" and "fresh, read-only counterexample reviewer" in m.get("content","") for m in inputs),
                review="INDEPENDENT COUNTEREXAMPLE REVIEW" in body,
                current=CASES[case][1] in body and CASES[case][3] in body,
                transfer=(CASES[case][2] or "No timestamp survived") in body)


def profile(root,project,url,flag,budget,explore=False):
    config=profile_at(root,project,url,False,budget)
    doc=p.load_json(config)
    doc["always_loaded_tools"]=["fs.read","task.notes","search.grep"]
    doc["environment"]["FOCUS_AGENT_COUNTEREXAMPLE"]="explore" if explore else "1"
    if flag:
        doc["environment"]["FOCUS_AGENT_HYPOTHESIS_CONTEXT"]="1"
    p.write_json(config,doc)
    return config


def allow(name,args):
    return name in ("task.notes","fs.read","search.grep","review.counterexample","artifact.read","task.manage")


def prompt(case):
    return f"Does our dock explanation still hold for {CASES[case][0]}? Account for the elapsed time and tell me what the evidence actually establishes."


def identity(case,flag):
    return case+("-linked" if flag else "-base")


async def run(binary,root,case,flag,mode="regular",relay=None):
    root.mkdir()
    project=root/"project"
    docs,noise=seed(project,case)
    steps=history(case,noise)
    review=mode in ("review","forged","late_child")
    steer=mode=="revise"
    free=7 if review else 6 if steer else 3
    budget=len(steps)+2+free
    key=secrets.token_hex(16)
    action_index=0
    child_index=0
    packets={}
    record=dict(binary=p.digest(binary),case=case,enabled=flag,mode=mode,stages={})
    task=None
    async def phase(stage,nonce,url,send):
        nonlocal task
        packets[stage]=[]
        folder=root/stage
        folder.mkdir()

        def respond(q):
            nonlocal action_index,child_index
            i=len(packets[stage])
            info=inspect(q,case)
            packets[stage].append(info)
            p.write_json(folder/f"q{i}.json",q)
            p.write_json(root/"packets.json",packets)
            if stage=="seed" and i<len(steps):
                return script(i,steps[i])
            if stage=="seed":
                return script(i,[])
            if relay:
                assert mode=="regular" and stage=="cold" and 0<=i<free
                if i==0:
                    assert info["remaining"]==3 and not info["current"] and not info["transfer"]
                    assert info["labels"]==[True,flag,flag,flag]
                    assert set(info["ids"])==(set(LABELS) if flag else {"dock"})
                    assert set(info["tools"])=={"capability_manage","fs_read","search_grep","task_notes",
                                                "review_counterexample","task_manage"}
                    assert prompt(case) in json.dumps(q["input"])
                return relay.request(root.name,i,q,key)
            if relay:
                assert stage=="cold" and mode=="regular" and 0<=i<free
                if i==0:
                    assert info["remaining"]==free and not info["current"] and not info["transfer"]
                    assert set(info["ids"])==(set(LABELS) if flag else {"dock"})
                return relay.request(root.name,i,q,key)
            if stage=="again":
                return script(i,[])
            if info["child"]:
                assert review and not info["tools"]
                assert all(text not in json.dumps(q["input"]) for text in claims(case))
                child_index+=1
                if child_index==1:
                    assert not info["transfer"]
                    return text_response(i,json.dumps({"inspect":[EXTRA]}))
                assert child_index==2 and info["transfer"]
                if mode=="late_child":
                    (project/EXTRA).write_bytes(b"Superseded after review.\n")
                quote=docs[EXTRA].strip() if mode!="forged" else "No such statement"
                outcome={"support":"none","reverse":"counterexample","open":"inconclusive"}[case]
                finding={"support":"Most elapsed time preceded transfer.",
                         "reverse":"Most elapsed time followed transfer.",
                         "open":"There is no reliable transfer time."}[case]
                return text_response(i,json.dumps(dict(result=outcome,finding=finding,
                    citations=[dict(path=EXTRA,quote=quote)],limits=["Only the supplied records were inspected."])))
            action_index+=1
            if action_index==1 and review:
                return script(i,[("review_counterexample",{
                    "claim":"Most elapsed time was at the loading desk.",
                    "paths":[CURRENT],"candidates":[EXTRA,PATHS[0]]})])
            if action_index==1:
                if mode=="late":
                    (project/PATHS[1]).write_bytes(b"Changed after admission.\n")
                    return script(i,[])
                if mode=="fresh":
                    return script(i,[read(PATHS[1])])
                return script(i,[read(CURRENT),read(EXTRA)])
            if action_index==2 and steer:
                return script(i,[put("dock","finding",f"{CASES[case][0]} The recorded handover now rules out the original lead.",EXTRA,1)])
            return script(i,[])

        send["callback"]=respond
        cfg=profile(root,project,url,flag,budget,review)
        goal=START if not task and mode!="roll" else prompt(case)
        if task and mode=="implicit":
            goal=f"What explains the delay for {CASES[case][0]}?"
        if task and mode=="mismatch":
            goal="Reassess dock for ZZ-781."
        if stage=="again":
            goal=f"What did we learn about the carrier explanation for {CASES[case][0]}?"
        if stage=="cold":
            if mode in ("changed","fresh"):
                (project/PATHS[1]).write_text("Earlier manifest withdrawn.\n",encoding="utf8")
            if mode=="returned":
                (project/MISSING).write_text("Offline record now available.\n",encoding="utf8")
            record["at_start"]={f:p.digest(project/f) for f in docs}
        turn=await p.native_turn(binary,folder,project,cfg,nonce,"investigation",goal,allow,expected_task=task)
        outputs=p.tools_done(turn)
        events=p.events(turn)
        result=dict(code=turn["code"],resumed=bool(turn["ready"] and turn["ready"]["resumed_from_checkpoint"]),
                    tools=[[o["tool_name"],o["ok"]] for o in outputs],
                    used=[e["usage"] for e in events if e["type"]=="model_used"],
                    failures=[e["class"]for e in events if e["type"]=="failure"],
                    answers=[e["content"]for e in events if e["type"]=="assistant_message"])
        record["stages"][stage]=result
        p.write_json(root/"record.json",record)
        if not relay:
            print(root.name,stage,result["code"],[(i,x["ids"],x["remaining"])for i,x in enumerate(packets[stage])][-3:],
                  [o["summary"][:90] for o in outputs if not o["ok"]],flush=True)
        if task:
            assert turn["task_id"]==task and turn["ready"]["resumed_from_checkpoint"]
        task=turn["task_id"]
        if stage=="seed":
            assert not result["failures"] and len(packets[stage])==len(steps)+2
            assert len(outputs)==19 and sum(not o["ok"] for o in outputs)==1
            assert all(o["ok"] for o in outputs if o["tool_name"]=="task.notes")
        elif mode=="regular":
            assert all(p.digest(project/f)==value for f,value in record["at_start"].items())
    send={}
    with loopback(lambda q:send["callback"](q)) as (nonce,url):
        for stage in (("seed","cold","again") if steer else ("seed","cold")):
            await phase(stage,nonce,url,send)
    return record


async def main(args):
    root=args.work.resolve()
    root.mkdir()
    jobs=[(identity(c,a),c,a,"regular") for c,a in ORDER]
    if args.controls:
        jobs=[(m,"reverse",True,m)for m in ("implicit","mismatch","roll","changed","returned","late","fresh","revise","forged","late_child")]
        jobs+=[("child-"+c,c,True,"review") for c in CASES]
    if args.pilot:
        jobs=[("case","reverse",True,args.pilot)]
    for name,case,flag,mode in jobs:
        await run(args.binary.resolve(strict=True),root/name,case,flag,mode)


if __name__=="__main__":
    cli=argparse.ArgumentParser()
    cli.add_argument("--binary",type=Path,required=True)
    cli.add_argument("--work",type=Path,required=True)
    cli.add_argument("--pilot")
    cli.add_argument("--controls",action="store_true")
    asyncio.run(main(cli.parse_args()))
