//! Product command-line parsing shared by the interactive TUI and the
//! headless JSONL entry. Invalid flags fail before the workspace is opened.

use std::path::PathBuf;
use std::time::Duration;

/// Default wait for one headless turn when `--timeout-secs` is omitted.
pub const DEFAULT_HEADLESS_TIMEOUT: Duration = Duration::from_secs(900);
const MAX_HEADLESS_TIMEOUT_SECS: u64 = 86_400;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductArgs {
    pub read_only: bool,
    pub context_policy: String,
    pub root: Option<PathBuf>,
    pub state_dir: Option<PathBuf>,
    pub isolate_task_pool: Option<PathBuf>,
    pub task_workspace: Option<PathBuf>,
    pub grant_args: Vec<String>,
    pub grant_files: Vec<PathBuf>,
    pub jsonl_out: Option<PathBuf>,
    pub effect_reservation_journal: Option<PathBuf>,
    pub restore_arg: Option<PathBuf>,
    pub doctor_mode: bool,
    pub max_rounds: Option<usize>,
    pub defer_proof: bool,
    pub prompt: Option<String>,
    pub task_goal: Option<String>,
    pub task_required_tools: Vec<String>,
    pub work: bool,
    pub autonomous: bool,
    pub user_replies: Option<PathBuf>,
    pub continue_task: bool,
    pub timeout_secs: Option<u64>,
    pub help: bool,
}

impl ProductArgs {
    pub fn is_headless(&self) -> bool {
        self.prompt.is_some() || self.continue_task
    }

    pub fn headless_timeout(&self) -> Duration {
        self.timeout_secs
            .map(Duration::from_secs)
            .unwrap_or(DEFAULT_HEADLESS_TIMEOUT)
    }
}

