//! One explicitly selected operator recipe on an offline delivery candidate.
//! The caller owns the delivery receipt and the existing Core proof lane
//! owns task verification. This runner only observes a contained process.
use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use agent_contracts::{AgentError, AgentResult, SuiteCounts, SuiteEvidence};
use agent_workspace::Workspace;
use serde::{Deserialize, Serialize};

use crate::tools::resolve_program;
use crate::verification_sandbox::VerificationChild;
use crate::{
    VerificationRecipe, VerificationResourceUsage, VerificationResources, VerificationSandbox,
};

const TAIL_BYTES: usize = 4096;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeliveryCheckRun {
    #[serde(default, skip_serializing_if = "VerificationSandbox::is_default")]
    pub sandbox: VerificationSandbox,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_limits: Option<VerificationResources>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_usage: Option<VerificationResourceUsage>,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub elapsed_ms: u64,
    pub stdout_tail: String,
    pub stderr_tail: String,
}

impl DeliveryCheckRun {
    pub fn reported_test_counts(&self, recipe_id: &str) -> Option<SuiteCounts> {
        let (first, second) = match recipe_id {
            "python.unittest" => (&self.stderr_tail, &self.stdout_tail),
            "cmake.ctest" => (&self.stdout_tail, &self.stderr_tail),
            _ => return None,
        };
        SuiteEvidence::read(recipe_id, first)
            .reported_counts
            .or_else(|| SuiteEvidence::read(recipe_id, second).reported_counts)
    }
}

/// Run an operator-declared recipe, preserving the configured environment
/// rules and confirming tree cleanup before returning the exit result.
pub async fn run_delivery_check(
    workspace: &Workspace,
    recipe: &VerificationRecipe,
) -> AgentResult<DeliveryCheckRun> {
    run_delivery_check_with_resource_state(workspace, recipe, workspace.state_dir(), None).await
}

/// Use durable session state to recover resources for a reconstructed tree.
pub async fn run_delivery_check_with_resource_state(
    workspace: &Workspace,
    recipe: &VerificationRecipe,
    resource_state: &Path,
    candidate: Option<&Path>,
) -> AgentResult<DeliveryCheckRun> {
    recipe.validate().map_err(AgentError::InvalidRequest)?;
    recipe.check_fixtures(workspace)?;
    let cwd = match &recipe.cwd {
        Some(relative) => workspace.resolve_relative(relative).await?,
        None => workspace.root().to_path_buf(),
    };
    let argv = recipe.argv.clone();
    let env: HashMap<_, _> = recipe
        .env
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let timeout = Duration::from_millis(recipe.timeout_ms);
    let sandbox = recipe.sandbox;
    let read_roots = recipe.sandbox_read_roots.clone();
    let resources = recipe.resources;
    let workspace = workspace.clone();
    let resource_state = resource_state.to_path_buf();
    let candidate = candidate.map(Path::to_path_buf);
    tokio::task::spawn_blocking(move || {
        let resolved = resolve_program(&argv[0], &cwd, &env).map_err(|_| {
            AgentError::Tool("acceptance recipe executable could not be resolved".into())
        })?;
        let mut command = Command::new(resolved.executable());
        command
            .args(&argv[1..])
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        crate::child_env::configure_environment(&mut command, sandbox.is_default(), &[], &env);
        let started = Instant::now();
        let process = VerificationChild::spawn_with_resource_state(
            command,
            sandbox,
            &read_roots,
            resources,
            &workspace,
            &resource_state,
            candidate.as_deref(),
        )?;
        run(process, started, timeout, sandbox, resources)
    })
    .await
    .map_err(|error| {
        AgentError::RecoveryRequired(format!("acceptance process worker failed: {error}"))
    })?
}

fn tail_reader(
    pipe: Option<impl Read + Send + 'static>,
) -> AgentResult<mpsc::Receiver<std::io::Result<String>>> {
    let mut pipe = pipe.ok_or_else(|| {
        AgentError::RecoveryRequired("acceptance process output pipe unavailable".into())
    })?;
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .spawn(move || {
            let result = (|| {
                let mut bytes = VecDeque::with_capacity(TAIL_BYTES);
                let mut block = [0u8; TAIL_BYTES];
                loop {
                    let count = pipe.read(&mut block)?;
                    if count == 0 {
                        break;
                    }
                    let discard = (bytes.len() + count).saturating_sub(TAIL_BYTES);
                    bytes.drain(..discard);
                    bytes.extend(&block[..count]);
                }
                Ok(String::from_utf8_lossy(bytes.make_contiguous()).into_owned())
            })();
            let _ = tx.send(result);
        })
        .map_err(|error| {
            AgentError::RecoveryRequired(format!(
                "could not start acceptance output reader: {error}"
            ))
        })?;
    Ok(rx)
}

fn run(
    mut process: VerificationChild,
    started: Instant,
    timeout: Duration,
    sandbox: VerificationSandbox,
    resource_limits: Option<VerificationResources>,
) -> AgentResult<DeliveryCheckRun> {
    let stdout = tail_reader(process.child.take_stdout());
    let stderr = tail_reader(process.child.take_stderr());
    let (stdout, stderr) = match (stdout, stderr) {
        (Ok(stdout), Ok(stderr)) => (stdout, stderr),
        (Err(error), _) | (_, Err(error)) => {
            process.settle(Duration::from_secs(2))?;
            return Err(error);
        }
    };
    let exit = loop {
        match process.child.try_wait() {
            Ok(None) if started.elapsed() < timeout => {
                std::thread::sleep(Duration::from_millis(10))
            }
            status => break status,
        }
    };
    let receipt = process.settle(Duration::from_secs(2))?;
    let exit = exit
        .map_err(|error| AgentError::Tool(format!("observe acceptance process exit: {error}")))?;
    let drain_deadline = Instant::now() + Duration::from_secs(1);
    let finish = |output: mpsc::Receiver<std::io::Result<String>>| {
        output
            .recv_timeout(drain_deadline.saturating_duration_since(Instant::now()))
            .map_err(|error| {
                AgentError::RecoveryRequired(format!("acceptance process output drain: {error}"))
            })?
            .map_err(|error| AgentError::Tool(format!("read acceptance process output: {error}")))
    };
    Ok(DeliveryCheckRun {
        sandbox,
        resource_limits,
        resource_usage: receipt.resources,
        exit_code: exit.and_then(|status| status.code()),
        timed_out: exit.is_none(),
        elapsed_ms: started.elapsed().as_millis().min(u64::MAX as u128) as u64,
        stdout_tail: finish(stdout)?,
        stderr_tail: finish(stderr)?,
    })
}
