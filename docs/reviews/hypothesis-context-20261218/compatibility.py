"""Run the established view controls with the hypothesis feature enabled. Local only."""
import argparse
import asyncio
from pathlib import Path
import sys
from unittest.mock import patch

from alternatives import HERE, p
sys.path.insert(0,str(HERE.parent/"question-context-20261218"))
import questions
import assess

if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    parser=argparse.ArgumentParser()
    parser.add_argument("--work",type=Path,required=True)
    parser.add_argument("--binary",type=Path,required=True)
    args=parser.parse_args()
    original=questions.configuration
    def enable(*argv):
        local=original(*argv)
        cfg=p.load_json(local)
        cfg["environment"]["FOCUS_AGENT_HYPOTHESIS_CONTEXT"]="1"
        p.write_json(local,cfg)
        return local
    args.boundaries=True
    with patch.object(questions,"configuration",enable):
        asyncio.run(questions.main(args))
    rows=assess.controls(args.work.parent,args.work.name)
    assert rows==p.load_json(questions.HERE/"local.json")["common"]["boundary"]
    print("All 16 view controls agree with the previous version.")
