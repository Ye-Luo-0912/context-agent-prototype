//! Native file dispatch and same-task restore with one stalled version lookup.
use agent_contracts::{
    AgentResult, ContentDigest, ModelCapabilities, ModelMessage, ModelOutput, ModelRequest,
    ModelRole, ModelTransport, ResourceVersionOracle, RuntimeEvent, RuntimeEventEnvelope, ToolCall,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{AuthorityRecoveryServices, ModuleHost, RuntimeInstance, RuntimeServices};
use agent_storage::FileOperationJournal;
use agent_workspace::Workspace;
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::json;
use std::{
    future::pending,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

const DIRECTIVE: &str = "Inspect ready.txt, changed.txt and blocked.txt and report the exact current evidence for operator review.";
const READY: (&str, &str) = ("ready.txt", "READY_V1_NATIVE_BODY");
const OLD_CHANGED: (&str, &str) = ("changed.txt", "CHANGED_V1_NATIVE_BODY");
const NEW_CHANGED: (&str, &str) = ("changed.txt", "CHANGED_V2_NATIVE_BODY");
const BLOCKED: (&str, &str) = ("blocked.txt", "BLOCKED_V1_NATIVE_BODY");
const RESTORED_BODIES: &str = "RESTORED TURN BODIES (verified windows included in this request)";

struct CapturedModel {
    cold: bool,
    requests: Mutex<Vec<Vec<ModelMessage>>>,
    oracle: Mutex<Option<Arc<StalledOracle>>>,
    completed_at_round0: Mutex<Option<Vec<String>>>,
}

impl CapturedModel {
    fn new(cold: bool) -> Self {
        Self {
            cold,
            requests: Mutex::new(Vec::new()),
            oracle: Mutex::new(None),
            completed_at_round0: Mutex::new(None),
        }
    }

    fn observe_oracle(&self, oracle: Arc<StalledOracle>) {
        *self.oracle.lock().unwrap() = Some(oracle);
    }
}

#[async_trait::async_trait]
impl ModelTransport for CapturedModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            context_window: Some(32_000),
            max_output_tokens: 128,
            ..Default::default()
        }
    }

    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let mut requests = self.requests.lock().unwrap();
        let round = requests.len();
        if round == 0
            && let Some(oracle) = self.oracle.lock().unwrap().as_ref()
        {
            *self.completed_at_round0.lock().unwrap() =
                Some(oracle.completed.lock().unwrap().clone());
        }
        requests.push(request.messages);
        assert!(
            round < 3,
            "one read batch and at most one freshness recovery decision"
        );

        let paths = if self.cold {
            [READY, NEW_CHANGED, BLOCKED]
        } else {
            [READY, OLD_CHANGED, BLOCKED]
        };
        let mut tool_calls = Vec::new();
        if round == 0 {
            for (index, (path, body)) in paths.into_iter().enumerate() {
                let covered = self.cold
                    && requests[round].iter().any(|message| {
                        message.role == ModelRole::User
                            && message.content.starts_with(RESTORED_BODIES)
                            && message.content.contains(body)
                    });
                if !covered {
                    tool_calls.push(ToolCall {
                        id: format!("case-read-{index}"),
                        name: "fs.read".into(),
                        arguments: json!({"path": path}),
                    });
                }
            }
        }
        Ok(ModelOutput {
            content: if tool_calls.is_empty() {
                "Current file evidence is ready for operator review.".into()
            } else {
                String::new()
            },
            tool_calls,
            usage: Default::default(),
            response_state: None,
        })
    }
}

