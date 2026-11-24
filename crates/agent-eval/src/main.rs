//! Headless live evaluation: run a context-retention workload through the
//! A/B/C context engines with a real model (OpenAI-compatible, configured
//! via `OPENAI_API_KEY` / `OPENAI_BASE_URL` / `OPENAI_MODEL`) and compare
//! token cost against task success.
//!
//! The default task uses no tools so the comparison measures context
//! retention directly: five constraints up front, noise turns, then a
//! question only answerable from what the context frame retained. The
//! endpoint does accept function calling; dotted Core ids are mapped by
//! `provider-openai`. Coding live runs use `--fixture-live`.
// metrics/bundle 的大 json! 字面量需要更深的宏展开。
#![recursion_limit = "256"]

mod acceptance;
mod analysis;
mod bundle;
mod context_bench;
mod context_mech;
mod convergence_bench;
mod doctor;
mod driver;
mod envfile;
mod fixture_driver;
mod harvest;
mod hygiene;
mod long_live;
mod long_task;
mod longflow;
mod m15_pack;
mod m15_report;
mod metrics;
mod mock_model;
mod pilot;
mod platform_closure;
mod platform_closure_m13;
mod retrieval;
mod suite;
mod task;
mod tool_edit_gate;
mod tool_edit_pack;
mod verify_route;
mod workload;

fn usage() -> ! {
    eprintln!(
        "usage: agent-eval [--engine append|rolling|dynamic] [--all]\n\
         \n\
         Runs the constraint-retention task through the selected context\n\
         engine(s) with a real model and prints token cost vs. task success.\n\
         Requires OPENAI_API_KEY (eval.env or the process environment;\n\
         optionally OPENAI_BASE_URL / OPENAI_MODEL). Never put the key in git.\n\
         \n\
         usage: agent-eval --fixtures\n\
         \n\
         Lists the M15 evaluation inputs — the A/B/C/D tool-surface arms and\n\
         the coding workload fixtures (seed + hidden verification) — without\n\
         calling a model.\n\
         \n\
         usage: agent-eval --metrics <trace.jsonl>\n\
         \n\
         Aggregates the all-module cost accounting of one run's event trace\n\
         (model/schema tokens, GC and lifecycle cost, tool behavior) without\n\
         calling a model.\n\
         \n\
         usage: agent-eval --fixture <id>\n\
         \n\
         Runs one coding fixture end to end against the real builtin tool\n\
         surface with a scripted model (no provider), scores it with the\n\
         hidden verification and prints the cost accounting. Deterministic\n\
         harness smoke test for M15.\n\
         \n\
         usage: agent-eval --fixture-live <id>\n\
         \n\
         Same harness with a real model (eval.env or OPENAI_API_KEY /\n\
         OPENAI_BASE_URL / OPENAI_MODEL); the provider must accept tool calls.\n\
         \n\
         usage: agent-eval --compare-arm <id>\n\
         \n\
         Runs one coding fixture through the append-only, rolling-summary\n\
         and dynamic engines on the same multi-turn scripted model and the\n\
         same real tool surface, printing a cost comparison. The dynamic\n\
         engine must pass the fixture while feeding the model fewer input\n\
         tokens — the deterministic CI proxy of the M15 acceptance.\n\
         \n\
         usage: agent-eval [--repeats N] [--evidence-dir <dir>] --compare-live <id>
         usage: agent-eval [--repeats N] [--evidence-dir <dir>] --compare-live-all
         usage: agent-eval [--repeats N] [--evidence-dir <dir>] --compare-live-reasonable
         (all live evidence runs refuse a dirty workspace unless --allow-dirty;
         the manifest records source_tree_digest covering HEAD tree + tracked
         diff + untracked crates sources either way)\n\
         \n\
         Same three engines and hidden verification as --compare-arm, but\n\
         each cell uses a real model (OPENAI_*) on a fresh workspace.\n\
         Each fixture sends its live_turns (one prompt for the original\n\
         four). Tool-loop capped. Put --repeats first (1..=8).\n\
         --compare-live-reasonable runs only add_test.\n\
         --compare-live-all excludes recall_after_fix.\n\
         --compare-live / --fixture-live recall_after_fix is refused:\n\
         that diagnostic is complete (scripted --compare-arm remains).\n\
         Next mechanism live is --context-mech-run. Live coding\n\
         cells use production ToolLifecycleConfig::default() (write/edit/\n\
         context.manage stay catalog-only except NeedEvidence). Scripted\n\
         --compare-arm, fixtures, and context-bench/mech ops still pin\n\
         write/edit and context.manage. Live cells always write a versioned\n\
         evidence bundle (default target/eval-evidence/<unix-secs>). This\n\
         is the live paired smoke, not the 300×3 gate.\n\
         \n\
         usage: agent-eval [--repeats N] --long-task-live [normal|resume]\n\
\n\
         usage: agent-eval [--repeats N] --diag-smoke [normal|resume]\n\
\n\
         usage: agent-eval [--repeats N] --opportunity-gate [normal|resume]\n\
         usage: agent-eval --recovery-surface-gate [normal|resume]\n\
         usage: agent-eval [--repeats N] --conv-gate [normal|resume]\n\
         usage: agent-eval --conv-tail [--evidence-dir <dir>]\n\
         usage: agent-eval --m15-preflight [--evidence-dir <dir>]\n\
         usage: agent-eval --m15-window\n\
         usage: agent-eval --doctor
         usage: agent-eval --m15-report <window-dir>\n\
\n\
         Bounded one-cell exact-source/product preflight before the single\n\
         predeclared 12-cell window: one retry_policy_dev normal cell on a\n\
         clean HEAD with the product surface (project TaskProgress on,\n\
         settlement and all advisory candidates off) and the pinned serving\n\
         tuple with an explicit OPENAI_API_PROTOCOL. Refuses --allow-dirty\n\
         and protocol auto; writes the cell evidence plus a top-level\n\
         manifest.json/REPORT.md under\n\
         crates/agent-eval/evidence/m15-preflight/.\n\
\n\
         Read-only post-settlement tail analysis over a conv-gate evidence\n\
         tree: for every cell, the first settled-candidate frontier event\n\
         splits the stream and every later frontier delta and tool result\n\
         is printed (no_progress / redundant / failed outputs / repeated\n\
         reads and verifies). Does not modify anything and never touches\n\
         the runtime.\n\
\n\
         Completion Convergence V1 paired live gate: the frozen\n\
         retry_policy_dev pack runs every normal/resume cell twice, with\n\
         product TaskProgress on in both arms and only the neutral\n\
         settlement node projected off versus on; the arm is the only\n\
         treatment and is part of the evidence pair name. Each cell reports\n\
         event-derived settlement exposure plus candidate-episode\n\
         rounds/calls/failures. Zero on-arm exposure makes the gate\n\
         inconclusive, never a pass; the deterministic pair-parity and\n\
         efficiency verdict is printed by this runner. Evidence lands\n\
         under crates/agent-eval/evidence/conv-gate/; promotion judgment\n\
         belongs to the evidence REPORT.\n\
\n\
         Item-8 off/on paired live gate for the advisory completion\n\
         opportunity: identical cells with the candidate switch as the only\n\
         variable; evidence records the setting per cell.\n\
\n\
         Calibrated retry_diag_dev fixture smoke: the C engine runs the diag\n\
         pack (candidate switch off) on a fresh workspace per cell to confirm\n\
         the calibrated pack is solvable before a formal window. Writes\n\
         evidence under crates/agent-eval/evidence/diag-smoke/.\n\
\n\
         Directory-tool admission paired live gate: the three representative\n\
         packs run normal/resume cells with the recovery-surface candidate\n\
         switch as the only variable; evidence records the setting per cell.\n\
         Promotion requires the frozen criteria (equal mandatory success,\n\
         lower median aggregate rounds and calls, no new max/p95 tail).\n\
         \n\
         retry_policy_dev live pilot (layer 2): the C engine runs the frozen\n\
         one-directive fixture with a real model. Resume cells interrupt on\n\
         the semantic trigger (first durably settled mutation + its durable\n\
         checkpoint), then stop/restore/continue the same directive.\n\
         Acceptance: TaskCompleted + hidden cargo tests pass + allowed diff.\n\
         Writes evidence under crates/agent-eval/evidence/retry-pilot/.\n\
         \n\
         usage: agent-eval --platform-closure-m12 [--evidence-dir <dir>]\n\
         \n\
         Deterministic  closure audit over the real authority path:\n\
         trusted admission, prepared workspace mutations, the journaled\n\
         reserved/dispatch/ack barrier, crash-window reopen reconciliation,\n\
         binding-epoch fencing and generic-process exception scope. Writes\n\
         manifest.json / rows.jsonl / REPORT.md under\n\
         crates/agent-eval/evidence/platform-closure/m12/.\n\
         \n\
         usage: agent-eval --platform-closure-m13 [--evidence-dir <dir>]\n\
         \n\
         Deterministic extension-sandbox closure audit: real child spawns,\n\
         post-spawn attestation validation, the trusted `required ⊆ actual`\n\
         activation gate per sandbox profile (including both refusal cases),\n\
         and explicit not-run rows for landlock-backed platforms this runner\n\
         cannot execute. Writes manifest.json / rows.jsonl / REPORT.md under\n\
         crates/agent-eval/evidence/platform-closure/m13/.\n\
         \n\
         usage: agent-eval --verify-route-gate [--evidence-dir <dir>]\n\
         \n\
         Deterministic verifier-eligibility gate: three scripted-model cells\n\
         over the real runtime assert that a task-scoped PASS never mints an\n\
         acceptance receipt (task.complete refused until the declared exact\n\
         recipe runs), that the first exact PASS already satisfies and later\n\
         identical calls reuse it, and that an unrelated failed command\n\
         survives the exact PASS and keeps completion refused. Writes\n\
         manifest.json / REPORT.md under\n\
         crates/agent-eval/evidence/verify-route/.\n\
         \n\
         usage: agent-eval --long-task-gate\n\
         \n\
         usage: agent-eval --show-evidence <cell-dir|pair-dir>\n\
         \n\
         Rebuild the comparison/tool table from a persisted evidence bundle.\n\
         \n\
         usage: agent-eval --suite\n\
         \n\
         Print the acceptance-suite pack status (n/300, freeze blockers).\n\
         Smoke FIXTURES do not count. File-harvested tasks plus SWE-bench\n\
         Verified docker instances. Pack freeze is not the analysis gate\n\
         Pack freeze is not the 300×3 acceptance run.\n\
         \n\
         usage: agent-eval --suite-check\n\
         \n\
         Self-check the 9 file-harvested tasks (seed fails, expected passes).\n\
         Does not pull SWE-bench images.\n\
         \n\
         usage: agent-eval --swebench-gold [instance_id]\n\
         \n\
         Opt-in official harness gold eval for one Verified instance\n\
         (default pallets__flask-5014). Requires Docker. Set\n\
         AGENT_EVAL_SWEBENCH_DOCKER=1. Does not pull all 500 images.\n\
         \n\
         usage: agent-eval --preregister\n\
         \n\
         Print the frozen EVAL-01.3c analysis spec, spec hash, and power\n\
         simulation (historical 30×3 plus the 300×3 design). The suite pack\n\
         is frozen; the gate requires the exact 300 acceptance ids, not any\n\
         ≥300 subset of the 509 pack. 300×3 acceptance cells wait on the\n\
         remaining calibration. This does not close M15.\n\
         \n\
         usage: agent-eval --acceptance\n\
         \n\
         Print the frozen exact 300 acceptance ids and sha256.\n\
         \n\
         usage: agent-eval --pilot\n\
         usage: agent-eval [--repeats N] [--evidence-dir <dir>] [--include-swebench] [--pilot-id <id>] --pilot-run\n\
         usage: agent-eval [--file-only] --pilot-calibrate <dir>\n\
         \n\
         Frozen EVAL-01.5 sample (30 ids, 10/10/10 size). --pilot lists it.\n\
         --pilot-run is live A/B/C on that sample; default file-only (9 tasks).\n\
         --include-swebench clones GitHub at base_commit and scores a git\n\
         diff with the official Docker harness (AGENT_EVAL_SWEBENCH_CLONE=1\n\
         and AGENT_EVAL_SWEBENCH_DOCKER=1). Calibration design is 3 repeats;\n\
         --pilot-calibrate prints decision=pilot and never opens the gate.\n\
         --file-only keeps pack file-runtime tasks so P0 SWE-bench floor\n\
         cells cannot mix into the 9-task ITT table. Do not collect 300×3\n\
         acceptance cells from this command.\n\
         \n\
         usage: agent-eval --analyze-evidence <dir>\n\
         \n\
         Rebuild the predeclared C-A clustered interval from EVAL-01.1\n\
         bundles. Eligible only when the suite is frozen and the cell set\n\
         meets 300×3. The ~30×3 calibration pilot is not acceptance.\n\
         \n\
         usage: agent-eval --retrieval\n\
         \n\
         Engine-only retrieval baseline: GC-externalize unique facts, then\n\
         measure search recall/latency and graded access stamps. Not the\n\
         paired real-model coding gate.\n\
         \n\
         usage: agent-eval --retrieval-complex\n\
         \n\
         Engine-only COMPLEX retrieval scenario through the real call chain\n\
         (ingest → GC externalize → search_external): multi-word semantic\n\
         needles that are never contiguous in any summary, one kind-filtered\n\
         case, single-word and identity controls as regression guards.\n\
         Prints per-case RC rows. Not the paired real-model coding gate.\n\
         \n\
         usage: agent-eval --context-hygiene\n\
         \n\
         Engine-only C-hygiene ablation: current / descriptor-only /\n\
         one-file-body on a scripted trajectory. Measures old-tool-body\n\
         auto-reactivation (P3) and fs.read reread classes (P4). No\n\
         provider. Does not rewrite SPEC and does not enable those\n\
         switches in production C.\n\
         \n\
         usage: agent-eval --context-bench\n\
         usage: agent-eval [--repeats N] [--evidence-dir <dir>] --context-bench-run [id]\n\
         usage: agent-eval [--repeats N] [--evidence-dir <dir>] --context-bench-ablation\n\
         \n\
         EVAL-02 Context Benchmark: 12 tasks that ask where dynamic context\n\
         helps or hurts a coding agent. --context-bench prints the pack.\n\
         --context-bench-run is live A/C (rolling only on horizon_long,\n\
         semantic_recall, task_switch). Wave 1 is 24+3 cells at repeats=1.\n\
         --context-bench-ablation is C-only on semantic_recall: current /\n\
         force-compact / no-progress, default repeats=2, shuffled arm order.\n\
         It does not rewrite SPEC or the frozen pack. Default evidence dir\n\
         is crates/agent-eval/evidence/context-bench-ablation/.\n\
         Do not keep live-running semantic_recall.v1 after CI is green.\n\
         \n\
         usage: agent-eval --context-mech\n\
         usage: agent-eval [--repeats N] [--evidence-dir <dir>] --context-mech-run [id]\n\
         \n\
         Mechanism V2: three one-mechanism scenarios. late_semantic_constraint\n\
         is the non-Anchor GC-recall test; resume_operational_state covers\n\
         verify→mutate→switch→resume freshness; no_semantic_episode is the\n\
         distill-skip case. Live is A/C (no rolling): 3 tasks × 2 engines\n\
         × 2 repeats = 12 cells. Default repeats=2. Does not rewrite frozen\n\
         context-bench.v1. Do not keep live-running recall_after_fix. This\n\
         does not close M15 and does not open the 300×3 ITT gate.\n\
         \n\
         usage: agent-eval --tool-edit\n\
         usage: agent-eval [--repeats N] [--evidence-dir <dir>] --tool-edit-run [id]\n\
         \n\
         Tool Edit V2: four raw-byte fixtures on one fixed dynamic engine\n\
         and the production-default tool surface. The live default is three\n\
         repeats (12 cells). It measures edit.patch, not Context policy,\n\
         and writes one versioned evidence bundle per cell.\n\
         \n\
         usage: agent-eval [--repeats N] [--evidence-dir <dir>] --longflow-run [id]\n\
         \n\
         Long-flow diagnostic: the 15-turn late-constraint trajectory on\n\
         append vs dynamic, run CONCURRENTLY so wall time stays close to\n\
         one cell. Development instrument only; evidence dir default is\n\
         crates/agent-eval/evidence/longflow/.\n"
    );
    std::process::exit(2);
}

