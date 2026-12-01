"""Deterministic, intentionally legacy project for the warehouse workflow."""
from hashlib import file_digest
from pathlib import Path

EDITABLE = {"warehouse/store.py", "warehouse/service.py", "warehouse/cli.py", "test_transfer.py", "MIGRATION.md"}
SOURCE = {
    "warehouse/__init__.py": "",
    "warehouse/legacy.py": '''from contextlib import closing
import sqlite3

def create_v1(path):
    with closing(sqlite3.connect(path)) as db, db:
        db.execute("CREATE TABLE IF NOT EXISTS stock (warehouse TEXT NOT NULL, sku TEXT NOT NULL, "
                   "quantity INTEGER NOT NULL, PRIMARY KEY(warehouse, sku))")
        db.execute("PRAGMA user_version=1")

def balance(path, warehouse, sku):
    with closing(sqlite3.connect(path)) as db, db:
        row = db.execute("SELECT quantity FROM stock WHERE warehouse=? AND sku=?",
                         (warehouse, sku)).fetchone()
    return row[0] if row else 0
''',
    "warehouse/cli.py": '''import argparse

from . import legacy

def main():
    parser = argparse.ArgumentParser()
    sub = parser.add_subparsers(dest="op", required=True)
    for name in ("stock", "init"):
        command = sub.add_parser(name)
        command.add_argument("db")
        if name == "stock":
            command.add_argument("warehouse")
            command.add_argument("sku")
    args = parser.parse_args()
    if args.op == "init":
        legacy.create_v1(args.db)
    else:
        print(legacy.balance(args.db, args.warehouse, args.sku))

if __name__ == "__main__":
    main()
''',
    "test_legacy.py": '''from contextlib import closing
from pathlib import Path
import sqlite3
import tempfile
import unittest
from warehouse import legacy

class LegacyTests(unittest.TestCase):
    def test_original_balance(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "ledger.sqlite"
            legacy.create_v1(path)
            with closing(sqlite3.connect(path)) as db, db:
                db.execute("INSERT INTO stock VALUES('A', 'ITEM', 8)")
            self.assertEqual(legacy.balance(path, "A", "ITEM"), 8)
            self.assertEqual(legacy.balance(path, "B", "ITEM"), 0)
''',
    "TASK.md": Path(__file__).with_name("TASK.md").read_text(encoding="utf8"),
}


def seed(root):
    root.mkdir(parents=True, exist_ok=False)
    for name, text in sorted(SOURCE.items()):
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf8", newline="\n")


def digest(path):
    with path.open("rb") as stream:
        return file_digest(stream, "sha256").hexdigest()


def snapshot(root):
    return {path.relative_to(root).as_posix(): digest(path) for path in sorted(root.rglob("*"))
            if path.is_file() and "__pycache__" not in path.parts and ".focus-agent" not in path.parts}
