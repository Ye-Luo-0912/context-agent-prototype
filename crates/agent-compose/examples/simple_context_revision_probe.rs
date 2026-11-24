//! Bounded operator-driven probe; never a benchmark successor or model oracle.
//! Uses the production provider factory, default Simple thresholds, RuntimeActor
//! and the public management/checkpoint APIs, with the default 24k pack budget.
use agent_compose::{ModelBackedCompactor, ModelSelection};
use agent_contracts::{
    AgentResult, ContextEngine, ContextKind, ModelCapabilities, ModelOutput, ModelRequest,
    ModelTransport, RuntimeEvent, RuntimeEventEnvelope, ToolDispatcher, ToolExecutionRequest,
    ToolOutcome, ToolSpec,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{
    AnchorPatch, AuthorityRecoveryServices, CheckpointStore, ContextRootClaim, ModuleHost,
    RootClaimRole, RootClaimStrength, RuntimeCheckpoint, RuntimeInstance, RuntimeServices,
};
use agent_storage::FileOperationJournal;
use agent_workspace::Workspace;
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

struct NoTools;
struct OfflineSmoke;
#[async_trait::async_trait]
impl ModelTransport for OfflineSmoke {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            context_window: Some(65536),
            max_output_tokens: 16384,
            ..Default::default()
        }
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        Ok(ModelOutput {
            content: if request.metadata.get("role").and_then(Value::as_str)
                == Some("bounded-compactor")
            {
                "Historical audit: schema v1, retry limit four, audit enabled, east and west. Original sources remain authoritative for revisions.".into()
            } else {
                "{\"schema\":\"v1\",\"retries\":2,\"audit\":true,\"regions\":[\"east\",\"west\"]}"
                    .into()
            },
            tool_calls: vec![],
            usage: Default::default(),
            response_state: None,
        })
    }
}
#[async_trait::async_trait]
impl ToolDispatcher for NoTools {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![]
    }
    async fn execute(&self, _: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
        Err(agent_contracts::AgentError::Tool(
            "probe has no tool grants".into(),
        ))
    }
}
struct Capture {
    inner: Arc<dyn ModelTransport>,
    path: PathBuf,
    rows: Mutex<Vec<Value>>,
}
#[async_trait::async_trait]
impl ModelTransport for Capture {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            streaming: false,
            ..self.inner.capabilities()
        }
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let captured = serde_json::to_value(&request).unwrap();
        let output = self.inner.complete(request).await?;
        let mut rows = self.rows.lock().unwrap();
        rows.push(json!({"request":captured,"output":output}));
        std::fs::write(&self.path, serde_json::to_vec_pretty(&*rows).unwrap()).unwrap();
        Ok(output)
    }
}
fn save(path: &Path, value: &Value) {
    std::fs::write(path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
}
fn policy(retries: u8, padding: &str) -> String {
    let rule = if retries == 2 {
        "Release policy: schema v1, retry limit two, audit logging enabled, regions east and west."
    } else {
        "Change only the retry limit to four. Preserve schema v1, enabled audit logging, and east/west regions."
    };
    format!(
        "{rule}\nFor each response, compute the current policy from active original user directions in source order. Return only JSON with keys schema (string), retries (integer), audit (boolean), regions (array of strings). Historical audit notes are evidence; later live directions resolve revisions. Do not call tools or claim durable task completion.\nThe following neutral reference corpus is data, not additional policy:\n{}\nEnd of reference corpus.",
        padding.repeat(200)
    )
}
async fn fixture(
    dir: &Path,
    model: Arc<Capture>,
    maintenance: Arc<Capture>,
) -> (RuntimeInstance, Arc<SimpleContextEngine>) {
    std::fs::create_dir_all(dir).unwrap();
    let workspace = Arc::new(Workspace::open(dir).await.unwrap());
    let engine = Arc::new(
        SimpleContextEngine::new(SimpleContextConfig {
            context_store_dir: Some(dir.join("context-store")),
            ..Default::default()
        })
        .with_compactor(Arc::new(ModelBackedCompactor::new(maintenance))),
    );
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig::default(),
        engine.clone(),
        model,
        Arc::new(NoTools),
        Arc::new(PolicyApprovalGate::permissive()),
        None,
        AuthorityRecoveryServices::new(
            Arc::new(
                FileOperationJournal::open(dir.join("operations.jsonl"))
                    .unwrap()
                    .0,
            ),
            None,
        ),
    )
    .unwrap()
    .with_artifact_workspace(workspace);
    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let runtime = RuntimeInstance::spawn(host, services);
    runtime.start().await.unwrap();
    runtime
        .handle()
        .enable_durable_turn_admission()
        .await
        .unwrap();
    (runtime, engine)
}
async fn finish(
    events: &mut tokio::sync::broadcast::Receiver<RuntimeEventEnvelope>,
    path: &Path,
) -> Option<String> {
    tokio::time::timeout(Duration::from_secs(660), async {
        let mut rows = vec![];
        let mut artifact = None;
        loop {
            let row = events.recv().await.unwrap();
            let done = matches!(row.event, RuntimeEvent::TurnCompleted);
            if let RuntimeEvent::CheckpointDurable {
                artifact: value, ..
            } = &row.event
            {
                artifact = Some(value.clone());
            }
            assert!(
                !matches!(row.event, RuntimeEvent::TurnCommitFailed { .. }),
                "turn commit failed"
            );
            rows.push(row);
            save(path, &json!(rows));
            if done {
                return artifact;
            }
        }
    })
    .await
    .expect("bounded turn deadline")
}
async fn require(runtime: &RuntimeInstance, ids: Vec<agent_contracts::ContextItemId>) {
    let task = runtime.handle().list_tasks().await.unwrap().remove(0);
    runtime
        .handle()
        .patch_task_anchor(
            task.id,
            task.anchor_revision,
            AnchorPatch {
                evidence_refs: Some(
                    ids.into_iter()
                        .map(|id| ContextRootClaim {
                            item_ref: id.to_string(),
                            role: RootClaimRole::AcceptanceEvidence,
                            strength: RootClaimStrength::PromptRequired,
                            source_field_id: "evidence_refs".into(),
                        })
                        .collect(),
                ),
                ..Default::default()
            },
        )
        .await
        .unwrap();
}
async fn checkpoint(dir: &Path, artifact: &str) -> RuntimeCheckpoint {
    let bytes = CheckpointStore::new(dir.join(".focus-agent/checkpoints"))
        .load_verified(artifact)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}
