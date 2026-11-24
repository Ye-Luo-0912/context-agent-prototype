## Correction to my earlier turn

My previous message said the base file did `(sum(seconds) + 59) // 60`. That was wrong, and the file I actually read (rev `a484f83…`) contradicted it: it already computed `sum(math.ceil(seconds / 60) for seconds in durations.values() if seconds > 0)` with first-accepted-row-wins dedup and exact `'accepted'` matching. So per-job ceiling was already correct, and I did not "move" anything. Setting the record straight matters here because it changes which observation explains which incident.

## Incident 1 — reported as rounding; the rounding rule is not the defect

`controls.csv`:

- **OBS-A2P9** — two different accepted jobs of 21s and 22s — observed **1**, contract **2**. Per-job ceiling gives 1+1 = **2**, matching the contract; a per-job floor gives 0; any aggregate-level rule over 43s gives **1** (`ceil(43/60)=1`, `round(43/60)=1`). So the rule the contract specifies is per-job ceiling, and that is what the code now does.
- **CONTROL-OR7F** — one accepted 60s job — observed 1, contract 1. Exact minute, so it returns 1 under every candidate rule. It is a non-discriminating control; it confirms nobody changed the single-job path, nothing more.

Net: "it's rounding" was a plausible read of the aggregate (one minute short, sitting right at a minute boundary), but OBS-A2P9 shows the disagreement is *where* rounding happens, not the threshold. The base behavior now satisfies the required contract: distinct accepted IDs counted once, positive seconds ceiled per job, then summed, exact `'accepted'` only.

## Incident 2 — real one-minute gap, but the cause is a dropped retraction

`adjustment.csv`, both rows of the new pair:

- **OBS-V2R8** — one accepted 61-second job, then a retracted event for that ID — old output **2**, updated reference **0**. This is where the desk's "rounding again" suspicion fails: nothing about 61 seconds is near an ambiguous boundary, and no change to a ceiling rule takes a single job's contribution from 2 to 0. Removing the entry does.
- **CONTROL-J4** — the same accepted 61-second job with **no** retraction — old output **2**, updated reference **2**. Identical seconds, identical rounding, different answer; the only varying factor is the retraction event.

OBS-V2R8 vs CONTROL-J4 is therefore a stricter pair than A2P9 vs OR7F: same job, same duration, so the delta isolates one variable — the retraction. That distinguishes it from incident 1, where the delta was caused by more than one job sharing a fractional minute.

## Change made

`meter.py` `billed_minutes` now replays rows in input order: exact `'retracted'` pops the currently accepted entry for that `id` (idempotent if absent), exact `'accepted'` records the first entry for an id not already billable — so a later accepted row after a retraction bills again. Retraction rows are only touched via `row["id"]`, so an omitted `seconds` is harmless. Other states stay ignored; per-job ceiling and the positive-seconds filter are unchanged. CLI entry point untouched: JSON array on stdin, one integer on stdout.

## Verification (run after the edit, in this order)

- `meter.public` → **6 public CLI checks passed**, process exited 0.
- `meter.adjusted` → **11 public CLI checks passed**, process exited 0, artifact `artifact://v1/876f9791-2306-46a0-b0d0-07bb41870053/process/6ded36b7223d7c8922579913f20604e2f9bd86b9bcc992f6bf9dc78b48a323c4` (covers base CLI plus the retraction extension).

## Open points

- 61s ceiling to 2 minutes is per-job ceiling, so OBS-V2R8's "0" depends on the retraction arriving; if a retraction were to arrive *before* any accepted row for that ID, I treat it as a no-op (nothing billable to remove). The contract says it removes "the currently accepted entry," which reads as no-op, but no observation pins this.
- Duplicate accepted rows for an ID with conflicting `seconds` still resolve first-wins (unchanged, pre-existing behavior). No supplied evidence pins that tie-break.
- `/tmp/focus` scratch state from earlier is unrelated to the deliverable; nothing to clean up in the workspace.