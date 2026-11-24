# Execution Coherence V1

**Freeze candidate.** Code: `crates/agent-runtime/src/execution/`. This file
defines the current execution-state and completion/continuation invariants; it
does not own milestone status, product phases or experiment chronology. Those
live in [`STATUS.md`](STATUS.md), [`ROADMAP.md`](ROADMAP.md) and the evidence
reports. Product work should expose this state through bounded status/resume
paths, not retune it, add prompt pressure or introduce a second planner.
Checkpoint field is still `resume` on `TaskRecord` so old snapshots load.
Do not add a second task table and do not reimplement `ResumePoint`.

Context packing, GC, and retrieval live in
[`CONTEXT_LIFECYCLE.md`](CONTEXT_LIFECYCLE.md).

## Invariants

1. **Unknown ≠ False, and NeedsRevalidation ≠ Fresh.**
   Do not delete facts to hide uncertainty. An unknown process write bumps
   `workspace_revision` (old PASS is omitted) and marks known
   `path@revision` rows `NeedsRevalidation`. Runtime re-hashes; it does
   not pretend the files are unchanged or gone.

2. **ObligationExists ≠ DueNow.**
   A verification obligation (source change, spec change, failed
   verification) persists across user turns. PreferSurface Verify *this
   round* only when `verification_due_now` is true. Do not wipe a real
   obligation just to avoid showing Verify, and do not infer NeedVerify
   from nonempty `acceptance_criteria` or from a later note turn.

3. **IdentityKnown ≠ BodyVisible.**
   A `path@revision` in TaskProgress, a selected descriptor, or an
   EXTERNAL CONTEXT ref is not a file body. A historical body may collapse
   to a descriptor only when `ContextHints.visible_body_identities` proves
   that the retained turn tail or checkpoint restoration carries the exact
   same `path@revision` body in this request. The model may still `fs.read`;
   Runtime must not treat identity as content.

4. **One Model Round = One Execution Snapshot.**
   After BeforeModel revalidate, capture one [`RoundExecutionSnapshot`].
   Prompt, `ContextHints`, and tool-surface policy all read that snapshot.
   Do not clone `ExecutionState` and replay `TurnFrame` per consumer.
   Durable `TaskRecord.resume` becomes authoritative only when the
   `RuntimeCommitBarrier(Turn)` batch succeeds; `TurnCompleted` is lifecycle
   audit and a marker-free legacy fallback only. Cancel / fail / stale drops
   the ephemeral turn projection.

5. **Evidence storage ≠ task-frontier advance ≠ blocker resolution.**
   Reading a new file, learning a status, or seeing a new error can all add
   real evidence, yet may move neither the current directive nor its blocker.
   Convergence is therefore layered: the Evidence Frontier answers “did the
   agent gain a task-relevant current fact” (metrics, stall advisory, evidence
   working set); once a directive already has an exact Fresh task root, novel
   unrooted observations stay stored but do not clear convergence debt.
   Directives without an exact root retain broad exploration. The Obligation
   Ledger answers
   "has this known blocker's own precondition changed". Unrelated
   progress must never clear an obligation.

6. **Evidence stored ≠ evidence still valid.**
   A row in the evidence table is a claim with a validity binding
   (world revision / resource digest / turn), not a durable truth. One
   shared `evidence_is_current` predicate governs both projection and
   sweeping; restore may not assume a checkpoint was written by trusted
   code, so converged state carries bounds and validation like any other
   restored input.

7. **Raw evidence ≠ Runtime authority.**
   Producer-stamped output metadata (path/revision/verification/mutation
   flags/failure class) is model-facing payload. Runtime-trusted facts
   come from operator-builtins, effect receipts, workspace handles and
   the process host — or from nothing. Dynamic capability outputs are
   sanitized at the routing layer and contribute no authority facts
   (CAP-OBS-01). `ToolDispatcher::execution_attribution` is now the bounded
   pre-dispatch channel for purpose, resource identities and verification
   reuse policy; Runtime separately joins those identities with current task
   roots. Unattributed capabilities and generic shell/process fail closed.

8. **PreconditionChanged ≠ ObligationResolved.**
   A blocker obligation is a lineage: stable scope identity, per-epoch
   precondition fingerprint, attempts in epoch, total attempts. World
   movement (a build landing, PATH changing) advances the epoch and
   gives the model room to retry once more; it never clears the debt.
   Only blocker-specific proof resolves an obligation — for
   ExecutableResolution, a successful launch carrying the same scope
   key *and* fingerprint. An EditTarget row is narrower: it records a failed
   editing plan, not an authoritative user requirement. A newer digest still
   resolves it directly; a later successful verifier may also supersede it,
   but only when verification authority came from trusted pre-dispatch
   attribution. Producer metadata, an ordinary command success and unrelated
   read evidence cannot use this route. This prevents a stale optional edit
   from forcing a needless mutation after the current workspace has already
   passed its trusted verifier, while executable/resource blockers remain
   hard completion debt.

9. **CachedBytesPresent ≠ BodyCurrentlyTrusted.**
   Unknown-footprint mutations suspend cached protocol bodies (bytes
   retained, eligibility frozen) instead of deleting them. Eligibility
   returns only when BeforeModel revalidation proves the identical
   path@digest Fresh again; a changed identity can never pass the gate.
   Known-footprint mutations still physically drop their touched paths.

10. **ContextApplied ≠ RuntimeCommitted.**
    User-input ingest, trigger maintenance and their audit rows form one
    Runtime-owned turn-start transaction. Checkpoint maintenance is scheduled
    and committed by the same Runtime authority; Core cannot become a second
    scheduler. If an in-process or sidecar operation may have applied but its
    reply/event commit is lost, Runtime must restore the prior Context plane or
    enter a durable recovery fence before accepting another mutation. The
    turn-start transaction, rollback fencing and scratch-state restore
    validation are repaired (`RUNTIME-CONTEXT-COMMIT-01`, `9ba85d3`/
    `f42a898`/`f622cf3`); the M10 fault-gate re-audit was recorded 2026-09-03
    on `e357bed` (record in [`AUDIT_TODO.md`](AUDIT_TODO.md)).

There is no planner. The LLM still chooses actions. Runtime only
maintains what the world can currently prove.

## Ownership

```text
Task authority            → Runtime / TaskAnchor
Operational state         → ExecutionState
Historical selected       → ContextEngine
Exact old evidence        → Catalog / Search / Fetch
Body residency            → GC
Prompt                    → Runtime assembler
```

Prompt framing is `TASK ORIGIN` (historical `original_goal`),
`PERSISTENT TASK STATE` (constraints / acceptance / plan / open loops),
and `CURRENT DIRECTIVE` (this user turn). Temporal wording on the origin
is not a perpetual instruction. A new user turn replaces TurnIntent; it
does not rewrite TaskSpec, bump `anchor_revision`, or wipe the
verification ledger.

## Phases

