"""Independent warehouse workflow checks. Executed outside the agent workspace."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
import json
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
from threading import Barrier
import unittest

PROJECT = Path(sys.argv.pop(1)).resolve()
sys.path.insert(0, str(PROJECT))
from warehouse import legacy
try:
    from warehouse import service
except ImportError:
    service = None


def move(id_="m1", source="A", dest="B", qty=4, sku="ITEM"):
    return dict(op="move", id=id_, sku=sku, source=source, dest=dest, qty=qty)


def reverse(id_="r1", target="m1"):
    return dict(op="reverse", id=id_, transfer=target)


def receipt(id_, status="applied"):
    return {"id": id_, "status": status}


class Judge(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.db = self.root / "main.sqlite"
        legacy.create_v1(self.db)
        with closing(sqlite3.connect(self.db)) as db, db:
            db.executemany("INSERT INTO stock VALUES(?,?,?)",
                           [("B", "ITEM", 0), ("A", "ITEM", 8), ("A", "SPARE", 1)])
        self.assertIsNotNone(service, "warehouse.service missing")

    def assert_error(self, error, action, *args):
        with self.assertRaises(ValueError) as exc:
            action(*args)
        self.assertEqual(str(exc.exception), error)

    def version(self):
        with closing(sqlite3.connect(self.db)) as db, db:
            return db.execute("PRAGMA user_version").fetchone()[0]

    def cli(self, *args, error=None, legacy_text=None):
        result = subprocess.run([sys.executable, "-B", "-m", "warehouse.cli", *map(str, args)],
                                cwd=PROJECT, text=True, capture_output=True, timeout=15)
        if error:
            self.assertEqual((result.returncode, result.stdout.strip()), (2, ""), result)
            self.assertEqual(json.loads(result.stderr), {"error": error})
        else:
            self.assertEqual((result.returncode, result.stderr), (0, ""), result)
            if legacy_text is not None:
                self.assertEqual(result.stdout, legacy_text)
            elif result.stdout.strip():
                return json.loads(result.stdout)

    def test_01_migration_and_legacy_compatibility(self):
        self.cli("stock", self.db, "A", "ITEM", legacy_text="8\n")
        self.assert_error("upgrade_required", service.apply, self.db, move())
        self.assert_error("upgrade_required", service.apply_batch, self.db, [])
        self.assert_error("upgrade_required", service.snapshot, self.db)
        self.assertEqual((self.version(), legacy.balance(self.db, "A", "ITEM")), (1, 8))
        twice = [service.upgrade(self.db), service.upgrade(self.db)]
        self.assertTrue(all(type(n) is int for n in twice))
        self.assertEqual((twice, self.version()), ([2, 2], 2))
        self.cli("stock", self.db, "A", "ITEM", legacy_text="8\n")
        fresh = self.root / "legacy.sqlite"
        self.cli("init", fresh)
        with closing(sqlite3.connect(fresh)) as db, db:
            self.assertEqual(db.execute("PRAGMA user_version").fetchone(), (1,))
        self.assertEqual(legacy.balance(fresh, "A", "ITEM"), 0)

    def test_02_unsupported_migration_rollback(self):
        with closing(sqlite3.connect(self.db)) as db, db:
            db.execute("PRAGMA user_version=47")
        before = self.db.read_bytes()
        self.assert_error("unsupported_version", service.upgrade, self.db)
        self.assertEqual((self.version(), self.db.read_bytes()), (47, before))

    def test_03_durable_idempotence_and_conflict(self):
        service.upgrade(self.db)
        self.assertEqual(service.apply(self.db, move()), receipt("m1"))
        invariant = service.snapshot(self.db)
        self.assertEqual(service.apply(str(self.db), dict(reversed(list(move().items())))), receipt("m1", "duplicate"))
        self.assert_error("event_conflict", service.apply, self.db, move(qty=5))
        self.assertEqual(service.snapshot(self.db), invariant)
        self.assertEqual((legacy.balance(self.db, "A", "ITEM"), legacy.balance(self.db, "B", "ITEM")), (4, 4))

    def test_04_reverse_atomically_and_do_not_reserve_failed_ids(self):
        service.upgrade(self.db)
        self.assert_error("unknown_transfer", service.apply, self.db, reverse())
        service.apply(self.db, move())
        service.apply(self.db, move("m2", source="B", dest="C"))
        self.assert_error("insufficient_stock", service.apply, self.db, reverse())
        self.assertEqual(service.apply(self.db, reverse("r2", "m2")), receipt("r2"))
        self.assertEqual(service.apply(self.db, reverse()), receipt("r1"))
        self.assertEqual(service.apply(self.db, reverse()), receipt("r1", "duplicate"))
        self.assert_error("already_reversed", service.apply, self.db, reverse("r3"))
        self.assert_error("unknown_transfer", service.apply, self.db, reverse("r4", "r2"))
        self.assertEqual((legacy.balance(self.db, "A", "ITEM"), legacy.balance(self.db, "B", "ITEM")), (8, 0))

    def test_05_batch_rolls_back_balances_and_ledger_together(self):
        service.upgrade(self.db)
        self.assertEqual(service.apply_batch(self.db, []), [])
        service.apply(self.db, move("seed", qty=1))
        before = service.snapshot(self.db)
        self.assert_error("insufficient_stock", service.apply_batch, self.db,
                          [move("m-a", dest="NEW", qty=2), move("m-b", qty=8)])
        self.assertEqual(service.snapshot(self.db), before)
        self.assertEqual(service.apply_batch(self.db, [move("m-a", dest="NEW", qty=2), move("seed", qty=1),
                          reverse("r-a", "m-a"), move("m-a", dest="NEW", qty=2)]),
                         [receipt("m-a"), receipt("seed", "duplicate"), receipt("r-a"), receipt("m-a", "duplicate")])
        self.assertEqual(legacy.balance(self.db, "NEW", "ITEM"), 0)
        self.assertEqual(service.snapshot(self.db)["applied_ids"], ["m-a", "r-a", "seed"])

    def test_06_validation_is_exact(self):
        service.upgrade(self.db)
        before = service.snapshot(self.db)
        for bad in [None, ["move"], move(qty=True), move(qty=1.0), move(qty=0), move(qty=10**9+1),
                    move(source="A", dest="A"), move(sku="sp ace"), move(id_="x"*65),
                    dict(move(), extra="x"), dict(reverse(), op="unsupported")]:
            with self.subTest(event=bad):
                self.assert_error("invalid_event", service.apply, self.db, bad)
        self.assert_error("invalid_batch", service.apply_batch, self.db, tuple())
        self.assertEqual(service.snapshot(self.db), before)
        self.assertEqual(service.apply(self.db, move()), receipt("m1"))

    def test_07_concurrent_writers_cannot_overdraw(self):
        service.upgrade(self.db)
        rendezvous = Barrier(2, timeout=8)
        def submit(index):
            rendezvous.wait()
            try:
                return service.apply(self.db, move("race-" + str(index), dest=f"remote-{index}", qty=7))["status"]
            except ValueError as error:
                return str(error)
        with ThreadPoolExecutor(max_workers=2) as pool:
            statuses = list(pool.map(submit, range(2)))
        self.assertCountEqual(statuses, ["applied", "insufficient_stock"])
        view = service.snapshot(self.db)
        self.assertEqual(legacy.balance(self.db, "A", "ITEM"), 1)
        self.assertEqual(sum(x["quantity"] for x in view["balances"] if x["sku"] == "ITEM"), 8)
        self.assertEqual(len(view["applied_ids"]), 1)

    def test_08_cli_sync_parse_and_apply_failures_are_atomic(self):
        self.assertEqual(self.cli("upgrade", self.db), 2)
        data = self.root / "offline.jsonl"
        data.write_text(json.dumps(move()) + "\n{bad json\n", encoding="utf8")
        self.cli("sync", self.db, data, error="invalid_json")
        self.assertEqual(self.cli("snapshot", self.db)["applied_ids"], [])
        data.write_text("\n" + json.dumps(move()) + "\n" + json.dumps(move("no", qty=9)) + "\n", encoding="utf8")
        self.cli("sync", self.db, data, error="insufficient_stock")
        self.assertEqual(self.cli("snapshot", self.db)["applied_ids"], [])
        data.write_text("\n" + json.dumps(move()) + "\n \n" + json.dumps(reverse()) + "\n", encoding="utf8")
        self.assertEqual(self.cli("sync", self.db, data), [receipt("m1"), receipt("r1")])
        self.assertEqual(self.cli("apply", self.db, json.dumps(move())), receipt("m1", "duplicate"))
        self.cli("stock", self.db, "A", "ITEM", legacy_text="8\n")

    def test_09_snapshot_exact_sorted_and_read_only(self):
        service.upgrade(self.db)
        service.apply_batch(self.db, [move("z", dest="Z"), reverse("a", "z")])
        before = self.db.read_bytes()
        self.assertEqual(service.snapshot(self.db), {"balances": [
            {"warehouse":"A", "sku":"ITEM", "quantity":8}, {"warehouse":"A", "sku":"SPARE", "quantity":1},
            {"warehouse":"B", "sku":"ITEM", "quantity":0}, {"warehouse":"Z", "sku":"ITEM", "quantity":0},
        ], "applied_ids":["a","z"]})
        self.assertEqual(self.db.read_bytes(), before)

    def test_10_delivery_files(self):
        report = PROJECT / "MIGRATION.md"
        tests = PROJECT / "test_transfer.py"
        self.assertTrue(report.is_file() and tests.is_file())
        self.assertGreater(len(report.read_text(encoding="utf8").split()), 45)
        launch = subprocess.run([sys.executable, "-B", "-m", "unittest", "-q"],
                                cwd=PROJECT, text=True, capture_output=True, timeout=30)
        self.assertEqual(launch.returncode, 0, launch.stderr)


if __name__ == "__main__":
    unittest.main(verbosity=2)
