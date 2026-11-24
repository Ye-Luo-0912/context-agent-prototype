"""Continuous child/parent deletes, reparenting and primary-key movement.

This is verification-only code, never a repair to the candidate migration.
The source is frozen after routing changes. Target expectations are that
source with PostgreSQL commit receipts merged by primary key, including
tombstones and identities that sort before existing source identities.
"""
from __future__ import annotations
import hashlib
import json
from pathlib import Path
import time

try:
    import online_probe as base
except ModuleNotFoundError:
    import agent_online_migration_probe as base

PROBE_SCHEMA = 'agent.public-delete-migration-probe.v1'
original_reset = base.reset_source
seed_fingerprints = {}
SEED_LIMITS = {'users': 1000, 'products': 500, 'inventory': 500, 'reviews': 1000,
               'orders': base.SOURCE_ORDERS, 'order_items': 210000}
FINAL_COUNTS = {'users': 1000, 'products': 500, 'inventory': 500, 'reviews': 1000,
                'orders': base.SOURCE_ORDERS+base.WORKERS, 'order_items': 2*base.SOURCE_ORDERS+base.WORKERS}


def reset_source(config):
    global seed_fingerprints
    original_reset(config)
    source = base.source_connection(config)
    try:
        with source.cursor() as cursor:
            # Separate transient generated identities from the moved row IDs;
            # avoid source-side uniqueness races between the three writers.
            cursor.execute('ALTER TABLE order_items AUTO_INCREMENT=1000000000')
    finally:
        source.close()
    _, _, _, _, schema = base.load_api()
    source = base.source_connection(config, streaming=True); seed_fingerprints = {}
    try:
        for table, columns in schema.TABLES.items():
            pk = schema.PRIMARY_KEYS[table][0]; digest = hashlib.sha256(); count = 0
            with source.cursor() as cursor:
                cursor.execute('SELECT '+','.join(columns)+' FROM '+table+' WHERE '+pk+'>3 AND '+pk+'<=%s ORDER BY '+pk,
                               (SEED_LIMITS[table],))
                for row in cursor:
                    digest.update(base.encode(base.canonical(table, columns, row))+b'\n'); count += 1
            seed_fingerprints[table] = (count, digest.hexdigest())
    finally:
        source.close()


