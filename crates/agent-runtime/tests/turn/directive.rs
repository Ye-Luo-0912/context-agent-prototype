//! Current directive identity through live continuation and a fresh runtime.
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use agent_contracts::{
    AgentResult, ArtifactLocator, ContextEngine, InputKind, MAX_TASK_ANCHOR_TEXT_CHARS,
    ModelCapabilities, ModelMessage, ModelOutput, ModelRequest, ModelRole, ModelTransport,
    RuntimeEvent, RuntimeEventEnvelope, RuntimeInputEnvelope,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{
    AuthorityRecoveryServices, CheckpointStore, ModuleHost, RuntimeInstance, RuntimeServices,
};
use agent_storage::FileOperationJournal;
use agent_workspace::Workspace;
use context_baselines::RollingSummaryEngine;

#[derive(Default)]
struct RecordingModel(Mutex<Vec<Vec<ModelMessage>>>);
#[async_trait::async_trait]
impl ModelTransport for RecordingModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            context_window: Some(32_000),
            max_output_tokens: 256,
            ..Default::default()
        }
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        self.0.lock().unwrap().push(request.messages);
        Ok(ModelOutput {
            content: "execution segment finished; task remains active".into(),
            tool_calls: Vec::new(),
            usage: Default::default(),
            response_state: None,
        })
    }
}

async fn instance(
    dir: Option<&Path>,
    model: Arc<RecordingModel>,
) -> (
    RuntimeInstance,
    Option<Arc<Workspace>>,
    Arc<RollingSummaryEngine>,
) {
    let context = Arc::new(RollingSummaryEngine::new());
    let workspace = match dir {
        Some(dir) => Some(Arc::new(Workspace::open(dir).await.unwrap())),
        None => None,
    };
    let mut services = if let Some(dir) = dir {
        RuntimeServices::try_new(
            CoreAuthorityConfig::default(),
            context.clone(),
            model,
            Arc::new(super::harness::TestToolDispatcher),
            Arc::new(PolicyApprovalGate::read_only()),
            None,
            AuthorityRecoveryServices::new(
                Arc::new(
                    FileOperationJournal::open(dir.join("runtime-operations.jsonl"))
                        .unwrap()
                        .0,
                ),
                None,
            ),
        )
        .unwrap()
    } else {
        RuntimeServices::new(
            CoreAuthorityConfig::default(),
            context.clone(),
            model,
            Arc::new(super::harness::TestToolDispatcher),
            Arc::new(PolicyApprovalGate::read_only()),
            None,
        )
    };
    if let Some(workspace) = &workspace {
        services = services.with_artifact_workspace(workspace.clone());
    }
    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let instance = RuntimeInstance::spawn(host, services);
    instance.start().await.unwrap();
    (instance, workspace, context)
}

async fn finish(
    events: &mut tokio::sync::broadcast::Receiver<RuntimeEventEnvelope>,
) -> Vec<RuntimeInputEnvelope> {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut inputs = Vec::new();
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::UserMessageAccepted { input } => inputs.push(input),
                RuntimeEvent::TurnCompleted => return inputs,
                RuntimeEvent::TurnCommitFailed { .. } => panic!("directive turn failed to commit"),
                _ => {}
            }
        }
    })
    .await
    .expect("turn must settle")
}

fn body() -> String {
    // Preserve both the non-ASCII tail and significant surrounding whitespace.
    format!(
        "  {}\n必须保留公共 API；尾部约束不可遗漏。\n  ",
        "a".repeat(2_100)
    )
}

fn assert_received(model: &RecordingModel, expected: &str, count: usize) {
    let requests = model.0.lock().unwrap();
    assert_eq!(requests.len(), count);
    for request in requests.iter() {
        assert!(
            request
                .iter()
                .any(|message| message.role == ModelRole::User && message.content == expected),
            "each request must carry the exact full directive, including its tail and whitespace"
        );
    }
}

