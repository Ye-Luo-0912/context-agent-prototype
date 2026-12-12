"""Check rolling after resume. Assert the current marker against the exact request, even if a body drops out."""

import argparse
import asyncio
import json
from hashlib import sha256
from pathlib import Path

from controls import enable, outputs, snapshots, t
from controls import prior as p


async def run(binary, folder, change, before):
    files, prefix = p.delivery("required")
    # Distinct high entropy observations push out early protocol exchanges.
    for i in range(16):
        path = f"context/batch-{i}.txt"
        files[path] = "".join(
            sha256(f"{i}/{j}".encode()).hexdigest() + "\n" for j in range(32)
        )
        prefix.append([t.get(path)])
    version = p.versions(files)[p.OUTPUT]
    updated = "Replaced after the cold start.\n"

    def observe(i, project):
        if change and i == 4:
            (project / p.OUTPUT).write_bytes(updated.encode())

    if change:
        prefix.append([t.get(p.OUTPUT)])
    with enable(True):
        wire, result = await t.run(
            binary,
            folder,
            files,
            p.QUESTION,
            prefix,
            lambda *_: p.simulate(21),
            decisions=22,
            observe=observe,
        )
    assert result["code"] == 0 and all(o["ok"] for o in t.tools_done(result))
    assert files[p.OUTPUT] in snapshots(wire[0])
    shown = []
    anywhere = []
    references = []
    cold_calls = []
    for i, q in enumerate(wire):
        # Search every message, including ordinary selected history whose
        # fs.read renderer numbers individual lines. No static answer strings.
        messages = [m.get("content") or "" for m in q["messages"]]
        if any(
            all(line in text for line in files[p.OUTPUT].splitlines())
            for text in messages
        ):
            anywhere.append(i + 1)
        if any('"earlier_full_read":true' in text for text in messages):
            references.append(i + 1)
        body = snapshots(q)
        marked = outputs(q).get(p.OUTPUT, {}).get("body_source") == "current_files"
        if marked:
            assert version in body and files[p.OUTPUT] in body
        if files[p.OUTPUT] in body:
            shown.append(i + 1)
        if change and i > 4:
            assert not marked and files[p.OUTPUT] not in body
        cold_calls.append(
            len([c for m in q["messages"] for c in m.get("tool_calls", [])])
        )
    assert len(shown) >= 3
    assert 10 not in shown
    if not change:
        assert (19 in shown) != before, shown
    if not before:
        assert all(n not in anywhere for n in range(4, 19)), anywhere
        assert 10 in references
        if not change:
            assert anywhere == shown and 19 in anywhere
    paths = [
        line
        for m in wire[18]["messages"]
        if m["role"] == "user"
        and (m.get("content") or "").startswith("WORKING SET STATE")
        for line in m["content"].splitlines()
        if "workspace_identity=older_version" in line and f'path="{p.OUTPUT}"' in line
    ]
    if change and not before:
        assert paths, "missing named change at the editing decision"
    assert cold_calls[-1] < len(prefix)
    if change:
        assert updated.strip() in str(wire[-1])
    return {
        "requests": len(wire),
        "version_shown_at": shown,
        "whole_text_in_any_message": anywhere,
        "previous_read_ref": references,
        "request_json_bytes": sum(
            len(json.dumps(q, ensure_ascii=False).encode()) for q in wire
        ),
        "last_retained_calls": cold_calls[-1],
        "last_request_has_new_body": updated.strip() in str(wire[-1]),
        "change_addressed": bool(paths),
    }


async def main(args):
    binary = args.binary.resolve(strict=True)
    root = args.work.resolve()
    root.mkdir()
    result = {}
    for mode in ("stable", "changed"):
        result[mode] = await run(binary, root / mode, mode == "changed", args.before)
        print(mode, result[mode], flush=True)
        p.write_json(root / "summary.json", result)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--before", action="store_true")
    asyncio.run(main(parser.parse_args()))