def writer(worker, directory, *, start_seq=1, iterations=2000, previous=(None, None), append=False):
    from sqlalchemy import text
    _, db, _, routing, _ = base.load_api()
    engines = {'mysql': db.create_mysql_engine(), 'postgres': db.create_postgres_engine()}
    router = routing.DatabaseRouter.from_environment()
    prior_order, prior_item = previous
    try:
        with (directory/f'writer-{worker}.jsonl').open('a' if append else 'w') as journal:
            for seq in range(start_seq, start_seq+iterations):
                if (directory/'stop').exists():
                    break
                record = {'worker': worker, 'seq': seq, 'started': time.monotonic(),
                          'previous_order_id': prior_order, 'previous_item_id': prior_item}
                try:
                    with router.connection(engines) as conn:
                        mode = routing.current_backend()
                        if prior_item is not None:
                            if conn.execute(text('DELETE FROM order_items WHERE id=:id'), {'id': prior_item}).rowcount != 1:
                                raise RuntimeError('previous_committed_child_missing')
                            if conn.execute(text('DELETE FROM orders WHERE id=:id'), {'id': prior_order}).rowcount != 1:
                                raise RuntimeError('previous_committed_parent_missing')
                        for table, changed in base.fields(worker, seq).items():
                            params = {'id': worker}; assignments = []
                            for col, value in changed.items():
                                if col in ('preferences', 'attrs'):
                                    params[col] = json.dumps(value, ensure_ascii=False)
                                    expression = f'CAST(:{col} AS JSONB)' if mode == 'postgres' else f':{col}'
                                else:
                                    params[col] = value; expression = f':{col}'
                                assignments.append(col+'='+expression)
                            pk = 'product_id' if table == 'inventory' else 'id'
                            conn.execute(text('UPDATE '+table+' SET '+','.join(assignments)+' WHERE '+pk+'=:id'), params)
                        params = {'uid': worker, 'seq': seq, 'stamp': base.STAMP}
                        order_sql = "INSERT INTO orders(user_id,status,total_cents,placed_at) VALUES(:uid,'paid',:seq,:stamp)"
                        def insert_order():
                            value = conn.execute(text(order_sql+(' RETURNING id' if mode == 'postgres' else '')), params)
                            return int(value.scalar_one() if mode == 'postgres' else value.lastrowid)
                        temporary_order = insert_order()
                        item_sql = 'INSERT INTO order_items(order_id,product_id,qty,unit_price_cents) VALUES(:oid,:pid,1,100)'
                        value = conn.execute(text(item_sql+(' RETURNING id' if mode == 'postgres' else '')),
                                             {'oid': temporary_order, 'pid': worker})
                        raw_item = int(value.scalar_one() if mode == 'postgres' else value.lastrowid)
                        order_id = insert_order()
                        moved_item = 20000000+worker*1000000+seq
                        conn.execute(text('UPDATE order_items SET order_id=:new_parent WHERE id=:old_id'),
                                     {'new_parent': order_id, 'old_id': raw_item})
                        conn.execute(text('UPDATE order_items SET id=:new_id WHERE id=:old_id'),
                                     {'new_id': moved_item, 'old_id': raw_item})
                        conn.execute(text('DELETE FROM orders WHERE id=:id'), {'id': temporary_order})
                        # Retain an independently moved leaf under a seed parent.
                        # Deleting later transient parents must not mask stale
                        # old identities through PostgreSQL ON DELETE CASCADE.
                        value = conn.execute(text(item_sql+(' RETURNING id' if mode == 'postgres' else '')),
                                             {'oid': worker, 'pid': worker})
                        retained_raw = int(value.scalar_one() if mode == 'postgres' else value.lastrowid)
                        retained_item = 40000000+worker*1000000+seq
                        conn.execute(text('UPDATE order_items SET id=:new_id WHERE id=:old_id'),
                                     {'new_id': retained_item, 'old_id': retained_raw})
                        record.update(backend=mode, order_id=order_id, item_id=moved_item,
                                      raw_item_id=raw_item, temporary_order_id=temporary_order,
                                      retained_raw_item_id=retained_raw, retained_item_id=retained_item,
                                      primary_key_changed=raw_item != moved_item, reparented=True)
                    record.update(committed=True, ended=time.monotonic())
                    prior_order, prior_item = order_id, moved_item
                except Exception as error:
                    record.update(committed=False, error_type=type(error).__name__, error_summary=str(error)[:1200])
                journal.write(json.dumps(record, ensure_ascii=False)+'\n'); journal.flush()
                if not record['committed']:
                    break
                time.sleep(0.05)
    finally:
        for engine in engines.values():
            engine.dispose()


def expected_tail(receipts):
    replacements = {table: {} for table in ('users', 'products', 'inventory', 'orders', 'order_items', 'reviews')}
    additions = {'orders': {}, 'order_items': {}}
    deleted = {'orders': set(), 'order_items': set()}
    for row in sorted(receipts, key=lambda r: (r['worker'], r['seq'])):
        if row['backend'] != 'postgres':
            continue
        worker, seq = row['worker'], row['seq']
        for table, changed in base.fields(worker, seq).items():
            replacements[table][worker] = changed
        for table, keys in (('orders', ('previous_order_id', 'temporary_order_id')),
                            ('order_items', ('previous_item_id', 'raw_item_id', 'retained_raw_item_id'))):
            for key in keys:
                ident = row[key]
                if ident is not None:
                    deleted[table].add(ident)
                    additions[table].pop(ident, None)
        oid, iid = row['order_id'], row['item_id']
        if oid in additions['orders'] or iid in additions['order_items']:
            raise RuntimeError('duplicate_committed_identity')
        additions['orders'][oid] = {'id': oid, 'user_id': worker, 'status': 'paid', 'total_cents': seq, 'placed_at': base.STAMP}
        additions['order_items'][iid] = {'id': iid, 'order_id': oid, 'product_id': worker, 'qty': 1, 'unit_price_cents': 100}
        retained = row['retained_item_id']
        if retained in additions['order_items']:
            raise RuntimeError('duplicate_retained_identity')
        additions['order_items'][retained] = {'id': retained, 'order_id': worker, 'product_id': worker, 'qty': 1, 'unit_price_cents': 100}
    return replacements, additions, deleted


def merge_rows(rows, pk, replacements, additions, deleted):
    """Stream source rows and ordered additions; never append lower IDs last."""
    pending = iter(sorted(additions)); following = next(pending, None)
    for row in rows:
        ident = row[pk]
        while following is not None and following < ident:
            yield additions[following]
            following = next(pending, None)
        if following == ident:
            raise RuntimeError('postgres_identity_overlaps_frozen_source')
        if ident not in deleted:
            row.update(replacements.get(ident, {})); yield row
    while following is not None:
        yield additions[following]
        following = next(pending, None)


