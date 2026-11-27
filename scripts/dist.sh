#!/usr/bin/env bash
# Build and stage the native agent and optional desktop client.
# Usage: scripts/dist.sh [target-dir] [output-dir]
set -euo pipefail

target_dir="${1:-target}"
version="$(sed -n 's/^version[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' Cargo.toml | head -n1)"
if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+([-+][A-Za-z0-9.+-]+)?$ ]]; then
    echo "Cargo.toml does not declare a package version" >&2
    exit 1
fi
output="${2:-dist/$version}"
leaf="$(basename -- "$output")"
case "$leaf" in ''|.|..|/) echo "invalid package output directory" >&2; exit 1;; esac
parent="$(dirname -- "$output")"
mkdir -p -- "$parent"
parent="$(cd -- "$parent" && pwd -P)"
out="$parent/$leaf"

source_sha="$(git rev-parse HEAD 2>/dev/null || echo "unknown (no git checkout)")"
if [[ -f NATIVE_SOURCE.json ]]; then
    frozen_revision="$(python3 -B scripts/freeze_native_source.py --verify .)"
fi
if worktree="$(git status --porcelain --untracked-files=normal 2>/dev/null)"; then
    if [ -n "$worktree" ]; then source_status=dirty; else source_status=clean; fi
else
    source_status=unknown
fi

binaries=(agent-tui agent-session agent-host agent-context-service)
build=(build --locked --release --target-dir "$target_dir")
for name in "${binaries[@]}"; do build+=(--bin "$name"); done
cargo "${build[@]}"
case "$(uname -s)" in
    MINGW*|MSYS*|CYGWIN*) suffix=.exe ;;
    *) suffix= ;;
esac

# Finish a fresh package before moving a prior version out of its way.
stage="$(mktemp -d "$parent/.focus-agent-dist-XXXXXXXX")"
for name in "${binaries[@]}"; do
    binary="$name$suffix"
    cp -- "$target_dir/release/$binary" "$stage/$binary"
done
cat > "$stage/SOURCE.txt" <<EOF
repository: context-agent-prototype
rust_source_sha: ${source_sha}
worktree: ${source_status}
cargo_version: ${version}
built_at: $(date -u +%Y-%m-%dT%H:%M:%SZ)
EOF

if [[ -f NATIVE_SOURCE.json ]]; then
    verified="$(python3 -B scripts/freeze_native_source.py --verify .)"
    [[ "$verified" == "$frozen_revision" ]]
    echo "native_source_sha256: $verified" >> "$stage/SOURCE.txt"
fi

if command -v dotnet >/dev/null 2>&1 &&
    sdk_version="$(dotnet --version 2>/dev/null)" && [ -n "$sdk_version" ]; then
    dotnet publish apps/Agent.Desktop/Agent.Desktop.csproj -c Release --artifacts-path "$target_dir/dotnet-artifacts" -o "$stage/desktop"
    echo "dotnet_sdk: $sdk_version" >> "$stage/SOURCE.txt"
else
    echo "desktop: NOT_RUN (no compatible .NET SDK)" >> "$stage/SOURCE.txt"
fi

(
    cd -- "$stage"
    if command -v sha256sum >/dev/null 2>&1; then
        find . -type f ! -path ./SHA256SUMS -exec sha256sum {} + > SHA256SUMS
    else
        find . -type f ! -path ./SHA256SUMS -exec shasum -a 256 {} + > SHA256SUMS
    fi
)

backup=
if [ -e "$out" ] || [ -L "$out" ]; then
    if [ -L "$out" ] || [ ! -d "$out" ] ||
        ! grep -q '^repository: context-agent-prototype[[:space:]]*$' "$out/SOURCE.txt"; then
        echo "existing destination is not a local agent package: $out (new staging: $stage)" >&2
        exit 1
    fi
    backup="$(mktemp -d "$parent/.$leaf.previous-XXXXXXXX")"
    rmdir -- "$backup"
    mv -T -- "$out" "$backup"
fi
if ! mv -T -- "$stage" "$out"; then
    if [ -n "$backup" ] && [ ! -e "$out" ] && [ ! -L "$out" ]; then
        mv -T -- "$backup" "$out"
    fi
    exit 1
fi
if [ -n "$backup" ]; then echo "previous dist: $backup"; fi
echo "dist ready: $out"
cat "$out/SHA256SUMS"
