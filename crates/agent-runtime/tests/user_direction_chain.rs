//! Bounded source retention across long cold-restore chains. The model is
//! scripted: this proves source delivery and read confinement, not semantics.
use agent_contracts::{
    AgentResult, ContentDigest, InputLifecycle, ModelCapabilities, ModelMessage, ModelOutput,
    ModelRequest, ModelRole, ModelTransport, RunId, RuntimeEvent, RuntimeEventEnvelope,
    RuntimeInputEnvelope, RuntimeInputId, TaskId, ToolDispatcher, ToolExecutionRequest,
    ToolOutcome, ToolSpec,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{
    AuthorityRecoveryServices, ModuleHost, RuntimeInstance, RuntimeServices, TaskDirective,
    TaskStatus,
};
use agent_storage::FileOperationJournal;
use agent_workspace::Workspace;
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

#[derive(Default)]
struct LastRequest(Mutex<Vec<ModelMessage>>);
#[async_trait::async_trait]
impl ModelTransport for LastRequest {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            context_window: Some(65_536),
            max_output_tokens: 128,
            ..Default::default()
        }
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        *self.0.lock().unwrap() = request.messages;
        if self
            .0
            .lock()
            .unwrap()
            .iter()
            .any(|m| m.role == ModelRole::User && m.content == "interrupted user request")
        {
            return Err(agent_contracts::AgentError::Internal(
                "test interruption".into(),
            ));
        }
        Ok(ModelOutput {
            content: "segment finished; task remains active".into(),
            tool_calls: vec![],
            usage: Default::default(),
            response_state: None,
        })
    }
}
struct NoTools;
#[async_trait::async_trait]
impl ToolDispatcher for NoTools {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![]
    }
    async fn execute(&self, _request: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
        panic!("no tool call expected")
    }
}
async fn fixture(dir: &Path, model: Arc<LastRequest>) -> (RuntimeInstance, Arc<Workspace>) {
    fixture_history(dir, model, false).await
}

async fn fixture_history(
    dir: &Path,
    model: Arc<LastRequest>,
    replies: bool,
) -> (RuntimeInstance, Arc<Workspace>) {
    let workspace = Arc::new(Workspace::open(dir).await.unwrap());
    let context = Arc::new(SimpleContextEngine::new(SimpleContextConfig {
        context_store_dir: Some(dir.join("context-store")),
        ..Default::default()
    }));
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig::default(),
        context,
        model,
        Arc::new(NoTools),
        Arc::new(PolicyApprovalGate::permissive()),
        None,
        AuthorityRecoveryServices::new(
            Arc::new(
                FileOperationJournal::open(dir.join("authority-operations.jsonl"))
                    .unwrap()
                    .0,
            ),
            None,
        ),
    )
    .unwrap()
    .with_artifact_workspace(workspace.clone())
    .with_committed_reply_history(replies);
    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let runtime = RuntimeInstance::spawn(host, services);
    runtime.start().await.unwrap();
    (runtime, workspace)
}
async fn finish(events: &mut tokio::sync::broadcast::Receiver<RuntimeEventEnvelope>) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::TurnCompleted => return,
                RuntimeEvent::TurnCommitFailed { .. } => panic!("source-chain turn failed"),
                _ => {}
            }
        }
    })
    .await
    .expect("turn must settle");
}
fn verify(model: &LastRequest, sources: &[String], ids: &[RuntimeInputId]) {
    let request = model.0.lock().unwrap();
    let retained: Vec<_> = request
        .iter()
        .filter(|m| m.role == ModelRole::User && m.content.starts_with("[user input "))
        .collect();
    assert_eq!(retained.len(), sources.len() - 1);
    for (n, row) in retained.iter().enumerate() {
        assert_eq!(
            row.content,
            format!("[user input {}]\n{}", ids[n], sources[n])
        );
    }
    assert!(
        request
            .iter()
            .any(|m| m.role == ModelRole::User && m.content == *sources.last().unwrap())
    );
    for body in sources {
        assert!(
            !request
                .iter()
                .any(|m| m.role == ModelRole::System && m.content.contains(body))
        );
    }
}

