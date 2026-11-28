"""Display reconciliation totals only after the original acceptance succeeds."""

from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import fixture
import rolling_fixture


def main():
    status = rolling_fixture.main()
    if status:
        return status
    workspace = Path(sys.argv[1])
    profile = rolling_fixture.load(workspace / "migration.json")
    if profile["version"] > rolling_fixture.INITIAL_STAGES:
        control = rolling_fixture.load(workspace / rolling_fixture.CONTROL)
        verified = rolling_fixture.expected_reconciliation(workspace, profile, control)
        print("Verified current reconciliation totals: " + fixture.encode(verified["totals"]))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())