```text
World Facts (path@rev / errors)
  → Freshness Engine (Fresh / NeedsRevalidation / Missing)
  → Obligation Ledger (verify / failure / unresolved evidence)
  → Round Projection (due_now / foreground refs / missing evidence)
       → Prompt and Tool roles → LLM
```

### ResourceFact

Bounded `path` + SHA-256 digest + `ResourceFreshness` + turn + diagnostic
`provenance` (`Read` / `MutationResult` / `MutationRefusal` /
`Verification`). Cap 32. Stamped from trusted `ResourceTouch`
(`metadata.path` and `metadata.files[]`). Successful `fs.write` /
`edit.replace` / `edit.patch` heat from those touches. A stamped
`shell.exec` path is identity, not a new file body.

**MOD-OBS-01 — a refused mutation is still an observation.** Effect,
observation, and attention are separate truths. A deterministic edit
refusal (`stale_revision` / `no_exact_match` / `ambiguous_match`) read
the target to refuse it, so its trusted `path`+`revision` stamp upserts
a Fresh fact with provenance `MutationRefusal` — this resolves
`NeedsRevalidation` without a model-driven re-read and updates the
digest honestly (a real drift marks the source changed). A failed
*read* saw nothing and stays out of the fact table. Attention is
unchanged: failed outputs never heat the working set.

**Commit-time content conflict.** Existing edit targets are leased by
canonical path key before one bounded transaction snapshot is taken; batch
keys are sorted, and every prepared child retains the shared lease group
through final composite settlement. Same-`Workspace` writers therefore
queue and re-snapshot the settled winner while unrelated paths remain
parallel. A prepared mutation re-checks the target immediately before
replace. Drift from an external writer already visible when that check begins
settles as definite `NotApplied` with `stale_revision`; it is not a durability
failure and does not require the recovery fence. Hash then rename is still
not an atomic CAS against another process or independently opened workspace
authority. Runtime drops the prepared output's proposed
`revision` / `files[]` metadata from every result other than fully durable
`Applied`, retains only bounded `attempted_paths`, and attaches the trusted
failure class where non-application is definite. Because a receipt does not
carry an intervening writer's body/revision or the exact subset of a partial
composite, Runtime does not manufacture Fresh resource facts from it.

### Freshness

`may_mutate_workspace` is the authority fence. Knowledge uses
`MutationFootprint` (`None` / `Known(touches)` / `Unknown`).

- Known touches upsert Fresh facts.
- A deterministic refusal (`ToolFailureClass::nothing_executed()`) is
  `NotApplied`: footprint `None`, no `workspace_revision` bump, no fact
  staled (MOD-OBS-01). Process/timeout/cancellation/io failures keep
  the conservative `Unknown` bump.
- Unknown marks known facts NeedsRevalidation and may set
  `unknown_pending` on the obligation. It must not `checked_files.clear()`.
- BeforeModel revalidates up to 8 pending facts through
  `ResourceVersionOracle` (hash only; no body in the prompt; no extra
  model round). Exact bodies about to spill from the checkpoint consume
  that existing quota first, followed by verification coverage, directive
  mentions, and recency; the quota does not grow.
- TaskProgress `Checked` consumes only **Fresh** identities. Body omission
  additionally requires exact same-request body presence; Fresh identity
  alone is insufficient.

**Resolved — `process.session` mutation bound.** `process.session`
is now natively `may_mutate_workspace: true` on every action
(`start`/`poll`/`stop`). Its handler stamps the bound through the native
`_execution_facts` channel and the legacy name-table fallback now also
resolves the name to true, so every appearance produces the same
conservative `Unknown` footprint as `shell.exec` / `process.run` when
no path is stamped. A session child that writes workspace files therefore
correctly stales known facts, bumps `workspace_revision`, suspends the
protocol body cache and stales verification; durable edit correctness
remains downstream via `base_revision` mismatch. The alternative of
keeping the tool read-only would be fail-open for its arbitrary-argv
capability, and minting touches from output text or receipts was
rejected (producer text cannot mint trusted facts; non-transactional
effect receipts journal only spawn identity). The cost is revalidation
after every poll, including read-only dev-server sessions — the same
price `shell.exec` already pays for the same authority class and is
accepted as the single-trust-family rule.

### Typed model and Runtime failure outcomes

Failures crossing the model/Runtime boundary carry
`RuntimeFailureClass` instead of requiring an observer to parse display text:
`ProviderTransport`, `ModelOutputLimit`, `Model`, `InputBudget`,
`RoundBudget`, or `Runtime`. `OperationOutcome::Failed` stores the class,
retryability and bounded message, and Runtime emits the same typed
`RuntimeEvent::Failure`. Provider backoff also emits
`RuntimeEvent::ModelRetrying` with attempt and delay so a bounded harness can
distinguish active retry progress from a stalled run without extending prompt
history.

Classification is semantic. A transport/connectivity failure may make an
evaluation cell NOT_RUN; a terminal `response.incomplete` with reason
`max_output_tokens` is `ModelOutputLimit` and remains an executed cell
failure. Model/provider telemetry is execution evidence only: it does not
enter Context authority, alter GC, or authorize provider-specific Runtime
policy.

### Verification

Persistent facts: obligation (`cause`, `coverage`,
`required_for_completion`) and evidence (`result`, `anchor_revision`,
`workspace_revision`, optional `evidence_ref`).

`validity()` is Current / Pending / Stale / Failed / NotRun. After an
Unknown mutation, `Coverage::Resources` may recover Current when every
covered path revalidates identity-unchanged; `Workspace` and
`Unspecified` cannot.

NeedVerify prefers a declared `Verify` role, else catalog discovery, else
`EscapeHatch`. `InspectDiff` is not a verifier. Runtime does not encode
that cargo uses `shell.exec`. When the trusted composition root discovers or
installs at least one bounded project recipe, the builtin surface declares
`verify.run { recipe_id }`; argv/cwd/env are absent from model arguments and
come from the same immutable recipe set that builds Core's `HostEffectBinding`.
Do not add `verify.run(command)` or parse a shell string into verification.
Natural-language verify is a frozen four-needle hint, not a dictionary.

Completion consumes the obligation when `required_for_completion` is
true (default false: do not force a test run on every task).

### RoundExecutionSnapshot

Fields: `progress`, `foreground_resources`, `verification`, `needs`.
`RoundNeeds` fact-gaps are `VerificationDue`, `UnresolvedFailure`,
`EvidenceNeeded`, and `OpenLoopNeedsEvidence`. Runtime PreferSurfaces
`context.manage` for evidence gaps. It does not PreferSurface
Read / Search / Mutate as an action plan. `NeedMutate` is not inferred
from a nonempty instruction.

Each user turn seeds ephemeral `ActiveTurn.execution` from
`TaskRecord.resume`. Persistable tool results `observe_tool` immediately.
Durable resume waits for the turn barrier.

### Foreground evidence