struct StalledOracle {
    workspace: Arc<Workspace>,
    delay: VersionDelay,
    started: Mutex<Vec<String>>,
    completed: Mutex<Vec<String>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VersionDelay {
    None,
    Always,
    First,
}

#[async_trait::async_trait]
impl ResourceVersionOracle for StalledOracle {
    async fn revision(&self, path: &str) -> AgentResult<Option<String>> {
        let stalled = {
            let mut started = self.started.lock().unwrap();
            let stalled = path == BLOCKED.0
                && match self.delay {
                    VersionDelay::None => false,
                    VersionDelay::Always => true,
                    VersionDelay::First => !started.iter().any(|old| old == path),
                };
            started.push(path.into());
            stalled
        };
        if stalled {
            return pending().await;
        }
        let revision = self.workspace.revision(path).await;
        self.completed.lock().unwrap().push(path.into());
        revision
    }
}

async fn runtime(
    root: &Path,
    model: Arc<dyn ModelTransport>,
    delay: VersionDelay,
) -> (RuntimeInstance, Arc<StalledOracle>) {
    runtime_with_context_budget(
        root,
        model,
        delay,
        CoreAuthorityConfig::default().context_budget_tokens,
    )
    .await
}

async fn runtime_with_context_budget(
    root: &Path,
    model: Arc<dyn ModelTransport>,
    delay: VersionDelay,
    context_budget_tokens: usize,
) -> (RuntimeInstance, Arc<StalledOracle>) {
    let workspace = Arc::new(Workspace::open(root).await.unwrap());
    let oracle = Arc::new(StalledOracle {
        workspace: workspace.clone(),
        delay,
        started: Mutex::new(Vec::new()),
        completed: Mutex::new(Vec::new()),
    });
    let tools = tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap();
    let mut services = RuntimeServices::try_new(
        CoreAuthorityConfig {
            context_budget_tokens,
            host_policies: Some(Arc::new(tool_runtime::BuiltinToolPolicies)),
            ..Default::default()
        },
        Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
        model,
        Arc::new(tools),
        Arc::new(PolicyApprovalGate::read_only()),
        None,
        AuthorityRecoveryServices::new(
            Arc::new(
                FileOperationJournal::open(root.join("operations.jsonl"))
                    .unwrap()
                    .0,
            ),
            None,
        ),
    )
    .unwrap()
    .with_artifact_workspace(workspace);
    if delay != VersionDelay::None {
        services = services.with_resource_version_oracle(oracle.clone());
    }

    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let instance = RuntimeInstance::spawn(host, services);
    instance.start().await.unwrap();
    (instance, oracle)
}

async fn read_paths(
    events: &mut tokio::sync::broadcast::Receiver<RuntimeEventEnvelope>,
) -> Vec<String> {
    tokio::time::timeout(Duration::from_secs(30), async {
        let mut reads = Vec::new();
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::ToolFinished { output, .. } if output.tool_name == "fs.read" => {
                    assert!(output.ok, "{output:?}");
                    reads.push(output.metadata["path"].as_str().unwrap().to_owned());
                }
                RuntimeEvent::TurnCompleted => return reads,
                RuntimeEvent::TurnFailed { class, .. } => panic!("turn failed: {class:?}"),
                RuntimeEvent::RecoveryRequired => panic!("unexpected recovery fence"),
                _ => {}
            }
        }
    })
    .await
    .expect("bounded native turn must complete")
}

async fn seed_checkpoint(directory: &Path) -> (Vec<u8>, agent_contracts::TaskId, Vec<String>) {
    seed_checkpoint_with_budget(
        directory,
        CoreAuthorityConfig::default().context_budget_tokens,
    )
    .await
}

async fn seed_checkpoint_with_budget(
    directory: &Path,
    context_budget_tokens: usize,
) -> (Vec<u8>, agent_contracts::TaskId, Vec<String>) {
    for (path, body) in [READY, OLD_CHANGED, BLOCKED] {
        std::fs::write(directory.join(path), body).unwrap();
    }
    let warm_model = Arc::new(CapturedModel::new(false));
    let (warm, _) = runtime_with_context_budget(
        directory,
        warm_model,
        VersionDelay::None,
        context_budget_tokens,
    )
    .await;
    let handle = warm.handle();
    handle.set_focus(DIRECTIVE.into()).await.unwrap();
    let task = handle
        .status_snapshot()
        .await
        .unwrap()
        .focus_task_id
        .unwrap();
    let mut events = handle.subscribe();
    handle.user_message(DIRECTIVE.into()).await.unwrap();
    let warm_reads = read_paths(&mut events).await;
    assert_eq!(warm_reads.len(), 3);
    let checkpoint = warm.checkpoint().await.unwrap();
    assert_eq!(checkpoint.current_task_id, Some(task));
    let state = checkpoint
        .tasks
        .tasks
        .iter()
        .find(|state| state.id == task)
        .unwrap();
    assert_eq!(
        state.resume.carried_reads.len(),
        3,
        "all seed bodies must be sealed"
    );
    let checkpoint = serde_json::to_vec(&checkpoint).unwrap();
    warm.shutdown().await.unwrap();
    (checkpoint, task, warm_reads)
}

