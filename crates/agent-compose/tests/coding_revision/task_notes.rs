use super::*;

const CONSTRAINT: &str =
    "ORIGINAL_CONSTRAINT use only the Python standard library and preserve the supplied tests";

#[derive(Clone, Copy)]
enum Stage {
    Initial,
    Resume,
    Changed,
}

struct NoteModel {
    stage: Stage,
    actions: Mutex<Option<VecDeque<Vec<ToolCall>>>>,
    requests: Mutex<Vec<ModelRequest>>,
}

fn note(id: &str, kind: &str, text: &str, sources: &[&str]) -> Vec<ToolCall> {
    call(
        "task.notes",
        &format!("save-{id}"),
        json!({"op":"put","id":id,"expected_revision":0,
        "kind":kind,"text":text,"evidence_call_ids":sources}),
    )
}

fn initial_actions() -> VecDeque<Vec<ToolCall>> {
    let mut actions = VecDeque::new();
    actions.push_back(call(
        "capability.manage",
        "load-notes",
        json!({"op":"load","name":"task.notes"}),
    ));
    actions.push_back(call(
        "fs.read",
        "read-contract",
        json!({"path":"README.md"}),
    ));
    for (index, (path, _)) in INITIAL.iter().enumerate() {
        actions.push_back(call(
            "fs.read",
            &format!("read-{index}"),
            json!({"path":path}),
        ));
    }
    actions.push_back(call(
        "verify.run",
        "before-fix",
        json!({"recipe_id":"rollup.baseline"}),
    ));
    actions.push_back(note(
        "constraint",
        "finding",
        CONSTRAINT,
        &["read-contract"],
    ));
    actions.push_back(note("failure","failure","The initial parser failed canonical events and duplicate idempotence. The initial report and CLI were still incomplete.",&["before-fix","read-0","read-1"]));
    for (index, (path, content)) in GOOD.iter().enumerate() {
        actions.push_back(call(
            "fs.write",
            &format!("repair-{index}"),
            json!({"path":path,"content":content}),
        ));
    }
    actions.push_back(call(
        "verify.run",
        "after-fix",
        json!({"recipe_id":"rollup.baseline"}),
    ));
    actions.push_back(note("work","work","The parser, report and CLI implementation were repaired and the independent baseline passed eight checks.",&["repair-0","repair-1","repair-2","after-fix"]));
    actions.push_back(call("context.manage", "collect", json!({"op":"collect"})));
    actions.push_back(call(
        "task.notes",
        "inspect-compressed",
        json!({"op":"list","id":"failure"}),
    ));
    actions
}

fn projected_notes(request: &ModelRequest) -> Vec<Value> {
    request
        .messages
        .iter()
        .find(|message| message.name.as_deref() == Some("task_notes"))
        .and_then(|message| serde_json::from_str::<Value>(&message.content).ok())
        .and_then(|value| value["task_notes"].as_array().cloned())
        .unwrap_or_default()
}

