"""Export read-only recovered accounting evidence; never finalize or resume."""
import argparse
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from terminal_bench_pilot.credential_relay import inspect_attempt_ledger


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('ledger', type=Path)
    args = parser.parse_args()
    evidence = inspect_attempt_ledger(args.ledger)
    print(json.dumps(evidence, indent=2))
    return 2 if evidence['ledger_error'] else 0


if __name__ == '__main__':
    sys.exit(main())