#[tokio::test]
async fn stalled_revision_does_not_force_a_cold_reread_of_an_unchanged_sibling() {
    let directory = tempfile::tempdir().unwrap();
    let (checkpoint, task, warm_reads) = seed_checkpoint(directory.path()).await;

    std::fs::write(directory.path().join(NEW_CHANGED.0), NEW_CHANGED.1).unwrap();
    let cold_model = Arc::new(CapturedModel::new(true));
    let (cold, oracle) = runtime(directory.path(), cold_model.clone(), VersionDelay::First).await;
    cold_model.observe_oracle(oracle.clone());
    cold.restore(serde_json::from_slice(&checkpoint).unwrap())
        .await
        .unwrap();
    let mut events = cold.handle().subscribe();
    assert_eq!(cold.handle().continue_active_task().await.unwrap(), task);
    let reads = read_paths(&mut events).await;
    let saved = cold.checkpoint().await.unwrap();
    cold.shutdown().await.unwrap();
    assert_eq!(saved.current_task_id, Some(task));

    let requests = cold_model.requests.lock().unwrap();
    let restored = requests[0]
        .iter()
        .find(|message| message.content.starts_with(RESTORED_BODIES));
    let first_progress = requests[0]
        .iter()
        .find(|message| message.content.contains("TASK PROGRESS"));
    let changed_digest = ContentDigest::sha256_bytes(NEW_CHANGED.1.as_bytes());
    let changed_checked = first_progress.is_some_and(|message| {
        message
            .content
            .contains(&format!("{}@{changed_digest}", NEW_CHANGED.0))
    });
    let blocked_digest = ContentDigest::sha256_bytes(BLOCKED.1.as_bytes());
    let blocked_checked = first_progress.is_some_and(|message| {
        message
            .content
            .contains(&format!("{}@{blocked_digest}", BLOCKED.0))
    });
    let ready_restored = restored.is_some_and(|message| message.content.contains(READY.1));
    let started = oracle.started.lock().unwrap();
    let completed_before_reads = cold_model
        .completed_at_round0
        .lock()
        .unwrap()
        .clone()
        .expect("round 0 must observe cold-resume oracle completion state");
    let completed = oracle.completed.lock().unwrap();
    println!(
        "COLD_VERSION_QUERY_NATIVE={}",
        json!({"same_task":true,"warm_reads":warm_reads,"cold_reads":reads,"cold_requests":requests.len(),
               "ready_restored":ready_restored,"changed_checked":changed_checked,
               "blocked_checked":blocked_checked,"version_queries_started":*started,
               "version_queries_completed_before_reads":completed_before_reads,
               "version_queries_completed":*completed,"external_requests":0})
    );

    assert!(started.iter().any(|path| path == BLOCKED.0));
    assert!(
        !completed_before_reads.iter().any(|path| path == BLOCKED.0),
        "cold-resume version lookup for blocked.txt must stall before native reads"
    );
    assert!(completed.iter().any(|path| path == READY.0));
    assert!(completed.iter().any(|path| path == NEW_CHANGED.0));
    assert!(
        completed.iter().any(|path| path == BLOCKED.0),
        "turn-end reply freshness recheck confirms blocked.txt before publishing"
    );
    assert!(
        !blocked_checked,
        "the timed-out file cannot appear checked before a native read"
    );
    assert!(
        requests[1]
            .iter()
            .any(|message| message.role == ModelRole::Tool
                && message.content.contains(NEW_CHANGED.1))
    );
    assert!(
        restored.is_none_or(|message| !message.content.contains(OLD_CHANGED.1)
            && !message.content.contains(BLOCKED.1)),
        "a changed or timed-out source must not come from the carried verified body"
    );
    assert!(
        changed_checked,
        "the finished version check of the edited file must be kept"
    );
    assert!(
        ready_restored,
        "a checked unchanged sibling must avoid a repeated native read"
    );
    assert_eq!(reads, [NEW_CHANGED.0, BLOCKED.0]);
}

/// Do independently needed work while the last file is pending. Ask for
/// that file only if the subsequent model request still lacks its body.
struct DeferredReadModel {
    expected: &'static str,
    requests: Mutex<Vec<Vec<ModelMessage>>>,
}