#[tokio::test]
async fn failed_request_and_control_only_continue_do_not_acquire_a_committed_reply() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(LastRequest::default());
    let (runtime, ws) = fixture_history(dir.path(), model.clone(), true).await;
    runtime
        .handle()
        .set_focus("A separate issue".into())
        .await
        .unwrap();
    let mut events = runtime.handle().subscribe();
    runtime
        .handle()
        .user_message("interrupted user request".into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::TurnFailed { .. } => break,
                RuntimeEvent::TurnCompleted => panic!("the interrupted turn cannot commit"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    let snap = runtime.checkpoint().await.unwrap();
    let current = snap.tasks.tasks[0].current_directive.as_ref().unwrap();
    let input_id = current.input.input_id.unwrap();
    assert!(current.committed_reply.is_none());
    assert!(
        serde_json::to_value(current)
            .unwrap()
            .get("committed_reply")
            .is_none()
    );
    runtime.shutdown().await.unwrap();
    drop(ws);
    let (fresh, _ws) = fixture_history(dir.path(), model.clone(), true).await;
    fresh.restore(snap).await.unwrap();
    let mut events = fresh.handle().subscribe();
    for msg in ["继续", "What is left?"] {
        fresh.handle().user_message(msg.into()).await.unwrap();
        finish(&mut events).await;
        let q = model.0.lock().unwrap();
        assert!(q.iter().any(|m| m.role == ModelRole::User
            && m.content == format!("[user input {input_id}]\ninterrupted user request")));
    }
    fresh.shutdown().await.unwrap();
}

#[tokio::test]
async fn committed_reply_is_bound_to_the_original_input_across_restore_and_reassertion() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(LastRequest::default());
    let (runtime, ws) = fixture_history(dir.path(), model.clone(), true).await;
    runtime
        .handle()
        .set_focus("Long review".into())
        .await
        .unwrap();
    let mut events = runtime.handle().subscribe();
    let old = "Answer the initial question. Preserve invoice IDs throughout.";
    runtime.handle().user_message(old.into()).await.unwrap();
    finish(&mut events).await;
    let checkpoint = runtime.checkpoint().await.unwrap();
    let task = &checkpoint.tasks.tasks[0];
    let directive = task.current_directive.as_ref().unwrap();
    assert!(directive.committed_reply.is_some());
    assert_ne!(task.status, TaskStatus::Completed);
    let raw = serde_json::to_value(&checkpoint).unwrap();
    for key in ["task_id", "turn_id", "input_id", "input_digest"] {
        let mut mismatched = raw.clone();
        let field =
            &mut mismatched["tasks"]["tasks"][0]["current_directive"]["committed_reply"][key];
        assert!(field.is_string());
        *field = if key == "input_digest" {
            serde_json::json!(ContentDigest::sha256_bytes(b"changed"))
        } else {
            serde_json::json!(TaskId::new())
        };
        let invalid: agent_runtime::RuntimeCheckpoint = serde_json::from_value(mismatched).unwrap();
        assert!(invalid.validate().is_err(), "{key}");
    }
    let old_id = directive.input.input_id.unwrap();
    runtime.shutdown().await.unwrap();
    drop(ws);
    let (next, _ws) = fixture_history(dir.path(), model.clone(), true).await;
    next.restore(checkpoint).await.unwrap();
    let mut events = next.handle().subscribe();
    let current = "Now verify the totals.";
    next.handle().user_message(current.into()).await.unwrap();
    finish(&mut events).await;
    {
        let q = model.0.lock().unwrap();
        assert!(q.iter().any(|m| m.role == ModelRole::User
            && m.content == format!("[user input {old_id}]\n{old}\n[assistant replied]")));
        assert!(
            q.iter()
                .any(|m| m.role == ModelRole::User && m.content == current)
        );
        assert!(
            !q.iter()
                .any(|m| m.role == ModelRole::System && m.content.contains("assistant replied"))
        );
    }
    next.handle().user_message(old.into()).await.unwrap();
    finish(&mut events).await;
    {
        let q = model.0.lock().unwrap();
        assert!(
            q.iter()
                .any(|m| m.role == ModelRole::User && m.content == old)
        );
        assert!(
            !q.iter()
                .any(|m| m.content.contains(&format!("[user input {old_id}")))
        );
    }
    let now = next.handle().user_directions().await.unwrap().unwrap();
    assert_ne!(now.current.unwrap().input_id, Some(old_id));
    next.shutdown().await.unwrap();
}

