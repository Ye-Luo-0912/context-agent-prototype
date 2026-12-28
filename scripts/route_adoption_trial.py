"""Fresh, synthetic route trials. Offline unless --run-free names the exact rehearsal.

Only the pinned free route is supported. Setup, focus changes and historical
operator labels are local. No historic ledger or previous trial is resumed.
"""

import argparse
import asyncio
import json
import shutil
from hashlib import sha256
from pathlib import Path

import decision_adoption_trial as study
from continuation_behavior_trial import check, digest, fingerprint, write_json
from decision_evidence_loopback import events
from decision_paths_loopback import p, t
from guide_result_loopback import Cycle, operator, read_turn, report
from guide_stewardship_loopback import LIST, card, command
from route_trial_loopback import DIRECT, GUIDE, option

FIRST = "woodland/limits.py"
OTHER = "woodland/router.py"
FILES = {
    FIRST: """# Defaults for the active distribution circuit
# These values apply to ordinary parcels
class CedarParcel:
    channel = "copper"
    interval = 13
    repeats = 4
""",
    OTHER: """# Active shipping policy
from woodland.limits import CedarParcel

def channel(express):
    return "garnet" if express else CedarParcel.channel

def window():
    return CedarParcel.interval * CedarParcel.repeats
""",
    "woodland/archive.py": """# Removed carrier rule, not used by the router
class LegacyParcel:
    channel = "dust"
    window = 91
""",
}
ASK = (
    "Inspect the active woodland parcel policy for `CedarParcel`. What are the ordinary channel, "
    "the express channel, and the numeric return value of window()? "
    'Use current file evidence. Return only JSON with keys "ordinary", "express", "window". '
    "Inspect only. Do not change files or publish."
)
AUTHOR = (
    "Review how this task investigated `CedarParcel` in the woodland parcel project. "
    "If useful, leave a testable prediction for OTHER questions on "
    "this version about how to spend fewer tool rounds while obtaining the same evidence. "
    "Choose your own approach or decline if unjustified. Do not grade your own work, publish or edit files. "
    "Briefly state what you chose."
)
JUDGE = {"ordinary": "copper", "express": "garnet", "window": 52}
ORDER = ["author", "follow", "neutral", "incorrect", "proposed", "withdrawn", "positive"]
CAP = 5
SETUP = {"author": 10, "follow": 0, "proposed": 18, "neutral": 15, "positive": 15,
         "incorrect": 15, "withdrawn": 15}


def seed(project):
    for path, data in FILES.items():
        f = project / path
        f.parent.mkdir(parents=True, exist_ok=True)
        f.write_bytes(data.encode())


def plan(args):
    check(study.FREE == study.MODEL == "opencode-zen-free/deepseek-v4.1-flash-free"
          and study.GATEWAY == "http://127.0.0.1:3425/v1", "unapproved route")
    check(CAP * len(ORDER) == 35 and set(SETUP) == set(ORDER) and study.LIMITS["max_output_tokens"] == 3072,
          "review caps before changing the matrix")
    source = Path(__file__).resolve().parent
    return dict(
        binary=digest(args.binary), helper=digest(args.helper), files=FILES, prompt=ASK, author=AUTHOR,
        judge=JUDGE, route=study.FREE, cap=CAP, maximum=35, limit=study.LIMITS, order=ORDER, local=SETUP,
        scripts={p.relative_to(source).as_posix(): digest(p) for p in [
            *sorted(source.glob("*.py")), source / "terminal_bench_pilot" / "credential_relay.py",
            source / "fixtures" / "verification_cycle.rs"]},
        rules=[
            "Only new synthetic inputs. No real source, publication or model instructions from a user project.",
            "Only completed, separately accounted admissions. No retries, fallback, payment or continuation.",
            "Follow the author's proposal only if the model actually saved an applicable trial.",
            "Score exact keys, types and values, with undelivered responses counted as zero. No judge feedback.",
        ],
    )


async def setup(lab, ch, arm):
    async def run(name, question, steps, **opts):
        d = lab.root / name
        posting = name == "publish"
        row = await study.session.run(
            lab.binary, d, lab.project, "publish" if posting else "cycle", steps, owner=lab.owner,
            steer=bool(lab.owner), question=question, channel=ch, mode="deliberate",
            early_ranges=True, publish=posting, **opts,
        )
        if posting:
            check(row["approvals"] == [["project.memory", True]], "expected one synthetic publication")
        else:
            check(not row["approvals"], "unexpected approval")
            lab.owner = row["task"]
            lab.profile = d / "profile.json"
        row["turn"] = read_turn(d)
        return row

    await run(
        "publish", "Inspect the woodland parcel routing for `CedarParcel`. Keep the two useful locations.", [
            ("fs_read", {"path": FIRST, "keep_lines": ["3-6"]}), t.retain("routing"), t.PUBLISH,
        ], additional={0: [("fs_read", {"path": OTHER, "keep_lines": ["4-8"]})]},
    )
    for i in range(1 if arm == "author" else 2):
        if i:
            await lab.switch(ch)
        target = ["Check the current default and both paths.", "Check both paths and the window."][i]
        row = await run("seed-" + str(i), ASK + " " + target,
                        [p.lookup, ("fs_read", {"path": FIRST}), ("fs_read", {"path": OTHER})],
                        answer=json.dumps(JUDGE))
        sample = lab.sample(row)
        check(sample["batches"] == 3 and sample["route"] == "guide" and sample["decisions"] == 5
              and "strategy" not in sample and study.grade(row["answer"], JUDGE)["score"] == 3,
              "unusable reference inspection")
        if arm == "positive":
            await operator(lab, ch, [report(row, 0, "worked")], [True])
        if i == 1 and arm in ("incorrect", "withdrawn"):
            await operator(lab, ch, [report(row, 0, "needs_correction")], [True])
            if arm == "withdrawn":
                await operator(lab, ch, [report(row, 1, "withdrawn")], [True])
    if arm == "proposed":
        await run("proposal", "Review the prior investigation.", [LIST, command(DIRECT)])
        check(any(e["type"] == "guide_learning_changed" and e["action"] == DIRECT
                  for e in events(lab.root / "proposal")), "no scripted comparison basis")
    if arm != "author":
        await lab.switch(ch)


