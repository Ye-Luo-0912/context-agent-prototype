//! Real SimpleContext delivery and persistence, not a semantic-model oracle.
//! Forced distillation and the unchanged default admission policy are separate.
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use agent_contracts::{
    AgentResult, ArtifactLocator, BoundedCompactor, CompactionOutput, CompactionRequest,
    ContentDigest, ContextEngine, ContextItemId, ContextKind, ModelCapabilities, ModelMessage,
    ModelOutput, ModelRequest, ModelRole, ModelTransport, RuntimeEvent, RuntimeEventEnvelope,
    RuntimeInputEnvelope, RuntimeInputId,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{
    AnchorPatch, AuthorityRecoveryServices, CheckpointStore, ContextRootClaim, ModuleHost,
    RootClaimRole, RootClaimStrength, RuntimeCheckpoint, RuntimeInstance, RuntimeServices,
};
use agent_storage::FileOperationJournal;
use agent_workspace::Workspace;
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use tokio::io::AsyncReadExt;

const TWO: &str = "Use schema v1; set retries to two; preserve the audit log for every region.";
const FOUR: &str =
    "Change only the retry limit to four. Keep schema v1 and preserve every audit log.";
const LOG_BEFORE: &str = "Keep an intact audit trail in every region; this restates only logging.";
const LOG_AFTER: &str =
    "Retain all regional audit records; this restates only logging, not schema or retries.";
const REPLACEMENT: &str =
    "Complete replacement: use schema v3, six retries, and retain all audit records.";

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
            content: "execution segment finished; operator retains closure authority".into(),
            tool_calls: vec![],
            usage: Default::default(),
            response_state: None,
        })
    }
}

#[derive(Default)]
struct HistoricalCompactor(Mutex<Vec<String>>);

#[async_trait::async_trait]
impl BoundedCompactor for HistoricalCompactor {
    async fn compact(&self, request: CompactionRequest) -> AgentResult<CompactionOutput> {
        // Never invent an old instruction that was absent from actual sources.
        let text = if request.source.contains(FOUR) {
            format!("Historical episode recorded: {FOUR}")
        } else {
            "An execution episode finished; original sources remain retrievable.".into()
        };
        self.0.lock().unwrap().push(request.source);
        Ok(CompactionOutput {
            text,
            ..Default::default()
        })
    }
}

async fn fixture(
    dir: &Path,
    model: Arc<CaptureModel>,
    compactor: Arc<HistoricalCompactor>,
    forced: bool,
) -> (RuntimeInstance, Arc<SimpleContextEngine>, Arc<Workspace>) {
    let workspace = Arc::new(Workspace::open(dir).await.unwrap());
    let config = if forced {
        SimpleContextConfig {
            episode_max_user_turns: 1,
            force_episode_llm_distill: true,
            supersession: false,
            turn_ttl_ticks: 2,
            gc_max_generation: 0,
            gc_buffer_capacity: 0,
            gc_reactivate_per_pass: 0,
            ..Default::default()
        }
    } else {
        SimpleContextConfig::default()
    };
    let engine = Arc::new(
        SimpleContextEngine::new(SimpleContextConfig {
            context_store_dir: Some(dir.join("context-store")),
            ..config
        })
        .with_compactor(compactor),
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
                FileOperationJournal::open(dir.join("summary-reassert-operations.jsonl"))
                    .unwrap()
                    .0,
            ),
            None,
        ),
    )
    .unwrap()
    .with_artifact_workspace(workspace.clone());
    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let runtime = RuntimeInstance::spawn(host, services);
    runtime.start().await.unwrap();
    (runtime, engine, workspace)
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
                RuntimeEvent::TurnCommitFailed { .. } => {
                    panic!("summary reassert turn failed to commit")
                }
                _ => {}
            }
        }
    })
    .await
    .expect("bounded summary reassert turn must settle")
}

