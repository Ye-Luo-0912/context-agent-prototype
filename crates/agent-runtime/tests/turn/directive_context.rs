//! Source retirement with the real Context engine. Retained evidence remains
//! retrievable, but does not become an active user direction after an edit.
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use agent_contracts::{
    AgentResult, BoundedCompactor, CompactionOutput, CompactionRequest, ContextEngine, ContextKind,
    ModelCapabilities, ModelMessage, ModelOutput, ModelRequest, ModelRole, ModelTransport,
    RuntimeEvent, RuntimeEventEnvelope,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{
    AnchorPatch, AuthorityRecoveryServices, CheckpointStore, ContextRootClaim, ModuleHost,
    RootClaimRole, RootClaimStrength, RuntimeCheckpoint, RuntimeInstance, RuntimeServices,
};
use agent_storage::FileOperationJournal;
use agent_workspace::Workspace;
use context_simple::{SimpleContextConfig, SimpleContextEngine};

const COMPOUND: &str =
    "Use schema v1; set retries to two; preserve the audit log for every region.";
const LOCAL_AMENDMENT: &str =
    "Only north retries change to four. All other regions retain two retries.";
const LOG_REASSERTION: &str =
    "Keep the audit trail intact everywhere. This repeats only logging, not schema or retries.";

#[derive(Default)]
struct CaptureModel(Mutex<Vec<Vec<ModelMessage>>>);

#[async_trait::async_trait]
impl ModelTransport for CaptureModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            context_window: Some(32_000),
            max_output_tokens: 128,
            ..Default::default()
        }
    }

    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        self.0.lock().unwrap().push(request.messages);
        Ok(ModelOutput {
            content: "execution segment finished; the operator retains closure authority".into(),
            tool_calls: Vec::new(),
            usage: Default::default(),
            response_state: None,
        })
    }
}

/// Copies an old requirement only when the actual compactor input contains
/// it. This makes stale derived evidence reproducible without a provider.
struct HistoricalCompactor;

#[async_trait::async_trait]
impl BoundedCompactor for HistoricalCompactor {
    async fn compact(&self, request: CompactionRequest) -> AgentResult<CompactionOutput> {
        Ok(CompactionOutput {
            text: if request.source.contains(COMPOUND) {
                format!("Release history recorded: {COMPOUND}")
            } else {
                "An execution episode finished; original sources remain retrievable.".into()
            },
            ..Default::default()
        })
    }
}

async fn fixture(
    dir: &Path,
    model: Arc<CaptureModel>,
) -> (RuntimeInstance, Arc<SimpleContextEngine>) {
    let workspace = Arc::new(Workspace::open(dir).await.unwrap());
    let engine = Arc::new(
        SimpleContextEngine::new(SimpleContextConfig {
            context_store_dir: Some(dir.join("context-store")),
            episode_max_user_turns: 1,
            force_episode_llm_distill: true,
            supersession: false,
            turn_ttl_ticks: 2,
            gc_max_generation: 0,
            gc_buffer_capacity: 0,
            gc_reactivate_per_pass: 0,
            ..Default::default()
        })
        .with_compactor(Arc::new(HistoricalCompactor)),
    );
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig::default(),
        engine.clone(),
        model,
        Arc::new(super::harness::TestToolDispatcher),
        Arc::new(PolicyApprovalGate::permissive()),
        None,
        AuthorityRecoveryServices::new(
            Arc::new(
                FileOperationJournal::open(dir.join("directive-context-operations.jsonl"))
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
    (runtime, engine)
}

async fn finish(
    events: &mut tokio::sync::broadcast::Receiver<RuntimeEventEnvelope>,
) -> Option<String> {
    tokio::time::timeout(Duration::from_secs(15), async {
        let mut durable = None;
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::CheckpointDurable { artifact, .. } => durable = Some(artifact),
                RuntimeEvent::TurnCompleted => return durable,
                RuntimeEvent::TurnCommitFailed { .. } => panic!("edited turn failed to commit"),
                _ => {}
            }
        }
    })
    .await
    .expect("bounded edit turn must settle")
}

fn last_request(model: &CaptureModel) -> Vec<ModelMessage> {
    model.0.lock().unwrap().last().unwrap().clone()
}

fn assert_active_sources(messages: &[ModelMessage], expected: &[&str], current: &str) {
    let retained: Vec<_> = messages
        .iter()
        .filter(|message| message.content.starts_with("[user input "))
        .collect();
    assert_eq!(retained.len(), expected.len());
    for (source, expected) in retained.into_iter().zip(expected) {
        assert_eq!(source.role, ModelRole::User);
        assert_eq!(source.content.split_once('\n').unwrap().1, *expected);
    }
    assert!(
        messages
            .iter()
            .any(|message| { message.role == ModelRole::User && message.content == current })
    );
}

