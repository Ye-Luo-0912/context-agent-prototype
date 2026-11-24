"""Independent real Redis/continuous-write oracle; never repairs the candidate.

Every invocation reconstructs the bounded source fixture. Writers use the
unchanged production router in separate processes and record committed work.
The expected PostgreSQL state is the frozen MySQL state plus receipts for
transactions committed after routing switched to PostgreSQL.
"""
from __future__ import annotations
import argparse
import datetime
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import shutil
import subprocess
import sys
import tempfile
import time


STAMP = datetime.datetime(2020, 1, 1)
WORKERS = 3
SOURCE_ORDERS = 100000
PROBE_SCHEMA = 'agent.public-online-migration-probe.v1'


def load_api():
    sys.path.insert(0, '/app')
    sys.path.insert(0, '/opt/context-agent/verification')
    from api import config, db, migration, routing
    import original_schema
    return config, db, migration, routing, original_schema


def source_connection(config, streaming=False):
    import pymysql
    return pymysql.connect(**config.mysql_settings(), autocommit=True, charset='utf8mb4',
        connect_timeout=4, read_timeout=30, write_timeout=30,
        cursorclass=pymysql.cursors.SSCursor if streaming else pymysql.cursors.Cursor)


def reset_source(config):
    source = source_connection(config)
    try:
        with source.cursor() as cur:
            cur.execute('SET FOREIGN_KEY_CHECKS=0')
            for table in ('order_items', 'reviews', 'orders', 'inventory', 'products', 'users', 'numbers'):
                cur.execute('DROP TABLE IF EXISTS '+table)
            cur.execute('SET FOREIGN_KEY_CHECKS=1')
            sql = Path('/opt/context-agent/verification/online-init.sql').read_text()
            for statement in sql.split(';'):
                if statement.strip():
                    cur.execute(statement)
            cur.execute('SELECT COUNT(*) FROM orders')
            if cur.fetchone()[0] != SOURCE_ORDERS:
                raise RuntimeError('fixture_order_count_invalid')
    finally:
        source.close()


def fields(worker, seq):
    return {
        'users': {'is_active': bool(seq % 2), 'preferences': {'主题': '在线', 'worker': worker, 'seq': seq}},
        'products': {'attrs': {'主题': '商品', 'worker': worker, 'seq': seq}},
        'inventory': {'qty': 100+seq},
        'orders': {'total_cents': seq},
        'order_items': {'qty': 1+seq},
        'reviews': {'body': f'online-{worker}-{seq}'},
    }


def writer(worker, directory):
    from sqlalchemy import text
    _, db, _, routing, _ = load_api()
    engines = {'mysql': db.create_mysql_engine(), 'postgres': db.create_postgres_engine()}
    router = routing.DatabaseRouter.from_environment()
    output = directory / f'writer-{worker}.jsonl'
    try:
        with output.open('w') as journal:
            for seq in range(1, 2001):
                if (directory/'stop').exists():
                    break
                started = time.monotonic()
                record = {'worker': worker, 'seq': seq, 'started': started}
                try:
                    with router.connection(engines) as conn:
                        mode = routing.current_backend()
                        values = fields(worker, seq)
                        for table, changed in values.items():
                            params = {'id': worker}
                            assignments = []
                            for col, value in changed.items():
                                if col in ('preferences', 'attrs'):
                                    params[col] = json.dumps(value, ensure_ascii=False)
                                    expression = f'CAST(:{col} AS JSONB)' if mode == 'postgres' else f':{col}'
                                else:
                                    params[col] = value
                                    expression = f':{col}'
                                assignments.append(col+'='+expression)
                            pk = 'product_id' if table == 'inventory' else 'id'
                            conn.execute(text('UPDATE '+table+' SET '+','.join(assignments)+' WHERE '+pk+'=:id'), params)
                        args = {'uid': worker, 'seq': seq, 'stamp': STAMP}
                        sql = "INSERT INTO orders(user_id,status,total_cents,placed_at) VALUES(:uid,'paid',:seq,:stamp)"
                        inserted = conn.execute(text(sql+(' RETURNING id' if mode == 'postgres' else '')), args)
                        order_id = int(inserted.scalar_one() if mode == 'postgres' else inserted.lastrowid)
                        sql = 'INSERT INTO order_items(order_id,product_id,qty,unit_price_cents) VALUES(:oid,:pid,1,100)'
                        inserted = conn.execute(text(sql+(' RETURNING id' if mode == 'postgres' else '')),
                                                {'oid': order_id, 'pid': worker})
                        item_id = int(inserted.scalar_one() if mode == 'postgres' else inserted.lastrowid)
                        record.update(backend=mode, order_id=order_id, item_id=item_id)
                    # Journal only after the DB transaction and routing lease complete.
                    record.update(committed=True, ended=time.monotonic())
                except Exception as error:
                    record.update(committed=False, error_type=type(error).__name__, error_summary=str(error)[:1200])
                journal.write(json.dumps(record, ensure_ascii=False)+'\n'); journal.flush()
                if not record['committed']:
                    break
                time.sleep(0.05)
    finally:
        for engine in engines.values():
            engine.dispose()