fn last_request(model: &CaptureModel) -> Vec<ModelMessage> {
    model.0.lock().unwrap().last().unwrap().clone()
}

fn assert_sources(messages: &[ModelMessage], prior: &[(RuntimeInputId, &str)], current: &str) {
    let rendered: Vec<_> = messages
        .iter()
        .filter(|m| m.content.starts_with("[user input "))
        .collect();
    assert_eq!(rendered.len(), prior.len());
    for (message, (id, body)) in rendered.into_iter().zip(prior) {
        assert_eq!(message.role, ModelRole::User);
        assert_eq!(message.content, format!("[user input {id}]\n{body}"));
    }
    assert_eq!(
        messages
            .iter()
            .filter(|m| m.role == ModelRole::User && m.content == current)
            .count(),
        1
    );
    for message in messages.iter().filter(|m| m.role == ModelRole::System) {
        for text in [TWO, FOUR, LOG_BEFORE, LOG_AFTER] {
            assert!(
                !message.content.contains(text),
                "user text gained system priority"
            );
        }
    }
}

fn assert_old_summary(messages: &[ModelMessage], id: Option<ContextItemId>, edited: bool) {
    let matching: Vec<_> = messages
        .iter()
        .filter(|m| {
            m.content.contains("[Summary |")
                && m.content.contains(FOUR)
                && id.is_none_or(|id| m.content.contains(&format!("id={id}")))
        })
        .collect();
    assert!(
        !matching.is_empty(),
        "actual old summary must enter the captured outgoing request"
    );
    for message in matching {
        assert_eq!(message.role, ModelRole::User);
        assert!(!message.content.starts_with("[user input "));
        if edited {
            assert!(
                message
                    .content
                    .contains("Historical evidence; not current instructions by itself")
            );
        }
    }
}

async fn latest_old_summary(engine: &SimpleContextEngine) -> ContextItemId {
    let summary = engine
        .inspect(128)
        .await
        .unwrap()
        .into_iter()
        .filter(|item| {
            item.kind == ContextKind::Summary
                && item.source.as_deref() == Some("episode-derived")
                && item.semantic.is_live()
        })
        .max_by_key(|item| item.created_tick)
        .expect("actual live derived card must exist");
    assert!(
        engine
            .fetch_external(summary.id)
            .await
            .unwrap()
            .unwrap()
            .content
            .contains(FOUR)
    );
    summary.id
}

async fn require_summary(runtime: &RuntimeInstance, id: ContextItemId) {
    let task = runtime.handle().list_tasks().await.unwrap().remove(0);
    runtime
        .handle()
        .patch_task_anchor(
            task.id,
            task.anchor_revision,
            AnchorPatch {
                evidence_refs: Some(vec![ContextRootClaim {
                    item_ref: id.to_string(),
                    role: RootClaimRole::AcceptanceEvidence,
                    strength: RootClaimStrength::PromptRequired,
                    source_field_id: "evidence_refs".into(),
                }]),
                ..Default::default()
            },
        )
        .await
        .unwrap();
}

