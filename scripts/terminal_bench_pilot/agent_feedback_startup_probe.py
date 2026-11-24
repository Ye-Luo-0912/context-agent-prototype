"""Public minimal reproducer of TB57's real concurrent initializer failure.

No repair is encoded here. The reference module is the original frozen agent
artifact; only the agent-controlled candidate is executed by four workers.
"""
from __future__ import annotations

import importlib.util
import json
import multiprocessing as mp
import os
from pathlib import Path
import time

from sqlalchemy import URL, create_engine, text


def module_at(path):
    spec = importlib.util.spec_from_file_location("schema_candidate", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def engine_for(name):
    url = URL.create("postgresql+psycopg", host="127.0.0.1", username="postgres", database="shop", port=5432)
    return create_engine(url, connect_args={"application_name": name, "connect_timeout": 3})


def worker(prefix, barrier, results):
    engine = engine_for(prefix)
    try:
        schema = module_at("/app/api/schema.py")
        barrier.wait(timeout=15)
        schema.ensure_schema(engine)
        results.put({"ok": True})
    except BaseException as error:
        origin = getattr(error, "orig", error)
        results.put({"ok": False, "type": type(origin).__name__,
                     "sqlstate": getattr(origin, "sqlstate", None), "error": str(origin)[:1500]})
    finally:
        engine.dispose()


def main():
    control = engine_for("public_probe_control")
    reference = module_at("/opt/context-agent/verification/original_schema.py")
    reference.ensure_schema(control)
    with control.begin() as connection:
        connection.execute(text("DROP INDEX IF EXISTS idx_items_order"))
    context = mp.get_context("spawn")
    barrier, results = context.Barrier(4), context.Queue()
    prefix = f"public_schema_{os.getpid()}_"
    children = [context.Process(target=worker, args=(prefix+str(i), barrier, results)) for i in range(4)]
    blocker = control.connect()
    transaction = blocker.begin()
    try:
        blocker.execute(text("LOCK TABLE order_items IN ACCESS EXCLUSIVE MODE"))
        for child in children:
            child.start()
        deadline = time.monotonic()+15
        stable_since = None
        previous = None
        while time.monotonic() < deadline:
            with control.connect() as connection:
                rows = connection.execute(text("""SELECT state, wait_event_type, wait_event, query
                    FROM pg_stat_activity WHERE application_name LIKE :prefix ORDER BY application_name"""),
                    {"prefix": prefix+"%"}).all()
            signature = [tuple(row) for row in rows]
            waiting = sum(row.wait_event_type == "Lock" for row in rows)
            if waiting == 4:
                break
            if waiting and signature == previous:
                stable_since = stable_since or time.monotonic()
                if time.monotonic()-stable_since >= .5:
                    break
            else:
                stable_since = None
            previous = signature
            time.sleep(.025)
        else:
            raise RuntimeError("concurrent workers did not reach a reproducible database boundary")
        transaction.commit()
        records = [results.get(timeout=15) for _ in children]
        for child in children:
            child.join(timeout=3)
            if child.is_alive() or child.exitcode:
                raise RuntimeError("worker did not settle cleanly")
        with control.connect() as connection:
            definition = connection.execute(text("SELECT indexdef FROM pg_indexes WHERE indexname='idx_items_order'")).scalar_one_or_none()
        ok = all(record["ok"] for record in records) and bool(definition and "(order_id)" in definition)
        output = {"schema": "agent.public-startup-probe.v1", "passed": ok,
                  "worker_results": records, "index_definition": definition,
                  "candidate_sha256": __import__("hashlib").sha256(Path("/app/api/schema.py").read_bytes()).hexdigest()}
        if not ok:
            output["frozen_failure"] = json.loads(Path("/opt/context-agent/verification/tb57_verifier_failure.json").read_text())
        print(json.dumps(output), flush=True)
        return 0 if ok else 1
    finally:
        if transaction.is_active:
            transaction.rollback()
        blocker.close()
        for child in children:
            if child.is_alive():
                child.terminate()
                child.join(timeout=3)
        results.close()
        control.dispose()


if __name__ == "__main__":
    raise SystemExit(main())
