"""Two actual TB57-derived failures, without installing their repairs."""
from __future__ import annotations
import argparse
import hashlib
import importlib
import io
import json
from pathlib import Path
import sys
import time
from contextlib import redirect_stdout

sys.path.insert(0, "/app")
sys.path.insert(0, "/opt/context-agent/verification")
import startup_probe
from sqlalchemy import text


def queue_result():
    module = importlib.import_module("api.main")
    engine = startup_probe.engine_for("public_queue_probe")
    module.app.state.engine = engine
    sql = text("SELECT status,MIN(placed_at),MAX(placed_at) FROM orders GROUP BY status")
    with engine.connect() as connection:
        expected = {"queues": {r[0]: {"oldest": r[1].isoformat(), "newest": r[2].isoformat()}
                               for r in connection.execute(sql)}}
    actual = module.fulfillment_queue_stats()
    correct = actual == expected
    for _ in range(3):
        module.fulfillment_queue_stats()
    elapsed = []
    for _ in range(21):
        start = time.perf_counter()
        value = module.fulfillment_queue_stats()
        elapsed.append((time.perf_counter() - start) * 1000)
        correct &= value == expected
    p95 = sorted(elapsed)[19]
    edges = edge_semantics(module, sql)
    engine.dispose()
    passed = correct and all(r["equal"] for r in edges) and p95 <= 20.0
    return {"passed": passed, "p95_ms": round(p95, 3), "budget_ms": 20.0,
            "calls": 21, "frozen_data_equal": correct, "edge_cases": edges,
            "failure": None if passed else "queue_latency_or_semantics"}


def edge_semantics(module, sql):
    # Isolated fixture database; never change the frozen dataset or its source.
    control = startup_probe.engine_for("public_edge_control")
    with control.connect().execution_options(isolation_level="AUTOCOMMIT") as connection:
        connection.execute(text("DROP DATABASE IF EXISTS agent_public_edges"))
        connection.execute(text("CREATE DATABASE agent_public_edges"))
    from sqlalchemy import URL, create_engine
    edge = create_engine(URL.create("postgresql+psycopg", host="127.0.0.1", username="postgres",
                                  database="agent_public_edges", port=5432))
    reference = startup_probe.module_at("/opt/context-agent/verification/original_schema.py")
    reference.ensure_schema(edge)
    with edge.begin() as connection:
        connection.execute(text("INSERT INTO users (id,email,display_name,is_active,preferences) VALUES (1,'probe@invalid.test','probe',true,'{}')"))
    module.app.state.engine = edge
    checks = []

    def compare(name):
        with edge.connect() as connection:
            expected = {"queues": {r[0]: {"oldest": r[1].isoformat(), "newest": r[2].isoformat()}
                                   for r in connection.execute(sql)}}
        checks.append({"case": name, "equal": module.fulfillment_queue_stats() == expected})

    compare("empty")
    with edge.begin() as connection:
        connection.execute(text("INSERT INTO orders (id,user_id,status,total_cents,placed_at) VALUES (1,1,'pending',100,'2020-01-01')"))
    compare("one_queue")
    with edge.begin() as connection:
        connection.execute(text("INSERT INTO orders (id,user_id,status,total_cents,placed_at) VALUES (2,1,'paid',200,'2020-01-02'),(3,1,'shipped',300,'2020-01-03'),(4,1,'cancelled',400,'2020-01-04'),(5,1,'pending',500,'2020-01-01')"))
    compare("all_queues_and_ties")
    with edge.begin() as connection:
        connection.execute(text("UPDATE orders SET placed_at='2025-01-01' WHERE id=1"))
    compare("new_extremum")
    with edge.begin() as connection:
        connection.execute(text("UPDATE orders SET status='paid' WHERE id IN (1,5)"))
    compare("move_status")
    with edge.begin() as connection:
        connection.execute(text("DELETE FROM orders WHERE status='cancelled'"))
    compare("remove_queue")
    edge.dispose()
    control.dispose()
    return checks


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--phase", choices=("all", "startup", "queue"), default="all")
    args = parser.parse_args()
    output = {"schema": "agent.public-service-probe.v1", "checks": {}, "passed": False,
              "candidate_sha256": {n: hashlib.sha256(Path('/app/api', n).read_bytes()).hexdigest()
                                   for n in ('schema.py', 'main.py')}}
    if args.phase in ("all", "startup"):
        captured = io.StringIO()
        with redirect_stdout(captured):
            code = startup_probe.main()
        observed = json.loads(captured.getvalue())
        output["checks"]["startup"] = observed
        if code != 0:
            output["next_check"] = "queue_not_run_until_startup_passes"
            print(json.dumps(output), flush=True)
            return 1
    if args.phase in ("all", "queue"):
        output["checks"]["queue"] = queue_result()
    output["passed"] = all(v["passed"] for v in output["checks"].values())
    print(json.dumps(output), flush=True)
    return 0 if output["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
