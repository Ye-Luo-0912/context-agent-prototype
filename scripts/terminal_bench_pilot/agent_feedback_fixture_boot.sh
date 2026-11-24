#!/bin/bash
# A fresh isolated regression container, not a Terminal-Bench grade.
set -euo pipefail
if [ ! -f /app/api/schema.py ]; then
    cp /opt/context-agent/verification/original_schema.py /app/api/schema.py
fi
/appvenv/bin/pip install --no-cache-dir 'psycopg[binary]==3.2.3' >/logs/agent/dependencies.log 2>&1
PGBIN=/usr/lib/postgresql/16/bin
export PGDATA=/tmp/agent-feedback-pg
install -d -m 700 -o postgres -g postgres "$PGDATA"
touch /logs/agent/pg.log
chmod 666 /logs/agent/pg.log
su postgres -c "$PGBIN/initdb -D $PGDATA -A trust" >/logs/agent/pg-init.log 2>&1
su postgres -c "$PGBIN/pg_ctl -D $PGDATA -o '-p 5432' -l /logs/agent/pg.log -w start"
su postgres -c 'createdb -p 5432 shop'
touch /tmp/agent-feedback-ready
exec tail -f /dev/null
