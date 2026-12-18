"""Read-only boundary comparisons. No transport or upstream call."""
import argparse
import copy
from pathlib import Path
from finish import RESUME, compare, frozen_response, original, p


def main(args):
    root=args.root.resolve(strict=True)
    receipts=original(root,args.binary.resolve(strict=True))
    source=root/"measured"/RESUME
    expected=[p.load_json(source/f"cold/q{i}.json") for i in range(2)]
    frozen_response(source,expected[1],receipts[-1])
    for where in ("offline7","confirmed7"):
        candidate=root/where
        if where=="confirmed7" and not (candidate/"boundary.json").exists():
            continue
        packets=[p.load_json(candidate/RESUME/f"cold/q{i}.json") for i in range(2)]
        recorded=p.load_json(candidate/"boundary.json")
        assert compare(expected,packets)==recorded["pair_after_comparison"]
        assert recorded["rebuilt_second"]==p.digest(candidate/RESUME/"cold/q1.json")
        for kind in ("body","decision","order","model","ref","missing","argument","identity"):
            changed=copy.deepcopy(packets)
            q=changed[1]
            items=q["input"]
            if kind=="body":
                items[9]["output"]+="x"
            if kind=="decision":
                items[-1]["content"]=items[-1]["content"].replace("13/14","14/14")
            if kind=="order":
                items[5],items[6]=items[6],items[5]
            if kind=="model":
                q["model"]="wrong"
            if kind=="ref":
                items[14]["content"]=items[14]["content"].replace("memo-7","memo-2")
            if kind=="missing":
                items.pop(13)
            if kind=="argument":
                items[6]["arguments"]=items[7]["arguments"]
            if kind=="identity":
                items[10]["call_id"]=items[9]["call_id"]
            try:
                compare(expected,changed)
            except RuntimeError:
                continue
            raise AssertionError(kind)
        print(where,"matched, eight altered requests refused")


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    parser=argparse.ArgumentParser()
    parser.add_argument("--root",type=Path,required=True)
    parser.add_argument("--binary",type=Path,required=True)
    main(parser.parse_args())
