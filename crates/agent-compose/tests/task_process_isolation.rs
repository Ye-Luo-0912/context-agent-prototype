//! Real task-local process registries, Core calls, ownership lease and reap.
//! Bounded loopback/sleep children only; no vendor or hostile OS sandbox claim.
use agent_compose::{ComposeConfig, ComposedRuntime, compose};
use agent_contracts::{
    AgentError, AgentResult, ApprovalDecision, ApprovalGate, CancellationToken, ModelCapabilities,
    ModelOutput, ModelRequest, ModelTransport, RuntimeEvent, TaskId, ToolCall, ToolDispatcher,
    ToolExecutionRequest, ToolOutcome, ToolOutput, ToolRisk, ToolSpec, ToolSurfaceDemand,
    ToolSurfaceRequirement,
};
use agent_process::{ProcessIdentity, ProcessState, capture_process_identity, inspect_process};
use agent_workspace::Workspace;
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Default)]
struct ExactFixtureGate {
    calls: Mutex<Vec<Value>>,
}
impl ExactFixtureGate {
    fn allow(&self, args: Value) {
        self.calls.lock().unwrap().push(args);
    }
}
#[async_trait::async_trait]
impl ApprovalGate for ExactFixtureGate {
    async fn authorize(
        &self,
        call: &ToolCall,
        spec: &ToolSpec,
        cancel: &CancellationToken,
    ) -> AgentResult<ApprovalDecision> {
        Ok(
            if !cancel.is_cancelled()
                && spec.risk == ToolRisk::ProcessExecution
                && call.name == "process.session"
                && self.calls.lock().unwrap().contains(&call.arguments)
            {
                ApprovalDecision::Allow
            } else {
                ApprovalDecision::Deny
            },
        )
    }
}

#[derive(Default)]
struct SessionModel {
    calls: Mutex<VecDeque<ToolCall>>,
    requests: Mutex<Vec<ModelRequest>>,
}
impl SessionModel {
    fn push(&self, id: &str, args: Value) {
        self.calls.lock().unwrap().push_back(ToolCall {
            id: id.into(),
            name: "process.session".into(),
            arguments: args,
        });
    }
}
#[async_trait::async_trait]
impl ModelTransport for SessionModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        self.requests.lock().unwrap().push(request);
        let call = self.calls.lock().unwrap().pop_front();
        Ok(ModelOutput {
            content: if call.is_none() {
                "fixture turn finished; task remains open".into()
            } else {
                String::new()
            },
            tool_calls: call.into_iter().collect(),
            usage: Default::default(),
            response_state: None,
        })
    }
}

fn sleeper_args() -> Value {
    #[cfg(windows)]
    let argv = vec![
        std::path::PathBuf::from(
            std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()),
        )
        .join("System32/ping.exe")
        .display()
        .to_string(),
        "-n".into(),
        "90".into(),
        "127.0.0.1".into(),
    ];
    #[cfg(unix)]
    let argv = vec!["/bin/sleep".to_string(), "90".to_string()];
    json!({"action":"start","argv":argv})
}

async fn configured(
    workspace: Workspace,
    model: Arc<SessionModel>,
    gate: Arc<ExactFixtureGate>,
) -> anyhow::Result<ComposedRuntime> {
    let mut config = ComposeConfig::product_baseline(
        workspace.clone(),
        Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
        model,
        gate,
        Arc::new(tool_runtime::BuiltinToolDispatcher::new(workspace.clone())?),
    );
    config.host_death_watchdog = false;
    config.artifact_store = Some(Arc::new(workspace.clone()));
    config.output_broker = Some(Arc::new(agent_workspace::WorkspaceOutputBroker::new(
        workspace.into(),
    )));
    compose(config).await
}

async fn admit(runtime: &ComposedRuntime, task_id: TaskId, goal: &str) {
    runtime.instance.start().await.unwrap();
    runtime.handle().set_focus(goal.into()).await.unwrap();
    runtime
        .handle()
        .replace_task_tool_requirements(
            task_id,
            0,
            vec![ToolSurfaceRequirement {
                tool_name: "process.session".into(),
                demand: ToolSurfaceDemand::MustSurface,
                reason: "exact synthetic lifecycle regression; no permission grant".into(),
            }],
        )
        .await
        .unwrap();
}