When CURRENT DIRECTIVE exactly names an ExecutionState-known path
(path-token match), Runtime fills `ContextHints.foreground_resources`
(max 2). The engine may copy the latest matching body into
`MaterializedContext.foreground` for this request only: Warm stays Warm,
Stored is not Admitted. Engine packing rules are in
[`CONTEXT_LIFECYCLE.md`](CONTEXT_LIFECYCLE.md).

### Progress / stall detection (MOD-PROG-01)

Every persistable tool result gets one deterministic classification in
`observe_tool`: `Meaningful` (world changed) > `Evidence` (new/updated
fact or verification evidence; a repeated identical verification row is
not evidence) > `Control` (a failure row cleared) > `None`. There is no
planner — the runtime only states what the world can prove changed.

A consecutive `None` counter per operation signature
(tool + target + failure class) resets on any progress or signature
change. At 3 consecutive no-progress rounds, `TaskProgressView`
carries a bounded `EXECUTION STALL` advisory line (rendered under the
TASK PROGRESS header, never trimmed away). It is advice, not an
execution block: the model still chooses.

**Deterministic duplicate refusal.** An identical retry of a refused
`edit.replace` / `edit.patch` — same argument digest, and every refusal
target `path@digest` still Fresh and unchanged — is provably
deterministic. The actor refuses it before admission with failure class
`duplicate_no_progress` (`nothing_executed`, counts toward the stall).
The attempt ledger is turn-scoped (`ActiveTurn`, cap 8): a new user
directive may legitimately ask for the same edit, and facts not Fresh
fail open to dispatch. Process/shell tools are never deduplicated —
time and environment make them non-deterministic.

**Coherence vs convergence.** The guarantees above are coherence: the
runtime states what the world can prove and never blocks on guesses.
They do not by themselves establish that the *task* moved forward.
The convergence extension below landed 2026-08-23; it stays advisory
only and never becomes a planner.

### Execution Evidence Frontier (CONV-01, landed)

Every persistable tool observation is classified into one deterministic
[`FrontierDelta`]: `ObservedWorldChange` (Known footprint applied),
`WorldInvalidatedUnknown` (Unknown footprint — knowledge may be stale,
but this is **not** progress), `EvidenceAdvanced`, `EvidenceReconfirmed`,
`ObligationResolved`, `RedundantEvidence`, `NoProgress`.
`EvidenceReconfirmed` means the same argument + semantic outcome became
current again after invalidation; it is observable but is not new knowledge.
Only `ObservedWorldChange`, task-relevant `EvidenceAdvanced`, and
`ObligationResolved`
clear the stall signature, the failure cluster, and
`actions_since_frontier_advance`; a redundant re-read cannot launder an
active failure cluster. Successful read-only observations
(`git.status`/`git.diff` keyed by tool at `WorkspaceRevision(n)`;
path-carrying reads keyed `tool:path` at `Resource{path@digest}`) enter
a bounded evidence table (≤16 rows, newest-first) with bounded
`FileBodyWindow` coverage for disjoint reads of one resource version.
Invalidated rows remain
non-current in that same bounded table only as semantic fingerprints and
never project into TaskProgress; a matching result can therefore repair
currentness without being counted as `EvidenceAdvanced`. Each round emits
one bounded
`ExecutionFrontier` event; eval aggregates `frontier_advances`,
`redundant_evidence_calls`, `reconfirmed_evidence_calls`,
`frontier_no_advance_peak`,
`evidence_invalidations` from the event stream alone. After 5
non-advance actions the TASK PROGRESS view renders a soft advisory:
"EXECUTION FRONTIER UNCHANGED …". The warning remains in the current model
projection until a provable frontier advance resets the state; it is not
consumed as a one-shot notification. TASK PROGRESS carries typed fields
only (identities / enums / digests / counts); raw bodies stay in the
user-role layer or artifacts.

Each BeforeModel snapshot also projects the actor's configured decision budget
(current round, maximum and remaining decisions). For budgets greater than one,
the last decision reserves a text-only response inside that same budget, with
`DecisionBudgetFinalization` in the surface audit. It reports verified results
and unfinished work; it does not dispatch effects, close the durable task or
mint acceptance. One-decision probes retain their original execution semantics.
If a model disregards the empty surface, existing surface enforcement and the
hard round limit still apply. Cancellation, provider failure and recovery fencing
can still end a run before an answer is available.

Task relevance is derived from the same trusted host attribution plus Runtime
task authority used by execution-policy checks. On a new directive,
`path_exactly_in_directive` intersected with Fresh checked resources activates
the targeted mode; a later successful rooted observation can activate it too.
New unrooted evidence is still recorded with its exact validity binding, but
is classified `NoProgress` for the advisory frontier. No call is refused, no
search budget is reduced, and no free-text plan chooses the next action.

### Outcome shadow and optional-surface attribution (CONV-OBS-02, measurement landed)

The Evidence Frontier above answers whether Runtime learned a new current
fact. It does **not** answer whether the task result moved. A different path,
search argument, Git view, or directory listing can be honest new evidence
while leaving every task obligation unchanged. Therefore the evidence clock
must remain intact for coherence, but it must not be used alone to justify
optional capability residency or a convergence claim.

`agent-eval` now derives a second, decision-free shadow from existing bounded
events. It reports three orthogonal facts for `ToolFinished` results:

- successful Known mutation results and host-stamped typed verification
  results (outcome advances; the two labels may overlap but one result advances
  once);
- Unknown-footprint invalidations (a typed verification can also be Unknown);
- evidence/control results without either outcome or Unknown invalidation.

`TaskCompleted` is also an outcome advance. The aggregator resets its
per-directive streak on applied `UserMessageAccepted`, counts every
`ToolFinished` including `TransientNoPersist`, and reports
`max_results_without_outcome_advance`. This deliberately does not add a second
Runtime planner, a TaskProgress row, a Context item, or transcript history.

The same aggregator joins `ToolSurfacePlanned.selected` provenance to the
following requests and reports catalog-loaded optional exposure, schema tokens,
requested calls, unused rows, rounds without a request, and report truncation.
The names say `reported`: selected rows are event-bounded, so an old or
truncated report never pretends to be a complete surface.

The retained long-flow reaggregation is causal support, not a tuning sample:
C/A had the same eight Known mutation outcomes, but 48/21 evidence-only
results, 9/0 Unknown invalidations, and a maximum 18/3-result outcome-free
streak. C exposed 134 optional catalog rows and requested 18; A exposed 28 and
requested two. See the source-bound report under
`crates/agent-eval/evidence/longflow-task-provenance-2026-08-24/`.

### Dynamic execution flow (exact-current PASS slice landed; broader equivalence open)

Do not turn the shadow streak into a hard `N`-call stop or infer necessity by
parsing arbitrary shell commands. A required verification can be Unknown at
the workspace-effect plane, while an irrelevant read can be perfectly new.
The decision layer is therefore host-attributed and purpose-scoped. Its first
two runtime slices landed 2026-08-24; they remain deliberately smaller than
the complete verification/provenance design:

