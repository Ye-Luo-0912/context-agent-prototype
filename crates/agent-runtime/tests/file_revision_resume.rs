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
}

impl CapturedModel {
    fn new(cold: bool) -> Self {
        Self {
            cold,
            requests: Mutex::new(Vec::new()),
        }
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
        requests.push(request.messages);
        assert!(round < 2, "one set of native reads followed by one answer");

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
    started: Mutex<Vec<String>>,
    completed: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl ResourceVersionOracle for StalledOracle {
    async fn revision(&self, path: &str) -> AgentResult<Option<String>> {
        self.started.lock().unwrap().push(path.into());
        if path == BLOCKED.0 {
            return pending().await;
        }
        let revision = self.workspace.revision(path).await;
        self.completed.lock().unwrap().push(path.into());
        revision
    }
}

async fn runtime(
    root: &Path,
    model: Arc<CapturedModel>,
    stall: bool,
) -> (RuntimeInstance, Arc<StalledOracle>) {
    let workspace = Arc::new(Workspace::open(root).await.unwrap());
    let oracle = Arc::new(StalledOracle {
        workspace: workspace.clone(),
        started: Mutex::new(Vec::new()),
        completed: Mutex::new(Vec::new()),
    });
    let tools = tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap();
    let mut services = RuntimeServices::try_new(
        CoreAuthorityConfig {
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
    if stall {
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

#[tokio::test]
async fn stalled_revision_does_not_force_a_cold_reread_of_an_unchanged_sibling() {
    let directory = tempfile::tempdir().unwrap();
    for (path, body) in [READY, OLD_CHANGED, BLOCKED] {
        std::fs::write(directory.path().join(path), body).unwrap();
    }
    let warm_model = Arc::new(CapturedModel::new(false));
    let (warm, _) = runtime(directory.path(), warm_model, false).await;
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

    std::fs::write(directory.path().join(NEW_CHANGED.0), NEW_CHANGED.1).unwrap();
    let cold_model = Arc::new(CapturedModel::new(true));
    let (cold, oracle) = runtime(directory.path(), cold_model.clone(), true).await;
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
    let completed = oracle.completed.lock().unwrap();
    println!(
        "COLD_VERSION_QUERY_NATIVE={}",
        json!({"same_task":true,"warm_reads":warm_reads,"cold_reads":reads,"cold_requests":requests.len(),
               "ready_restored":ready_restored,"changed_checked":changed_checked,
               "blocked_checked":blocked_checked,"version_queries_started":*started,
               "version_queries_completed":*completed,"external_requests":0})
    );

    assert!(started.iter().any(|path| path == BLOCKED.0));
    assert!(!completed.iter().any(|path| path == BLOCKED.0));
    assert!(completed.iter().any(|path| path == READY.0));
    assert!(completed.iter().any(|path| path == NEW_CHANGED.0));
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
