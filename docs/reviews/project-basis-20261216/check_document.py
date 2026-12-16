"""Verify rendered fs.read lines and raw file identity independently of line endings."""

import hashlib


def verify_readback(doc, output):
    meta = output["metadata"]
    digest = hashlib.sha256(doc.encode()).hexdigest()
    assert output["ok"] and output["tool_name"] == "fs.read"
    assert meta["path"] == "handoff.md" and meta["covers_file"] and not meta["has_more"]
    assert digest == meta["sha256"] == meta["revision"]
    # Only strip the native line column, preserving user indentation and blank lines.
    rendered = output["model_content"].split("\n")[1:]
    lines = doc.replace("\r\n", "\n").removesuffix("\n").split("\n")
    assert rendered == [f"{i:6} | {line}" for i, line in enumerate(lines, 1)]
