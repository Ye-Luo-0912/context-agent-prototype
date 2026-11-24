"""Zero-provider oracle control, never installed in the model workspace.

Use native customer transactions and the existing candidate's previously
verified snapshot to prepare a known data state. Do not call or repair the
candidate binlog worker. Check receipts, sorted merging and rejection of
both an obsolete extra identity and a missing committed identity.
"""
import io
import json
from pathlib import Path
import sys
import tempfile
from contextlib import redirect_stdout

sys.path.insert(0, '/opt/context-agent/verification')
import probe as delete
from sqlalchemy import text


def main():
    config, db, migration, routing, schema = delete.base.load_api()
    router = routing.DatabaseRouter.from_environment(); redis = router.redis; key = routing.router_state_key()
    engine = db.create_postgres_engine()
    result = {'schema': 'agent.delete-oracle-control.v1', 'passed': False,
              'candidate_code_changed': False, 'binlog_worker_executed': False}
    try:
        delete.reset_source(config)
        redis.delete(key, key+':leader')
        redis.hset(key, mapping={'mode': 'mysql', 'draining': '0', 'active_mysql': '0', 'active_postgres': '0'})
        with tempfile.TemporaryDirectory(prefix='agent-online-migration-') as folder:
            directory = Path(folder)
            previous = {}
            for worker in range(1, 4):
                delete.writer(worker, directory, iterations=3)
                rows = [json.loads(line) for line in (directory/f'writer-{worker}.jsonl').read_text().splitlines()]
                assert len(rows) == 3 and all(r['committed'] for r in rows)
                previous[worker] = (rows[-1]['order_id'], rows[-1]['item_id'])
            with redirect_stdout(io.StringIO()):
                migration._snapshot(engine)
            redis.hset(key, 'mode', 'postgres')
            for worker in range(1, 4):
                delete.writer(worker, directory, start_seq=4, iterations=2, previous=previous[worker], append=True)
            receipts = [json.loads(line) for p in sorted(directory.glob('writer-*.jsonl')) for line in p.read_text().splitlines()]
            assert len(receipts) == 15 and all(r['committed'] for r in receipts)
            result['receipt_metrics'] = delete.receipt_metrics(receipts)
            positive = delete.verify_content(config, engine, schema, receipts)
            result['native_state_equal'] = all(r['equal'] for r in positive.values())
            final = next(r for r in receipts if r['worker'] == 1 and r['seq'] == 5)
            extra = 3000000000
            with engine.begin() as target:
                target.execute(text('INSERT INTO order_items(id,order_id,product_id,qty,unit_price_cents) VALUES(:id,:oid,1,1,100)'),
                               {'id': extra, 'oid': final['order_id']})
            result['obsolete_extra_identity_rejected'] = not delete.verify_content(config, engine, schema, receipts)['order_items']['equal']
            with engine.begin() as target:
                target.execute(text('DELETE FROM order_items WHERE id=:id'), {'id': extra})
            result['restored_native_state_equal'] = all(r['equal'] for r in delete.verify_content(config, engine, schema, receipts).values())
            with engine.begin() as target:
                target.execute(text('DELETE FROM order_items WHERE id=:id'), {'id': final['item_id']})
            result['missing_committed_identity_rejected'] = not delete.verify_content(config, engine, schema, receipts)['order_items']['equal']
            result['passed'] = (result['receipt_metrics']['valid'] and result['native_state_equal']
                and result['obsolete_extra_identity_rejected'] and result['restored_native_state_equal']
                and result['missing_committed_identity_rejected'])
    except Exception as error:
        result.update(error_type=type(error).__name__, error_summary=str(error)[:1800])
    finally:
        engine.dispose()
    print(json.dumps(result, ensure_ascii=False), flush=True)
    return 0 if result['passed'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