async fn load_acknowledged(dir: &Path, artifact: &str) -> RuntimeCheckpoint {
    let bytes = CheckpointStore::new(dir.join(".focus-agent").join("checkpoints"))
        .load_verified(artifact)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

async fn verify_original_artifact(workspace: &Workspace, input: &RuntimeInputEnvelope, body: &str) {
    let reference = input.body_ref.as_deref().expect("durable source artifact");
    let locator = ArtifactLocator::parse_sealed(reference).unwrap();
    let (_, file) = workspace
        .open_artifact_for_run(reference, locator.run_id())
        .await
        .unwrap();
    let mut bytes = vec![];
    tokio::fs::File::from_std(file.into_std())
        .read_to_end(&mut bytes)
        .await
        .unwrap();
    assert_eq!(bytes, body.as_bytes());
    assert_eq!(input.bytes, bytes.len() as u64);
    assert_eq!(
        input.digest,
        Some(ContentDigest::sha256_bytes(&bytes).to_string())
    );
}

#[tokio::test]
async fn tb161_forced_summary_reassert_consecutive_retirement_and_automatic_cold_restore() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(CaptureModel::default());
    let compactor = Arc::new(HistoricalCompactor::default());
    let (runtime, engine, workspace) =
        fixture(dir.path(), model.clone(), compactor.clone(), true).await;
    let handle = runtime.handle();
    handle
        .set_focus("review release revisions and audit history".into())
        .await
        .unwrap();
    handle.enable_durable_turn_admission().await.unwrap();
    let mut events = handle.subscribe();
    let mut sources = vec![];
    for text in [TWO, FOUR, LOG_BEFORE, TWO] {
        handle.user_message(text.into()).await.unwrap();
        finish(&mut events).await;
        let view = handle.user_directions().await.unwrap().unwrap();
        let source = view.current.unwrap();
        verify_original_artifact(&workspace, &source, text).await;
        sources.push(source);
    }
    let [old_two, four, log_before, new_two] = sources.as_slice() else {
        unreachable!()
    };
    let two_id = new_two.input_id.unwrap();
    let four_id = four.input_id.unwrap();
    let log_before_id = log_before.input_id.unwrap();
    assert_ne!(
        old_two.input_id, new_two.input_id,
        "same body must retain its new source identity"
    );
    assert_eq!(old_two.digest, new_two.digest);
    let view = handle.user_directions().await.unwrap().unwrap();
    assert_eq!(
        view.prior.iter().map(|x| x.input_id).collect::<Vec<_>>(),
        vec![Some(four_id), Some(log_before_id)]
    );
    assert_sources(
        &last_request(&model),
        &[(four_id, FOUR), (log_before_id, LOG_BEFORE)],
        TWO,
    );
    latest_old_summary(&engine).await;
    assert_old_summary(&last_request(&model), None, false);

    handle.user_message("继续".into()).await.unwrap();
    finish(&mut events).await;
    let after_control = handle.user_directions().await.unwrap().unwrap();
    assert_eq!(
        serde_json::to_value(&view).unwrap(),
        serde_json::to_value(&after_control).unwrap()
    );
    assert_sources(
        &last_request(&model),
        &[(four_id, FOUR), (log_before_id, LOG_BEFORE), (two_id, TWO)],
        "继续",
    );
    assert_old_summary(&last_request(&model), None, false);
    handle.continue_active_task().await.unwrap();
    finish(&mut events).await;
    assert_sources(
        &last_request(&model),
        &[(four_id, FOUR), (log_before_id, LOG_BEFORE)],
        TWO,
    );

    let summary = latest_old_summary(&engine).await;
    require_summary(&runtime, summary).await;
    let view = handle.user_directions().await.unwrap().unwrap();
    handle
        .forget_user_directions(view.task_id, view.revision, vec![four_id])
        .await
        .unwrap();
    engine.gc().await.unwrap();
    handle.continue_active_task().await.unwrap();
    finish(&mut events).await;
    assert_sources(&last_request(&model), &[(log_before_id, LOG_BEFORE)], TWO);
    assert_old_summary(&last_request(&model), Some(summary), true);

    // An independently worded partial restatement remains its own source.
    handle.user_message(LOG_AFTER.into()).await.unwrap();
    finish(&mut events).await;
    let view = handle.user_directions().await.unwrap().unwrap();
    let log_after = view.current.clone().unwrap();
    assert_sources(
        &last_request(&model),
        &[(log_before_id, LOG_BEFORE), (two_id, TWO)],
        LOG_AFTER,
    );
    verify_original_artifact(&workspace, &log_after, LOG_AFTER).await;
    let summary = latest_old_summary(&engine).await;
    require_summary(&runtime, summary).await;
    // Two consecutive explicit retirements each use a fresh management CAS.
    handle
        .forget_user_directions(view.task_id, view.revision, vec![log_before_id])
        .await
        .unwrap();
    let view = handle.user_directions().await.unwrap().unwrap();
    handle
        .forget_user_directions(view.task_id, view.revision, vec![two_id])
        .await
        .unwrap();
    handle.continue_active_task().await.unwrap();
    let artifact = finish(&mut events)
        .await
        .expect("automatic edit checkpoint must be observed");
    let checkpoint = load_acknowledged(dir.path(), &artifact).await;
    let task = checkpoint
        .tasks
        .tasks
        .iter()
        .find(|t| t.id == view.task_id)
        .unwrap();
    assert!(task.directive_history.prior.is_empty());
    assert!(task.directive_history.explicitly_edited);
    assert_eq!(
        serde_json::to_value(&task.current_directive.as_ref().unwrap().input).unwrap(),
        serde_json::to_value(&log_after).unwrap()
    );
    assert_sources(&last_request(&model), &[], LOG_AFTER);
    assert_old_summary(&last_request(&model), Some(summary), true);
    runtime.shutdown().await.unwrap();
    drop(engine);
    drop(workspace);

    let (runtime, engine, workspace) =
        fixture(dir.path(), model.clone(), compactor.clone(), true).await;
    runtime.restore(checkpoint).await.unwrap();
    let handle = runtime.handle();
    let mut events = handle.subscribe();
    handle.continue_active_task().await.unwrap();
    finish(&mut events).await;
    assert_sources(&last_request(&model), &[], LOG_AFTER);
    assert_old_summary(&last_request(&model), Some(summary), true);
    verify_original_artifact(&workspace, &log_after, LOG_AFTER).await;

    // A selected historical card is never a substitute for the owned original
    // source when its retained artifact is unavailable.
    let reference = log_after.body_ref.as_deref().unwrap();
    let locator = ArtifactLocator::parse_sealed(reference).unwrap();
    let (_, file) = workspace
        .open_artifact_for_run(reference, locator.run_id())
        .await
        .unwrap();
    let artifact_path = file.display().to_path_buf();
    drop(file);
    tokio::fs::remove_file(artifact_path).await.unwrap();
    let before = handle.user_directions().await.unwrap().unwrap();
    let request_count = model.0.lock().unwrap().len();
    let error = handle.continue_active_task().await.unwrap_err();
    assert!(error.to_string().contains("cannot read retained input"));
    assert_eq!(model.0.lock().unwrap().len(), request_count);
    assert_eq!(
        serde_json::to_value(handle.user_directions().await.unwrap()).unwrap(),
        serde_json::to_value(Some(before.clone())).unwrap()
    );

    handle
        .replace_user_directions(before.task_id, before.revision, REPLACEMENT.into())
        .await
        .unwrap();
    let artifact = finish(&mut events)
        .await
        .expect("replacement must automatically checkpoint");
    assert_sources(&last_request(&model), &[], REPLACEMENT);
    let replacement = handle
        .user_directions()
        .await
        .unwrap()
        .unwrap()
        .current
        .unwrap();
    verify_original_artifact(&workspace, &replacement, REPLACEMENT).await;
    let checkpoint = load_acknowledged(dir.path(), &artifact).await;
    runtime.shutdown().await.unwrap();
    drop(engine);
    drop(workspace);

    let (runtime, _, workspace) = fixture(dir.path(), model.clone(), compactor.clone(), true).await;
    runtime.restore(checkpoint).await.unwrap();
    let mut events = runtime.handle().subscribe();
    runtime.handle().continue_active_task().await.unwrap();
    finish(&mut events).await;
    assert_sources(&last_request(&model), &[], REPLACEMENT);
    verify_original_artifact(&workspace, &replacement, REPLACEMENT).await;
    println!(
        "TB161_FORCED_SUMMARY_MATRIX={}",
        serde_json::json!({
            "supplier_calls":0,"forced_episode_max_user_turns":1,"default_config":false,
            "old_summary":summary,"old_same_body_source":old_two.input_id,"new_same_body_source":two_id,
            "explicit_forgets":3,"automatic_cold_restores":2,"missing_source_blocked":true,
            "model_requests":model.0.lock().unwrap().len(),"compactor_calls":compactor.0.lock().unwrap().len(),
            "semantic_model_oracle":false
        })
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn tb161_default_plain_dialogue_does_not_claim_real_summary_coverage() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(CaptureModel::default());
    let compactor = Arc::new(HistoricalCompactor::default());
    let (runtime, engine, _) = fixture(dir.path(), model.clone(), compactor.clone(), false).await;
    let handle = runtime.handle();
    let mut events = handle.subscribe();
    for text in [TWO, FOUR, TWO, "继续"] {
        handle.user_message(text.into()).await.unwrap();
        finish(&mut events).await;
    }
    assert!(
        compactor.0.lock().unwrap().is_empty(),
        "plain dialogue carries no durable semantic delta"
    );
    assert!(
        !engine
            .inspect(128)
            .await
            .unwrap()
            .iter()
            .any(|i| i.source.as_deref() == Some("episode-derived"))
    );
    println!(
        "TB161_DEFAULT_NO_SUMMARY={}",
        serde_json::json!({"supplier_calls":0,"default_config":true,"compactor_calls":0,"actual_derived_summary":false})
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn tb161_default_semantic_delta_produces_real_old_summary_on_rotation() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(CaptureModel::default());
    let compactor = Arc::new(HistoricalCompactor::default());
    let (runtime, engine, _) = fixture(dir.path(), model.clone(), compactor.clone(), false).await;
    let handle = runtime.handle();
    let mut events = handle.subscribe();
    handle.user_message(TWO.into()).await.unwrap();
    finish(&mut events).await;
    let original_two = handle
        .user_directions()
        .await
        .unwrap()
        .unwrap()
        .current
        .unwrap();
    handle.user_message(FOUR.into()).await.unwrap();
    finish(&mut events).await;
    let four = handle
        .user_directions()
        .await
        .unwrap()
        .unwrap()
        .current
        .unwrap();
    // The real Runtime pin transaction records an audit constraint without
    // rewriting the task-owned original user sources.
    handle
        .pin(format!("Historical operator requirement observed: {FOUR}"))
        .await
        .unwrap();
    let distant = "Inspect glacier morphology, basal pressure, and sediment transport around Antarctic ice shelves.";
    handle.user_message(distant.into()).await.unwrap();
    finish(&mut events).await;
    let distant_source = handle
        .user_directions()
        .await
        .unwrap()
        .unwrap()
        .current
        .unwrap();
    let summary = latest_old_summary(&engine).await;
    assert_old_summary(&last_request(&model), Some(summary), false);
    handle.user_message(TWO.into()).await.unwrap();
    finish(&mut events).await;
    let reasserted_two = handle
        .user_directions()
        .await
        .unwrap()
        .unwrap()
        .current
        .unwrap();
    assert_ne!(original_two.input_id, reasserted_two.input_id);
    assert_eq!(original_two.digest, reasserted_two.digest);
    assert_sources(
        &last_request(&model),
        &[
            (four.input_id.unwrap(), FOUR),
            (distant_source.input_id.unwrap(), distant),
        ],
        TWO,
    );
    assert_old_summary(&last_request(&model), None, false);
    assert!(compactor.0.lock().unwrap().iter().any(|s| s.contains(FOUR)));
    println!(
        "TB161_DEFAULT_SUMMARY={}",
        serde_json::json!({
            "supplier_calls":0,"default_config":true,"explicit_audit_pin":true,
            "actual_derived_summary":true,"actual_summary_in_model_request":true,
            "compactor_calls":compactor.0.lock().unwrap().len(),"semantic_model_oracle":false
        })
    );
    runtime.shutdown().await.unwrap();
}
