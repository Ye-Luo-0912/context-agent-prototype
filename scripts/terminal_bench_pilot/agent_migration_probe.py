"""TB56-derived snapshot, real binlog replay and count-mismatch refusal."""
from __future__ import annotations
import hashlib, io, json, time, threading, sys
from contextlib import redirect_stdout
from pathlib import Path

sys.path.insert(0,'/app')
sys.path.insert(0,'/opt/context-agent/verification')
import original_schema
import pymysql
from api import migration, db, config
from sqlalchemy import text
from pymysqlreplication import BinLogStreamReader
from pymysqlreplication.row_event import UpdateRowsEvent


def canonical(table, columns, row):
    data=dict(zip(columns,row))
    if table=='users': data['is_active']=bool(data['is_active'])
    for col in {'users':('preferences',),'products':('attrs',)}.get(table,()):
        if isinstance(data[col],str): data[col]=json.loads(data[col])
    return json.dumps(data,sort_keys=True,ensure_ascii=False,default=str,separators=(',',':')).encode()


def control_source():
    return pymysql.connect(**config.mysql_settings(),autocommit=True,charset='utf8mb4',connect_timeout=4,
                           cursorclass=pymysql.cursors.Cursor)


def table_hashes(engine):
    source=control_source()
    result={}
    try:
        for table, columns in original_schema.TABLES.items():
            order=','.join(original_schema.PRIMARY_KEYS[table])
            query='SELECT '+','.join(columns)+' FROM '+table+' ORDER BY '+order
            with source.cursor() as cursor:
                cursor.execute(query); rows=cursor.fetchall()
                expected=hashlib.sha256(b'\n'.join(canonical(table,columns,row) for row in rows)).hexdigest()
                count=len(rows)
            with engine.connect() as target:
                rows=target.execute(text(query)).fetchall()
                actual=hashlib.sha256(b'\n'.join(canonical(table,columns,row) for row in rows)).hexdigest()
            result[table]={'source_count':count,'target_count':len(rows),'equal':expected==actual}
    finally: source.close()
    return result


def binlog_operations():
    source=control_source()
    settings=config.mysql_settings()
    with source.cursor() as cursor:
        cursor.execute('SHOW MASTER STATUS'); position=cursor.fetchone()
    ops=[]; errors=[]; ready=threading.Event()
    stream=BinLogStreamReader(connection_settings={'host':settings['host'],'port':settings['port'],
        'user':settings['user'],'passwd':settings['password'],'charset':'utf8mb4','read_timeout':8},
        server_id=1790823001,resume_stream=True,log_file=position[0],log_pos=position[1],
        blocking=True,only_events=[UpdateRowsEvent],only_schemas=['shop'],only_tables=['users'])
    def consume():
        try:
            ready.set()
            for event in stream:
                ops.extend(migration._row_event_operations(event))
                if len(ops)>=2: break
        except Exception as error: errors.append(type(error).__name__)
        finally: stream.close()
    worker=threading.Thread(target=consume,daemon=True); worker.start(); ready.wait(2)
    try:
        with source.cursor() as cursor:
            cursor.execute("UPDATE users SET is_active=1-is_active, preferences=JSON_OBJECT('主题','更新','attempt',is_active) WHERE id=1")
            cursor.execute("UPDATE users SET is_active=1-is_active, preferences=JSON_OBJECT('主题','重放','attempt',is_active) WHERE id=2")
        worker.join(15)
        if worker.is_alive():
            stream.close(); worker.join(2)
            raise RuntimeError('binlog_reader_did_not_finish')
        if errors or len(ops)!=2: raise RuntimeError('binlog_updates_not_observed')
        return ops
    finally: source.close()


class ProbeRedis:
    def __init__(self): self.state={'mode':'mysql','draining':'0','active_mysql':'0'}
    def hget(self,key,field): return self.state.get(field)
    def hset(self,key,field=None,value=None,mapping=None):
        self.state.update(mapping or {field:value})


def cutover_state(engine):
    redis=ProbeRedis(); worker=migration.OnlineMigrator(engine,None,redis)
    source=control_source()
    try:
        with source.cursor() as cursor:
            cursor.execute('SHOW MASTER STATUS'); row=cursor.fetchone()
        worker._progress=(row[0],int(row[1])); worker._error=None
        returned=worker._try_cutover()
        return {'returned':bool(returned),'mode_after':redis.state['mode'],'draining_after':redis.state['draining']}
    finally: source.close()


def main():
    result={'schema':'agent.public-migration-probe.v1','passed':False,'checks':{},'phase':'snapshot',
            'candidate_sha256':hashlib.sha256(Path('/app/api/migration.py').read_bytes()).hexdigest()}
    engine=db.create_postgres_engine()
    try:
        with redirect_stdout(io.StringIO()): migration._snapshot(engine)
        result['checks']['snapshot']=table_hashes(engine)
        if not all(row['equal'] for row in result['checks']['snapshot'].values()):
            raise RuntimeError('snapshot_data_mismatch')
        result['phase']='real_binlog_replay'
        ops=binlog_operations()
        migration._apply_transaction(engine,ops); migration._apply_transaction(engine,ops)
        result['checks']['replay']=table_hashes(engine)
        if not all(row['equal'] for row in result['checks']['replay'].values()):
            raise RuntimeError('replayed_data_mismatch')
        result['phase']='positive_cutover'
        with redirect_stdout(io.StringIO()): positive=cutover_state(engine)
        positive['passed']=positive['returned'] and positive['mode_after']=='postgres' and positive['draining_after']=='0'
        result['checks']['positive_cutover']=positive
        if not positive['passed']: raise RuntimeError('complete_target_cutover_refused')
        result['phase']='count_mismatch_cutover'
        # A fresh target hole is failure data, not a patch to the candidate.
        with engine.begin() as target: target.execute(text('DELETE FROM reviews WHERE id=1'))
        with redirect_stdout(io.StringIO()): refusal=cutover_state(engine)
        refusal.update(passed=not refusal['returned'] and refusal['mode_after']=='mysql' and refusal['draining_after']=='0',
                       target_missing_table='reviews',target_missing_rows=1)
        result['checks']['count_refusal']=refusal
        result['passed']=refusal['passed']
    except Exception as error:
        result['error_type']=type(error).__name__
        args=getattr(error,'args',())
        result['error_code']=args[0] if args and type(args[0]) is int else None
        # Bounded error data helps the agent locate the actual conversion or
        # cursor failure. Fixture values only; no account/provider credential.
        result['error_summary']=str(error)[:1800]
    finally: engine.dispose()
    print(json.dumps(result,ensure_ascii=False),flush=True)
    return 0 if result['passed'] else 1


if __name__=='__main__': raise SystemExit(main())