fn assert_retired_evidence_is_historical(messages: &[ModelMessage]) {
    let historical: Vec<_> = messages
        .iter()
        .filter(|message| message.content.contains(COMPOUND))
        .collect();
    assert!(
        !historical.is_empty(),
        "the required audit source remains visible"
    );
    for message in historical {
        assert_eq!(
            message.role,
            ModelRole::User,
            "old source gained system priority"
        );
        assert!(!message.content.starts_with("[user input "));
        let labels = message.content.to_ascii_lowercase();
        assert!(
            labels.contains("historical")
                && (labels.contains("not current instructions")
                    || labels.contains("not current requirements")
                    || labels.contains("not active instructions")
                    || labels.contains("not active requirements")),
            "retired source must be identified as historical evidence, not current instructions: {}",
            message.content
        );
    }
}

async fn load_acknowledged(dir: &Path, artifact: &str) -> RuntimeCheckpoint {
    let bytes = CheckpointStore::new(dir.join(".focus-agent").join("checkpoints"))
        .load_verified(artifact)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn tb158_implicit_origin_does_not_repeat_or_promote_current_user_text() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(CaptureModel::default());
    let (runtime, _) = fixture(dir.path(), model.clone()).await;
    let handle = runtime.handle();
    let mut events = handle.subscribe();
    handle.user_message(COMPOUND.into()).await.unwrap();
    finish(&mut events).await;
    let messages = last_request(&model);
    assert_eq!(
        messages
            .iter()
            .map(|message| message.content.matches(COMPOUND).count())
            .sum::<usize>(),
        1,
        "the initial task origin and current input must share one actual user source"
    );
    assert!(messages.iter().all(|message| {
        message.role != ModelRole::System || !message.content.contains(COMPOUND)
    }));
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn tb158_replacement_keeps_required_context_as_history_not_active_directions() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(CaptureModel::default());
    let (runtime, engine) = fixture(dir.path(), model.clone()).await;
    let handle = runtime.handle();
    handle
        .set_focus("review release audit records".into())
        .await
        .unwrap();
    let mut events = handle.subscribe();
    handle.user_message(COMPOUND.into()).await.unwrap();
    finish(&mut events).await;
    let original = engine
        .inspect(32)
        .await
        .unwrap()
        .into_iter()
        .find(|item| item.kind == ContextKind::UserMessage)
        .unwrap();
    let task = handle.list_tasks().await.unwrap().remove(0);
    handle
        .patch_task_anchor(
            task.id,
            task.anchor_revision,
            AnchorPatch {
                evidence_refs: Some(vec![ContextRootClaim {
                    item_ref: original.id.to_string(),
                    role: RootClaimRole::AcceptanceEvidence,
                    strength: RootClaimStrength::PromptRequired,
                    source_field_id: "evidence_refs".into(),
                }]),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    // A new substantive review input follows the host boundary patch.
    // Pure continuation must not bypass its still-live checkpoint debt.
    handle
        .user_message(
            "Retain the current requirements while preparing the next audit review stage.".into(),
        )
        .await
        .unwrap();
    finish(&mut events).await;
    let before = handle.user_directions().await.unwrap().unwrap();
    let replacement = "Complete replacement: use schema v3 and six retries; retain audit logs.";
    handle
        .replace_user_directions(before.task_id, before.revision, replacement.into())
        .await
        .unwrap();
    finish(&mut events).await;
    let messages = last_request(&model);
    assert_active_sources(&messages, &[], replacement);
    assert_retired_evidence_is_historical(&messages);
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn tb158_retired_compound_source_stays_history_through_gc_direct_continue_and_cold_restore() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(CaptureModel::default());
    let (runtime, engine) = fixture(dir.path(), model.clone()).await;
    let handle = runtime.handle();
    handle
        .set_focus("review release revisions and their audit history".into())
        .await
        .unwrap();
    let mut events = handle.subscribe();
    handle.user_message(COMPOUND.into()).await.unwrap();
    finish(&mut events).await;
    let original_item = engine
        .inspect(32)
        .await
        .unwrap()
        .into_iter()
        .find(|item| item.kind == ContextKind::UserMessage)
        .expect("the real engine ingested the original source")
        .id;
    let task = handle.list_tasks().await.unwrap().remove(0);
    handle
        .patch_task_anchor(
            task.id,
            task.anchor_revision,
            AnchorPatch {
                evidence_refs: Some(vec![ContextRootClaim {
                    item_ref: original_item.to_string(),
                    role: RootClaimRole::AcceptanceEvidence,
                    strength: RootClaimStrength::PromptRequired,
                    source_field_id: "evidence_refs".into(),
                }]),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    for text in [LOCAL_AMENDMENT, LOG_REASSERTION, "继续"] {
        handle.user_message(text.into()).await.unwrap();
        finish(&mut events).await;
    }
    let summary = engine
        .inspect(64)
        .await
        .unwrap()
        .into_iter()
        .filter(|item| {
            item.kind == ContextKind::Summary && item.source.as_deref() == Some("episode-derived")
        })
        .max_by_key(|item| item.created_tick)
        .expect("the fixture must exercise actual derived summaries");
    let summary_body = engine.fetch_external(summary.id).await.unwrap().unwrap();
    assert!(
        summary_body.content.contains(COMPOUND),
        "the derived summary must actually contain the later-retired source"
    );
    let task = handle.list_tasks().await.unwrap().remove(0);
    handle
        .patch_task_anchor(
            task.id,
            task.anchor_revision,
            AnchorPatch {
                evidence_refs: Some(
                    [original_item, summary.id]
                        .into_iter()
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
    let before = handle.user_directions().await.unwrap().unwrap();
    let retired = before
        .prior
        .iter()
        .find(|input| input.preview == COMPOUND)
        .unwrap()
        .input_id
        .unwrap();
    handle
        .forget_user_directions(before.task_id, before.revision, vec![retired])
        .await
        .unwrap();
    engine.gc().await.unwrap();

    // No runtime.checkpoint() between the edit and continuation: production
    // checkpoint debt must persist the edited source set by itself.
    handle.continue_active_task().await.unwrap();
    let artifact = finish(&mut events)
        .await
        .expect("edited source set must be durably acknowledged");
    let checkpoint = load_acknowledged(dir.path(), &artifact).await;
    let task = checkpoint
        .tasks
        .tasks
        .iter()
        .find(|task| task.id == before.task_id)
        .unwrap();
    assert!(
        !task
            .directive_history
            .prior
            .iter()
            .any(|source| source.input.input_id == Some(retired))
    );
    let messages = last_request(&model);
    assert_active_sources(&messages, &[LOCAL_AMENDMENT], LOG_REASSERTION);
    assert!(
        messages.iter().any(|message| {
            message.content.contains(&summary_body.content)
                && message.content.contains(&format!("id={}", summary.id))
        }),
        "the actual derived body must be present as required historical evidence"
    );
    assert_retired_evidence_is_historical(&messages);
    runtime.shutdown().await.unwrap();
    drop(engine);

    let (fresh, engine) = fixture(dir.path(), model.clone()).await;
    fresh.restore(checkpoint).await.unwrap();
    let handle = fresh.handle();
    let mut events = handle.subscribe();
    handle.continue_active_task().await.unwrap();
    finish(&mut events).await;
    let messages = last_request(&model);
    assert_active_sources(&messages, &[LOCAL_AMENDMENT], LOG_REASSERTION);
    assert_retired_evidence_is_historical(&messages);
    let current = handle.user_directions().await.unwrap().unwrap();
    let replacement =
        "Complete replacement: use schema v3, six retries everywhere, and retain audit logs.";
    handle
        .replace_user_directions(current.task_id, current.revision, replacement.into())
        .await
        .unwrap();
    let replacement_artifact = finish(&mut events)
        .await
        .expect("replacement source set must be durably acknowledged");
    engine.gc().await.unwrap();
    handle.continue_active_task().await.unwrap();
    let artifact = finish(&mut events).await;
    let messages = last_request(&model);
    assert_active_sources(&messages, &[], replacement);
    assert_retired_evidence_is_historical(&messages);
    assert!(!messages.iter().any(|message| {
        message.content.starts_with("[user input ")
            && (message.content.contains(LOCAL_AMENDMENT)
                || message.content.contains(LOG_REASSERTION))
    }));
    let replacement_checkpoint = load_acknowledged(dir.path(), &replacement_artifact).await;
    fresh.shutdown().await.unwrap();
    drop(engine);
    let (restored_replacement, _) = fixture(dir.path(), model.clone()).await;
    restored_replacement
        .restore(replacement_checkpoint)
        .await
        .unwrap();
    let handle = restored_replacement.handle();
    let mut events = handle.subscribe();
    handle.continue_active_task().await.unwrap();
    finish(&mut events).await;
    let messages = last_request(&model);
    assert_active_sources(&messages, &[], replacement);
    assert_retired_evidence_is_historical(&messages);
    println!(
        "TB158_CONTEXT_EDIT_RESULT={}",
        serde_json::json!({
            "supplier_calls":0,"cold_restores":2,"explicit_gc_passes":2,
            "required_history_item":original_item,"retired_user_input":retired,
            "continued_without_manual_checkpoint":true,"last_continue_checkpoint":artifact,
            "captured_model_requests":model.0.lock().unwrap().len()
        })
    );
    restored_replacement.shutdown().await.unwrap();
}