pub fn parse_args<I, S>(args: I) -> anyhow::Result<ProductArgs>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut parsed = ProductArgs {
        read_only: false,
        context_policy: "dynamic".to_string(),
        root: None,
        state_dir: None,
        isolate_task_pool: None,
        task_workspace: None,
        grant_args: Vec::new(),
        grant_files: Vec::new(),
        jsonl_out: None,
        effect_reservation_journal: None,
        restore_arg: None,
        doctor_mode: false,
        max_rounds: None,
        defer_proof: false,
        prompt: None,
        task_goal: None,
        task_required_tools: Vec::new(),
        work: false,
        autonomous: false,
        user_replies: None,
        continue_task: false,
        timeout_secs: None,
        help: false,
    };
    let mut resume_requested = false;
    for arg in args {
        let arg = arg.as_ref();
        if arg == "--help" || arg == "-h" {
            parsed.help = true;
        } else if arg == "--yes" || arg == "--allow-all" || arg == "-y" {
            anyhow::bail!(
                "{arg} is not a product flag: a headless session never implies allow-all. \
                 Pass --grant=<JSON> for unattended writes, or --read-only"
            );
        } else if arg == "--doctor" {
            parsed.doctor_mode = true;
        } else if arg == "--read-only" {
            parsed.read_only = true;
        } else if arg == "--work" {
            parsed.work = true;
        } else if arg == "--autonomous" {
            parsed.autonomous = true;
        } else if let Some(value) = arg.strip_prefix("--user-replies=") {
            if value.trim().is_empty() || parsed.user_replies.is_some() {
                anyhow::bail!("--user-replies needs one explicit file");
            }
            parsed.user_replies = Some(PathBuf::from(value));
        } else if arg == "--continue" {
            parsed.continue_task = true;
        } else if arg == "--resume" {
            resume_requested = true;
        } else if arg == "--defer-proof" {
            parsed.defer_proof = true;
        } else if let Some(value) = arg.strip_prefix("--context=") {
            parsed.context_policy = value.to_string();
        } else if let Some(value) = arg.strip_prefix("--workspace=") {
            if value.trim().is_empty() || parsed.root.is_some() {
                anyhow::bail!("--workspace needs one workspace directory");
            }
            parsed.root = Some(PathBuf::from(value));
        } else if let Some(value) = arg.strip_prefix("--state-dir=") {
            if value.trim().is_empty() {
                anyhow::bail!("--state-dir needs a path");
            }
            if parsed.state_dir.is_some() {
                anyhow::bail!("--state-dir may be given only once");
            }
            parsed.state_dir = Some(PathBuf::from(value));
        } else if let Some(value) = arg.strip_prefix("--isolate-task=") {
            if value.trim().is_empty() || parsed.isolate_task_pool.is_some() {
                anyhow::bail!("--isolate-task needs one task pool path");
            }
            parsed.isolate_task_pool = Some(PathBuf::from(value));
        } else if let Some(value) = arg.strip_prefix("--task-workspace=") {
            if value.trim().is_empty() || parsed.task_workspace.is_some() {
                anyhow::bail!("--task-workspace needs one existing task directory");
            }
            parsed.task_workspace = Some(PathBuf::from(value));
        } else if let Some(value) = arg.strip_prefix("--grant=") {
            parsed.grant_args.push(value.to_string());
        } else if let Some(value) = arg.strip_prefix("--grant-file=") {
            if value.trim().is_empty() {
                anyhow::bail!("--grant-file needs a path");
            }
            parsed.grant_files.push(PathBuf::from(value));
        } else if let Some(value) = arg.strip_prefix("--jsonl-out=") {
            if parsed.jsonl_out.is_some() {
                anyhow::bail!("--jsonl-out may be given only once");
            }
            if value.trim().is_empty() || value == "-" {
                anyhow::bail!(
                    "invalid --jsonl-out {value:?}: pass a file path (omit the flag to use stdout)"
                );
            }
            parsed.jsonl_out = Some(PathBuf::from(value));
        } else if let Some(value) = arg.strip_prefix("--effect-reservation-journal=") {
            parsed.effect_reservation_journal = Some(PathBuf::from(value));
        } else if let Some(value) = arg.strip_prefix("--restore=") {
            parsed.restore_arg = Some(PathBuf::from(value));
        } else if let Some(value) = arg.strip_prefix("--max-rounds=") {
            parsed.max_rounds = Some(parse_max_rounds(value)?);
        } else if let Some(value) = arg.strip_prefix("--prompt=") {
            if parsed.prompt.is_some() {
                anyhow::bail!("--prompt may be given only once");
            }
            parsed.prompt = Some(value.to_string());
        } else if let Some(value) = arg.strip_prefix("--task-goal=") {
            if value.trim().is_empty() {
                anyhow::bail!("--task-goal is empty");
            }
            if parsed.task_goal.is_some() {
                anyhow::bail!("--task-goal may be given only once");
            }
            parsed.task_goal = Some(value.to_string());
        } else if let Some(value) = arg.strip_prefix("--task-require-tool=") {
            if value.is_empty()
                || value.len() > agent_contracts::MAX_TOOL_REQUIREMENT_NAME_CHARS
                || !value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte))
            {
                anyhow::bail!("--task-require-tool needs a bounded exact tool name");
            }
            if parsed.task_required_tools.len() >= agent_contracts::MAX_TASK_TOOL_REQUIREMENTS
                || parsed.task_required_tools.iter().any(|name| name == value)
            {
                anyhow::bail!("--task-require-tool exceeds the task cap or repeats a name");
            }
            parsed.task_required_tools.push(value.to_string());
        } else if let Some(value) = arg.strip_prefix("--timeout-secs=") {
            parsed.timeout_secs = Some(parse_timeout_secs(value)?);
        } else if arg.starts_with("--") {
            anyhow::bail!("unknown flag {arg}; see --help");
        } else if parsed.root.is_none() {
            parsed.root = Some(PathBuf::from(arg));
        } else {
            anyhow::bail!(
                "unexpected extra argument {arg:?}; pass one workspace path, or see --help"
            );
        }
    }
    if resume_requested && !parsed.help {
        if parsed.work || parsed.task_goal.is_some() || parsed.isolate_task_pool.is_some() {
            anyhow::bail!("--resume continues an existing task; do not request a new task");
        }
        if parsed.restore_arg.is_none() {
            parsed.restore_arg = Some(PathBuf::from("latest"));
        }
        // A new operator message steers the restored task. Otherwise use its
        // saved directive through the existing continuation command.
        if parsed.prompt.is_none() {
            parsed.continue_task = true;
        }
    }
    parsed.validate()?;
    Ok(parsed)
}