#[async_trait::async_trait]
impl ModelTransport for NoteModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            tool_calls: true,
            context_window: Some(8192),
            max_output_tokens: 512,
            ..Default::default()
        }
    }

    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        assert!(
            request
                .messages
                .iter()
                .any(|message| message.content.contains(CONSTRAINT)),
            "original constraint is absent from the actual model request"
        );
        let mut actions = self.actions.lock().unwrap();
        if actions.is_none() {
            let notes = projected_notes(&request);
            let mut next = VecDeque::new();
            match self.stage {
                Stage::Initial => next = initial_actions(),
                Stage::Resume if notes.is_empty() => {
                    for (index, (path, _)) in GOOD.iter().enumerate() {
                        next.push_back(call(
                            "fs.read",
                            &format!("resume-read-{index}"),
                            json!({"path":path}),
                        ));
                    }
                    next.push_back(call(
                        "verify.run",
                        "resume-probe",
                        json!({"recipe_id":"rollup.baseline"}),
                    ));
                }
                Stage::Resume => {
                    assert!(
                        notes.iter().any(|note| note["id"] == "work"
                            && note["source_validity"] == "sources_unchanged"),
                        "{notes:?}"
                    );
                    assert!(notes.iter().any(|note| {
                        note["id"] == "failure"
                            && note["claim"]
                                .as_str()
                                .is_some_and(|text| text.contains("canonical events"))
                    }));
                    if !request.tools.iter().any(|spec| spec.name == "task.notes") {
                        next.push_back(call(
                            "capability.manage",
                            "reload-notes",
                            json!({"op":"load","name":"task.notes"}),
                        ));
                    }
                    next.push_back(call(
                        "task.notes",
                        "resume-failure",
                        json!({"op":"list","id":"failure"}),
                    ));
                }
                Stage::Changed => {
                    let work = notes
                        .iter()
                        .find(|note| note["id"] == "work")
                        .expect("work note survived");
                    assert_eq!(work["source_validity"], "source_changed", "{work}");
                    assert_eq!(work["changed_resources"], json!(["rollup/parse.py"]));
                    if !request.tools.iter().any(|spec| spec.name == "task.notes") {
                        next.push_back(call(
                            "capability.manage",
                            "load-notes-for-repair",
                            json!({"op":"load","name":"task.notes"}),
                        ));
                    }
                    next.push_back(call(
                        "fs.read",
                        "changed-source",
                        json!({"path":"rollup/parse.py"}),
                    ));
                    let mut repair = call(
                        "fs.write",
                        "repair-changed-source",
                        json!({"path":"rollup/parse.py","content":GOOD[0].1}),
                    );
                    // Read after the edit cleared prior checks and before the
                    // next model round can revalidate the work note again.
                    repair.extend(call(
                        "task.notes",
                        "inspect-repaired",
                        json!({"op":"list","id":"work"}),
                    ));
                    next.push_back(repair);
                    next.push_back(call(
                        "verify.run",
                        "verify-changed-source",
                        json!({"recipe_id":"rollup.baseline"}),
                    ));
                }
            }
            *actions = Some(next);
        }
        self.requests.lock().unwrap().push(request);
        let tool_calls = actions.as_mut().unwrap().pop_front().unwrap_or_default();
        Ok(ModelOutput {
            content: if tool_calls.is_empty() {
                "Task work is retained for review.".into()
            } else {
                String::new()
            },
            tool_calls,
            usage: ModelUsage {
                input_tokens: Some(100),
                output_tokens: Some(10),
                ..Default::default()
            },
            response_state: None,
        })
    }
}

async fn open(setup: &Setup, stage: Stage) -> (ComposedRuntime, Arc<NoteModel>) {
    let model = Arc::new(NoteModel {
        stage,
        actions: Mutex::new(None),
        requests: Mutex::new(Vec::new()),
    });
    (open_with_model(setup, model.clone(), 32).await, model)
}

pub(super) async fn open_with_model(
    setup: &Setup,
    model: Arc<dyn ModelTransport>,
    decision_limit: usize,
) -> ComposedRuntime {
    open_with_model_features(
        setup,
        model,
        decision_limit,
        &std::collections::BTreeMap::new(),
    )
    .await
}