async fn run_call(
    runtime: &ComposedRuntime,
    model: &SessionModel,
    gate: &ExactFixtureGate,
    id: &str,
    args: Value,
) -> ToolOutput {
    gate.allow(args.clone());
    model.push(id, args);
    let mut events = runtime.subscribe();
    runtime
        .handle()
        .user_message(format!("execute synthetic lifecycle step {id} and report"))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        let mut output = None;
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::ToolFinished { output: out, .. } => {
                    assert!(output.is_none());
                    output = Some(out);
                }
                RuntimeEvent::TurnCompleted => {
                    break output.expect("one explicit call must finish");
                }
                RuntimeEvent::TurnFailed { .. } => panic!("fixture turn failed"),
                _ => {}
            }
        }
    })
    .await
    .unwrap()
}

fn started_identity(output: &ToolOutput) -> (String, ProcessIdentity) {
    assert!(output.ok, "{}", output.model_content);
    let session = output.metadata["session_id"]
        .as_str()
        .expect("native start session identity")
        .to_owned();
    let pid = u32::try_from(output.metadata["pid"].as_u64().expect("native start pid")).unwrap();
    let identity = capture_process_identity(pid).expect("read owned child creation identity");
    assert!(!identity.identity_token.is_empty());
    assert_owned_running(&identity);
    (session, identity)
}