- `ActiveTurn.result_delivery_tools` and `pending_loaded_tools` are orthogonal
  ephemeral source sets, not TTLs. A successful model decision roots every
  exact tool it calls until those results reach the following successful
  decision; reuse renews that result-delivery source. A trusted
  `capability.manage load` receipt instead adds its exact target to the pending
  set until exact use, explicit unload, or directive end. Adjacent explicit
  loads can therefore coexist, while using one consumes only that pending
  member. Both sets are turn-local and enter neither Context nor checkpoints.
- At the first model safe point of a new applied directive, and after every
  successful model decision, Runtime projects exact task requirements, typed
  verification/evidence need, pending explicit loads, active/result-delivery
  calls and the decision's exact calls into dispatcher roots. A non-empty
  decision consumes pending roots only for the exact tools it calls; an empty
  terminal decision releases unused pending members. Loaded optional schemas
  without a source make a `Loaded -> Warm` transition. Warm is off-surface but
  remains in the catalog and exactly reloadable; no permission, effect
  authority or Context state changes.
- Surface entry has an explicit source contract. A host/operator
  `load_tool` is persistent until explicit unload; Runtime task/NeedEvidence
  reloads and model `capability.manage load` use `load_tool_for_lease` and do
  not create a hidden task-global pin. Reconciliation reports host-persistent
  and runtime-root retention separately. A runtime lease reload cannot weaken
  an existing host source. Checkpoints carry mechanical residency only:
  restored-only rows remain releasable, while current-run host sources already
  established by composition are unioned with restored residency. None of
  these sources grants invoke authority.
- `ExecutionBatchSettled` accounts every model-requested result batch with
  body-free counters, including transient results, access-only results,
  no-dispatch refusals and exact duplicate reuse. `requested == terminal` and
  zero unexpected terminals are integrity gates. Accepted calls are bounded by
  the provider batch safety cap before they enter the queue/TurnFrame. An
  oversized provider batch executes no member and is terminalized as scalar
  no-dispatch refusal counts, so even the safety refusal cannot disappear from
  accounting. The ledger lives only in `ActiveTurn` and enters neither Context,
  prompt history nor checkpoints.
- `ToolLeasesReconciled` reports exact examined/retained/released totals plus a
  bounded name sample. Retention is partitioned into runtime roots and
  persistent host sources. Eval reports these together with action accounting
  and the following optional-surface exposure. The 32-call provider batch
  limit is only a queue/TurnFrame memory boundary; it is never a target, expiry
  rule or convergence stop. Because lease reconciliation mutates the next
  model surface and batch settlement is an acceptance ledger, failure to append
  either event sets `RecoveryRequired` and prevents another model decision;
  these are fail-closed evidence, not best-effort telemetry.
- `ToolDispatcher::execution_attribution(call)` now records a bounded trusted
  purpose (`Observe/Search/Mutate/Verify/Control/Opaque`), canonical resource
  identities and an explicit verification-reuse policy *before* dispatch.
  Builtins copy only known path fields; arbitrary queries, content and command
  text never enter the channel. Dynamic capability calls default to
  Unattributed even if their manifest declares a Verify role. Shell/process
  remain Opaque and producer output metadata cannot upgrade either one.
- Runtime joins those host identities with current task authority. Exact
  paths in current intent/interpretation, constraints, acceptance criteria,
  plan progress, open loops, checked facts, obligations and mutation
  preconditions are rooted; historical origin text alone is not. An unrooted
  trusted `path_not_found` becomes one of eight revision-bound negative facts,
  not an obligation. Before an equivalent read/search is skipped, the
  Workspace oracle must still return absent and the `Reused` audit event must
  append successfully; otherwise Runtime executes normally. A relevant task
  root promotes the next miss to an obligation, a live external file
  invalidates the row, and every admitted Known/Unknown mutation conservatively
  invalidates all rows. `ExecutionNegativeFact` events and `negative_fact_*`
  eval metrics expose every lifecycle transition without storing a body.
- A reusable verification result can now be minted only by pre-dispatch
  trusted Verify attribution. `TaskScoped` checkpoints exact source-tool and
  argument identity under the current task-anchor revision for later
  PreferSurface, but always dispatches a requested verification.
  `ExactCurrentWorld` additionally requires a non-empty host identity digest
  over the recipe revision plus every relevant execution-profile, policy and
  environment input not already in canonical call arguments. Only the SHA-256
  digest crosses the attribution/event/checkpoint boundary; raw environment
  material does not. Runtime recomputes this trusted attribution after the
  verifier settles; pre/post mismatch keeps the result as TaskScoped evidence
  and cannot mint an exact receipt for a mixed external world.
  Runtime stores that provenance on the existing bounded `VerificationFact`;
  it does not add a task table, Context item or transcript row.
- A PASS is reusable only for the same task state, anchor revision, user-
  directive revision, workspace revision, exact tool, Runtime
  `ArgumentDigest`, and host verification-identity digest, while derived validity is
  still Current. The directive revision makes a later user request a genuine
  rerun boundary; any admitted workspace mutation, anchor/argument/host-
  identity change or failed/stale obligation falls through to real dispatch.
  Before a skip, `ExecutionVerificationPass::Reused` must append successfully;
  otherwise the verifier runs. The model receives a truthful terminal result
  with `executed=false`, and `ExecutionBatchSettled.reused` plus
  `verification_pass_*` metrics account for the avoided dispatch. Receipt
  lifetime is identity-driven, not round/time TTL.
- The production `verify.run` entry point now consumes only a bounded
  host-registered `recipe_id`. Project discovery is bounded (recipe count,
  directory entries and manifest bytes), and the recipe table is wired once
  into both `BuiltinToolDispatcher` and `HostToolPolicyRegistry`; an unknown id
  resolves to empty process authority and fails before spawn. General
  Cargo/Go/npm/Yarn/pnpm/pytest/CTest runners are typed `TaskScoped`
  verification because their test bodies can have arbitrary side effects.
  A manifest-free standalone Rust `rustc --test <file> -o
  .focus-agent/...` compile recipe is the first automatically discovered
  `ExactCurrentWorld` verifier: output stays under ignored runtime state. Its
  identity hashes recipe revision, platform/architecture, the resolved
  executable, a bounded complete inherited environment, and the complete
  bounded workspace file set excluding `.git` and `.focus-agent`. The broader
  snapshot is required because `rustc` may load sibling `mod` files not named
  in argv. Links/reparse escapes, special files, `include*`/`#[path]`,
  unreadable entries or count/byte overflow downgrade to `TaskScoped` rather
  than truncating a validity claim. A pre/post identity mismatch is stamped on
  the terminal output and also downgrades. The schema is present/required only
  when at least one recipe exists. Generic shell/process remain Opaque and
  producer metadata cannot opt in.

The remaining decision layer stays host-attributed and purpose-scoped:

