//! Boundary admission: a control-only chat must not consume another retained
//! requirement slot, replace its original source, or reset repair identity.
use agent_contracts::{
    AgentResult, ArtifactLocator, InputKind, InputLifecycle, ModelCapabilities, ModelMessage,
    ModelOutput, ModelRequest, ModelRole, ModelTransport, RuntimeEvent, RuntimeEventEnvelope,
    RuntimeInputEnvelope, USER_INPUT_MAX_BYTES,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{ModuleHost, RuntimeCheckpoint, RuntimeInstance, RuntimeServices};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Default)]
struct LastModel(Mutex<(usize, Vec<ModelMessage>)>);
#[async_trait::async_trait]
impl ModelTransport for LastModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            context_window: Some(2_000_000),
            max_output_tokens: 128,
            ..Default::default()
        }
    }
    async fn complete(&self, r: ModelRequest) -> AgentResult<ModelOutput> {
        let mut capture = self.0.lock().unwrap();
        capture.0 += 1;
        capture.1 = r.messages;
        Ok(ModelOutput {
            content: "segment complete; task stays active".into(),
            tool_calls: vec![],
            usage: Default::default(),
            response_state: None,
        })
    }
}
async fn fixture() -> (RuntimeInstance, Arc<LastModel>) {
    let (runtime, model, _) = fixture_with_workspace(None).await;
    (runtime, model)
}
async fn fixture_with_workspace(
    dir: Option<&Path>,
) -> (
    RuntimeInstance,
    Arc<LastModel>,
    Option<Arc<agent_workspace::Workspace>>,
) {
    let model = Arc::new(LastModel::default());
    let mut services = RuntimeServices::new(
        CoreAuthorityConfig {
            context_budget_tokens: 2_000_000,
            ..Default::default()
        },
        Arc::new(super::harness::TestContextEngine),
        model.clone(),
        Arc::new(super::harness::TestToolDispatcher),
        Arc::new(PolicyApprovalGate::permissive()),
        None,
    );
    let workspace = match dir {
        Some(dir) => Some(Arc::new(
            agent_workspace::Workspace::open(dir).await.unwrap(),
        )),
        None => None,
    };
    if let Some(workspace) = &workspace {
        services = services.with_artifact_workspace(workspace.clone());
    }
    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let runtime = RuntimeInstance::spawn(host, services);
    runtime.start().await.unwrap();
    runtime
        .handle()
        .set_focus("preserve operator rules at the retention boundary".into())
        .await
        .unwrap();
    (runtime, model, workspace)
}
async fn finish(
    events: &mut tokio::sync::broadcast::Receiver<RuntimeEventEnvelope>,
) -> Vec<RuntimeInputEnvelope> {
    tokio::time::timeout(Duration::from_secs(15), async {
        let mut inputs = Vec::new();
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::UserMessageAccepted { input } => inputs.push(input),
                RuntimeEvent::TurnCompleted => return inputs,
                RuntimeEvent::TurnCommitFailed { .. } => panic!("capacity turn failed to commit"),
                _ => {}
            }
        }
    })
    .await
    .expect("turn must settle")
}
async fn send(
    runtime: &RuntimeInstance,
    events: &mut tokio::sync::broadcast::Receiver<RuntimeEventEnvelope>,
    body: &str,
) -> Vec<RuntimeInputEnvelope> {
    runtime.handle().user_message(body.into()).await.unwrap();
    finish(events).await
}
fn state(snapshot: &RuntimeCheckpoint) -> &agent_runtime::TaskRecordSnapshot {
    snapshot
        .tasks
        .tasks
        .iter()
        .find(|t| Some(t.id) == snapshot.current_task_id)
        .unwrap()
}
fn source_set(snapshot: &RuntimeCheckpoint) -> serde_json::Value {
    let task = state(snapshot);
    serde_json::json!({"current":task.current_directive,"history":task.directive_history,
        "execution_revision":task.resume.directive_revision,"completion_repair":task.resume.completion_repair})
}
fn assert_visible(model: &LastModel, bodies: &[String], turn: &str) {
    let capture = model.0.lock().unwrap();
    let messages = &capture.1;
    assert!(
        messages
            .iter()
            .any(|m| m.role == ModelRole::User && m.content == turn)
    );
    for body in bodies {
        let matches: Vec<_> = messages
            .iter()
            .filter(|m| m.content.ends_with(body))
            .collect();
        assert_eq!(matches.len(), 1, "each original source must appear once");
        assert_eq!(
            matches[0].role,
            ModelRole::User,
            "retention does not promote source authority"
        );
    }
}

