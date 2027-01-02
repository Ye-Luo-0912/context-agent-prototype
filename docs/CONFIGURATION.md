# Configuration reference

Everything is environment-variable driven and checked at startup: an
invalid value is a visible error naming the variable, never a silent
default. The checked, key-free identity (provider profile digest) is
printed at startup and persisted into every checkpoint. The quickstart
lives in [`INSTALL.md`](../INSTALL.md); this is the full reference.

## Model selection

| Variable | Values | Default | Notes |
| --- | --- | --- | --- |
| `AGENT_DEMO` | `1` / `true` | off | Explicit demo transport; wins over any key. A run without a key and without this flag is a startup error — never a silent mock. |
| `OPENAI_API_KEY` | non-empty string | — | Required unless demo. Never logged, never in digests. |
| `OPENAI_BASE_URL` | URL | `https://api.openai.com/v1` | Blank/empty counts as invalid when set. |
| `OPENAI_MODEL` | model id | `gpt-4o-mini` | Blank/empty counts as invalid when set. |

## Read-only research child

The operator can opt in for a session with `FOCUS_AGENT_RESEARCH_MODE` and
`FOCUS_AGENT_RESEARCH_PATHS`. Set the mode to `sequential` for an isolated
ordered conversation, or `dynamic` for a fresh in-memory Dynamic Context
engine with a complete latest tool exchange and selected older observations.
Unset the mode and dispatch settings to disable this investigation.

Set the paths to a JSON array of 1–32 distinct workspace-relative text files,
for example `["src/main.rs","src/pricing.rs","src/shipping.rs"]`. Use exact
relative names of up to 180 bytes each. The child's only tool reads bounded
pages from those files. All three settings also work in a session profile's
`environment` object.

| `FOCUS_AGENT_RESEARCH_DISPATCH` | Behavior when a research mode is enabled |
| --- | --- |
| `automatic` or omitted | The child starts with the turn's request and the configured list before the first parent decision. |
| `model` | The parent goes first. It can skip research or call `research.request` alone once per turn, including after its own reads. |

