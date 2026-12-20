"""Build two omission controls from a private extraction of the pinned tar."""

import argparse
import json
import os
import shutil
import subprocess
import tarfile
from hashlib import sha256
from pathlib import Path

ARCHIVE = "94c74f3feee8d5450a8d3185971507ff88ead65c4357d80be36bb6308c3ec385"
REMOVALS = {
    "labels": (
        "revalidation.rs",
        "let comparison_only = self.services.handoff_reserve",
        "let comparison_only = false",
    ),
    "bodies": (
        "model.rs",
        "if self.services.handoff_reserve\n            && let Some(turn)",
        "if false\n            && let Some(turn)",
    ),
}


def main(args):
    archive = args.tar.resolve(strict=True)
    assert sha256(archive.read_bytes()).hexdigest() == ARCHIVE
    root = args.work.resolve()
    root.mkdir(parents=True)
    with tarfile.open(archive) as src:
        src.extractall(root, filter="data")
    actor = root / "crates/agent-runtime/src/actor"
    summary = {}
    for label, (name, before, after) in REMOVALS.items():
        path = actor / name
        original = path.read_bytes()
        assert original.count(before.encode()) == 1
        try:
            changed = original.replace(before.encode(), after.encode())
            path.write_bytes(changed)
            subprocess.run(
                [
                    "cargo",
                    "build",
                    "--offline",
                    "--locked",
                    "-p",
                    "agent-tui",
                    "--bin",
                    "agent-session",
                ],
                check=True,
                cwd=root,
            )
            suffix = ".exe" if os.name == "nt" else ""
            dest = root.parent / (label + suffix)
            assert not dest.exists()
            shutil.copy2(
                Path(os.environ["CARGO_TARGET_DIR"])
                / "debug"
                / ("agent-session" + suffix),
                dest,
            )
            summary[label] = {
                "source": name,
                "from": before,
                "to": after,
                "changed_sha256": sha256(changed).hexdigest(),
                "binary_sha256": sha256(dest.read_bytes()).hexdigest(),
            }
            print(label, summary[label]["binary_sha256"], flush=True)
        finally:
            path.write_bytes(original)
    (root.parent / "variants.json").write_text(
        json.dumps(summary, indent=2) + "\n", encoding="utf8"
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tar", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    main(parser.parse_args())