pub(super) async fn open_with_model_features(
    setup: &Setup,
    model: Arc<dyn ModelTransport>,
    decision_limit: usize,
    feature_values: &std::collections::BTreeMap<String, String>,
) -> ComposedRuntime {
    let context = Arc::new(SimpleContextEngine::new(SimpleContextConfig {
        context_store_dir: Some(setup.workspace.state_dir().join("context")),
        ..Default::default()
    }));
    let mut config = ComposeConfig::product_baseline(
        setup.workspace.clone(),
        context,
        model.clone(),
        setup.gate.clone(),
        setup.tools.clone(),
    );
    config.capability_aware = false;
    config.host_death_watchdog = false;
    config.max_tool_rounds = Some(decision_limit);
    config.host_policies = Some(setup.policies.clone());
    config.verification_recipes = Some(setup.recipes.clone());
    config.artifact_store = Some(Arc::new(setup.workspace.clone()));
    config.output_broker = Some(Arc::new(WorkspaceOutputBroker::new(Arc::new(
        setup.workspace.clone(),
    ))));
    config.journal = Some(Arc::new(
        agent_storage::FileEventJournal::open(setup.workspace.state_dir().join("traces"))
            .await
            .unwrap(),
    ));
    if setup.workspace.has_project_memory() {
        config.effect_reservation_journal = Some(
            setup
                .workspace
                .state_dir()
                .join("authority/broker-reservations.jsonl"),
        );
    }
    let runtime = compose_with_prompt_layout_features(
        config,
        PromptLayout::ProtocolBeforeContext,
        feature_values,
    )
    .await
    .unwrap();
    runtime.instance.start().await.unwrap();
    runtime
}

pub(super) async fn finish(
    events: &mut tokio::sync::broadcast::Receiver<RuntimeEventEnvelope>,
) -> Vec<RuntimeEvent> {
    tokio::time::timeout(Duration::from_secs(40), async {
        let mut rows = Vec::new();
        loop {
            let event = events.recv().await.unwrap().event;
            let done = matches!(
                event,
                RuntimeEvent::TurnCompleted
                    | RuntimeEvent::TurnFailed { .. }
                    | RuntimeEvent::TurnCancelled { .. }
            );
            rows.push(event);
            if done {
                assert!(
                    matches!(rows.last(), Some(RuntimeEvent::TurnCompleted)),
                    "{rows:?}"
                );
                return rows;
            }
        }
    })
    .await
    .unwrap()
}

pub(super) fn count(rows: &[RuntimeEvent], name: &str) -> usize {
    rows.iter()
        .filter(|row| matches!(row,RuntimeEvent::ToolStarted{call} if call.name==name))
        .count()
}

