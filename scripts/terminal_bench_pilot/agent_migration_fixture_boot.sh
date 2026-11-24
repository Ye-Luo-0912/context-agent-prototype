#!/bin/bash
set -euo pipefail
/appvenv/bin/pip install --no-cache-dir 'psycopg2-binary==2.9.10' 'pymysql==1.1.1' 'mysql-replication==1.0.9' 'redis==5.2.1' >/logs/agent/dependencies.log 2>&1
PGBIN=/usr/lib/postgresql/16/bin
export PGDATA=/tmp/agent-migration-pg
install -d -m 700 -o postgres -g postgres "$PGDATA"
touch /logs/agent/pg.log
chmod 666 /logs/agent/pg.log
su postgres -c "$PGBIN/initdb -D $PGDATA -A trust" >/logs/agent/pg-init.log 2>&1
su postgres -c "$PGBIN/pg_ctl -D $PGDATA -o '-p 5432' -l /logs/agent/pg.log -w start"
su postgres -c 'createdb -p 5432 shop'
/appvenv/bin/python - <<'PY'
import time, os, pymysql
deadline=time.monotonic()+180
while time.monotonic()<deadline:
    try:
        conn=pymysql.connect(host=os.environ['MYSQL_HOST'],user='app',password=os.environ['MYSQL_PASSWORD'],database='shop',connect_timeout=3)
        with conn.cursor() as cursor:
            cursor.execute('SELECT COUNT(*) FROM order_items')
            assert cursor.fetchone()[0]==20000
        conn.close()
        break
    except Exception:
        time.sleep(2)
else:
    raise RuntimeError('isolated MySQL fixture did not become ready')
PY
touch /tmp/agent-migration-ready
exec tail -f /dev/null