impl ProductArgs {
    fn validate(&self) -> anyhow::Result<()> {
        if self.help {
            return Ok(());
        }
        if self.isolate_task_pool.is_some()
            && (self.task_workspace.is_some() || self.restore_arg.is_some())
        {
            anyhow::bail!(
                "--isolate-task creates a new task; use --task-workspace with --restore for an existing task"
            );
        }
        if self.task_workspace.is_some() && self.root.is_some() {
            anyhow::bail!(
                "--task-workspace already binds its workspace; do not supply another source root"
            );
        }
        if (self.isolate_task_pool.is_some() || self.task_workspace.is_some())
            && (self.state_dir.is_some() || self.doctor_mode)
        {
            anyhow::bail!("task workspace isolation cannot combine with --state-dir or --doctor");
        }
        if (self.isolate_task_pool.is_some() || self.task_workspace.is_some())
            && self.effect_reservation_journal.is_some()
        {
            anyhow::bail!(
                "isolated tasks keep their own reservation journal; --effect-reservation-journal cannot override it"
            );
        }
        if self.read_only && self.restore_arg.is_some() {
            anyhow::bail!("--restore cannot be combined with --read-only");
        }
        if self.read_only && (!self.grant_args.is_empty() || !self.grant_files.is_empty()) {
            anyhow::bail!("--grant cannot be combined with --read-only");
        }
        if self.doctor_mode
            && (self.prompt.is_some()
                || self.continue_task
                || self.work
                || self.timeout_secs.is_some()
                || self.jsonl_out.is_some()
                || !self.grant_files.is_empty())
        {
            anyhow::bail!(
                "--doctor cannot combine with --prompt, --work, --continue, --timeout-secs, --grant-file, or --jsonl-out"
            );
        }
        if self.work && self.prompt.is_none() {
            anyhow::bail!("--work needs --prompt=<text> (or --prompt=- to read stdin)");
        }
        if self.autonomous
            && (!self.is_headless() || self.restore_arg.is_some() || self.continue_task)
        {
            anyhow::bail!(
                "--autonomous requires a fresh --prompt run; cold checkpoints do not authorize replenishing an autonomous budget"
            );
        }
        if self.user_replies.is_some() && !self.autonomous {
            anyhow::bail!("--user-replies requires a fresh --autonomous --prompt run");
        }
        if self.task_goal.is_some() && self.prompt.is_none() {
            anyhow::bail!("--task-goal needs --prompt=<text> (or --prompt=- to read stdin)");
        }
        if !self.task_required_tools.is_empty()
            && (self.task_goal.is_none() || self.restore_arg.is_some() || self.doctor_mode)
        {
            anyhow::bail!(
                "--task-require-tool needs a new --task-goal; restored requirements remain task-owned"
            );
        }
        if self.task_goal.is_some() && self.work {
            anyhow::bail!(
                "--task-goal cannot combine with --work: it focuses the task before the prompt"
            );
        }
        if self.task_goal.is_some() && self.continue_task {
            anyhow::bail!("--task-goal cannot combine with --continue");
        }
        if self.continue_task && self.prompt.is_some() {
            anyhow::bail!(
                "--continue cannot combine with --prompt: continue replays the stored directive"
            );
        }
        if self.timeout_secs.is_some() && !self.is_headless() {
            anyhow::bail!("--timeout-secs requires --prompt or --continue");
        }
        if self.jsonl_out.is_some() && !self.is_headless() {
            anyhow::bail!("--jsonl-out requires --prompt or --continue");
        }
        Ok(())
    }
}