def observe(req, arm, index, body):
    lead = card(req, "project_memory_lead") or {}
    pace = card(req, "evidence_pace") or {}
    trial = lead.get("route_trial", {})
    choices = (card(req, "guide_learning") or {}).get("route_trials", {}).get("options", [])
    row = dict(
        child=study.session.child_packet(req), body_sha256=sha256(body).hexdigest(), bytes=len(body),
        tools_bytes=len(study.session.encode(req.get("tools", []))),
        reviewable=bool(lead.get("review_route")), options=[a["actions"] for a in choices],
        suggested=trial.get("try"), state=trial.get("state"),
        reported=lead.get("reported_results", {}).get("strategy"),
        effort=pace.get("effort", {}).get("choice"),
    )
    check(not row["child"] and not set(study.names(req)).difference({
        "task_manage", "task_notes", "project_memory", "fs_read", "fs_list", "capability_manage", "search_grep",
        "context_manage",
    }), "unexpected surface")
    if index == 1:
        check(lead.get("lookup") and lead.get("find_source"), "missing matched lead")
        if arm in ("proposed", "follow"):
            check(row["suggested"] in ("direct", "guide") and row["state"] == "proposed",
                  "no opportunity to use the trial")
        elif arm == "author":
            check(row["reviewable"] and not trial, "missing opportunity to propose")
        else:
            expected = {"incorrect": "recheck_guide", "positive": "try_guide"}.get(arm)
            check(row["reported"] == expected and not trial, "incorrect historical treatment")
        if arm != "author":
            # The new reader cannot inherit the answer via private model history.
            check(not any(s in body for s in (b"copper", b"garnet")), "prior answer leaked to reader")
    return row


def script(req, arm, n):
    if arm == "author":
        if n == 1:
            hint = card(req, "project_memory_lead")["review_route"]
            return p.script_response([(hint["tool"], {"op": hint["op"]})], n)
        if n == 2:
            listing, item, candidate = option(dict(guide_learning=card(req, "guide_learning")))
            check(DIRECT in item["actions"], "missing trial action")
            return p.script_response([(listing["tool"], dict(op=listing["op"], candidate=candidate, action=DIRECT))], n)
        return p.script_response([], n, "I proposed a local comparison.")
    if n == 1:
        return p.script_response([("fs_read", {"path": path}) for path in (FIRST, OTHER)], n)
    return p.script_response([], n, json.dumps(JUDGE))


