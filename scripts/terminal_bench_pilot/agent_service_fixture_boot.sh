#!/bin/bash
set -euo pipefail
/appvenv/bin/pip install --no-cache-dir 'psycopg[binary]==3.2.3' >/logs/agent/dependencies.log 2>&1
PGBIN=/usr/lib/postgresql/16/bin
export PGDATA=/tmp/agent-service-pg
install -d -m 700 -o postgres -g postgres "$PGDATA"
touch /logs/agent/pg.log
chmod 666 /logs/agent/pg.log
su postgres -c "$PGBIN/initdb -D $PGDATA -A trust" >/logs/agent/pg-init.log 2>&1
su postgres -c "$PGBIN/pg_ctl -D $PGDATA -o '-p 5432' -l /logs/agent/pg.log -w start"
su postgres -c 'createdb -p 5432 shop'
su postgres -c "$PGBIN/pg_restore -p 5432 --no-owner --no-acl -d shop /opt/context-agent/verification/pg.dump" >/logs/agent/pg-restore.log 2>&1
touch /tmp/agent-service-ready
exec tail -f /dev/null