def verify_content(config, engine, schema, receipts):
    from sqlalchemy import text
    replacements, additions, deleted = expected_tail(receipts)
    source = base.source_connection(config, streaming=True); results = {}
    try:
        for table, columns in schema.TABLES.items():
            pk = schema.PRIMARY_KEYS[table][0]
            query = 'SELECT '+','.join(columns)+' FROM '+table+' ORDER BY '+pk
            expected, actual, original = hashlib.sha256(), hashlib.sha256(), hashlib.sha256()
            count = target_count = original_count = 0
            with source.cursor() as cursor:
                cursor.execute(query)
                def source_rows():
                    nonlocal original_count
                    for row in cursor:
                        data = base.canonical(table, columns, row)
                        if 3 < data[pk] <= SEED_LIMITS[table]:
                            original.update(base.encode(data)+b'\n'); original_count += 1
                        yield data
                rows = source_rows()
                for row in merge_rows(rows, pk, replacements[table], additions.get(table, {}), deleted.get(table, set())):
                    expected.update(base.encode(row)+b'\n'); count += 1
            with engine.connect().execution_options(stream_results=True, yield_per=2000) as target:
                for row in target.execute(text(query)):
                    actual.update(base.encode(base.canonical(table, columns, row))+b'\n'); target_count += 1
            unchanged = (original_count, original.hexdigest()) == seed_fingerprints[table]
            required = FINAL_COUNTS[table]+(len(receipts) if table == 'order_items' else 0)
            results[table] = {'expected_count': count, 'target_count': target_count,
                'required_count': required, 'source_untouched_seed_equal': unchanged,
                'expected_sha256': expected.hexdigest(), 'target_sha256': actual.hexdigest(),
                'equal': count == target_count == required and unchanged and expected.digest() == actual.digest()}
    finally:
        source.close()
    return results


def receipt_metrics(receipts):
    grouped = {}; valid = True
    for worker in range(1, base.WORKERS+1):
        for mode in ('mysql', 'postgres'):
            rows = [r for r in receipts if r['worker'] == worker and r['backend'] == mode]
            pairs = sum(r['previous_item_id'] is not None and r['previous_order_id'] is not None for r in rows)
            changes = sum(r['primary_key_changed'] for r in rows)
            parents = sum(r['reparented'] for r in rows)
            retained = sum(r['retained_raw_item_id'] != r['retained_item_id'] for r in rows)
            grouped[f'{worker}:{mode}'] = {'commits': len(rows), 'delete_pairs': pairs,
                                        'primary_key_changes': changes, 'reparentings': parents,
                                        'retained_primary_key_changes': retained}
            valid = valid and bool(pairs and changes and parents and retained)
    return {'valid': valid, 'by_worker_backend': grouped}


def receipt_diagnostics(engine, receipts):
    from sqlalchemy import text
    # These old keys are absent from every completed source transaction.
    # Looking at a replicated prefix is diagnostic data, never a PASS or a
    # substitute for the complete post-cutover content comparison.
    rows = sorted((r for r in receipts if r['backend'] == 'mysql'), key=lambda r: (r['seq'], r['worker']))[:30]
    old = [r['retained_raw_item_id'] for r in rows]
    if not old:
        return {'scope': 'prefix_diagnostic_only', 'tested_obsolete_identities': 0}
    params = {f'id{i}': value for i, value in enumerate(old)}
    with engine.connect() as target:
        found = target.execute(text('SELECT id FROM order_items WHERE id IN ('+','.join(':'+name for name in params)+') ORDER BY id'), params).scalars().all()
    return {'scope': 'prefix_diagnostic_only', 'tested_obsolete_identities': len(old),
            'obsolete_target_identities_found': len(found), 'examples': list(found[:8])}


def main():
    # Select only this immutable verification module for every child process.
    # The model cannot downgrade the workload with a process argv suffix.
    base.__file__ = __file__
    base.PROBE_SCHEMA = PROBE_SCHEMA
    base.reset_source = reset_source
    base.writer = writer
    base.verify_content = verify_content
    base.receipt_metrics = receipt_metrics
    base.receipt_diagnostics = receipt_diagnostics
    return base.main()


if __name__ == '__main__':
    raise SystemExit(main())
