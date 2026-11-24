"""Shared local Cargo validation cache without debug symbols or incremental generations.

Usage: python scripts/compact_cargo.py test -p agent-tui --test inflight_resume
This changes only the child command's environment; CI and global Cargo settings stay intact.
"""
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]


def compact_env(target):
    env = os.environ.copy()
    env['CARGO_TARGET_DIR'] = str(target)
    env['CARGO_INCREMENTAL'] = '0'
    for profile in ['DEV', 'TEST']:
        env[f'CARGO_PROFILE_{profile}_DEBUG'] = '0'
        env[f'CARGO_PROFILE_{profile}_STRIP'] = 'debuginfo'
    return env


def main():
    args = sys.argv[1:]
    if not args or args[0] not in ['build', 'test', 'check', 'clippy']:
        raise SystemExit('usage: compact_cargo.py build|test|check|clippy [Cargo arguments]')
    target = ROOT / 'target' / ('compact-windows' if os.name == 'nt' else 'compact-linux')
    command = ['cargo', args[0], '--offline', '--locked', *args[1:]]
    return subprocess.run(command, cwd=ROOT, env=compact_env(target)).returncode


if __name__ == '__main__':
    raise SystemExit(main())