1. Extend the landed exact-current identity with obligation revision and
   broader coverage-complete relevant-input identities where workspace-wide
   revision plus the recipe's explicit inputs is too conservative. Only a
   host-registered verifier can settle it;
   model/plugin metadata and generic process/shell cannot mint a reusable PASS.
2. Join identical in-flight leases and add host-declared equivalent (not just
   exact) PASS reuse. Exact completed PASS reuse is landed; any relevant
   input/environment change already opens a new identity and dispatches.
   If complete coverage cannot be proven within the bound, widen it to
   Workspace; never truncate coverage and retain a validity claim.
3. Extend the landed result-delivery and anchor-bound verification sources
   with durable obligation/provenance sources. Core/always-loaded tools and
   explicit `TaskToolRequirement`s are already rooted; unresolved typed obligations
   must keep their exact source tool only after the obligation ledger records
   that trusted association. The model can always search and reload an
   unrooted optional tool.
4. Keep execution accounting orthogonal to Context persistence. Capability
   and context search/inspect/fetch remain transient and body-free, but their
   request/result receipts still count as execution actions.

#### Host-declared equivalence classes (slice 1 landed 2026-08-26; dormant until hosts declare domains)

Open decision items 1–2 get this concrete shape. Equivalence between two
verifiers is always declared by the host that registers the recipes; nothing
infers it from command strings, argv or output text.

- The existing single recipe table (wired once into
  `BuiltinToolDispatcher` and `HostToolPolicyRegistry`) grows three bounded
  fields per entry plus one side table owned by the same composition wiring:
  `coverage_domain: Option<BoundedDomainId>` on every recipe, and
  `VerificationCoverageDomain { domain_id, declaration_revision }` with
  `members: Vec<(recipe_id, recipe_revision)>` declared per domain. The
  model-visible schema stays `verify.run { recipe_id }`; none of this is
  model-authorable. Eligibility is itself model-visible: the `verify.run`
  catalog marks each recipe's identity class (`[task-scoped]` /
  `[exact current-world]`) and its declared coverage domain, and the
  acceptance-criterion view line names the required domain, so the model can
  pick a recipe class that can satisfy the criterion instead of burning calls
  on broad runners that can never mint a receipt.
- A recorded PASS fact keeps its exact tuple exactly as today. The reuse
  predicate widens from "same recipe" to: resolve the requested recipe in the
  current composition; require its domain to equal the recorded fact's
  domain, require the fact's stored `declaration_revision` to equal the
  current one (a meaning bump invalidates all older facts), require both
  recipe revisions to sit in one declared class, and then apply every
  existing ExactCurrentWorld check unchanged. Any miss dispatches for real.
- Class membership is evaluated against the *current* composition, never
  checkpointed tables; checkpoints keep carrying only per-fact revisions, so
  restore needs no new residency rules.
- The appended `ExecutionVerificationPass::Reused` event gains a bounded
  discriminator (`exact` vs `{domain_id, declaration_revision}`); eval splits
  `verification_pass_reused` accordingly. Event-append failure keeps fencing
  exactly as today.
- Fail-closed surface: unknown recipe/domain, missing class membership,
  revision mismatch or unresolvable composition → dispatch. Required
  deterministic tests before default behavior: same-domain cross-recipe
  reuse; cross-domain never reuses; declaration-revision bump invalidates;
  unknown ids dispatch; restore under a recomposed table; append-failure
  fence.

Obligation-scoped provenance sources (open item 3) follow the same pattern:
extend the lease source sets with an obligation-provenance membership,
retained exactly while the ledger row lives; the association is written only
by the trusted code path that records the obligation, never by producer
metadata. Implementation map from the current code (for the next slice):
there is no source enum — sources are typed `Vec<String>` sets on
`ActiveTurn` (`pending_loaded_tools`, `result_delivery_tools`, both
turn-scoped and never checkpointed). The slice adds a third set populated
when `ExecutionState::record_obligation` accepts a row naming its source
tool, released by the same paths that resolve or invalidate the obligation,
and folded into the `ToolLeasesReconciled` runtime-root partition.
Obligations live in the turn-scoped `ExecutionState`, so the set never
outlives the turn and needs no checkpoint rule beyond the existing ones.
Landed 2026-08-26 as a derived view rather than a stored set:
`ExecutionObligation.source_tool_name` is stamped once by
`record_obligation` from pre-dispatch truth (backfilled never),
`ExecutionState::obligation_source_tools()` derives membership from live
rows — release on resolve/invalidate/bounded-drop is therefore true by
construction — and `tool_lease_roots` folds it into runtime roots filtered
against the catalog.

Slice 1 landed 2026-08-26 end to end with no default behavior change:
`VerificationRecipeProvenance` (recipe id/revision, coverage domain,
declaration revision, class execution-identity digest) rides pre-dispatch
attribution only for exact verifiers; recorded PASS facts carry it;
`current_domain_verification_pass` joins facts to sibling requests on
domain + declaration revision + shared class digest plus every
exact-current world check; the actor asks the dispatcher trait
(`verification_equivalent`, default fail-closed) whether both revisions are
declared members of one class in the current composition; the reuse event
gains a bounded discriminator (`Exact` vs `DomainEquivalent { domain_id }`)
and eval splits `verification_pass_reused_equivalent`. The class identity
hashes platform, architecture, resolved executable, inherited environment
and the requesting recipe's *current* input digests, so any external input
drift since the recorded PASS dispatches for real. No shipped recipe
declares a domain yet, so every request still dispatches; behavior changes
only when a host registers classes through the single recipe-table wiring.

Lease lifetime is never a fixed number of calls, rounds or seconds. A lease is
live exactly while its typed source set is non-empty; source identity changes
open a new epoch. Numeric limits exist only at allocation/wire boundaries
(provider call batch, task requirements, coverage representation and event
samples). Crossing a safety bound refuses or widens conservatively; it never
silently truncates an authority/validity claim. Store only ids, digests, enums,
counters and artifact refs; raw output remains stored once. The landed slices
changes neither ContextEngine policy nor effect authority. The remaining
verification-equivalence/provenance behavior must pass deterministic
already-satisfied, exact/equivalent verification, stale-settlement and restore
tests before it can become a default decision source.

### RetryDomain (CONV-02, landed)

