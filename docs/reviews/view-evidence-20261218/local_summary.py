"""Condense complete logs without counting nested helper processes as extra tests."""
import argparse
from pathlib import Path
import re
from review import HERE, local, p


def tests(file):
    text=file.read_text("utf8")
    suites = re.split(r"(?m)^\s*Running (?:unittests|tests/|tests\\)",text)[1:]
    results = [re.findall(r"test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;",s)[-1]
               for s in suites]
    totals=[sum(map(int,col)) for col in zip(*results,strict=True)]
    return dict(suites=len(suites),passed=totals[0],failed=totals[1],ignored=totals[2])


def observations(start,logs,windows):
    binary=p.digest(logs/("stage.exe" if windows else "stage"))
    current=tests(logs/("full-repeat.log" if windows else "full.log"))
    assert current["suites"]==23 and not current["failed"]
    targeted=tests(logs/"viewtests.log")
    assert targeted["passed"]==3 and not targeted["failed"]
    assert "Finished" in (logs/"lint.log").read_text(encoding="utf8")
    runs=list((start/"pre3").glob("*/record.json"))+list((start/"checksB").glob("*/record.json"))
    assert len(runs)==19 and all(p.load_json(x)["binary"]==binary for x in runs)
    meta={"binary":binary,"checks":current,"focused":targeted}
    if windows:
        meta["first_run"]=tests(logs/"full.log")
        meta["recovery_repeat"]=tests(logs/"revision-repeat.log")
        assert meta["first_run"]["failed"]==3 and meta["recovery_repeat"]["passed"]==4
    return meta


def main(args):
    a=local(args.root)
    b=local(args.ubuntu)
    assert a==b
    controls=[]
    for item in a:
        controls.append(dict(id=item["id"],delivered=item["delivered"],
                             restored_chars=[x["restored_chars"] for x in item["decision"]],
                             visible_facts=[x["lines"] for x in item["decision"]],
                             full=[x["full"] for x in item["decision"]],
                             followup=item["next_start"],
                             change=[s.get("source_state") for t in item["decision"]
                                     for s in t["directory"].get("sources",[]) if s.get("source_state")]))
    report=dict(windows=observations(args.root,args.logs,True),ubuntu=observations(args.ubuntu,args.ubuntu,False),
                controls=controls)
    target=HERE/"local.json"
    if target.exists():
        assert p.load_json(target)==report
    else:
        p.write_json(target,report)
    print(report["windows"],report["ubuntu"])


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    cli.add_argument("--root",type=Path,required=True)
    cli.add_argument("--logs",type=Path,required=True)
    cli.add_argument("--ubuntu",type=Path,required=True)
    main(cli.parse_args())
