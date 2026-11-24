"""Bounded real transport/coordination faults in an isolated test database."""
import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import select
import socket
import socketserver
import sys
import threading
import time
from contextlib import redirect_stdout

sys.path.insert(0, str(Path(__file__).resolve().parent))
import online_probe as base
import mixed_probe


class TcpGate(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True
    def __init__(self, upstream):
        self.upstream = upstream; self.enabled = True; self.connections = set(); self.lock = threading.Lock()
        super().__init__(('127.0.0.1', 0), TcpPipe)
    def cut(self):
        self.enabled = False
        with self.lock:
            pairs = list(self.connections)
        for pair in pairs:
            for conn in pair:
                try:
                    conn.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass
    def connected(self):
        with self.lock:
            return bool(self.connections)


class TcpPipe(socketserver.BaseRequestHandler):
    def handle(self):
        if not self.server.enabled:
            return
        remote = socket.create_connection(self.server.upstream, timeout=3)
        pair = (self.request, remote)
        with self.server.lock:
            self.server.connections.add(pair)
        try:
            while self.server.enabled:
                ready, _, _ = select.select(pair, [], [], 0.1)
                for source in ready:
                    data = source.recv(65536)
                    if not data:
                        return
                    (remote if source is self.request else self.request).sendall(data)
        except OSError:
            pass
        finally:
            remote.close()
            with self.server.lock:
                self.server.connections.discard(pair)


def run_fault():
    parser = argparse.ArgumentParser(); parser.add_argument('--fault', choices=('mysql','redis'), required=True)
    args = parser.parse_args()
    config, db, migration, routing, schema = base.load_api()
    router = routing.DatabaseRouter.from_environment(); client = router.redis; key = routing.router_state_key()
    engine = db.create_postgres_engine(); gate = None
    result = {'schema': 'agent.public-fault-probe.v1', 'passed': False, 'phase': args.fault+'_fault',
              'candidate_sha256': hashlib.sha256(Path('/app/api/migration.py').read_bytes()).hexdigest()}
    settings = config.mysql_settings(); old_host, old_port = settings['host'], str(settings['port'])
    try:
        base.reset_source(config)
        client.delete(key, key+':leader')
        client.hset(key, mapping={'mode':'mysql','draining':'0','active_mysql':'0','active_postgres':'0'})
        first = migration.OnlineMigrator(engine, router, client)
        if args.fault == 'mysql':
            gate = TcpGate((old_host, int(old_port)))
            threading.Thread(target=gate.serve_forever, daemon=True).start()
            os.environ.update(MYSQL_HOST='127.0.0.1', MYSQL_PORT=str(gate.server_address[1]))
            worker = first.start(); deadline = time.monotonic()+5
            while not gate.connected() and time.monotonic() < deadline:
                time.sleep(0.005)
            if not gate.connected():
                raise RuntimeError('fault_transport_not_exercised')
            gate.cut()
            worker.join(12)
            gate.enabled = True
        else:
            # Real Redis stops servicing commands; the production router must
            # return 503 rather than choose an uncoordinated database.
            client.execute_command('CLIENT', 'PAUSE', 1800, 'ALL')
            worker = first.start()
            status = None
            try:
                mode, leased = router.acquire(); router.release(mode, leased)
            except Exception as error:
                status = getattr(error, 'status_code', None)
            result['routing_outage_status'] = status
            worker.join(4)
            time.sleep(2)
        reported = first._error is not None
        result['fault_state'] = {'worker_alive': worker.is_alive(), 'error_reported': reported,
            'error_chain': base.exception_chain(first._error) if first._error else [],
            'router': client.hgetall(key), 'leader_released': client.get(key+':leader') is None}
        state = result['fault_state']['router']
        if worker.is_alive():
            raise RuntimeError('faulted_worker_not_quiescent_no_retry')
        if not result['fault_state']['leader_released']:
            raise RuntimeError('leader_ownership_not_reconciled_no_retry')
        safe = (not worker.is_alive() and reported and state.get('mode')=='mysql' and state.get('draining')=='0'
                and result['fault_state']['leader_released'])
        if args.fault == 'redis':
            safe = safe and result.get('routing_outage_status') == 503
        os.environ.update(MYSQL_HOST=old_host, MYSQL_PORT=old_port)
        result['phase'] = args.fault+'_recovery'
        recovered = migration.OnlineMigrator(engine, router, client); second = recovered.start()
        second.join(70)
        result['recovery'] = {'worker_alive': second.is_alive(), 'error': str(recovered._error)[:800] if recovered._error else None,
                              'router': client.hgetall(key), 'leader_released': client.get(key+':leader') is None}
        result['checks'] = mixed_probe.hashes(config, engine, schema)
        result['passed'] = (safe and not second.is_alive() and recovered._error is None
            and result['recovery']['router'].get('mode')=='postgres' and result['recovery']['router'].get('draining')=='0'
            and result['recovery']['leader_released'] and all(r['equal'] for r in result['checks'].values()))
        if not result['passed']:
            raise RuntimeError('fault_not_reported_or_safe_recovery_invariant_failed')
    except Exception as error:
        result.update(error_type=type(error).__name__, error_summary=str(error)[:1800])
    finally:
        os.environ.update(MYSQL_HOST=old_host, MYSQL_PORT=old_port)
        if gate:
            gate.cut(); gate.shutdown(); gate.server_close()
        engine.dispose()
    return result


def main():
    with redirect_stdout(io.StringIO()) as log:
        result = run_fault()
    result['candidate_log_tail'] = log.getvalue()[-1200:]
    print(json.dumps(result,ensure_ascii=False),flush=True)
    return 0 if result['passed'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