/// Global options accepted at any position, before any subcommand-specific
/// argument is interpreted. Parsing the whole command line up front keeps
/// option order semantically irrelevant: a trailing `--evidence-dir` reaches
/// the selected gate instead of silently falling through to an unrelated arm.
/// The parse creates no files and starts no process, so a malformed command
/// line can never leave a half-configured run behind.
struct GlobalOptions {
    repeats: u32,
    repeats_set: bool,
    evidence_dir: Option<std::path::PathBuf>,
    include_swebench: bool,
    file_only: bool,
    pilot_id: Option<String>,
    allow_dirty: bool,
}

fn parse_global_options(argv: &[String]) -> anyhow::Result<(GlobalOptions, Vec<String>)> {
    let mut options = GlobalOptions {
        repeats: 1,
        repeats_set: false,
        evidence_dir: None,
        include_swebench: false,
        file_only: false,
        pilot_id: None,
        allow_dirty: false,
    };
    let mut rest = Vec::with_capacity(argv.len());
    let mut index = 0;
    while index < argv.len() {
        let arg = argv[index].as_str();
        // A value-taking option consumes the following token verbatim, so an
        // option-shaped value fails its own parse with a clear message
        // instead of being silently skipped.
        macro_rules! take_value {
            ($name:literal) => {{
                let Some(value) = argv.get(index + 1) else {
                    anyhow::bail!("{} needs a value", $name);
                };
                if value.trim().is_empty() {
                    anyhow::bail!("{} needs a non-empty value", $name);
                }
                if value.starts_with('-') {
                    anyhow::bail!("{} needs a value before {}", $name, value);
                }
                index += 1;
                value.clone()
            }};
        }
        match arg {
            "--repeats" => {
                if options.repeats_set {
                    anyhow::bail!("--repeats given more than once");
                }
                let value = take_value!("--repeats");
                options.repeats = value.parse().map_err(|_| {
                    anyhow::anyhow!("--repeats needs an integer 1..=8, got {value}")
                })?;
                if !(1..=8).contains(&options.repeats) {
                    anyhow::bail!("--repeats must be 1..=8 (harness smoke, not the 300×3 gate)");
                }
                options.repeats_set = true;
            }
            "--evidence-dir" => {
                if options.evidence_dir.is_some() {
                    anyhow::bail!("--evidence-dir given more than once");
                }
                options.evidence_dir =
                    Some(std::path::PathBuf::from(take_value!("--evidence-dir")));
            }
            "--include-swebench" => {
                if options.include_swebench {
                    anyhow::bail!("--include-swebench given more than once");
                }
                options.include_swebench = true;
            }
            "--file-only" => {
                if options.file_only {
                    anyhow::bail!("--file-only given more than once");
                }
                options.file_only = true;
            }
            "--allow-dirty" => {
                if options.allow_dirty {
                    anyhow::bail!("--allow-dirty given more than once");
                }
                options.allow_dirty = true;
            }
            "--pilot-id" => {
                if options.pilot_id.is_some() {
                    anyhow::bail!("--pilot-id given more than once");
                }
                options.pilot_id = Some(take_value!("--pilot-id"));
            }
            _ => rest.push(argv[index].clone()),
        }
        index += 1;
    }
    Ok((options, rest))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PositionalArity {
    None,
    Optional,
    Required,
}

/// Return the positional shape of one action. Keeping this table separate
/// from dispatch lets the whole command line be rejected before loading the
/// environment or starting any evaluator work.
fn action_arity(action: &str) -> Option<PositionalArity> {
    match action {
        "--swebench-gold"
        | "--tool-edit-run"
        | "--context-bench-run"
        | "--context-mech-run"
        | "--longflow-run"
        | "--opportunity-gate"
        | "--recovery-surface-gate"
        | "--conv-gate"
        | "--long-task-live"
        | "--diag-smoke"
        | "--lt-eval-06" => Some(PositionalArity::Optional),
        "--fixture" | "--fixture-live" | "--show-evidence" | "--pilot-calibrate"
        | "--analyze-evidence" | "--compare-live" | "--compare-arm" | "--metrics"
        | "--m15-report" => Some(PositionalArity::Required),
        "--fixtures"
        | "--suite"
        | "--suite-check"
        | "--preregister"
        | "--acceptance"
        | "--pilot"
        | "--pilot-run"
        | "--compare-live-all"
        | "--compare-live-reasonable"
        | "--retrieval"
        | "--retrieval-complex"
        | "--context-hygiene"
        | "--tool-edit"
        | "--context-bench"
        | "--context-bench-ablation"
        | "--context-mech"
        | "--convergence-bench"
        | "--platform-closure-m12"
        | "--platform-closure-m13"
        | "--verify-route-gate"
        | "--long-task-gate"
        | "--conv-tail"
        | "--doctor"
        | "--m15-preflight"
        | "--m15-window" => Some(PositionalArity::None),
        _ => None,
    }
}

/// Validate every non-global token without reading files, mutating the
/// environment, or starting a command. Dispatch still consumes the original
/// tokens so valid invocations retain their existing behavior.
fn validate_command_line(args: &[String]) -> anyhow::Result<()> {
    let mut action: Option<&str> = None;
    let mut has_engine_selector = false;
    let mut index = 0;

    while index < args.len() {
        let arg = args[index].as_str();
        match arg {
            "--all" => {
                if let Some(selected) = action {
                    anyhow::bail!("--all conflicts with action {selected}");
                }
                if has_engine_selector {
                    anyhow::bail!("--all conflicts with an existing engine selector");
                }
                has_engine_selector = true;
                index += 1;
            }
            "--engine" => {
                if let Some(selected) = action {
                    anyhow::bail!("--engine conflicts with action {selected}");
                }
                if has_engine_selector {
                    anyhow::bail!("--engine conflicts with an existing engine selector");
                }
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| anyhow::anyhow!("--engine needs a value"))?;
                if value.starts_with('-') {
                    anyhow::bail!("--engine needs a value before {value}");
                }
                match value.as_str() {
                    "append" | "rolling" | "dynamic" => {}
                    other => anyhow::bail!("unknown engine: {other}"),
                }
                has_engine_selector = true;
                index += 2;
            }
            _ => {
                let Some(arity) = action_arity(arg) else {
                    if arg.starts_with('-') {
                        anyhow::bail!("unknown argument: {arg}");
                    }
                    anyhow::bail!("unexpected positional argument: {arg}");
                };
                if has_engine_selector {
                    anyhow::bail!("action {arg} conflicts with an engine selector");
                }
                if let Some(selected) = action {
                    anyhow::bail!("action {arg} conflicts with action {selected}");
                }
                action = Some(arg);
                index += 1;

                match arity {
                    PositionalArity::None => {}
                    PositionalArity::Optional => {
                        if args.get(index).is_some_and(|value| !value.starts_with('-')) {
                            index += 1;
                        }
                    }
                    PositionalArity::Required => {
                        let value = args
                            .get(index)
                            .ok_or_else(|| anyhow::anyhow!("{arg} needs a value"))?;
                        if value.starts_with('-') {
                            anyhow::bail!("{arg} needs a value before {value}");
                        }
                        index += 1;
                    }
                }
            }
        }
    }
    Ok(())
}

fn parse_cli(argv: &[String]) -> anyhow::Result<(GlobalOptions, Vec<String>)> {
    let (options, rest) = parse_global_options(argv)?;
    validate_command_line(&rest)?;
    Ok((options, rest))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let (options, rest) = parse_cli(&argv)?;
    if let Some(path) = envfile::load()? {
        eprintln!("{}", envfile::status_line(&path));
    }
    // Evidence identity gate: live evidence runs refuse a dirty tree unless
    // the operator explicitly accepts a source_tree_digest diagnostic.
    let GlobalOptions {
        repeats,
        repeats_set,
        evidence_dir,
        include_swebench,
        file_only,
        pilot_id,
        allow_dirty,
    } = options;
    let mut engines: Vec<&'static str> = Vec::new();
    let mut args = rest.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--fixtures" => {
                workload::verify_fixture_inputs()?;
                print!("{}", workload::render_fixtures());
                return Ok(());
            }
            "--suite" => {
                print!("{}", suite::render_suite(&suite::load_pack()?));
                return Ok(());
            }
            "--suite-check" => {
                println!("{}", suite::check_file_harvest(&suite::load_pack()?)?);
                return Ok(());
            }
            "--swebench-gold" => {
                if !harvest::docker_opt_in() {
                    anyhow::bail!(
                        "set AGENT_EVAL_SWEBENCH_DOCKER=1 to run official harness gold eval"
                    );
                }
                let instance_id = args
                    .next()
                    .filter(|value| !value.starts_with('-'))
                    .unwrap_or_else(|| harvest::GOLD_SMOKE_INSTANCE.to_string());
                let instance_id = harvest::instance_id_from_suite_id(&instance_id)
                    .unwrap_or(instance_id.as_str())
                    .to_string();
                let result = harvest::run_gold_eval(&instance_id)?;
                println!(
                    "swebench-gold {instance_id} passed={} exit={:?} timed_out={}",
                    result.passed, result.exit, result.timed_out
                );
                if !result.stdout.is_empty() {
                    println!("{}", result.stdout);
                }
                if !result.stderr.is_empty() {
                    eprintln!("{}", result.stderr);
                }
                if !result.passed {
                    anyhow::bail!("swebench gold eval did not resolve {instance_id}");
                }
                return Ok(());
            }
            "--fixture" => {
                let Some(id) = args.next() else {
                    usage();
                };
                let fixture = workload::FIXTURES
                    .iter()
                    .find(|fixture| fixture.id == id)
                    .ok_or_else(|| anyhow::anyhow!("unknown fixture: {id} (see --fixtures)"))?;
                let dir = tempfile::tempdir()?;
                workload::seed_fixture(fixture, dir.path());
                let eval = fixture_driver::run_fixture(fixture, dir.path()).await?;
                print!(
                    "fixture {}: passed={}\n{}",
                    eval.fixture_id,
                    eval.passed,
                    metrics::render_metrics(&eval.metrics)
                );
                return Ok(());
            }
            "--fixture-live" => {
                let Some(id) = args.next() else {
                    usage();
                };
                if let Some(reason) = workload::live_coding_refused(&id) {
                    anyhow::bail!("{reason}");
                }
                let fixture = workload::FIXTURES
                    .iter()
                    .find(|fixture| fixture.id == id)
                    .ok_or_else(|| anyhow::anyhow!("unknown fixture: {id} (see --fixtures)"))?;
                let model = driver::build_live_coding_model()?;
                let dir = tempfile::tempdir()?;
                workload::seed_fixture(fixture, dir.path());
                let eval =
                    fixture_driver::run_fixture_with_model(fixture, dir.path(), model).await?;
                print!(
                    "fixture {} (live): passed={} wall_ms={}\n{}",
                    eval.fixture_id,
                    eval.passed,
                    eval.wall_ms,
                    metrics::render_metrics(&eval.metrics)
                );
                return Ok(());
            }
            "--show-evidence" => {
                let Some(path) = args.next() else {
                    usage();
                };
                print!("{}", bundle::render_evidence(std::path::Path::new(&path))?);
                return Ok(());
            }
            "--preregister" => {
                print!("{}", analysis::render_preregister());
                return Ok(());
            }
            "--acceptance" => {
                print!("{}", acceptance::render_acceptance(&suite::load_pack()?)?);
                return Ok(());
            }
            "--pilot" => {
                let sample = pilot::select_pilot(&suite::load_pack()?)?;
                print!("{}", pilot::render_pilot(&sample));
                return Ok(());
            }
            "--pilot-run" => {
                run_pilot_live(
                    pilot_id,
                    repeats,
                    evidence_dir,
                    include_swebench,
                    allow_dirty,
                )
                .await?;
                return Ok(());
            }
            "--pilot-calibrate" => {
                let Some(path) = args.next() else {
                    usage();
                };
                let report = pilot::load_and_calibrate(std::path::Path::new(&path), file_only)?;
                print!("{}", pilot::render_calibration(&report));
                return Ok(());
            }
            "--analyze-evidence" => {
                let Some(path) = args.next() else {
                    usage();
                };
                let cells = analysis::load_evidence_root(std::path::Path::new(&path))?;
                print!("{}", analysis::render_report(&analysis::analyze(&cells)));
                return Ok(());
            }
            "--compare-live" => {
                let Some(id) = args.next() else {
                    usage();
                };
                if let Some(reason) = workload::live_coding_refused(&id) {
                    anyhow::bail!("{reason}");
                }
                let fixture = workload::FIXTURES
                    .iter()
                    .find(|fixture| fixture.id == id)
                    .ok_or_else(|| anyhow::anyhow!("unknown fixture: {id} (see --fixtures)"))?;
                run_live_compare(&[fixture], repeats, evidence_dir, allow_dirty).await?;
                return Ok(());
            }
            "--compare-live-all" => {
                let fixtures: Vec<&workload::CodingFixture> =
                    workload::live_coding_compare_fixtures().collect();
                run_live_compare(&fixtures, repeats, evidence_dir, allow_dirty).await?;
                return Ok(());
            }
            "--compare-live-reasonable" => {
                let fixtures: Vec<&workload::CodingFixture> = workload::FIXTURES
                    .iter()
                    .filter(|fixture| fixture.id == "add_test")
                    .collect();
                run_live_compare(&fixtures, repeats, evidence_dir, allow_dirty).await?;
                return Ok(());
            }
            "--compare-arm" => {
                let Some(id) = args.next() else {
                    usage();
                };
                let fixture = workload::FIXTURES
                    .iter()
                    .find(|fixture| fixture.id == id)
                    .ok_or_else(|| anyhow::anyhow!("unknown fixture: {id} (see --fixtures)"))?;
                let dir = tempfile::tempdir()?;
                workload::seed_fixture(fixture, dir.path());
                let runs = fixture_driver::compare_engines(fixture, dir.path()).await?;
                print!("{}", fixture_driver::render_comparison(&runs));
                return Ok(());
            }
            "--metrics" => {
                let Some(path) = args.next() else {
                    usage();
                };
                let events = read_trace(&path)?;
                let metrics = metrics::aggregate_metrics(&events);
                print!("{}", metrics::render_metrics(&metrics));
                return Ok(());
            }
            "--retrieval" => {
                let report = retrieval::run_retrieval_baseline().await?;
                print!("{}", retrieval::render_retrieval(&report));
                return Ok(());
            }
            "--retrieval-complex" => {
                let report = retrieval::run_retrieval_complex_baseline().await?;
                print!("{report}");
                return Ok(());
            }
            "--context-hygiene" => {
                let reports = hygiene::run_hygiene_ablation().await?;
                print!("{}", hygiene::render_hygiene(&reports));
                return Ok(());
            }
            "--tool-edit" => {
                let pack = tool_edit_pack::load_pack()?;
                print!("{}", tool_edit_pack::render_pack(&pack));
                print!("{}", tool_edit_pack::check_pack(&pack)?);
                return Ok(());
            }
            "--tool-edit-run" => {
                let only = args.next().filter(|value| !value.starts_with('-'));
                let repeats = if repeats_set {
                    repeats
                } else {
                    tool_edit_pack::DEFAULT_REPEATS
                };
                run_tool_edit_live(only, repeats, evidence_dir, allow_dirty).await?;
                return Ok(());
            }
            "--context-bench" => {
                let pack = context_bench::load_pack()?;
                print!("{}", context_bench::render_pack(&pack));
                print!("{}", context_bench::check_pack(&pack)?);
                return Ok(());
            }
            "--context-bench-run" => {
                let only = args.next().filter(|value| !value.starts_with('-'));
                run_context_bench_live(only, repeats, evidence_dir, allow_dirty).await?;
                return Ok(());
            }
            "--context-bench-ablation" => {
                let repeats = if repeats_set { repeats } else { 2 };
                run_context_bench_ablation(repeats, evidence_dir, allow_dirty).await?;
                return Ok(());
            }
            "--context-mech" => {
                let pack = context_mech::load_pack()?;
                print!("{}", context_mech::render_pack(&pack));
                print!("{}", context_mech::check_pack(&pack)?);
                return Ok(());
            }
            "--context-mech-run" => {
                let only = args.next().filter(|value| !value.starts_with('-'));
                let repeats = if repeats_set { repeats } else { 2 };
                run_context_mech_live(only, repeats, evidence_dir, allow_dirty).await?;
                return Ok(());
            }
            "--longflow-run" => {
                let only = args.next().filter(|value| !value.starts_with('-'));
                let repeats = if repeats_set { repeats } else { 1 };
                run_longflow_live(only, repeats, evidence_dir, allow_dirty).await?;
                return Ok(());
            }
            "--convergence-bench" => {
                let reports = convergence_bench::run_convergence_bench().await?;
                for report in &reports {
                    println!(
                        "{:22} {} {}",
                        report.scenario,
                        if report.passed { "PASS" } else { "FAIL" },
                        report.detail
                    );
                }
                if !reports.iter().all(|report| report.passed) {
                    anyhow::bail!("convergence bench failed");
                }
                return Ok(());
            }
            "--platform-closure-m12" => {
                let out_dir = evidence_dir.clone().unwrap_or_else(|| {
                    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                        .join("evidence")
                        .join("platform-closure")
                        .join("m12")
                });
                let (report, passed) = platform_closure::run_m12_closure(&out_dir).await?;
                print!("{report}");
                println!(
                    "m12 closure audit: {}",
                    if passed { "PASS" } else { "FAIL" }
                );
                if !passed {
                    anyhow::bail!("platform closure m12 gate failed");
                }
                return Ok(());
            }
            "--platform-closure-m13" => {
                let out_dir = evidence_dir.clone().unwrap_or_else(|| {
                    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                        .join("evidence")
                        .join("platform-closure")
                        .join("m13")
                });
                let (report, passed) = platform_closure_m13::run_m13_closure(&out_dir).await?;
                print!("{report}");
                println!(
                    "m13 closure audit: {}",
                    if passed { "PASS" } else { "FAIL" }
                );
                if !passed {
                    anyhow::bail!("platform closure m13 gate failed");
                }
                return Ok(());
            }
            "--verify-route-gate" => {
                let out_dir = evidence_dir.clone().unwrap_or_else(|| {
                    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                        .join("evidence")
                        .join("verify-route")
                });
                let (report, passed) = verify_route::run_verify_route_gate(&out_dir).await?;
                print!("{report}");
                println!(
                    "verify-route gate: {}",
                    if passed { "PASS" } else { "FAIL" }
                );
                if !passed {
                    anyhow::bail!("verify-route gate failed");
                }
                return Ok(());
            }
            "--long-task-gate" => {
                let report = long_task::run_deterministic_gate().await?;
                println!(
                    "retry_policy_dev deterministic gate: {}",
                    if report.passed() { "PASS" } else { "FAIL" }
                );
                println!(
                    "resume_committed={} checkpoint_durable={} continuation={} completed={} order_ok={}",
                    report.resume_committed,
                    report.checkpoint_durable,
                    report.continuation_started,
                    report.task_completed,
                    report.order_ok
                );
                if let Some(duplicate) = &report.duplicated_effect {
                    println!("duplicated_effect: {duplicate}");
                }
                for violation in &report.hidden_violations {
                    println!("hidden: {violation}");
                }
                if !report.passed() {
                    anyhow::bail!("long-task gate failed");
                }
                // The off/on replay retired with the ended candidate
                // (2026-08-28); task.complete now ships on the production
                // surface, so the arms no longer differ by presence.
                return Ok(());
            }
            "--opportunity-gate" => {
                let mode_filter = args.next().filter(|value| !value.starts_with('-'));
                let repeats = if repeats_set {
                    repeats
                } else {
                    long_live::DEFAULT_REPEATS
                };
                run_opportunity_gate(mode_filter, repeats, evidence_dir, allow_dirty).await?;
                return Ok(());
            }
            "--recovery-surface-gate" => {
                let mode_filter = args.next().filter(|value| !value.starts_with('-'));
                let repeats = if repeats_set {
                    repeats
                } else {
                    long_live::DEFAULT_REPEATS
                };
                run_recovery_surface_gate(mode_filter, repeats, evidence_dir, allow_dirty).await?;
                return Ok(());
            }
            "--conv-gate" => {
                let mode_filter = args.next().filter(|value| !value.starts_with('-'));
                let repeats = if repeats_set { repeats } else { 2 };
                run_conv_gate(mode_filter, repeats, evidence_dir, allow_dirty).await?;
                return Ok(());
            }
            "--conv-tail" => {
                run_conv_tail(evidence_dir).await?;
                return Ok(());
            }
            "--lt-eval-06" => {
                bundle::require_clean_tree(allow_dirty)?;
                let pack_filter = args.next().filter(|value| !value.starts_with('-'));
                let mode_filter = args.next().filter(|value| !value.starts_with('-'));
                let modes = long_live::PilotMode::parse(mode_filter.as_deref())?;
                let repeats = if repeats_set { repeats } else { 2 };
                anyhow::ensure!((1..=4).contains(&repeats), "repeats must be 1..=4");
                let model = driver::build_live_coding_model()?;
                let evidence_root = evidence_dir.clone().unwrap_or_else(|| {
                    std::path::PathBuf::from("crates/agent-eval/evidence/lt-eval-06")
                });
                std::fs::create_dir_all(&evidence_root)?;
                eprintln!("evidence dir: {}", evidence_root.display());
                let packs: Vec<_> = long_live::lt_eval06_packs()
                    .into_iter()
                    .filter(|pack| pack_filter.is_none() || Some(pack.id) == pack_filter.as_deref())
                    .collect();
                if packs.is_empty() {
                    anyhow::bail!("no LT-EVAL-06 pack matches {pack_filter:?}");
                }
                for pack in &packs {
                    for repeat in 1..=repeats {
                        for mode in &modes {
                            let mode = *mode;
                            eprintln!(
                                "== lt06 {} {} repeat {repeat}/{repeats} ==",
                                pack.id,
                                mode.id(),
                            );
                            let dir = tempfile::tempdir()?;
                            let pair = bundle::PairSink::claim(
                                evidence_root.clone(),
                                format!("lt06-{}-{}", pack.id, mode.id()),
                                repeat,
                                repeats,
                                true,
                            )?;
                            let outcome = long_live::run_pack_cell(
                                pack,
                                mode,
                                &pair,
                                model.clone(),
                                dir.path(),
                                long_live::CellSwitches::default(),
                                long_live::AcceptanceProfile::M15V1,
                            )
                            .await?;
                            println!("{}", outcome.render_line());
                        }
                    }
                }
                continue;
            }
            "--doctor" => {
                let output_root = evidence_dir
                    .clone()
                    .unwrap_or_else(|| std::path::PathBuf::from("target").join("doctor"));
                let steps = doctor::run_doctor(&output_root).await?;
                if steps
                    .iter()
                    .filter(|step| step.required)
                    .any(|step| !step.passed)
                {
                    anyhow::bail!("doctor: at least one required gate or probe failed");
                }
                return Ok(());
            }
            "--m15-preflight" => {
                run_m15_preflight(evidence_dir, allow_dirty).await?;
                return Ok(());
            }
            "--m15-window" => {
                let fixture_filter = args.next().filter(|value| !value.starts_with('-'));
                let repeats = if repeats_set {
                    repeats
                } else {
                    long_live::DEFAULT_REPEATS
                };
                run_m15_window(fixture_filter, repeats, evidence_dir, allow_dirty).await?;
                return Ok(());
            }
            "--m15-report" => {
                let window_dir = args.next().map(std::path::PathBuf::from).ok_or_else(|| {
                    anyhow::anyhow!("--m15-report requires a persisted window directory")
                })?;
                let rendered = m15_report::render_window(&window_dir)?;
                print!("{}", rendered.markdown);
                return Ok(());
            }
            "--long-task-live" => {
                let mode_filter = args.next().filter(|value| !value.starts_with('-'));
                let repeats = if repeats_set {
                    repeats
                } else {
                    long_live::DEFAULT_REPEATS
                };
                run_long_task_live(mode_filter, repeats, evidence_dir, allow_dirty).await?;
                return Ok(());
            }
            "--diag-smoke" => {
                let mode_filter = args.next().filter(|value| !value.starts_with('-'));
                let repeats = if repeats_set { repeats } else { 1 };
                run_diag_smoke(mode_filter, repeats, evidence_dir, allow_dirty).await?;
                return Ok(());
            }
            "--all" => engines = vec!["append", "rolling", "dynamic"],
            "--engine" => {
                let Some(value) = args.next() else {
                    usage();
                };
                let engine: &'static str = match value.as_str() {
                    "append" => "append",
                    "rolling" => "rolling",
                    "dynamic" => "dynamic",
                    other => {
                        eprintln!("unknown engine: {other}");
                        usage();
                    }
                };
                engines.push(engine);
            }
            other => {
                eprintln!("unknown argument: {other}");
                usage();
            }
        }
    }
    if engines.is_empty() {
        engines = vec!["dynamic"];
    }

    let prompts = task::prompts();
    let mut results = Vec::new();
    for engine in &engines {
        eprintln!("== running engine: {engine} ==");
        let summary = driver::run_eval(engine, engine, &prompts, task::verify).await?;
        results.push(summary);
    }

    print!("{}", driver::render_comparison(&results));
    Ok(())
}

