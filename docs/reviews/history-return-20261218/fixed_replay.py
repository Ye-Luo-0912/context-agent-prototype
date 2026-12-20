"""Local replay of the original two observed action sequences in both hypothesis modes."""
import argparse
import asyncio
from pathlib import Path
import sys
HERE=Path(__file__).resolve().parent
sys.path.insert(0,str(HERE.parent/"hypothesis-context-20261218"))
import fixed_actions

if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    cli.add_argument("--binary",type=Path,required=True)
    cli.add_argument("--work",type=Path,required=True)
    asyncio.run(fixed_actions.main(cli.parse_args()))