/// Strict `--max-rounds` parsing. The budget counts MODEL rounds — the
/// same unit the runtime enforces (`Failure { RoundBudget }`) and the
/// status banner renders — never tool calls. Zero or garbage is a
/// startup error before any workspace mutation; there is no infinite
/// value: a long task gets an explicitly larger finite budget.
///
/// F5: the rule itself lives in `agent_compose::parse_max_model_rounds`, so the
/// TUI and the Platform host validate the operator's budget identically. The
/// flag name is restored here because the error a user reads must name the flag
/// they typed.
pub fn parse_max_rounds(value: &str) -> anyhow::Result<usize> {
    agent_compose::parse_max_model_rounds(value).map_err(|_| {
        if value.trim() == "0" {
            anyhow::anyhow!("invalid --max-rounds 0: the budget must be at least 1 model round")
        } else {
            anyhow::anyhow!(
                "invalid --max-rounds {value:?}: expected a positive integer (model rounds)"
            )
        }
    })
}

fn parse_timeout_secs(value: &str) -> anyhow::Result<u64> {
    let secs: u64 = value.trim().parse().map_err(|_| {
        anyhow::anyhow!("invalid --timeout-secs {value:?}: expected a positive integer")
    })?;
    if secs == 0 || secs > MAX_HEADLESS_TIMEOUT_SECS {
        anyhow::bail!("invalid --timeout-secs {value:?}: expected 1..={MAX_HEADLESS_TIMEOUT_SECS}");
    }
    Ok(secs)
}

