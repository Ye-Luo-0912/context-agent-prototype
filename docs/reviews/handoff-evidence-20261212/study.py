"""Paired native study using the registered handoff tasks and the remaining original budget."""

import argparse
import asyncio
import json
import secrets
import shutil
import sys
from contextlib import nullcontext
from hashlib import sha256
from pathlib import Path
from types import SimpleNamespace

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "handoff-delivery-20261212"))
import run as tasks
from run import PAIRS, TARGET, load, original, paired


def observe_child(response, request):
    # Only inspect the returned assistant content. Never record reasoning,
    # raw provider frames, headers, or rejected free text.
    data, status, _ = response
    text = []
    for line in data.splitlines():
        if not line.startswith(b"data:"):
            continue
        raw = line[5:].strip()
        if not raw or raw == b"[DONE]":
            continue
        event = json.loads(raw)
        for choice in event.get("choices", []):
            if choice.get("index", 0) != 0:
                continue
            delta = choice.get("delta") or {}
            if isinstance(delta.get("content"), str):
                text.append(delta["content"])
    answer = "".join(text)
    obs = {
        "status": status,
        "content_bytes": len(answer.encode()),
        "content_sha256": sha256(answer.encode()).hexdigest(),
    }
    try:
        report = json.loads(answer)
    except ValueError:
        return {**obs, "json_object": False}
    if not isinstance(report, dict):
        return {**obs, "json_object": False}
    files = {
        x["path"]: x["text"]
        for x in json.loads(request["messages"][1]["content"])["sources"]
    }
    cites = report.get("citations")
    obs.update(
        json_object=True,
        valid_result=report.get("result") in ("finding", "inconclusive"),
        finding=bool(str(report.get("finding") or "").strip()),
        citation_count=len(cites) if isinstance(cites, list) else None,
        fields={
            k: len(report[k]) if isinstance(report.get(k), list) else None
            for k in ("limits", "alternatives", "applicability_questions")
        },
    )
    obs["references"] = []
    for cite in cites if isinstance(cites, list) else []:
        if not isinstance(cite, dict):
            obs["references"].append({"object": False})
            continue
        path = cite.get("path")
        src = files.get(path) if isinstance(path, str) else None
        n = cite.get("line")
        quote = cite.get("quote")
        raw_lines = src.splitlines() if src else []
        selected = (
            raw_lines[n - 1] if type(n) is int and 1 <= n <= len(raw_lines) else None
        )
        literal = quote.strip() if isinstance(quote, str) else None
        obs["references"].append(
            {
                "known_path": src is not None,
                "line_given": "line" in cite,
                "line_exists": selected is not None,
                "quote_given": "quote" in cite,
                "quote_bytes": len(literal.encode()) if literal is not None else None,
                "quote_in_named_file": bool(literal and src and literal in src),
                "quote_in_line": bool(literal and selected and literal in selected),
                "line_bytes": len(selected.strip().encode()) if selected else None,
                "extra_fields": len(cite.keys() - {"path", "line", "quote"}),
            }
        )
    return obs


def view(requests):
    states = []
    for i, req in enumerate(requests, 1):
        if paired.child(req):
            continue
        matches = [m for m in req["messages"] if m.get("name") == "decision_sources"]
        assert len(matches) <= 1 and all(
            m["role"] == "user" and len(m["content"].encode()) <= 1536 for m in matches
        )
        progress = json.loads(matches[0]["content"]).get("handoff") if matches else None
        states.append(
            {"request": i, "tools": len(req.get("tools", [])), "progress": progress}
        )
    return states