/// Read a JSONL event trace and keep the first run's envelopes.
fn read_trace(path: &str) -> anyhow::Result<Vec<agent_contracts::RuntimeEventEnvelope>> {
    let content = std::fs::read_to_string(path)
        .map_err(|error| anyhow::anyhow!("read trace {path}: {error}"))?;
    let mut envelopes = Vec::new();
    for (index, line) in content.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let envelope: agent_contracts::RuntimeEventEnvelope = serde_json::from_str(line)
            .map_err(|error| anyhow::anyhow!("parse trace line {}: {error}", index + 1))?;
        envelopes.push(envelope);
    }
    let Some(first) = envelopes.first() else {
        anyhow::bail!("trace {path} contains no events");
    };
    let run_id = first.run_id;
    envelopes.retain(|envelope| envelope.run_id == run_id);
    Ok(envelopes)
}

async fn run_live_compare(
    fixtures: &[&workload::CodingFixture],
    repeats: u32,
    evidence_dir: Option<std::path::PathBuf>,
    allow_dirty: bool,
) -> anyhow::Result<()> {
    bundle::require_clean_tree(allow_dirty)?;
    let model = driver::build_live_coding_model()?;
    let evidence_root = evidence_dir.unwrap_or_else(default_evidence_dir);
    std::fs::create_dir_all(&evidence_root)?;
    eprintln!("evidence dir: {}", evidence_root.display());
    for fixture in fixtures {
        for round in 1..=repeats {
            eprintln!(
                "== live compare {} engine-pair repeat {round}/{repeats} order={:?} ==",
                fixture.id,
                analysis::arm_order(fixture.id, round)
            );
            let dir = tempfile::tempdir()?;
            let pair = bundle::PairSink::claim(
                evidence_root.clone(),
                fixture.id.to_string(),
                round,
                repeats,
                true,
            )?;
            let runs = fixture_driver::compare_engines_live(
                fixture,
                dir.path(),
                model.clone(),
                Some(&pair),
            )
            .await?;
            if repeats > 1 {
                println!("fixture {} repeat {round}/{repeats}", fixture.id);
            }
            print!("{}", fixture_driver::render_live_comparison(&runs));
            print!("{}", bundle::render_evidence(&pair.repeat_path())?);
        }
    }
    Ok(())
}

async fn run_pilot_live(
    only_id: Option<String>,
    repeats: u32,
    evidence_dir: Option<std::path::PathBuf>,
    include_swebench: bool,
    allow_dirty: bool,
) -> anyhow::Result<()> {
    bundle::require_clean_tree(allow_dirty)?;
    let pack = suite::load_pack()?;
    let sample = pilot::select_pilot(&pack)?;
    let mut tasks: Vec<&suite::SuiteTask> = sample.tasks.iter().collect();
    if let Some(id) = &only_id {
        tasks.retain(|task| task.id == *id);
        if tasks.is_empty() {
            anyhow::bail!("{id} is not in the frozen 30-task calibration sample (see --pilot)");
        }
    }
    if include_swebench {
        if !harvest::clone_opt_in() || !harvest::docker_opt_in() {
            anyhow::bail!(
                "--include-swebench requires AGENT_EVAL_SWEBENCH_CLONE=1 and AGENT_EVAL_SWEBENCH_DOCKER=1"
            );
        }
    } else {
        tasks.retain(|task| pilot::is_file_runtime(task));
    }
    if tasks.is_empty() {
        anyhow::bail!("no pilot tasks selected");
    }
    let cells = (tasks.len() as u32)
        .saturating_mul(repeats)
        .saturating_mul(3);
    eprintln!(
        "pilot-run n={} repeats={} engines=3 cells={} include_swebench={} sample={}",
        tasks.len(),
        repeats,
        cells,
        include_swebench,
        sample.sha256
    );
    if repeats != analysis::GATE_REPEATS {
        eprintln!(
            "warning: calibration design is {} repeats; this run uses {repeats}",
            analysis::GATE_REPEATS
        );
    }
    let model = driver::build_live_coding_model()?;
    let evidence_root = evidence_dir.unwrap_or_else(default_evidence_dir);
    std::fs::create_dir_all(&evidence_root)?;
    eprintln!("evidence dir: {}", evidence_root.display());
    for task in tasks {
        for round in 1..=repeats {
            let pair_dir = evidence_root.join(&task.id).join(format!("r{round}"));
            if pair_dir.join("pair.json").is_file() {
                // 已有 pair 不重跑，才能从 file-only 81 格 resume 到剩余 SWE-bench。
                eprintln!(
                    "== skip existing {} repeat {round}/{repeats} ({}) ==",
                    task.id,
                    pair_dir.display()
                );
                continue;
            }
            eprintln!(
                "== pilot {} engine-pair repeat {round}/{repeats} order={:?} ==",
                task.id,
                analysis::arm_order(&task.id, round)
            );
            let dir = tempfile::tempdir()?;
            let pair = bundle::PairSink::claim(
                evidence_root.clone(),
                task.id.clone(),
                round,
                repeats,
                true,
            )?;
            let runs =
                fixture_driver::compare_suite_live(task, dir.path(), model.clone(), Some(&pair))
                    .await?;
            println!("task {} repeat {round}/{repeats}", task.id);
            print!("{}", fixture_driver::render_live_comparison(&runs));
            print!("{}", bundle::render_evidence(&pair.repeat_path())?);
        }
    }
    eprintln!(
        "pilot cells written under {}. --pilot-calibrate that directory; decision=pilot.",
        evidence_root.display()
    );
    Ok(())
}

async fn run_context_bench_live(
    only_id: Option<String>,
    repeats: u32,
    evidence_dir: Option<std::path::PathBuf>,
    allow_dirty: bool,
) -> anyhow::Result<()> {
    bundle::require_clean_tree(allow_dirty)?;
    let pack = context_bench::load_pack()?;
    eprintln!("{}", context_bench::check_pack(&pack)?);
    let model = driver::build_live_coding_model()?;
    let evidence_root = evidence_dir.unwrap_or_else(default_evidence_dir);
    std::fs::create_dir_all(&evidence_root)?;
    eprintln!("evidence dir: {}", evidence_root.display());
    let tasks: Vec<&context_bench::BenchTask> = pack
        .tasks
        .iter()
        .filter(|task| only_id.as_ref().is_none_or(|id| task.id() == id))
        .collect();
    if tasks.is_empty() {
        anyhow::bail!(
            "no context-bench task matches {:?} (see --context-bench)",
            only_id
        );
    }
    for task in tasks {
        for round in 1..=repeats {
            eprintln!(
                "== context-bench {} engines={:?} repeat {round}/{repeats} ==",
                task.id(),
                fixture_driver::bench_arm_order(task, round)
            );
            let dir = tempfile::tempdir()?;
            let pair = bundle::PairSink::claim(
                evidence_root.clone(),
                task.id().to_string(),
                round,
                repeats,
                true,
            )?;
            let runs = fixture_driver::compare_bench_live(
                &pack,
                task,
                dir.path(),
                model.clone(),
                Some(&pair),
            )
            .await?;
            print!("{}", fixture_driver::render_live_comparison(&runs));
            let pair_dir = pair.repeat_path();
            print!("{}", bundle::render_evidence(&pair_dir)?);
        }
    }
    Ok(())
}

async fn run_context_bench_ablation(
    repeats: u32,
    evidence_dir: Option<std::path::PathBuf>,
    allow_dirty: bool,
) -> anyhow::Result<()> {
    bundle::require_clean_tree(allow_dirty)?;
    let pack = context_bench::load_pack()?;
    eprintln!("{}", context_bench::check_pack(&pack)?);
    let task = pack
        .tasks
        .iter()
        .find(|task| task.id() == "semantic_recall")
        .ok_or_else(|| anyhow::anyhow!("context-bench pack is missing semantic_recall"))?;
    let model = driver::build_live_coding_model()?;
    let evidence_root = evidence_dir.unwrap_or_else(|| {
        std::path::PathBuf::from("crates/agent-eval/evidence/context-bench-ablation")
    });
    std::fs::create_dir_all(&evidence_root)?;
    eprintln!("evidence dir: {}", evidence_root.display());
    for round in 1..=repeats {
        eprintln!(
            "== context-bench-ablation semantic_recall arms={:?} repeat {round}/{repeats} ==",
            fixture_driver::ablation_arm_order(round)
        );
        let dir = tempfile::tempdir()?;
        let pair = bundle::PairSink::claim(
            evidence_root.clone(),
            task.id().to_string(),
            round,
            repeats,
            true,
        )?;
        let runs = fixture_driver::compare_ablation_live(
            &pack,
            task,
            dir.path(),
            model.clone(),
            Some(&pair),
        )
        .await?;
        print!("{}", fixture_driver::render_live_comparison(&runs));
        let pair_dir = pair.repeat_path();
        print!("{}", bundle::render_evidence(&pair_dir)?);
    }
    Ok(())
}