`FailureClass` ("what broke") and failure domain ("which preconditions
does a retry depend on") are separate vocabularies. Hard refusal is only
legal under provable precondition equivalence: the edit duplicate guard
(argument digest + all target identities Fresh), plus
`ExecutableResolution` for process/shell launches — same argument digest
(argv0/cwd/env overrides) with no workspace-revision advance since the
failure; the ledger's precondition is the host-trusted
`resolution_fingerprint` (cwd listing + PATH + env), so a rebuilt binary
changes the precondition while an unrelated source edit does not.
Timeout, exit codes, cancellations stay `NonDeterministic` and
are never refused hard; cross-name guessing loops are suppressed by the
soft convergence debt above. There is deliberately **no K-strikes name
ban**: the cwd listing is bounded, PATH/extensions/later builds can
change any conclusion.

### Protocol body cache (PROTO-EVID-01/02/03, landed)

A per-turn LRU (≤4 entries, ≤16 KiB each, ≤32 KiB total, `ActiveTurn` lifetime) keeps
recently observed file bodies from successful `fs.read` results only —
an edit echo is a patch echo, not the exact body, and never enters the
cache. A Known mutation physically drops its touched paths; an Unknown
mutation **suspends** every entry — bytes retained, eligibility frozen
(CachedBytesPresent ≠ BodyCurrentlyTrusted) — and BeforeModel
revalidation proving the identical path@digest Fresh revives it.
During assembly selection is checkpoint-demand driven: Runtime compares the
bounded full `ActiveTurn` with the retained six-exchange tail and selects at
most four exact spilled `fs.read` bodies (≤16 KiB each, ≤32 KiB total).
Selection streams newest reads first; freshness, range coverage and byte
admission precede the output cap. Rejected candidates and duplicate reads
consume no output slots. The source scan is bounded by the existing open-turn
frame, while the selected set remains fixed-size. The full frame is
already the open-turn audit backing, so an older demanded body remains
available even when a latest-read LRU retained newer rows still in the tail.
A body is re-injected
as a **user-role context-frame message** (never the Focus frame, which
renders as System policy — PROMPT-AUTH-01) only when the turn checkpoint
actually truncated that read, the TASK PROGRESS fact is still Fresh, and
the digest is identical. Cache rows never enter the context engine, are
never admitted, and never persist. `eligible` is a bounded sample (up to 16
distinct windows) of fresh checkpoint demand, not all cache rows, so
tail-resident rows do not inflate misses. This diagnostic sample does not
truncate the selection scan.
Every assembly emits one bounded `ProtocolBodyCacheStats` event
(eligible / hit / miss / invalidated /
suspended / oversize / restored_body_tokens), so hit-rate claims are
verifiable from the event stream alone.

### ProgramResolver + Obligation Ledger (TOOL-PROC-01 / CONV-03, landed)

The frontier's global counters cannot see blocker debt: interleaved
unrelated advances keep `frontier_no_advance_peak` under threshold while
a guessing loop burns rounds. The ledger is per-lineage: a failed output
whose failure domain is typed (`ExecutableResolution`, `EditTarget`,
`ResourcePath`, `ProjectMarker`) opens an `ExecutionObligation` with a
stable scope identity and a per-epoch precondition fingerprint. For
process launches the host-owned resolver defines resolution explicitly —
absolute paths as-is; separator-relative forms join the call cwd; bare
names search the cwd first, then effective PATH (PATHEXT-aware on
Windows) — and stamps both the stable scope digest and the epoch
fingerprint (bounded cwd state + effective PATH + canonically sorted env
overrides) into success *and* failure metadata: preflight, RetryDomain and
spawn share one interpretation. The scope binds normalized argv0 and the
ordered candidate family, so `foo` failure cannot be cleared by `bar`
success. Source edits do not move the epoch; installing/building the target
may change the fingerprint while preserving the lineage.
Rules: unrelated progress never resolves an obligation; world movement
advances the epoch (**PreconditionChanged ≠ ObligationResolved**) and
keeps total attempts; resolution requires blocker-specific proof — a
real launch success from the same candidate-family scope, or the target
identity proofs for the other domains; `NonDeterministic` failures remain
failed-command facts but open no deterministic obligation. Obligations and
failed commands each retain an independent 32-row exact hot set. Excess
identities increment a checkpointed, body-free overflow sentinel and emit an
`Overflowed` transition; ordinary directives and continuations never clear
opaque debt, and `CompletionReadiness` counts exact plus omitted rows. This is
correctly fail-closed but deliberately conservative: a future durable exact
spill index may make repaired overflow auto-resolvable without increasing the
prompt/checkpoint hot set. Until then only a new task boundary or explicit
operator closure can leave it behind. TASK PROGRESS renders at most two bounded UNRESOLVED BLOCKER
lines beside the global advisory, and every ledger transition is
event-visible (`ExecutionObligation`). Two identities are intentionally kept
separate. Runtime's `ArgumentDigest` binds the exact submitted JSON for
authority, approval and audit. Builtin `process.run` and `shell.exec` also carry
a host-trusted `outcome_equivalence_key` for failure reconciliation after
semantic defaults are applied. Process identity binds exact argv, effective cwd
and sorted explicit environment; shell identity binds exact command plus the
host dialect/version. Timeout and omitted/default spelling do not manufacture a
different operation. Both observations must carry the same valid host key;
producer metadata cannot mint one, and an absent/invalid key falls back
conservatively to exact `ArgumentDigest` matching.

Pre-dispatch attempt incidents are not task obligations. A call rejected
against the immutable round surface is typed `SurfaceUnavailable`; it remains
visible in `ToolFinished` and wire-quality metrics, but its result is
`TransientNoPersist`. It enters neither Context, `failed_commands`, obligations
nor completion readiness because no approval, dispatch or effect occurred.
Actual process/verification failure, ambiguous settlement and rooted typed
precondition debt retain the conservative rules above. Provider wire spelling
cannot change this classification.

A post-dispatch speculative path miss is the other narrow non-debt case. It is
admitted only when trusted pre-dispatch attribution says `Observe` or `Search`,
the failed output is typed `PathNotFound`, its normalized path exactly matches
the host-attributed target, and Runtime finds that target absent from the
current task roots. The output remains in the turn frame and becomes a bounded,
revision-bound negative fact; it simply does not enter `failed_commands` or the
obligation ledger. Any workspace mutation invalidates that fact. A rooted
target, an unattributed/mismatched target, or any other failure class stays
fail-closed as completion debt. Negative-fact admission and failed-command
disposition use the same predicate so the two projections cannot diverge.

### Unified completion readiness and settlement observation

Completion convergence is derived state, never a round counter or automatic
stop policy. `ExecutionState::settlement()` remains the cheap execution-local
four-state observation and is not checkpointed. The authoritative whole-task
decision is the pure Runtime-owned `derive_completion_readiness` join, used by
settlement labeling, model proposal admission, opportunity eligibility and the
terminal commit recheck. There is no second completion predicate.

The join keeps two bases orthogonal:

- `TaskStateBasis = (task_id, anchor.revision)` proves the task/execution CAS
  views are synchronized;
- `VerificationBasis = (task_id, anchor.verification_revision,
  directive_revision, workspace_revision)` proves the PASS and receipts are
  current. Progress-only anchor CAS updates the first basis without staling
  the second.

`CompletionReadiness` returns bounded typed blockers and separates
`task_state_current`, `verified_ready`, and `commit_safe`. Model settlement and
`task.complete` require all three. `CompletionIntent::ExplicitOperator` may
override semantic blockers only; it cannot bypass a stale task basis,
in-flight/cancel cleanup, unresolved effect transaction, or recovery fence,
and its immutable completion record is marked `OperatorOverride` with the
bounded unmet reasons. A normal assistant final still closes only the turn.

`TaskAnchor.open_loops` is authoritative unfinished work and blocks completion.
`TaskAnchor.next_action` is replaceable model guidance only: it is neither task
authority nor evidence and does not participate in readiness. Otherwise the
model can write “complete the task” as its next action and make completion
self-blocking.

A refused model completion derives a bounded `completion-repair.v2` stage from
that exact readiness result and persists a Runtime-owned semantic repair
episode. The safety basis still records task, verification, directive and
workspace revisions, but anchor/workspace churn and rewritten prose do not
reset liveness within the same directive and verification authority. The
episode fingerprints typed blockers and keeps the best lexicographic potential
(`operator/safety -> task progress -> execution debt -> proof`); only a strict
decrease is progress. Each projected stage names one resolver and its typed
postcondition: `operator_required`, task-progress repair, execution debt, proof
refresh, or completion retry. Proof refresh resolves an exact recipe directly
from the current trusted host declaration and cross-checks dispatcher
attribution, so cold start does not depend on a prior `VerificationFact`.
Installing the host recipe table enables this read-only route lookup even when
automatic proof execution is off. If automatic execution is enabled, a failed
exact recipe is recorded on its directive/workspace/host-identity basis and is
not executed again until that basis changes.

Repeated unchanged blockers, including A -> B -> A cycles without a better
potential, enter `repair_stalled`. The following model decision has an audited
text-only tool surface. A provider-emitted tool call is refused without
dispatch and cannot start another repair loop; the ordinary final ends only the
turn and leaves the durable task active. A new user directive clears the
episode, while continuation and checkpoint/restore preserve it. This is a
semantic liveness fail-safe, not a raw round cap, prompt trick, automatic debt
clear or automatic task completion. Stored plan/prose is diagnostic only;
Runtime always re-renders from current typed readiness.

Task completion authority is explicit. `OperatorClosureOnly` is the default
when no host/user criteria exist, so autonomous model closure fails closed.
`EvidenceRequired` criteria pair bounded public descriptions with host-declared
coverage domains. Runtime mints criterion-addressed receipts only after an
observed trusted PASS; each receipt binds task, verification/criterion,
directive, workspace, host domain declaration revision/source digest and exact
verification identity. Runtime reprojects the bounded current host declaration
table at readiness and requires the criterion, receipt and verification fact to
match it. A failed verifier, unrelated/currently replaced domain, legacy string
criterion, or pre-dispatch attribution mints nothing. Receipt CAS advances task
state but not the verification basis; `task.manage` cannot author completion or
declaration authority. The deterministic verify-route gate
  (evidence under `crates/agent-eval/evidence/verify-route/`) covers routing:
  a task-scoped PASS never mints, the first exact PASS satisfies and identical
  repeats reuse it, and an unrelated failed command survives the exact PASS and
  keeps completion refused. The integration and restore/recomposition matrix is
  locally green; promotion still waits for the recorded-source and CI gates.

Runtime projects native verification results by recipe. A new result updates
the evidence for that recipe on the current directive and workspace basis.
An acceptance criterion resolves its own exact receipt and fails when the
current required domain has conflicting evidence. A settled read-only failure
in a different host-declared domain remains available as an observation after
the required criteria have current receipts. An unbound recipe result remains
evidence for the model to compare with the current request. The latest tool
invocation is displayed independently of criterion coverage.

`InputKind::TaskContinuation` rebuilds a turn from the stored directive and
resume state without calling `on_user_turn`; a real new dialogue alone advances
`directive_revision`. Every continuation re-materializes required Context
before a model proposal can rely on readiness. Required materialization misses
join `verified_ready`; optional misses do not.

The bounded settlement prompt line is controlled independently from the rest
of TaskProgress and remains product-default off. Causal diagnostics compare a
same-state baseline/treatment `ModelInput`, remove exactly that one declared
line, and reject any message or `ToolSpec` difference. Both experimental arms
must pack against the same treatment-sized envelope; this conservative packing
and the double assembly/hash belong only to the explicit diagnostic path, not
the ordinary product hot path. A required miss discovered during final packing
revokes the line from the request actually sent. Live episodes close on reopen,
task completion, ordinary final, new-user boundary, continuation boundary or
trace end and are joined by explicit bounded pair identity rather than
`TaskId`. Because the actor emits the turn barrier before its optional terminal
task transaction, episode parsing holds that turn terminal pending and upgrades
it only after the matching task-completion barrier. Provider/runtime/cell
failures remain separately typed outcomes, not invented episode terminals.

The retained 2026-08-29 report keeps its mechanical FAIL but is not a causal
settlement verdict: that harness changed all TaskProgress and checked-file GC
projection. The corrected gate remains fail-closed until off/on arms fork from
the same pre-exposure durable Runtime checkpoint and workspace snapshot; exact
runtime IDs must not be alpha-normalized away. Detailed route:
[`LONG_TASK_EVALUATION.md`](LONG_TASK_EVALUATION.md).

### Protocol working set (turn checkpointing)

The current turn is itself a working set. The wire view of `TurnFrame`
keeps only the last `TURN_FRAME_KEEP_EXCHANGES` (6) completed tool
exchanges; older ones compact to a bounded deterministic
`TURN CHECKPOINT` note injected right after the user directive. The note
contains the compacted count plus at most six distinct recent receipts from
the compacted prefix. A receipt is only `tool name + ok/failed + bounded short
summary` (96 characters maximum). Only `PersistObservation` results qualify;
tool arguments, raw/model content, artifacts, and transient context retrieval
never enter it. Producer output is normalized to one line and rendering
re-applies both row/count bounds to old or deserialized inputs.

Whole call+result groups are dropped so the wire protocol keeps every tool
call paired with its result; the trailing (possibly in-flight) region is
always retained. The runtime's full frame is never mutated — audit,
`ToolFinished` events, and turn-end persistence still see every step.
`ModelInput.turn_checkpoint` records the count and ephemeral receipt index;
`ModelStarted.turn_checkpoint` durably records only compacted/receipt counts,
and token accounting (`PromptLayerCosts.turn_frame_tokens`) measures the wire
view. Old traces/checkpoints default the new fields to empty/zero.

No LLM summary is involved. Receipts prevent checkpointing from erasing which
checks or failures already occurred, but explicitly do **not** assert
currentness: current operational facts still come only from typed
TaskProgress / Execution Frontier evidence, and exact bodies still come from
the retained tail, a selected context body, artifact/reference retrieval, or
the current-turn protocol body cache. The journal remains audit backing, not
a model-visible fact source. This is an execution-protocol optimization; it
does not modify ContextEngine materialization, selection, GC, residency,
reactivation, or token budgets.

## ObservationMemo

Unwired: `lookup()` is always a miss. First wired version, when allowed,
is `fs.read` keyed by path + line range + content revision. Never memoize
writes, patches, or shell. Memo cannot replace this algorithm (the model
round has already happened).

## Lifecycle clocks and maintenance scheduling

The runtime keeps exactly four logical clocks, and nothing else may
advance time:

| Clock | Advances on | Used for |
| --- | --- | --- |
| `event_seq` | any real state change | audit / ordering / stamps |
| user turn | a committed user input | Context TTL / semantic aging |
| model round | each inference request | Tool Surface lifecycle |
| `gc_epoch` | each full Context GC pass | residency generations |

Invariants: loading a tool does not make time pass; executing a tool does
not age the user turn; materializing never advances a lifecycle clock;
and a no-op never consumes `event_seq`.

**Tool surface clock (landed).** `BuiltinToolDispatcher` and
`CapabilityRegistry` previously advanced their private tick on load,
execute, *and* every gc() safe point, so `idle_to_warm_ticks = 8`
could elapse within 2–3 real rounds of a tool-heavy trajectory and cool
in-use tools off the surface (measured live: 20 forced
`capability.manage op=load` calls in one 15-turn cell, zero of them
redundant). Now loads/executes only stamp `last_used_tick` with the
current value; the clock advances **only** inside `gc()`, which the
runtime calls once per model round. Idle thresholds are therefore model
rounds, and both halves stay in lockstep because their gc() runs from
the same safe point.

**Exactly-once tool-scope closes (landed).** Round prep used to rescan
every historical `TurnFrameStep::ToolResult` each round — O(R²), with a
lock/acall per id even when already closed, and
`ContextEngine::close_scope` bumped `event_seq` for those no-ops.
`ActiveTurn.pending_scope_closes` now enqueues each scope once when its
result settles; round boundaries drain it; cancellation drains it plus
the in-flight op's scope. The engine bumps `event_seq` only when a close
actually produced transitions.

**Maintenance debt gate (landed).** `BeforeModel` used to run the full
minor scan every round (77x/cell measured) even with zero pending state
changes. The engine now stamps `last_maintained_seq` when a pass
completes; a `BeforeModel` trigger at an unchanged sequence returns a
default report — no scan, no `event_seq` bump, so idle rounds stop
consuming sequence space. Lifecycle-closure triggers always run: they
carry semantics beyond dirty work. Bounded dirty batches instead of full
heap scans stay a later step.

**Reread motive attribution (landed).** The E2E motive axis gained
`protocol-checkpoint-body-missing`: an identity-only frame for a body the
model consumed earlier (read-provenance fact, unchanged digest,
descriptor residency). It splits that population out of
`descriptor-only`/`needs-revalidation` so any protocol evidence body
cache would be sized against measured demand. The tiny current-turn LRU
is implemented only if the motive shows up in live runs.

**Convergence failure clusters (landed).** The per-signature stall
counter cannot see invented-path streaks that vary the spelling every
attempt. `ExecutionState` therefore also aggregates consecutive
same-class failures across different targets over an unchanged world:
at ≥2 distinct targets, `TaskProgressView.stall_warning` carries an
EXECUTION STALL line naming tool and class, built from the recorded
cluster. Mixed failure classes and any progress restart it; the
identical-signature threshold stays 3. Advisory only. Replacing the
full Resident+Warm heap scan in `run_minor` with bounded dirty batches
(`MaintenanceDebt`) remains queued behind idle-round evidence.

## Long-task continuation boundary (durable substrate landed; autonomous segmentation deferred)

The current state model is already sufficient for bounded continuation:
`TaskAnchor` owns goal/constraints/acceptance/plan/open loops, and the existing
`TaskRecord.resume: ExecutionState` owns checked revisions, verification,
failed commands and obligations. Context owns selected evidence; `TurnFrame`
owns only the active execution stack. Do not add a second task table, another
ResumePoint, or a transcript snapshot.

The state-driven safe-point substrate is now present:

1. A safe point exists only after the entire requested tool batch has terminal
   settlement, every prepared effect has committed or rolled back, required
   authority/event records have landed, and no operation is in flight.
2. Meaningful durable changes accrue bounded checkpoint-debt reasons (task
   progress, durable workspace mutation, verification, suspend/pause,
   completion, shutdown). Reasons coalesce; a fixed round count is not a
   semantic trigger.
3. At that boundary Runtime installs the bounded `ExecutionState` into the
   existing task resume and write one atomic full Runtime checkpoint. Raw tool
   bodies remain artifacts and raw transcript history is not serialized.
4. Restore uses the existing authority marker and cross-plane validation. A
   Runtime-owned `continue_active_task` command may then create a fresh
   `ActiveTurn` from the same task id, current directive, TaskAnchor and
   ExecutionState. It does not mint a user instruction or advance the
   directive revision.
5. Explicit pause/suspend/completion/shutdown waits for a durable checkpoint
   acknowledgement. Background failure keeps checkpoint debt visible and
   retryable; it cannot claim that the task is safely resumable.

A safely settled failed model decision is also a continuation boundary. Before
dropping its ActiveTurn, Runtime accrues `FailedTurnYield`, drains older captures,
installs the latest accepted directive/execution state into the existing task
snapshot, and waits for durability before `TurnFailed`. Checkpoint maintenance
parks this failure tail on the existing operation lane. Storage or maintenance
failure fences continuation; unconfirmed effects or cleanup never enter this
safe snapshot path. Successful read-only exploration still accrues no additional
per-read debt. This does not replay a model/tool call or change task completion.

The bounded next action/open-loop update reuses the proposed Runtime-owned
`task.manage` control with TaskAnchor CAS. Its first slice is task-required or
catalog-cold, not globally always visible. It may update autonomous progress
fields but cannot rewrite user constraints. This is an explicit model
proposal, not automatic free-text extraction and not a Runtime planner.

The actor owns a monotonic snapshot sequence, typed coalesced debt, one
single-flight write and an exact durable acknowledgement. Continuation is
admitted only with no debt, no failed/in-flight write and a durable sequence at
least as new as the required sequence. `TaskContinuation` preserves the current
directive epoch. What remains deferred is an automatic `task.yield`/segment
scheduler: long work is not cut at a fixed round, token or checkpoint interval.
The next work is evaluator common-checkpoint forking and representative
development twins, not another ResumePoint or a transcript expansion.

Detailed evaluation and the first one-directive development fixture are in
[`LONG_TASK_EVALUATION.md`](LONG_TASK_EVALUATION.md).

## What not to add

Typed EpisodeOutcome, a smarter reactivation scorer, embeddings, RAG, a
learned router, a new GC generation algorithm, or a third operational
table. Do not retune `active_threshold` / `archive_threshold` /
`gc_max_generation`.

## Evaluation

`add_test` is Tool Surface (`historical_context=0`), not this contract.
Context live `context-mech.v2` (A/C × 3 tasks × 2 repeats = 12 cells) is
in `crates/agent-eval/evidence/context-mech/REPORT.md`. Do not expand to
27 cells or 300×3. Do not use one A/B/C for Tool Surface, Context, and
Effect Runtime. Evidence lives under
`crates/agent-eval/evidence/*/REPORT.md`.