#[tokio::test]
async fn native_session_retry_reconciles_one_execution_incident_across_turns() {
    // Keep the public checkpoint/replay state's struct-update API usable.
    let _ = agent_runtime::ExecutionState {
        last_turn: 0,
        ..Default::default()
    };
    let source = tempfile::tempdir().unwrap();
    let pool = tempfile::tempdir().unwrap();
    let task = TaskId::new();
    let workspace =
        Workspace::prepare_task_isolation(source.path(), pool.path(), task, Default::default())
            .await
            .unwrap();
    let task_root = workspace.root().to_path_buf();
    let model = Arc::new(SessionModel::default());
    let gate = Arc::new(ExactFixtureGate::default());
    let runtime = configured(workspace, model.clone(), gate.clone())
        .await
        .unwrap();
    admit(&runtime, task, "native execution identity regression").await;
    #[cfg(windows)]
    let argv = json!([
        "cmd",
        "/C",
        "if exist repaired.flag (echo repaired & exit /b 0) else (echo failed & exit /b 1)"
    ]);
    #[cfg(unix)]
    let argv = json!([
        "/bin/sh",
        "-c",
        "if test -f repaired.flag; then echo repaired; exit 0; else echo failed; exit 1; fi"
    ]);
    let launch = json!({"action":"start","argv":argv,"label":"initial attempt"});
    let started = run_call(&runtime, &model, &gate, "lineage-start", launch.clone()).await;
    assert!(started.ok, "{}", started.model_content);
    let first_id = started.metadata["session_id"].as_str().unwrap().to_owned();
    let launch_key = *started
        .native_execution_facts()
        .unwrap()
        .process_launch_key()
        .unwrap();
    let poll = |id: &str, wait| json!({"action":"poll","session_id":id,"wait_ms":wait});
    let failed = run_call(
        &runtime,
        &model,
        &gate,
        "lineage-failed",
        poll(&first_id, 10000),
    )
    .await;
    assert_eq!(
        failed
            .native_execution_facts()
            .unwrap()
            .process_outcome()
            .unwrap()
            .success,
        Some(false)
    );
    let repeat = run_call(
        &runtime,
        &model,
        &gate,
        "lineage-repeat",
        poll(&first_id, 0),
    )
    .await;
    assert_eq!(
        repeat
            .native_execution_facts()
            .unwrap()
            .process_launch_key(),
        Some(&launch_key)
    );
    let checkpoint = runtime.instance.checkpoint().await.unwrap();
    assert_eq!(
        checkpoint
            .tasks
            .tasks
            .iter()
            .find(|row| row.id == task)
            .unwrap()
            .resume
            .unresolved_failed_command_count(),
        1
    );
    std::fs::write(task_root.join("repaired.flag"), "operator fixture repair").unwrap();
    let mut retry = launch;
    retry["label"] = json!("retry after repair; label does not identify execution semantics");
    let restarted = run_call(&runtime, &model, &gate, "lineage-retry", retry).await;
    assert!(restarted.ok, "{}", restarted.model_content);
    let second_id = restarted.metadata["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(first_id, second_id);
    assert_eq!(
        restarted
            .native_execution_facts()
            .unwrap()
            .process_launch_key(),
        Some(&launch_key)
    );
    let succeeded = run_call(
        &runtime,
        &model,
        &gate,
        "lineage-succeeded",
        poll(&second_id, 10000),
    )
    .await;
    assert_eq!(
        succeeded
            .native_execution_facts()
            .unwrap()
            .process_outcome()
            .unwrap()
            .success,
        Some(true)
    );
    let _historical = run_call(
        &runtime,
        &model,
        &gate,
        "lineage-old-observation",
        poll(&first_id, 0),
    )
    .await;
    for (index, id) in [&first_id, &second_id].into_iter().enumerate() {
        let stopped = run_call(
            &runtime,
            &model,
            &gate,
            &format!("lineage-cleanup-{index}"),
            json!({"action":"stop","session_id":id}),
        )
        .await;
        assert_eq!(
            stopped
                .native_execution_facts()
                .unwrap()
                .process_launch_key(),
            Some(&launch_key)
        );
    }
    let checkpoint = runtime.instance.checkpoint().await.unwrap();
    let task_state = checkpoint
        .tasks
        .tasks
        .iter()
        .find(|row| row.id == task)
        .unwrap();
    assert_eq!(task_state.resume.unresolved_failed_command_count(), 0);
    assert!(
        task_state.resume.verifications.is_empty(),
        "native command success cannot mint a verifier PASS"
    );
    assert!(
        checkpoint.tasks.completed.is_empty(),
        "ordinary final cannot close an operator-owned task"
    );
    runtime.instance.shutdown().await.unwrap();
}

#[tokio::test]
async fn session_repetition_keeps_live_identity_across_turns_and_parallel_requires_approval() {
    let source = tempfile::tempdir().unwrap();
    let pool = tempfile::tempdir().unwrap();
    let task = TaskId::new();
    let workspace =
        Workspace::prepare_task_isolation(source.path(), pool.path(), task, Default::default())
            .await
            .unwrap();
    let model = Arc::new(SessionModel::default());
    let gate = Arc::new(ExactFixtureGate::default());
    let runtime = configured(workspace, model.clone(), gate.clone())
        .await
        .unwrap();
    admit(&runtime, task, "bounded session repetition regression").await;
    let args = sleeper_args();
    let first = run_call(&runtime, &model, &gate, "initial", args.clone()).await;
    let (id, identity) = started_identity(&first);
    runtime
        .handle()
        .replace_task_tool_requirements(task, 1, Vec::new())
        .await
        .unwrap();
    let repeated = run_call(&runtime, &model, &gate, "repeat", args.clone()).await;
    assert!(!repeated.ok);
    assert_eq!(repeated.metadata["executed"], false);
    assert_eq!(repeated.metadata["existing_session_id"], id);
    assert_owned_running(&identity);
    let text = model
        .requests
        .lock()
        .unwrap()
        .iter()
        .flat_map(|r| r.messages.iter())
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("PROCESS SESSION HANDLES"),
        "live inventory was not connected through capability routing: {text}"
    );
    assert!(text.contains(&id));
    let observations = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|row| row["session_id"] == id)
        .collect::<Vec<_>>();
    assert!(!observations.is_empty(), "session observation was omitted");
    for observation in observations {
        assert!(matches!(
            observation["last"].as_str(),
            Some("started" | "running")
        ));
        assert!(observation["observed_ms"].as_u64().is_some_and(|ms| ms > 0));
        assert_eq!(observation.get("process_success"), Some(&Value::Null));
        assert_eq!(observation["pid"], identity.pid);
    }
    let mut parallel = args;
    parallel["allow_parallel"] = json!(true);
    model.push("unapproved-parallel", parallel.clone());
    let mut events = runtime.subscribe();
    runtime
        .handle()
        .user_message("try the explicitly unapproved fixture call and report".into())
        .await
        .unwrap();
    let denied = tokio::time::timeout(Duration::from_secs(20), async {
        let mut result = None;
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::ToolFinished { output, .. } => result = Some(output),
                RuntimeEvent::TurnCompleted => break result.unwrap(),
                RuntimeEvent::TurnFailed { .. } => panic!("fixture failed"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert!(
        !denied.ok
            && denied.failure_class() == Some(agent_contracts::ToolFailureClass::ApprovalDenied)
    );
    assert_owned_running(&identity);
    let permitted = run_call(&runtime, &model, &gate, "intended-parallel", parallel).await;
    let (other, other_identity) = started_identity(&permitted);
    assert_ne!(id, other);
    for sid in [&id, &other] {
        let stopped = run_call(
            &runtime,
            &model,
            &gate,
            &format!("stop-{sid}"),
            json!({"action":"stop","session_id":sid}),
        )
        .await;
        assert!(stopped.ok);
        assert_eq!(stopped.metadata["natural_completion_verified"], false);
    }
    let checkpoint = runtime.instance.checkpoint().await.unwrap();
    assert!(
        !checkpoint.tasks.tasks[0]
            .resume
            .failed_commands
            .iter()
            .any(|row| row.failure_class
                == Some(agent_contracts::ToolFailureClass::DuplicateNoProgress)),
        "preventing a redundant spawn must not create restart debt"
    );
    assert!(checkpoint.tasks.completed.is_empty());
    runtime.instance.shutdown().await.unwrap();
    assert_owned_exited(&identity).await;
    assert_owned_exited(&other_identity).await;
}

fn assert_owned_running(expected: &ProcessIdentity) {
    let ProcessState::Running(current) =
        inspect_process(expected.pid).expect("positive OS process observation")
    else {
        panic!("owned child unexpectedly exited");
    };
    assert_eq!(
        &current, expected,
        "PID reuse must not be interpreted as the owned child"
    );
}

async fn assert_owned_exited(expected: &ProcessIdentity) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match inspect_process(expected.pid).expect("process lookup error is not proof of exit")
            {
                ProcessState::Exited => break,
                ProcessState::Running(current)
                    if current.identity_token != expected.identity_token =>
                {
                    break;
                }
                ProcessState::Running(_) => tokio::time::sleep(Duration::from_millis(25)).await,
            }
        }
    })
    .await
    .expect("owned child must positively exit after reap/shutdown");
}