async fn run_context_mech_live(
    only: Option<String>,
    repeats: u32,
    evidence_dir: Option<std::path::PathBuf>,
    allow_dirty: bool,
) -> anyhow::Result<()> {
    bundle::require_clean_tree(allow_dirty)?;
    let pack = context_mech::load_pack()?;
    eprintln!("{}", context_mech::check_pack(&pack)?);
    let model = driver::build_live_coding_model()?;
    let evidence_root = evidence_dir
        .unwrap_or_else(|| std::path::PathBuf::from("crates/agent-eval/evidence/context-mech"));
    std::fs::create_dir_all(&evidence_root)?;
    eprintln!("evidence dir: {}", evidence_root.display());
    let tasks: Vec<&context_bench::BenchTask> = pack
        .tasks
        .iter()
        .filter(|task| only.as_deref().is_none_or(|id| task.id() == id))
        .collect();
    anyhow::ensure!(!tasks.is_empty(), "no matching mechanism-v2 task");
    for round in 1..=repeats {
        for task in &tasks {
            eprintln!(
                "== context-mech {} A/C repeat {round}/{repeats} ==",
                task.id()
            );
            let dir = tempfile::tempdir()?;
            let pair = bundle::PairSink::claim(
                evidence_root.clone(),
                task.id().to_string(),
                round,
                repeats,
                true,
            )?;
            let runs = fixture_driver::compare_mech_live(
                &pack,
                task,
                dir.path(),
                model.clone(),
                Some(&pair),
            )
            .await?;
            print!("{}", fixture_driver::render_live_comparison(&runs));
            let pair_dir = pair.repeat_path();
            print!("{}", bundle::render_evidence(&pair_dir)?);
        }
    }
    Ok(())
}

/// Long-flow diagnostic: same shape as the mech runner, but engines run
/// concurrently and the pack/evidence identity is longflow-specific.
async fn run_longflow_live(
    only: Option<String>,
    repeats: u32,
    evidence_dir: Option<std::path::PathBuf>,
    allow_dirty: bool,
) -> anyhow::Result<()> {
    bundle::require_clean_tree(allow_dirty)?;
    let pack = longflow::load_pack()?;
    let model = driver::build_live_coding_model()?;
    let evidence_root = evidence_dir
        .unwrap_or_else(|| std::path::PathBuf::from("crates/agent-eval/evidence/longflow"));
    std::fs::create_dir_all(&evidence_root)?;
    eprintln!("evidence dir: {}", evidence_root.display());
    let tasks: Vec<&context_bench::BenchTask> = pack
        .tasks
        .iter()
        .filter(|task| only.as_deref().is_none_or(|id| task.id() == id))
        .collect();
    anyhow::ensure!(!tasks.is_empty(), "no matching longflow task");
    for round in 1..=repeats {
        for task in &tasks {
            eprintln!(
                "== longflow {} A/C (concurrent) repeat {round}/{repeats} ==",
                task.id()
            );
            let dir = tempfile::tempdir()?;
            let pair = bundle::PairSink::claim(
                evidence_root.clone(),
                task.id().to_string(),
                round,
                repeats,
                true,
            )?;
            let runs = fixture_driver::compare_mech_live_parallel(
                &pack,
                task,
                dir.path(),
                model.clone(),
                Some(&pair),
                longflow::SCHEMA,
                longflow::spec_sha256(),
            )
            .await?;
            print!("{}", fixture_driver::render_live_comparison(&runs));
            let pair_dir = pair.repeat_path();
            print!("{}", bundle::render_evidence(&pair_dir)?);
        }
    }
    Ok(())
}

/// retry_policy_dev live pilot (LONG_TASK_EVALUATION.md layer 2): the C
/// engine on the frozen one-directive fixture, normal/resume with repeats.
async fn run_long_task_live(
    mode_filter: Option<String>,
    repeats: u32,
    evidence_dir: Option<std::path::PathBuf>,
    allow_dirty: bool,
) -> anyhow::Result<()> {
    bundle::require_clean_tree(allow_dirty)?;
    let modes = long_live::PilotMode::parse(mode_filter.as_deref())?;
    anyhow::ensure!((1..=8).contains(&repeats), "repeats must be 1..=8");
    let model = driver::build_live_coding_model()?;
    let evidence_root = evidence_dir
        .unwrap_or_else(|| std::path::PathBuf::from("crates/agent-eval/evidence/retry-pilot"));
    std::fs::create_dir_all(&evidence_root)?;
    eprintln!("evidence dir: {}", evidence_root.display());
    for repeat in 1..=repeats {
        for mode in &modes {
            eprintln!(
                "== retry_policy_dev {} live (C) repeat {repeat}/{repeats} ==",
                mode.id()
            );
            let dir = tempfile::tempdir()?;
            let pair = bundle::PairSink::claim(
                evidence_root.clone(),
                format!("retry_policy_dev-{}", mode.id()),
                repeat,
                repeats,
                true,
            )?;
            let outcome = long_live::run_cell(
                *mode,
                &pair,
                model.clone(),
                dir.path(),
                long_live::CellSwitches::default(),
            )
            .await?;
            println!("{}", outcome.render_line());
            for violation in &outcome.diff_violations {
                println!("diff: {violation}");
            }
            for violation in &outcome.marker_violations {
                println!("marker: {violation}");
            }
            // Best effort: a fresh evidence file can transiently fail to
            // open on Windows (defender/indexer); never lose the run over it.
            match bundle::render_evidence(&pair.cell_dir("dynamic")) {
                Ok(rendered) => println!("{rendered}"),
                Err(e) => eprintln!("warning: evidence render failed: {e}"),
            }
        }
    }
    Ok(())
}

/// The bounded one-cell exact-source/product preflight (`M15_ACCEPTANCE.md`
/// §7 item 7): one `retry_policy_dev` normal cell on a clean HEAD with the
/// product surface and the pinned serving tuple, to prove the tuple can
/// start, edit and finish a fixture before the single predeclared 12-cell
/// window. Execution is identical to a window cell (same pack, runner,
/// retry policy and acceptance profile); only the cell count differs.
async fn run_m15_preflight(
    evidence_dir: Option<std::path::PathBuf>,
    allow_dirty: bool,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        !allow_dirty,
        "--m15-preflight is exact-source evidence and does not permit --allow-dirty"
    );
    let protocol = envfile::get("OPENAI_API_PROTOCOL").unwrap_or_else(|| "auto".into());
    anyhow::ensure!(
        !protocol.trim().eq_ignore_ascii_case("auto"),
        "--m15-preflight requires an explicit OPENAI_API_PROTOCOL pin; auto negotiation is not a reproducible serving identity"
    );
    bundle::require_clean_tree(allow_dirty)?;
    let model = driver::build_live_coding_model()?;
    let evidence_root = evidence_dir
        .unwrap_or_else(|| std::path::PathBuf::from("crates/agent-eval/evidence/m15-preflight"));
    std::fs::create_dir_all(&evidence_root)?;
    eprintln!("evidence dir: {}", evidence_root.display());

    let outcome = long_live::run_pack_cell_retrying(
        &long_live::retry_pack(),
        long_live::PilotMode::Normal,
        evidence_root.clone(),
        "retry_policy_dev-normal".into(),
        1,
        1,
        model,
        long_live::CellSwitches::default(),
        long_live::AcceptanceProfile::M15V1,
        3,
        std::time::Duration::from_secs(30),
    )
    .await?;
    println!("{}", outcome.render_line());

    let cell_dir = outcome
        .evidence_dir
        .clone()
        .ok_or_else(|| anyhow::anyhow!("preflight cell did not record an evidence directory"))?;
    let source_digest = bundle::source_tree_digest();
    let manifest = serde_json::json!({
        "schema": "m15-preflight.v1",
        "source": {
            "clean": true,
            "source_tree_digest": source_digest,
        },
        "serving": {
            "protocol": protocol,
            "model": envfile::get("OPENAI_MODEL").unwrap_or_default(),
            "base_url": envfile::get("OPENAI_BASE_URL"),
        },
        "switches": {
            "project_task_progress": outcome.project_task_progress,
            "project_settlement": outcome.project_settlement,
            "opportunity": outcome.opportunity,
            "recovery_surface": outcome.recovery_surface,
            "settlement_projection_diagnostics": outcome.settlement_projection_diagnostics,
        },
        "cell": {
            "pack_id": outcome.pack_id,
            "mode": outcome.mode.id(),
            "repeat": 1,
            "repeats": 1,
            "dir": cell_dir.display().to_string(),
        },
        "outcome": {
            "verdict": outcome.verdict.id(),
            "passed": outcome.passed,
            "behavior": outcome.behavior,
            "observed_behavior": outcome.observed_behavior,
            "diff": outcome.diff,
            "closure": outcome.closure,
            "continuation": outcome.continuation,
            "provider_health": outcome.provider_health,
            "self_check": outcome.self_check,
            "turn_completed": outcome.turn_completed,
            "task_completed": outcome.task_completed,
            "model_rounds": outcome.model_rounds_phase_one + outcome.model_rounds_phase_two,
            "wall_ms": outcome.wall_ms,
            "error": outcome.error,
        },
    });
    std::fs::write(
        evidence_root.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest)?,
    )?;

    let mut report = String::new();
    report.push_str("# M15 exact-source/product preflight\n\n");
    report.push_str(&format!(
        "One `retry_policy_dev` normal cell on a clean HEAD with the product \
         surface (TaskProgress on, settlement and all advisory candidates off), \
         the pinned serving tuple and explicit protocol, before the single \
         predeclared 12-cell window. Cell dir: `{}`.\n\n",
        cell_dir.display()
    ));
    report.push_str("| dimension | value |\n|---|---|\n");
    report.push_str(&format!(
        "| verdict | {} |\n",
        if outcome.passed { "PASS" } else { "FAIL" }
    ));
    report.push_str(&format!(
        "| cell verdict | {} (behavior {}, diff {}, closure {}, continuation {}) |\n",
        outcome.verdict.id(),
        outcome.behavior,
        outcome.diff,
        outcome.closure,
        outcome.continuation,
    ));
    report.push_str(&format!(
        "| provider health | {} |\n",
        outcome.provider_health
    ));
    report.push_str(&format!(
        "| turns/task closed | {} / {} |\n",
        outcome.turn_completed, outcome.task_completed
    ));
    report.push_str(&format!(
        "| model rounds | {} |\n",
        outcome.model_rounds_phase_one + outcome.model_rounds_phase_two
    ));
    report.push_str(&format!("| wall ms | {} |\n", outcome.wall_ms));
    report.push_str(&format!(
        "| source tree digest | {} |\n",
        source_digest.as_deref().unwrap_or("<unavailable>")
    ));
    report.push_str(&format!(
        "| switches | task_progress={} settlement={} opportunity={} recovery={} diag={} |\n",
        outcome.project_task_progress,
        outcome.project_settlement,
        outcome.opportunity,
        outcome.recovery_surface,
        outcome.settlement_projection_diagnostics,
    ));
    if let Some(error) = &outcome.error {
        report.push_str(&format!("| error | `{error}` |\n"));
    }
    report.push_str(&format!(
        "\nVerdict: {}\n",
        if outcome.passed { "PASS" } else { "FAIL" }
    ));
    std::fs::write(evidence_root.join("REPORT.md"), &report)?;

    println!("preflight evidence: {}", evidence_root.display());
    if !outcome.passed {
        anyhow::bail!("m15 exact-source/product preflight FAILED");
    }
    println!("m15 exact-source/product preflight: PASS");
    Ok(())
}

/// ROADMAP item-8 off/on paired live gate for the advisory
/// completion-opportunity candidate. The switch is the only variable:
/// identical fixture, model/provider, tool surface and substrate, with
/// normal/resume repeats in both arms. Evidence lands per cell with its
/// recorded setting; the runner prints paired facts and leaves promotion
/// judgment to the REPORT.
/// M15 formal acceptance window (`M15_ACCEPTANCE.md` §2): the three
/// development-pack fixtures x {normal, resume} x two repeats, the advisory
/// switch OFF everywhere, immutable per-cell bundles under
/// `evidence/m15-window/`. The pass criteria are mechanical per cell
/// (behavior, diff, health, no runtime error; resume adds
/// exact acknowledged tuple + restored + continued); closure is reported,
/// never gating. Diagnostic subsets use the long-task runner instead.
async fn run_m15_window(
    fixture_filter: Option<String>,
    repeats: u32,
    evidence_dir: Option<std::path::PathBuf>,
    allow_dirty: bool,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        fixture_filter.is_none(),
        "--m15-window is the frozen 12-cell gate and does not accept a fixture filter; use --long-task-live for a diagnostic cell"
    );
    anyhow::ensure!(
        repeats == long_live::DEFAULT_REPEATS,
        "--m15-window requires exactly {} repeats",
        long_live::DEFAULT_REPEATS
    );
    anyhow::ensure!(
        !allow_dirty,
        "--m15-window is formal evidence and does not permit --allow-dirty"
    );
    let protocol = envfile::get("OPENAI_API_PROTOCOL").unwrap_or_else(|| "auto".into());
    anyhow::ensure!(
        !protocol.trim().eq_ignore_ascii_case("auto"),
        "--m15-window requires an explicit OPENAI_API_PROTOCOL pin; auto negotiation is not a reproducible serving identity"
    );
    bundle::require_clean_tree(allow_dirty)?;
    let model = driver::build_live_coding_model()?;
    let evidence_root = evidence_dir
        .unwrap_or_else(|| std::path::PathBuf::from("crates/agent-eval/evidence/m15-window"));
    std::fs::create_dir_all(&evidence_root)?;
    eprintln!("evidence dir: {}", evidence_root.display());

    let packs = vec![
        long_live::m15_diag_pack(),
        long_live::m15_migrate_pack(),
        long_live::retry_pack(),
    ];
    let mut cell_dirs = Vec::new();
    for pack in &packs {
        for repeat in 1..=repeats {
            for mode in [long_live::PilotMode::Normal, long_live::PilotMode::Resume] {
                eprintln!(
                    "== m15 {} {} repeat {repeat}/{repeats} ==",
                    pack.id,
                    mode.id(),
                );
                let dir = tempfile::tempdir()?;
                let pair = bundle::PairSink::claim(
                    evidence_root.clone(),
                    format!("m15-{}-{}", pack.id, mode.id()),
                    repeat,
                    repeats,
                    true,
                )?;
                let outcome = long_live::run_pack_cell(
                    pack,
                    mode,
                    &pair,
                    model.clone(),
                    dir.path(),
                    long_live::CellSwitches::default(),
                    long_live::AcceptanceProfile::M15V1,
                )
                .await?;
                println!("{}", outcome.render_line());
                match bundle::render_evidence(&pair.cell_dir("dynamic")) {
                    Ok(rendered) => println!("{rendered}"),
                    Err(e) => eprintln!("warning: evidence render failed: {e}"),
                }
                cell_dirs.push(pair.cell_dir("dynamic"));
            }
        }
    }

    let pack_ids: Vec<&str> = packs.iter().map(|pack| pack.id).collect();
    let (window_dir, rendered) =
        m15_report::persist_window(&evidence_root, &cell_dirs, &pack_ids, repeats)?;
    print!("{}", rendered.markdown);
    println!("window evidence: {}", window_dir.display());
    println!(
        "mechanical window verdict: {}",
        if rendered.censored {
            "CENSORED"
        } else if rendered.passed {
            "PASS"
        } else {
            "FAILED"
        }
    );
    Ok(())
}

