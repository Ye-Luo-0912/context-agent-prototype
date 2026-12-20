"""Offline factorial replay of the observed support actions, including the failed regular expression."""
import argparse
import asyncio
from pathlib import Path
from unittest.mock import patch
import alternatives as experiment
from alternatives import CURRENT, EXTRA, PATHS, p, read

LOOKUP=("task_notes",{"op":"list"})
PATTERN="DL-482|handover|arrival|delivery"
PLAN={
    "archives":[[LOOKUP,*map(read,PATHS)],
                [("search_grep",{"pattern":PATTERN}),("context_manage",{"op":"search","query":"trace"})]],
    "search":[[LOOKUP,("search_grep",{"ignore_case":True,"path_pattern":"^(?!other)","pattern":PATTERN})],
              [("search_grep",{"path_pattern":"^[^o]","pattern":"."})]]
}


def actions(folder):
    records=[]
    for line in (folder/"cold/native.jsonl").read_bytes().splitlines():
        step=experiment.json.loads(line)
        if step["kind"]=="event" and step["event"]["event"]["type"]=="tool_started":
            call=step["event"]["event"]["call"]
            records.append((call["name"].replace(".","_"),call["arguments"]))
    return records


async def exercise(folder, binary, trace, enabled):
    plan=PLAN[trace]
    send=experiment.script
    cold=False

    def simulate(i,calls):
        nonlocal cold
        if i==0 and calls==[read(CURRENT),read(EXTRA)]:
            cold=True
        return send(i,plan[i] if cold and i<len(plan) else calls)
    with patch.object(experiment,"script",simulate):
        record=await experiment.run(binary,folder,"support",enabled)
    assert actions(folder)==[x for step in plan for x in step]
    result=record["stages"]["cold"]
    assert not result["failures"] and result["answers"] and sum(not ok for _,ok in result["tools"])==int(trace=="search")
    packets=p.load_json(folder/"packets.json")["cold"]
    assert len(packets)==3 and packets[-1]["current"] and packets[-1]["transfer"]
    summary=[]
    for i,info in enumerate(packets):
        q=p.load_json(folder/f"cold/q{i}.json")
        text="\n".join(m["content"] for m in q["input"] if m.get("role")=="user"
                       and m.get("content","").startswith("SELECTED WORKING CONTEXT"))
        noise=[]
        for j in range(8):
            lines=(folder/f"project/other/memo-{j}.txt").read_text().splitlines()
            if all(line in text for line in lines):
                noise.append(j)
        summary.append({"request":i+1,"input_json_bytes":info["packet_bytes"],"note_bytes":info["notes_bytes"],
                        "selected_chars":len(text),"full_unrelated_logs":noise})
    return dict(trace=trace,linked=enabled,packets=summary)


async def main(args):
    root=args.work.resolve()
    root.mkdir()
    binary=args.binary.resolve(strict=True)
    summary=[]
    for trace in PLAN:
        for flag in (False,True):
            name=trace+("-linked" if flag else "-base")
            row=await exercise(root/name,binary,trace,flag)
            summary.append(row)
            p.write_json(root/"summary.json",summary)
            print(name,[q["input_json_bytes"] for q in row["packets"]],flush=True)


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    cli.add_argument("--binary",type=Path,required=True)
    cli.add_argument("--work",type=Path,required=True)
    asyncio.run(main(cli.parse_args()))
