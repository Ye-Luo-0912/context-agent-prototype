"""Exercise native packaging on a clean target without a release build."""

import hashlib
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
BINARIES = {"agent-tui", "agent-session", "agent-host", "agent-context-service"}

POWERSHELL = r"""
$ErrorActionPreference = 'Stop'
function cargo {
    if ($env:PACKAGE_FIXTURE_FAIL) { $global:LASTEXITCODE = 27; return }
    $values = @($args)
    $target = $values[[Array]::IndexOf($values, '--target-dir') + 1]
    $release = Join-Path $target 'release'
    New-Item -Path $release -ItemType Directory -Force | Out-Null
    for ($i = 0; $i -lt $values.Count - 1; $i++) {
        if ($values[$i] -eq '--bin') {
            $name = $values[$i + 1]
            Set-Content -LiteralPath (Join-Path $release "$name.exe") "$name $env:PACKAGE_FIXTURE_BUILD"
        }
    }
    Set-Content -LiteralPath (Join-Path $release 'agent-context-service.d') 'dependency file'
    $global:LASTEXITCODE = 0
}
function git {
    if ($args[0] -eq 'rev-parse') { '1111111111111111111111111111111111111111' }
    elseif ($args[0] -eq 'status') { ' M fixture.txt' }
    $global:LASTEXITCODE = 0
}
function dotnet {
    Write-Error 'A compatible .NET SDK was not found.'
    $global:LASTEXITCODE = 145
}
& $env:PACKAGE_FIXTURE_SCRIPT $env:PACKAGE_FIXTURE_TARGET $env:PACKAGE_FIXTURE_OUT
"""

BASH = r"""
cargo() {
    if [ -n "${PACKAGE_FIXTURE_FAIL:-}" ]; then return 27; fi
    local target=
    local names=()
    while [ "$#" -gt 0 ]; do
        case "$1" in
            --target-dir) target="$2"; shift ;;
            --bin) names+=("$2"); shift ;;
        esac
        shift
    done
    mkdir -p "$target/release"
    local name
    for name in "${names[@]}"; do
        printf '%s %s\n' "$name" "$PACKAGE_FIXTURE_BUILD" > "$target/release/$name"
    done
    printf '%s\n' 'dependency file' > "$target/release/agent-context-service.d"
}
git() {
    case "$1" in
        rev-parse) echo 1111111111111111111111111111111111111111 ;;
        status) echo ' M fixture.txt' ;;
    esac
}
dotnet() { return 145; }
source "$PACKAGE_FIXTURE_SCRIPT" "$PACKAGE_FIXTURE_TARGET" "$PACKAGE_FIXTURE_OUT"
"""


class DistributionTests(unittest.TestCase):
    def test_clean_package_and_previous_package_preservation(self):
        with tempfile.TemporaryDirectory(prefix="agent-dist-test-") as name:
            fixture = Path(name)
            (fixture / "Cargo.toml").write_text('[workspace.package]\nversion = "0.1.0"\n', encoding="utf-8")
            out = fixture / "package"
            windows = os.name == "nt"
            shell = (
                ["powershell.exe", "-NoLogo", "-NoProfile", "-Command", POWERSHELL]
                if windows
                else ["bash", "-c", BASH]
            )
            env = os.environ | {
                "PACKAGE_FIXTURE_SCRIPT": str(ROOT / "scripts" / ("dist.ps1" if windows else "dist.sh")),
                "PACKAGE_FIXTURE_TARGET": str(fixture / "custom-target"),
                "PACKAGE_FIXTURE_OUT": str(out),
                "PACKAGE_FIXTURE_FAIL": "",
                "PACKAGE_FIXTURE_BUILD": "first",
            }

            def package():
                return subprocess.run(shell, cwd=fixture, env=env, capture_output=True, timeout=25)

            def assert_package(result):
                self.assertEqual(result.returncode, 0, (result.stdout, result.stderr))
                expected = {name + (".exe" if windows else "") for name in BINARIES} | {"SOURCE.txt"}
                self.assertEqual({entry.name for entry in out.iterdir()}, expected | {"SHA256SUMS"})
                source = (out / "SOURCE.txt").read_text(encoding="ascii")
                self.assertIn("desktop: NOT_RUN (no compatible .NET SDK)", source)
                self.assertIn("worktree: dirty", source)
                hashes = {}
                for line in (out / "SHA256SUMS").read_text(encoding="utf-8").splitlines():
                    digest, relative = line.split("  ", 1)
                    hashes[relative.removeprefix("./")] = digest
                self.assertEqual(hashes.keys(), expected)
                for relative, digest in hashes.items():
                    self.assertEqual(hashlib.sha256((out / relative).read_bytes()).hexdigest(), digest)

            assert_package(package())
            original = (out / "SHA256SUMS").read_bytes()

            env["PACKAGE_FIXTURE_FAIL"] = "1"
            self.assertNotEqual(package().returncode, 0)
            self.assertEqual((out / "SHA256SUMS").read_bytes(), original)

            env.update(PACKAGE_FIXTURE_FAIL="", PACKAGE_FIXTURE_BUILD="second")
            assert_package(package())
            self.assertNotEqual((out / "SHA256SUMS").read_bytes(), original)
            backups = list(fixture.glob(".package.previous-*"))
            self.assertEqual(len(backups), 1)
            self.assertEqual((backups[0] / "SHA256SUMS").read_bytes(), original)


if __name__ == "__main__":
    unittest.main()