async fn run_opportunity_gate(
    mode_filter: Option<String>,
    repeats: u32,
    evidence_dir: Option<std::path::PathBuf>,
    allow_dirty: bool,
) -> anyhow::Result<()> {
    bundle::require_clean_tree(allow_dirty)?;
    let modes = long_live::PilotMode::parse(mode_filter.as_deref())?;
    anyhow::ensure!((1..=4).contains(&repeats), "repeats must be 1..=4");
    let model = driver::build_live_coding_model()?;
    let evidence_root = evidence_dir
        .unwrap_or_else(|| std::path::PathBuf::from("crates/agent-eval/evidence/opportunity-gate"));
    std::fs::create_dir_all(&evidence_root)?;
    eprintln!("evidence dir: {}", evidence_root.display());

    let mut outcomes = Vec::new();
    for opportunity in [false, true] {
        for repeat in 1..=repeats {
            for mode in &modes {
                eprintln!(
                    "== retry_policy_dev {} live (C, opp={}) repeat {repeat}/{repeats} ==",
                    mode.id(),
                    if opportunity { "on" } else { "off" },
                );
                let dir = tempfile::tempdir()?;
                let pair = bundle::PairSink::claim(
                    evidence_root.clone(),
                    format!(
                        "retry_policy_dev-{}-{}",
                        mode.id(),
                        if opportunity { "on" } else { "off" }
                    ),
                    repeat,
                    repeats,
                    true,
                )?;
                let outcome = long_live::run_cell(
                    *mode,
                    &pair,
                    model.clone(),
                    dir.path(),
                    long_live::CellSwitches {
                        opportunity,
                        recovery_surface: false,
                        project_task_progress: true,
                        project_settlement: false,
                        settlement_projection_diagnostics: false,
                    },
                )
                .await?;
                println!("{}", outcome.render_line());
                match bundle::render_evidence(&pair.cell_dir("dynamic")) {
                    Ok(rendered) => println!("{rendered}"),
                    Err(e) => eprintln!("warning: evidence render failed: {e}"),
                }
                outcomes.push(outcome);
            }
        }
    }

    println!("\n== paired summary (off vs on; facts only) ==");
    for mode in &modes {
        for (label, switch) in [("off", false), ("on", true)] {
            let cells: Vec<&long_live::CellOutcome> = outcomes
                .iter()
                .filter(|cell| cell.mode == *mode && cell.opportunity == switch)
                .collect();
            if cells.is_empty() {
                continue;
            }
            let rounds: Vec<u64> = cells
                .iter()
                .map(|cell| (cell.model_rounds_phase_one + cell.model_rounds_phase_two) as u64)
                .collect();
            println!(
                "{:<6} opp={} cells={} passed={} total_rounds={} offers={} called={} completed={}",
                mode.id(),
                label,
                cells.len(),
                cells.iter().filter(|cell| cell.passed).count(),
                long_live::render_sample_center(&rounds),
                cells
                    .iter()
                    .map(|cell| cell.opportunity_offers.len())
                    .sum::<usize>(),
                cells.iter().filter(|cell| cell.opportunity_called).count(),
                cells
                    .iter()
                    .filter(|cell| cell.closure == "completed")
                    .count(),
            );
        }
    }
    println!("promotion judgment belongs to the evidence REPORT, not this runner");
    Ok(())
}

/// Directory-tool admission paired gate: the three
/// representative packs (create-file retry, diagnosis, multi-file migration)
/// run normal/resume cells with the recovery-surface candidate switch as
/// the only variable. Every cell records its setting in dimensions.json.
/// The runner prints facts only; promotion judgment belongs to the evidence
/// REPORT and requires the frozen criteria (equal mandatory success, lower
/// median aggregate rounds and calls, no new max/p95 tail, reported
/// schema/prompt-token delta).
async fn run_recovery_surface_gate(
    mode_filter: Option<String>,
    repeats: u32,
    evidence_dir: Option<std::path::PathBuf>,
    allow_dirty: bool,
) -> anyhow::Result<()> {
    bundle::require_clean_tree(allow_dirty)?;
    let modes = long_live::PilotMode::parse(mode_filter.as_deref())?;
    anyhow::ensure!((1..=4).contains(&repeats), "repeats must be 1..=4");
    let model = driver::build_live_coding_model()?;
    let evidence_root = evidence_dir.unwrap_or_else(|| {
        std::path::PathBuf::from("crates/agent-eval/evidence/recovery-surface-gate")
    });
    std::fs::create_dir_all(&evidence_root)?;
    eprintln!("evidence dir: {}", evidence_root.display());

    let packs = vec![
        long_live::m15_diag_pack(),
        long_live::m15_migrate_pack(),
        long_live::retry_pack(),
    ];
    let mut outcomes = Vec::new();
    for pack in &packs {
        for recovery_surface in [false, true] {
            for repeat in 1..=repeats {
                for mode in &modes {
                    eprintln!(
                        "== {} {} live (C, recovery={}) repeat {repeat}/{repeats} ==",
                        pack.id,
                        mode.id(),
                        if recovery_surface { "on" } else { "off" },
                    );
                    let dir = tempfile::tempdir()?;
                    let pair = bundle::PairSink::claim(
                        evidence_root.clone(),
                        format!(
                            "{}-{}-{}",
                            pack.id,
                            mode.id(),
                            if recovery_surface { "on" } else { "off" }
                        ),
                        repeat,
                        repeats,
                        true,
                    )?;
                    let outcome = long_live::run_pack_cell(
                        pack,
                        *mode,
                        &pair,
                        model.clone(),
                        dir.path(),
                        long_live::CellSwitches {
                            opportunity: false,
                            recovery_surface,
                            project_task_progress: true,
                            project_settlement: false,
                            settlement_projection_diagnostics: false,
                        },
                        long_live::AcceptanceProfile::M15V1,
                    )
                    .await?;
                    println!("{}", outcome.render_line());
                    match bundle::render_evidence(&pair.cell_dir("dynamic")) {
                        Ok(rendered) => println!("{rendered}"),
                        Err(e) => eprintln!("warning: evidence render failed: {e}"),
                    }
                    outcomes.push(outcome);
                }
            }
        }
    }

    println!("\n== paired summary (baseline off vs recovery on; facts only) ==");
    for pack in &packs {
        for mode in &modes {
            for (label, switch) in [("off", false), ("on", true)] {
                let cells: Vec<&long_live::CellOutcome> = outcomes
                    .iter()
                    .filter(|cell| {
                        cell.pack_id == pack.id
                            && cell.mode == *mode
                            && cell.recovery_surface == switch
                    })
                    .collect();
                if cells.is_empty() {
                    continue;
                }
                let rounds: Vec<u64> = cells
                    .iter()
                    .map(|cell| (cell.model_rounds_phase_one + cell.model_rounds_phase_two) as u64)
                    .collect();
                let max_rounds = rounds.iter().copied().max().unwrap_or(0);
                println!(
                    "{:<13} {:<6} recovery={} cells={} passed={} total_rounds={} max_total_rounds={} completed={}",
                    pack.id,
                    mode.id(),
                    label,
                    cells.len(),
                    cells.iter().filter(|cell| cell.passed).count(),
                    long_live::render_sample_center(&rounds),
                    max_rounds,
                    cells
                        .iter()
                        .filter(|cell| cell.closure == "completed")
                        .count(),
                );
            }
        }
    }
    println!("promotion judgment belongs to the evidence REPORT, not this runner");
    Ok(())
}

const CONV_GATE_RUN_SCHEMA: &str = "agent-eval.conv-gate-run.v1";
const CONV_GATE_VERDICT_SCHEMA: &str = "agent-eval.conv-gate-verdict.v1";

fn require_pinned_conv_protocol(raw: Option<&str>) -> anyhow::Result<&'static str> {
    match provider_openai::OpenAiProtocol::parse(raw.unwrap_or("auto"))
        .map_err(anyhow::Error::msg)?
    {
        provider_openai::OpenAiProtocol::Responses => Ok("responses"),
        provider_openai::OpenAiProtocol::ChatCompletions => Ok("chat"),
        provider_openai::OpenAiProtocol::Auto => anyhow::bail!(
            "INVALID: --conv-gate requires an explicit OPENAI_API_PROTOCOL pin; auto negotiation can make the first arm change the second arm's wire protocol"
        ),
    }
}

