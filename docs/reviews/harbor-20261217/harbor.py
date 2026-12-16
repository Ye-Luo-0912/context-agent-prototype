"""Only the untouched cold pair. A run directory and prior ledger identity are single-use."""
import argparse
import asyncio
import json
from pathlib import Path
import re
import sys
import urllib.request

HERE = Path(__file__).resolve().parent
PRIOR = HERE.parent / "investigation-views-20261217"
sys.path.insert(0, str(PRIOR))

from finish_pairs import read_ledger, validate_closed
from window_pairs import MODEL, ORDER, p, run
from metered import NoRedirect, ORIGIN, REJECTED, Relay, digest, price


def account(parent, binary):
    summary = p.load_json(PRIOR / "accounting.json")
    baseline = p.load_json(PRIOR / "live.json")
    assert p.digest(binary) == baseline["binary"]
    spent, seen = 0, set()
    for sub, recorded in zip(("live", "pairs", "real", "suffix"), summary, strict=True):
        ledger = parent / sub / "ledger.jsonl"
        assert digest(ledger.read_bytes()) == recorded["ledger_sha256"]
        rows = read_ledger(ledger)
        for opened, result in zip(rows[::2], rows[1::2], strict=True):
            assert opened["wire_sha"] == result["wire_sha"] and opened["stage"] == "reserved"
            assert opened["session"] in ("cedar-base", "cedar-view", "orchid-base", "orchid-view")
            if sub in ("real", "suffix"):
                pair = (opened["session"], opened["index"])
                assert pair not in seen
                seen.add(pair)
            if result["stage"] == "reported":
                assert result["models"] == [MODEL] and result["project_match"]
                assert price(result["usage"])["high"] == result["high"]
                spent += result["high"]
            else:
                assert result["stage"] in ("http_error", "unknown")
                spent += opened["reserve"]
    assert len(seen) == 16 and spent == baseline["reserved_with_usage"] == 22_569_900
    assert REJECTED == 7_987_200
    return spent, seen


class ProjectRelay(Relay):
    """Use the existing project-bound credential. Pin the returned project on every POST."""
    def __init__(self, settings, root, spent, seen):
        if not settings.is_file() or settings.is_symlink() or settings.stat().st_size > 65536:
            raise ValueError("unavailable settings")
        keys = re.findall(r"""(?m)^\s*(?:export\s+)?OPENAI_API_KEY\s*=\s*["']?(sk-proj-[\w\-]{22,})["']?\s*$""",
                          settings.read_text(encoding="utf-8-sig"))
        if len(keys) != 1:
            raise ValueError("no single project-bound key")
        self.headers = {"Authorization": "Bearer " + keys[0], "Content-Type": "application/json"}
        self.http = urllib.request.build_opener(NoRedirect())
        self.model = MODEL
        self.actual = [MODEL]
        self.used, self.seen = spent, seen
        self.blocked = False
        self.journal = root / "ledger.jsonl"
        self.journal.touch(exist_ok=False)
        try:
            for _ in range(2):
                with self.http.open(urllib.request.Request(ORIGIN + "models", headers=self.headers),
                                    timeout=20) as res:
                    project = res.headers.get("openai-project", "")
                    assert re.fullmatch(r"proj_[\w-]+", project)
                    assert self.headers.setdefault("OpenAI-Project", project) == project
                    assert MODEL in [m["id"] for m in json.load(res)["data"]]
        except Exception:
            raise RuntimeError("project preflight failed") from None

    def request(self, session, index, q, token):
        if session not in ("harbor-base", "harbor-view"):
            raise ValueError("cold pair only")
        return super().request(session, index, q, token)


async def main(args):
    parent, binary = args.prior.resolve(strict=True), args.binary.resolve(strict=True)
    spent, seen = account(parent, binary)
    root = parent / ("harbor" if args.live else "harbor-offline")
    root.mkdir()
    relay = ProjectRelay(args.env_file, root, spent, seen) if args.live else None
    rows = []
    assert ORDER[4:] == (("harbor", False), ("harbor", True))
    for case, enabled in ORDER[4:]:
        folder = root / ("harbor-view" if enabled else "harbor-base")
        row = await run(binary, folder, case, enabled, relay)
        rows.append(row)
        p.write_json(root / "results.json", rows)
        if relay:
            entries = [v for v in read_ledger(relay.journal) if v["session"] == row["session"]]
            validate_closed(folder, row, entries)
        else:
            assert row["status"] == 0 and row["file_sha"]
            assert all(a["ok"] for a in row["actions"])
            assert all(row["choices"][1]["visible"])
    assert rows[0]["sources"] == rows[1]["sources"]


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli = argparse.ArgumentParser()
    cli.add_argument("--prior", required=True, type=Path)
    cli.add_argument("--binary", required=True, type=Path)
    cli.add_argument("--live", action="store_true")
    cli.add_argument("--env-file", type=Path)
    asyncio.run(main(cli.parse_args()))