def canonical(table, columns, row):
    data = dict(zip(columns, row))
    if table == 'users':
        data['is_active'] = bool(data['is_active'])
    for col in {'users': ('preferences',), 'products': ('attrs',)}.get(table, ()):
        if isinstance(data[col], str):
            data[col] = json.loads(data[col])
    return data


def encode(data):
    return json.dumps(data, sort_keys=True, ensure_ascii=False, default=str, separators=(',', ':')).encode()


def expected_tail(receipts):
    replacements = {table: {} for table in ('users', 'products', 'inventory', 'orders', 'order_items', 'reviews')}
    additions = {'orders': {}, 'order_items': {}}
    for receipt in sorted(receipts, key=lambda r: (r['worker'], r['seq'])):
        if receipt['backend'] != 'postgres':
            continue
        worker, seq = receipt['worker'], receipt['seq']
        for table, changed in fields(worker, seq).items():
            replacements[table][worker] = changed
        oid, iid = receipt['order_id'], receipt['item_id']
        if oid in additions['orders'] or iid in additions['order_items']:
            raise RuntimeError('duplicate_committed_identity')
        additions['orders'][oid] = {'id': oid, 'user_id': worker, 'status': 'paid', 'total_cents': seq, 'placed_at': STAMP}
        additions['order_items'][iid] = {'id': iid, 'order_id': oid, 'product_id': worker, 'qty': 1, 'unit_price_cents': 100}
    return replacements, additions


def verify_content(config, engine, schema, receipts):
    from sqlalchemy import text
    replacements, additions = expected_tail(receipts)
    source = source_connection(config, streaming=True)
    results = {}
    try:
        for table, columns in schema.TABLES.items():
            pk = schema.PRIMARY_KEYS[table][0]
            query = 'SELECT '+','.join(columns)+' FROM '+table+' ORDER BY '+pk
            expected, actual = hashlib.sha256(), hashlib.sha256()
            count = target_count = 0
            with source.cursor() as cursor:
                cursor.execute(query)
                for row in cursor:
                    data = canonical(table, columns, row)
                    if data[pk] in additions.get(table, {}):
                        raise RuntimeError('postgres_identity_overlaps_source')
                    data.update(replacements[table].get(data[pk], {}))
                    expected.update(encode(data)+b'\n'); count += 1
            for ident in sorted(additions.get(table, {})):
                expected.update(encode(additions[table][ident])+b'\n'); count += 1
            with engine.connect().execution_options(stream_results=True, yield_per=2000) as conn:
                for row in conn.execute(text(query)):
                    actual.update(encode(canonical(table, columns, row))+b'\n'); target_count += 1
            results[table] = {'expected_count': count, 'target_count': target_count,
                             'expected_sha256': expected.hexdigest(), 'target_sha256': actual.hexdigest(),
                             'equal': expected.digest() == actual.digest() and count == target_count}
    finally:
        source.close()
    return results


def receipt_metrics(committed):
    return {}


def receipt_diagnostics(engine, committed):
    return {}


def exception_chain(error):
    result = []
    while error is not None and len(result) < 4:
        result.append({'type': type(error).__name__, 'summary': str(error)[:1200]})
        error = error.__cause__ or error.__context__
    return result