/// Claim one immutable parent for the entire causal attempt. Per-cell retry
/// directories remain immutable below it, while plan/preflight/verdict can
/// no longer be overwritten by a later invocation using the same CLI root.
fn claim_conv_gate_run_dir(root: &std::path::Path) -> anyhow::Result<(String, std::path::PathBuf)> {
    let runs = root.join("_runs");
    std::fs::create_dir_all(&runs)?;
    for _ in 0..8 {
        let run_id = agent_contracts::RunId::new().to_string();
        let run_dir = runs.join(format!("run-{run_id}"));
        match std::fs::create_dir(&run_dir) {
            Ok(()) => return Ok((run_id, run_dir)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    anyhow::bail!("could not claim a unique convergence-gate run directory")
}

fn write_new_json(path: &std::path::Path, value: &impl serde::Serialize) -> anyhow::Result<()> {
    use std::io::Write as _;

    let bytes = serde_json::to_vec_pretty(value)?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    Ok(())
}

fn conv_gate_exit(
    verdict: &long_live::ConvGateJudgment,
    verdict_path: &std::path::Path,
) -> anyhow::Result<()> {
    let reason = verdict
        .reasons
        .first()
        .map(String::as_str)
        .unwrap_or("no reason recorded");
    match verdict.state {
        "pass" => Ok(()),
        "invalid" => anyhow::bail!(
            "INVALID: convergence gate evidence is not causally admissible ({reason}); verdict={}",
            verdict_path.display()
        ),
        "inconclusive" => anyhow::bail!(
            "INCONCLUSIVE: convergence gate did not obtain the required exposure ({reason}); verdict={}",
            verdict_path.display()
        ),
        "fail" => anyhow::bail!(
            "FAIL: convergence candidate did not satisfy the frozen gate ({reason}); verdict={}",
            verdict_path.display()
        ),
        state => anyhow::bail!(
            "INVALID: convergence evaluator returned unknown state {state:?}; verdict={}",
            verdict_path.display()
        ),
    }
}

fn write_conv_gate_verdict(
    run_id: &str,
    run_dir: &std::path::Path,
    protocol: &str,
    state: &str,
    reasons: &[String],
    outcomes: &[long_live::CellOutcome],
) -> anyhow::Result<std::path::PathBuf> {
    let off: Vec<&long_live::CellOutcome> = outcomes
        .iter()
        .filter(|cell| !cell.project_settlement)
        .collect();
    let on: Vec<&long_live::CellOutcome> = outcomes
        .iter()
        .filter(|cell| cell.project_settlement)
        .collect();
    let cells: Vec<serde_json::Value> = outcomes
        .iter()
        .map(|cell| {
            let evidence_dir = cell.evidence_dir.as_ref().map(|path| {
                path.strip_prefix(run_dir)
                    .unwrap_or(path)
                    .to_string_lossy()
                    .replace('\\', "/")
            });
            serde_json::json!({
                "pack_id": cell.pack_id,
                "mode": cell.mode.id(),
                "repeat": cell.identity.repeat,
                "arm": if cell.project_settlement { "on" } else { "off" },
                "project_task_progress": cell.project_task_progress,
                "project_settlement": cell.project_settlement,
                "settlement_projection_diagnostics": cell.settlement_projection_diagnostics,
                "settlement_exposed": cell.settlement_seen,
                "passed": cell.passed,
                "evidence_dir": evidence_dir,
                "identity": {
                    "candidate_id": cell.identity.candidate_id,
                    "source_tree_digest": cell.identity.source_tree_digest,
                    "fixture_sha256": cell.identity.fixture_sha256,
                    "tool_surface": cell.identity.tool_surface,
                    "surface_config_digest": cell.identity.surface_config_digest,
                    "prompt_config_digest": cell.identity.prompt_config_digest,
                    "acceptance_domain": cell.identity.acceptance_domain,
                    "acceptance_declaration_revision": cell.identity.acceptance_declaration_revision,
                    "acceptance_source_digest": cell.identity.acceptance_source_digest,
                    "provider_config_digest": cell.identity.provider_config_digest,
                    "settlement_projection_diagnostics": cell.identity.settlement_projection_diagnostics,
                },
            })
        })
        .collect();
    let record = serde_json::json!({
        "schema": CONV_GATE_VERDICT_SCHEMA,
        "run_id": run_id,
        "state": state,
        "classification": state.to_ascii_uppercase(),
        "protocol": protocol,
        "reasons": reasons,
        "off_cells": off.len(),
        "off_exposed": off.iter().filter(|cell| cell.settlement_seen).count(),
        "on_cells": on.len(),
        "on_exposed": on.iter().filter(|cell| cell.settlement_seen).count(),
        "cells": cells,
    });
    let path = run_dir.join("verdict.json");
    write_new_json(&path, &record)?;
    Ok(path)
}

/// Completion Convergence V1 paired live gate: the frozen retry_policy_dev
/// pack runs every normal/resume cell twice with product TaskProgress on in
/// both arms; only the neutral settlement node is projected off versus on.
/// Each cell reports event-derived settlement exposure and candidate-episode
/// rounds/calls/failures. Any planned cell without paired exposure makes
/// the gate inconclusive, never a selected-subset pass; the deterministic
/// verdict (pair parity plus episode efficiency) is printed here, and
/// promotion judgment lives in the evidence REPORT with the frozen
/// criteria.
async fn run_conv_gate(
    mode_filter: Option<String>,
    repeats: u32,
    evidence_dir: Option<std::path::PathBuf>,
    allow_dirty: bool,
) -> anyhow::Result<()> {
    bundle::require_clean_tree(allow_dirty)?;
    let modes = long_live::PilotMode::parse(mode_filter.as_deref())?;
    anyhow::ensure!(
        matches!(repeats, 2 | 4),
        "the counterbalanced convergence gate requires 2 or 4 repeats"
    );
    let configured_protocol = envfile::get("OPENAI_API_PROTOCOL");
    let protocol = require_pinned_conv_protocol(configured_protocol.as_deref())?;
    let evidence_root = evidence_dir
        .unwrap_or_else(|| std::path::PathBuf::from("crates/agent-eval/evidence/conv-gate"));
    std::fs::create_dir_all(&evidence_root)?;
    let (run_id, run_dir) = claim_conv_gate_run_dir(&evidence_root)?;
    eprintln!("evidence run dir: {}", run_dir.display());

    // Fail closed before any provider call if the two same-state requests
    // differ by more than the single settlement fact. Persist the exact
    // deterministic verdict alongside the live cells so a later report
    // cannot assume that unit tests happened to run first.
    let preflight = agent_runtime::settlement_projection_preflight()?;
    let preflight_path = run_dir.join("settlement-preflight.json");
    write_new_json(&preflight_path, &preflight)?;
    let preflight_sha256 = serialized_sha256(&preflight)?;
    let planned_modes: Vec<&str> = modes.iter().map(|mode| mode.id()).collect();
    let manifest = serde_json::json!({
        "schema": CONV_GATE_RUN_SCHEMA,
        "run_id": run_id,
        "candidate_id": "task-progress-settlement-v1",
        "state": "planned",
        "source_tree_digest": bundle::source_tree_digest(),
        "protocol": protocol,
        "model": envfile::get("OPENAI_MODEL").unwrap_or_else(|| "gpt-4o-mini".into()),
        "base_url": envfile::get("OPENAI_BASE_URL").unwrap_or_else(|| DEFAULT_OPENAI_BASE_URL.into()),
        "modes": planned_modes,
        "repeats": repeats,
        "arms": ["off", "on"],
        "project_task_progress": true,
        "settlement_projection_diagnostics": true,
        "preflight": {
            "path": "settlement-preflight.json",
            "sha256": preflight_sha256,
            "schema": preflight.schema,
            "passed": preflight.passed,
        },
        "planned_cells": modes.len() * repeats as usize * 2,
    });
    write_new_json(&run_dir.join("manifest.json"), &manifest)?;
    if !preflight.passed {
        let reasons = vec![
            "settlement projection preflight found a difference outside the declared fact".into(),
        ];
        let verdict_path =
            write_conv_gate_verdict(&run_id, &run_dir, protocol, "invalid", &reasons, &[])?;
        anyhow::bail!(
            "INVALID: settlement projection preflight found an extra request difference; verdict={}",
            verdict_path.display()
        );
    }
    eprintln!(
        "settlement projection preflight: PASS (allowed={})",
        preflight.allowed_difference
    );

    let model = match driver::build_live_coding_model() {
        Ok(model) => model,
        Err(error) => {
            let reasons = vec![format!("provider configuration is unusable: {error:#}")];
            let verdict_path =
                write_conv_gate_verdict(&run_id, &run_dir, protocol, "invalid", &reasons, &[])?;
            anyhow::bail!(
                "INVALID: provider configuration is unusable; verdict={}: {error:#}",
                verdict_path.display()
            );
        }
    };

    let pack = long_live::retry_pack();
    let mut outcomes = Vec::new();
    // Run each logical pair back-to-back and alternate arm order per repeat.
    // This bounds systematic provider/time drift without random state, while
    // stable pair keys remain independent of execution order.
    for repeat in 1..=repeats {
        for mode in &modes {
            let arm_order = if repeat.is_multiple_of(2) {
                ["on", "off"]
            } else {
                ["off", "on"]
            };
            for arm in arm_order {
                eprintln!(
                    "== {} {} {arm} live repeat {repeat}/{repeats} ==",
                    pack.id,
                    mode.id()
                );
                // Cell-level provider retry: a retryable transport outcome
                // reruns the whole cell into `r{n}-attempt{k}` (up to 3
                // runs, 30s/60s backoff), so a provider outage that
                // outlives the request-level retry window cannot silently
                // turn gate evidence into NOT_RUN.
                let outcome = match long_live::run_pack_cell_retrying(
                    &pack,
                    *mode,
                    run_dir.clone(),
                    format!("{}-{}-{}", pack.id, mode.id(), arm),
                    repeat,
                    repeats,
                    model.clone(),
                    long_live::CellSwitches {
                        opportunity: false,
                        recovery_surface: false,
                        project_task_progress: true,
                        project_settlement: arm == "on",
                        settlement_projection_diagnostics: true,
                    },
                    long_live::AcceptanceProfile::M15V1,
                    3,
                    std::time::Duration::from_secs(30),
                )
                .await
                {
                    Ok(outcome) => outcome,
                    Err(error) => {
                        let reasons = vec![format!(
                            "cell harness failed before producing a complete outcome: {error:#}"
                        )];
                        let verdict_path = write_conv_gate_verdict(
                            &run_id, &run_dir, protocol, "invalid", &reasons, &outcomes,
                        )?;
                        anyhow::bail!(
                            "INVALID: convergence cell harness failed; verdict={}: {error:#}",
                            verdict_path.display()
                        );
                    }
                };
                outcomes.push(outcome);
            }
        }
    }

    println!("\n== convergence paired summary (facts only) ==");
    for mode in &modes {
        for (arm, projected) in [("off", false), ("on", true)] {
            let cells: Vec<&long_live::CellOutcome> = outcomes
                .iter()
                .filter(|cell| cell.mode == *mode && cell.project_settlement == projected)
                .collect();
            let exposed: Vec<&long_live::CellOutcome> = cells
                .iter()
                .copied()
                .filter(|cell| cell.settlement_seen)
                .collect();
            let total_rounds: Vec<u64> = cells
                .iter()
                .map(|cell| (cell.model_rounds_phase_one + cell.model_rounds_phase_two) as u64)
                .collect();
            let episode_rounds: Vec<u64> = exposed
                .iter()
                .map(|cell| cell.settlement_episode_rounds)
                .collect();
            let episode_calls: Vec<u64> = exposed
                .iter()
                .map(|cell| cell.settlement_episode_calls)
                .collect();
            println!(
                "{:<6} settlement={} cells={} passed={} total_rounds={} max_total_rounds={} exposed={} episode_rounds={} episode_calls={} completed={}",
                mode.id(),
                arm,
                cells.len(),
                cells.iter().filter(|cell| cell.passed).count(),
                long_live::render_sample_center(&total_rounds),
                total_rounds.iter().copied().max().unwrap_or(0),
                exposed.len(),
                long_live::render_sample_center(&episode_rounds),
                long_live::render_sample_center(&episode_calls),
                cells
                    .iter()
                    .filter(|cell| cell.closure == "completed")
                    .count(),
            );
            if exposed.len() != cells.len() {
                println!(
                    "  exposure incomplete ({} cell(s) saw no settled candidate): gate is inconclusive, not a pass",
                    cells.len() - exposed.len()
                );
            }
        }
    }
    let verdict = long_live::evaluate_conv_gate(&outcomes);
    println!("\n{}", verdict.render());
    let verdict_path = write_conv_gate_verdict(
        &run_id,
        &run_dir,
        protocol,
        verdict.state,
        &verdict.reasons,
        &outcomes,
    )?;
    println!("immutable verdict: {}", verdict_path.display());
    conv_gate_exit(&verdict, &verdict_path)?;
    println!("promotion judgment belongs to the evidence REPORT, not this runner");
    Ok(())
}

/// Read-only event-level slice of every cell in a conv-gate evidence tree:
/// what actually happened after the first settled candidate. Prints a
/// bounded one-line profile per cell plus per-mode/arm observation centers.
/// Accepts both legacy single-arm pair names (`{pack}-{mode}`) and paired-arm
/// names (`{pack}-{mode}-{off,on}`). Never writes.
async fn run_conv_tail(evidence_dir: Option<std::path::PathBuf>) -> anyhow::Result<()> {
    let evidence_root = evidence_dir
        .unwrap_or_else(|| std::path::PathBuf::from("crates/agent-eval/evidence/conv-gate"));
    anyhow::ensure!(
        evidence_root.is_dir(),
        "evidence dir {} not found",
        evidence_root.display()
    );
    let mut rows = Vec::new();
    for entry in std::fs::read_dir(&evidence_root)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let pair_name = entry.file_name().to_string_lossy().into_owned();
        for repeat in std::fs::read_dir(entry.path())? {
            let repeat = repeat?;
            if !repeat.file_type()?.is_dir() {
                continue;
            }
            let events_path = repeat.path().join("dynamic").join("events.jsonl");
            if !events_path.is_file() {
                continue;
            }
            let events = load_events_jsonl(&events_path)?;
            let profile = crate::metrics::settlement_episode_profile(&events);
            rows.push((
                pair_name.clone(),
                repeat.file_name().to_string_lossy().into_owned(),
                events.len(),
                profile,
            ));
        }
    }
    rows.sort_by(|left, right| left.0.cmp(&right.0).then(left.1.cmp(&right.1)));
    println!(
        "== settlement episode profile (read-only, from {} ) ==",
        evidence_root.display()
    );
    println!(
        "pair                         rep events  episodes first_seq no_prog redundant advanced world_ch invalid reconf resolved episode_failed tools(read/verify/edit/process/shell) terminals"
    );
    let mut mode_samples: std::collections::BTreeMap<String, Vec<(u64, u64, u64)>> =
        std::collections::BTreeMap::new();
    for (pair, repeat, event_count, profile) in &rows {
        // Pair names are `{pack}-{mode}` (legacy single-arm evidence) or
        // `{pack}-{mode}-{off,on}` (paired arms); the arm, when present,
        // is the last dash-separated suffix.
        let mut segments = pair.rsplit('-');
        let tail = segments.next().unwrap_or(pair);
        let (mode, arm) = if tail == "off" || tail == "on" {
            (
                segments
                    .next()
                    .filter(|suffix| *suffix == "normal" || *suffix == "resume")
                    .unwrap_or(pair),
                tail,
            )
        } else {
            (tail, "")
        };
        let delta = |name: &str| profile.episode_deltas.get(name).copied().unwrap_or(0);
        let tool = |name: &str| profile.episode_tool_calls.get(name).copied().unwrap_or(0);
        let failed = |name: &str| profile.episode_failed_tools.get(name).copied().unwrap_or(0);
        let settled = profile
            .first_settled_at_seq
            .map(|seq| format!("seq:{seq}"))
            .unwrap_or_else(|| "none".into());
        let (read, verify) = (tool("fs.read"), tool("verify.run"));
        let (edits, failed_edits) = (tool("edit.patch"), failed("edit.patch"));
        let (process, shell) = (tool("process.run"), tool("shell.exec"));
        let terminals = profile
            .episode_terminals
            .iter()
            .map(|(terminal, count)| format!("{}:{count}", terminal.id()))
            .collect::<Vec<_>>()
            .join(",");
        println!(
            "{:<28} {:<3} {:<7} {:<6} {:<9} {:<7} {:<6} {:<6} {:<7} {:<7} {:<6} {:<8} {:<14} {} {} {} {}",
            pair,
            repeat,
            event_count,
            profile.episodes,
            settled,
            delta("no_progress"),
            delta("redundant_evidence"),
            delta("evidence_advanced"),
            delta("observed_world_change"),
            delta("world_invalidated_unknown"),
            delta("evidence_reconfirmed"),
            delta("obligation_resolved"),
            profile.episode_failures,
            format_args!("{read}/{verify}"),
            format_args!("{edits}(er:{failed_edits})"),
            format_args!("{process}/{shell}"),
            terminals,
        );
        let group = if arm.is_empty() {
            mode.to_string()
        } else {
            format!("{mode}/{arm}")
        };
        mode_samples.entry(group).or_default().push((
            delta("no_progress"),
            delta("redundant_evidence"),
            profile.episode_failures,
        ));
    }
    println!();
    for (group, samples) in &mode_samples {
        let no_progress: Vec<u64> = samples.iter().map(|row| row.0).collect();
        let redundant: Vec<u64> = samples.iter().map(|row| row.1).collect();
        let failed: Vec<u64> = samples.iter().map(|row| row.2).collect();
        println!(
            "{:<12} episode no_progress={} redundant={} episode_failed={} (n={})",
            group,
            long_live::render_sample_center(&no_progress),
            long_live::render_sample_center(&redundant),
            long_live::render_sample_center(&failed),
            samples.len()
        );
    }
    Ok(())
}

fn load_events_jsonl(
    path: &std::path::Path,
) -> anyhow::Result<Vec<agent_contracts::RuntimeEventEnvelope>> {
    let text = std::fs::read_to_string(path)?;
    let mut events = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        events.push(serde_json::from_str(line)?);
    }
    Ok(events)
}

/// Calibrated `retry_diag_dev` live smoke: advisory candidates stay off while
/// product TaskProgress stays on. Only the diag pack runs,
/// and each cell proves the fixture is solvable by the current serving
/// before a formal window spends its 12-cell budget.
async fn run_diag_smoke(
    mode_filter: Option<String>,
    repeats: u32,
    evidence_dir: Option<std::path::PathBuf>,
    allow_dirty: bool,
) -> anyhow::Result<()> {
    bundle::require_clean_tree(allow_dirty)?;
    let modes = long_live::PilotMode::parse(mode_filter.as_deref())?;
    anyhow::ensure!((1..=4).contains(&repeats), "repeats must be 1..=4");
    let model = driver::build_live_coding_model()?;
    let evidence_root = evidence_dir
        .unwrap_or_else(|| std::path::PathBuf::from("crates/agent-eval/evidence/diag-smoke"));
    std::fs::create_dir_all(&evidence_root)?;
    eprintln!("evidence dir: {}", evidence_root.display());

    let pack = long_live::m15_diag_pack();
    let mut outcomes = Vec::new();
    for repeat in 1..=repeats {
        for mode in &modes {
            eprintln!(
                "== {} {} live (C, recovery off) repeat {repeat}/{repeats} ==",
                pack.id,
                mode.id(),
            );
            let dir = tempfile::tempdir()?;
            let pair = bundle::PairSink::claim(
                evidence_root.clone(),
                format!("{}-{}", pack.id, mode.id()),
                repeat,
                repeats,
                true,
            )?;
            let outcome = long_live::run_pack_cell(
                &pack,
                *mode,
                &pair,
                model.clone(),
                dir.path(),
                long_live::CellSwitches {
                    opportunity: false,
                    recovery_surface: false,
                    project_task_progress: true,
                    project_settlement: false,
                    settlement_projection_diagnostics: false,
                },
                long_live::AcceptanceProfile::M15V1,
            )
            .await?;
            println!("{}", outcome.render_line());
            match bundle::render_evidence(&pair.cell_dir("dynamic")) {
                Ok(rendered) => println!("{rendered}"),
                Err(e) => eprintln!("warning: evidence render failed: {e}"),
            }
            outcomes.push(outcome);
        }
    }

    println!("\n== diag smoke summary (facts only) ==");
    for mode in &modes {
        let cells: Vec<&long_live::CellOutcome> =
            outcomes.iter().filter(|cell| cell.mode == *mode).collect();
        let rounds: Vec<u64> = cells
            .iter()
            .map(|cell| (cell.model_rounds_phase_one + cell.model_rounds_phase_two) as u64)
            .collect();
        let max_rounds = rounds.iter().copied().max().unwrap_or(0);
        println!(
            "{:<13} {:<6} cells={} passed={} total_rounds={} max_total_rounds={} completed={}",
            pack.id,
            mode.id(),
            cells.len(),
            cells.iter().filter(|cell| cell.passed).count(),
            long_live::render_sample_center(&rounds),
            max_rounds,
            cells
                .iter()
                .filter(|cell| cell.closure == "completed")
                .count(),
        );
    }
    println!(
        "solvability judgment belongs to the per-cell oracle/hidden evidence, not this runner"
    );
    Ok(())
}

async fn tool_edit_model_spec() -> anyhow::Result<agent_contracts::ToolSpec> {
    use agent_contracts::ToolDispatcher as _;

    let dir = tempfile::tempdir()?;
    let workspace = agent_workspace::Workspace::open(dir.path()).await?;
    let dispatcher = tool_runtime::BuiltinToolDispatcher::new(workspace)?;
    dispatcher
        .specs()
        .into_iter()
        .find(|spec| spec.name == "edit.patch")
        .map(agent_contracts::ToolSpec::compact_for_model_surface)
        .ok_or_else(|| anyhow::anyhow!("production surface omitted edit.patch"))
}

fn serialized_sha256(value: &impl serde::Serialize) -> anyhow::Result<String> {
    use sha2::{Digest as _, Sha256};

    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(value)?)))
}

fn checked_percentile(samples: &mut [u64], percentile: u64) -> Option<u64> {
    if samples.is_empty() {
        return None;
    }
    samples.sort_unstable();
    Some(metrics::percentile(samples, percentile))
}

const DEFAULT_OPENAI_BASE_URL: &str = "https://api.openai.com/v1";

fn model_identity(model: Option<&str>, base_url: Option<&str>) -> Option<String> {
    let model = model.map(str::trim).filter(|value| !value.is_empty())?;
    let base_url = match base_url {
        Some(value) => value.trim(),
        None => DEFAULT_OPENAI_BASE_URL,
    };
    if base_url.is_empty() {
        return None;
    }
    Some(format!("{base_url}\n{model}"))
}

#[derive(Clone, Copy, Debug, serde::Serialize)]
struct ToolEditCellIdentityChecks {
    manifest_schema_matches: bool,
    fixture_id_matches: bool,
    engine_is_production: bool,
    repeat_matches: bool,
    repeats_match_plan: bool,
    live: bool,
    fixture_sha256_matches_plan: bool,
    source_tree_digest_present: bool,
    source_tree_digest_matches_plan: bool,
    model_identity_nonempty: bool,
    model_identity_matches_plan: bool,
}

impl ToolEditCellIdentityChecks {
    fn passed(self) -> bool {
        self.manifest_schema_matches
            && self.fixture_id_matches
            && self.engine_is_production
            && self.repeat_matches
            && self.repeats_match_plan
            && self.live
            && self.fixture_sha256_matches_plan
            && self.source_tree_digest_present
            && self.source_tree_digest_matches_plan
            && self.model_identity_nonempty
            && self.model_identity_matches_plan
    }
}

fn tool_edit_cell_identity_checks(
    manifest: &bundle::CellManifest,
    fixture_id: &str,
    repeat: u32,
    repeats: u32,
    fixture_sha256: &str,
    source_tree_digest: &str,
    planned_model_identity: &str,
) -> ToolEditCellIdentityChecks {
    let actual_model_identity = model_identity(
        manifest.openai_model.as_deref(),
        manifest.openai_base_url.as_deref(),
    );
    ToolEditCellIdentityChecks {
        manifest_schema_matches: manifest.schema == bundle::CELL_SCHEMA,
        fixture_id_matches: manifest.fixture_id == fixture_id,
        engine_is_production: manifest.engine == "production",
        repeat_matches: manifest.repeat == repeat,
        repeats_match_plan: manifest.repeats == repeats,
        live: manifest.live,
        fixture_sha256_matches_plan: manifest.fixture_sha256 == fixture_sha256,
        source_tree_digest_present: manifest.source_tree_digest.is_some(),
        source_tree_digest_matches_plan: manifest.source_tree_digest.as_deref()
            == Some(source_tree_digest),
        model_identity_nonempty: actual_model_identity.is_some(),
        model_identity_matches_plan: actual_model_identity.as_deref()
            == Some(planned_model_identity),
    }
}

#[derive(Debug)]
struct ToolEditRecord {
    cell: String,
    conflict: tool_edit_pack::ConflictContract,
    gate: tool_edit_gate::ToolEditGateReport,
    summary: bundle::CellSummary,
    manifest: bundle::CellManifest,
    identity: ToolEditCellIdentityChecks,
}