#[tokio::test]
async fn tb159_full_source_set_survives_eighty_additional_cold_continuations() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(LastRequest::default());
    let (mut runtime, mut workspace) = fixture(dir.path(), model.clone()).await;
    runtime
        .handle()
        .set_focus("preserve release requirements across cold restores".into())
        .await
        .unwrap();
    let mut events = runtime.handle().subscribe();
    let mut sources = Vec::new();
    let mut ids = Vec::new();
    let mut producer_runs = std::collections::HashSet::new();
    let mut restores = 0usize;
    let mut largest_named_degradation = 0usize;
    for n in 0..33 {
        producer_runs.insert(runtime.handle().status_snapshot().await.unwrap().run_id);
        let body = format!("Requirement {n:02}: preserve release invariant marker_{n:02}.");
        runtime.handle().user_message(body.clone()).await.unwrap();
        finish(&mut events).await;
        sources.push(body);
        let view = runtime.handle().user_directions().await.unwrap().unwrap();
        ids.push(view.current.unwrap().input_id.unwrap());
        verify(&model, &sources, &ids);
        let saved = runtime.checkpoint().await.unwrap();
        runtime.shutdown().await.unwrap();
        drop(workspace);
        (runtime, workspace) = fixture(dir.path(), model.clone()).await;
        runtime.restore(saved).await.unwrap();
        restores += 1;
        events = runtime.handle().subscribe();
    }
    assert_eq!(producer_runs.len(), 33);
    let basis = runtime.handle().user_directions().await.unwrap().unwrap();
    let basis_json = serde_json::to_value(&basis).unwrap();
    for _ in 0..80 {
        let saved = runtime.checkpoint().await.unwrap();
        runtime.shutdown().await.unwrap();
        drop(workspace);
        (runtime, workspace) = fixture(dir.path(), model.clone()).await;
        runtime.restore(saved).await.unwrap();
        restores += 1;
        events = runtime.handle().subscribe();
        runtime.handle().continue_active_task().await.unwrap();
        finish(&mut events).await;
        verify(&model, &sources, &ids);
        let status = runtime.handle().status_snapshot().await.unwrap();
        largest_named_degradation =
            largest_named_degradation.max(status.restore_evidence_degraded.len());
        assert_eq!(status.restore_evidence_omitted_runs, 0);
        assert_eq!(
            serde_json::to_value(runtime.handle().user_directions().await.unwrap().unwrap())
                .unwrap(),
            basis_json
        );
    }
    let status = runtime.handle().status_snapshot().await.unwrap();
    assert_eq!(
        largest_named_degradation, 2,
        "33 source runs plus a source-free predecessor exceed only the 32 tool-lineage slots"
    );
    let first = &basis.prior[0];
    workspace
        .open_artifact_for_run(first.body_ref.as_ref().unwrap(), status.run_id)
        .await
        .expect("oldest still-referenced run stays protected");
    let unknown_run = RunId::new();
    let unknown = workspace
        .write_artifact(
            unknown_run,
            "unrelated",
            "txt",
            b"not authorized by restoration",
        )
        .await
        .unwrap();
    workspace
        .open_artifact_for_run(&unknown, unknown_run)
        .await
        .expect("the negative witness itself exists and is sealed");
    let error = workspace
        .open_artifact_for_run(&unknown, status.run_id)
        .await
        .err()
        .expect("an unrelated run must not become readable");
    assert!(
        error.to_string().contains("does not belong to run"),
        "deny by run authority, not a missing file: {error}"
    );
    let denied = basis
        .prior
        .iter()
        .chain(basis.current.iter())
        .find(|source| {
            source.body_ref.as_ref().is_some_and(|reference| {
                let run = agent_contracts::ArtifactLocator::parse_sealed(reference)
                    .unwrap()
                    .run_id()
                    .to_string();
                status.restore_evidence_degraded.contains(&run)
            })
        })
        .expect("named degradation must refer to a retained source run");
    let reference = denied.body_ref.as_ref().unwrap();
    let source_run = agent_contracts::ArtifactLocator::parse_sealed(reference)
        .unwrap()
        .run_id();
    workspace
        .open_artifact_for_run(reference, source_run)
        .await
        .expect("Runtime's exact source witness remains present");
    let error = workspace
        .open_artifact_for_run(reference, status.run_id)
        .await
        .err()
        .expect("the tool lineage limit still applies");
    assert!(error.to_string().contains("does not belong to run"));
    println!(
        "TB159_SOURCE_CHAIN={}",
        serde_json::json!({"retained_prior":32,"current":1,"source_runs":producer_runs.len(),"cold_restores":restores,"extra_cold_continuations":80,"named_lineage_degradation_max":largest_named_degradation,"source_enumeration_omitted":status.restore_evidence_omitted_runs,"unknown_run_denied":true,"supplier_calls":0})
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn tb159_restore_reports_omitted_unique_runs_and_rejected_restore_keeps_the_fact() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(LastRequest::default());
    let (runtime, workspace) = fixture(dir.path(), model.clone()).await;
    let mut events = runtime.handle().subscribe();
    runtime
        .handle()
        .user_message("Retain the real current input.".into())
        .await
        .unwrap();
    finish(&mut events).await;
    let mut checkpoint = runtime.checkpoint().await.unwrap();
    let template = checkpoint.tasks.tasks[0].clone();
    for n in 1..70 {
        let id = TaskId::new();
        let body = format!("Suspended task source {n}");
        let producer = RunId::new();
        let reference = workspace
            .write_artifact(producer, "user-input", "txt", body.as_bytes())
            .await
            .unwrap();
        let input = RuntimeInputEnvelope::user_dialogue(
            body.clone(),
            Some(RuntimeInputId::new()),
            Some(id),
            None,
            Some(reference),
            Some(ContentDigest::sha256_bytes(body.as_bytes()).to_string()),
        )
        .with_lifecycle(InputLifecycle::Applied);
        let mut task = template.clone();
        task.id = id;
        task.status = TaskStatus::Suspended;
        task.resume = Default::default();
        task.directive_history = Default::default();
        task.turn_intent = body.clone();
        task.current_directive = Some(TaskDirective {
            committed_reply: None,
            input,
            inline_body: None,
        });
        checkpoint.tasks.tasks.push(task);
    }
    checkpoint.validate().unwrap();
    runtime.shutdown().await.unwrap();
    drop(workspace);
    let (fresh, _workspace) = fixture(dir.path(), model).await;
    let mut events = fresh.handle().subscribe();
    fresh.restore(checkpoint).await.unwrap();
    let before = fresh.handle().status_snapshot().await.unwrap();
    assert_eq!(before.restore_evidence_degraded.len(), 32);
    assert_eq!(before.restore_evidence_omitted_runs, 6);
    let mut found = false;
    while let Ok(row) = events.try_recv() {
        if let RuntimeEvent::RestoreEvidenceDegraded {
            unadmitted_runs,
            omitted_runs,
        } = row.event
        {
            assert_eq!(unadmitted_runs.len(), 32);
            assert_eq!(omitted_runs, Some(6));
            found = true;
        }
    }
    assert!(
        found,
        "the extra omission count must be a typed event as well as queryable state"
    );
    let mut invalid = fresh.checkpoint().await.unwrap();
    invalid.authority = None;
    assert!(fresh.restore(invalid).await.is_err());
    let after = fresh.handle().status_snapshot().await.unwrap();
    assert_eq!(
        after.restore_evidence_degraded,
        before.restore_evidence_degraded
    );
    assert_eq!(after.restore_evidence_omitted_runs, 6);
    println!(
        "TB159_LINEAGE_OVERFLOW={}",
        serde_json::json!({"typed_unique_runs":70,"admission_candidates":64,"named_unadmitted":32,"omitted_unique_runs":6,"rejected_restore_preserves_fact":true,"supplier_calls":0})
    );
    fresh.shutdown().await.unwrap();
}