fn process_rows(path: &std::path::Path) -> Vec<Value> {
    let bytes = std::fs::read(path).unwrap();
    assert!(bytes.len() < 64 * 1024, "bounded fixture process journal");
    std::str::from_utf8(&bytes).unwrap().lines().filter(|line|!line.trim().is_empty()).map(|line|serde_json::from_str::<Value>(line).expect("process authority remains valid JSONL")["record"]["transition"].clone()).collect()
}
fn assert_task_spawn(rows: &[Value], child: &ProcessIdentity, task: TaskId) {
    assert!(rows.iter().any(|row| row["kind"] == "spawned"
        && row["pid"].as_u64() == Some(u64::from(child.pid))
        && row["identity_token"].as_str() == Some(child.identity_token.as_str())
        && row["context"]["identity"]["task_id"] == task.to_string()));
}
fn has_exit(rows: &[Value], child: &ProcessIdentity) -> bool {
    let spawn = rows.iter().find(|row| {
        row["kind"] == "spawned"
            && row["pid"].as_u64() == Some(u64::from(child.pid))
            && row["identity_token"].as_str() == Some(child.identity_token.as_str())
    });
    spawn.is_some_and(|spawn| {
        rows.iter().any(|row| {
            row["kind"] == "exited_bound"
                && row["pid"] == spawn["pid"]
                && row["identity_token"] == spawn["identity_token"]
                && row["context"] == spawn["context"]
        })
    })
}

