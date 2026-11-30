"""Measure checkpoint and cold restore of the real Rolling context service offline."""

import argparse
import asyncio
from contextlib import asynccontextmanager
from hashlib import file_digest, sha256
import json
from math import ceil
import os
from pathlib import Path
import re
from statistics import median
import sys
from time import perf_counter
from uuid import NAMESPACE_OID, uuid5

from product_trial import clean_env, write_json


FRAME_CAP = 16 * 1024 * 1024
MARKER = re.compile(r"ROLLING_FIXTURE_TASK_(\d{4})_")


def encode(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode("utf-8")


def resident_bytes(pid):
    """Read an OS-reported current process working set when available."""
    try:
        if sys.platform.startswith("linux"):
            lines = Path(f"/proc/{pid}/status").read_text(encoding="utf-8").splitlines()
            return next(int(line.split()[1]) * 1024 for line in lines if line.startswith("VmRSS:"))
        if os.name == "nt":
            import ctypes as c
            from ctypes import wintypes as win

            class Counters(c.Structure):
                _fields_ = [
                    ("cb", win.DWORD), ("page_faults", win.DWORD),
                    ("peak_working_set", c.c_size_t), ("working_set", c.c_size_t),
                    ("peak_paged_pool", c.c_size_t), ("paged_pool", c.c_size_t),
                    ("peak_nonpaged_pool", c.c_size_t), ("nonpaged_pool", c.c_size_t),
                    ("pagefile", c.c_size_t), ("peak_pagefile", c.c_size_t),
                ]

            kernel = c.WinDLL("kernel32.dll", use_last_error=True)
            psapi = c.WinDLL("psapi.dll", use_last_error=True)
            open_process = kernel.OpenProcess
            open_process.argtypes = (win.DWORD, win.BOOL, win.DWORD)
            open_process.restype = win.HANDLE
            close_handle = kernel.CloseHandle
            close_handle.argtypes = (win.HANDLE,)
            close_handle.restype = win.BOOL
            query = psapi.GetProcessMemoryInfo
            query.argtypes = (win.HANDLE, c.POINTER(Counters), win.DWORD)
            query.restype = win.BOOL
            handle = open_process(0x0400 | 0x0010, False, pid)
            if handle:
                try:
                    counters = Counters()
                    counters.cb = c.sizeof(counters)
                    if query(handle, c.byref(counters), counters.cb):
                        return counters.working_set
                finally:
                    close_handle(handle)
    except (OSError, StopIteration, ValueError):
        pass
    return None


def timings(values):
    ordered = sorted(values)
    return {
        "samples": len(ordered),
        "sample_ms": [round(value, 3) for value in values],
        "median_ms": round(median(ordered), 3),
        "p95_ms": round(ordered[ceil(len(ordered) * 0.95) - 1], 3),
        "min_ms": round(ordered[0], 3),
        "max_ms": round(ordered[-1], 3),
    }


class ContextService:
    def __init__(self, process):
        self.process = process
        self.sequence = 0

    async def call(self, op, **fields):
        self.sequence += 1
        request = encode({"version": 1, "id": self.sequence, "op": op, **fields})
        if len(request) > FRAME_CAP:
            raise ValueError(f"{op} exceeds the context service frame limit")
        self.process.stdin.write(request + b"\n")
        await asyncio.wait_for(self.process.stdin.drain(), timeout=30)
        response = await asyncio.wait_for(self.process.stdout.readline(), timeout=30)
        if not response:
            raise RuntimeError(f"context service exited before answering {op}")
        result = json.loads(response)
        if result.get("id") != self.sequence or result.get("ok") is not True:
            raise RuntimeError(f"context service rejected {op}: {result.get('error')}")
        return result["value"], len(response.rstrip(b"\n"))

    async def focus(self, index):
        task_id = str(uuid5(NAMESPACE_OID, f"rolling-scale-fixture-{index}"))
        await self.call("ingest", ingress={
            "type": "focus_changed",
            "focus": {
                "task_id": task_id,
                "goal": f"Task {index}",
                "current_query": "inspect current task",
                "phase": "working",
                "generation": self.sequence + 1,
            },
        })

    async def assert_visible(self, expected):
        current, _ = await self.call(
            "materialize", query={"current_input": "inspect current task", "budget_tokens": 2500},
        )
        messages = json.dumps([current.get("items", []), current.get("foreground", [])])
        present = sorted({int(value) for value in MARKER.findall(messages)})
        if present != [expected]:
            raise AssertionError(f"focus {expected} exposed task markers {present}")
        return present


@asynccontextmanager
async def service(binary, log_path):
    with log_path.open("wb") as log:
        process = await asyncio.create_subprocess_exec(
            str(binary), "--engine", "rolling", env=clean_env(),
            stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE, stderr=log,
            limit=FRAME_CAP + 2,
        )
        try:
            client = ContextService(process)
            reply, _ = await client.call("ping")
            if reply != "pong":
                raise RuntimeError("invalid context service handshake")
            yield client
            await client.call("shutdown")
            code = await asyncio.wait_for(process.wait(), timeout=10)
            if code != 0:
                raise RuntimeError(f"context service shutdown returned {code}")
        finally:
            if process.returncode is None:
                process.kill()
                await process.wait()


async def capture(binary, output, counts, body_bytes, samples):
    captured = {}
    async with service(binary, output / "capture.log") as active:
        for index in range(max(counts)):
            marker = f"ROLLING_FIXTURE_TASK_{index:04}_"
            await active.focus(index)
            await active.call("ingest", ingress={"type": "user_message", "content": "inspect current row"})
            await active.call("ingest", ingress={
                "type": "assistant_message", "content": marker.ljust(body_bytes, "x"),
            })
            await active.call("maintain", trigger="AfterModel")
            count = index + 1
            if count not in counts:
                continue
            visible = await active.assert_visible(index)
            rss = resident_bytes(active.process.pid)
            save_times, checkpoint_times = [], []
            file = output / f"rolling-{count}.json"
            for _ in range(samples):
                start = perf_counter()
                snapshot, response_bytes = await active.call("checkpoint")
                checkpoint_times.append((perf_counter() - start) * 1000)
                payload = encode(snapshot)
                start = perf_counter()
                with file.open("wb") as handle:
                    handle.write(payload)
                    handle.flush()
                    os.fsync(handle.fileno())
                save_times.append((perf_counter() - start) * 1000)
            transcripts = len(snapshot["tasks"])
            if transcripts != count:
                raise AssertionError(f"checkpoint retained {transcripts} histories for {count} tasks")
            captured[count] = {
                "tasks": count, "inactive_tasks": count - 1, "retained_transcripts": transcripts,
                "checkpoint_json_bytes": len(payload), "checkpoint_wire_response_bytes": response_bytes,
                "checkpoint_sha256": sha256(payload).hexdigest(), "visible_markers": visible,
                "resident_bytes_before_checkpoint_samples": rss,
                "checkpoint_roundtrip": timings(checkpoint_times), "checkpoint_fsync": timings(save_times),
            }
    return captured


async def cold_restore(binary, output, captured, samples):
    for count, row in captured.items():
        file = output / f"rolling-{count}.json"
        restore_times, cold_times, residents = [], [], []
        for sample in range(samples):
            # Measure the complete readback from a previously synced checkpoint.
            start = perf_counter()
            snapshot = json.loads(file.read_bytes())
            async with service(binary, output / f"restore-{count}-{sample}.log") as restored:
                restore_start = perf_counter()
                await restored.call("restore", data=snapshot)
                restore_times.append((perf_counter() - restore_start) * 1000)
                await restored.assert_visible(count - 1)
                cold_times.append((perf_counter() - start) * 1000)
                rss = resident_bytes(restored.process.pid)
                if rss is not None:
                    residents.append(rss)
                # Exercise refocus after a process boundary as well as restore.
                for index in sorted({0, count // 2} - {count - 1}):
                    await restored.focus(index)
                    await restored.assert_visible(index)
        row.update({
            "restore_roundtrip": timings(restore_times),
            "cold_read_spawn_restore_and_materialize": timings(cold_times),
            "resident_bytes_after_restore_median": int(median(residents)) if residents else None,
            "restore_isolation_passed": samples,
        })
        print(f"{count} tasks, checkpoint {row['checkpoint_json_bytes']} bytes, "
              f"cold restore p95 {row['cold_read_spawn_restore_and_materialize']['p95_ms']} ms", flush=True)


async def run(binary, output, counts, body_bytes, samples):
    output.mkdir(parents=True, exist_ok=False)
    with binary.open("rb") as reader:
        binary_digest = file_digest(reader, "sha256").hexdigest()
    captured = await capture(binary, output, counts, body_bytes, samples)
    await cold_restore(binary, output, captured, samples)
    write_json(output / "summary.json", {
        "engine": "rolling", "protocol": "context-service stdio v1",
        "platform": sys.platform, "binary_sha256": binary_digest, "body_bytes_per_task": body_bytes,
        "snapshot_path": "uncompressed context-engine JSON, not the Runtime checkpoint envelope",
        "memory_metric": "OS current process working set or RSS; null when unavailable",
        "percentile_method": "nearest-rank p95",
        "evidence": list(captured.values()),
    })


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--tasks", type=int, nargs="+", default=[1, 32, 128, 512, 1024])
    parser.add_argument("--samples", type=int, default=12)
    parser.add_argument("--body-bytes", type=int, default=2048)
    args = parser.parse_args()
    counts = sorted(set(args.tasks))
    if not (1 <= counts[0] <= counts[-1] <= 2048 and 3 <= args.samples <= 32
            and 128 <= args.body_bytes <= 4096):
        parser.error("tasks 1..2048, samples 3..32 and body bytes 128..4096")
    asyncio.run(run(args.binary.resolve(strict=True), args.output.resolve(), counts, args.body_bytes, args.samples))


if __name__ == "__main__":
    main()
