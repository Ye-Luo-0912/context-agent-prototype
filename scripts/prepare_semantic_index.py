"""Create a revision-bound navigation bundle from a host-generated SCIP index."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import stat
import tempfile


MAX_INDEX_BYTES = 16 * 1024 * 1024
MAX_SOURCE_BYTES = 2 * 1024 * 1024
MAX_TOTAL_SOURCE_BYTES = 64 * 1024 * 1024
MAX_INPUTS = 4096


def read_bounded(path: Path, limit: int) -> bytes:
    with path.open("rb") as source:
        metadata = os.fstat(source.fileno())
        if not stat.S_ISREG(metadata.st_mode) or metadata.st_size > limit:
            raise ValueError(f"Expected a regular file within {limit} bytes: {path}")
        data = source.read(limit + 1)
    if len(data) > limit:
        raise ValueError(f"File exceeded its byte limit during the read: {path}")
    return data


def revision_list(root: Path, paths: set[str]) -> list[dict[str, str]]:
    if not paths or len(paths) > MAX_INPUTS:
        raise ValueError("Expected between 1 and 4096 explicit index input paths.")
    records = []
    remaining = MAX_TOTAL_SOURCE_BYTES
    for relative in sorted(paths):
        parts = relative.split("/")
        if (
            len(relative.encode()) > 512
            or any(part in {"", ".", ".."} for part in parts)
            or any(ch in relative for ch in "\\:")
            or any(ord(ch) < 32 or 127 <= ord(ch) <= 159 for ch in relative)
            or parts[0].casefold() in {".git", ".focus-agent"}
        ):
            raise ValueError(f"Invalid ordinary relative input path: {relative!r}")
        path = root
        for part in parts:
            path /= part
            info = path.lstat()
            if stat.S_ISLNK(info.st_mode) or getattr(info, "st_file_attributes", 0) & 0x400:
                raise ValueError(f"Index input must use ordinary files and directories: {relative}")
        data = read_bounded(path, min(remaining, MAX_SOURCE_BYTES))
        data.decode("utf-8")
        remaining -= len(data)
        records.append({"path": relative, "sha256": hashlib.sha256(data).hexdigest()})
    return records


def write_json(path: Path, payload: dict, *, pinned: bool = False) -> Path:
    data = (json.dumps(payload, ensure_ascii=False, separators=(",", ":")) + "\n").encode("utf-8")
    if len(data) > MAX_INDEX_BYTES:
        raise ValueError("The prepared index exceeds the 16 MiB Runtime bound.")
    if pinned:
        path = path / f"scip-sha256-{hashlib.sha256(data).hexdigest()}.json"
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as handle:
        temporary = Path(handle.name)
        try:
            handle.write(data)
            handle.flush()
            os.fsync(handle.fileno())
        except BaseException:
            handle.close()
            temporary.unlink(missing_ok=True)
            raise
    try:
        if pinned:
            try:
                # Publish complete bytes without replacing an existing name.
                os.link(temporary, path)
            except FileExistsError:
                info = path.lstat()
                if (
                    not stat.S_ISREG(info.st_mode)
                    or getattr(info, "st_file_attributes", 0) & 0x400
                    or read_bounded(path, MAX_INDEX_BYTES) != data
                ):
                    raise ValueError(f"Existing content-addressed bundle differs: {path}")
        else:
            temporary.replace(path)
    finally:
        temporary.unlink(missing_ok=True)
    return path


def index_documents(raw: dict, paths: set[str], encoding: str | None) -> list[dict]:
    documents = []
    seen = set()
    for row in raw["documents"]:
        relative = row["relative_path"]
        if relative not in paths or relative in seen:
            raise ValueError(f"Uncaptured or duplicate indexed document: {relative}")
        seen.add(relative)
        if row.get("position_encoding", 0) not in (0, 1, 2, 3):
            raise ValueError(f"Unsupported position encoding for {relative}.")
        if not row.get("position_encoding") and encoding is None:
            raise ValueError("Supply --position-encoding for the indexer's untagged documents.")
        # Keep the SCIP fields needed to navigate. Source text, tool
        # invocation arguments and external documentation stay out.
        documents.append({
            "relative_path": relative,
            "position_encoding": row.get("position_encoding", 0),
            "occurrences": [
                {key: item[key] for key in ("symbol", "symbol_roles", "range", "TypedRange") if key in item}
                for item in row.get("occurrences", [])
                if item.get("symbol")
            ],
        })
    if not documents:
        raise ValueError("The export has no indexed documents.")
    return documents


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    capture = commands.add_parser("capture", help="Record analysis inputs before running the indexer.")
    capture.add_argument("--workspace", type=Path, required=True)
    capture.add_argument("--paths-file", type=Path, required=True, help="UTF-8 file with one relative input path per line.")
    capture.add_argument("--output", type=Path, required=True)
    bundle = commands.add_parser("bundle", help="Verify the same inputs and package scip print --json output.")
    bundle.add_argument("--workspace", type=Path, required=True)
    bundle.add_argument("--before", type=Path, required=True)
    bundle.add_argument("--scip-json", type=Path, required=True)
    bundle.add_argument("--position-encoding", choices=("utf8", "utf16", "utf32"))
    destination = bundle.add_mutually_exclusive_group(required=True)
    destination.add_argument("--output", type=Path)
    destination.add_argument("--pinned-dir", type=Path, help="Existing host directory for the SHA-256 named bundle.")
    args = parser.parse_args()
    try:
        root = args.workspace.resolve(strict=True)
        pinned_dir = getattr(args, "pinned_dir", None)
        output = (
            pinned_dir.resolve(strict=True)
            if pinned_dir is not None
            else args.output.parent.resolve(strict=True) / args.output.name
        )
        if output.is_relative_to(root) or output.is_symlink():
            raise ValueError("Keep the index bundle and capture outside the model workspace.")
        if args.command == "capture":
            paths = read_bounded(args.paths_file, MAX_INDEX_BYTES).decode("utf-8").splitlines()
            write_json(output, {"inputs": revision_list(root, set(paths))})
            return

        inputs = json.loads(read_bounded(args.before, MAX_INDEX_BYTES))["inputs"]
        revisions = revision_list(root, {entry["path"] for entry in inputs})
        if inputs != revisions:
            raise ValueError("Index inputs changed since capture. Rebuild the index from a stable source snapshot.")
        raw = json.loads(read_bounded(args.scip_json, MAX_INDEX_BYTES))
        paths = {entry["path"] for entry in inputs}
        bundle_path = write_json(output, {
            "schema": "agent.scip-index.v1",
            "inputs": inputs,
            "default_position_encoding": args.position_encoding,
            "index": {"documents": index_documents(raw, paths, args.position_encoding)},
        }, pinned=pinned_dir is not None)
        if pinned_dir is not None:
            print(bundle_path)
    except (OSError, ValueError, KeyError, TypeError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