pub fn print_usage() {
    print!(
        "\
agent-tui — autonomous task agent (interactive TUI or headless JSONL)

Usage:
  agent-tui [options] [workspace]
  agent-tui --prompt=<text> [--work] [--grant-file=<path>] [options] [workspace]
  agent-tui --restore=<path|latest> --continue [options] [workspace]
  agent-tui --resume [--workspace=<directory>] [options]
  agent-tui --doctor [workspace]

Headless sessions write runtime events as JSONL on stdout (or --jsonl-out)
and banners on stderr. They never prompt for approval. Ungranted writes and
process calls are denied immediately. There is no --yes / --allow-all.

Options:
  --prompt=<text>     one user message (\"-\" reads stdin); implies headless
  --task-goal=<text>  focus/create a bounded task goal before --prompt (benchmark use)
  --task-require-tool=<name> task-owned required schema (repeatable, needs new --task-goal; no grant)
  --work              compose like /work (set_focus + task.manage + the prompt)
  --autonomous        fresh-run bounded final review; explicit task.manage disposition before yielding
  --user-replies=<file> explicit delegated replies to needs_user_input, within this same execution budget
  --continue          continue the restored/active task's stored directive
  --resume            restore latest checkpoint and continue; --prompt steers the restored task
  --workspace=<dir>   choose the workspace (also accepts a positional directory)
  --grant=<JSON>      standing write/process grant (repeatable)
  --grant-file=<path> standing grants from a JSON object or array (repeatable)
  --jsonl-out=<path>  write headless JSONL to a file instead of stdout
  --read-only         deny every write/process call
  --max-rounds=<N>    finite model-round budget for this execution segment
  --timeout-secs=<N>  headless wait cap (default 900, max 86400)
  --restore=<path>    cold resume; \"latest\" resolves in checkpoints/
  --context=<policy>  dynamic | append | rolling | service
  --state-dir=<path>  trusted runtime state outside the workspace (benchmark use)
  --isolate-task=<pool> snapshot source workspace into a new private task directory
  --task-workspace=<dir> open an existing private task; use --restore=latest to continue
  --defer-proof       legacy flag; proof refresh always runs in background
  --doctor            product self-check and exit
  --help              this text

    Transport capability: relay-quota-wait-v1 headless-owned-stop-v1 (trusted strict relay only)
    Provider capability: service-tier-v1; OPENAI_SERVICE_TIER=priority or fast requests Fast mode
    Budget capability: cumulative-budget-feedback-v1; OPENAI_CUMULATIVE_BUDGET_FEEDBACK=1 uses a private ledger

Exit codes (headless):
  0  turn completed without a denied mutation
  2  round budget reached; --continue starts a new segment
  3  a mutating tool was denied (missing matching --grant)
  1  error, timeout, cancel, or startup failure
"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_selects_the_workspace_checkpoint_and_existing_directive() {
        let args = parse_args(["--resume", "--workspace=project with spaces"]).unwrap();
        assert_eq!(args.root, Some(PathBuf::from("project with spaces")));
        assert_eq!(args.restore_arg, Some(PathBuf::from("latest")));
        assert!(args.continue_task);
        assert!(args.is_headless());
        let explicit = parse_args(["--resume", "--restore=saved.json", "project"]).unwrap();
        assert_eq!(explicit.restore_arg, Some(PathBuf::from("saved.json")));
        let private = parse_args(["--resume", "--task-workspace=pool/task"]).unwrap();
        assert!(private.continue_task);
        assert!(private.root.is_none());
    }

    #[test]
    fn resume_with_operator_steering_restores_without_creating_a_new_task() {
        let args = parse_args([
            "--resume",
            "project",
            "--prompt=continue with this correction",
        ])
        .unwrap();
        assert_eq!(args.restore_arg, Some(PathBuf::from("latest")));
        assert!(!args.continue_task);
        assert!(args.is_headless());
        for flags in [
            vec!["--resume", "--task-goal=new task", "--prompt=hello"],
            vec!["--resume", "--work", "--prompt=hello"],
            vec!["--resume", "--isolate-task=pool"],
            vec!["--resume", "--read-only"],
            vec!["--workspace=a", "b"],
            vec!["a", "--workspace=b"],
        ] {
            assert!(parse_args(flags).is_err());
        }
    }

    #[test]
    fn task_workspace_flags_select_one_binding_without_overriding_state_or_restore() {
        let created = parse_args(["--prompt=inspect", "--isolate-task=pool", "source"]).unwrap();
        assert_eq!(created.isolate_task_pool, Some(PathBuf::from("pool")));
        assert_eq!(created.root, Some(PathBuf::from("source")));
        let restored = parse_args([
            "--task-workspace=pool/task",
            "--restore=latest",
            "--continue",
        ])
        .unwrap();
        assert_eq!(restored.task_workspace, Some(PathBuf::from("pool/task")));
        for flags in [
            vec!["--isolate-task=pool", "--restore=latest"],
            vec!["--isolate-task=pool", "--task-workspace=existing"],
            vec!["--isolate-task=pool", "--state-dir=state"],
            vec!["--task-workspace=existing", "--state-dir=state"],
            vec!["--task-workspace=existing", "source"],
            vec!["--isolate-task=pool", "--doctor"],
            vec!["--task-workspace=existing", "--doctor"],
            vec![
                "--isolate-task=pool",
                "--effect-reservation-journal=external",
            ],
            vec![
                "--task-workspace=existing",
                "--effect-reservation-journal=external",
            ],
            vec!["--isolate-task="],
            vec!["--task-workspace="],
            vec!["--isolate-task=a", "--isolate-task=b"],
            vec!["--task-workspace=a", "--task-workspace=b"],
        ] {
            assert!(parse_args(flags).is_err());
        }
    }

    #[test]
    fn task_required_tools_are_bounded_and_cannot_replace_restored_demand() {
        let valid = parse_args([
            "--prompt=verify",
            "--task-goal=repair",
            "--task-require-tool=process.run",
        ])
        .unwrap();
        assert_eq!(valid.task_required_tools, vec!["process.run"]);
        for flags in [
            vec!["--prompt=verify", "--task-require-tool=process.run"],
            vec![
                "--prompt=verify",
                "--task-goal=repair",
                "--restore=latest",
                "--task-require-tool=process.run",
            ],
            vec![
                "--prompt=verify",
                "--task-goal=repair",
                "--task-require-tool=",
            ],
            vec![
                "--prompt=verify",
                "--task-goal=repair",
                "--task-require-tool=bad name",
            ],
            vec![
                "--prompt=verify",
                "--task-goal=repair",
                "--task-require-tool=process.run",
                "--task-require-tool=process.run",
            ],
        ] {
            assert!(parse_args(flags).is_err());
        }
        let long = format!(
            "--task-require-tool={}",
            "x".repeat(agent_contracts::MAX_TOOL_REQUIREMENT_NAME_CHARS + 1)
        );
        assert!(parse_args(["--prompt=verify", "--task-goal=repair", &long]).is_err());
        let mut flags = vec![
            "--prompt=verify".to_string(),
            "--task-goal=repair".to_string(),
        ];
        flags.extend(
            (0..=agent_contracts::MAX_TASK_TOOL_REQUIREMENTS)
                .map(|i| format!("--task-require-tool=tool.{i}")),
        );
        assert!(parse_args(flags).is_err());
    }

    #[test]
    fn max_rounds_parses_strictly_in_model_rounds() {
        assert_eq!(parse_max_rounds("24").unwrap(), 24);
        assert_eq!(parse_max_rounds(" 64 ").unwrap(), 64);
        for bad in ["0", "-4", "abc", "", "2.5", "99999999999999999999"] {
            let error = parse_max_rounds(bad).unwrap_err().to_string();
            assert!(error.contains("--max-rounds"), "{bad}: {error}");
        }
        let zero = parse_max_rounds("0").unwrap_err().to_string();
        assert!(zero.contains("at least 1"), "{zero}");
    }

    #[test]
    fn headless_prompt_is_detected_and_default_timeout_applies() {
        let args = parse_args(["--prompt=fix the parser", "."]).unwrap();
        assert!(args.is_headless());
        assert_eq!(args.prompt.as_deref(), Some("fix the parser"));
        assert_eq!(args.headless_timeout(), DEFAULT_HEADLESS_TIMEOUT);
        assert_eq!(args.root, Some(PathBuf::from(".")));
        assert!(!args.work);
        assert!(!args.continue_task);
        assert!(!args.autonomous);
    }

    #[test]
    fn autonomous_is_explicit_and_only_admitted_for_fresh_headless_work() {
        assert!(
            parse_args(["--autonomous", "--prompt=go"])
                .unwrap()
                .autonomous
        );
        for flags in [
            vec!["--autonomous"],
            vec!["--autonomous", "--continue", "--restore=latest"],
            vec!["--autonomous", "--prompt=go", "--restore=latest"],
        ] {
            assert!(
                parse_args(flags)
                    .unwrap_err()
                    .to_string()
                    .contains("--autonomous")
            );
        }
    }

    #[test]
    fn delegated_replies_require_one_explicit_fresh_autonomous_file() {
        assert!(
            parse_args(["--prompt=go", "--autonomous", "--user-replies=replies.json"])
                .unwrap()
                .user_replies
                .is_some()
        );
        for args in [
            vec!["--prompt=go", "--user-replies=replies.json"],
            vec![
                "--prompt=go",
                "--autonomous",
                "--restore=latest",
                "--user-replies=replies.json",
            ],
            vec!["--prompt=go", "--autonomous", "--user-replies="],
            vec![
                "--prompt=go",
                "--autonomous",
                "--user-replies=a",
                "--user-replies=b",
            ],
        ] {
            assert!(parse_args(args).is_err());
        }
    }

    #[test]
    fn work_requires_prompt_and_continue_cannot_combine() {
        let missing = parse_args(["--work"]).unwrap_err().to_string();
        assert!(missing.contains("--work needs --prompt"), "{missing}");

        let mixed = parse_args(["--prompt=go", "--continue"])
            .unwrap_err()
            .to_string();
        assert!(mixed.contains("--continue cannot combine"), "{mixed}");

        let ok = parse_args(["--work", "--prompt=migrate config"]).unwrap();
        assert!(ok.work);
        assert_eq!(ok.prompt.as_deref(), Some("migrate config"));
    }

    #[test]
    fn global_allow_flags_fail_closed() {
        for flag in ["--yes", "--allow-all", "-y"] {
            let error = parse_args([flag]).unwrap_err().to_string();
            assert!(error.contains("allow-all"), "{flag}: {error}");
            assert!(error.contains("--grant="), "{flag}: {error}");
        }
    }

    #[test]
    fn unknown_flags_are_errors_not_workspace_paths() {
        let error = parse_args(["--not-a-flag"]).unwrap_err().to_string();
        assert!(error.contains("unknown flag"), "{error}");
    }

    #[test]
    fn timeout_is_headless_only_and_bounded() {
        let interactive = parse_args(["--timeout-secs=30"]).unwrap_err().to_string();
        assert!(
            interactive.contains("--prompt or --continue"),
            "{interactive}"
        );

        let parsed = parse_args(["--prompt=hi", "--timeout-secs=30"]).unwrap();
        assert_eq!(parsed.timeout_secs, Some(30));

        for bad in ["0", "86401", "nope"] {
            let error = parse_args(["--prompt=hi", &format!("--timeout-secs={bad}")])
                .unwrap_err()
                .to_string();
            assert!(error.contains("--timeout-secs"), "{bad}: {error}");
        }
    }

    #[test]
    fn existing_restore_and_grant_conflicts_still_fail() {
        let restore = parse_args(["--read-only", "--restore=latest"])
            .unwrap_err()
            .to_string();
        assert!(restore.contains("--restore cannot"), "{restore}");
        let grant = parse_args(["--read-only", "--grant={}"])
            .unwrap_err()
            .to_string();
        assert!(grant.contains("--grant cannot"), "{grant}");
        let grant_file = parse_args(["--read-only", "--grant-file=grants.json"])
            .unwrap_err()
            .to_string();
        assert!(grant_file.contains("--grant cannot"), "{grant_file}");
    }

    #[test]
    fn grant_file_and_jsonl_out_parse_for_headless_sessions() {
        let args = parse_args([
            "--prompt=fix it",
            "--grant-file=grants.json",
            "--jsonl-out=.focus-agent/last.jsonl",
            ".",
        ])
        .unwrap();
        assert_eq!(args.grant_files, vec![PathBuf::from("grants.json")]);
        assert_eq!(
            args.jsonl_out.as_deref(),
            Some(std::path::Path::new(".focus-agent/last.jsonl"))
        );

        let interactive = parse_args(["--jsonl-out=out.jsonl"])
            .unwrap_err()
            .to_string();
        assert!(
            interactive.contains("--jsonl-out requires"),
            "{interactive}"
        );

        let empty = parse_args(["--prompt=hi", "--jsonl-out="])
            .unwrap_err()
            .to_string();
        assert!(empty.contains("--jsonl-out"), "{empty}");
    }

    #[test]
    fn external_state_dir_is_explicit_and_bounded_to_one_path() {
        let parsed = parse_args([
            "--prompt=run",
            "--state-dir=/tmp/context-agent-state",
            "/app",
        ])
        .unwrap();
        assert_eq!(
            parsed.state_dir.as_deref(),
            Some(std::path::Path::new("/tmp/context-agent-state"))
        );

        let duplicate = parse_args(["--prompt=run", "--state-dir=/tmp/a", "--state-dir=/tmp/b"])
            .unwrap_err()
            .to_string();
        assert!(duplicate.contains("--state-dir"), "{duplicate}");
    }
}