#[tokio::test]
async fn over_capacity_steering_is_rejected_without_fencing_the_task() {
    use agent_contracts::RuntimeInputId;
    use agent_platform_protocol::{InputDelivery, WorkInputAction, WorkInputRequest};

    let (runtime, model) = fixture().await;
    let handle = runtime.handle();
    let mut events = handle.subscribe();
    for i in 0..33 {
        send(&runtime, &mut events, &format!("Retain requirement {i}.")).await;
    }
    let before = runtime.checkpoint().await.unwrap();
    let task = state(&before);
    let initial_calls = model.0.lock().unwrap().0;
    let receipt = handle
        .work_input(WorkInputRequest {
            task_id: task.id,
            input_id: RuntimeInputId::new(),
            action: WorkInputAction::Deliver {
                instruction: "Add another distinct requirement.".into(),
                interrupt: true,
                expected_revision: Some(task.resume.directive_revision),
                expected_turn: None,
            },
        })
        .await
        .unwrap();
    assert_eq!(receipt.state, InputDelivery::Rejected);
    assert_eq!(model.0.lock().unwrap().0, initial_calls);
    assert_eq!(
        source_set(&runtime.checkpoint().await.unwrap()),
        source_set(&before)
    );

    // A short continue can still be delivered through the same inbox.
    let continued = handle
        .work_input(WorkInputRequest {
            task_id: task.id,
            input_id: RuntimeInputId::new(),
            action: WorkInputAction::Deliver {
                instruction: "continue".into(),
                interrupt: false,
                expected_revision: Some(task.resume.directive_revision),
                expected_turn: None,
            },
        })
        .await
        .unwrap();
    assert_eq!(continued.state, InputDelivery::Queued);
    finish(&mut events).await;
    assert_eq!(model.0.lock().unwrap().0, initial_calls + 1);
    assert_eq!(
        source_set(&runtime.checkpoint().await.unwrap()),
        source_set(&before)
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn tb159_full_source_count_accepts_control_dialogue_without_changing_source_identity() {
    let (runtime, model) = fixture().await;
    let handle = runtime.handle();
    let mut events = handle.subscribe();
    let bodies: Vec<_> = (0..33)
        .map(|i| format!("Rule {i}: preserve unique operator requirement {i:02}."))
        .collect();
    for body in &bodies {
        send(&runtime, &mut events, body).await;
    }
    let before = runtime.checkpoint().await.unwrap();
    assert_eq!(state(&before).directive_history.prior.len(), 32);
    let source_before = source_set(&before);
    let incoming = "  继续执行！  ";
    let admission = handle.user_message(incoming.into()).await;
    assert!(
        admission.is_ok(),
        "a pure control dialogue must not exhaust a new requirement slot: {admission:?}"
    );
    let accepted = finish(&mut events).await;
    assert!(
        accepted
            .iter()
            .any(|input| input.kind == InputKind::Dialogue
                && input.lifecycle == InputLifecycle::Applied
                && input.preview == incoming
                && input.bytes == incoming.len() as u64)
    );
    assert_visible(&model, &bodies, incoming);
    let after = runtime.checkpoint().await.unwrap();
    assert_eq!(source_set(&after), source_before);
    handle.continue_active_task().await.unwrap();
    finish(&mut events).await;
    assert_visible(&model, &bodies, bodies.last().unwrap());
    assert_eq!(
        source_set(&runtime.checkpoint().await.unwrap()),
        source_before
    );
    let count = model.0.lock().unwrap().0;
    let rejected = handle
        .user_message("A genuinely new thirty-fourth requirement.".into())
        .await;
    assert!(rejected.is_err());
    assert_eq!(model.0.lock().unwrap().0, count);
    assert_eq!(
        source_set(&runtime.checkpoint().await.unwrap()),
        source_before
    );

    // Reassertions displace the old identical source, not an unrelated rule.
    send(&runtime, &mut events, &bodies[5]).await;
    let reasserted = runtime.checkpoint().await.unwrap();
    assert_eq!(state(&reasserted).directive_history.prior.len(), 32);
    assert_eq!(
        state(&reasserted)
            .current_directive
            .as_ref()
            .unwrap()
            .input
            .preview,
        bodies[5]
    );
    let view = handle.user_directions().await.unwrap().unwrap();
    handle
        .forget_user_directions(
            view.task_id,
            view.revision,
            vec![view.prior[0].input_id.unwrap()],
        )
        .await
        .unwrap();
    send(
        &runtime,
        &mut events,
        "An explicitly admitted replacement slot.",
    )
    .await;
    let view = handle.user_directions().await.unwrap().unwrap();
    handle
        .replace_user_directions(view.task_id, view.revision, "continue".into())
        .await
        .unwrap();
    finish(&mut events).await;
    let after = handle.user_directions().await.unwrap().unwrap();
    assert!(after.prior.is_empty());
    assert_eq!(
        after.current.unwrap().preview,
        "continue",
        "explicit replacement is not a control-only optimization"
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn tb159_exact_byte_bound_accepts_control_dialogue_and_keeps_all_original_bytes() {
    let (runtime, model) = fixture().await;
    let handle = runtime.handle();
    let mut events = handle.subscribe();
    let bodies: Vec<_> = (0..4)
        .map(|i| {
            format!(
                "{i}{}",
                char::from(b'a' + i)
                    .to_string()
                    .repeat(USER_INPUT_MAX_BYTES - 1)
            )
        })
        .collect();
    for body in &bodies {
        send(&runtime, &mut events, body).await;
    }
    let before = runtime.checkpoint().await.unwrap();
    let task = state(&before);
    assert_eq!(
        task.directive_history
            .prior
            .iter()
            .map(|s| s.input.bytes)
            .sum::<u64>()
            + task.current_directive.as_ref().unwrap().input.bytes,
        1_048_576
    );
    let before_set = source_set(&before);
    let admitted = handle.user_message("continue".into()).await;
    assert!(
        admitted.is_ok(),
        "a control-only request adds no retained policy bytes: {admitted:?}"
    );
    finish(&mut events).await;
    assert_visible(&model, &bodies, "continue");
    assert_eq!(source_set(&runtime.checkpoint().await.unwrap()), before_set);
    let calls = model.0.lock().unwrap().0;
    assert!(
        handle
            .user_message("An additional policy byte is new information.".into())
            .await
            .is_err()
    );
    assert_eq!(model.0.lock().unwrap().0, calls);
    send(&runtime, &mut events, &bodies[1]).await;
    let view = handle.user_directions().await.unwrap().unwrap();
    handle
        .replace_user_directions(
            view.task_id,
            view.revision,
            "A complete new policy with bounded source storage.".into(),
        )
        .await
        .unwrap();
    finish(&mut events).await;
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
async fn tb159_control_dialogue_preserves_completion_repair_and_legacy_none_remains_conservative() {
    let (runtime, model) = fixture().await;
    let handle = runtime.handle();
    let mut events = handle.subscribe();
    send(
        &runtime,
        &mut events,
        "Preserve API v1 while repairing the current task.",
    )
    .await;
    let mut saved = runtime.checkpoint().await.unwrap();
    saved.tasks.tasks[0].resume.completion_repair=Some(serde_json::from_value(serde_json::json!({
        "basis_anchor_revision":null,"basis_verification_revision":null,"basis_directive_revision":null,"basis_workspace_revision":null,
        "plan":{"schema":"completion-repair.v2","steps":[]},"text":"a prior typed repair remains pending",
        "refused_at_ms":1,"refusal_count":1})).unwrap());
    runtime.restore(saved).await.unwrap();
    let before = source_set(&runtime.checkpoint().await.unwrap());
    send(&runtime, &mut events, "continue").await;
    assert_eq!(source_set(&runtime.checkpoint().await.unwrap()), before);
    let mut legacy = runtime.checkpoint().await.unwrap();
    legacy.tasks.tasks[0].current_directive = None;
    legacy.tasks.tasks[0].directive_history.complete = false;
    runtime.restore(legacy).await.unwrap();
    send(&runtime, &mut events, "continue").await;
    let view = handle.user_directions().await.unwrap().unwrap();
    assert_eq!(view.current.unwrap().preview, "continue");
    assert!(!view.complete);
    assert!(model.0.lock().unwrap().0 >= 3);
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn tb159_control_dialogue_keeps_original_audit_artifact_and_refuses_missing_current_source() {
    use tokio::io::AsyncReadExt;
    let dir = tempfile::tempdir().unwrap();
    let temp_root = dir.path().canonicalize().unwrap();
    let (runtime, model, workspace) = fixture_with_workspace(Some(dir.path())).await;
    let workspace = workspace.unwrap();
    let handle = runtime.handle();
    let mut events = handle.subscribe();
    send(
        &runtime,
        &mut events,
        "Keep a complete original operator requirement.",
    )
    .await;
    let before = runtime.checkpoint().await.unwrap();
    let original = state(&before)
        .current_directive
        .as_ref()
        .unwrap()
        .input
        .clone();
    let raw = "  go on.  ";
    let accepted = send(&runtime, &mut events, raw).await;
    let event = accepted
        .iter()
        .find(|input| input.kind == InputKind::Dialogue && input.preview == raw)
        .unwrap();
    assert_ne!(event.input_id, original.input_id);
    assert!(event.body_ref.is_some() && event.digest.is_some());
    let reference = event.body_ref.as_ref().unwrap();
    let locator = ArtifactLocator::parse(reference).unwrap();
    let (_, file) = workspace
        .open_artifact_for_run(reference, locator.run_id())
        .await
        .unwrap();
    let mut bytes = Vec::new();
    file.into_tokio().read_to_end(&mut bytes).await.unwrap();
    assert_eq!(bytes, raw.as_bytes());
    assert_eq!(
        source_set(&runtime.checkpoint().await.unwrap()),
        source_set(&before)
    );
    let reference = original.body_ref.as_ref().unwrap();
    let locator = ArtifactLocator::parse(reference).unwrap();
    let (_, file) = workspace
        .open_artifact_for_run(reference, locator.run_id())
        .await
        .unwrap();
    let path = file.display().canonicalize().unwrap();
    drop(file);
    assert!(path.starts_with(&temp_root));
    tokio::fs::remove_file(path).await.unwrap();
    let calls = model.0.lock().unwrap().0;
    let error = handle.user_message("继续".into()).await.unwrap_err();
    assert!(error.to_string().contains("cannot read retained input"));
    assert_eq!(model.0.lock().unwrap().0, calls);
    assert_eq!(
        source_set(&runtime.checkpoint().await.unwrap()),
        source_set(&before)
    );
    // Explicit replacement still creates a real source even when its body
    // is a control word. Its sealed artifact cannot be bypassed by a later
    // ordinary continuation merely because the preview spells "continue".
    let view = handle.user_directions().await.unwrap().unwrap();
    handle
        .replace_user_directions(view.task_id, view.revision, "continue".into())
        .await
        .unwrap();
    finish(&mut events).await;
    let control = runtime.checkpoint().await.unwrap();
    let reference = state(&control)
        .current_directive
        .as_ref()
        .unwrap()
        .input
        .body_ref
        .as_ref()
        .unwrap();
    let locator = ArtifactLocator::parse(reference).unwrap();
    let (_, file) = workspace
        .open_artifact_for_run(reference, locator.run_id())
        .await
        .unwrap();
    let path = file.display().canonicalize().unwrap();
    drop(file);
    assert!(path.starts_with(&temp_root));
    tokio::fs::remove_file(path).await.unwrap();
    let calls = model.0.lock().unwrap().0;
    assert!(
        handle
            .user_message("go on".into())
            .await
            .unwrap_err()
            .to_string()
            .contains("cannot read retained input")
    );
    assert_eq!(model.0.lock().unwrap().0, calls);
    assert_eq!(
        source_set(&runtime.checkpoint().await.unwrap()),
        source_set(&control)
    );
    runtime.shutdown().await.unwrap();
}