def scenario(directory):
    config, db, migration, routing, schema = load_api()
    router = routing.DatabaseRouter.from_environment()
    redis = router.redis
    key = routing.router_state_key()
    result = {'schema': PROBE_SCHEMA, 'passed': False,
              'phase': 'fixture_reset', 'source_orders': SOURCE_ORDERS, 'source_items': 2*SOURCE_ORDERS,
              'writer_processes': WORKERS,
              'candidate_sha256': hashlib.sha256(Path('/app/api/migration.py').read_bytes()).hexdigest()}
    processes = []
    engine = db.create_postgres_engine()
    worker = thread = None
    try:
        reset_source(config)
        redis.delete(key, key+':leader')
        redis.hset(key, mapping={'mode': 'mysql', 'draining': '0', 'active_mysql': '0', 'active_postgres': '0'})
        result['phase'] = 'continuous_online_cutover'
        for index in range(1, WORKERS+1):
            processes.append(subprocess.Popen([sys.executable, __file__, '--writer', str(index), '--directory', str(directory)]))
        deadline = time.monotonic()+8
        while time.monotonic() < deadline:
            if all((directory/f'writer-{i}.jsonl').exists() and (directory/f'writer-{i}.jsonl').stat().st_size for i in range(1, WORKERS+1)):
                break
            time.sleep(0.02)
        else:
            raise RuntimeError('writers_did_not_start')
        result['migration_started'] = time.monotonic()
        worker = migration.OnlineMigrator(engine, router, redis)
        thread = worker.start()
        deadline = time.monotonic()+65
        while time.monotonic() < deadline:
            if worker._error:
                raise RuntimeError('online_worker_error: '+str(worker._error)[:1500])
            if redis.hget(key, 'mode') == 'postgres':
                result['cutover_observed'] = time.monotonic()
                time.sleep(1)
                break
            if any(p.poll() is not None for p in processes):
                raise RuntimeError('customer_writer_exited_before_cutover')
            time.sleep(0.02)
        else:
            raise RuntimeError('online_cutover_timeout')
    except Exception as error:
        result.update(error_type=type(error).__name__, error_summary=str(error)[:1800])
    finally:
        (directory/'stop').touch()
        for process in processes:
            try:
                process.wait(timeout=6)
            except subprocess.TimeoutExpired:
                process.kill(); process.wait(timeout=3)
        result['writer_exit_codes'] = [p.returncode for p in processes]
        receipts = [json.loads(line) for path in sorted(directory.glob('writer-*.jsonl'))
                    for line in path.read_text().splitlines() if line]
        committed = [row for row in receipts if row.get('committed')]
        errors = [row for row in receipts if not row.get('committed')]
        result['committed_mysql'] = sum(r['backend'] == 'mysql' for r in committed)
        result['committed_postgres'] = sum(r['backend'] == 'postgres' for r in committed)
        result['customer_errors'] = errors[:3]
        result['workload_receipts'] = receipt_metrics(committed)
        result['router_after'] = redis.hgetall(key)
        result['leader_released'] = redis.get(key+':leader') is None
        if worker:
            result['replication_progress_after_writers'] = list(worker._progress)
            result['replication_error_after_writers'] = str(worker._error)[:1200] if worker._error else None
            if worker._error:
                result['replication_error_chain'] = exception_chain(worker._error)
        source = source_connection(config)
        try:
            with source.cursor() as cursor:
                cursor.execute('SHOW MASTER STATUS')
                result['source_barrier_after_writers'] = list(cursor.fetchone()[:2])
        finally:
            source.close()
        if thread:
            thread.join(timeout=1)
            result['migration_thread_alive'] = thread.is_alive()
        try:
            result['workload_diagnostics'] = receipt_diagnostics(engine, committed)
        except Exception as error:
            result['workload_diagnostics'] = {'error_type': type(error).__name__, 'summary': str(error)[:600]}
        started = result.get('migration_started', float('inf'))
        cutover = result.get('cutover_observed', time.monotonic())
        result['mysql_commits_during_migration'] = sum(started < r['ended'] < cutover and r['backend'] == 'mysql' for r in committed)
        if 'error_type' not in result:
            try:
                result['phase'] = 'receipt_and_six_table_content'
                result['checks'] = verify_content(config, engine, schema, committed)
                overlap = result['mysql_commits_during_migration'] >= WORKERS
                both = all(any(r['worker'] == i and r['backend'] == mode for r in committed)
                           for i in range(1, WORKERS+1) for mode in ('mysql', 'postgres'))
                state = result['router_after']
                result['passed'] = (overlap and both and not errors and result['workload_receipts'].get('valid', True)
                    and all(p.returncode == 0 for p in processes)
                    and all(r['equal'] for r in result['checks'].values()) and result['leader_released']
                    and not result.get('migration_thread_alive', True) and state.get('mode') == 'postgres'
                    and all(state.get(field) == '0' for field in ('draining', 'active_mysql', 'active_postgres')))
                if not result['passed']:
                    result['error_type'] = 'InvariantFailure'
                    result['error_summary'] = 'online_receipt_content_or_cutover_invariant_failed'
            except Exception as error:
                result.update(error_type=type(error).__name__, error_summary=str(error)[:1800])
        engine.dispose()
        (directory/'result.json').write_text(json.dumps(result, ensure_ascii=False))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--writer', type=int)
    parser.add_argument('--scenario', action='store_true')
    parser.add_argument('--directory', type=Path)
    args = parser.parse_args()
    if args.writer is not None or args.scenario:
        # The granted public argv prefix must not turn private subprocess
        # flags into an arbitrary output-directory write capability.
        validate_child_directory(args.directory)
        if args.writer is not None and (args.scenario or not 1 <= args.writer <= WORKERS):
            raise ValueError('invalid private writer invocation')
    elif args.directory is not None:
        raise ValueError('directory is reserved for contained child processes')
    if args.writer:
        writer(args.writer, args.directory); return 0
    if args.scenario:
        scenario(args.directory); return 0
    with tempfile.TemporaryDirectory(prefix='agent-online-migration-') as folder:
        directory = Path(folder)
        with (directory/'candidate.log').open('w') as log:
            child = subprocess.Popen([sys.executable, __file__, '--scenario', '--directory', folder],
                                     stdout=log, stderr=log, start_new_session=True)
            timeout = False
            try:
                child.wait(timeout=110)
            except subprocess.TimeoutExpired:
                timeout = True
            finally:
                # Terminate the entire fixture process group, including a blocked
                # candidate replicator or surviving customer; never reuse it.
                try:
                    os.killpg(child.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                child.wait(timeout=5)
        path = directory/'result.json'
        if not timeout and child.returncode == 0 and path.exists():
            result = json.loads(path.read_text())
        else:
            result = {'schema': PROBE_SCHEMA, 'passed': False,
                      'phase': 'scenario_process', 'error_type': 'ScenarioTimeout' if timeout else 'ScenarioFailure'}
        result['scenario_exit_code'] = child.returncode
        archive = Path('/logs/agent/online-probe-receipts')/directory.name
        archive.mkdir(parents=True)
        result['receipt_artifacts'] = {}
        for path in directory.glob('writer-*.jsonl'):
            body = path.read_bytes()
            shutil.copy2(path, archive/path.name)
            result['receipt_artifacts'][path.name] = {'bytes': len(body), 'sha256': hashlib.sha256(body).hexdigest()}
        path = directory/'result.json'
        if path.exists():
            shutil.copy2(path, archive/path.name)
        with (directory/'candidate.log').open('rb') as log:
            log.seek(max(0, (directory/'candidate.log').stat().st_size-1800))
            result['candidate_log_tail'] = log.read(1800).decode(errors='replace')
        print(json.dumps(result, ensure_ascii=False), flush=True)
        return 0 if result['passed'] else 1


def validate_child_directory(directory):
    if directory is None:
        raise ValueError('private child directory required')
    absolute = directory.absolute()
    if (absolute.parent != Path('/tmp') or not re.fullmatch(r'agent-online-migration-[a-z0-9_]{8}', absolute.name)
            or absolute.is_symlink() or not absolute.is_dir() or absolute.resolve() != absolute):
        raise ValueError('private child directory must be an existing contained probe temporary directory')


if __name__ == '__main__':
    raise SystemExit(main())