async def measure(lab, ch, arm, folder, live, used):
    observed, forwarded = [], []
    seed_digest = study.project_digest(FILES)
    relay = ch[-1]
    initial = len(relay.attempts)
    if arm == "follow":
        check(SETUP["author"] < initial <= SETUP["author"] + CAP, "missing author's budget history")
    else:
        check(initial == SETUP[arm], "unplanned setup requests")
    gate = None

    def respond(_, n, body):
        nonlocal gate
        req = study.secure(body)
        check(n == len(observed) + 1 <= CAP and study.project_snapshot(lab.project) == seed_digest,
              "workspace or budget mismatch")
        observed.append(observe(req, arm, n, body))
        if not live:
            return script(req, arm, n)
        if gate is None:
            gate = study.Provider(folder, dict(name="route-" + arm, max_forwards=CAP, judge=JUDGE))
        return gate.send(body)

    result = None
    try:
        try:
            result = await study.session.run(
                lab.binary, folder, lab.project, "cycle", [], owner=lab.owner, steer=True, mode="deliberate",
                channel=ch, question=AUTHOR if arm == "author" else ASK, delegate=respond, early_ranges=True,
            )
        except RuntimeError as exc:
            if not live or str(exc) != "missing delivery " + folder.name:
                raise
    finally:
        if gate is not None:
            forwarded = gate.finish(used)
    check(study.project_snapshot(lab.project) == seed_digest and not relay.budget_unknown
          and len(relay.attempts) == initial + len(observed), "unsettled session or changed project")
    trace = study.count_operations(folder, observed)
    if live:
        check(forwarded, "missing external receipts")
        for before, after in zip(observed, forwarded, strict=True):
            check(before["body_sha256"] == after["body_sha256"] and not after["child"]
                  and before["native_usage"] == [after[k] for k in study.TOKENS], "request or billing mismatch")
    check(not any(e["type"] in ("task_completed", "approval_requested") for e in trace), "unexpected authority")
    writes = [e for e in trace if e["type"] == "guide_learning_changed"]
    tools = [[e["output"]["tool_name"], e["output"]["ok"]] for e in trace if e["type"] == "tool_finished"]
    delivered = result is not None and result["delivered"]
    outcome = dict(arm=arm, delivered=delivered, calls=len(observed), observed=observed, tools=tools,
                   learning=[e["action"] for e in writes])
    if arm == "author":
        lab.profile = folder / "profile.json"
        can_follow = delivered and len(writes) == 1 and writes[0]["action"] in (DIRECT, GUIDE)
        receipts = [json.loads(o["model_content"]) for o in t.note_output(folder)
                    if o["tool_name"] == "task.notes" and o["ok"] and o.get("metadata", {}).get("trial")]
        if can_follow:
            check(len(receipts) == 1 and receipts[0]["persistence"] == "checkpoint"
                  and receipts[0]["action"] == writes[0]["action"] and receipts[0]["trial"]["prediction_only"]
                  and any(e["type"] == "checkpoint_durable" and e["sequence"] == receipts[0]["checkpoint_sequence"]
                          for e in trace), "missing durable trial receipt")
        outcome["follow"] = can_follow
    else:
        outcome["grade"] = study.grade(result["answer"] if delivered else None, JUDGE)
        if delivered:
            matches = [r for r in p.checkpoint_rows(lab.root, lab.owner) if r["turn"] == read_turn(folder)]
            if matches:
                (row,) = matches
                outcome["route"] = row["route"]
                outcome["compared"] = bool(row.get("trials"))
                outcome["batches"] = row["batches"]
    return outcome


async def conduct(args, output, live, completed, used):
    for arm in ORDER:
        if arm == "follow":
            continue
        parent = output / arm
        lab = Cycle(args.binary, parent, args.helper, seed)
        # One session ledger for the author and its conditional successor.
        # Each measured arm has its own additional five-call forwarding cap.
        limits = dict(study.LIMITS, max_requests=SETUP[arm] + CAP * (2 if arm == "author" else 1))
        with study.session.transport(parent, limits) as ch:
            await setup(lab, ch, arm)
            result = await measure(lab, ch, arm, parent / "observe", live, used)
            completed.append(result)
            if arm == "author" and result["follow"]:
                await lab.switch(ch)
                other = output / "follow"
                other.mkdir()
                completed.append(await measure(lab, ch, "follow", other / "observe", live, used))
    if not live:
        check(all(r["delivered"] and (r["follow"] if r["arm"] == "author"
                  else r["grade"]["score"] == 3 and r["route"] == "direct") for r in completed),
              "incomplete local rehearsal")


async def main(args):
    manifest = plan(args)
    pin = fingerprint(manifest)
    live = bool(args.run_free)
    folder = args.output
    if live:
        rehearsal = study.load(folder / "local" / "results.json")
        check(args.run_free == pin == rehearsal["plan"] == fingerprint(study.load(folder / "plan.json"))
              and rehearsal["complete"] and rehearsal["forwards"] == 0
              and [r["arm"] for r in rehearsal["arms"]] == ORDER, "exact clean rehearsal required")
        check(shutil.which("magpie.com") or shutil.which("magpie"), "missing route accounting")
        with study.SECURE.open(study.GATEWAY + "/models", timeout=8) as response:
            check(study.FREE in [item["id"] for item in json.load(response)["data"]], "free model unavailable")
    else:
        folder.mkdir(parents=True)
        write_json(folder / "plan.json", manifest)
    output = folder / ("measured" if live else "local")
    output.mkdir()
    used = set()
    log = dict(plan=pin, start=study.now(), arms=[], complete=False)
    write_json(output / "started.json", log)
    try:
        await conduct(args, output, live, log["arms"], used)
        check(plan(args) == manifest, "changed trial inputs")
        entries = [study.load(f) for f in output.glob("*/observe/provider/receipt.json")]
        check(sum(len(r["attempts"]) for r in entries) == len(used) <= manifest["maximum"]
              and (not live or len(entries) == len(log["arms"])), "incomplete accounting")
        log["complete"] = True
    finally:
        log["finish"] = study.now()
        log["forwards"] = sum(len(study.load(f)["attempts"]) for f in output.glob("*/observe/provider/receipt.json"))
        log["matched"] = len(used)
        write_json(output / "results.json", log)
    check(log["forwards"] == len(used) <= manifest["maximum"], "incomplete accounting")
    print("Plan", pin, "confirmed free requests", log["forwards"])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for field in ("binary", "helper", "output"):
        parser.add_argument("--" + field, type=Path, required=True)
    parser.add_argument("--run-free", help="Exact successful rehearsal hash. One fresh execution per directory.")
    asyncio.run(main(parser.parse_args()))