// Only failure cleanup: IDs came from successful native ToolFinished, never
// from guessed PIDs. Normal acceptance uses explicit stop/shutdown and reap.
struct OwnedChildFallback(Vec<ProcessIdentity>);
impl Drop for OwnedChildFallback {
    fn drop(&mut self) {
        for child in &self.0 {
            let _ =
                agent_process::terminate_matching_process_tree(child.pid, &child.identity_token);
        }
    }
}

struct UnconfirmedShutdown {
    scope: String,
    calls: AtomicUsize,
}
#[async_trait::async_trait]
impl ToolDispatcher for UnconfirmedShutdown {
    fn workspace_scope_identity(&self) -> Option<String> {
        Some(self.scope.clone())
    }
    fn specs(&self) -> Vec<ToolSpec> {
        Vec::new()
    }
    async fn execute(&self, _: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
        panic!("failure fixture never dispatches an effect");
    }
    async fn shutdown(&self) -> AgentResult<()> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(AgentError::RecoveryRequired(
            "fixture managed cleanup is unconfirmed".into(),
        ))
    }
}

#[tokio::test]
async fn dispatcher_shutdown_failure_is_propagated_instead_of_acknowledged_as_cleanup() {
    let source = tempfile::tempdir().unwrap();
    let pool = tempfile::tempdir().unwrap();
    let workspace = Workspace::prepare_task_isolation(
        source.path(),
        pool.path(),
        TaskId::new(),
        Default::default(),
    )
    .await
    .unwrap();
    let dispatcher = Arc::new(UnconfirmedShutdown {
        scope: workspace.task_binding().unwrap().fingerprint(),
        calls: AtomicUsize::new(0),
    });
    let mut config = ComposeConfig::product_baseline(
        workspace.clone(),
        Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
        Arc::new(SessionModel::default()),
        Arc::new(ExactFixtureGate::default()),
        dispatcher.clone(),
    );
    config.host_death_watchdog = false;
    config.artifact_store = Some(Arc::new(workspace));
    let runtime = compose(config).await.unwrap();
    runtime.instance.start().await.unwrap();
    let error = runtime
        .shutdown()
        .await
        .expect_err("unconfirmed owned resource cleanup cannot be success");
    assert_eq!(
        dispatcher.calls.load(Ordering::SeqCst),
        1,
        "CapabilityAware wrapper and ToolModule must reach the base shutdown exactly once"
    );
    assert!(
        error
            .to_string()
            .contains("fixture managed cleanup is unconfirmed"),
        "{error}"
    );
}

