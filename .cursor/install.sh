#!/usr/bin/env bash
# Cloud Agent install: bring the default base image up to the toolchains this
# repository pins, then warm the workspace build.
#
# Intended for the Ubuntu Cloud Agent image selected by environment.json.
#
# Pins (kept in lockstep with .github/workflows/ci.yml and global.json):
#   - Rust     1.97.1  (rustfmt + clippy)   -- edition 2024 workspace
#   - .NET SDK 10.0.301                      -- Avalonia desktop + client tests
#   - Python   3.12 (from the base image)   -- docs gate + agent-eval probes
set -euo pipefail

RUST_VERSION="1.97.1"
DOTNET_VERSION="10.0.301"

echo "==> Rust ${RUST_VERSION} (rustfmt, clippy)"
rustup toolchain install "${RUST_VERSION}" \
  --profile minimal --component rustfmt --component clippy --no-self-update
rustup default "${RUST_VERSION}"

echo "==> .NET SDK ${DOTNET_VERSION}"
DOTNET_INSTALL_DIR="${DOTNET_ROOT:-$HOME/.dotnet}"
if [ "$(dotnet --version 2>/dev/null || true)" != "${DOTNET_VERSION}" ]; then
  installer="$(mktemp)"
  trap 'rm -f -- "$installer"' EXIT
  curl -fsSL https://dot.net/v1/dotnet-install.sh -o "$installer"
  bash "$installer" --version "${DOTNET_VERSION}" --install-dir "${DOTNET_INSTALL_DIR}"
  # The base image places Cargo's bin directory on PATH in new shells.
  # Keep any existing launcher and check the effective version below.
  CARGO_BIN="${CARGO_HOME:-$HOME/.cargo}/bin"
  mkdir -p "${CARGO_BIN}"
  if [[ ! -e "${CARGO_BIN}/dotnet" && ! -L "${CARGO_BIN}/dotnet" ]]; then
    ln -s "${DOTNET_INSTALL_DIR}/dotnet" "${CARGO_BIN}/dotnet"
  fi
  hash -r
fi

echo "==> Toolchain versions"
rustc --version
cargo --version
dotnet --version
test "$(dotnet --version)" = "${DOTNET_VERSION}"
python3 --version

echo "==> Warm the Rust workspace build (also builds agent-host for the .NET chain test)"
cargo build --workspace

echo "==> Install complete"
