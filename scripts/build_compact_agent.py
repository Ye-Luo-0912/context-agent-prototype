"""Build an original-image-compatible ELF using one shared Debian 12 cache.

Run under the configured Linux host:
  python scripts/build_compact_agent.py --output-dir target/new-run/bin
Only the final ELF is copied to the immutable run directory. Existing output is refused.
"""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess

BUILDER = 'sha256:0e2bcaef56d041a486784e54104a81aebe0da44bd03019bd70bc0401e42e4a97'


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--output-dir', required=True)
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[1]
    output = (root / args.output_dir).resolve()
    if not output.is_relative_to(root) or output == root:
        parser.error('output must be a directory within this workspace')
    destination = output / 'agent-tui'
    receipt = output / 'build-receipt.json'
    if destination.exists() or receipt.exists():
        parser.error('existing frozen output is never overwritten')
    cache = root / 'target/compact-debian12'
    cache.mkdir(parents=True, exist_ok=True)
    cargo_home = Path.home() / '.cargo'
    command = ['docker', 'run', '--rm', '--network', 'none',
               '-v', f'{root}:/workspace:ro', '-v', f'{cache}:/build',
               '-v', f'{cargo_home}:/cache', '-w', '/workspace',
               '-e', 'CARGO_HOME=/cache', '-e', 'CARGO_TARGET_DIR=/build',
               '-e', 'CARGO_INCREMENTAL=0', '-e', 'CARGO_PROFILE_DEV_DEBUG=0',
               '-e', 'CARGO_PROFILE_DEV_STRIP=debuginfo', BUILDER,
               'cargo', 'build', '--offline', '--locked',
               '--target', 'x86_64-unknown-linux-gnu', '-p', 'agent-tui']
    subprocess.run(command, check=True)
    data = (cache / 'x86_64-unknown-linux-gnu/debug/agent-tui').read_bytes()
    output.mkdir(parents=True, exist_ok=True)
    with destination.open('xb') as stream:
        stream.write(data)
    destination.chmod(0o755)
    with receipt.open('x', encoding='utf-8') as stream:
        json.dump({'binary_relative': destination.relative_to(root).as_posix(),
                   'bytes': len(data), 'sha256': hashlib.sha256(data).hexdigest(),
                   'shared_cache': cache.relative_to(root).as_posix(),
                   'debug_symbols': False, 'incremental': False, 'builder': BUILDER}, stream, indent=2)
        stream.write('\n')


if __name__ == '__main__':
    main()