#[tokio::test]
async fn task_peer_cannot_control_a_session_and_duplicate_host_cannot_reconcile_live_children() {
    let source = tempfile::tempdir().unwrap();
    let pool = tempfile::tempdir().unwrap();
    std::fs::write(source.path().join("seed.txt"), "unchanged source\n").unwrap();
    let aid = TaskId::new();
    let bid = TaskId::new();
    let aw = Workspace::prepare_task_isolation(source.path(), pool.path(), aid, Default::default())
        .await
        .unwrap();
    let bw = Workspace::prepare_task_isolation(source.path(), pool.path(), bid, Default::default())
        .await
        .unwrap();
    let am = Arc::new(SessionModel::default());
    let ag = Arc::new(ExactFixtureGate::default());
    let bm = Arc::new(SessionModel::default());
    let bg = Arc::new(ExactFixtureGate::default());
    let a = configured(aw, am.clone(), ag.clone()).await.unwrap();
    let b = configured(bw, bm.clone(), bg.clone()).await.unwrap();
    admit(&a, aid, "owned process A").await;
    admit(&b, bid, "owned process B").await;
    let start_a = run_call(&a, &am, &ag, "start-A", sleeper_args()).await;
    let (asid, aproc) = started_identity(&start_a);
    let mut fallback = OwnedChildFallback(vec![aproc.clone()]);
    assert_eq!(a.checkpoint().await.unwrap().current_task_id, Some(aid));
    assert!(a.checkpoint().await.unwrap().tasks.completed.is_empty());

    for action in ["poll", "stop"] {
        let out = run_call(
            &b,
            &bm,
            &bg,
            &format!("B-{action}-A"),
            json!({"action":action,"session_id":asid}),
        )
        .await;
        assert!(
            !out.ok,
            "peer must not control A's session: {}",
            out.model_content
        );
        assert!(
            out.model_content.contains("no session") || out.model_content.contains("unknown"),
            "peer refusal must reflect absence: {}",
            out.model_content
        );
        assert_owned_running(&aproc);
    }
    let duplicate = configured(
        a.workspace.clone(),
        Arc::new(SessionModel::default()),
        Arc::new(ExactFixtureGate::default()),
    )
    .await;
    assert!(
        duplicate.is_err(),
        "only one owning runtime may serve this allocation"
    );
    let refusal = format!("{:#}", duplicate.err().unwrap());
    assert!(
        refusal.contains("exclusive")
            || refusal.contains("owner")
            || refusal.contains("another live task runtime owns this state")
            || (cfg!(windows) && refusal.contains("os error 33")),
        "lease refusal must be explicit: {refusal}"
    );
    assert_owned_running(&aproc);
    let apoll = run_call(
        &a,
        &am,
        &ag,
        "A-own-poll",
        json!({"action":"poll","session_id":asid}),
    )
    .await;
    assert!(apoll.ok);
    assert_eq!(apoll.metadata["status"], "running");

    let start_b = run_call(&b, &bm, &bg, "start-B", sleeper_args()).await;
    let (_bsid, bproc) = started_identity(&start_b);
    fallback.0.push(bproc.clone());
    let astop = run_call(
        &a,
        &am,
        &ag,
        "A-own-stop",
        json!({"action":"stop","session_id":asid}),
    )
    .await;
    assert!(astop.ok, "{}", astop.model_content);
    assert_eq!(astop.metadata["status"], "stopped");
    assert_owned_exited(&aproc).await;
    assert_owned_running(&bproc);
    assert_ne!(a.workspace.state_dir(), b.workspace.state_dir());
    assert_eq!(
        std::fs::read_to_string(source.path().join("seed.txt")).unwrap(),
        "unchanged source\n"
    );
    assert_eq!(
        std::fs::read_to_string(b.workspace.root().join("seed.txt")).unwrap(),
        "unchanged source\n"
    );
    // Session children are recorded by the Core-bound process-effect WAL,
    // distinct from the host-proof supervision ledger. Inspect actual facts.
    let aledger = a
        .workspace
        .state_dir()
        .join("authority/process-effects.jsonl");
    let bledger = b
        .workspace
        .state_dir()
        .join("authority/process-effects.jsonl");
    a.shutdown().await.unwrap();
    assert_owned_running(&bproc);
    // Windows authority WALs are held exclusively. Read final evidence only
    // after the owner releases it; a locked file is not absent/empty history.
    let ar = process_rows(&aledger);
    assert_task_spawn(&ar, &aproc, aid);
    assert!(has_exit(&ar, &aproc));
    b.shutdown().await.unwrap();
    assert_owned_exited(&bproc).await;
    let br = process_rows(&bledger);
    assert_task_spawn(&br, &bproc, bid);
    assert!(has_exit(&br, &bproc));
    assert!(
        !ar.iter()
            .any(|row| row["pid"].as_u64() == Some(u64::from(bproc.pid)))
    );
    assert!(
        !br.iter()
            .any(|row| row["pid"].as_u64() == Some(u64::from(aproc.pid)))
    );
}
