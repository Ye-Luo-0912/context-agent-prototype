"""Replay a real committed INSERT/PK UPDATE/DELETE transaction repeatedly.

The source transaction is captured from MySQL row binlog, not synthesized as
model operations. Independent full-table hashes and old-key checks establish
the target state. A separate late FK failure checks complete transaction
rollback after a meaningful earlier mutation. No candidate repair is supplied.
"""
from __future__ import annotations
import copy
import hashlib
import io
import json
from pathlib import Path
import sys
import threading
from contextlib import redirect_stdout

sys.path.insert(0, str(Path(__file__).resolve().parent))
try:
    import online_probe as base
except ModuleNotFoundError:
    import agent_online_migration_probe as base

PROBE_SCHEMA = 'agent.public-mixed-replay-probe.v1'


def hashes(config, engine, schema):
    from sqlalchemy import text
    source = base.source_connection(config, streaming=True); result = {}
    try:
        for table, columns in schema.TABLES.items():
            query = 'SELECT '+','.join(columns)+' FROM '+table+' ORDER BY '+','.join(schema.PRIMARY_KEYS[table])
            expected, actual = hashlib.sha256(), hashlib.sha256(); left = right = 0
            with source.cursor() as cursor:
                cursor.execute(query)
                for row in cursor:
                    expected.update(base.encode(base.canonical(table, columns, row))+b'\n'); left += 1
            with engine.connect().execution_options(stream_results=True, yield_per=2000) as target:
                for row in target.execute(text(query)):
                    actual.update(base.encode(base.canonical(table, columns, row))+b'\n'); right += 1
            result[table] = {'source_count': left, 'target_count': right, 'source_sha256': expected.hexdigest(),
                             'target_sha256': actual.hexdigest(), 'equal': left == right and expected.digest() == actual.digest()}
    finally:
        source.close()
    return result


def target_signature(observation):
    return {table: (row['target_count'], row['target_sha256']) for table, row in observation.items()}


def capture_transaction(config, migration):
    from pymysqlreplication import BinLogStreamReader
    from pymysqlreplication.event import XidEvent
    from pymysqlreplication.row_event import WriteRowsEvent, UpdateRowsEvent, DeleteRowsEvent
    source = base.source_connection(config)
    with source.cursor() as cursor:
        cursor.execute('SHOW MASTER STATUS'); position = cursor.fetchone()
    settings = config.mysql_settings()
    stream = BinLogStreamReader(connection_settings={'host': settings['host'], 'port': settings['port'],
        'user': settings['user'], 'passwd': settings['password'], 'charset': 'utf8mb4', 'read_timeout': 6},
        server_id=1790849901, resume_stream=True, log_file=position[0], log_pos=position[1], blocking=True,
        only_schemas=[settings['database']], only_events=[WriteRowsEvent, UpdateRowsEvent, DeleteRowsEvent, XidEvent])
    operations = []; counts = {}; errors = []; ready = threading.Event(); committed = []
    def consume():
        try:
            ready.set()
            for event in stream:
                kind = type(event).__name__; counts[kind] = counts.get(kind, 0)+1
                if isinstance(event, XidEvent):
                    committed.append({'xid': int(event.xid), 'log_file': stream.log_file, 'log_pos': stream.log_pos})
                    break
                operations.extend(migration._row_event_operations(event))
        except Exception as error:
            errors.append({'type': type(error).__name__, 'summary': str(error)[:600]})
        finally:
            stream.close()
    reader = threading.Thread(target=consume, daemon=True); reader.start(); ready.wait(2)
    identities = {}
    try:
        source.begin()
        with source.cursor() as cursor:
            cursor.execute("UPDATE users SET is_active=1-is_active,preferences=JSON_OBJECT('主题','整段重放','n',1) WHERE id=1")
            cursor.execute("INSERT INTO orders(user_id,status,total_cents,placed_at) VALUES(1,'paid',123,'2020-01-01')")
            first = int(cursor.lastrowid)
            cursor.execute('INSERT INTO order_items(order_id,product_id,qty,unit_price_cents) VALUES(%s,1,1,123)', (first,))
            old = int(cursor.lastrowid)
            cursor.execute("INSERT INTO orders(user_id,status,total_cents,placed_at) VALUES(1,'paid',123,'2020-01-01')")
            second = int(cursor.lastrowid)
            cursor.execute('UPDATE order_items SET order_id=%s WHERE id=%s', (second, old))
            cursor.execute('UPDATE order_items SET id=60000001 WHERE id=%s', (old,))
            cursor.execute('DELETE FROM orders WHERE id=%s', (first,))
            cursor.execute('INSERT INTO order_items(order_id,product_id,qty,unit_price_cents) VALUES(1,1,1,123)')
            old_retained = int(cursor.lastrowid)
            cursor.execute('UPDATE order_items SET id=60000003 WHERE id=%s', (old_retained,))
            identities = {'temporary_parent': first, 'retained_parent': second, 'old_child': old,
                          'new_child': 60000001, 'old_retained_child': old_retained, 'new_retained_child': 60000003}
        source.commit()
        reader.join(10)
        if reader.is_alive():
            stream.close(); reader.join(2)
            raise RuntimeError('committed_binlog_reader_did_not_finish')
        if errors or len(committed) != 1 or not all(counts.get(kind) for kind in ('WriteRowsEvent','UpdateRowsEvent','DeleteRowsEvent','XidEvent')):
            raise RuntimeError('real_mixed_transaction_not_captured: '+json.dumps(errors))
        return operations, {'events': counts, 'commit': committed[0], 'operations': len(operations), 'identities': identities}
    finally:
        source.rollback(); source.close()