In `model` mode the parent can receive a user-role `research_scope` listing
the available files. The tool accepts `question` (1–400 characters), `paths`
(1–8 distinct members of the list) and optional `max_decisions` (normally
2–5, default 5). Only [targeted collection](#evaluating-guides-and-delegating-checks)
can use a single decision. The child receives the question, chosen paths
and any review objective the parent provides. The parent
transcript is never copied wholesale. A parent can quote information in the
question. Each child read still needs Core authorization.

Custom Rust compositions need both `ResearchConfig::with_model_dispatch(true)`
and a dispatcher that provides `research.request`. For built-in tools, use
`BuiltinToolDispatcher::with_research_request()`. Normal operator sessions
configure both from the settings above. Exhaustive matches on
`RuntimeDirective` must handle `RequestResearch`.

An accepted request is pending until the shared budget check. If there is
an explicit cumulative ledger, the actor checks current usage and prices
the packed parent with handoff headroom before spending on the child.
The child sees its remaining decisions. When no report is available,
`research_status` can explain the stop if the message fits.

Runtime runs at most five child decisions and leaves a decision for the
parent. The child and parent draw from the same task allowance and deadline.
The parent can receive advisory findings throughout the same turn. Runtime
checks source digests before each presentation. Under input pressure the
parent may receive just the read coverage, or no handoff. A child that hits
its decision limit can share verified reads. For an output limit this also
requires settled usage for the exact dispatch. A partial report contains
no child conclusion.

With a checkpoint store, an accepted handoff can survive a same-task
continuation. Runtime checks task identity, instruction digest, directive
revision, mode and allowed paths. It asks Core to authorize the reads
again and checks their source versions before reuse. Model-selected
handoffs also bind the subquestion, selection and operator scope. A new
user request starts a fresh decision even when its wording is identical.
In model mode a stale handoff returns control to the parent.

## Rolling history storage

Rolling engines composed with a state directory may put inactive task
histories of up to 2 MiB each in `context-checkpoint-bodies` and keep
owner-bound references in checkpoints. Keep the body directory with its
checkpoints when backing up a session. Inline checkpoints remain readable.
Standalone Rolling without a store still produces self-contained snapshots.
Older binaries without archive support require an inline snapshot.

Use `agent-session --session=<name> --gc-checkpoint-bodies --jsonl`
for offline reclamation. Reclamation requires exclusive access and a
complete verified inventory of retained checkpoints. A missing or corrupt
protected body prevents deletion. The command cannot be combined with
an active runtime action or delegated to a remote backend.

## Batch read gaps and answer review

These options are experimental, default to off and require a resource
version oracle. Configure them separately in the operator environment.

- `FOCUS_AGENT_BATCH_GAPS=1` enables a bounded `read_batch` message
  after the first successful multi-file read batch in a turn. It needs
  a missing or unconfirmed direct window and an available `fs.read` tool.
- `FOCUS_AGENT_READ_BALANCE=1` with `FOCUS_AGENT_CONTEXT_BLOCKS=1` tries
  a bounded repack when the model rereads an interval displaced from the
  last consumed request. It preserves the latest batch and accepts only
  additional direct coverage within the current packing budget. A numbered
  excerpt from an earlier whole page covers only the indicated lines.
  Explicit view selections take precedence.
- `FOCUS_AGENT_READ_BALANCE=hold` includes the same repack and remembers
  up to eight consumed page references for subsequent decisions in this
  turn. It preserves visible drafts and the latest batch. New instructions,
  a changed or unconfirmed version, an explicit view or release, or leaving
  the read-only flow ends this preference. It creates no storage lease.
- `FOCUS_AGENT_ANSWER_REVIEW=1` adds `source_review` to an existing
  autonomous review of a read-only draft. With `FOCUS_AGENT_CONTEXT_BLOCKS=1`,
  a constrained review of a single batch can restore shorter normal-priority
  pages first. Higher-priority evidence keeps its existing order.
- `FOCUS_AGENT_ANSWER_REVIEW=independent` also permits recomputation
  without the last assistant draft for a numeric JSON object or array.
  This requires a single successful batch over 2–8 distinct files, all
  pages available at both decisions, current versions, intact history
  and no provider continuation state. Otherwise the ordinary review applies.
- `FOCUS_AGENT_ANSWER_REVIEW=peer` keeps the parent draft under the same
  single-batch constraints. For a self-contained question, one tool-free
  evidence review can receive the question and original source pages
  without the draft. It uses the shared decision and token budgets, with
  up to 512 output tokens and a reserved parent decision. The parent may
  receive a bounded `peer_comparison` with numeric differences. No child
  prose is forwarded. Missing pages or changed versions suppress the comparison.
- `FOCUS_AGENT_ANSWER_REVIEW=resolve` uses the same isolated review and
  asks the parent to assess each disputed field independently. Optional
  `name_matches` point to unique identifier occurrences in the numbered
  pages. They do not prove which calculation produced the value.
- `FOCUS_AGENT_ANSWER_REVIEW=derive` adds at most one tool-free
  reconstruction to `resolve` if numeric differences were actually packed.
  It shares the existing budget and reserves a parent decision. The
  reviewer gets the quoted question, numbered source pages and disputed
  field addresses, without the two proposed values. A parent may receive
  `calculation_review` with checked integer arithmetic and cited line
  ranges. Operands, branch selection and citation relevance remain unverified.
  Unconfirmed versions suppress both reports. This costs an additional
  model request when dispatched and remains experimental.
- `FOCUS_AGENT_ANSWER_REVIEW=grounded` uses the same dispatch limit as
  `derive`. It requires a structured input row for each disputed field and
  a catalog of decimal tokens in the admitted read pages. The checker
  may reconstruct a number or test a branch condition. Its expressions
  reference integer arguments, source tokens and earlier steps from the
  same check. A literal in an ordinary expression must match exactly one
  eligible argument or cited token. Ambiguous rows are omitted. A boolean
  result only evaluates a predicate. Neither role establishes that the
  chosen rule applies. See the [session guide](AGENT_RUNTIME_SESSION.md#按来源核算操作数).
- `FOCUS_AGENT_ANSWER_REVIEW=linked` uses the same model calls as
  `resolve`. When a disputed field can be related to a simple Python
  return statement and its inputs, the parent may receive a compact
  `evidence_links` message. This adds no tool schemas or file reads.
- `FOCUS_AGENT_ANSWER_REVIEW=challenge` includes these links and may
  use one additional isolated request under the existing review budget.
  The first reviewer still works blind. The investigator sees the disputed
  pairs and eligible conditions, then selects up to three tests or abstains.
  Runtime checks the selected conditions and can apply an identical rule to
  other independently bound inputs. Its `challenge_review` is conditional
  evidence only. See [supported cases](AGENT_RUNTIME_SESSION.md#关联证据和检验反例).
- `FOCUS_AGENT_ANSWER_REVIEW=reconcile` uses the same calls as `challenge`.
  If independent inputs contradict both values, the parent can see a
  [partial draft](AGENT_RUNTIME_SESSION.md#重新判断两份候选都受质疑的字段)
  for that one decision. Both original numbers remain in the comparison.
  This never edits the stored draft or supplies a final answer.
- `FOCUS_AGENT_ANSWER_REVIEW=follow` extends `reconcile` across up to two
  successful, standalone rereads in the same turn. Only a consumed review
  can start it. The original pages must still fit and pass version checks.
  With `FOCUS_AGENT_CONTEXT_CHOICES=1`, a single `fs.read` can use
  `review_fields` to narrow the open differences in order or pass `[]`
  to release them. See [reread behavior](AGENT_RUNTIME_SESSION.md#补读时延续未解决的分歧).

Optional messages share the existing token and wire limits. The independent
mode restores the draft if the note cannot fit. These switches do not raise
review limits, grant access, attest a result or close a task. See the
[session guide](AGENT_RUNTIME_SESSION.md#首次批读后的缺口和答复复核).

## Turn-local read ranges

Set both `FOCUS_AGENT_CONTEXT_BLOCKS=1` and `FOCUS_AGENT_READ_VIEW=1` to
enable experimental read views. Both default to off. With a resource
version oracle and the current `context.manage` schema, the model can
propose `op=view` with `ranges` alone. Each entry contains `path`,
`start_line` and `end_line` (one-based, inclusive). Use one interval per
file, at most eight files, 64 lines and 4,096 rendered UTF-8 bytes in
total. An empty list clears the selection. The latest successful view
replaces earlier preferences without changing named views or storage.

The runtime binds each interval to an earlier complete native read page
in the same turn and checks the source version within the existing
revalidation budget. A successful proposal cannot guarantee inclusion.
The optional `read_range_status` message reports missing ranges when
space permits. A later explicit read still returns its own page.
See the [session example](AGENT_RUNTIME_SESSION.md#让模型一起查看多个文件的关键行).

### Selecting lines on a read

Set `FOCUS_AGENT_CONTEXT_BLOCKS=1` and `FOCUS_AGENT_READ_TOGETHER=1`
to enable the optional `fs.read.keep_lines` parameter. The latter defaults
to off and does not require `FOCUS_AGENT_READ_VIEW`. It requires a resource
version oracle. The parameter can appear after a read returns to an interval
missing from the last consumed request while another file was visible.
Once offered, it stays on available read schemas for the rest of this turn.

Use strings such as `["src/a.py:4-8","src/b.py:12"]` on one read per batch.
Each interval must fit in a single complete native page of the same version,
either this successful read or a read from an earlier batch. A different
page read later does not invalidate a matching version. The same aggregate
limits and replacement rules apply as for standalone read ranges. Omit the
parameter to keep the existing preference. Pass `[]` on a successful read
to release it. Invalid choices leave earlier preferences and read results
intact. Avoid mixing a choice with another selection in the same batch.

The bounded `read_pressure` message reports a change in visible windows
at most twice per turn. Optional `read_selection` feedback reports the
selection outcome. Inspect `keep_lines_status` on the tool receipt and
the final dispatch windows separately. See the
[read example](AGENT_RUNTIME_SESSION.md#在读取时选择要一起看的行).

## Memory autonomy

`FOCUS_AGENT_MEMORY_AUTONOMY=1` is experimental and off by default. In a named
shared workspace, a successful current verification may trigger one optional
`memory_opportunity` per directive. Signals include repeated checks, an unstable
verifier identity and multiple current file observations. A prior lookup leaves
the option to save or skip. The card fits in 1,152 UTF-8 bytes and requires
both tools in the final request. A text-only decision carries no card.

For `task.notes put`, the model chooses the claim, scope and relevant
`evidence_call_ids`. Index 0 holds the verification call. Each file's
`evidence_index` points into the same array. A file observation records its
version and does not establish verifier coverage. Sharing a finding requires
a separate authorized `project.memory publish` with the saved note's `id`
and `expected_revision`. Runtime rechecks source-bound findings before staging
publication. A changed source leaves the note local. Withdrawal remains a
separate authorized action.

For an initial keyword search with no explicit view, Runtime can present a
summary when at least two matches have all changed or gone missing. The model
retains the status, changed paths, evidence counts, lookahead and cursor.
Use `view=full` or search by exact `memory_id` to see the evidence details.
The original receipt and answer-time dependency checks remain intact.

### Decision notes

Enable both `FOCUS_AGENT_MEMORY_AUTONOMY=1` and `FOCUS_AGENT_DECISION_NOTES=1`
to offer `task.notes` operation `decision` when the tool and version oracle
are available. Supply `id`, `expected_revision`, `text`, `applies_when`,
`rejected` and `evidence_paths`. Scope and attention are optional. The
one to four files must have been read in full in this turn and visible
to the deciding request. Runtime checks versions again before writing.
All three single-line fields and their labels share the existing 400-character
limit. The saved finding is advisory and task-local. Project publication
still needs its own authorization and receipt. With `resolve`, a delivered
comparison may also offer a one-time `decision_note` message. The model
can skip saving. See the [example](AGENT_RUNTIME_SESSION.md#保留有适用条件的判断).

With `FOCUS_AGENT_ANSWER_REVIEW=derive` or `grounded` and `FOCUS_AGENT_MEMORY_AUTONOMY=1`,
set `FOCUS_AGENT_DECISION_NOTES=candidate` to also allow a single provisional
rule from the reconstruction. A `decision_candidate` is untrusted user-role
data. The consuming parent may issue `task.notes` operation `retain` alone
with a new `id`, the exact `candidate` token and optional `attention`.
It creates a task-scoped note only after source checks and normal admission.
To change the wording or choose other sources, use `decision` explicitly.
The proposal expires after that decision. It never authorizes publication.

With `FOCUS_AGENT_MEMORY_AUTONOMY=1` and `FOCUS_AGENT_DECISION_NOTES=investigate`,
the model can record a decision after a multi-file investigation. A named
project session may show an optional `investigation_lesson` after at least
two read batches and four distinct, complete, current files in view.
An index match can also offer a `project_memory_lead` with an exact lookup.
The model decides whether to search and must check source status and
applicability. Only separately authorized publications can be discovered
across sessions. See [investigation notes](AGENT_RUNTIME_SESSION.md#从调查中提炼和查找经验).

With `FOCUS_AGENT_MEMORY_AUTONOMY=1`, set `FOCUS_AGENT_DECISION_NOTES=inquiry`
to add the optional `task.notes` operation `plan` to the investigation features.
An inquiry stays on its task and can resume from an acknowledged checkpoint.
With model-selected research, an identical delegated question can expose
overlap only after the child has independently read an authorized source.
The parent can distinguish analysis from coverage alone. No extra research
is scheduled by this option.

A rule can carry bounded integer operations, units and examples. It requires
separate publication before another task can look it up. A single current,
applicable full hit and matching explicit JSON inputs may produce a
conditional calculation. Indistinguishable rounding choices suppress
the numbers. Neither arithmetic nor recall establishes business validity.
See [inquiry and rule examples](AGENT_RUNTIME_SESSION.md#保存待查问题并在恢复时复核).

### Reviewing learning costs and published findings

`FOCUS_AGENT_LEARNING_REVIEW=1` enables optional review on checkpointed
autonomous inspections in a shared named project. Use
`FOCUS_AGENT_MEMORY_AUTONOMY=1`, `FOCUS_AGENT_DECISION_NOTES=deliberate`
and `FOCUS_AGENT_EFFORT_GUIDANCE=adaptive` or `detailed` with an identifiable
serving profile and resource version checks. Other values keep review off.

- An explicit `task.notes` list can offer `reply_with` for one read-trial
  action. An accompanying `reply` enters ordinary review only after a
  successful local checkpoint. The owner's optional `decision_balance`
  counts comparable retained attempts and completed isolated edits.
  The total excludes independent inspections of the list and unknown
  work. It conveys no approval, grade or cash estimate. Older snapshots
  with no edit receipts have no measured balance. Keep a backup before
  downgrading a session with new receipts.
- A complete search page of plain source findings may produce
  `publication_review` for a pair with the same file scope. A new
  `decision` can use the displayed candidate together with direct, current
  whole-file reads. No archive setting is required. Existing watched
  findings on the same versions can be inspected first. A watched change
  can show all original paths and, after fresh reads, a private revision
  option. Shared writes still require separate authorization.

See [read trial accounting](AGENT_RUNTIME_SESSION.md#判断读取试验有没有省下决策)
and [source comparisons](AGENT_RUNTIME_SESSION.md#比较引用同一组文件的发布).

### Retained project revisions

`FOCUS_AGENT_PROJECT_EVOLUTION=1` lets a named project retain the
preceding publication while replacing an existing head. Add
`FOCUS_AGENT_PROJECT_ARCHIVE=1` to keep up to four older published
versions in a separate bounded store. Archive readers also need both
settings. The archive flag requires a named shared project and evolution.
Both settings default to off. The separate
`FOCUS_AGENT_PROJECT_REVISION=1` option enables one-call revision of
source-bound findings with the same prerequisites. All project writes
continue to require the appropriate Core authorization.

Search a current result's exact `memory_id` with `view=history`. The
optional `history_indexed` field counts references. History returns
one superseded publication per page. A missing or damaged archive can
prevent paging. `change_to_successor` describes a comparison of two
retained records. It conveys no present file validity or permission.
Ordinary search and automatic discovery exclude old claims. Withdrawing
a publication unlinks its history without promising physical erasure.
After a cold rollover the catalog uses format 6 and requires a compatible
reader. See [project history](AGENT_RUNTIME_SESSION.md#跨会话追溯已发布的旧版本).

### Optional lessons and counterexamples

In a named session with project memory and source version checks, set
`FOCUS_AGENT_MEMORY_AUTONOMY=1` and `FOCUS_AGENT_DECISION_NOTES=learn`.
This experimental mode extends `inquiry`. It is off by default. It schedules
no extra model calls. The ordinary question and its evidence take priority.

- A multi-file investigation can offer a temporary `lesson_candidate`. One
  explicit identifier in backticks can produce a small index of matching
  lines. For a limited class of integer pipelines, a proposal can carry
  source-derived examples. The parent can skip, edit, or call `task.notes`
  with `op=retain`, a fresh ID and the current token alone. Publication
  remains a separate, authorized operation.
- A single applicable full lookup of a published rule can produce a
  `rule_comparison` against visible original pages. Missing evidence,
  ambiguous operations and counterexamples are reported separately.
  Bounded per-task observations of the exact public version survive
  checkpoints. A matching lookup can show aggregate counts and a prior
  conflict within the same retained session. Counts confer no authority.
- For [model-selected research](#read-only-research-child), a child may cite
  lines, name unresolved issues, and supply a numeric probe. The parent
  can see checked excerpts, a conditional calculation and available
  decision headroom when space permits. Scope, permissions and shared
  budgets still apply.

See [examples and limits](AGENT_RUNTIME_SESSION.md#选择保留经验并检查反例)
and the [evaluation record](reviews/learning-20261224/REPORT.md).

### Reusable source locations

In a shared named session, set `FOCUS_AGENT_MEMORY_AUTONOMY=1` and
`FOCUS_AGENT_DECISION_NOTES=transfer` to extend `learn`. The option is off
by default. It requires a source version oracle. A model can save
`task.notes` plans of kind `guide`, with one short line interval per file.
Only approved project publication makes the guide available across tasks.
The guide carries a model-authored description and versioned locations.
Actual file reads, project lookups and delegation still require their
ordinary tool calls.

For an explicit identifier in backticks, the initial request can surface
workspace text search alongside project recall. Discovery can suggest a
summary search for several related publications. A unique, applicable
guide can project a compact result and a separate `source_guide` with
current visibility. Request `view=full` to see the original evidence.

- With `FOCUS_AGENT_CONTEXT_BLOCKS=1` and `FOCUS_AGENT_READ_TOGETHER=1`,
  `fs.read.keep_lines` is available from the first eligible read. An
  accepted empty selection clears the active ranges and dismisses a
  followed guide. Only redundant copies of optional excerpts may shrink.
- With `FOCUS_AGENT_CONTEXT_BLOCKS=1` and `FOCUS_AGENT_READ_VIEW=1`, use
  `context.manage` with `op=view` and `ranges` to select lines from existing
  reads. Neither choice writes a task note by itself.
- With [model-selected research](#read-only-research-child), the parent
  can compare its own visible pages against the child's checked progress.
  A model-selected child leaves room for a parent reply and one further
  review when the active autonomous policy has an unused review.

Older readers may reject persisted guides. See the
[workflow and compatibility notes](AGENT_RUNTIME_SESSION.md#保存和使用行段导航)
and [cost comparison](reviews/transfer-20261224/REPORT.md).

### Adaptive source guides

Set `FOCUS_AGENT_MEMORY_AUTONOMY=1` and `FOCUS_AGENT_DECISION_NOTES=adaptive`
in a shared named session with source version checks. This opt-in mode
extends `transfer`. It adds no implicit model, file or publication calls.

- The initial choice can show previous use of a unique published guide
  within this session. Its source status is still unchecked. An explicit
  lookup rechecks the publication and sources before projecting missing
  line intervals. Gaps already filled in the current request are omitted.
  An unsuccessful first lookup or an invalid or missing file on the first
  read can surface text search once more for an explicitly named symbol.
- With `FOCUS_AGENT_CONTEXT_BLOCKS=1` and `FOCUS_AGENT_READ_TOGETHER=1`,
  every read in a read-only batch can mark its own returned page with
  `"keep_lines":["this"]` or an absolute interval such as `["3-5"]`.
  Use distinct paths. Earlier receipts remain pending until the last
  success. Invalid or incomplete batches leave the previous selection in
  place. A single path-qualified choice and `[]` still work as before.
- With [model-selected research](#read-only-research-child), a parent
  can specify `"gaps_only":true` on `research.request`. The full requested
  path set must be allowed. Only complete, consumed parent pages still
  visible at the same checked revision can be skipped. Omit this option
  for an independent review. `unverified_ranges` can flag short unverified
  citations on rechecked files. Parent reads do not retroactively validate
  the child's claims.

The checkpoint stores up to eight visits per task. Older strict readers
may reject new fields. See the [usage and compatibility guide](AGENT_RUNTIME_SESSION.md#按缺口选择读取和委派)
and [measurements](reviews/adaptive-20261224/REPORT.md).

### Evaluating guides and delegating checks

Set `FOCUS_AGENT_MEMORY_AUTONOMY=1` and `FOCUS_AGENT_DECISION_NOTES=deliberate`
in a named shared workspace with source version checks. This experimental
mode extends `adaptive` and is off by default.

- A single backtick-quoted relative file or directory with a trailing
  slash can offer a direct starting point. A failed root read can expose
  directory listing. A short discovery detour can preserve the user's
  named directory. No path is automatically read.
- Use `task.notes` with `op=assess_guide`, a current assessment candidate
  and `verdict` set to `useful`, `defer`, `retire` or `reset`. A task can
  hold eight such preferences, separate from its rolling usage statistics.
  Explicit project search remains available. A task-local list can offer
  reset-only candidates even after withdrawal. An explicit selection of
  current original pages can propose a revised or combined local guide.
  Publication still needs its own approved request.
- In model-selected research, an optional `review` can name one short target
  per selected file, up to four files. `intent=collect` can use one batch
  and stop after complete reads. `intent=challenge` requires an independent
  review with a hypothesis. A cited verdict remains a model opinion.
- `intent=independent` asks for findings against the same target ranges
  without a hypothesis or `gaps_only=true`. Leave two or more child
  decisions. A neutral question is the parent's responsibility. The
  parent sees only opinions paired with checked excerpts. Oversized
  findings and open questions are counted separately. Citation coverage,
  report completeness and correctness are separate considerations.
- For `review={"intent":"independent"}`, omit `targets` to let the child
  cite one 1–3 line span per selected file. An explicit empty list is
  invalid. With every original still fully visible and no failed reads,
  the last child slot becomes report-only. `answers` then cites one-based
  claim positions. Incomplete selection can retain separately verified
  excerpts without opinions. Missing `open` stays unknown. No range is
  trusted until checked against authorized current observations.
  A live report-only request can offer file numbers alongside exact
  paths when the numbered copy and legend fit together after reserving
  the parent's budget. Numbers start at 1 in `research_goal.paths` order.
  The optional numbered source copy labels each `file_number` and
  `max_quote_lines`. Mixed, repeated and out-of-range IDs fail validation.
  A numbered claim may name a single line as
  `[file_number,line_number,finding]`. A four-item claim retains its
  explicit bounds. Retained citations use canonical paths.
- For independent review, the parent may include a provisional
  `parent_answer` on `research.request` (one nonempty line, up to 192
  characters). Rust callers omitting it should pass `parent_answer: None`.
  It stays in the original parent call. The child and the retained handoff
  get the question and targets without that field. A first handoff with
  checked excerpts may carry `research_comparison`. Its visibility entries
  refer to the parent request before delegation, in target order. A null
  entry indicates a missing excerpt. No conclusion is inferred.
- A child can attach `answers` to an independent report. Each field pairs
  a string, integer or boolean with one-based target numbers. Only visible
  cited claims can support a field. An explicit JSON parent proposal may
  prompt `research_differences` and then `research_reconsider` on the
  existing draft review. The parent decides what to verify. With one
  remaining child decision, only collection fits.
- Without a provisional answer, a parent can see `research_draft_check`
  during the already scheduled review of its first ordinary JSON draft.
  This requires a consumed, complete independent report with every
  excerpt, an explicit empty `open` list and the same checked report
  and field bindings on review. Only disagreements between comparable
  scalars appear. Restored handoffs cannot open this comparison.
- A confirmed last provider request can be reserved for a text reply
  on eligible read-only tasks. This neither waives evidence requirements
  nor changes the task's completion policy.
- The same mode can show `evidence_pace` with at most four read options
  from a small, complete user-named directory or the visible results of
  a complete native search. Advisory counts leave one opportunity for a
  reply. Unknown budget feedback suppresses the card. A single remaining
  collection request can show the child a batch of read arguments. A
  checked handoff can show the parent the remaining target lines.
- In the next parent request, confirmed pre-dispatch surface refusals
  keep their IDs and results but omit arguments and attached provider
  replay items. This changes neither the journal nor access checks.
  Near the reply boundary, `whole_files_in_last_batch` can tell the model
  how many complete original files remain visible from its last batch.
  A failed catalog inspection with a confirmed schema refusal or a
  missing tool name can still leave room for a reply. After a fully
  refused batch, at most two such failures can preserve read options
  from a still-visible directory listing or search.
- For a mixed batch, `unread_matches` can subtract complete reads from
  a verified search on the same versions. No rejected argument supplies
  a path. `guide_choice` can bring back an earlier project lookup after
  an ambiguous search or an empty, unfiltered task-local listing.
- With context blocks and read-together enabled, each read in a batch
  may add a new file to a visible selection with `keep_lines` set to
  `["extend","this"]` or `["extend","3-5"]`. Only selections on the same
  directive with confirmed versions and prior exposure qualify. The joint
  limits remain eight files, 64 lines and 4,096 bytes. An invalid group
  leaves the previous selection in effect. An initial single-file selection
  can keep symbol search available for one follow-up decision.
- Confirmed invalid read scopes can omit absolute and parent-directory
  arguments from the next request. The original call remains in the local
  audit. Keep outbound checks enabled. A failed scope or malformed local
  list can remind the model of a previously acknowledged project lookup.
- `evidence_pace.if_supported` may identify the available submission
  tool, current anchor revision and visible read IDs. The model can
  answer normally, submit a standalone supported answer for review,
  or investigate a remaining gap. A reminder about a repeated whole
  file does not disable further reads.
- `evidence_pace.narrowed` describes up to two earlier whole pages now
  shown as contiguous excerpts, using the preceding consumed input and
  current revision. In short requests, `nearby` may give arguments for a
  one- or two-line read next to an excerpt. The optional location uses a
  literal match for a quoted identifier. `untrusted_source_lines` can
  quote up to 256 bytes per span from a digest-checked, previously
  consumed whole page. If the 768-byte note or wire budget cannot fit
  the quote, the cheaper location remains eligible. `source_recheck` may
  repeat the quotation once on the immediately following draft review.
  It creates no read receipt or tool authority. `quoted_names` can also
  index literal mentions in a complete batch for an explicit multi-field
  question. A missing word can still describe a computed field.
- A single stale guide hit can offer `guide_maintenance`. After reading
  the current originals the model can keep a fresh local guide. Different
  ranges on the same versions can prompt comparison. Two explicit
  dismissals without a filled visit can prompt a local preference review.
  These options never update or revoke a publication.
- A single backtick-quoted identifier in the user's directive can find a
  unique, evidence-bound published guide when ordinary discovery has no
  match. Tool observations keep their normal overlap threshold. After an
  ambiguous search, `guide_refresh` can indicate how many sources differed
  at search time. Inspect the publication and reread the current originals
  before choosing new lines. The model can mark them during those reads,
  change the resulting proposal, retain a task-local copy or skip it.
  A simultaneous same-symbol tool search or unexecuted project list
  rejection can preserve this option. An empty tool search on its own or
  with an invalid task-local listing can prompt `guide_choice` with
  `basis=empty_tool_catalog`. A separate lookup is required.
- A `renewed_guide` can take an edited `plan` with `op=retain`.
  `adjacent_guides` and `observed_extension` may offer widening only,
  preserving every proposed line. The latter requires an acknowledged
  alternative and a subsequent whole-file batch with all its originals.
  Keep the exact candidate ID and path order. The original bindings
  and versions are checked again. Existing wire requests can omit
  `plan`. Rust callers constructing `TaskNoteRequest::Retain` should
  pass `plan: None` and `reply: None` for plain retention and handle the new
  `ResearchIntent::Independent` variant in exhaustive matches.
- Two consecutive wider rereads of different selected files may share
  the next two consumed parent requests within the same aggregate limits.
  A shorter direct reread can replace the broad page. To change an
  existing selection without losing other files, use `["revise","3-5"]`
  or `["revise","this"]` on each read in a batch. No extra dispatch or
  storage lease is created.
- A complete symbol search followed by one complete batch can offer
  local navigation. A stale lookup can share a batch with its complete
  replacement originals and one native search. Only original file reads
  support a retained guide. Two complementary guides may also be combined
  locally after checking both publications and all current originals.
- A `guide_alternative` may show a nearby range learned from matching
  delivered tasks in this named session. Two distinct tasks and questions
  and a strict majority are required. Following a suggested expansion
  cannot reinforce it. Each new consumer still reads current sources.
  `previous_choices` counts checked uses of the same proposal in other
  tasks as `suggested`, `original` or `other`. A different choice can end
  a majority without training a new expansion. The optional checkpoint
  member `suggestion` stores a relative offset and the choice. Earlier
  records without this field remain readable.
  Two consecutive uses of the original on different questions in this
  task can downrank that alternative and withhold the save proposal.
  The model may still choose the wider read.
- On checkpointed deliberate sessions, a standalone `task.notes` list
  can expose `guide_learning` for the contributing task. Use
  `op=manage_learning` alone with one current candidate and an `action`.
  `local` limits the statistics to this task. `pause` hides retained
  samples and stops new ones. `forget` also drops active samples.
  `resume` re-enables retained and future samples within the session.
  Each of at most eight controls matches an exact owner, publication,
  revision and binding. Preferences, notes, shared publications and
  earlier audit history are unchanged. A confirmed, standalone change
  immediately after listing can reserve a settled final reply.
  Rust clients should handle `TaskNoteRequest::ManageLearning`,
  `GuideLearningAction` and `RuntimeEvent::GuideLearningChanged`.
  Old checkpoints load with an empty control list. Older readers reject
  checkpoints containing this new field. See the
  [management example](AGENT_RUNTIME_SESSION.md#怎样管理本任务留下的导航经验).
- In this same opt-in profile, two independent, acknowledged returns
  for adjacent lines can support a combined read. A reported correction
  for that range suppresses the suggestion until it is amended, withdrawn,
  forgotten or outside the eligible history.
- An idle local operator can list eligible replies with `guide_results`
  and use `report_guide_result` with the exact task, turn and feedback
  revision. Only the operator can report `worked`, `needs_correction`
  or `withdrawn`. Explicit corrections take precedence over route cost.
  On later tasks, `reported_results` counts reports by task and route.
  A native test exit is tracked separately. An explicitly named,
  available recipe can yield a historical `prior_check` when both the
  recipe definition and project source inventory still match. A second
  failure after a recheck favors inspecting the test and implementation.
  No check is launched automatically. These observations never grant
  approval or establish current verification or completion.
  Earlier records without `inputs` still inform usage statistics.
  Checkpoints with the new fields require a compatible reader. See
  [reply results](AGENT_RUNTIME_SESSION.md#交付之后怎样让结果影响下一次选择).
- In the same checkpointed profile, the model can propose a falsifiable
  route comparison after a standalone `task.notes` list. Use
  `manage_learning` with the current row candidate and one offered
  `test_direct_same`, `test_direct_related`, `test_guide_same`,
  `test_guide_related` or `withdraw_trial` action. Only that decision
  expands the action list. The owner can revise or withdraw the trial.
  A crowded list can use `route_trials.rows_by_action` to map each action
  to its exact zero-based row indices. Optional statistics yield space to
  actionable entries before the 3,072-byte limit.
  Compatible trials share a single observation. Competing predictions
  or a comparable counterexample suspend directional advice.
  A saving requires fewer batches and decisions without additional tools
  on the same final evidence. Reported quality stays separate.
  The same eight active slots protect live baselines and outstanding
  corrections. Checkpoints with `proposal` or `trials` need a compatible
  reader. See [conditional trials](AGENT_RUNTIME_SESSION.md#让模型提出可验证的取证经验).
- The same opt-in profile supports conditional working methods after
  a correction or a verified failed check. Following a standalone
  `task.notes` list, `method_review` can identify rows eligible for
  `manage_learning` with `remember_method` or `retire_method`. Both
  the current list and the method card must reach the same decision.
  The original task owns the private principle and counterexample.
  Another task can receive a typed check for a name in its own question
  when the guide, inputs and any required recipe still match.
  Repeated unused opportunities, competing methods and contrary results
  suspend the recommendation. A method never grants access or runs a
  check. The 768-byte `working_method` and 3,072-byte `method_review`
  are optional user-role messages subject to the existing request budget.
  Checkpoints containing `grounding`, `method_use` or `method` require a
  compatible reader. See [learning from failed work](AGENT_RUNTIME_SESSION.md#让模型从失败中提炼和修订工作方法).
- With the same settings, an author can narrow a method using the
  optional second identifier `method.when_quoted`. Both names must be
  quoted in the original question, grounded in its full pages and quoted
  again in a reader's question. On an eligible row, `skip_method` takes a
  `skip_reason` of `one_off`, `uncertain`, `costly` or `already_covered`.
  The initial invitation can include bounded counts of other tasks
  in `same_pages_and_names` before spending a call to list entries.
  A skip mutes that invitation locally. It leaves the operator report in
  place and creates no shared method. The author can still reconsider it
  through a fresh list. For a repeated question, matched positive reports
  on the same complete evidence can support a read-first suggestion.
  Later corrections or a withdrawn report can stop it. Checkpoints
  containing `method_decision`, `when_quoted` or `method_use.read_first`
  require a compatible reader. See [deciding what to retain](AGENT_RUNTIME_SESSION.md#判断一条经验是否值得保留).
- In the same profile, corrected inspections can partition one method
  with `cases` instead of `when_quoted`. Each case matches the focus
  plus an exact set of quoted, source-grounded fields. Only a
  `trace_uses` case with `try_related=true` can offer a cross-question
  comparison. This requires independent reports on two comparable
  pairs. A successful transfer never creates a new control pair.
  The owner can use `pause_method`, `merge_method` and `recheck_method`
  after a consumed list. A merge parks a duplicate locally, preserving
  its source and the other owner's records. Rechecking requires current
  inputs and never runs a verification command. New case, control and
  transfer records need a compatible reader. See
  [scoped method management](AGENT_RUNTIME_SESSION.md#按问题范围整理方法并尝试跨题复用).
- Within that opt-in profile, a case may declare a `purpose` and a
  separate case may name an independently grounded `alternate_focus`.
  For these cases the first original batch can carry `fs.read.method_fit`.
  Only explicit acceptance can contribute to the method's record. An
  immediately following literal search may record a change of judgment
  via `method_exception`. The owner can inspect `method_attention` and
  acknowledge the offered evidence with `keep_method` after listing.
  Corrections still apply. Older readers cannot resume checkpoints with
  these new fields. See [judging relevance](AGENT_RUNTIME_SESSION.md#按任务目的决定是否沿用方法)
  and [reviewing later outcomes](AGENT_RUNTIME_SESSION.md#让原任务复盘后续结果).
- With the same profile and `FOCUS_AGENT_CONTEXT_BLOCKS=1`,
  `FOCUS_AGENT_READ_VIEW=1` and `FOCUS_AGENT_CONTEXT_CHOICES=1`,
  the parent can combine exact ranges with separate background paths
  on one `context.manage` view. The optional read index can flag newly
  displaced windows. Selection affects request copies for this turn,
  preserves protected inputs and never changes retention or approval.
  See [comparing key lines](AGENT_RUNTIME_SESSION.md#窗口滚动后比较关键行).
- In this profile `without_method` can show the cost of comparable
  prior tasks before writing a practice. `method_attention` and the owner's
  optional `management` detail separate the minimum list-and-change rounds
  from observed later decision differences. Use `review_after` on a
  qualifying `keep_method` to wait for 2 or 4 further independent outcomes.
  Contrary or changed evidence can reopen review earlier. See
  [choosing what to maintain](AGENT_RUNTIME_SESSION.md#判断经验是否值得维护).
- On an offered list row, `generalize_method` can connect two or three
  explicitly opted-in cases with the same purpose and independent controls.
  Only a typed exception crosses tasks. A confirmed follow-up beyond the
  original files is separate from comparable savings. The owner can
  withdraw the strategy without retiring the practice. See
  [conditional strategies](AGENT_RUNTIME_SESSION.md#从不同分组提炼有例外的策略).
- `investigation_status` is an optional parent-only view at eligible
  decision points, including typed continuation, handoff and an existing
  draft review. It distinguishes fresh digests, actual visible bodies,
  child citations and outstanding checks. It never authorizes a retry,
  grants a tool, grades an answer or closes a task. These features use
  the existing opt-in settings. New saved fields need a compatible
  reader. See [resuming and reviewing](AGENT_RUNTIME_SESSION.md#继续任务时核对进度和证据).
- `FOCUS_AGENT_EFFORT_GUIDANCE=adaptive|detailed` opts a checkpointed
  deliberate investigation with a valid provider profile into pre-read
  forecasts and scoped feedback. Unset or other values keep this off.
  Both modes offer the same optional decisions. Adaptive can shorten
  familiar guidance after independent successful reports. Detailed
  keeps the ordinary level of detail within existing pack limits.
  This preference belongs to the operator. A forecast changes neither
  the tools admitted by Core nor the task completion policy.
  Personal observations use the configured serving digest and the
  exact evidence, independently of shared project methods. Current
  checks still require their own receipts. Independent deliveries
  stay out of direct route comparisons. Optional space estimates and
  earlier measured cache reads are distinct from available credit.
  See [forecasts and feedback](AGENT_RUNTIME_SESSION.md#让模型核对自己对取证成本的预判).
- An opted-in owner can use `pause_case` and `recheck_case` with the
  current candidate and its listed `case_index`. This preserves the
  remaining practice and its reports. Recheck needs current evidence.
  A stored hold survives disabling forecasts. The local owner can still
  recheck it in a deliberate session. Reviewed and direct answers are
  compared only with matching questions, full evidence, serving profile
  and initial expectation. Reports on other field sets remain separate.
- With effort guidance, context blocks and context choices, the optional
  `read_plan` can offer exact ranges from a first complete batch. Enable
  `FOCUS_AGENT_READ_TOGETHER=1` to request `keep_lines=["quoted"]` on
  every read of that initial batch or apply chosen ranges on a later
  read. Enable `FOCUS_AGENT_READ_VIEW=1` for a separate view decision.
  With an active range view, a background-marked auxiliary body can
  give way to a reference after acknowledged delivery. This can shorten
  a common prefix. Clearing the view does not erase evidence.
- `tool_surface_planned.report.memory_discovery` can record the initial
  deliberate index result, measured lookup time, packing and search
  availability. Confirm actual consumption before interpreting a choice.
  See [case controls and read priorities](AGENT_RUNTIME_SESSION.md#按交付结果调整分组与读取范围).
- With the same effort settings, an original author can use
  `distill_review_rule` after an explicit listing offers two compatible
  pairs from separate publications. Each pair needs rated originals
  and a rated independent review of the same question. The six tasks,
  including both authors, must be distinct. The rule stays local to
  the session. A reader of a third publication can receive comparison
  counts and a typed exception. A matching forecast after seeing the
  rule is tracked separately. A subsequent correction suspends the
  advice. Use `withdraw_review_rule` on a new listing to withdraw it.
  See [review decisions and evidence](AGENT_RUNTIME_SESSION.md#把两组独立复核经验用于下一次判断).
- With the quoted reading settings above, a repeated call name outside
  the chosen lines can trigger an optional wider range. Actual parent
  cache usage, when available, describes the preceding request only.
  To plan lines for a later question, enable
  `FOCUS_AGENT_CONTEXT_BLOCKS=1`, `FOCUS_AGENT_READ_VIEW=1`,
  `FOCUS_AGENT_INVESTIGATION_VIEWS=1` and `FOCUS_AGENT_VIEW_EVIDENCE=1`
  in a checkpointed session with version checks. A separate
  `context.manage` view with `name` and `remember_lines` records intervals
  against received full pages. Task ownership, source input retention
  and current file versions still apply. See
  [planning lines across turns](AGENT_RUNTIME_SESSION.md#给下次调查留下行号).
- An eligible owner can `shelve_method` from a consumed method listing.
  A shelved practice remains in the original bounded history. A correction
  or two independently rated questions on the same case can invite the
  author back. Acknowledgment with `keep_method` keeps it inactive.
  `recheck_method` needs current evidence. An ordinary pause stays quiet.
  On a requested maintenance list the runtime can reserve up to one eighth
  of input space, capped at 768 estimated tokens, from optional history
  and references. See [shelving a practice](AGENT_RUNTIME_SESSION.md#让方法暂时退出日常提示).
- A checkpointed deliberate session with effort guidance can offer
  `test_batch_related` after a committed direct inspection that split
  complete originals across batches. The model can use `skip_batch` on the
  same listing or later choose `withdraw_trial`. A new reader needs a
  different question and task, matching quoted fields, serving profile
  and current publication inputs. Operator reports, registered verification
  exits and measured decision counts remain distinct.
  See [batch trials](AGENT_RUNTIME_SESSION.md#让模型先提出一次读取试验).
- When a complete literal search only located the files explicitly
  named in the request, the same profile can offer `test_named_first`
  or `skip_named_first` after a standalone list. The reader must have
  the same fields, supplied paths, source versions and search scope.
  The four most recent retained scan records are the only source for
  rechecking this scope. See [starting with supplied files](AGENT_RUNTIME_SESSION.md#在已知路径上试验先读再搜).
- `FOCUS_AGENT_SEARCH_CONTINUITY=requested` offers `fs.read.keep_search`
  during eligible deliberate inspections with effort guidance and a
  checkpoint. Mark one initial full read with `true` to request a short
  opportunity to search. `automatic` attempts this without a marker.
  Other values keep it off. Only a fresh, optional, read-only search
  matching the previously offered tool table can use spare room after
  ordinary packing. This never executes a search. Check the current
  tools again before calling. See [post-read search](AGENT_RUNTIME_SESSION.md#在读取后保留一次搜索机会).
- In addition to eight active replies, up to two dormant method records
  can occupy a reserve in the same checkpoint. A pinned trial still needs
  an active slot. The owner can check `in_method_reserve` and may see
  `active_history_full` when no safe rollover is available. See
  [method retention](AGENT_RUNTIME_SESSION.md#收起方法后怎样腾出位置).
- With both quoted selection and named evidence enabled, the same
  `keep_lines=["plan","charge_basis"]` on every initial whole read
  prepares a provisional view. A separate `context.manage` request with
  `op=view`, that name and `remember_selection=true` stages the references
  for commit. The current selection may include one disjoint interval.
  The first read alone saves nothing. A compact receipt can use up to
  one sixteenth of the input budget, capped at 208 estimated tokens,
  from optional history and references. Existing evidence requirements
  and independent review admission still apply. See
  [prospective views](AGENT_RUNTIME_SESSION.md#从第一批读取准备下次调查).
- The idle operator's `report_guide_result` accepts an optional `reason`.
  Use `missed_condition` or `premature_answer` with a correction.
  A useful answer can carry `unproductive_search` or `redundant_review`
  only for a recorded search or independent review respectively.
  The corresponding adjustment is limited to the same profile and case.
  See [operator explanations](AGENT_RUNTIME_SESSION.md#告诉模型一次交付哪里可以改进).
- Under the initial quoted selection settings, the next single read can
  request `keep_lines=["also","path:84-87"]` for one disjoint interval
  of 1–9 lines on an already received page. This shares the existing
  total selection limits. Actual delivery is separately priced and the
  gap remains unobserved. See [two intervals](AGENT_RUNTIME_SESSION.md#保留相隔较远的两段原文).
- On eligible inspections, `evidence_pace.effort` can offer a targeted
  check, a conditional independent review or an ordinary reply based on
  current originals, the remaining decision ceiling and the actual
  tool surface. No extra turn, child, permission or publication is granted.
- On eligible autonomous inspection turns with checkpoints, a standalone
  `task.notes` retain of a guide may include `reply`. Copy the current
  `lesson_candidate.retain` object and add the optional answer. It goes
  through ordinary review and delivery after the local checkpoint.
  This has no effect on publication, approval or task completion.
  A refused useful vote or a retain missing the ID on a fresh renewal
  can prompt one revalidated offer with a different token. The rejected
  call can also contain a misplaced `kind="finding"`. A confirmed
  local save marks the retain action as complete. See the
  [session examples](AGENT_RUNTIME_SESSION.md#保存导航时一并提交普通答复).
- With `collect` and `gaps_only=true`, fully observed direct ranges can
  jointly satisfy a target at the same rechecked file revision. Ordinary
  research still requires whole pages to skip files. Only excerpts that
  fit the actual parent request can reduce its suggested reread range.
  An exact target-only collection can omit duplicate file coverage.
  `research_effort.child_tokens` summarizes settled child requests in this
  turn. Unknown totals and missing cache counts remain null. A restored
  handoff carries no new usage estimate.
- After an acknowledged read-only handoff, even a partial one, a
  settled final request may be reserved for the parent's text reply.
  With more room, incomplete child-selected citations can offer missing
  files under `evidence_pace.choose`, excluding verified excerpts and
  visible same-version whole pages. If the model replies and
  the settled request allocation is now spent, an optional review can
  be skipped. Stale sources and outstanding obligations still block an
  unsupported submission.
- An ordinary inspection can also reserve the last settled reply after
  a failed catalog inspection paired with confirmed reads or missing
  paths, or after a checkpointed new local source finding or guide.
  The note must match the current task and resume state and refer to
  actual whole pages received on this directive. Publication, approval,
  required verification and durable task closure remain separate.
- When all targets of a gaps-only collection were already covered, the
  parent may see `research_status.child_decisions=0`. A durable stop and
  acknowledgment of that notice allow an eligible last text reply stating
  the limitation. No independent opinion was obtained.
- Transport adapters that rename tools should implement
  `ModelTransport::model_tool_name` and forward the method in wrappers.
  The default preserves canonical names. The method only formats hints.
  It cannot grant, load, alias or execute tools.
- Optional `guide_outcomes` checkpoint data retains up to eight active
  routes and two dormant records per task. A comparison requires the same question, publication
  and final direct file windows, with at least two replies per route.
  It can consider up to 32 other retained tasks in this session. Explicit
  preferences stay local to the task. A cost comparison does not measure
  correctness or billing. Missing history is read as empty.
- Optional `closing` fields distinguish reviews and accepted submissions
  with read references. Submission calls are counted in total decisions
  and excluded from acquisition tool counts. Skipping a review alone
  cannot give a route an advantage.
- On a new question, `other_questions` can summarize prior use of a
  unique published guide across at least two other tasks and two
  questions with the same final source windows. Each task and question
  must have its own repeated comparison to give a directional hint.
  Incomplete comparisons leave `lower_work` null. This projection needs
  no new persisted fields and does not carry private verdicts.

Older strict readers may reject new fields or stop reasons. See
[examples and compatibility](AGENT_RUNTIME_SESSION.md#让模型评价导航和指定调查目标),
[read options and route comparisons](AGENT_RUNTIME_SESSION.md#如何使用剩余的读取机会)
and [measurements and limitations](reviews/decision-paths-20261227/REPORT.md).

### Verification notes

Set both `FOCUS_AGENT_MEMORY_AUTONOMY=1` and `FOCUS_AGENT_VERIFICATION_NOTES=1`
to offer an optional local record after a successful current check. This
experimental option replaces the generic memory opportunity at that point.
It can use a failure followed by success under the same verification
identity, repeated verification, or multiple observed files. A changed
source or an unconfirmed version prevents acceptance. With the current
`verification_candidate`, the parent can call `task.notes retain` alone
with the offered `candidate`, a new ID and optional attention. This saves
a task-local historical `work` note. It does not establish present validity
or test coverage. Project publication is independent.

With the same memory autonomy setting, `FOCUS_AGENT_VERIFICATION_NOTES=reuse`
defers the offer until a different task within the same retained session
has a successful observation of the same recipe, source scope, source digest
and matching file versions. The current task must actually run its own check.
The earlier task contributes only a recurrence signal. Only current-task
receipts can be saved. The model can also use `put` to write its own lesson
or skip the offer. This does not share notes across tasks or sessions.

With `FOCUS_AGENT_MEMORY_AUTONOMY=1`, `FOCUS_AGENT_VERIFICATION_NOTES=adapt`
adds [local note reassessment](AGENT_RUNTIME_SESSION.md#来源换版后复核已有笔记)
to `reuse`. A new successful check on changed inputs may identify an existing
task-local work note. The model can inspect it, revise it using the current
revision and evidence, move it to the background, or skip the suggestion.
Both options can recognize an attributed prior exit even if the old result
is ineligible for exact verification reuse. The current check is still required.

### Task note attention

The same opt-in adds `attention` when `task.notes` is available, including
in tasks without project memory. On `put`, an optional `attention` applies
to the resulting revision. To adjust a saved note without editing it, use
its current positive revision. This call moves revision 1 into the background.

```json
{"op":"attention","id":"routing-rule","expected_revision":1,"attention":"background"}
```

| Value | Effect within this task |
| --- | --- |
| `focus` | Prefer one judgment for ordinary follow-ups. Choosing another releases the previous focus. |
| `background` | Leave the optional claim out until a relevant request. Explicit queries and source checks still work. |
| `watch` | Keep the claim in the background and offer a review when an original source changes, disappears, or appears after a confirmed absence. Requires a versioned file or an observed absence. |
| `auto` | Clear the preference for this revision. |

The four-note, 4,096-byte projection is still optional. Explicit user
references, related evidence, source status and input limits still apply.
Use `list` for the recorded preferences. A replacement revision starts in
`auto` unless the writer selects a mode. The preference stays local even
when the note is published. Turning the feature off ignores saved choices
without deleting them. Older versions with strict checkpoint decoders may
reject checkpoints with the new field, the `watch` value or journals containing
the new event. Rust clients matching `TaskNoteAttention` exhaustively must
handle `Watch`.

Watches reuse the normal per-decision source checks. They do not poll files
while the session is idle. When `task.notes` fits, an optional user-role
`memory_watch` message can identify changes without repeating the claim.
An unknown version alone does not trigger the message. `inspect_sources`
points to a specific revision. `review_revision` can include complete
`evidence_paths` only when all bound files have been read in full in this
turn and their matching windows are still visible. Each message is limited
to 1,024 UTF-8 bytes. At most one appears in a decision and four per
directive within a turn. Explicit queries can still retrieve the earlier text.

If the exact task revision is also published by the current named session,
the message can include an optional `project.memory` search by ID. This is
an index hint only. Searching, revising, publishing and withdrawing require
their usual separate tool operations. Release a watch with `attention=auto`.

### Next action and note selection

With `FOCUS_AGENT_MEMORY_AUTONOMY=1`, the model can include `resume_notes`
in an available `task.manage` call. The field takes one or two distinct
`{"id":"rule","revision":1}` objects and requires a nonblank `next_action`
in the same call. All references must match current notes of the active
task. A rejected reference rejects the entire progress update. Supplying
`next_action` replaces its selection. Omitting both preserves it.

The first parent request on a typed continuation of the same directive
can receive a bounded user-role `task_handoff` message. It reports the
selected revisions and whether the prior suggestion needs review.
The ordinary note projection still has at most four entries and 4,096
bytes. Explicit questions and source validity take precedence. This
selection grants no authority and adds no completion requirement.

Checkpoints without a selection keep the previous behavior. Older readers
may drop the new field. Rust clients constructing `TaskProgressProposal`
or `TaskAnchor` with full struct literals must provide `resume_notes: None`
when no selection is intended.

## Provider behavior (strict parsing: garbage is a startup error)

Prompt layout is a provider-independent runtime composition choice. The
default is `agent_contracts::PromptLayout::CurrentStateLast`. Focus,
TaskAnchor and TaskProgress follow the retained execution history with their
original roles. The request exposes current tool schemas. Other capabilities
can be discovered through `capability.manage`. Use the returned
`next_cursor` with the same query and role to read the next ranked page.

For an endpoint that requires the historical placement, or a controlled
behavior comparison, a Rust composition root can call
`agent_compose::compose_with_prompt_layout(config, PromptLayout::Legacy)`;
direct compositions can use `RuntimeServices::with_prompt_layout`.
`compose` also accepts `AGENT_PROMPT_LAYOUT=legacy|current_state_last|protocol_before_context`;
the default remains `current_state_last`, while an explicit
`compose_with_prompt_layout` argument takes precedence over the environment.
Older serialized ModelInput values default to Legacy.
Request metadata names the layout. After final packing, `ModelInput::into_request`
also binds one typed `PromptReuseBoundary` to the retained prefix and tool schemas.
This hint alone adds no vendor parameter and claims no cache hit.

For opt-in transport diagnostics, Rust callers can use
`OpenAiProvider::complete_stream_observed` with a per-call `OpenAiCallObserver`.
It fingerprints the actual HTTP body and reports optional model/cache counters;
it neither changes the payload nor adds a cache setting. Normal Runtime calls
do no diagnostic hashing or storage. See [KV diagnostics](reviews/2026-09-10-cache-live/DIAGNOSTICS.md)
and the [isolated live result](reviews/2026-09-10-cache-live/ISOLATED_REPORT.md).

`OpenAiCallObserver::on_http_error` additionally reports the protocol, HTTP
status, and an optional exact service-reported cache rejection. It exposes no
arbitrary error body and does not change failure/retry behavior. The historical
gateway/model in the September experiment explicitly rejected the breakpoint; see the
[capability finding](reviews/2026-09-10-cache-live/CAPABILITY.md). This feature
remains opt-in and the default does not send caching extensions.

| Variable | Default | Range |
| --- | --- | --- |
| `OPENAI_API_PROTOCOL` | `responses` | `responses` / `auto` / `chat` |
| `OPENAI_PROMPT_CACHE_MODE` | `provider_default` | `provider_default` / `chat_keyed` / `responses_keyed` / `responses_explicit`. Use `OPENAI_API_PROTOCOL=chat` for `chat_keyed` and `responses` for both Responses modes. |
| `OPENAI_ADAPTIVE_CACHE_CONFIG` | unset = off | Strict JSON policy described below; requires confirmed `responses_explicit` |
| `AGENT_PROMPT_LAYOUT` | `current_state_last` | `legacy` / `current_state_last` / `protocol_before_context` / `protocol_before_context_data`; used by `compose` |
| `OPENAI_RESPONSES_REASONING_EFFORT` | `provider_default` | `provider_default` / `none` / `low` / `high` / `max`; a pinned value requires `OPENAI_API_PROTOCOL=responses` |
| `OPENAI_CHAT_THINKING` | `provider_default` | `provider_default` / `disabled`; `disabled` requires `OPENAI_API_PROTOCOL=chat` |
| `OPENAI_GATEWAY_SESSION` | `disabled` | `disabled` / `magpie` / `magpie_opencode`; the last mode also sends `x-opencode-session` for a confirmed Magpie native OpenCode route |
| `OPENAI_CONTEXT_WINDOW` | `128000` | integer ≥ 1024 |
| `OPENAI_MAX_OUTPUT_TOKENS` | `4096` | integer ≥ 1 |
| `OPENAI_CUMULATIVE_BUDGET_FEEDBACK` | `0` | `0` / `1` enables the trusted private HTTP ledger described under bounded autonomous execution |
| `AGENT_MODEL_CACHE_PROFILE` | unset | Strict JSON declaring `mechanism` and `usage_reporting`, at most 512 bytes |
| `OPENAI_TEMPERATURE` | unset = provider default | 0.0 – 2.0 |

### Adaptive prompt caching (explicit opt-in)

`AGENT_MODEL_CACHE_PROFILE` declares the transport's configured cache behavior
for observation. For example, an endpoint confirmed to use automatic prefix
caching with read counters can use the following value.

```json
{"mechanism":"automatic_prefix","usage_reporting":"read"}
```

The supported mechanisms are `automatic_prefix` and `explicit_breakpoints`.
Usage reporting is `read` or `read_write`. The OpenAI-compatible adapter checks
the declaration against `OPENAI_PROMPT_CACHE_MODE`. An explicit declaration
requires `responses_explicit`. Automatic mode uses `provider_default` or a
confirmed routing extension (`chat_keyed` or `responses_keyed`).
An unspecified declaration stays unknown, except that a configured explicit
adapter can describe its known mode. The declaration participates in the
provider profile digest. Other transports expose the same typed data through
`ModelTransport::cache_capabilities`.

`RuntimeHandle::status_snapshot` exposes the declaration and
`usage_audit_pending`. The headless `session_end.cache_observation` object
reports the current session's main-model usage. Its hit ratio uses input with
both input and cache-read counters, and a separate coverage ratio compares
that input with all known input. Missing values are null, estimated usage is
excluded, and invalid cache counters are counted separately. For example,
160 cached tokens over 200 covered input tokens gives an 80% hit ratio. If
250 input tokens were reported in total, coverage is also 80%.

Unknown-usage observation counts include historical cancellation placeholders
that may later receive known usage. `usage_audit_pending` identifies unresolved
journal writes in the current actor. After such a failure, new model admission
and old-checkpoint restore are fenced until the same operation's usage is
successfully recorded. Normal maintenance reports use the existing
`ContextCompacted` event channel. See [TB206 verification](reviews/TB206_PRODUCTION_CACHE_OBSERVATION_20261105.md).

`RuntimeHandle::status_snapshot().cache_diagnostics` and headless
`cache_observation.final_request_diagnostics.snapshot` expose final-wire
diagnostics for the live Runtime's main-model transport attempts. Runtime
attaches the generic `ModelRequest.cache_diagnostics` recorder by default;
adapters populate it only at their final dispatch boundary. An uninstrumented
transport has operations but no observed operations, rather than invented
zero cache misses. This diagnostic lane performs no I/O and changes no payload,
cache policy, retry barrier, budget or permission.

The last attempt reports the exact outgoing body digest, byte size, common
prefix byte lower bound and typed changes for the input, tools, settings,
protocol and selected gateway routing headers. The adapter compares the actual
`x-magpie-session` and `x-opencode-session` fields by digest. A route change is
reported as `routing_changed` even when the body bytes are identical.
Comparisons retain at most 256 one-KiB block digests and 128 input-item
digests, with explicit limits when a change lies beyond the sample. Full-body
digests still establish equality beyond the prefix sample. Diagnostics retain
hashes and counts, and omit header values, credentials and request/response text.

`changes` counts local request differences. `zero_read_contexts` correlates
them only with an explicitly reported zero cache-read count; these are
diagnostic contexts, not proven upstream miss causes. Identical requests can
still report zero reads. Missing/invalid cache counters and bounded explicit
service rejections are reported separately. Routing, expiry, eviction and
upstream tokenization remain unknown without provider evidence.

Each protocol fallback and transport retry is an independent observed attempt.
Pre-dispatch cancellation contributes no wire attempt; an aborted pending
attempt is marked abandoned. These counts describe dispatch observations, not
confirmed provider receipt or billable requests. The snapshot is process-local,
main-lane telemetry sampled separately from the durable journal watermark.
Task or generation changes reset the comparison baseline, and stale operations
cannot replace a newer baseline. Diagnostics are not restored from checkpoints.
The body digest describes the request sent to the configured endpoint. A relay
may transform typed fields before forwarding upstream; those two boundaries
need distinct hashes and an explicit transformation audit.

`protocol_before_context` places the current retained execution protocol before
changing Context, checkpoint observations, catalog and progress. Roles, tool
groups, evidence requirements, GC and input budgets retain their existing rules.
This layout works independently of provider cache extensions.

Every layout renders the current Runtime snapshot (TaskAnchor, TaskProgress
and Focus) as User data. Model-reported interpretations and next actions are
marked as proposals. System messages carry the shared policy and trusted host
facts. `protocol_before_context_data` keeps the same protocol-first placement
and adds the explicit message name `runtime_state` for compatible endpoints.
Core continues to decide permissions, proof validity and durable completion.

The packaged system policy is maintained in
[`default-agent-policy.md`](../crates/agent-contracts/src/default-agent-policy.md).
Operators can append workflow guidance at host startup with
`agent-session`'s `system_policy_file` or `agent-host --system-policy-file PATH`.
The startup policy digest identifies the effective text for that process.
See [the native session guide](AGENT_RUNTIME_SESSION.md#启动时加载工作规则).

For a confirmed Magpie gateway, `OPENAI_GATEWAY_SESSION=magpie` sends the
Runtime's existing isolation/workspace/endpoint/task/lane key in the documented
`X-Magpie-Session` header. It is off by default; keyless requests stay keyless,
no key is inferred from prompt text, and no arbitrary headers are accepted.
Keys over 128 bytes, trimmed aliases, non-ASCII and controls are rejected locally
instead of being clipped by the gateway. The explicit mode participates in the
provider digest and banner; the default digest and request bodies remain as
before. A session identifier is neither permission nor proof of cache residency.
See [Magpie's versioned integration contract](https://github.com/yetone/magpie/blob/v0.1.3266/docs/integrating.md).

For Magpie's confirmed native OpenCode forwarding API, use
`OPENAI_GATEWAY_SESSION=magpie_opencode`. It sends the same existing opaque key
in both `X-Magpie-Session` (local accounting) and `x-opencode-session` (upstream
affinity), with the same validation and keyless behavior. One project can use
the officially documented Go endpoint without editing the global provider:

```powershell
$env:OPENAI_BASE_URL = 'http://127.0.0.1:3425/v1/magpie/native/opencode-go/inference/go/openai/v1'
$env:OPENAI_MODEL = 'deepseek-v4.1-flash'
$env:OPENAI_API_PROTOCOL = 'chat'
$env:OPENAI_GATEWAY_SESSION = 'magpie_opencode'
$env:OPENAI_PROMPT_CACHE_MODE = 'provider_default'
```

This requires an enabled API-key provider with ID `opencode-go` in Magpie;
subscription/OAuth-only providers and restricted gateway keys may refuse the
native API. Such refusals remain visible. No credentials are copied into the
model workspace. The endpoint and mode participate in the serving identity.
Native forwarding preserves the provider response; reporting support remains
a separate host declaration. The four-request production check had 24.44%
cached input, so this configuration is an available route, not a default
performance promotion. See [OpenCode's endpoints and session contract](https://dev.opencode.ai/docs/console/go).

For a confirmed Chat endpoint that accepts `prompt_cache_key`, select
`OPENAI_PROMPT_CACHE_MODE=chat_keyed` with `OPENAI_API_PROTOCOL=chat`. Runtime's
existing opaque key then reaches the JSON body as well. With Magpie, use it
together with `OPENAI_GATEWAY_SESSION=magpie` so both interfaces carry the same
task identity. For example, in a PowerShell launch environment:

```powershell
$env:OPENAI_API_PROTOCOL = 'chat'
$env:OPENAI_GATEWAY_SESSION = 'magpie'
$env:OPENAI_PROMPT_CACHE_MODE = 'chat_keyed'
```

The same fields are accepted in an operator session's `environment` object.
Keyless calls stay keyless. The mode changes the provider profile digest and
banner, requires pinned Chat, and adds only the key: no breakpoints, retention
policy, role changes or extra requests. It does not declare cache reporting;
use the separate host capability profile when reporting support is confirmed.
In TB217, both keyed and header-only requests produced real cache reads, and
both also had misses; body-key support is confirmed, a causal hit-rate gain is
not. [Isolated results and remaining upstream uncertainty](reviews/TB217_CACHE_ISOLATION_AND_CHAT_KEY_20261108.md).

For `protocol_before_context`, Runtime groups optional history eviction into
segments of 4–16 exchanges when send-only headroom is available. Small windows
retain the four-exchange bound; larger windows use approximately one quarter
of their affordable optional capacity, capped at sixteen exchanges. It reserves
up to fifteen already affordable optional slots for subsequent append-only
growth, retaining the latest six exchanges under the normal
projection rule. It never adds capacity or borrows Context's allocation. The
actual candidate is priced again because checkpoint receipts and read-body
projections need not have monotone costs; the final input guard may still
shorten the protocol under pressure. With no spare headroom, other layouts,
or live opaque continuation, the existing greedy projection applies.

Equivalent registered validation-check sets produce a canonical ID enum in
tool schemas. Added/removed IDs still change membership, and changed check
definitions still trigger the existing Core schema/refusal and revision
fences. See [TB208 validation and bounded supplier comparison](reviews/TB208_BUDGETED_HISTORY_CACHE_20261106.md).

Budget preparation uses streaming JSON token estimation and borrowed message
views. ASCII rounding, Unicode whitespace handling, public argument floors,
unknown opaque-state costs and retained-history decisions keep the shared
estimation convention. Known opaque carriers can be omitted from the local
estimate view while their public framing and reported planning floor remain;
the actual messages and provider payload are unchanged. Protocol checkpoint
projection also borrows retained steps instead of cloning full tool receipts
before rendering. Serialization failure saturates the local budget estimate
rather than being treated as zero-cost capacity. These are local preparation
optimizations, not discounts to supplier usage or authority to replay work.
See [TB209 measurements and actual Runtime workflow](reviews/TB209_STREAMING_BUDGET_RUNTIME_20261106.md).

For sufficiently long affordable protocol tails, history selection builds one
exact budget index with prefix costs and checkpoint-receipt costs. The index
borrows the immutable frame and is limited to 8192 steps, 1024 exchange groups
and 4 MiB of serialized frame data. Opaque continuation or potentially shared
native read bodies keep the existing exact renderer. Small tails also avoid
index construction. Selection still stops at the first over-budget candidate;
receipt changes make binary search over assumed monotone costs unsafe.
See [TB210 history preparation and completion validation](reviews/TB210_LONG_CHAIN_BUDGET_AND_COMPLETION_20261106.md).

For a measured DeepSeek Flash Chat profile, set
`AGENT_PROMPT_LAYOUT=protocol_before_context` to select the protocol-first
candidate. TB205 compared equal messages and tools in a bounded synthetic
state-lookup workload with thinking disabled. Reported token-weighted cache
hits increased from 18.30% to 40.69%, with 24/24 correct answers across both
arms. Median request latency did not improve. See the
[real cache comparison](reviews/TB205_REAL_CACHE_EFFECTIVENESS_20261104.md)
for the configuration, interruption, accounting and validation scope.

For an endpoint whose Responses explicit mode, 30-minute TTL, zero-breakpoint
semantics and pricing have been confirmed, `OPENAI_ADAPTIVE_CACHE_CONFIG` enables
the rolling planner. A Rust root can instead use
`OpenAiProvider::with_adaptive_prompt_cache(OpenAiAdaptiveCacheConfig)`.
It uses at most three breakpoints: static fallback, a matching previous endpoint,
and worthwhile growth before the first live continuation carrier. The adapter
normalizes supported text blocks, validates final wire mappings, and freezes one
payload outside the retry loop. A missing Task session or valid protocol proof
produces an explicit zero-breakpoint request.

Previous prefix candidates are compared within the same task, lane, provider
settings and selected route. A body routing key participates when
`routing_key_confirmed` is enabled. An active gateway session also participates
through its mode and the key selected for its headers. A local key unused by
both routes leaves the prefix identity unchanged.

The following is a **configuration example, not a statement of local relay
support or prices**. Each rate and ceiling must match the configured service:

```json
{
  "routing_key_confirmed": false,
  "policy": {
    "read_rate_ppm": 50000,
    "write_rate_ppm": 1250000,
    "hit_probability_lower_ppm": 500000,
    "input_ceiling_tokens": 262144,
    "task_premium_budget_microunits": 4000000000000,
    "min_prefix_bytes": 4096,
    "max_prefix_bytes": 2097152
  }
}
```

Rates use ordinary input price = 1,000,000. Budget units are millionths of an
ordinary-input token's price; the example allows 4,000,000 token-equivalents of
extra write premium per Task, not 4,000,000 input tokens or a dollar amount.
`input_ceiling_tokens` must cover the declared provider window and is reserved
for **every allowed retry**, without an expected cache-read discount. This is a
configured service bound, not a measured tokenizer result or a supplier-side
limit imposed by this client. `min_prefix_bytes` is a local heuristic, not a
claim that the provider's cacheable-token threshold has been met.

The planner retains at most eight body-free anchors, 32 structural observations
per prefix class and eight comparable cost rows. It permits at most two natural
request bootstrap writes, then uses a conservative survival estimate and the
configured hit lower bound. Three confirmed write-only misses, a full cost
window above 102% of uncached-equivalent input, or missing/conflicting write
accounting pause optional writes while normal task requests continue. No
prewarming calls are made. Unknown attempt reservations are retained. Once a
logical request finishes, only retry slots that never started release their
reservations. A preparation discarded before any attempt also returns its
bootstrap credit without pausing writes; started attempts with missing usage
remain reserved and pause optional writes.

Responses `cache_write_tokens_details.ttl_30m_tokens` and `ttl_12h_tokens` are
preserved under `ModelUsage.cache_write_tokens_by_ttl`; absence stays unknown.
The short-TTL controller requires consistent total/read/write/TTL counters and
does not treat cache misses as charged writes. A live Task's price-policy change
pauses writes instead of resetting its budget. Task checkpoints save the cost
ledger, not anchors, prompt bodies or KV. Cold restores start with optional
writes paused, since an older checkpoint cannot rule out later charged calls.
An explicit restore inside the same live Runtime keeps the greater observed
Task cost and bootstrap counts, and pauses optional writes. Previously prepared
requests share that retained cost floor during late settlement. A checkpoint
that omits a live Task with observed cache-budget history is rejected before
Core or Context mutation. The [generic cache design](reviews/TB204_GENERIC_PROVIDER_CACHE_DESIGN_20261104.md)
describes the current adapter limits and the next implementation stages.
Existing default profiles and old layouts keep their previous wire behavior.

Sampling is an **explicit operating point**: unset means the declared
provider-default (recorded as such in the profile digest); set means the
temperature field is pinned on every wire request under both protocols.

Responses reasoning is also explicit: `provider_default` sends no `reasoning`
field and preserves historical profile digests; a pinned value sends
`reasoning: {"effort": "<value>"}` and changes the profile digest. Unsupported
values/protocol combinations fail at startup; model-specific support is still
the endpoint's responsibility. Rust callers can select the same setting with
`OpenAiProvider::with_responses_reasoning_effort`.

`OPENAI_MAX_OUTPUT_TOKENS` is a per-request generation limit and output reserve;
it is separate from a host's lifetime input/output allowance. Native validates
that the output reserve fits its request encoding and leaves usable input room
inside the declared context window, including when the input margin is zero.
The bounded runner's `request_budget_policy(...)` derives request, reported-usage
and packing declarations together; Native environment and relay limits read
that checked plan. Admission rejects stale derived values or a mismatch between
the two consumers. A trusted frozen profile must explicitly select a different
request budget; editing an already prepared plan or a model-reported output-limit
reason does not authorize a larger request, replay or lifetime budget increase.

Autonomous requests also receive a budgeted preparation note before the first
model decision. It declares the transport's per-request output cap and suggests
persisting small complete code/report parts with revision-checked edits. The
new-text character target is `clamp(max_output_tokens / 4, 64, 2048)`, a planning
hint rather than a tokenizer guarantee. Tool JSON shares the generation cap;
clipped calls do not execute. The note is included in focus and final packing
costs, and neither changes total admission budgets nor authorizes a retry.
See [TB213 actual long-output results](reviews/TB213_APK_LONG_TASK_20261107.md).

Responses incomplete-response diagnostics are shared across configured models
and gateways. `WireResponseObservation.incomplete` carries a typed, allowlisted
reason plus a reason-state label; missing model or usage fields do not suppress
this terminal observation. Unknown reason text is omitted. A strict relay may
send `X-Relay-Incomplete-Reason` with its existing `usage_unknown` stop; the
provider accepts that diagnostic only from the exact configured endpoint with
relay retry authorization enabled, and exposes it through
`WireHttpErrorObservation.relay_incomplete_reason` and the failure message.
The diagnostic does not authorize retries, enlarge token/time limits, settle
uncertain usage, execute partial tool calls, or complete the persistent Task.
`usage_present` reports the presence of an object, not its validity or finality.
The bounded relay retains `response_incomplete_reported_usage` as a separate
diagnostic snapshot: at most the standard input/output/total/cache/reasoning
integer counters, with an absent/partial/invalid/observed state. Unsupported
values and arbitrary text are omitted; inconsistent relationships are marked
invalid. These reported counters do not settle the attempt or release unknown
reservations, even when both input and output counts are present.

The bounded relay also exposes an explicit
`responses_tool_item_id_policy`: `strict` is the default;
`recorded_call_id_alias` accepts a call-ID reference only when the same output
index has an already recorded, unique item-ID/call-ID pair and all snapshots
agree. The policy requires buffered local Responses, durable accounting and
strict retry authorization; it cannot be combined with missing-ID generation.
It preserves call IDs, arguments and Core permission checks. Receipt and ledger
record the effective policy, conversion count and identity conflicts. The
legacy `normalize_magpie_tool_item_ids` spelling remains a compatibility input;
new configurations use the protocol policy and do not select it from model names.

Chat thinking uses a separate, explicit extension: `OPENAI_CHAT_THINKING=disabled`
sends `thinking: {"type": "disabled"}` on every Chat request. The default sends
no `thinking` field and preserves the historical wire and profile digest.
The disabled setting changes the profile digest and appears in the startup
banner; unsupported values or `auto`/`responses` combinations fail at startup.
An endpoint rejection remains an error, with no parameter removal or protocol
fallback. Rust callers use `OpenAiProvider::with_chat_thinking`.

For a DeepSeek Chat tool loop, explicitly select `OPENAI_API_PROTOCOL=chat`
and `OPENAI_CHAT_THINKING=disabled`, leaving Responses reasoning unset.
DeepSeek currently enables thinking by default and requires full
`reasoning_content` history on subsequent requests carrying tools. This adapter
does not implement that history contract, so an explicit `enabled` setting is
not offered. Provider-default remains unchanged and does not assert that every
endpoint's default is compatible. See [DeepSeek's thinking mode documentation](https://api-docs.deepseek.com/guides/thinking_mode/).

For DeepSeek Flash, the currently documented model is `deepseek-flash` at
`https://api.deepseek.com`, with a native Responses endpoint. The bounded cache
comparison pins reasoning to `none`, which DeepSeek documents as disabling
thinking, and uses `provider_default` caching. DeepSeek learns shared prefixes
automatically, so its comparison includes three distinct state changes per
layout. See [DeepSeek's Responses reference](https://api-docs.deepseek.com/api/create-response/)
and [cache rules](https://api-docs.deepseek.com/guides/kv_cache/). The test runner
`docs/reviews/2026-09-10-cache-live/run_deepseek.py` accepts a process-local
`DEEPSEEK_API_KEY` or stdin and never writes it into the workspace configuration.

`responses_explicit` is an operator declaration that the configured endpoint/model
supports Responses content-block caching; compatibility URLs and model aliases do
not enable it automatically. With a valid common boundary, the provider adds one
`prompt_cache_breakpoint: {"mode":"explicit"}` to the last retained evidence
message (or policy for Legacy), and `prompt_cache_options: {"mode":"explicit"}`.
Every message, its role, the complete current directive and tool definitions are
still sent. A missing/stale hint sends the ordinary full request with no cache
fields. Unsupported endpoints fail visibly; parameters are not silently removed
and retried. Rust callers can select the same mode with
`OpenAiProvider::with_prompt_cache_mode`. Explicit mode changes the provider profile
digest; default mode preserves the historical digest. TTL and cache routing keys
are left to the provider. See [boundary implementation and live check](reviews/2026-09-10-cache-live/BOUNDARY.md)
and the [official Responses caching guide](https://developers.openai.com/api/docs/guides/prompt-caching).

## Serving identity

Every run prints the provider profile banner and persists the digest
into every checkpoint's run metadata:

```
provider profile: <model> @ <base_url> protocol=responses context_window=128000 max_output_tokens=4096 sampling=provider-default prompt_cache=provider_default responses_reasoning=provider_default chat_thinking=provider_default digest=0123456789abcdef…
```

Two runs compare operating points by comparing `provider_profile_digest`.
It is SHA-256 over the canonical identity JSON and contains no key
material. See [`COMPATIBILITY.md`](COMPATIBILITY.md) for the schema.

## Runtime switches (composition root)

### Retained user directions

Ordinary dialogue is the primary input. Runtime retains the current source plus
up to 32 prior sources per Task, using the existing sealed input artifacts (or
bounded inline storage when no artifact workspace exists). The aggregate bound
is 1 MiB, with the existing 256 KiB limit per input. Original source bodies stay
User messages, in chronological order, ahead of changing Context and progress.
They are charged to the final input budget. The retention bound does not promise
that every source set fits the configured model window.

Exact repeated bodies retain their newest occurrence. Only a complete,
digest-checked short continuation such as `continue`, `go on`, `继续` or
`继续执行` is omitted from prior history. No semantic summarizer chooses which
requirements to discard. Capacity exhaustion, missing artifacts and mismatched
digests fail visibly; they never silently erase an earlier requirement. Legacy
checkpoints explicitly report incomplete prior coverage.

When a complete current source already exists, exact short continuation dialogue
keeps that source, execution/management revisions and completion repair intact.
The original dialogue is still persisted, ingested and acknowledged as Dialogue;
its exact text remains the Turn's User message. The current source is additionally
provided in this request's original-source prefix, without moving it into the
persistent prior list. Thus 32 prior plus current, or exactly 1 MiB of retained
sources, can still accept `继续执行`. A genuinely new source can still exceed the
bound and requires explicit retirement or replacement. Typed continuation and
explicit replacement (even with `continue` as the replacement) keep their own
semantics; legacy state without a complete current source is not inferred from
its display preview. The retention bound does not override the model input window.

The native TUI supports `/requirements` to inspect source IDs and previews,
`/requirements replace <text>` to replace the retained set, and
`/requirements forget <input-id>` to retire one prior source. The corresponding
RuntimeHandle methods are `user_directions`, `replace_user_directions` and
`forget_user_directions`. Edits require an idle active Task, its current management
revision and Core approval. The current source is replaced explicitly rather
than forgotten. Retiring a source does not delete its historical artifact.
These operations are not model-routable tools and do not modify tool grants or
automatically convert natural language into TaskAnchor constraints.

The management revision is persisted in `TaskDirectiveHistory` independently
of execution's directive revision and validation evidence. Live restore rebases
its process-local high-water mark so an old management view cannot become valid
again after a rollback or diverging branch. Legacy checkpoints default the new
field to zero; callers must read a fresh view before editing.

The live-restore floor is a bounded process scalar observing successful source
installs and retirements, including changes whose checkpoint subsequently fails.
It survives completed-task hot eviction without retaining an unbounded TaskId
history. A fresh cold Actor keeps the checkpoint's stored management revision.
Execution revisions and validation evidence are not rebased for management CAS.

With a CheckpointStore, explicit retirement and replacement acknowledge success
after the existing safe-point path actually persists the edited source set.
This includes the automatically configured artifact-workspace store. An edit
that fails to persist can already be applied in memory: the error and checkpoint
debt remain visible, continuation is fenced, and callers must inspect fresh state
rather than replaying the old edit. Without a store, in-memory management stays
available and does not claim durability. A pending idle edit commit rejects new
dialogue or steering before ingest; normal in-turn queuing keeps its existing rules.

Ordinary exact continuation also passes the existing continuation durability
gate before Context prepare or ingest. A failed source-edit checkpoint cannot
be bypassed with plain `继续` when default durable admission is disabled. A
read-only capture alone is not a durable ACK; recovery must use the actual
checkpoint write/load/restore path. New substantive input keeps its existing
admission policy rather than being silently reclassified as continuation.

SimpleContextEngine omits optional same-Task UserMessage copies when Runtime
supplies complete retained coverage. Pinned and prompt-required evidence keeps
its existing rules. Context receives coverage metadata without another copy of
the source bodies; Runtime independently renders and budgets those bodies.
Each source is a separate stable User message, preserving old message boundaries
when a later source is appended. Explicit edits invalidate affected prefix proofs.

When the complete current directive is already the Turn's User message, an exact
matching Focus query is omitted from the Focus frame. Independent queries,
including differences in whitespace, keep their full projection. Goal, phase,
active entities, TaskAnchor and TaskProgress retain their own meaning. Runtime
uses `focus_frame_tokens_with_input` to reserve the same projection before
Context selection and during budget repacking; per-layer counters price that
actual frame. The three-argument `focus_frame_tokens` remains a conservative
standalone estimate when no complete current input is supplied.

Task purpose text is projected as User-owned purpose, ahead of retained user
directions, rather than copied into System instructions. If its complete bytes
already occur as the current or a retained original User source, that body is
shared. Prefix similarity and truncated goal text do not prove equivalence.
TaskManager keeps the original goal and revision; approved structured constraints
and execution facts retain their own roles. After explicit source edits, retained
Context observations and summaries are labeled historical evidence, preventing
them from silently reinstating retired requirements while preserving required
audit bodies and unresolved legacy evidence.

Restore protects at most 64 named sealed-run candidates for the existing
32-slot artifact-tool lineage. Additional unique typed runs are counted in
`RuntimeStatusSnapshot.restore_evidence_omitted_runs` and the optional
`RestoreEvidenceDegraded.omitted_runs` event field; old events without that field
are unreported, not zero. An invalid restore preserves the previous degradation
facts. Runtime can still read validated task-owned user sources through their
exact source run, even when that run is not admitted to general artifact tools;
unknown runs remain denied. The counter grants no reading authority.

The platform snapshot and restore response expose optional omitted-run counts
only with negotiated `work.restore-evidence-coverage.v1`. Profiles without this
feature keep the legacy strict-client payload shape. A missing counter is unknown;
an empty named sample alone is not proof of complete admission. The stock host
profile currently does not enable this additional feature; Rust status and TUI
events report the fact directly. The matching .NET fields are nullable unsigned
counts and preserve old fixture shapes when unreported.

When a selected complete UserMessage has exactly the same bytes as a complete
User text already emitted in this request, Runtime may render a
`user_text_reference` with digest, size and the actual User witness location.
The original Context item ID, kind, scope and semantic state remain in its
header. This shares text, not the identities of two user events. Partial or
file-stamped items, Summary/Error and absent or changed witnesses stay literal.
The original stored Context body is untouched. Runtime supplies up to 64
body-free `ContextUserTextProjectionCost` hints from the same actual User
witness generator for initial and repacked queries. SimpleContext uses the
exact digest/bytes/original-token match for complete non-file UserMessage
selection, including required, pinned and continuation paths. The estimate
includes the reference text and 64 tokens of frame reserve; conflicting valid
estimates use the largest cost. Absent, changed or invalid witnesses retain
raw pricing, and final assembly rechecks the actual witness. This does not
merge event IDs, authorize external residency, revive semantic terminals,
create file-body coverage or guarantee lower billed input.

Restored protocol windows are kept as an antichain when a verified complete
same-version superset can replace selected smaller windows. Runtime first
accounts for the released bytes/slots, then applies the existing four-row,
16 KiB per-row and 32 KiB total limits. Failed, clipped, stale, different-version
or incomparable windows cannot evict required data; raw history remains intact.

### Lossless directory receipt projection

Native `fs.list` opts complete successful receipts into a deterministic wire
representation when factoring common line prefixes and suffixes saves at least
256 bytes and 32 estimated tokens. The JSON `fs_list_lossless_v1` capsule retains
every middle string and its multiplicity; reconstruct each line as
`prefix + middle + suffix`, then join with newlines. Eligibility also requires
trusted read-only facts, matching resource revision and exact raw-body SHA-256,
16–2,000 complete entries and no artifact or truncation. Partial, failed or
untrusted receipts stay literal. Stored observations stay byte-for-byte intact.

The representation is selected on first exposure and kept stable on later
rounds. Context may reference the exact retained lossless witness in the same
request, avoiding a second full payload. This does not create file-body coverage,
refresh evidence or grant permission. Provider cache policy and pricing are
independent; a stable prefix alone does not establish a cache hit or lower bill.

### Flags and maintenance budgets

| Flag | Default | Effect |
| --- | --- | --- |
| `--read-only` | off | Every write/process call is denied by policy; cannot combine with `--grant` / `--grant-file` or `--restore`. |
| `--grant=<JSON>` | none | Standing grants for write/process tools; revoke with `/revoke <grant-id>`. |
| `--grant-file=<path>` | none | Same grants from a JSON object or array (repeatable; combined cap 16). Fail-closed if missing/invalid. Also valid for the TUI. |
| `--jsonl-out=<path>` | stdout | Headless: write JSONL to a file instead of stdout. Requires `--prompt` or `--continue`. |
| `--prompt=<text>` | unset | Headless: one user message (`-` reads stdin). JSONL events on stdout unless `--jsonl-out` is set. |
| `--work` | off | Headless long-task entry (same composition as TUI `/work`). Requires `--prompt`. |
| `--continue` | off | Headless: continue the restored/active task's stored directive. Cannot combine with `--prompt`. |
| `--max-rounds=<N>` | runtime default (16) | Finite model-round budget for one execution segment (TUI, headless and the Platform host). Counts MODEL decision rounds, not tool calls; all entries share one strict validator (`agent_compose::parse_max_model_rounds`) and there is no unlimited value. For N > 1 the last decision is reserved for a text-only final response reporting results and unfinished work, within N total calls; this never establishes task acceptance. N = 1 retains single-decision probe semantics. The model sees the remaining budget, and the host reports the effective value — and whether the operator set it — on every `work.snapshot`. |
| `--restore=<path>` | none | Cold resume; validates the checkpoint before any mutation. Accepts envelope artifacts and legacy raw JSON; bare artifact names resolve inside `checkpoints/`. |
| `--effect-reservation-journal=<path>` | `<state>/authority/broker-reservations.jsonl` | Persistent reservation barrier for crash reconciliation. |
| `--context=dynamic\|append\|rolling\|service` | `dynamic` | Context engine selection. `service` spawns the sidecar and stays experimental. |
| `defer_proof_refresh` / `shadow_context_frame` (compose flags) | legacy flag off / shadow off | Proof refresh always runs outside the Actor; `defer_proof_refresh=false` and `--defer-proof` remain accepted for compatibility. Cancellation retains the verifier until cleanup is confirmed. Shadow Frame remains compose-only. |

## Context policy (engine)

`--context` selects the engine: dynamic working set (default, the C
baseline), append-only (A), rolling summary (B), or the process-boundary
adapter (`service`, experimental). Retention/GC parameters are frozen
measurement surfaces — see [`CONTEXT_LIFECYCLE.md`](CONTEXT_LIFECYCLE.md).

## Maintenance admission

| Variable | Default | Meaning |
| --- | --- | --- |
| `MAINTENANCE_MAX_CALLS_PER_MAINTAIN` | `4` | Maximum compactor calls admitted in one maintenance window. `0` disables the attached compactor. |
| `MAINTENANCE_MAX_TOKENS_PER_MAINTAIN` | unbounded | Stop admitting new calls once cumulative observed/estimated input plus output reaches this threshold. `0` disables the attached compactor. |
| `MAINTENANCE_COMPACT_FAILURE_BACKOFF` | `4` | Matching source opportunities withheld after a failed compaction; a changed task/source clears the backoff. `0` permits the next eligible opportunity immediately. |

For `rolling`, the window is one maintain pass. For `dynamic`, episode
distillation also runs inside `ingest(UserMessage)`: calls since the previous
maintenance report share the same window, and a successful maintain closes it.
GC, checkpoint capture and in-place restore do not replenish Dynamic admission.
Repeated unrelated maintain calls do not consume its same-source backoff.
Append and service engines do not attach this composition-root compactor.

The token threshold is checked **before the next call**, using completed usage;
one running call may overshoot it. It is not a per-request output limit, a
supplier billing guarantee or a whole-task spending cap. Under a finite Dynamic
threshold, unknown usage or retry counters indicating a usage lower bound also
block further calls in that window. Default token admission remains unbounded.
The call count covers logical compactor invocations; transport retries keep
their own existing limits.

Dynamic budget/backoff deferral creates no summary card and claims no source
coverage. Raw sources follow their existing lifecycle; they are not deleted or
permanently pinned by the budget gate. The report's optional
`episode_distill_deferred_sources` counts withheld source occurrences, and
`episode_distill_budget_exhausted` distinguishes budget exclusion from backoff.
These fields are omitted when zero/false. Deferral does not schedule automatic
provider retries. Interrupted calls retain their live admission and surface
unknown usage at the next maintenance report, even after in-place rollback.

This admission state is local to one engine lifetime. Cold startup creates a
new window; the provider attempt ledger remains responsible for durable billing
and unknown reservations. Direct library construction through
`SimpleContextConfig::default()` preserves its historical unbounded admission
and zero backoff; the production composition root supplies the host limits above.

## Checkpoints

`/checkpoint` (or the automatic safe points) writes to
`<state>/checkpoints/` as envelope artifacts with count/byte retention
(32 files, 64 MiB). `/restore` verifies the envelope checksum (or decodes
legacy raw JSON) and validates the payload **before** any mutation. A
fresh workspace reports "no checkpoints yet"; the store directory is
created on first save. Payload version is
`RUNTIME_CHECKPOINT_VERSION = 4`; other versions are rejected — see
[`COMPATIBILITY.md`](COMPATIBILITY.md).


## Original long-task execution profile

The benchmark runner accepts
`--execution-profile=next-long-6.1-sol-high-default-v1` only during fresh
preparation. It pins `gpt-6.1-sol`, Responses `high`, explicit `default` and
the original loopback 8317 route. The prepared plan binds the profile and
runner hashes; execution selects from that plan. Legacy preparation keeps
its existing model and behavior. This switch does not change product defaults.

The new profile requires the fixed eleven-controller inventory, matching
current/frozen SHA256 values and trusted module/package paths. Windows and
Linux host admissions bind the plan, runner and profile. The systemd worker
and runner use `-B -X pycache_prefix=<out>/private-source-pycache`, refusing an
existing file, directory or symlink; the Harbor child inherits that prefix
with bytecode writes disabled. `-B` alone does not prevent old pyc reads.

Use explicit verified `--source-relative` and `--binary-relative` values:
the historical runner defaults may no longer exist. The original task,
judge, grant template and 400-decision/460-forward/16M-input/3276800-output
eight-hour window stay fixed. Grants are generated and frozen at actual
preparation time and are never silently renewed. Preparation is supplier-free;
starting a full paid window still needs its concrete authorized scope.
See [TB162 launch preparation](reviews/TB162_PROFILE_BOUND_LONG_TASK_PREPARATION_20261026.md).


The separately selected `next-long-luna-high-priority-v1` benchmark profile
pins `gpt-6-luna`, `high` and explicit `priority` through the original 8317
route. It binds the ten common controllers plus `luna_long_profile.py`;
the Sol profile continues to bind `next_long_profile.py`. The registry is
host-owned, and mixing profiles or stripping the selector is rejected.
Both retain the same original-task grants, token/time/retry caps and source
isolation. Requested priority and the response's reported service tier are
separate facts: a default or missing response field does not establish the
requested acceleration or any price multiplier. See
[TB164 actual full-window run](reviews/TB164_LUNA_PRIORITY_ORIGINAL_TASK_RUN_20261026.md).


## Long-task entry and turn boundaries

### Persistent operator sessions

`agent-session` keeps one Runtime alive for an explicitly configured project
and session. Project files and runtime state have separate absolute paths;
select another settings file to select another project/session. It uses the
ordinary product composition, RuntimeHandle and Core authority. Settings are
read once from an operator file outside the workspace/state; model-produced
workspace files and stdin commands cannot replace grants or provider settings.

```text
cargo build --offline -p agent-tui --bin agent-session
agent-session --settings=D:/AgentSettings/project-session.json --check-settings
agent-session --settings=D:/AgentSettings/project-session.json
```

For a configured project, submit a goal directly to the native agent:

```text
agent-session --settings=D:/AgentSettings/project-session.json --goal="Complete the requested project work and its verification."
agent-session --settings=D:/AgentSettings/project-session.json --goal-file=D:/Briefs/task.txt
```

These modes submit one complete user instruction, then Runtime owns its model
and tool loop. A closed caller stdin does not cancel the goal. The client waits
for a typed, settled Runtime state; ordinary final text is not completion.
Persistent completion exits 0. A yielded, failed or budget-stopped goal exits 2
with its checkpoint retained; output or cleanup failures remain errors.
`goal_started` and `goal_result` records identify the task and outcome. The
original JSONL mode remains available for a live bidirectional session.

`--goal-file` accepts bounded UTF-8 text, never control commands or new grants.
The full instruction is retained; only the task's display purpose uses its
first line, bounded to 256 characters. `--check-settings` may accompany either
goal option and does not start it. Its output includes the selected transport
recovery limit, so a disabled recovery setting is visible before admission.

Point the configured provider directly at a local gateway when desired; no
external controller or credential relay is required. Native decision/deadline
limits and Core usage audit still apply. Relay-specific cumulative token/fee
gates apply only when that optional transport is actually on the call path.

`--check-settings` checks bounded settings and the immutable verification
table without creating project/runtime state or calling a model. The optional
`env_file` references a provider credential file outside the workspace;
`environment` holds allowlisted settings and accepts no inline API key.
Environment changes apply only to this child process. A minimal settings file:

```json
{
  "schema": "agent.session.v1",
  "workspace": "D:/Projects/example",
  "state_dir": "D:/AgentSessions/example/default",
  "env_file": "D:/AgentSettings/provider.env",
  "max_decisions": 100,
  "timeout_secs": 3600,
  "transport_recoveries": 3,
  "environment": {
    "OPENAI_MAX_OUTPUT_TOKENS": "16384",
    "OPENAI_RETRY_ATTEMPT_LIMIT": "2",
    "OPENAI_RETRY_REQUIRE_USAGE": "1",
    "AGENT_PROMPT_LAYOUT": "protocol_before_context"
  }
}
```

Effects default to read-only. An operator can explicitly supply bounded
`grants`, `always_loaded_tools`, `required_tools`, and the existing trusted
`recipes`/`domains` table in that file. `require_verified_completion=true`
requires nonempty `criteria[{description,domain}]` bound to that table; it
uses the existing EvidenceRequired anchor and current proof gates. The
default remains OperatorClosureOnly.

A nonempty `always_loaded_tools` sets the complete pinned tool list. Use
`required_tools` for an additional task requirement such as
`"required_tools": ["code.symbols"]` with the default pinned list. Runtime
checks the task requirement before sending the model request.

`disabled_tools` optionally excludes up to 32 exact optional builtin names
from this session's catalog before Runtime starts, for example
`"disabled_tools":["edit.patch","edit.replace"]`. The default is empty.
Names that are required or always loaded are rejected; dispatcher-protected
tools such as `verify.run` cannot be excluded either. Unknown optional names
fail startup. Excluded tools cannot be loaded through catalog control, and the
model command channel cannot change this host setting. Every remaining effect
still passes the same Core gates; excluding tools does not grant a substitute
permission. Use the tool set appropriate to the project or review task.

Native UTF-8 file reads and writes report `file_text_chars`: Unicode scalar
values in the whole raw revision, including line terminators. This differs
from UTF-8 byte count and remains file-wide on partial reads; it does not claim
that the whole body was delivered. `revision` and the explicit `sha256` metadata
are the raw file-content SHA-256. Pagination, revision preconditions and
coverage acknowledgements retain their separate meanings.

`retain_settled_probe_failures=true` additionally requires
`require_verified_completion=true`; it is off by default. After current
trusted evidence covers every declared goal criterion, native known-exited
`process.run`/`shell.exec` failures unlinked to validation may remain as
history. Records are retained. Failed validation, timeouts, pending/unknown
work, obligations, stale evidence, open loops and Core recovery fences still
block completion. A model cannot enable this host option.

Commands and replies use JSONL; each request has a correlation `id` and a
`command` object. Starting a task once and continuing that exact Task are
different operations:

```json
{"id":"start-1","command":{"op":"start","goal":"inspect the project","instruction":"Read the supplied brief and perform the authorized work."}}
{"id":"status-1","command":{"op":"status"}}
{"id":"save-1","command":{"op":"checkpoint"}}
{"id":"cancel-1","command":{"op":"cancel","task_id":"<observed-task-id>"}}
{"id":"restore-1","command":{"op":"restore","artifact":"<acknowledged-checkpoint-artifact>"}}
{"id":"continue-1","command":{"op":"continue","task_id":"<observed-task-id>"}}
{"id":"shutdown-1","command":{"op":"shutdown"}}
```

`steer` accepts an observed `task_id` and `instruction`. Replies report
acceptance/refusal; task completion comes from Runtime state and its durable
CompletionRecord. A timed-out reply explicitly has unknown outcome and must
be followed by a query. Event gaps require resync; they do not cancel the
task. `restore` accepts an acknowledged artifact in the selected store,
waits on typed cleanup readiness, and uses the public complete restore path.
The process-local autonomous owner still fences cold restoration from
minting a replacement budget.

`transport_recoveries` is a 0..8 host choice, default 3 for autonomous execution.
An explicit 0 disables it. After a
retryable pure model-transport failure, Runtime first records reported or
unknown usage, then may reserve a fresh decision in the same Task. Rejected
partial calls never enter the tool queue; accepted work, decision spending,
the original deadline and unknown charges remain. Its spent counter is in
the live-owned autonomous budget and the exported checkpoint. Cancellation,
permanent failures, Core recovery fences and exhausted limits still stop.
`OPENAI_RETRY_REQUIRE_USAGE=1` separately requires reported usage for both
transport retries and format regeneration; it does not enable unknown replay.
The provider's `OPENAI_RETRY_ATTEMPT_LIMIT` is a separate per-request setting.
Setting it to 1 also disables the provider's tool-argument format regeneration,
even when Runtime transport recovery is 3. A value of 2 enables the existing
single format regeneration before acceptance, subject to its usage and replay
guards. Persistent malformed arguments and damaged wire events still fail
closed; Runtime does not reinterpret them as transport outages.

For autonomous long tasks, Runtime now begins advisory delivery convergence
with approximately one quarter of decisions left, bounded by a minimum of
five and maximum of 128 decisions. Small tasks retain the five-decision margin.
This directs remaining work toward requested artifacts, self-review and real
final-consumer checks; it neither increases budgets nor grants completion.
`proposed_check_gaps` describes model-proposed checks only. Zero such gaps does
not establish coverage of the user's complete goal.

The shared agent policy asks it to distinguish declared configuration,
packaged presence, inference and observed execution, and to bound claims to
the scope actually inspected. Before delivery it should reread artifacts,
resolve summary/detail contradictions and check referenced paths. A structural
verifier covers its checked dimensions; it does not certify every prose claim.
This guidance adds no acceptance evidence or permission of its own.

Runtime also projects a bounded advisory after at least three known-exited
successful ordinary commands return the same output artifact under the same
observed invocation form, even across intervening edits. The last 24 retained
results are examined; pending, unknown, failed or validation-linked commands
do not supply that success pattern. The owning run/task and native arguments,
program and cwd correlate observations; each call's approval scope remains
separate. The User-layer hint adds no failure, completion blocker, acceptance,
retry grant or suppression of requested work.

Python tool stdout/stderr default to UTF-8 when no explicit inherited encoding
is set. Explicit environment removals and overrides keep their normal priority;
provider credentials remain stripped from tool children. Only actual validation
invocations should carry `validation_check_id`/`validation_scope`. Omit those
fields for environment setup, extraction and file generation. A failed command
explicitly linked to a declared check remains unresolved until real repair;
later unrelated exit-0 work does not erase that evidence.

`process.run` has no stdin protocol and starts with null stdin. It cannot
consume the operator command pipe; interactive process input belongs to the
task-owned `process.session` channel.

A fresh headless `--task-goal` gives `task.manage` the same bounded
PreferSurface demand as `/work`/`--work`, alongside operator-declared
MustSurface tools. Existing management demand keeps its strength and reason.
`/work` merges into an existing demand set through the actor-owned CAS; a full
32-entry set stays intact and reports a notice instead of growing or replacing
caller entries. Restore preserves its saved requirements. Schema exposure is
not an execution grant, and plan entries are not verification receipts.

By default these entries start one task turn. An ordinary model final ends
that turn; headless CLI retains the open task and exits. Under
OperatorClosureOnly, ordinary final and exit0 do not close the persistent task.
See [TB165 review](reviews/TB165_LONG_TASK_AGENT_REVIEW_20261026.md).

### Revision-checked JSON node edits

The optional builtin `edit.json` tool replaces existing RFC6901 pointers under
an exact `fs.read` `base_revision`. Supply `hunks[{pointer,new}]`, where `new`
is a JSON value encoded as a string; at most 16 replacements are staged
atomically through the ordinary workspace transaction, Host effect binding
and Core approval/commit path. A missing pointer or stale revision refuses
the complete batch. The current slice supports integer JSON numbers, strings,
objects, arrays, booleans and null; duplicate keys and non-integer/out-of-range
numbers are refused to avoid silent data loss. Formatting and key order may
change. Catalog availability is separate from loading or permission.

The optional `edit.append` tool appends one complete UTF-8 chunk under the
exact current `base_revision`, with 1–8192 characters per call and the existing
Workspace mutation limit for the resulting file. It preserves prior bytes,
adds no implicit newline, and returns the new revision without repeating the
old body. Start with `fs.write`, then carry the returned revision into each
append. A stale revision refuses the entire append; inspect the current tail
before deciding whether it is still missing. Preparation, rollback, permission
and commit use the ordinary Workspace/Core effect path.

On Windows, clean ordinary tool child environments preserve `SystemRoot` for
OS library initialization, including Python asyncio/SSL imports, and ordinary
`TEMP`/`TMP` locations for JVM/native temporary libraries. Explicit
removals and overrides still take precedence; application configuration and
credentials follow the original clean-environment policy. This is separate
from the process-tree cleanup helper's restricted environment below.
See [TB213 JSON/Core and clean-child checks](reviews/TB213_APK_LONG_TASK_20261107.md).

### Explicit bounded autonomous execution

Add `--autonomous` to a fresh headless `--prompt` invocation to review up to
two unclassified model finals inside the same Task, Turn and Native process.
The mode is off by default. It uses the existing `--max-rounds` decision cap
and `--timeout-secs` host deadline; review never resets either limit.
`RuntimeHandle::enable_autonomous_execution` offers trusted hosts 1..=8
reviews and a 100ms..24h admission window, configured before creating tasks.

Hosts that explicitly require durable verified completion can instead call
`RuntimeHandle::enable_autonomous_execution_until_verified_completion` with
the same bounded policy. In that mode, `ready_for_review` is refused with a
typed `verified_task_completion_required` fact and guidance to use the normal
`task.complete` gate. The target neither changes the Task's completion policy
nor grants verification, closure or tool authority. `OperatorClosureOnly`
still requires operator action; missing user input, observed blockers and the
existing budget/recovery boundaries remain valid stops. Repeating the same
host configuration is idempotent, but changing its target after activation
is refused. The target survives same-instance checkpoint restoration. The
default API and existing `--autonomous` command retain review-oriented behavior.

The model reports `task.manage.execution_disposition` as `continue`,
`ready_for_review`, `needs_user_input`, or `blocked`. A report without a
final answer is submitted separately from progress updates.
A blocked report names `permission`, `external_dependency`, or
`uncertain_effects` and references an observed current-turn tool call.
Reports are bounded model claims, never grants, PASS, cleanup or durable
task completion. Only the enabled mode adds the disposition and optional
`final_answer` fields to the request schema. A single terminal report can
deliver the model's user-facing text in the same decision.

```json
{"base_anchor_revision":0,"execution_disposition":{"kind":"ready_for_review","reason":"The public CLI check passed."},"final_answer":"I fixed the per-job rounding and verified the public CLI."}
```

Use the currently observed anchor revision. The answer can contain up to
16,000 characters and must contain nonblank text. The report and reply must
be the sole tool call in their batch. The ordinary turn commit publishes the
exact text after the report, action batch and stop have been recorded.
The call may also update `current_interpretation`, `plan_progress`,
`open_loops` and `next_action`. Runtime validates the report against the
existing checks and anchor, then records those descriptive updates using
the normal anchor compare-and-swap before publishing the reply. A later
turn-commit failure can leave a recorded progress update without a delivered
answer. Changes to `validation_checks` require a separate call.
Omitting `final_answer` preserves the separate final reply. An accepted
report's reason is never promoted to an assistant reply. The autonomous
request header reports the transport's remaining forwards only from a current
ledger snapshot. It shows `unknown` when the external limit is unobserved.
Existing completion repair, authority, cancellation and recovery gates apply.
Unobserved evidence references return at most four recent work-call IDs,
tool names and success flags, without bodies or arguments. A readiness report
cannot cite task/capability/context-management feedback as work evidence.
Unknown names in `capability.manage` `inspect`/`load`/`unload` return a
`tool_name_correction` hint with at most four exact registered names whose
ASCII case and separators (`.`, `_`, `-`, `:`) match. Candidate matching
examines at most 4096 catalog rows and reports an incomplete scan explicitly.
The hint carries catalog residency only: it does not load, invoke or alias a
tool. Retry using an exact name and the normal surface/permission checks.
No matching candidate means the model should search the catalog. This applies
to the builtin and capability-aware dispatchers; direct tool calls retain
their exact-name Core validation.
`task.complete.summary` declares `minLength: 1` and the existing
`maxLength: 2000` character limit in its tool schema. Its description asks
for a nonblank summary. The repeated prose has been shortened to preserve
the existing control-surface budget headroom. Tool execution and Runtime still reject blank
or oversized summaries and independently enforce all closure conditions.

The Actor owns the live decision/review budget; ExecutionState and checkpoints
carry observations. Cancellation and restoring an older checkpoint inside the
same Native do not refund consumption. This first version cannot reconcile
budgets across Native processes: `--autonomous` rejects `--restore` and
`--continue`; API cold restore without the live owner stops before model
admission with `budget_recovery_required`. An admission deadline does not
certify cleanup of an already admitted operation; the existing host timeout
and cancellation path still controls in-flight work.

JSONL `session_end.autonomous_stop_reason` is present for typed autonomous
stops. Final-review exhaustion and budget-recovery refusal return exit4.
Decision and confirmed cumulative exhaustion return exit2. An admission
deadline returns exit1.
Existing denial/failure exits take precedence. Model-reported yield may return
exit0, including `model_needs_user_input`; always read the typed reason and
`task_completed` rather than treating exit0 as business acceptance.
See [TB166 implementation and evidence](reviews/TB166_BOUNDED_AUTONOMOUS_EXECUTION_20261027.md).

### Delivery and cumulative input

Runtime can show a short `delivery_window` in a tool-enabled parent request
when earlier evidence for a file differs from the task's confirmed write.
It uses the actual reply dependencies after packing, once a current check
receipt is available or only one further decision remains. It lists up to
eight paths and four applicable successful checks, with counts for omitted
entries. The remaining decision count is an upper bound. It grants no access
and makes no completion decision. A read requires the usual tool admission.
The reply still undergoes the final evidence check.

`OPENAI_CUMULATIVE_BUDGET_FEEDBACK=1` enables authenticated, read-only
`GET <OPENAI_BASE_URL>/budget-status` observations from an explicitly trusted
private HTTP ledger. The concrete adapter accepts localhost or private IP
literals and disables proxying and redirects for metadata. Ordinary compose
defaults to off. Fresh managed autonomous plans bind the capability explicitly.
The snapshot includes committed input/output, total reservations, retained
unknown reservations and consumed forwards. Input includes cached tokens.
Main and maintenance providers sharing the same endpoint and credential share
one observation tracker. Active calls or unavailable metadata yield unknown
remaining capacity while preserving the last known observation.

For both ordinary and autonomous turns, a trusted ledger can explicitly
declare a reservation based on serialized body bytes plus overhead. When
the transport can quote that body, the runtime can repack an oversized
request within the existing three-preview retry bound. A readback after
verification gets a preview with adjacent verification exchanges, then a
smaller fallback. A request that still exceeds the allowance stops locally
with `RunInputBudget`. A preview does not run tools again or refund unknown
usage. This byte check currently applies to deterministic Chat requests.
Other transports keep their existing admission path when no quote is available.

Autonomous decisions receive cumulative numeric feedback and bounded closeout
guidance when remaining capacity reaches five observed reservation peaks or
five forwards. Decision and deadline headroom also trigger guidance. The
Actor rechecks confirmed permanent exhaustion after preparation and before
main dispatch while preserving the current decision debit. A cumulative stop
sets `autonomous_stop_reason=cumulative_budget`,
`stop=autonomous_cumulative_budget`, `status=stopped`, `round_budget=false`
and exit2. SDK transports can implement the optional
network-free `ModelTransport::cumulative_budget_feedback` accessor for other
trusted accounting sources. See [TB202 implementation and validation](reviews/TB202_CUMULATIVE_BUDGET_FEEDBACK_20261104.md).


### Process output after timeout or cancellation

After `process.run` or `shell.exec` confirms the direct child has exited,
a timeout/cancellation path drains queued output and unterminated final lines
for at most one additional 500ms window. This is output collection within the
same invocation; it does not start another process, extend the process's
execution timeout, roll back effects or grant permission to retry.

Pipe drain completion and the existing 8MiB artifact cap are separate facts.
If pipe EOF was not observed, the receipt says `Output capture incomplete`
and identifies the captured bytes, including when the artifact cap was also
reached. It cannot describe that artifact as `Full output`. A stalled capture
write that cannot settle inside this window requires recovery instead of
returning a success-shaped artifact receipt. Runtime validation observations
retain incomplete capture as `output_tail_partial=true` through checkpoints;
captured diagnostic text is not host PASS or task completion.
See [TB167 evidence and Windows supervision limitation](reviews/TB167_PROCESS_TIMEOUT_OUTPUT_20261027.md).


### Windows process cleanup helper environment

The Windows cleanup path launches the absolute system `taskkill.exe` with a
cleared environment containing `SystemRoot` and `SystemDrive`. Both are
derived from `GetSystemDirectoryW`; caller PATH, caller SystemDrive and
provider credentials are not inherited. An ambiguous or non-drive system
directory is an explicit error, not a guessed drive.

The existing 2-second helper deadline, process creation-identity check and
held root handle remain required. A fallback that terminates only the root
does not certify the descendant tree: helper failure or unobserved exit
remains `Unconfirmed`, and supervision retains its unresolved ledger entry.
This environment repair does not grant replay authority or establish what
effects a terminated process already performed.
See [TB168 isolation and cleanup regression evidence](reviews/TB168_WINDOWS_PROCESS_CLEANUP_20261027.md).


### Bounded original-task launch profile

The explicit `bounded-long-luna-high-priority-v1` launch profile binds
Luna/high/priority and `native_autonomous_execution=true` through the frozen
plan, Harbor kwargs, adapter and Native `--autonomous`. The profile preserves
the original task/judge/grants and 400 decisions, 460 forwards, 16M input
including unknown reservations, 3276800 output and 8-hour agent window.
Cold continuation, profile downgrade and an old binary lacking the flag are
refused before provider admission. Existing legacy profiles keep their mode.

This profile currently discloses the `/app/api` source-patch boundary. The
original collector also captures PostgreSQL and Redis state separately; a
future disclosure refinement should describe those state artifacts explicitly
so source-transfer scope cannot be read as a restriction to source-only work.
The TB169 official result remained 2/18: model-reported `needs_user_input`
ended the run without a final review. A typed model report remains a claim,
and its presence is not proof that fresh user authorization was required.
See [TB169 original-judge result and follow-up](reviews/TB169_BOUNDED_LONG_TASK_RETEST_20261027.md).


### Explicit delegated user replies

Fresh headless autonomous runs can opt into `--user-replies=<file>`. The file
is UTF-8 JSON with schema `delegated-user-replies.v1`, origin
`user_delegated_simulation`, and a nonempty `replies` array of strings.
The file and all reply bodies share a 256KiB cap; each message is at most
64KiB and at most 8 replies can be configured. It is loaded before opening
workspace state. Unknown fields, links, special files and malformed or
unbounded data refuse; cold restore/continue and ordinary mode cannot opt in.

On a clean settled turn ending with typed `model_needs_user_input`, the CLI
submits the next configured reply through the existing actor-owned
`steer_active_task` API with the expected TaskId. The Runtime remains in the
same Native; it starts the next user turn with the original Task's consumed
decision/review/time budget. Replies are ordinary user data. They never grant
Core effects or create host PASS; an approval denial, recovery fence,
cancellation, dropped events, completed task or exhausted reply list prevents
automatic reply. A rejected target never cancels an unrelated task.

JSONL records a pending simulated-input submission with its digest and
explicit origin. The ordinary Runtime input receipt remains admission truth.
`session_end.simulated_user_inputs` reports configured/applied counts and the
origin; `autonomous_stop_reason` describes the final turn. The aggregate
trial outcome preserves both fields.

For a fresh bounded original-task preparation, pass
`--simulated-user-replies-file=<repository-owned-file>` to the prepare command.
The plan binds its exact bytes/count and declares preconfigured user input;
the adapter uses a read-only file mount and checks Native capability before
provider admission. The existing strict autonomous profile without this
option keeps its behavior. See [TB170 response and validation](reviews/TB170_DELEGATED_USER_INPUT_20261027.md).
