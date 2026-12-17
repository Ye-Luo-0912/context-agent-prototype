"""Replay the previous changed-condition controls with question selection on."""
import argparse
import asyncio
import importlib.util
from pathlib import Path
from unittest.mock import patch
from questions import PRIOR, p
import view_pairs
spec=importlib.util.spec_from_file_location("maple_reconcile",PRIOR/"reconcile.py")
reconcile=importlib.util.module_from_spec(spec)
spec.loader.exec_module(reconcile)


def main(args):
    original=view_pairs.profile_at
    def enabled(*a):
        path=original(*a)
        cfg=p.load_json(path)
        cfg["environment"]["FOCUS_AGENT_QUESTION_CONTEXT"]="1"
        p.write_json(path,cfg)
        return path
    with patch.object(view_pairs,"profile_at",enabled):
        asyncio.run(reconcile.main(args))
    rows=p.load_json(args.work/"summary.json")["cases"]
    assert rows==p.load_json(PRIOR/"revision.json")["after"]
    print("Same eight decisions with the question selector enabled.")


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    cli.add_argument("--binary",type=Path,required=True)
    cli.add_argument("--work",type=Path,required=True)
    cli.set_defaults(before=False)
    main(cli.parse_args())
