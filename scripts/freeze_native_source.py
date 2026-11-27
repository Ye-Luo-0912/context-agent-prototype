"""Materialize and verify an immutable native package source revision without changing Git state."""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile


MANIFEST = "NATIVE_SOURCE.json"
INPUTS = [
    "Cargo.toml",
    "Cargo.lock",
    ".cargo",
    "rust-toolchain.toml",
    "global.json",
    "crates",
    "apps/Agent.Desktop",
    "clients/dotnet",
    "scripts/dist.ps1",
    "scripts/dist.sh",
    "scripts/freeze_native_source.py",
    "scripts/billing_endurance",
    "docs/TOOL_INVENTORY.json",
    "docs/AGENT_LEARNING_SYSTEM.md",
    "docs/OPERATOR_SESSION_TAKEOVER.md",
    "scripts/tests/fixtures",
    "scripts/product_*.py",
    "scripts/product_*.cjs",
    "scripts/smoke_project_session.py",
    "scripts/tests/test_product*.py",
    "scripts/tests/test_distribution.py",
    "scripts/terminal_bench_pilot/__init__.py",
    "scripts/terminal_bench_pilot/credential_relay.py",
    "scripts/terminal_bench_pilot/quota_suspension.py",
    ".github/workflows/package.yml",
    ".github/workflows/ci.yml",
]


def fingerprint(files):
    return sha256(
        json.dumps(
            files, sort_keys=True, ensure_ascii=True, separators=(",", ":")
        ).encode()
    ).hexdigest()


def verify(root):
    stamp = json.loads((root / MANIFEST).read_text(encoding="utf8"))
    found = {}
    for path in root.rglob("*"):
        if path.is_symlink():
            raise ValueError(f"unexpected source link: {path}")
        if path.is_file() and path != root / MANIFEST:
            found[path.relative_to(root).as_posix()] = sha256(
                path.read_bytes()
            ).hexdigest()
    if stamp["files"] != found or stamp["revision"] != fingerprint(found):
        raise ValueError("source content differs from the frozen package revision")
    return stamp["revision"]


def freeze(root, dest):
    dest = dest.resolve()
    if dest.is_relative_to(root.resolve()):
        raise ValueError("materialize outside the working tree")
    names = subprocess.check_output(
        ["git", "ls-files", "-co", "--exclude-standard", "-z", "--", *INPUTS], cwd=root
    )
    deleted = subprocess.check_output(
        ["git", "ls-files", "--deleted", "-z", "--", *INPUTS], cwd=root
    )
    dest.mkdir(parents=True)
    files = {}
    for name in sorted(set(names.decode("utf8").split("\0")) - set(deleted.decode("utf8").split("\0"))):
        src = root / name
        if src.is_symlink() or not src.is_file():
            raise ValueError(f"unexpected package input: {name}")
        target = dest / name
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(src, target)
        files[name] = sha256(target.read_bytes()).hexdigest()
    stamp = {"revision": fingerprint(files), "files": files}
    (dest / MANIFEST).write_text(json.dumps(stamp, indent=2), encoding="utf8")
    return verify(dest)


def checkout(archive, dest, revision):
    """Reconstruct exactly the requested revision and publish only a verified tree."""
    dest = dest.resolve()
    dest.parent.mkdir(parents=True, exist_ok=True)
    if dest.exists():
        raise ValueError("checkout destination already exists")
    with tempfile.TemporaryDirectory(dir=dest.parent) as tmp:
        work = Path(tmp) / "source"
        work.mkdir()
        with tarfile.open(archive) as package:
            for member in package:
                name = member.name.removeprefix("./")
                if member.isdir() and name in ("", "."):
                    continue
                if (
                    not name
                    or name.startswith("/")
                    or "\\" in name
                    or ":" in name
                    or any(p in ("", ".", "..") for p in name.split("/"))
                    or not (member.isdir() or member.isfile())
                ):
                    raise ValueError("invalid native source member")
                target = work / name
                if member.isdir():
                    target.mkdir(parents=True, exist_ok=True)
                else:
                    target.parent.mkdir(parents=True, exist_ok=True)
                    with package.extractfile(member) as data, target.open("xb") as out:
                        shutil.copyfileobj(data, out)
        if verify(work) != revision:
            raise ValueError("native source revision mismatch")
        work.rename(dest)
    return revision


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path)
    parser.add_argument("--verify", type=Path)
    parser.add_argument("--checkout", type=Path)
    parser.add_argument(
        "--revision", help="expected SHA-256 of the complete native source manifest"
    )
    args = parser.parse_args()
    if args.checkout and args.out and args.revision and not args.verify:
        print(checkout(args.checkout, args.out, args.revision))
    elif args.verify and not any((args.out, args.checkout, args.revision)):
        print(verify(args.verify))
    elif args.out and not any((args.verify, args.checkout, args.revision)):
        print(freeze(Path.cwd(), args.out))
    else:
        parser.error(
            "use --out, --verify, or --checkout ARCHIVE --out DIRECTORY --revision SHA256"
        )