impl DeferredReadModel {
    fn restored(messages: &[ModelMessage], text: &str) -> bool {
        messages.iter().any(|m| {
            m.role == ModelRole::User
                && m.content.starts_with(RESTORED_BODIES)
                && m.content.contains(text)
        })
    }
}

#[async_trait::async_trait]
impl ModelTransport for DeferredReadModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            context_window: Some(32_000),
            max_output_tokens: 128,
            ..Default::default()
        }
    }

    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let mut requests = self.requests.lock().unwrap();
        let round = requests.len();
        assert!(round < 3);
        let path = match round {
            0 => Some(NEW_CHANGED.0),
            1 if !Self::restored(&request.messages, self.expected) => Some(BLOCKED.0),
            _ => None,
        };
        requests.push(request.messages);
        Ok(ModelOutput {
            tool_calls: path
                .into_iter()
                .map(|path| ToolCall {
                    id: format!("deferred-{round}"),
                    name: "fs.read".into(),
                    arguments: json!({"path": path}),
                })
                .collect(),
            content: if path.is_none() {
                "Current evidence is ready for review.".into()
            } else {
                String::new()
            },
            usage: Default::default(),
            response_state: None,
        })
    }
}

async fn resume_with_transient_lookup(changed: bool) {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let (checkpoint, task, _) = seed_checkpoint(root).await;
    std::fs::write(root.join(NEW_CHANGED.0), NEW_CHANGED.1).unwrap();
    let expected = if changed {
        let body = "BLOCKED_V2_NATIVE_BODY";
        std::fs::write(root.join(BLOCKED.0), body).unwrap();
        body
    } else {
        BLOCKED.1
    };
    let model = Arc::new(DeferredReadModel {
        expected,
        requests: Default::default(),
    });
    let (runtime, oracle) = runtime(root, model.clone(), VersionDelay::First).await;
    runtime
        .restore(serde_json::from_slice(&checkpoint).unwrap())
        .await
        .unwrap();
    let mut events = runtime.handle().subscribe();
    assert_eq!(runtime.handle().continue_active_task().await.unwrap(), task);
    let reads = read_paths(&mut events).await;
    runtime.shutdown().await.unwrap();
    let requests = model.requests.lock().unwrap();
    let recovered = DeferredReadModel::restored(&requests[1], BLOCKED.1);
    println!(
        "DEFERRED_FILE_RESUME={}",
        json!({"changed":changed, "reads":reads, "requests":requests.len(), "restored_on_second_request":recovered, "external_requests":0})
    );
    assert!(!DeferredReadModel::restored(&requests[0], BLOCKED.1));
    assert!(
        oracle
            .completed
            .lock()
            .unwrap()
            .iter()
            .any(|path| path == BLOCKED.0)
    );
    assert!(
        requests[1]
            .iter()
            .any(|m| m.role == ModelRole::Tool && m.content.contains(NEW_CHANGED.1))
    );
    if changed {
        assert!(!recovered);
        assert_eq!(reads, [NEW_CHANGED.0, BLOCKED.0]);
        assert!(
            requests[2]
                .iter()
                .any(|m| m.role == ModelRole::Tool && m.content.contains(expected))
        );
    } else {
        assert!(
            recovered,
            "confirmed on the second round, but its sealed body was not restored"
        );
        assert_eq!(reads, [NEW_CHANGED.0]);
        assert_eq!(requests.len(), 2);
    }
}

#[tokio::test]
async fn deferred_file_resume_reuses_newly_confirmed_body() {
    resume_with_transient_lookup(false).await;
}

#[tokio::test]
async fn deferred_file_resume_reads_a_changed_body() {
    resume_with_transient_lookup(true).await;
}

const READY_CHANGED: &str = "READY_V2_NATIVE_BODY";
const TAMPERED: &str = "READY_UNTRUSTED_ARTIFACT";

#[derive(Debug, Clone, Copy)]
enum UnavailableArtifact {
    Returns,
    ReturnsAfterSourceChange,
    ReturnsTampered,
}

struct ArtifactReturnModel {
    artifact: std::path::PathBuf,
    displaced: std::path::PathBuf,
    changed_source: std::path::PathBuf,
    mode: UnavailableArtifact,
    requests: Mutex<Vec<Vec<ModelMessage>>>,
}

