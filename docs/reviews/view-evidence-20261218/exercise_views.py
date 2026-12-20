"""Matched, unpriced production controls. Inspect both restoration and the rest of the native wire."""
import argparse
import asyncio
from pathlib import Path
from view_pairs import run

MODES = ("one","unrelated","scattered","named","repeat","reopen","switch","changed",
         "missing","refresh","late","pressure","other")


async def main(binary, root):
    root.mkdir()
    for mode in MODES:
        case = "Willow" if mode=="other" else "Juniper"
        await run(binary,root/mode,case,True,mode)


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    cli.add_argument("--binary",type=Path,required=True)
    cli.add_argument("--work",type=Path,required=True)
    args=cli.parse_args()
    asyncio.run(main(args.binary.resolve(strict=True),args.work.resolve()))