async fn no_context_instance(dir: &Path, model: Arc<RecordingModel>) -> RuntimeInstance {
    no_context_instance_with_policy(dir, model, false).await
}

async fn no_context_instance_with_policy(
    dir: &Path,
    model: Arc<RecordingModel>,
    allow_edits: bool,
) -> RuntimeInstance {
    no_context_instance_and_workspace(dir, model, allow_edits)
        .await
        .0
}

async fn no_context_instance_and_workspace(
    dir: &Path,
    model: Arc<RecordingModel>,
    allow_edits: bool,
) -> (RuntimeInstance, Arc<Workspace>) {
    let workspace = Arc::new(Workspace::open(dir).await.unwrap());
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig::default(),
        Arc::new(super::harness::TestContextEngine),
        model,
        Arc::new(super::harness::TestToolDispatcher),
        Arc::new(if allow_edits {
            PolicyApprovalGate::permissive()
        } else {
            PolicyApprovalGate::read_only()
        }),
        None,
        AuthorityRecoveryServices::new(
            Arc::new(
                FileOperationJournal::open(dir.join("requirements-operations.jsonl"))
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
    (runtime, workspace)
}

#[tokio::test]
async fn tb157_current_instruction_has_one_user_copy_in_the_final_request() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(RecordingModel::default());
    let runtime = no_context_instance(dir.path(), model.clone()).await;
    let handle = runtime.handle();
    handle
        .set_focus("audit a release without changing its task identity".into())
        .await
        .unwrap();
    let mut events = handle.subscribe();
    let body = format!(
        "{}\nDo not modify existing test files; keep the public API compatible.\n",
        "inspect the next release step carefully; ".repeat(128)
    );
    handle.user_message(body.clone()).await.unwrap();
    finish(&mut events).await;
    let request = model.0.lock().unwrap().last().unwrap().clone();
    let copies = request
        .iter()
        .map(|m| m.content.matches(&body).count())
        .sum::<usize>();
    println!(
        "TB157_FOCUS_COPIES={}",
        serde_json::json!({"copies":copies,"directive_bytes":body.len(),"supplier_calls":0})
    );
    assert_eq!(
        copies, 1,
        "the complete current input must not be copied into Focus"
    );
    assert!(
        request
            .iter()
            .any(|m| m.role == ModelRole::User && m.content == body)
    );
    assert!(
        !request
            .iter()
            .any(|m| m.role == ModelRole::System && m.content.contains(&body))
    );
    assert!(request.iter().any(|m| m.content.contains("CURRENT FOCUS")));
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn tb158_replaced_implicit_task_goal_remains_history_after_cold_restore() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(RecordingModel::default());
    let runtime = no_context_instance_with_policy(dir.path(), model.clone(), true).await;
    let mut events = runtime.handle().subscribe();
    let original = "Keep retry two; preserve the existing audit log.";
    runtime
        .handle()
        .user_message(original.into())
        .await
        .unwrap();
    finish(&mut events).await;
    let view = runtime.handle().user_directions().await.unwrap().unwrap();
    let replacement = "Use retry four instead. Keep every other requirement only if listed here: preserve audit logging.";
    runtime
        .handle()
        .replace_user_directions(view.task_id, view.revision, replacement.into())
        .await
        .unwrap();
    finish(&mut events).await;
    let saved = runtime.checkpoint().await.unwrap();
    assert_eq!(
        saved.tasks.tasks[0].anchor.original_goal, original,
        "projection must not rewrite task authority"
    );
    runtime.shutdown().await.unwrap();
    let restored = no_context_instance_with_policy(dir.path(), model.clone(), true).await;
    restored.restore(saved).await.unwrap();
    let mut events = restored.handle().subscribe();
    restored.handle().continue_active_task().await.unwrap();
    finish(&mut events).await;
    let messages = model.0.lock().unwrap().last().unwrap().clone();
    assert!(
        messages
            .iter()
            .any(|m| m.role == ModelRole::User && m.content == replacement)
    );
    assert!(
        !messages
            .iter()
            .any(|m| m.role == ModelRole::System && m.content.contains(original))
    );
    let origin = messages
        .iter()
        .find(|m| m.content.contains(original))
        .expect("creation purpose is preserved as history");
    assert_eq!(origin.role, ModelRole::User);
    assert!(
        origin.content.contains("historical")
            && origin.content.contains("not current instructions")
    );
    restored.shutdown().await.unwrap();
}

#[tokio::test]
async fn tb156_explicit_edits_use_core_cas_and_survive_restore() {
    let model = Arc::new(RecordingModel::default());
    let dir = tempfile::tempdir().unwrap();
    let runtime = no_context_instance_with_policy(dir.path(), model.clone(), true).await;
    let handle = runtime.handle();
    handle.set_focus("neutral task goal".into()).await.unwrap();
    let mut events = handle.subscribe();
    for text in [
        "Preserve the old deployment layout.",
        "Use the public API.",
        "继续",
    ] {
        handle.user_message(text.into()).await.unwrap();
        finish(&mut events).await;
    }
    let before = handle.user_directions().await.unwrap().unwrap();
    assert!(before.complete);
    assert_eq!(before.prior.len(), 1);
    assert_eq!(
        before.current.as_ref().unwrap().preview,
        "Use the public API."
    );
    let retired = before.prior[0].input_id.unwrap();
    assert!(
        handle
            .forget_user_directions(
                before.task_id,
                before.revision,
                vec![before.current.as_ref().unwrap().input_id.unwrap()]
            )
            .await
            .is_err()
    );
    assert!(
        handle
            .forget_user_directions(
                agent_contracts::TaskId::new(),
                before.revision,
                vec![retired]
            )
            .await
            .is_err()
    );
    let revision = handle
        .forget_user_directions(before.task_id, before.revision, vec![retired])
        .await
        .unwrap();
    assert_eq!(revision, before.revision + 1);
    assert!(
        handle
            .replace_user_directions(before.task_id, before.revision, "stale replacement".into())
            .await
            .is_err()
    );
    let saved = runtime.checkpoint().await.unwrap();
    assert_eq!(saved.tasks.tasks[0].directive_history.prior.len(), 0);
    runtime.shutdown().await.unwrap();
    let runtime = no_context_instance_with_policy(dir.path(), model.clone(), true).await;
    runtime.restore(saved).await.unwrap();
    let handle = runtime.handle();
    let mut events = handle.subscribe();
    handle.continue_active_task().await.unwrap();
    finish(&mut events).await;
    {
        let requests = model.0.lock().unwrap();
        let last = requests.last().unwrap();
        assert!(
            last.iter()
                .any(|m| m.content.contains("Use the public API."))
        );
        assert!(
            !last
                .iter()
                .any(|m| m.content.contains("Preserve the old deployment layout."))
        );
    }
    handle
        .replace_user_directions(
            before.task_id,
            revision,
            "New complete requirement set.".into(),
        )
        .await
        .unwrap();
    finish(&mut events).await;
    let after = handle.user_directions().await.unwrap().unwrap();
    assert!(after.complete && after.prior.is_empty());
    assert_eq!(after.revision, revision + 1);
    assert_eq!(
        after.current.unwrap().preview,
        "New complete requirement set."
    );
    let last = model.0.lock().unwrap().last().unwrap().clone();
    assert!(
        !last
            .iter()
            .any(|m| m.content.contains("Use the public API."))
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn tb156_denied_edits_and_exhausted_revision_preserve_sources() {
    let model = Arc::new(RecordingModel::default());
    let dir = tempfile::tempdir().unwrap();
    let runtime = no_context_instance(dir.path(), model.clone()).await;
    let handle = runtime.handle();
    let mut events = handle.subscribe();
    for text in ["Preserve data.", "Keep the API compatible.", "继续"] {
        handle.user_message(text.into()).await.unwrap();
        finish(&mut events).await;
    }
    let before = handle.user_directions().await.unwrap().unwrap();
    for error in [
        handle
            .forget_user_directions(
                before.task_id,
                before.revision,
                vec![before.prior[0].input_id.unwrap()],
            )
            .await
            .unwrap_err(),
        handle
            .replace_user_directions(before.task_id, before.revision, "replace all".into())
            .await
            .unwrap_err(),
    ] {
        assert!(error.to_string().contains("denied by approval policy"));
    }
    assert_eq!(
        serde_json::to_value(handle.user_directions().await.unwrap()).unwrap(),
        serde_json::to_value(Some(&before)).unwrap()
    );
    assert_eq!(model.0.lock().unwrap().len(), 3);
    let mut saved = runtime.checkpoint().await.unwrap();
    saved.tasks.tasks[0].resume.directive_revision = u64::MAX;
    runtime.restore(saved).await.unwrap();
    assert!(
        handle
            .user_message("another input".into())
            .await
            .unwrap_err()
            .to_string()
            .contains("revision exhausted")
    );
    assert_eq!(
        handle.user_directions().await.unwrap().unwrap().prior.len(),
        1
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn tb156_missing_prior_source_blocks_input_without_mutation_and_replace_recovers() {
    let model = Arc::new(RecordingModel::default());
    let dir = tempfile::tempdir().unwrap();
    let (runtime, workspace) =
        no_context_instance_and_workspace(dir.path(), model.clone(), true).await;
    let handle = runtime.handle();
    let mut events = handle.subscribe();
    for text in [
        "Keep the original source requirement.",
        "Preserve the API surface.",
        "continue",
    ] {
        handle.user_message(text.into()).await.unwrap();
        finish(&mut events).await;
    }
    let before = handle.user_directions().await.unwrap().unwrap();
    let reference = before.prior[0].body_ref.as_ref().unwrap();
    let locator = ArtifactLocator::parse(reference).unwrap();
    let (_, file) = workspace
        .open_artifact_for_run(reference, locator.run_id())
        .await
        .unwrap();
    let path = file.display().to_path_buf();
    drop(file);
    tokio::fs::remove_file(path).await.unwrap();
    assert!(
        handle
            .user_message("Do the next step.".into())
            .await
            .unwrap_err()
            .to_string()
            .contains("cannot read retained input")
    );
    assert_eq!(
        serde_json::to_value(handle.user_directions().await.unwrap()).unwrap(),
        serde_json::to_value(Some(&before)).unwrap()
    );
    assert_eq!(model.0.lock().unwrap().len(), 3);
    handle
        .replace_user_directions(
            before.task_id,
            before.revision,
            "Replacement complete source.".into(),
        )
        .await
        .unwrap();
    finish(&mut events).await;
    assert_eq!(model.0.lock().unwrap().len(), 4);
    assert!(
        handle
            .user_directions()
            .await
            .unwrap()
            .unwrap()
            .prior
            .is_empty()
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn tb156_ordinary_requirements_survive_context_absence_and_cold_continue() {
    let model = Arc::new(RecordingModel::default());
    let directory = tempfile::tempdir().unwrap();
    let source = no_context_instance(directory.path(), model.clone()).await;
    let handle = source.handle();
    handle
        .set_focus("implement a bounded release workflow".into())
        .await
        .unwrap();
    let mut events = handle.subscribe();
    for text in [
        "Do not modify the existing test files.",
        "Keep the public API backward compatible.",
        "继续",
        "继续执行",
    ] {
        handle.user_message(text.into()).await.unwrap();
        finish(&mut events).await;
    }
    {
        let requests = model.0.lock().unwrap();
        let last = requests.last().unwrap();
        for required in [
            "Do not modify the existing test files.",
            "Keep the public API backward compatible.",
        ] {
            assert!(
                last.iter()
                    .any(|m| m.role == ModelRole::User && m.content.contains(required)),
                "lost requirement: {required}"
            );
            assert!(
                !last
                    .iter()
                    .any(|m| m.role == ModelRole::System && m.content.contains(required)),
                "user requirement became system policy"
            );
        }
    }
    let saved = source.checkpoint().await.unwrap();
    source.shutdown().await.unwrap();
    let restored = no_context_instance(directory.path(), model.clone()).await;
    restored.restore(saved).await.unwrap();
    let mut events = restored.handle().subscribe();
    restored.handle().continue_active_task().await.unwrap();
    finish(&mut events).await;
    let last = model.0.lock().unwrap().last().unwrap().clone();
    assert!(
        last.iter()
            .any(|m| m.content.contains("Do not modify the existing test files."))
    );
    assert!(last.iter().any(|m| {
        m.content
            .contains("Keep the public API backward compatible.")
    }));
    restored.shutdown().await.unwrap();
}

#[tokio::test]
async fn full_directive_survives_live_and_cold_continuation() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(RecordingModel::default());
    let (source, workspace, context) = instance(Some(dir.path()), model.clone()).await;
    let handle = source.handle();
    handle
        .set_focus("inspect implementation".into())
        .await
        .unwrap();
    let mut events = handle.subscribe();
    let body = body();
    handle.user_message(body.clone()).await.unwrap();
    let first_inputs = finish(&mut events).await;
    let original = first_inputs
        .iter()
        .find(|input| input.kind == InputKind::Dialogue)
        .unwrap();
    let before = source.checkpoint().await.unwrap();
    let task = before
        .tasks
        .tasks
        .iter()
        .find(|task| Some(task.id) == before.current_task_id)
        .unwrap();
    assert!(task.turn_intent.chars().count() <= MAX_TASK_ANCHOR_TEXT_CHARS);
    assert!(
        task.current_directive
            .as_ref()
            .unwrap()
            .inline_body
            .is_none()
    );
    assert_eq!(
        task.current_directive.as_ref().unwrap().input.body_ref,
        original.body_ref
    );
    let basis = (
        task.id,
        task.resume.directive_revision,
        task.anchor.verification_revision,
    );
    handle.continue_active_task().await.unwrap();
    let inputs = finish(&mut events).await;
    assert_received(&model, &body, 2);
    for input in inputs
        .iter()
        .filter(|input| input.kind == InputKind::TaskContinuation)
    {
        assert!(input.input_id.is_none());
        assert_eq!(input.causal_parent, original.input_id);
        assert_eq!(input.body_ref, original.body_ref);
        assert_eq!(input.bytes, body.len() as u64);
    }
    assert!(!inputs.iter().any(|input| input.kind == InputKind::Dialogue));
    // Continuation did not re-ingest another user message into Rolling.
    let context_data = context.checkpoint().await.unwrap();
    assert_eq!(
        context_data["tasks"][basis.0.to_string()]["records"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|record| record["content"] == body)
            .count(),
        1
    );
    assert!(
        context_data["records"]
            .as_array()
            .unwrap()
            .iter()
            .all(|record| record["content"] != body),
        "the original directive belongs to its Task"
    );
    let checkpoint = source.checkpoint().await.unwrap();
    let store = CheckpointStore::new(dir.path().join("retained-checkpoints"));
    let stored = store
        .write_atomic(&serde_json::to_vec(&checkpoint).unwrap())
        .await
        .unwrap();
    let decoded = agent_runtime::decode_checkpoint_file(
        &dir.path()
            .join("retained-checkpoints")
            .join(stored.artifact),
    )
    .unwrap();
    source.shutdown().await.unwrap();
    drop(workspace);
    drop(context);
    let (fresh, _, _) = instance(Some(dir.path()), model.clone()).await;
    fresh.restore(decoded).await.unwrap();
    let mut events = fresh.handle().subscribe();
    fresh.handle().continue_active_task().await.unwrap();
    let inputs = finish(&mut events).await;
    assert_received(&model, &body, 3);
    assert!(
        inputs
            .iter()
            .any(|input| input.body_ref == original.body_ref
                && input.kind == InputKind::TaskContinuation)
    );
    let after = fresh.checkpoint().await.unwrap();
    let task = after
        .tasks
        .tasks
        .iter()
        .find(|task| task.id == basis.0)
        .unwrap();
    assert_eq!(
        (
            task.id,
            task.resume.directive_revision,
            task.anchor.verification_revision
        ),
        basis
    );
    fresh.shutdown().await.unwrap();
}

#[tokio::test]
async fn full_directive_without_artifact_workspace_uses_bounded_inline_body() {
    let model = Arc::new(RecordingModel::default());
    let (instance, _, _) = instance(None, model.clone()).await;
    let mut events = instance.handle().subscribe();
    let body = body();
    instance.handle().user_message(body.clone()).await.unwrap();
    finish(&mut events).await;
    let checkpoint = instance.checkpoint().await.unwrap();
    let directive = checkpoint.tasks.tasks[0]
        .current_directive
        .as_ref()
        .unwrap();
    assert_eq!(directive.inline_body.as_deref(), Some(body.as_str()));
    assert!(directive.input.body_ref.is_none());
    instance.handle().continue_active_task().await.unwrap();
    finish(&mut events).await;
    assert_received(&model, &body, 2);
    instance.shutdown().await.unwrap();
}

#[tokio::test]
async fn missing_directive_artifact_refuses_continuation_without_using_preview() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(RecordingModel::default());
    let (instance, workspace, _) = instance(Some(dir.path()), model.clone()).await;
    let mut events = instance.handle().subscribe();
    instance.handle().user_message(body()).await.unwrap();
    finish(&mut events).await;
    let before = instance.checkpoint().await.unwrap();
    let directive = before.tasks.tasks[0].current_directive.as_ref().unwrap();
    let reference = directive.input.body_ref.as_deref().unwrap();
    let locator = ArtifactLocator::parse(reference).unwrap();
    let (_, file) = workspace
        .unwrap()
        .open_artifact_for_run(reference, locator.run_id())
        .await
        .unwrap();
    let path = file.display().to_path_buf();
    drop(file);
    tokio::fs::remove_file(path).await.unwrap();
    let error = instance.handle().continue_active_task().await.unwrap_err();
    assert!(error.to_string().contains("cannot read retained input"));
    assert_eq!(model.0.lock().unwrap().len(), 1);
    let after = instance.checkpoint().await.unwrap();
    assert_eq!(
        after.tasks.tasks[0].resume.directive_revision,
        before.tasks.tasks[0].resume.directive_revision
    );
    while let Ok(envelope) = events.try_recv() {
        assert!(!matches!(
            envelope.event,
            RuntimeEvent::TaskContinuationStarted { .. }
        ));
    }
    instance.shutdown().await.unwrap();
}

#[tokio::test]
async fn legacy_directive_at_the_old_preview_cap_requires_resubmission() {
    let model = Arc::new(RecordingModel::default());
    let (instance, _, _) = instance(None, model.clone()).await;
    let mut events = instance.handle().subscribe();
    instance.handle().user_message(body()).await.unwrap();
    finish(&mut events).await;
    let mut checkpoint = instance.checkpoint().await.unwrap();
    checkpoint.tasks.tasks[0].current_directive = None;
    instance.restore(checkpoint.clone()).await.unwrap();
    assert!(
        instance
            .handle()
            .continue_active_task()
            .await
            .unwrap_err()
            .to_string()
            .contains("legacy task directive may be truncated")
    );
    assert_eq!(model.0.lock().unwrap().len(), 1);
    checkpoint.tasks.tasks[0].turn_intent = "complete legacy instruction".into();
    instance.restore(checkpoint).await.unwrap();
    instance.handle().continue_active_task().await.unwrap();
    finish(&mut events).await;
    assert_eq!(model.0.lock().unwrap().len(), 2);
    instance.shutdown().await.unwrap();
}