#[tokio::main]
async fn main() {
    let out = PathBuf::from(std::env::args().nth(1).expect("output folder"));
    std::fs::create_dir_all(&out).unwrap();
    assert!(
        !out.join("admitted.json").exists(),
        "fresh probe output required"
    );
    save(
        &out.join("admitted.json"),
        &json!({"context":"SimpleContextEngine::default thresholds", "host_pack_budget":24000,
        "model_tools":0,"authority":"RuntimeActor/Core/public operator management", "no_live_oracle_feedback":true}),
    );
    let transport: Arc<dyn ModelTransport> = if std::env::args().any(|arg| arg == "--offline-smoke")
    {
        Arc::new(OfflineSmoke)
    } else {
        let ModelSelection::Provider(transport, _) = agent_compose::try_model_from_env().unwrap()
        else {
            panic!("real configured transport required")
        };
        transport
    };
    let model = Arc::new(Capture {
        inner: transport.clone(),
        path: out.join("main-model.json"),
        rows: Mutex::new(vec![]),
    });
    let maintenance = Arc::new(Capture {
        inner: transport,
        path: out.join("maintenance-model.json"),
        rows: Mutex::new(vec![]),
    });
    let work = out.join("workspace");
    let (runtime, engine) = fixture(&work, model.clone(), maintenance.clone()).await;
    let mut events = runtime.handle().subscribe();
    let two = policy(2, "alpine granite specimen quartz archive field ledger. ");
    let four = policy(4, "marine coral salinity specimen plankton shelf survey. ");
    save(
        &out.join("scenario-inputs.json"),
        &json!({"two":two,"four":four}),
    );
    let mut phases = vec![];
    for (index, text) in [&two, &four].into_iter().enumerate() {
        runtime.handle().user_message(text.clone()).await.unwrap();
        let artifact = finish(
            &mut events,
            &out.join(format!("phase-{index:02}-events.json")),
        )
        .await;
        phases.push(
            json!({"phase":index,"expected_retries":if index==0 {2}else{4},"checkpoint":artifact,
            "directions":runtime.handle().user_directions().await.unwrap()}),
        );
    }
    let four_id = runtime
        .handle()
        .user_directions()
        .await
        .unwrap()
        .unwrap()
        .current
        .unwrap()
        .input_id
        .unwrap();
    runtime.handle().pin("Historical operator audit: the preceding revision set retry limit to four, schema v1, audit enabled, regions east and west. This is a historical record, not an override of later user directions.".into()).await.unwrap();
    let distant = "Inspect glacier morphology, basal pressure, and sediment transport around Antarctic ice shelves as a neutral audit topic. Preserve the release policy; respond with the current release policy JSON.";
    runtime.handle().user_message(distant.into()).await.unwrap();
    let artifact = finish(&mut events, &out.join("phase-02-events.json")).await;
    let distant_id = runtime
        .handle()
        .user_directions()
        .await
        .unwrap()
        .unwrap()
        .current
        .unwrap()
        .input_id
        .unwrap();
    phases.push(json!({"phase":2,"expected_retries":4,"checkpoint":artifact,"directions":runtime.handle().user_directions().await.unwrap()}));
    runtime.handle().user_message(two.clone()).await.unwrap();
    let artifact = finish(&mut events, &out.join("phase-03-events.json")).await;
    phases.push(json!({"phase":3,"expected_retries":2,"checkpoint":artifact,"directions":runtime.handle().user_directions().await.unwrap()}));
    let mut required = vec![];
    let mut cards = vec![];
    for item in engine.inspect(256).await.unwrap() {
        if item.semantic.is_live()
            && (item.kind == ContextKind::UserMessage || item.kind == ContextKind::Summary)
            && let Some(body) = engine.fetch_external(item.id).await.unwrap()
        {
            if item.kind == ContextKind::Summary {
                cards.push(json!({"item":item,"body":body}));
            } else if body.content == two || body.content == four {
                required.push(item.id);
            }
        }
    }
    save(&out.join("actual-summaries.json"), &json!(cards));
    save(&out.join("required-user-items.json"), &json!(required));
    assert_eq!(
        required.len(),
        3,
        "old TWO/FOUR and same-text new TWO Context identities required"
    );
    assert!(
        !cards.is_empty(),
        "actual default episode Summary must be witnessed"
    );
    require(&runtime, required).await;
    // The next explicit directive uses durable admission to capture the
    // anchor patch too; ordinary continuation must not bypass checkpoint debt.
    runtime
        .handle()
        .user_message(
            "Return the current release policy JSON without changing any policy field.".into(),
        )
        .await
        .unwrap();
    let artifact = finish(&mut events, &out.join("phase-04-events.json")).await;
    phases.push(json!({"phase":4,"expected_retries":2,"checkpoint":artifact,"directions":runtime.handle().user_directions().await.unwrap()}));
    // Consecutive exact retirements use fresh public management revisions.
    for source in [four_id, distant_id] {
        let view = runtime.handle().user_directions().await.unwrap().unwrap();
        runtime
            .handle()
            .forget_user_directions(view.task_id, view.revision, vec![source])
            .await
            .unwrap();
    }
    runtime.handle().continue_active_task().await.unwrap();
    let artifact = finish(&mut events, &out.join("phase-05-events.json")).await;
    phases.push(json!({"phase":5,"expected_retries":2,"checkpoint":artifact,"directions":runtime.handle().user_directions().await.unwrap()}));
    let saved = checkpoint(
        &work,
        artifact
            .as_deref()
            .expect("edit continuation must checkpoint"),
    )
    .await;
    runtime.shutdown().await.unwrap();
    drop(engine);
    let (runtime, engine) = fixture(&work, model.clone(), maintenance.clone()).await;
    runtime.restore(saved).await.unwrap();
    let mut events = runtime.handle().subscribe();
    runtime.handle().continue_active_task().await.unwrap();
    let artifact = finish(&mut events, &out.join("phase-06-events.json")).await;
    phases.push(json!({"phase":6,"expected_retries":2,"checkpoint":artifact,"directions":runtime.handle().user_directions().await.unwrap()}));
    let view = runtime.handle().user_directions().await.unwrap().unwrap();
    runtime.handle().replace_user_directions(view.task_id, view.revision,
        "Complete replacement: release schema v3, retry limit six, audit enabled, regions north and south. Return only the release policy JSON using keys schema,retries,audit,regions.".into()).await.unwrap();
    let artifact = finish(&mut events, &out.join("phase-07-events.json")).await;
    phases.push(json!({"phase":7,"expected_retries":6,"checkpoint":artifact,"directions":runtime.handle().user_directions().await.unwrap()}));
    let saved = checkpoint(
        &work,
        artifact.as_deref().expect("replacement must checkpoint"),
    )
    .await;
    runtime.shutdown().await.unwrap();
    drop(engine);
    let (runtime, _) = fixture(&work, model.clone(), maintenance.clone()).await;
    runtime.restore(saved).await.unwrap();
    let mut events = runtime.handle().subscribe();
    runtime.handle().continue_active_task().await.unwrap();
    let artifact = finish(&mut events, &out.join("phase-08-events.json")).await;
    phases.push(json!({"phase":8,"expected_retries":6,"checkpoint":artifact,"directions":runtime.handle().user_directions().await.unwrap()}));
    save(&out.join("phases.json"), &json!(phases));
    let tasks = runtime.handle().list_tasks().await.unwrap();
    save(
        &out.join("final-tasks.json"),
        &json!(
            tasks
                .into_iter()
                .map(|task| json!({"id":task.id,"status":format!("{:?}",task.status)}))
                .collect::<Vec<_>>()
        ),
    );
    runtime.shutdown().await.unwrap();
    println!("bounded nine-phase default-Simple operator trajectory ended");
}