async def rehearsal(t, args, seed, entry):
    folder = args.work / entry["slot"]
    stage = folder / "evening"
    stage.mkdir(parents=True)
    project = args.work / "project"
    base = args.work / "frozen"
    if not project.exists():
        shutil.copytree(base / "files", project)
    assert t.inventory(project) == seed["files"]
    path, body, excerpt = paired.change(t, entry["case"])
    (project / path).write_bytes(body.encode())
    shutil.copytree(base / "state", folder / "state")
    assert t.content_hash(original.tree(t, folder / "state")) == seed["state"]
    new = entry["build"] == "candidate"
    wire = []
    diagnostic = []
    step = 0

    def forward(_, req):
        nonlocal step
        wire.append(req)
        if paired.child(req):
            ref = {"path": path, "line": 3} if new else {"path": path, "quote": excerpt}
            packet = paired.scripted(
                json.dumps(
                    {
                        "result": "finding",
                        "finding": "Independent observation G71",
                        "citations": [ref],
                        "limits": ["No external register supplied."],
                        "applicability_questions": ["Which rule applies?"],
                        "alternatives": ["The register could say otherwise."],
                    },
                    ensure_ascii=False,
                )
            )
            diagnostic.append(observe_child(packet, req))
            return packet
        actions = [
            ("fs_read", {"path": path}),
            ("fs_read", {"path": TARGET}),
            ("fs_write", {"path": TARGET, "content": "Revised handoff G72.\n"}),
        ]
        if step == len(actions):
            return paired.scripted("Reviewed.")
        name, params = actions[step]
        step += 1
        assert name in [x["function"]["name"] for x in req.get("tools", [])]
        call = {
            "index": 0,
            "id": f"act-{step}",
            "type": "function",
            "function": {"name": name, "arguments": json.dumps(params)},
        }
        event = {
            "choices": [
                {
                    "index": 0,
                    "delta": {"tool_calls": [call]},
                    "finish_reason": "tool_calls",
                }
            ],
            "usage": {"prompt_tokens": 100, "completion_tokens": 20},
        }
        return (
            ("data: " + json.dumps(event) + "\n\ndata: [DONE]\n\n").encode(),
            200,
            "text/event-stream",
        )

    with t.local_model(forward_request=forward) as (_, endpoint):
        args.router.base_url = endpoint
        profile, settings = original.profile(t, folder, project, args.endpoint)
        assert settings == seed["settings"]
        config = t.load(profile)
        config["environment"][paired.FLAG] = "1"
        t.write_json(profile, config)
        result = await t.native_turn(
            args.previous,
            stage,
            project,
            profile,
            "loopback",
            "shift",
            t.EVENING,
            lambda n, a: t.allow(project, n, a),
            expected_task=seed["task"],
            timeout=95,
        )
        review = await t.inspect(
            args.previous, project, profile, "--session=shift", "--review", "--jsonl"
        )
        assert (
            review["delivery"] == "delivered"
            and review["answer"]["addresses_current_instruction"]
        )
        assert (
            result["ready"]["resumed_from_checkpoint"]
            and result["task_id"] == seed["task"] == review["task_id"]
        )
        t.checkpoint(stage, result["ready"], seed["task"])
    t.write_json(folder / "wire.json", wire)
    requests = paired.check_child(t, wire, tasks.content(t, entry["case"]))
    assert bool(requests) == (entry["remaining"] == 5)
    events = original.journal(stage)
    roles = [e["role"] for e in events if e["type"] == "model_used"]
    assert roles == ["evidence_review" if paired.child(req) else "main" for req in wire]
    assert len(wire) == entry["remaining"]
    rereads = [
        e["output"]
        for e in events
        if e["type"] == "tool_finished"
        and e["output"]["call_id"].startswith("runtime-")
    ]
    assert len(rereads) == 1 and rereads[0]["metadata"]["revision"] == t.digest(
        project / TARGET
    )
    assert any(
        m.get("tool_call_id") == rereads[0]["call_id"]
        and m.get("content") == rereads[0]["model_content"]
        for m in wire[-1]["messages"]
    )
    states = view(wire)
    if new:
        progress = [v["progress"] for v in states]
        assert [p["tool_rounds_including_current"] for p in progress] == [
            entry["remaining"] - 1,
            2,
            1,
            0,
        ], progress
        assert [p["current_whole_files_in_request"] for p in progress[:3]] == [
            2,
            3,
            3,
        ], progress
        assert all(p["cited_files"] == 3 for p in progress[:3])
        assert [p["outputs"][0]["written_this_turn"] for p in progress] == [
            False,
            False,
            False,
            True,
        ]
        assert [p["outputs"][0]["read_this_version_this_turn"] for p in progress] == [
            False,
            False,
            True,
            True,
        ]
    else:
        assert all(v["progress"] is None for v in states)
    if requests:
        assert "G71" in str(paired.packets(wire)) and excerpt in str(
            paired.packets(wire)
        )
    dest = folder / "completed-project"
    if (
        project.resolve() != args.work / "project"
        or dest.resolve().parent.parent != args.work
        or dest.exists()
    ):
        raise RuntimeError("Not an isolated workspace")
    project.rename(dest)
    return {
        **entry,
        "roles": roles,
        "parent": states,
        "review_diagnostic": diagnostic,
        "wire_sha256": t.digest(folder / "wire.json"),
        "delivery": review["delivery"],
        "updated_and_read_back": True,
    }


