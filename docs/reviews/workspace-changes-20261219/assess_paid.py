"""Join six paid pairs to Magpie receipts and grade the workspace-change trial."""
import argparse,json
from decimal import Decimal
from pathlib import Path
import changes as C
from native_changes import inspect_session
from live_changes import charges
from check_experience import raw_case
from reply_cases import route


CASES=C.ORDER


def main(args):
 root=args.work.resolve(strict=True)/"measured"
 logs=route.journal(root/"ledger.jsonl")
 supplier=route.supplier()
 samples={x["id"]:x for x in C.p.load_json(args.deck)}
 # IDs were hidden before grading, with an independent review file.
 records=[]
 index=0;seen=set();upper=0
 for kind,mode in CASES:
  name=kind+"-"+mode;folder=root/name
  row=C.p.load_json(folder/"record.json")["stages"][-1]
  bills=C.p.load_json(folder/"receipts.json")
  entries=list(zip(logs[index:index+2*len(row["requests"]):2],logs[index+1:index+2*len(row["requests"]):2],strict=True));index+=2*len(row["requests"])
  calls=[]
  for (a,b),bill in zip(entries,bills,strict=True):
   assert a["name"]==b["name"]==name and b["response"]==bill["response"] and b["response"]not in seen
   seen.add(b["response"]);upper+=b["price_upper"]
   match=[s for s in supplier if route.digest(s["response_id"])==b["response"]]
   assert len(match)==1 and route.settle(b,supplier)==bill
   calls.append(dict(bill,wire=a["wire"]))
  info=inspect_session(root,Path(args.binary),kind,mode,live=True)
  sample=next(v for v in samples.values() if v["case"]==kind and v["answers"]==row["answers"])
  records.append(dict(case=kind,arm=mode,answers=row["answers"],case_id=sample["id"],
                     visible=info["projections"],source=info["projections"][-1]["source"],
                     calls=calls,tools=[c["name"] for c in row["calls"]],
                     failures=row["failures"]))
 assert index==len(logs)==2*len(seen) and len(records)==len(CASES)
 total={"requests":len(seen),"input":sum(x["input"]for r in records for x in r["calls"]),
        "cached":sum(x["cached"]for r in records for x in r["calls"]),
        "output":sum(x["output"]for r in records for x in r["calls"]),
        "price_upper":upper}
 C.p.write_json(Path(args.out),dict(records=records,total=total,model=route.MODEL))
 print(total,records)
if __name__=="__main__":
 p=argparse.ArgumentParser();p.add_argument("--work",type=Path,required=True);p.add_argument("--binary",type=Path,required=True);p.add_argument("--deck",type=Path,required=True);p.add_argument("--out",type=Path,required=True);main(p.parse_args())