#[async_trait::async_trait]
impl ModelTransport for ArtifactReturnModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            context_window: Some(32_000),
            max_output_tokens: 128,
            ..Default::default()
        }
    }

    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let mut requests = self.requests.lock().unwrap();
        let round = requests.len();
        assert!(round < 3);
        let path = match round {
            0 => {
                std::fs::rename(&self.displaced, &self.artifact).unwrap();
                match self.mode {
                    UnavailableArtifact::Returns => {}
                    UnavailableArtifact::ReturnsAfterSourceChange => {
                        std::fs::write(&self.changed_source, READY_CHANGED).unwrap();
                    }
                    UnavailableArtifact::ReturnsTampered => {
                        std::fs::write(&self.artifact, TAMPERED).unwrap();
                    }
                }
                Some(NEW_CHANGED.0)
            }
            1 if !DeferredReadModel::restored(&request.messages, READY.1) => Some(READY.0),
            _ => None,
        };
        requests.push(request.messages);
        Ok(ModelOutput {
            tool_calls: path
                .into_iter()
                .map(|path| ToolCall {
                    id: format!("artifact-return-{round}"),
                    name: "fs.read".into(),
                    arguments: json!({"path": path}),
                })
                .collect(),
            content: if path.is_none() {
                "Current evidence is ready for review.".into()
            } else {
                String::new()
            },
            usage: Default::default(),
            response_state: None,
        })
    }
}

#[tokio::test]
async fn permanently_stalled_oracle_fails_closed_before_publishing_current_evidence() {
    struct FailClosedModel {
        requests: Mutex<Vec<Vec<ModelMessage>>>,
    }

    #[async_trait::async_trait]
    impl ModelTransport for FailClosedModel {
        fn capabilities(&self) -> ModelCapabilities {
            ModelCapabilities {
                context_window: Some(32_000),
                max_output_tokens: 128,
                ..Default::default()
            }
        }

        async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
            let mut requests = self.requests.lock().unwrap();
            let round = requests.len();
            requests.push(request.messages);
            if round == 0 {
                return Ok(ModelOutput {
                    content: String::new(),
                    tool_calls: vec![
                        ToolCall {
                            id: "fc-read-0".into(),
                            name: "fs.read".into(),
                            arguments: json!({"path": NEW_CHANGED.0}),
                        },
                        ToolCall {
                            id: "fc-read-1".into(),
                            name: "fs.read".into(),
                            arguments: json!({"path": BLOCKED.0}),
                        },
                    ],
                    usage: Default::default(),
                    response_state: None,
                });
            }
            Ok(ModelOutput {
                content: "Current file evidence is ready for operator review.".into(),
                tool_calls: Vec::new(),
                usage: Default::default(),
                response_state: None,
            })
        }
    }

    let directory = tempfile::tempdir().unwrap();
    let (checkpoint, task, _) = seed_checkpoint(directory.path()).await;
    std::fs::write(directory.path().join(NEW_CHANGED.0), NEW_CHANGED.1).unwrap();
    let model = Arc::new(FailClosedModel {
        requests: Mutex::new(Vec::new()),
    });
    let (cold, oracle) = runtime(directory.path(), model.clone(), VersionDelay::Always).await;
    cold.restore(serde_json::from_slice(&checkpoint).unwrap())
        .await
        .unwrap();
    let mut events = cold.handle().subscribe();
    assert_eq!(cold.handle().continue_active_task().await.unwrap(), task);

    let (failed, failure_message) = tokio::time::timeout(Duration::from_secs(30), async {
        let mut failure_message = None;
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::Failure { message, .. } => failure_message = Some(message),
                RuntimeEvent::TurnFailed { .. } => return (true, failure_message),
                RuntimeEvent::TurnCompleted => return (false, failure_message),
                _ => {}
            }
        }
    })
    .await
    .expect("turn with permanently stalled oracle must settle fail-closed");

    cold.shutdown().await.unwrap();
    assert!(
        failed,
        "a permanently stalled oracle must fail closed instead of publishing unconfirmed current evidence"
    );
    assert!(
        failure_message
            .as_deref()
            .is_some_and(|message| message.contains("blocked.txt")),
        "failure message must identify the unconfirmed path: {failure_message:?}"
    );
    assert!(
        !oracle
            .completed
            .lock()
            .unwrap()
            .iter()
            .any(|path| path == BLOCKED.0)
    );
    let requests = model.requests.lock().unwrap();
    assert_eq!(
        requests.len(),
        3,
        "round 0 reads, round 1 unconfirmed final triggers 1 bounded replan with recovery note, round 2 repeat stops fail-closed"
    );
    assert!(
        requests[2].iter().any(|message| message
            .content
            .contains("Before reporting a current result")
            && message.content.contains("blocked.txt")),
        "the replan round must surface the blocked.txt recovery note"
    );
}