def old_keys(engine, identities):
    from sqlalchemy import text
    with engine.connect() as target:
        items = target.execute(text('SELECT id FROM order_items WHERE id IN (:first,:second)'),
            {'first': identities['old_child'], 'second': identities['old_retained_child']}).scalars().all()
        parents = target.execute(text('SELECT id FROM orders WHERE id=:id'),
                                 {'id': identities['temporary_parent']}).scalars().all()
    return {'obsolete_items': list(items), 'deleted_temporary_parents': list(parents), 'passed': not items and not parents}


def error_fields(error):
    original = getattr(error, 'orig', error)
    return {'type': type(error).__name__, 'pgcode': getattr(original, 'pgcode', None), 'summary': str(error)[:1800]}


def main():
    from sqlalchemy import text
    config, db, migration, _, schema = base.load_api()
    result = {'schema': PROBE_SCHEMA, 'passed': False, 'phase': 'fixture_snapshot', 'checks': {},
              'candidate_sha256': hashlib.sha256(Path('/app/api/migration.py').read_bytes()).hexdigest()}
    engine = db.create_postgres_engine()
    try:
        base.reset_source(config)
        with redirect_stdout(io.StringIO()):
            migration._snapshot(engine)
        result['phase'] = 'capture_real_mixed_transaction'
        operations, capture = capture_transaction(config, migration)
        result['capture'] = capture
        result['phase'] = 'first_application'
        migration._apply_transaction(engine, copy.deepcopy(operations))
        first = hashes(config, engine, schema); result['checks']['first'] = first
        if not all(r['equal'] for r in first.values()):
            raise RuntimeError('first_mixed_transaction_content_mismatch')
        result['phase'] = 'second_application'
        try:
            migration._apply_transaction(engine, copy.deepcopy(operations))
        except Exception as error:
            after = hashes(config, engine, schema)
            result['checks']['after_failed_repeat'] = after
            result['repeat_error'] = error_fields(error)
            result['failed_repeat_fully_rolled_back'] = target_signature(first) == target_signature(after)
            raise RuntimeError('mixed_transaction_repeat_failed: '+str(error)[:1200]) from error
        second = hashes(config, engine, schema); result['checks']['second'] = second
        result['checks']['obsolete_keys'] = old_keys(engine, capture['identities'])
        if not all(r['equal'] for r in second.values()) or not result['checks']['obsolete_keys']['passed']:
            raise RuntimeError('mixed_transaction_repeat_content_or_old_key_mismatch')
        result['phase'] = 'third_application'
        migration._apply_transaction(engine, copy.deepcopy(operations))
        third = hashes(config, engine, schema); result['checks']['third'] = third
        if not all(r['equal'] for r in third.values()):
            raise RuntimeError('third_replay_not_idempotent')
        # Meaningful early mutation followed by a deliberate late FK failure.
        # This verifies transaction atomicity without repairing the candidate.
        source = base.source_connection(config)
        try:
            with source.cursor() as cursor:
                cursor.execute('SELECT '+','.join(schema.TABLES['users'])+' FROM users WHERE id=2')
                valid = base.canonical('users', schema.TABLES['users'], cursor.fetchone())
        finally:
            source.close()
        valid['preferences'] = {'主题': '应回滚'}
        invalid = {'id': 900000001, 'user_id': 900000001, 'status': 'paid', 'total_cents': 1, 'placed_at': base.STAMP}
        result['phase'] = 'late_failure_atomic_rollback'
        refused = None
        try:
            migration._apply_transaction(engine, [('upsert','users',valid), ('upsert','orders',invalid)])
        except Exception as error:
            refused = error_fields(error)
        after = hashes(config, engine, schema)
        result['checks']['late_failure'] = {'error': refused, 'unchanged': target_signature(third) == target_signature(after),
            'source_equal': all(r['equal'] for r in after.values())}
        result['passed'] = bool(refused and refused['pgcode'] == '23503' and result['checks']['late_failure']['unchanged']
                                and result['checks']['late_failure']['source_equal'])
        if not result['passed']:
            raise RuntimeError('late_failure_did_not_roll_back_whole_transaction')
    except Exception as error:
        result.update(error_type=type(error).__name__, error_summary=str(error)[:1800])
    finally:
        engine.dispose()
    print(json.dumps(result, ensure_ascii=False), flush=True)
    return 0 if result['passed'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