pub(super) fn output<'a>(rows: &'a [RuntimeEvent], call_id: &str) -> &'a ToolOutput {
    rows.iter()
        .find_map(|row| match row {
            RuntimeEvent::ToolFinished { output, .. } if output.call_id == call_id => Some(output),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no result for {call_id}: {rows:?}"))
}

async fn checkpoint(runtime: &ComposedRuntime) -> agent_runtime::RuntimeCheckpoint {
    let saved = runtime.checkpoint().await.unwrap();
    let store =
        agent_runtime::CheckpointStore::new(runtime.workspace.state_dir().join("checkpoints"));
    let artifact = store.write_runtime_checkpoint(&saved).await.unwrap();
    agent_runtime::decode_checkpoint_bytes(&store.load_verified(&artifact.artifact).await.unwrap())
        .unwrap()
}

async fn assert_failure_log(runtime: &ComposedRuntime, reference: &str) {
    use tokio::io::AsyncReadExt as _;
    let (_, file) = runtime
        .workspace
        .open_artifact_for_run(reference, runtime.handle().run_id())
        .await
        .unwrap();
    let mut body = String::new();
    file.into_tokio()
        .take(64 * 1024)
        .read_to_string(&mut body)
        .await
        .unwrap();
    assert!(
        body.contains("canonical events"),
        "the original failed-check log lost its cause: {body}"
    );
}

#[derive(Debug, PartialEq, Eq)]
struct ResumeCounts {
    file_reads: usize,
    verification_requests: usize,
    verification_executions: usize,
    model_decisions: usize,
}

async fn exercise(keep_notes: bool) -> ResumeCounts {
    let directory = tempfile::tempdir().unwrap();
    let setup = setup(directory.path()).await;
    let (runtime, _model) = open(&setup, Stage::Initial).await;
    runtime
        .handle()
        .set_focus(format!(
            "{CONSTRAINT}. Repair the three Python rollup files"
        ))
        .await
        .unwrap();
    let task = runtime
        .handle()
        .status_snapshot()
        .await
        .unwrap()
        .focus_task_id
        .unwrap();
    let mut events = runtime.subscribe();
    runtime.handle().user_message(format!("{CONSTRAINT}\nImplement the phase 1 contract in README.md. Preserve the report and CLI behavior and capture exact work and failure notes.")).await.unwrap();
    let initial = finish(&mut events).await;
    assert!(!output(&initial, "before-fix").ok);
    assert!(output(&initial, "after-fix").ok);
    for id in ["constraint", "failure", "work"] {
        assert!(
            output(&initial, &format!("save-{id}")).ok,
            "{:?}",
            output(&initial, &format!("save-{id}"))
        );
    }
    assert!(initial.iter().any(|event|matches!(event,RuntimeEvent::ModelStarted{turn_checkpoint,..}if turn_checkpoint.compacted_exchanges>0)),"the real request did not compact its old protocol");
    assert!(
        output(&initial, "inspect-compressed")
            .model_content
            .contains("canonical events")
    );
    let failure: Value =
        serde_json::from_str(&output(&initial, "inspect-compressed").model_content).unwrap();
    let failure_ref = failure["notes"][0]["note"]["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|source| source["artifact_ref"].as_str())
        .map(str::to_owned);
    assert!(
        failure_ref.is_some(),
        "failed verification must retain its sealed log reference"
    );
    let mut saved = checkpoint(&runtime).await;
    let observations = saved.context.to_string();
    assert!(observations.contains("\"source\":\"tool:fs.read\""));
    let note_echoes = observations
        .matches("\"source\":\"tool:task.notes\"")
        .count();
    eprintln!("task note receipts stored as Context observations: {note_echoes}");
    assert_eq!(note_echoes, 0, "task note receipts entered Context");
    let first_run = runtime.handle().run_id();
    runtime.shutdown().await.unwrap();
    if !keep_notes {
        saved
            .tasks
            .tasks
            .iter_mut()
            .find(|row| row.id == task)
            .unwrap()
            .resume
            .task_notes = Default::default();
    }

    let (runtime, model) = open(&setup, Stage::Resume).await;
    assert_ne!(runtime.handle().run_id(), first_run);
    runtime.instance.restore(saved).await.unwrap();
    assert_eq!(
        runtime
            .handle()
            .status_snapshot()
            .await
            .unwrap()
            .focus_task_id,
        Some(task)
    );
    let mut events = runtime.subscribe();
    runtime.handle().continue_active_task().await.unwrap();
    let resumed = finish(&mut events).await;
    let counts = ResumeCounts {
        file_reads: count(&resumed, "fs.read"),
        verification_requests: resumed.iter().filter(|event| matches!(event,RuntimeEvent::ToolFinished{output,..}if output.tool_name=="verify.run")).count(),
        verification_executions: count(&resumed, "verify.run"),
        model_decisions: model.requests.lock().unwrap().len(),
    };
    if keep_notes {
        let result = output(&resumed, "resume-failure");
        assert!(
            result.ok && result.model_content.contains("canonical events"),
            "{result:?}"
        );
        assert!(result.model_content.contains(failure_ref.as_ref().unwrap()));
        assert_failure_log(&runtime, failure_ref.as_ref().unwrap()).await;
        assert!(model.requests.lock().unwrap().iter().any(|request| {
            request.messages.iter().any(|message| {
                message.role == ModelRole::Tool
                    && message.tool_call_id.as_deref() == Some("resume-failure")
                    && message.content.contains("canonical events")
            })
        }));
        assert!(
            model.requests.lock().unwrap()[0]
                .messages
                .iter()
                .filter(|message| message.name.as_deref() == Some("task_notes"))
                .all(|message| message.role == ModelRole::User)
        );
    } else {
        assert_eq!(
            output(&resumed, "resume-probe").metadata["verification_pass_reused"],
            true
        );
    }
    let saved = checkpoint(&runtime).await;
    assert!(
        !saved
            .context
            .to_string()
            .contains("\"source\":\"tool:task.notes\"")
    );
    runtime.shutdown().await.unwrap();
    if keep_notes {
        write(
            &setup.workspace.root().join("rollup/parse.py"),
            INITIAL[0].1,
        );
        let (runtime, _) = open(&setup, Stage::Changed).await;
        runtime.instance.restore(saved).await.unwrap();
        assert!(
            runtime
                .handle()
                .task_detail(task)
                .await
                .unwrap()
                .anchor
                .original_goal
                .contains(CONSTRAINT)
        );
        assert_failure_log(&runtime, failure_ref.as_ref().unwrap()).await;
        let mut events = runtime.subscribe();
        runtime.handle().continue_active_task().await.unwrap();
        let changed = finish(&mut events).await;
        assert_eq!(
            (
                count(&changed, "fs.read"),
                count(&changed, "fs.write"),
                count(&changed, "verify.run")
            ),
            (1, 1, 1)
        );
        assert!(output(&changed, "verify-changed-source").ok);
        let repaired = output(&changed, "inspect-repaired");
        assert!(repaired.ok, "{repaired:?}");
        let repaired_note: Value = serde_json::from_str(&repaired.model_content).unwrap();
        assert_eq!(
            repaired_note["notes"][0]["validity"], "sources_unchanged",
            "{repaired_note}"
        );
        assert_eq!(repaired_note["notes"][0]["changed_resources"], json!([]));
        runtime.shutdown().await.unwrap();
    }
    let python = tool_runtime::resolve_python_interpreter(&[]).unwrap();
    let argv = python.command_argv([
        "-I".into(),
        setup
            .root
            .join("private/verify.py")
            .to_string_lossy()
            .into_owned(),
        setup.workspace.root().to_string_lossy().into_owned(),
        "baseline".into(),
    ]);
    let verified = tokio::process::Command::new(&argv[0])
        .args(&argv[1..])
        .output()
        .await
        .unwrap();
    assert!(
        verified.status.success(),
        "{}",
        String::from_utf8_lossy(&verified.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&verified.stdout).unwrap()["checks"],
        8
    );
    counts
}

#[tokio::test]
async fn structured_notes_survive_compaction_and_two_cold_restores_with_source_invalidation() {
    let with_notes = exercise(true).await;
    let without_notes = exercise(false).await;
    assert_eq!(
        (
            with_notes.file_reads,
            with_notes.verification_requests,
            with_notes.verification_executions
        ),
        (0, 0, 0)
    );
    assert_eq!(
        (
            without_notes.file_reads,
            without_notes.verification_requests,
            without_notes.verification_executions
        ),
        (3, 1, 0)
    );
    assert!(with_notes.model_decisions < without_notes.model_decisions);
    eprintln!(
        "same cross-file acceptance passed; unchanged cold resume {without_notes:?} -> {with_notes:?}; changed source used one read, one repair and one verification"
    );
}

/// A late edit can invalidate a verified repair after the historical
/// failure is shown. It must not be masked by the earlier PASS or note.
#[tokio::test]
async fn continued_repair_checks_the_written_version_at_delivery() {
    struct LateEdit {
        model: NoteModel,
        path: PathBuf,
    }
    #[async_trait::async_trait]
    impl ModelTransport for LateEdit {
        fn capabilities(&self) -> ModelCapabilities {
            self.model.capabilities()
        }
        async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
            let result = self.model.complete(request).await?;
            if result.tool_calls.is_empty() {
                write(&self.path, "# changed after the repair was inspected\n");
            }
            Ok(result)
        }
    }
    let directory = tempfile::tempdir().unwrap();
    let setup = setup(directory.path()).await;
    let (runtime, _) = open(&setup, Stage::Initial).await;
    let mut events = runtime.subscribe();
    runtime.handle().user_message(format!(
        "{CONSTRAINT}\nImplement the phase 1 contract in README.md. Preserve the report and CLI behavior and capture exact work and failure notes."
    )).await.unwrap();
    let initial = finish(&mut events).await;
    assert!(output(&initial, "after-fix").ok);
    let saved = checkpoint(&runtime).await;
    runtime.shutdown().await.unwrap();
    let model = Arc::new(LateEdit {
        model: NoteModel {
            stage: Stage::Resume,
            actions: Mutex::new(None),
            requests: Mutex::new(Vec::new()),
        },
        path: setup.workspace.root().join("rollup/report.py"),
    });
    let runtime = open_with_model(&setup, model, 32).await;
    runtime.instance.restore(saved).await.unwrap();
    let mut events = runtime.subscribe();
    runtime.handle().continue_active_task().await.unwrap();
    let mut listed = false;
    let mut refused = false;
    tokio::time::timeout(Duration::from_secs(40), async {
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::ToolFinished { output, .. } if output.call_id == "resume-failure" => {
                    listed = output.ok;
                }
                RuntimeEvent::Failure { message, .. } => {
                    refused |= message.contains("rollup/report.py");
                }
                RuntimeEvent::TurnFailed { .. } => break,
                RuntimeEvent::TurnCompleted | RuntimeEvent::TurnCancelled { .. } => {
                    panic!("changed source must block the continued answer")
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert!(listed && refused);
    runtime.shutdown().await.unwrap();
}

const CRASH_FIXTURE: &str = "FOCUS_AGENT_NOTE_CRASH_FIXTURE";
const CRASH_STAGE: &str = "FOCUS_AGENT_NOTE_CRASH_STAGE";
const NOTE_TEXT: &str = "The parser body is the source for the event reader.";

async fn open_crash_actor(
    setup: &Setup,
    model: Arc<dyn ModelTransport>,
    journal: Arc<dyn EventJournal>,
) -> ComposedRuntime {
    use agent_runtime::{AuthorityRecoveryServices, ModuleHost, RuntimeInstance, RuntimeServices};
    let (authority, _) = agent_storage::FileOperationJournal::open(
        setup
            .workspace
            .state_dir()
            .join("authority/operations.jsonl"),
    )
    .unwrap();
    let services = RuntimeServices::try_new(
        agent_core::CoreAuthorityConfig::default(),
        Arc::new(SimpleContextEngine::new(SimpleContextConfig {
            context_store_dir: Some(setup.workspace.state_dir().join("context")),
            ..Default::default()
        })),
        model,
        setup.tools.clone(),
        setup.gate.clone(),
        Some(journal),
        AuthorityRecoveryServices::new(Arc::new(authority), None),
    )
    .unwrap()
    .with_artifact_workspace(Arc::new(setup.workspace.clone()));
    let mut modules = ModuleHost::new();
    modules.start().await.unwrap();
    let instance = RuntimeInstance::spawn(modules, services);
    instance.start().await.unwrap();
    ComposedRuntime {
        workspace: setup.workspace.clone(),
        instance,
    }
}

struct NoteCrashJournal {
    disk: agent_storage::FileEventJournal,
    marker: PathBuf,
    before_checkpoint: bool,
    note_sequence: std::sync::atomic::AtomicU64,
}

#[async_trait::async_trait]
impl EventJournal for NoteCrashJournal {
    async fn append(&self, envelope: &RuntimeEventEnvelope) -> AgentResult<()> {
        use std::sync::atomic::Ordering::Relaxed;

        self.disk.append(envelope).await?;
        let park = match &envelope.event {
            RuntimeEvent::TaskResumeCommitted { debt, sequence, .. }
                if debt.iter().any(|reason| reason == "task_notes_changed") =>
            {
                self.note_sequence.store(*sequence, Relaxed);
                self.before_checkpoint
            }
            RuntimeEvent::CheckpointDurable { sequence, .. } => {
                !self.before_checkpoint && *sequence == self.note_sequence.load(Relaxed)
            }
            _ => false,
        };
        if park {
            self.disk.flush().await?;
            let staged = self.marker.with_extension("stage");
            std::fs::write(&staged, envelope.run_id.to_string()).unwrap();
            std::fs::rename(staged, &self.marker).unwrap();
            std::future::pending::<()>().await;
        }
        Ok(())
    }

    async fn flush(&self) -> AgentResult<()> {
        self.disk.flush().await
    }
}

#[tokio::test]
#[ignore = "native crash child"]
async fn task_note_crash_child() {
    let root = PathBuf::from(std::env::var_os(CRASH_FIXTURE).unwrap());
    let stage = std::env::var(CRASH_STAGE).unwrap();
    let session = agent_compose::sessions::NamedSession::open(
        &root.join("workspace"),
        &root.join("sessions"),
        "task-notes",
    )
    .await
    .unwrap();
    let _lock = session.acquire().unwrap();
    let plan = session.plan(false).await.unwrap();
    let setup = setup_in_workspace(
        &root,
        plan.open_workspace().await.unwrap(),
        true,
        tool_runtime::VerificationSandbox::Host,
    )
    .await;
    let disk = agent_storage::FileEventJournal::open(setup.workspace.state_dir().join("traces"))
        .await
        .unwrap();
    let marker = root.join("note-crash-ready");
    let journal = if stage == "after_success" {
        Arc::new(disk) as Arc<dyn EventJournal>
    } else {
        Arc::new(NoteCrashJournal {
            disk,
            marker: marker.clone(),
            before_checkpoint: stage == "before_checkpoint",
            note_sequence: Default::default(),
        })
    };
    let model = Arc::new(Scripted(Mutex::new(VecDeque::from([
        call(
            "capability.manage",
            "load-notes",
            json!({"op":"load","name":"task.notes"}),
        ),
        call("fs.read", "read-fixture", json!({"path":"rollup/parse.py"})),
        note("parser", "finding", NOTE_TEXT, &["read-fixture"]),
    ]))));
    let runtime = open_crash_actor(&setup, model, journal.clone()).await;
    session
        .boot(&runtime.instance, &setup.workspace, plan.checkpoint)
        .await
        .unwrap();
    let mut events = runtime.subscribe();
    runtime
        .handle()
        .user_message(CONSTRAINT.into())
        .await
        .unwrap();
    // When testing seen success, signal only after the public stream delivers it.
    loop {
        let event = events.recv().await.unwrap();
        match event.event {
            RuntimeEvent::ToolFinished { output, .. }
                if stage == "after_success" && output.call_id == "save-parser" =>
            {
                assert!(output.ok, "{output:?}");
                journal.flush().await.unwrap();
                let staged = marker.with_extension("stage");
                std::fs::write(&staged, event.run_id.to_string()).unwrap();
                std::fs::rename(staged, &marker).unwrap();
                std::future::pending::<()>().await;
            }
            RuntimeEvent::TurnCompleted
            | RuntimeEvent::TurnFailed { .. }
            | RuntimeEvent::RecoveryRequired => panic!("child left the commit boundary: {event:?}"),
            _ => {}
        }
    }
}

#[tokio::test]
async fn task_note_success_survives_native_kill_and_named_restore() {
    for stage in ["before_checkpoint", "after_checkpoint", "after_success"] {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let source = seed_project(root);
        let home = root.join("sessions");
        let mut child = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "task_notes::task_note_crash_child",
                "--nocapture",
            ])
            .env(CRASH_FIXTURE, root)
            .env(CRASH_STAGE, stage)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let marker = root.join("note-crash-ready");
        let run_id: RunId = tokio::time::timeout(Duration::from_secs(40), async {
            loop {
                assert!(
                    child.try_wait().unwrap().is_none(),
                    "child exited before {stage}"
                );
                if let Ok(run_id) = std::fs::read_to_string(&marker) {
                    break run_id.parse().unwrap();
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        child.kill().await.unwrap();

        let session = agent_compose::sessions::NamedSession::open(&source, &home, "task-notes")
            .await
            .unwrap();
        let _lock = session.acquire().unwrap();
        let plan = session.plan(false).await.unwrap();
        let journal = agent_storage::FileEventJournal::open(session.state_dir().join("traces"))
            .await
            .unwrap();
        let (events, complete) = journal.read_tail(run_id, 512).await.unwrap().unwrap();
        assert!(complete);
        let recorded = events.iter().any(|row| matches!(&row.event, RuntimeEvent::TaskNoteRecorded { note_id, revision: 1, .. } if note_id == "parser"));
        let success = events.iter().find_map(|row| match &row.event {
            RuntimeEvent::ToolFinished { output, .. }
                if output.call_id == "save-parser" && output.ok =>
            {
                Some(output)
            }
            _ => None,
        });
        let succeeded = success.is_some();
        assert!(recorded, "{stage}: missing audit");
        assert_eq!(
            succeeded,
            stage == "after_success",
            "{stage}: note success escaped the checkpoint barrier"
        );
        if let Some(output) = success {
            let sequence = output.metadata["checkpoint_sequence"].as_u64().unwrap();
            assert_eq!(output.metadata["persistence"], "checkpoint");
            assert!(events.iter().any(|row| matches!(&row.event, RuntimeEvent::CheckpointDurable {sequence: written, ..} if *written == sequence)));
        }
        let setup = setup_in_workspace(
            root,
            plan.open_workspace().await.unwrap(),
            true,
            tool_runtime::VerificationSandbox::Host,
        )
        .await;
        let model = Arc::new(Scripted(Mutex::new(VecDeque::from([
            call(
                "capability.manage",
                "load-notes-again",
                json!({"op":"load","name":"task.notes"}),
            ),
            call(
                "task.notes",
                "inspect-after-crash",
                json!({"op":"list","id":"parser"}),
            ),
        ]))));
        let runtime = open_crash_actor(&setup, model, Arc::new(journal)).await;
        session
            .boot(&runtime.instance, &setup.workspace, plan.checkpoint)
            .await
            .unwrap();
        let mut events = runtime.subscribe();
        runtime.handle().continue_active_task().await.unwrap();
        let events = finish(&mut events).await;
        let output = output(&events, "inspect-after-crash");
        assert!(output.ok, "{output:?}");
        let data: Value = serde_json::from_str(&output.model_content).unwrap();
        let notes = data["notes"].as_array().unwrap();
        assert_eq!(
            notes.len(),
            usize::from(stage != "before_checkpoint"),
            "{stage}"
        );
        if let Some(row) = notes.first() {
            let note = &row["note"];
            assert_eq!(note["revision"], 1);
            assert_eq!(note["text"], NOTE_TEXT);
            assert_eq!(note["evidence"][0]["call_id"], "read-fixture");
            assert_eq!(
                note["evidence"][0]["observed_body"]["path"],
                "rollup/parse.py"
            );
            assert_eq!(
                note["evidence"][0]["resources"][0]["revision"],
                ContentDigest::sha256_bytes(INITIAL[0].1.as_bytes()).to_string()
            );
        }
        assert_eq!(
            count(&events, "fs.read"),
            0,
            "recovery replayed the old read"
        );
        assert_eq!(
            count(&events, "task.notes"),
            1,
            "recovery replayed the note write"
        );
        runtime.shutdown().await.unwrap();
        eprintln!(
            "{stage}: audited={recorded} succeeded={succeeded} recovered={}",
            notes.len()
        );
    }
}