#[tokio::test]
async fn missing_sealed_body_gets_one_verified_followup_before_reread() {
    for mode in [
        UnavailableArtifact::Returns,
        UnavailableArtifact::ReturnsAfterSourceChange,
        UnavailableArtifact::ReturnsTampered,
    ] {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let history_budget = 1200;
        let (serialized, task, _) = seed_checkpoint_with_budget(root, history_budget).await;
        let checkpoint: agent_runtime::RuntimeCheckpoint =
            serde_json::from_slice(&serialized).unwrap();
        let carried = checkpoint
            .tasks
            .tasks
            .iter()
            .find(|row| row.id == task)
            .unwrap()
            .resume
            .carried_reads
            .iter()
            .find(|row| row.window.path == READY.0)
            .unwrap();
        let parsed = agent_contracts::ArtifactLocator::parse_sealed(&carried.artifact_ref).unwrap();
        let artifact = root
            .join(".focus-agent/artifacts")
            .join(carried.artifact_ref.strip_prefix("artifact://v1/").unwrap());
        assert_eq!(parsed.owner(), "runtime-read-window");
        assert!(artifact.is_file());
        let displaced = artifact.with_extension("temporarily-unavailable");
        std::fs::write(root.join(NEW_CHANGED.0), NEW_CHANGED.1).unwrap();
        let model = Arc::new(ArtifactReturnModel {
            artifact: artifact.clone(),
            displaced: displaced.clone(),
            changed_source: root.join(READY.0),
            mode,
            requests: Default::default(),
        });
        let (runtime, oracle) =
            runtime_with_context_budget(root, model.clone(), VersionDelay::First, history_budget)
                .await;
        runtime.restore(checkpoint).await.unwrap();
        std::fs::rename(artifact, displaced).unwrap();
        let mut events = runtime.handle().subscribe();
        assert_eq!(runtime.handle().continue_active_task().await.unwrap(), task);
        let reads = read_paths(&mut events).await;
        runtime.shutdown().await.unwrap();
        let requests = model.requests.lock().unwrap();
        let recovered = DeferredReadModel::restored(&requests[1], READY.1);
        assert!(!DeferredReadModel::restored(&requests[0], READY.1));
        assert!(
            oracle
                .completed
                .lock()
                .unwrap()
                .iter()
                .filter(|path| path.as_str() == READY.0)
                .count()
                >= 2,
            "the follow-up must query the exact source again"
        );
        let summary = json!({
            "mode": format!("{mode:?}"),
            "cold_reads": reads,
            "requests": requests.len(),
            "restored_on_second_request": recovered,
            "history_budget": history_budget,
        });
        println!("CARRIED_BODY_RETURN={summary}");
        match mode {
            UnavailableArtifact::Returns => {
                assert!(recovered, "{summary}");
                assert_eq!(reads, [NEW_CHANGED.0]);
                assert_eq!(requests.len(), 2);
            }
            UnavailableArtifact::ReturnsAfterSourceChange
            | UnavailableArtifact::ReturnsTampered => {
                assert!(!recovered, "{summary}");
                assert_eq!(reads, [NEW_CHANGED.0, READY.0]);
                assert_eq!(requests.len(), 3);
                let expected = match mode {
                    UnavailableArtifact::ReturnsAfterSourceChange => READY_CHANGED,
                    _ => READY.1,
                };
                assert!(
                    requests[2]
                        .iter()
                        .any(|message| message.role == ModelRole::Tool
                            && message.content.contains(expected))
                );
                assert!(
                    !requests
                        .iter()
                        .flatten()
                        .any(|message| message.content.contains(TAMPERED))
                );
            }
        }
    }
}