def measurement_driver(t, folder):
    # Use the original forwarding handler byte for byte. Diagnostics are
    # computed on the received reply, with no additional model calls.
    def observed(relay, request):
        result = t.forward_to(relay, request)
        if paired.child(request):
            try:
                item = observe_child(result, request)
            except (ValueError, AttributeError, IndexError, KeyError, TypeError):
                item = {"observation": "unavailable"}
            t.write_json(folder / "child-check.json", item)
        return result

    return SimpleNamespace(**(vars(t) | {"forward_to": observed}))


async def main(args):
    t, driver = load(args.frozen)
    root = args.work.resolve()
    root.mkdir(parents=True)
    programs = {
        "baseline": args.baseline.resolve(strict=True),
        "candidate": args.candidate.resolve(strict=True),
    }
    binaries = {k: t.digest(v) for k, v in programs.items()}
    if args.live:
        pins = t.load(HERE / "admission.json")
        assert (
            binaries == pins["windows"]["binaries"]
            and t.digest(Path(__file__)) == pins["runner_sha256"]
        )
    meta = {
        "live": args.live,
        "model": t.UPSTREAM_MODEL if args.live else "scripted",
        "binaries": binaries,
        "question": t.EVENING,
        "runner_sha256": t.digest(Path(__file__)),
        "seeds": {},
        "schedule": [],
        "paid_primers": 0,
    }
    results = []
    args.router = SimpleNamespace(token="loopback")
    with (
        t.scoped_key(root) if args.live else nullcontext() as key,
        t.local_model(
            forward_request=lambda _, req: t.forward_to(args.router, req)
        ) as (_, endpoint),
    ):
        args.endpoint = endpoint
        for remaining, cases in PAIRS.items():
            t.LIMIT = 8 + remaining
            args.work = root / str(remaining)
            args.work.mkdir()
            args.previous = programs["baseline"]
            seed = await original.seed(t, args)
            assert seed["decisions_left"] == remaining and seed["input_left"] == 130947
            meta["seeds"][str(remaining)] = seed
            for case, labels in cases:
                for label in labels:
                    args.previous = programs[label]
                    entry = {
                        "case": case,
                        "arm": "review",
                        "build": label,
                        "remaining": remaining,
                        "slot": secrets.token_hex(4),
                    }
                    meta["schedule"].append(entry)
                    t.write_json(root / "manifest.json", meta)
                    if args.live:
                        proxy = measurement_driver(t, args.work / entry["slot"])
                        row = await paired.run_arm(
                            proxy, driver, args, seed, entry, key
                        )
                    else:
                        row = await rehearsal(t, args, seed, entry)
                    results.append(row)
                    t.write_json(root / "complete.json", results)
                    print(f"Completed {len(results)}/8", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("source", "frozen", "work", "baseline", "candidate"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--live", action="store_true")
    asyncio.run(main(parser.parse_args()))
