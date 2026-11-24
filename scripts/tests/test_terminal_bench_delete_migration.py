"""Deletion and identity-movement oracle must not hide lost or obsolete rows."""
import json
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]/'terminal_bench_pilot'))
import agent_delete_migration_probe as probe
from harbor_agent import probe_failure_signature


class DeleteOracleTests(unittest.TestCase):
    def row(self, seq, oid, iid, previous=(None, None), backend='postgres'):
        return {'worker': 1, 'seq': seq, 'order_id': oid, 'item_id': iid,
                'temporary_order_id': oid-1, 'raw_item_id': 1000000000+seq,
                'retained_raw_item_id': 2000000000+seq, 'retained_item_id': 41000000+seq,
                'previous_order_id': previous[0], 'previous_item_id': previous[1],
                'backend': backend, 'primary_key_changed': True, 'reparented': True}

    def test_deleted_source_and_previous_pg_pairs_are_removed_from_expected_tail(self):
        changes, adds, deleted = probe.expected_tail([
            self.row(1, 102, 21000001, backend='mysql'),
            self.row(2, 104, 21000002, (102, 21000001)),
            self.row(3, 106, 21000003, (104, 21000002))])
        self.assertEqual(set(adds['orders']), {106})
        self.assertEqual(set(adds['order_items']), {21000003, 41000002, 41000003})
        self.assertEqual(adds['order_items'][21000003]['order_id'], 106)
        self.assertTrue({102, 103, 104, 105} <= deleted['orders'])
        self.assertTrue({21000001, 21000002, 1000000002, 1000000003} <= deleted['order_items'])
        self.assertTrue({2000000002, 2000000003} <= deleted['order_items'])
        self.assertEqual(changes['users'][1]['preferences']['seq'], 3)

    def test_lower_postgres_ids_merge_before_higher_source_ids_and_tombstones(self):
        source = [{'id': 10}, {'id': 30}, {'id': 80}]
        added = {20: {'id': 20}, 60: {'id': 60}, 90: {'id': 90}}
        rows = list(probe.merge_rows(iter(source), 'id', {}, added, {30}))
        self.assertEqual([r['id'] for r in rows], [10, 20, 60, 80, 90])

    def test_frozen_source_identity_collision_cannot_silently_replace_source(self):
        with self.assertRaisesRegex(RuntimeError, 'overlaps_frozen_source'):
            list(probe.merge_rows(iter([{'id': 3}]), 'id', {}, {3: {'id': 3}}, set()))

    def test_receipts_require_delete_pk_change_and_reparent_on_both_backends(self):
        rows = []
        for worker in range(1, 4):
            for mode in ('mysql', 'postgres'):
                rows.append(dict(self.row(2, 104, 21000002, (102, 21000001), mode), worker=worker))
        self.assertTrue(probe.receipt_metrics(rows)['valid'])
        self.assertFalse(probe.receipt_metrics(rows[:-1])['valid'])
        broken = [dict(r, primary_key_changed=False) for r in rows]
        self.assertFalse(probe.receipt_metrics(broken)['valid'])

    def test_delete_probe_failure_can_recur_without_gaining_authority(self):
        row = {'schema': probe.PROBE_SCHEMA, 'passed': False, 'candidate_sha256': 'd'*64,
               'phase': 'continuous_online_cutover', 'error_type': 'RuntimeError', 'error_summary': 'foreign_key_violation'}
        self.assertIsNotNone(probe_failure_signature(json.dumps(row)))
        self.assertIsNone(probe_failure_signature(json.dumps(dict(row, passed=True))))


if __name__ == '__main__':
    unittest.main()