#[derive(Clone, Copy, Debug)]
struct ProviderUsageCell {
    tokens: Option<u64>,
    usage_incomplete: bool,
    tokens_lower_bound: bool,
}

impl ProviderUsageCell {
    fn from_summary(summary: &bundle::CellSummary) -> Self {
        Self {
            tokens: summary
                .metrics
                .get("provider_tokens_total")
                .and_then(serde_json::Value::as_u64),
            usage_incomplete: summary.usage_incomplete,
            tokens_lower_bound: summary.provider_tokens_lower_bound,
        }
    }
}

#[derive(Debug, serde::Serialize)]
struct ProviderUsageRollup {
    usage_complete_cells: usize,
    usage_incomplete_cells: usize,
    provider_tokens_lower_bound_cells: usize,
    provider_tokens_lower_bound: bool,
    provider_tokens_total: u64,
    provider_token_percentile_samples: usize,
    provider_tokens_p50: Option<u64>,
    provider_tokens_p95: Option<u64>,
}

fn provider_usage_rollup(
    cells: impl IntoIterator<Item = ProviderUsageCell>,
) -> ProviderUsageRollup {
    let mut usage_incomplete_cells = 0usize;
    let mut provider_tokens_lower_bound_cells = 0usize;
    let mut provider_tokens_total = 0u64;
    let mut complete_samples = Vec::new();
    for cell in cells {
        let usage_incomplete = cell.usage_incomplete || cell.tokens.is_none();
        let tokens_lower_bound = cell.tokens_lower_bound || usage_incomplete;
        usage_incomplete_cells += usize::from(usage_incomplete);
        provider_tokens_lower_bound_cells += usize::from(tokens_lower_bound);
        if let Some(tokens) = cell.tokens {
            provider_tokens_total = provider_tokens_total.saturating_add(tokens);
            if !usage_incomplete && !tokens_lower_bound {
                complete_samples.push(tokens);
            }
        }
    }
    let usage_complete_cells = complete_samples.len();
    let provider_tokens_p50 = checked_percentile(&mut complete_samples.clone(), 50);
    let provider_tokens_p95 = checked_percentile(&mut complete_samples, 95);
    ProviderUsageRollup {
        usage_complete_cells,
        usage_incomplete_cells,
        provider_tokens_lower_bound_cells,
        provider_tokens_lower_bound: provider_tokens_lower_bound_cells > 0,
        provider_tokens_total,
        provider_token_percentile_samples: usage_complete_cells,
        provider_tokens_p50,
        provider_tokens_p95,
    }
}

#[allow(clippy::too_many_arguments)]
async fn collect_tool_edit_cell(
    pack: &tool_edit_pack::ToolEditPack,
    task: &tool_edit_pack::ToolEditTask,
    round: u32,
    repeats: u32,
    evidence_root: &std::path::Path,
    model: std::sync::Arc<dyn agent_contracts::ModelTransport>,
    task_sha256: &str,
    source_tree_digest: &str,
    planned_model_identity: &str,
) -> anyhow::Result<ToolEditRecord> {
    let dir = tempfile::tempdir()?;
    let pair = bundle::PairSink::claim(
        evidence_root.to_path_buf(),
        task.id().to_string(),
        round,
        repeats,
        true,
    )?;
    let run =
        fixture_driver::run_tool_edit_live(pack, task, dir.path(), model, Some(&pair)).await?;
    print!(
        "{}",
        fixture_driver::render_live_comparison(std::slice::from_ref(&run))
    );
    let pair_dir = pair.repeat_path();
    print!("{}", bundle::render_evidence(&pair_dir)?);
    let cell_dir = pair.cell_dir("production");
    for required in [
        "events.jsonl",
        "gate.json",
        "manifest.json",
        "summary.json",
        "tool-edit.json",
        "verify.json",
        "workspace.json",
    ] {
        anyhow::ensure!(
            cell_dir.join(required).is_file(),
            "incomplete tool-edit cell {}: missing {required}",
            cell_dir.display()
        );
    }
    let gate: tool_edit_gate::ToolEditGateReport =
        serde_json::from_str(&std::fs::read_to_string(cell_dir.join("gate.json"))?)?;
    let summary: bundle::CellSummary =
        serde_json::from_str(&std::fs::read_to_string(cell_dir.join("summary.json"))?)?;
    let manifest: bundle::CellManifest =
        serde_json::from_str(&std::fs::read_to_string(cell_dir.join("manifest.json"))?)?;
    let identity = tool_edit_cell_identity_checks(
        &manifest,
        task.id(),
        round,
        repeats,
        task_sha256,
        source_tree_digest,
        planned_model_identity,
    );
    Ok(ToolEditRecord {
        cell: format!("{}/r{round}/production", task.id()),
        conflict: task.file.trace.conflict,
        gate,
        summary,
        manifest,
        identity,
    })
}

#[allow(clippy::too_many_arguments)]
fn write_incomplete_tool_edit_summary(
    evidence_root: &std::path::Path,
    expected_cells: &[String],
    completed: &[ToolEditRecord],
    failed_cell: &str,
    error: &anyhow::Error,
    source_tree_digest: &str,
    gate_implementation_sha256: &str,
    edit_patch_spec_sha256: &str,
) -> anyhow::Result<()> {
    let error: String = error.to_string().chars().take(1_000).collect();
    let summary = serde_json::json!({
        "schema": "agent-eval.tool-edit-run-summary.v2",
        "verdict": "fail",
        "acceptance_eligible": false,
        "complete": false,
        "expected_cells": expected_cells.len(),
        "completed_cells": completed.len(),
        "completed_cell_ids": completed.iter().map(|record| record.cell.as_str()).collect::<Vec<_>>(),
        "failed_cell": failed_cell,
        "error": error,
        "source_tree_digest": source_tree_digest,
        "gate_schema": tool_edit_gate::SCHEMA,
        "gate_implementation_sha256": gate_implementation_sha256,
        "edit_patch_model_spec_sha256": edit_patch_spec_sha256,
    });
    std::fs::write(
        evidence_root.join("run-summary.json"),
        serde_json::to_string_pretty(&summary)?,
    )?;
    Ok(())
}

