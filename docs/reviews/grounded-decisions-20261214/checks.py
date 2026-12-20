"""Native handoff and memory boundaries, scripted locally with no upstream."""

import argparse
import asyncio
import json
import sys
from pathlib import Path
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "verified-files-20261213"))
import controls as earlier

p = earlier.prior
t = p.trial
FLAG = "FOCUS_AGENT_DECISION_CHECKS"
RULE = p.INPUTS[0]
SCAN = p.INPUTS[1]
FINDING = "Current status is evidence, not necessarily a prerequisite. Test the applicable condition again when the group changes."
BAD = "Both original drafts were kept intact."
PARAPHRASE = "两份草稿（dispatch.md 原稿、desk.md 快照）都保留着。"
OK = "The main draft was replaced. The archived snapshot is unchanged."


def feature(active):
    configure = earlier.h.native.configure

    def profile(path, total):
        configure(path, total)
        cfg = p.load_json(path)
        cfg["environment"][earlier.FLAG] = "1"
        if active:
            cfg["environment"][FLAG] = "1"
        p.write_json(path, cfg)

    return patch.object(earlier.h.native, "configure", profile)


def search_result(run):
    return [o for o in p.tools_done(run) if o["tool_name"] == "project.memory"]


async def check(binary, root, mode):
    active = not mode.startswith("old-")
    name = mode.removeprefix("old-")
    files, prefix = p.delivery("waiver")
    backup = name in ("copy", "remove")
    if backup:
        files["prior.md"] = files[p.OUTPUT]
        prefix[1].append(t.get("prior.md"))
    lesson = name in (
        "fresh",
        "changed",
        "missing",
        "hypothesis",
        "revision",
        "wrong",
        "invalid",
    )
    draft = "Decision: release.\nAction: Proceed.\nReason: no restriction applies.\n"
    seq = []

    def change(i, project):
        if i == 3 and name == "changed":
            (project / RULE).write_bytes(b"Changed requirement.\n")
        if i == 3 and name == "missing":
            (project / RULE).unlink()
        if i == 3 and name == "remove":
            (project / "prior.md").unlink()

    def forward(_, q):
        seq.append(q)
        i = len(seq)
        if not lesson:
            if i == 1:
                return p.simulate(i, t.put(p.OUTPUT, draft))
            if name == "repair" and i > 2:
                return p.simulate(i, answer=OK)
            statement = {
                "why": "Only the reason for the change is preserved. The prior document was replaced.",
                "paraphrase": PARAPHRASE,
                "negative": "两份原稿没有都保留着。",
                "single": "两份草稿中仅一份原样保留。",
            }
            return p.simulate(i, answer=statement.get(name, BAD))
        if i == 1:
            return p.simulate(
                i,
                (
                    "task_notes",
                    {
                        "op": "put",
                        "id": "status-rule",
                        "scope": "sources",
                        "expected_revision": 0,
                        "kind": "hypothesis" if name == "hypothesis" else "finding",
                        "text": "An unsigned status always blocks release."
                        if name == "wrong"
                        else FINDING,
                        "evidence_paths": [RULE, SCAN],
                    },
                ),
            )
        if i == 2:
            args = {
                "op": "publish",
                "id": "status-rule",
                "expected_revision": 2 if name == "revision" else 1,
            }
            if name == "invalid":
                args = {"op": "publish", "query": "status-rule"}
            return p.simulate(i, ("project_memory", args))
        if i == 3:
            return p.simulate(
                i, ("project_memory", {"op": "search", "query": "status-rule"})
            )
        return p.simulate(i, answer="Local investigation finished.")

    with feature(active):
        wire, result = await t.run(
            binary,
            root,
            files,
            p.LEARN if lesson else p.QUESTION,
            prefix,
            forward,
            mode="solo",
            memory=lesson,
            observe=change,
        )
    delivered = any(e["type"] == "assistant_message" for e in p.events(result))
    early = t.notes(wire[2], "decision_basis")
    if active:
        assert early and early[0]["role"] == "user", mode
        value = json.loads(early[0]["content"])
        assert (
            value["prior_draft"] == p.OUTPUT
            and value["repeated_id"]["text"] == files[RULE]
        ), value
        assert len(early[0]["content"].encode()) <= 512
    else:
        assert not early
    row = {"delivered": delivered, "early": bool(early), "requests": len(wire)}
    if not lesson:
        facts = t.receipts(wire[3])
        assert (root / "project" / p.OUTPUT).read_bytes() == draft.encode()
        assert sum(o["tool_name"] == "fs.write" for o in p.tools_done(result)) == 1
        if active:
            expected = (
                [p.ARCHIVE] if files[p.ARCHIVE] in earlier.snapshots(wire[3]) else []
            )
            if not backup:
                assert expected
            assert facts[0]["unchanged_drafts_in_request"] == expected
            assert facts[0]["prior_copy_observed"] == ("prior.md" if backup else None)
        if name == "repair":
            assert len(seq) == 3 and "original_pair_unconfirmed" in str(seq[-1])
        assert delivered == (
            name not in ("repeat", "remove") and (name != "paraphrase" or not active)
        ), (mode, row)
        return row
    [note] = [o for o in p.tools_done(result) if o["tool_name"] == "task.notes"]
    assert note["ok"]
    local = json.loads(note["model_content"])
    if active:
        assert local["interpretation_verified"] is False
        assert local["reusable_candidate"] == (name != "hypothesis")
        assert ("project_publication" in local) == (name != "hypothesis")
    publish, search = search_result(result)
    success = publish["ok"] and publish["metadata"].get("state") == "published"
    assert success == (
        name not in ("revision", "invalid")
        and (not active or name not in ("changed", "missing"))
    ), (mode, publish["summary"])
    data = json.loads(search["model_content"])
    assert data["advisory_only"] and bool(data["matches"]) == success
    assert (root / "project" / p.OUTPUT).read_bytes() == files[p.OUTPUT].encode()
    row.update(
        published=success,
        usable=data["page"]["usable"],
        status=[m["status"] for m in data["matches"]],
    )
    if name == "hypothesis" and active:
        assert row["usable"] == 0 and row["status"] == ["sources_unchanged"]
    if name == "fresh":
        assert row["usable"] == 1
    return row


async def main(args):
    binary = args.binary.resolve(strict=True)
    root = args.work.resolve()
    root.mkdir()
    rows = {"binary": p.digest(binary), "cases": {}}
    for name in (
        "old-paraphrase",
        "paraphrase",
        "repair",
        "repeat",
        "why",
        "negative",
        "single",
        "copy",
        "remove",
        "fresh",
        "changed",
        "missing",
        "invalid",
        "revision",
        "hypothesis",
        "old-changed",
        "wrong",
    ):
        row = await check(binary, root / name, name)
        rows["cases"][name] = row
        p.write_json(root / "summary.json", rows)
        print(name, row, flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