async fn run_tool_edit_live(
    only: Option<String>,
    repeats: u32,
    evidence_dir: Option<std::path::PathBuf>,
    allow_dirty: bool,
) -> anyhow::Result<()> {
    bundle::require_clean_tree(allow_dirty)?;
    let pack = tool_edit_pack::load_pack()?;
    // Fail before the first provider call if fixture bytes or SHA identities
    // drifted. Live cells never repair or reinterpret the pack.
    tool_edit_pack::check_pack(&pack)?;
    let full_pack = only.is_none();
    let tasks: Vec<&tool_edit_pack::ToolEditTask> = match only {
        Some(id) => vec![
            pack.task(&id)
                .ok_or_else(|| anyhow::anyhow!("unknown tool-edit task: {id} (see --tool-edit)"))?,
        ],
        None => pack.tasks.iter().collect(),
    };
    let evidence_root = evidence_dir.unwrap_or_else(default_evidence_dir);
    if evidence_root.exists() {
        anyhow::ensure!(
            std::fs::read_dir(&evidence_root)?.next().is_none(),
            "tool-edit evidence directory must be empty: {}",
            evidence_root.display()
        );
    }
    std::fs::create_dir_all(&evidence_root)?;
    let edit_patch_spec = tool_edit_model_spec().await?;
    let edit_patch_spec_sha256 = serialized_sha256(&edit_patch_spec)?;
    let gate_implementation_sha256 = tool_edit_gate::implementation_sha256();
    let expected_cells: Vec<String> = tasks
        .iter()
        .flat_map(|task| {
            (1..=repeats).map(move |round| format!("{}/r{round}/production", task.id()))
        })
        .collect();
    let mut task_sha256s = std::collections::BTreeMap::new();
    for task in &tasks {
        task_sha256s.insert(task.id().to_string(), tool_edit_pack::task_sha256(task)?);
    }
    let source_tree_digest = bundle::source_tree_digest().ok_or_else(|| {
        anyhow::anyhow!(
            "Tool Edit live requires a source_tree_digest; git source identity is unavailable"
        )
    })?;
    let planned_model = envfile::get("OPENAI_MODEL")
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "Tool Edit live requires an explicit non-empty OPENAI_MODEL for evidence identity"
            )
        })?;
    let planned_base_url = envfile::get("OPENAI_BASE_URL");
    let planned_model_identity =
        model_identity(Some(planned_model.as_str()), planned_base_url.as_deref())
            .ok_or_else(|| anyhow::anyhow!("Tool Edit live model identity is empty"))?;
    let plan = serde_json::json!({
        "schema": "agent-eval.tool-edit-run-plan.v2",
        "status": "planned",
        "scope": if full_pack { "full_pack" } else { "single_task" },
        "allow_dirty": allow_dirty,
        "pack_schema": tool_edit_pack::SCHEMA,
        "spec_sha256": tool_edit_pack::spec_sha256(),
        "pack_digest": tool_edit_pack::pack_digest(&pack)?,
        "gate_schema": tool_edit_gate::SCHEMA,
        "gate_implementation_sha256": gate_implementation_sha256,
        "edit_patch_model_spec_sha256": edit_patch_spec_sha256,
        "edit_patch_model_spec": edit_patch_spec,
        "source_tree_digest": source_tree_digest,
        "task_sha256s": task_sha256s,
        "model_identity": {
            "model": planned_model,
            "base_url": planned_base_url.as_deref().unwrap_or(DEFAULT_OPENAI_BASE_URL),
        },
        "task_ids": tasks.iter().map(|task| task.id()).collect::<Vec<_>>(),
        "repeats": repeats,
        "expected_cells": expected_cells,
    });
    std::fs::write(
        evidence_root.join("run-plan.json"),
        serde_json::to_string_pretty(&plan)?,
    )?;
    let model = driver::build_live_coding_model()?;
    eprintln!(
        "tool-edit pack={} gate={} tasks={} repeats={} cells={} surface=production-default engine=dynamic evidence={}",
        tool_edit_pack::SCHEMA,
        tool_edit_gate::SCHEMA,
        tasks.len(),
        repeats,
        tasks.len() as u32 * repeats,
        evidence_root.display()
    );

    let mut records = Vec::with_capacity(expected_cells.len());
    for task in &tasks {
        let task_sha256 = task_sha256s
            .get(task.id())
            .expect("every planned Tool Edit task has a SHA-256");
        for round in 1..=repeats {
            eprintln!("== tool-edit {} repeat {round}/{repeats} ==", task.id());
            let failed_cell = format!("{}/r{round}/production", task.id());
            match collect_tool_edit_cell(
                &pack,
                task,
                round,
                repeats,
                &evidence_root,
                model.clone(),
                task_sha256,
                &source_tree_digest,
                &planned_model_identity,
            )
            .await
            {
                Ok(record) => records.push(record),
                Err(error) => {
                    write_incomplete_tool_edit_summary(
                        &evidence_root,
                        &expected_cells,
                        &records,
                        &failed_cell,
                        &error,
                        &source_tree_digest,
                        &gate_implementation_sha256,
                        &edit_patch_spec_sha256,
                    )?;
                    return Err(error.context(format!("Tool Edit cell {failed_cell} failed")));
                }
            }
        }
    }

    let completed_cells: std::collections::BTreeSet<&str> =
        records.iter().map(|record| record.cell.as_str()).collect();
    let expected_cell_set: std::collections::BTreeSet<&str> =
        expected_cells.iter().map(String::as_str).collect();
    let exact_cell_set = completed_cells == expected_cell_set;
    let identity_checks = ToolEditCellIdentityChecks {
        manifest_schema_matches: records
            .iter()
            .all(|record| record.identity.manifest_schema_matches),
        fixture_id_matches: records
            .iter()
            .all(|record| record.identity.fixture_id_matches),
        engine_is_production: records
            .iter()
            .all(|record| record.identity.engine_is_production),
        repeat_matches: records.iter().all(|record| record.identity.repeat_matches),
        repeats_match_plan: records
            .iter()
            .all(|record| record.identity.repeats_match_plan),
        live: records.iter().all(|record| record.identity.live),
        fixture_sha256_matches_plan: records
            .iter()
            .all(|record| record.identity.fixture_sha256_matches_plan),
        source_tree_digest_present: records
            .iter()
            .all(|record| record.identity.source_tree_digest_present),
        source_tree_digest_matches_plan: records
            .iter()
            .all(|record| record.identity.source_tree_digest_matches_plan),
        model_identity_nonempty: records
            .iter()
            .all(|record| record.identity.model_identity_nonempty),
        model_identity_matches_plan: records
            .iter()
            .all(|record| record.identity.model_identity_matches_plan),
    };
    let model_identities: std::collections::BTreeSet<String> = records
        .iter()
        .filter_map(|record| {
            model_identity(
                record.manifest.openai_model.as_deref(),
                record.manifest.openai_base_url.as_deref(),
            )
        })
        .collect();
    let model_identity_unique = model_identities.len() == 1;
    let identity_passed = identity_checks.passed() && model_identity_unique;
    let source_identity_consistent = identity_checks.source_tree_digest_present
        && identity_checks.source_tree_digest_matches_plan;
    let strict_passed = records
        .iter()
        .filter(|record| record.gate.strict_passed)
        .count();
    let gate_passed = records.iter().filter(|record| record.gate.passed).count();
    let non_conflict_cells = records
        .iter()
        .filter(|record| record.conflict == tool_edit_pack::ConflictContract::None)
        .count();
    let non_conflict_first_attempt_passed = records
        .iter()
        .filter(|record| {
            record.conflict == tool_edit_pack::ConflictContract::None
                && record.gate.valid_call_first_attempt_success
        })
        .count();
    let stale_proactive = records
        .iter()
        .filter(|record| {
            record.conflict == tool_edit_pack::ConflictContract::StaleOrRevalidated
                && record.gate.passed
                && record.gate.conflict_route.as_deref() == Some("proactive")
        })
        .count();
    let stale_reactive = records
        .iter()
        .filter(|record| {
            record.conflict == tool_edit_pack::ConflictContract::StaleOrRevalidated
                && record.gate.passed
                && record.gate.conflict_route.as_deref() == Some("reactive")
        })
        .count();
    let mut wall_samples: Vec<u64> = records
        .iter()
        .map(|record| record.summary.wall_ms)
        .collect();
    let wall_ms_total = wall_samples.iter().copied().fold(0u64, u64::saturating_add);
    let wall_ms_p50 = checked_percentile(&mut wall_samples.clone(), 50);
    let wall_ms_p95 = checked_percentile(&mut wall_samples, 95);
    let provider_usage = provider_usage_rollup(
        records
            .iter()
            .map(|record| ProviderUsageCell::from_summary(&record.summary)),
    );
    let sum_gate = |project: fn(&tool_edit_gate::ToolEditGateReport) -> u64| {
        records.iter().fold(0_u64, |total, record| {
            total.saturating_add(project(&record.gate))
        })
    };
    let passed = exact_cell_set && identity_passed && gate_passed == expected_cells.len();
    let usage_complete =
        provider_usage.usage_incomplete_cells == 0 && !provider_usage.provider_tokens_lower_bound;
    let acceptance_eligible = full_pack
        && repeats == tool_edit_pack::DEFAULT_REPEATS
        && !allow_dirty
        && usage_complete
        && passed;
    let models: std::collections::BTreeSet<String> = records
        .iter()
        .filter_map(|record| record.manifest.openai_model.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .collect();
    let base_urls: std::collections::BTreeSet<String> = records
        .iter()
        .filter_map(|record| record.manifest.openai_base_url.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .collect();
    let cells: Vec<serde_json::Value> = records
        .iter()
        .map(|record| {
            let provider_usage = ProviderUsageCell::from_summary(&record.summary);
            serde_json::json!({
                "cell": record.cell,
                "conflict": record.conflict,
                "strict_passed": record.gate.strict_passed,
                "gate_passed": record.gate.passed,
                "first_attempt_passed": record.gate.valid_call_first_attempt_success,
                "first_patch_exact_hunks": record.gate.first_patch_exact_hunks,
                "fixture_mutation_evidence_valid": record.gate.fixture_mutation_evidence_valid,
                "conflict_route": record.gate.conflict_route,
                "patch_attempts": record.gate.patch_attempts,
                "patch_failures": record.gate.patch_failures,
                "rounds": record.gate.model_rounds,
                "wall_ms": record.summary.wall_ms,
                "provider_tokens_total": provider_usage.tokens,
                "usage_incomplete": provider_usage.usage_incomplete,
                "provider_tokens_lower_bound": provider_usage.tokens_lower_bound,
                "identity": record.identity,
                "identity_passed": record.identity.passed(),
                "violations": record.gate.violations,
            })
        })
        .collect();
    let identity_summary = serde_json::json!({
        "passed": identity_passed,
        "manifest_schema_matches": identity_checks.manifest_schema_matches,
        "fixture_id_matches": identity_checks.fixture_id_matches,
        "engine_is_production": identity_checks.engine_is_production,
        "repeat_matches": identity_checks.repeat_matches,
        "repeats_match_plan": identity_checks.repeats_match_plan,
        "live": identity_checks.live,
        "fixture_sha256_matches_plan": identity_checks.fixture_sha256_matches_plan,
        "source_tree_digest_present": identity_checks.source_tree_digest_present,
        "source_tree_digest_matches_plan": identity_checks.source_tree_digest_matches_plan,
        "model_identity_nonempty": identity_checks.model_identity_nonempty,
        "model_identity_matches_plan": identity_checks.model_identity_matches_plan,
        "model_identity_unique": model_identity_unique,
    });
    let mut run_summary = serde_json::json!({
        "schema": "agent-eval.tool-edit-run-summary.v2",
        "verdict": if passed { if acceptance_eligible { "acceptance_pass" } else { "diagnostic_pass" } } else { "fail" },
        "acceptance_eligible": acceptance_eligible,
        "usage_complete": usage_complete,
        "complete": exact_cell_set,
        "identity_passed": identity_passed,
        "identity": identity_summary,
        "source_identity_consistent": source_identity_consistent,
        "source_tree_digest": source_tree_digest,
        "task_sha256s": task_sha256s,
        "expected_cells": expected_cells.len(),
        "completed_cells": records.len(),
        "strict_passed": strict_passed,
        "gate_passed": gate_passed,
        "non_conflict_first_attempt_passed": non_conflict_first_attempt_passed,
        "non_conflict_cells": non_conflict_cells,
        "stale_proactive_passed": stale_proactive,
        "stale_reactive_passed": stale_reactive,
    });
    let summary_metrics = serde_json::json!({
        "patch_attempts": sum_gate(|gate| gate.patch_attempts),
        "patch_failures": sum_gate(|gate| gate.patch_failures),
        "stale_refusals": sum_gate(|gate| gate.stale_refusals),
        "non_stale_failures": sum_gate(|gate| gate.non_stale_failures),
        "patch_revision_provenance_failures": sum_gate(|gate| gate.patch_revision_provenance_failures),
        "patch_target_mismatches": sum_gate(|gate| gate.patch_target_mismatches),
        "patch_hunk_contract_failures": sum_gate(|gate| gate.patch_hunk_contract_failures),
        "read_identity_failures": sum_gate(|gate| gate.read_identity_failures),
        "forbidden_calls": sum_gate(|gate| gate.forbidden_calls),
        "confirm_reads_after_success": sum_gate(|gate| gate.confirm_reads_after_success),
        "commit_not_applied": sum_gate(|gate| gate.commit_not_applied),
        "commit_recovery_required": sum_gate(|gate| gate.commit_recovery_required),
        "commit_unknown": sum_gate(|gate| gate.commit_unknown),
        "model_rounds": sum_gate(|gate| gate.model_rounds),
        "fs_read_bytes": sum_gate(|gate| gate.fs_read_bytes),
        "wall_ms_total": wall_ms_total,
        "wall_ms_p50": wall_ms_p50,
        "wall_ms_p95": wall_ms_p95,
        "usage_complete_cells": provider_usage.usage_complete_cells,
        "usage_incomplete_cells": provider_usage.usage_incomplete_cells,
        "provider_tokens_lower_bound_cells": provider_usage.provider_tokens_lower_bound_cells,
        "provider_tokens_lower_bound": provider_usage.provider_tokens_lower_bound,
        "provider_tokens_total": provider_usage.provider_tokens_total,
        "provider_token_percentile_samples": provider_usage.provider_token_percentile_samples,
        "provider_tokens_p50": provider_usage.provider_tokens_p50,
        "provider_tokens_p95": provider_usage.provider_tokens_p95,
        "models": models,
        "base_urls": base_urls,
        "model_identities": model_identities,
        "gate_schema": tool_edit_gate::SCHEMA,
        "gate_implementation_sha256": gate_implementation_sha256,
        "edit_patch_model_spec_sha256": edit_patch_spec_sha256,
        "cells": cells,
    });
    run_summary
        .as_object_mut()
        .expect("Tool Edit run summary is an object")
        .extend(
            summary_metrics
                .as_object()
                .expect("Tool Edit metric summary is an object")
                .clone(),
        );
    std::fs::write(
        evidence_root.join("run-summary.json"),
        serde_json::to_string_pretty(&run_summary)?,
    )?;
    println!(
        "tool-edit run verdict={} identity={} strict={}/{} gate={}/{} non_conflict_first={}/{} stale proactive/reactive={}/{} rounds={} wall_ms={} tokens={} lower_bound={} usage_incomplete_cells={}",
        run_summary["verdict"].as_str().unwrap_or("fail"),
        identity_passed,
        strict_passed,
        expected_cells.len(),
        gate_passed,
        expected_cells.len(),
        non_conflict_first_attempt_passed,
        non_conflict_cells,
        stale_proactive,
        stale_reactive,
        run_summary["model_rounds"],
        wall_ms_total,
        provider_usage.provider_tokens_total,
        provider_usage.provider_tokens_lower_bound,
        provider_usage.usage_incomplete_cells,
    );
    anyhow::ensure!(
        passed,
        "Tool Edit gate failed after writing complete evidence to {}",
        evidence_root.display()
    );
    Ok(())
}

fn default_evidence_dir() -> std::path::PathBuf {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    std::path::PathBuf::from("target/eval-evidence").join(secs.to_string())
}

#[cfg(test)]
mod tool_edit_main_tests {
    use super::*;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn global_options_are_position_independent_and_leave_the_rest_intact() {
        let (options, rest) =
            parse_global_options(&argv(&["--m15-preflight", "--evidence-dir", "out/dir"])).unwrap();
        assert_eq!(
            options.evidence_dir,
            Some(std::path::PathBuf::from("out/dir"))
        );
        assert_eq!(rest, argv(&["--m15-preflight"]));

        let (options, rest) = parse_global_options(&argv(&[
            "--repeats",
            "2",
            "--compare-live",
            "add_test",
            "--allow-dirty",
        ]))
        .unwrap();
        assert_eq!(options.repeats, 2);
        assert!(options.repeats_set);
        assert!(options.allow_dirty);
        assert_eq!(rest, argv(&["--compare-live", "add_test"]));
    }

    #[test]
    fn duplicate_and_missing_global_option_values_fail_before_side_effects() {
        assert!(parse_global_options(&argv(&["--repeats", "2", "--repeats", "3"])).is_err());
        assert!(
            parse_global_options(&argv(&["--evidence-dir", "a", "--evidence-dir", "b"])).is_err()
        );
        assert!(parse_global_options(&argv(&["--repeats"])).is_err());
        assert!(parse_global_options(&argv(&["--repeats", "9"])).is_err());
        assert!(parse_global_options(&argv(&["--repeats", "--evidence-dir"])).is_err());
        // Unknown tokens pass through untouched for the subcommand loop.
        let (_, rest) = parse_global_options(&argv(&["--bogus", "x"])).unwrap();
        assert_eq!(rest, argv(&["--bogus", "x"]));
    }

    #[test]
    fn complete_cli_parse_keeps_global_options_position_independent() {
        let (options, rest) = parse_cli(&argv(&[
            "--m15-preflight",
            "--evidence-dir",
            "out/after-action",
        ]))
        .unwrap();
        assert_eq!(
            options.evidence_dir,
            Some(std::path::PathBuf::from("out/after-action"))
        );
        assert_eq!(rest, argv(&["--m15-preflight"]));

        let (options, rest) = parse_cli(&argv(&[
            "--evidence-dir",
            "out/before-action",
            "--m15-preflight",
        ]))
        .unwrap();
        assert_eq!(
            options.evidence_dir,
            Some(std::path::PathBuf::from("out/before-action"))
        );
        assert_eq!(rest, argv(&["--m15-preflight"]));
    }

    #[test]
    fn complete_cli_parse_rejects_unknown_arguments_anywhere() {
        assert!(parse_cli(&argv(&["--bogus", "--m15-preflight"])).is_err());
        assert!(parse_cli(&argv(&["--m15-preflight", "--bogus"])).is_err());
        assert!(parse_cli(&argv(&["--engine", "unknown"])).is_err());
    }

    #[test]
    fn complete_cli_parse_rejects_conflicting_actions_and_engine_modes() {
        assert!(parse_cli(&argv(&["--fixtures", "--fixtures"])).is_err());
        assert!(parse_cli(&argv(&["--fixtures", "--suite"])).is_err());
        assert!(parse_cli(&argv(&["--m15-preflight", "--doctor"])).is_err());
        assert!(parse_cli(&argv(&["--engine", "dynamic", "--fixtures"])).is_err());
        assert!(parse_cli(&argv(&["--all", "--m15-preflight"])).is_err());
    }

    #[test]
    fn complete_cli_parse_rejects_missing_and_trailing_positionals() {
        assert!(parse_cli(&argv(&["--metrics"])).is_err());
        assert!(parse_cli(&argv(&["--metrics", "trace.jsonl", "extra"])).is_err());
        assert!(parse_cli(&argv(&["--fixtures", "extra"])).is_err());
        assert!(parse_cli(&argv(&["--m15-window", "retry_policy_dev"])).is_err());
        assert!(parse_cli(&argv(&["--metrics", "trace.jsonl", "--suite"])).is_err());

        assert!(parse_cli(&argv(&["--metrics", "trace.jsonl"])).is_ok());
        assert!(parse_cli(&argv(&["--diag-smoke", "resume"])).is_ok());
        assert!(parse_cli(&argv(&["--engine", "append", "--engine", "dynamic"])).is_err());
        assert!(parse_cli(&argv(&["--engine", "append", "--all"])).is_err());
        assert!(parse_cli(&argv(&["--all", "--engine", "dynamic"])).is_err());
        assert!(parse_cli(&argv(&["--all", "--all"])).is_err());
        assert!(parse_cli(&argv(&["--evidence-dir", "--m15-preflight"])).is_err());
        assert!(parse_cli(&argv(&["--pilot-id", "--doctor"])).is_err());
        assert!(parse_cli(&argv(&["--repeats", "--suite"])).is_err());
        assert!(parse_cli(&argv(&["--evidence-dir", ""])).is_err());
        assert!(parse_cli(&argv(&["--pilot-id", "   "])).is_err());
    }

    #[test]
    fn conv_gate_protocol_must_be_explicitly_pinned() {
        assert!(require_pinned_conv_protocol(None).is_err());
        assert!(require_pinned_conv_protocol(Some("auto")).is_err());
        assert_eq!(
            require_pinned_conv_protocol(Some("responses")).unwrap(),
            "responses"
        );
        assert_eq!(require_pinned_conv_protocol(Some("chat")).unwrap(), "chat");
    }

    #[test]
    fn conv_gate_run_and_json_claims_never_overwrite() {
        let temp = tempfile::tempdir().unwrap();
        let (_, first) = claim_conv_gate_run_dir(temp.path()).unwrap();
        let (_, second) = claim_conv_gate_run_dir(temp.path()).unwrap();
        assert_ne!(first, second);
        assert!(first.is_dir());
        assert!(second.is_dir());

        let manifest = first.join("manifest.json");
        write_new_json(&manifest, &serde_json::json!({"attempt": 1})).unwrap();
        assert!(write_new_json(&manifest, &serde_json::json!({"attempt": 2})).is_err());
        let persisted: serde_json::Value =
            serde_json::from_slice(&std::fs::read(manifest).unwrap()).unwrap();
        assert_eq!(persisted["attempt"], 1);
    }

    #[test]
    fn conv_gate_nonpass_verdict_is_persisted_and_machine_fails() {
        for (state, prefix) in [
            ("invalid", "INVALID:"),
            ("inconclusive", "INCONCLUSIVE:"),
            ("fail", "FAIL:"),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let judgment = long_live::ConvGateJudgment {
                state,
                reasons: vec!["test reason".into()],
                off_cells: 0,
                off_exposed: 0,
                on_cells: 0,
                on_exposed: 0,
            };
            let verdict_path = write_conv_gate_verdict(
                "run-id",
                temp.path(),
                "responses",
                judgment.state,
                &judgment.reasons,
                &[],
            )
            .unwrap();
            let persisted: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&verdict_path).unwrap()).unwrap();
            assert_eq!(persisted["state"], state);
            let error = conv_gate_exit(&judgment, &verdict_path)
                .unwrap_err()
                .to_string();
            assert!(error.starts_with(prefix), "{error}");
        }
    }

    fn manifest() -> bundle::CellManifest {
        bundle::CellManifest {
            schema: bundle::CELL_SCHEMA.into(),
            fixture_id: "fixture".into(),
            engine: "production".into(),
            repeat: 1,
            repeats: 3,
            live: true,
            tool_surface: Some("production".into()),
            surface_digest: None,
            fixture_sha256: "fixture-sha".into(),
            git_head: None,
            git_dirty: None,
            git_dirty_sha256: None,
            source_tree_digest: Some("source-sha".into()),
            openai_model: Some("model".into()),
            openai_base_url: None,
            openai_protocol: None,
            openai_context_window: None,
        }
    }

    #[test]
    fn tool_edit_identity_checks_every_manifest_binding() {
        let valid = manifest();
        let planned_model = model_identity(Some("model"), None).unwrap();
        let checks = tool_edit_cell_identity_checks(
            &valid,
            "fixture",
            1,
            3,
            "fixture-sha",
            "source-sha",
            &planned_model,
        );
        assert!(checks.passed());

        let invalid = bundle::CellManifest {
            schema: "wrong-schema".into(),
            fixture_id: "wrong-fixture".into(),
            engine: "dynamic".into(),
            repeat: 2,
            repeats: 4,
            live: false,
            fixture_sha256: "wrong-fixture-sha".into(),
            source_tree_digest: None,
            openai_model: Some(" ".into()),
            ..valid
        };
        let checks = tool_edit_cell_identity_checks(
            &invalid,
            "fixture",
            1,
            3,
            "fixture-sha",
            "source-sha",
            &planned_model,
        );
        assert!(!checks.manifest_schema_matches);
        assert!(!checks.fixture_id_matches);
        assert!(!checks.engine_is_production);
        assert!(!checks.repeat_matches);
        assert!(!checks.repeats_match_plan);
        assert!(!checks.live);
        assert!(!checks.fixture_sha256_matches_plan);
        assert!(!checks.source_tree_digest_present);
        assert!(!checks.source_tree_digest_matches_plan);
        assert!(!checks.model_identity_nonempty);
        assert!(!checks.model_identity_matches_plan);
        assert!(!checks.passed());
    }

    #[test]
    fn provider_usage_excludes_incomplete_and_lower_bound_cells_from_percentiles() {
        let rollup = provider_usage_rollup([
            ProviderUsageCell {
                tokens: Some(100),
                usage_incomplete: false,
                tokens_lower_bound: false,
            },
            ProviderUsageCell {
                tokens: Some(200),
                usage_incomplete: true,
                tokens_lower_bound: true,
            },
            ProviderUsageCell {
                tokens: Some(300),
                usage_incomplete: false,
                tokens_lower_bound: true,
            },
            ProviderUsageCell {
                tokens: None,
                usage_incomplete: false,
                tokens_lower_bound: false,
            },
        ]);
        assert_eq!(rollup.provider_tokens_total, 600);
        assert_eq!(rollup.usage_complete_cells, 1);
        assert_eq!(rollup.usage_incomplete_cells, 2);
        assert_eq!(rollup.provider_tokens_lower_bound_cells, 3);
        assert!(rollup.provider_tokens_lower_bound);
        assert_eq!(rollup.provider_token_percentile_samples, 1);
        assert_eq!(rollup.provider_tokens_p50, Some(100));
        assert_eq!(rollup.provider_tokens_p95, Some(100));
    }

    #[test]
    fn provider_usage_without_complete_samples_reports_unavailable_percentiles() {
        let rollup = provider_usage_rollup([ProviderUsageCell {
            tokens: None,
            usage_incomplete: true,
            tokens_lower_bound: true,
        }]);
        assert_eq!(rollup.provider_tokens_p50, None);
        assert_eq!(rollup.provider_tokens_p95, None);
        assert_eq!(checked_percentile(&mut [], 50), None);
    }
}
