use agent_contracts::{
    AgentError, AgentResult, EventJournal, ModelAttemptProtocol, ModelAttemptState,
    ModelCapabilities, ModelOutput, ModelRequest, ModelRole, ModelTransport, ModelUsage,
    ResearchStopReason, RuntimeEvent, RuntimeEventEnvelope, RuntimeFailureClass, ToolCall,
    TurnCancelAck, TurnCancellationReason,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::research::{ResearchConfig, ResearchMode};
use agent_runtime::{ModuleHost, RuntimeInstance, RuntimeServices};
use agent_storage::FileEventJournal;
use agent_workspace::Workspace;
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, broadcast};

const LEFT: &str = "left/interface.txt";
const RIGHT: &str = "right/implementation.txt";
const HANDOFF: &str = "READ-ONLY RESEARCH HANDOFF";
const CHILD: &str = "READ-ONLY RESEARCH CHILD";

#[derive(Default)]
struct FixtureModel {
    requests: Mutex<Vec<ModelRequest>>,
    /// Hold a live child request until the test releases it, ignoring its
    /// cancellation token to exercise a paid late completion.
    gate_child: bool,
    child_entered: Notify,
    release_child: Notify,
    change_source_on_report: Option<PathBuf>,
    output_limit: Option<OutputLimitSettlement>,
    parent_read: bool,
    change_source_during_parent: Option<PathBuf>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OutputLimitSettlement {
    Physical,
    CountersOnly,
    Unconfirmed,
}

fn read(id: &str, path: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: "research.read".into(),
        arguments: json!({"path": path, "start_line": 1}),
    }
}

#[async_trait::async_trait]
impl ModelTransport for FixtureModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            tool_calls: true,
            max_output_tokens: 1_024,
            context_window: Some(32_000),
            ..Default::default()
        }
    }

    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let attempt = request.attempt_observer.clone().unwrap();
        let role = request.metadata["runtime_model_role"].as_str();
        let child_round = request.metadata["research_round"].as_u64();
        let is_child = role == Some("read-only-research");
        let output_limit = self.output_limit.filter(|_| child_round == Some(3));
        let attempt_number = if output_limit == Some(OutputLimitSettlement::CountersOnly) {
            None
        } else {
            Some(attempt.admit(ModelAttemptProtocol::ChatCompletions).await?)
        };
        let request_index = {
            let mut requests = self.requests.lock().unwrap();
            let index = requests.len();
            requests.push(request);
            index
        };
        if is_child && self.gate_child {
            self.child_entered.notify_one();
            self.release_child.notified().await;
        }
        if child_round == Some(3)
            && let Some(path) = &self.change_source_on_report
        {
            std::fs::write(path, "source updated after child read\n").unwrap();
        }
        if let Some(settlement) = output_limit {
            let usage = ModelUsage {
                input_tokens: Some(40),
                output_tokens: Some(768),
                ..Default::default()
            };
            if settlement == OutputLimitSettlement::Physical {
                attempt
                    .settle(attempt_number.unwrap(), Some(&usage))
                    .await?;
            }
            return Err(AgentError::failed_with_usage(
                usage,
                AgentError::ModelOutputLimit {
                    reason: "PRIVATE_PROVIDER_DETAIL".into(),
                },
            ));
        }
        let mut content = String::new();
        let tool_calls = match child_round {
            Some(1) => vec![
                read("left", LEFT),
                read("private", "outside.txt"),
                ToolCall {
                    id: "wrong-surface".into(),
                    name: "fs.write".into(),
                    arguments: json!({"path": "must-not-exist.txt", "content": "forbidden"}),
                },
            ],
            Some(2) => vec![read("right", RIGHT)],
            Some(3) => {
                content = "Child conclusion links the interface and implementation.".into();
                Vec::new()
            }
            None if request_index == 3 && self.parent_read => {
                if let Some(path) = &self.change_source_during_parent {
                    std::fs::write(path, "source updated after first parent decision\n").unwrap();
                }
                vec![ToolCall {
                    id: "parent-refines".into(),
                    name: "fs.read".into(),
                    arguments: json!({ "path": RIGHT }),
                }]
            }
            _ => {
                content = "Parent synthesized its answer.".into();
                Vec::new()
            }
        };
        let usage = ModelUsage {
            input_tokens: Some(40),
            output_tokens: Some(9),
            ..Default::default()
        };
        attempt
            .settle(attempt_number.unwrap(), Some(&usage))
            .await?;
        Ok(ModelOutput {
            content,
            tool_calls,
            usage,
            response_state: None,
        })
    }
}

async fn setup(
    root: &Path,
    model: Arc<FixtureModel>,
    max_tool_rounds: usize,
    mode: ResearchMode,
) -> RuntimeInstance {
    setup_with_gate(
        root,
        model,
        max_tool_rounds,
        mode,
        Arc::new(PolicyApprovalGate::permissive()),
    )
    .await
}

async fn setup_with_gate(
    root: &Path,
    model: Arc<FixtureModel>,
    max_tool_rounds: usize,
    mode: ResearchMode,
    gate: Arc<dyn agent_contracts::ApprovalGate>,
) -> RuntimeInstance {
    for (path, body) in [
        (LEFT, "LEFT_PRIVATE_BODY defines the interface\n"),
        (RIGHT, "RIGHT_PRIVATE_BODY implements it\n"),
        ("outside.txt", "OUT_OF_SCOPE_SECRET\n"),
    ] {
        let file = root.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, body).unwrap();
    }
    let workspace = Arc::new(Workspace::open(root).await.unwrap());
    let config = ResearchConfig::new(mode, vec![LEFT.into(), RIGHT.into()])
        .unwrap()
        .with_dynamic_engine_factory(Arc::new(|| {
            Arc::new(SimpleContextEngine::new(SimpleContextConfig::default()))
        }));
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig {
            max_tool_rounds,
            ..Default::default()
        },
        Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
        model,
        Arc::new(tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap()),
        gate,
        Some(Arc::new(
            FileEventJournal::open(root.join("research-journal"))
                .await
                .unwrap(),
        )),
        agent_runtime::AuthorityRecoveryServices::new(
            Arc::new(
                agent_storage::FileOperationJournal::open(root.join("operations.jsonl"))
                    .unwrap()
                    .0,
            ),
            None,
        ),
    )
    .unwrap()
    .with_artifact_workspace(workspace.clone())
    .with_research(config, workspace)
    .unwrap();
    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let runtime = RuntimeInstance::spawn(host, services);
    runtime.start().await.unwrap();
    runtime
}

async fn collect_until(
    events: &mut broadcast::Receiver<RuntimeEventEnvelope>,
    terminal: impl Fn(&RuntimeEvent) -> bool,
) -> Vec<RuntimeEvent> {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut seen = Vec::new();
        loop {
            let event = events.recv().await.unwrap().event;
            let done = terminal(&event);
            assert!(
                !matches!(
                    event,
                    RuntimeEvent::TurnFailed { .. } | RuntimeEvent::RecoveryRequired
                ),
                "unexpected terminal event {event:?} after {seen:?}"
            );
            seen.push(event);
            if done {
                return seen;
            }
        }
    })
    .await
    .unwrap()
}

struct RestoreGate {
    denied: bool,
    restored: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl agent_contracts::ApprovalGate for RestoreGate {
    async fn authorize(
        &self,
        call: &ToolCall,
        _: &agent_contracts::ToolSpec,
        _: &agent_contracts::CancellationToken,
    ) -> AgentResult<agent_contracts::ApprovalDecision> {
        if call.id.starts_with("research-resume-") {
            self.restored
                .lock()
                .unwrap()
                .push(call.arguments["path"].as_str().unwrap().to_owned());
        }
        Ok(if self.denied {
            agent_contracts::ApprovalDecision::Deny
        } else {
            agent_contracts::ApprovalDecision::Allow
        })
    }
}

#[tokio::test]
async fn cold_research_handoff_reuses_only_the_same_checked_task_continuation() {
    let prompt = "Trace the interface.";
    for case in [
        "continue",
        "changed",
        "different-mode",
        "new-user",
        "denied",
        "wrong-owner",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let model = Arc::new(FixtureModel::default());
        let warm = setup(root, model.clone(), 5, ResearchMode::Sequential).await;
        warm.handle().set_focus(prompt.into()).await.unwrap();
        let mut events = warm.handle().subscribe();
        warm.handle().user_message(prompt.into()).await.unwrap();
        collect_until(&mut events, |e| matches!(e, RuntimeEvent::TurnCompleted)).await;
        let checkpoint = serde_json::to_vec(&warm.checkpoint().await.unwrap()).unwrap();
        assert_eq!(model.requests.lock().unwrap().len(), 4);
        warm.shutdown().await.unwrap();

        let next = Arc::new(FixtureModel::default());
        let mode = if case == "different-mode" {
            ResearchMode::Dynamic
        } else {
            ResearchMode::Sequential
        };
        let gate = Arc::new(RestoreGate {
            denied: case == "denied",
            restored: Default::default(),
        });
        let cold = setup_with_gate(root, next.clone(), 5, mode, gate.clone()).await;
        if case == "wrong-owner" {
            let mut tampered: serde_json::Value = serde_json::from_slice(&checkpoint).unwrap();
            let h = &mut tampered["tasks"]["tasks"][0]["resume"]["research_handoff"];
            assert!(h["task_id"].is_string());
            h["task_id"] = json!(agent_contracts::TaskId::new());
            assert!(
                cold.restore(serde_json::from_value(tampered).unwrap())
                    .await
                    .is_err()
            );
            cold.shutdown().await.unwrap();
            continue;
        }
        if case == "changed" {
            std::fs::write(root.join(LEFT), "Updated interface\n").unwrap();
        }
        cold.restore(serde_json::from_slice(&checkpoint).unwrap())
            .await
            .unwrap();
        let mut events = cold.handle().subscribe();
        if case == "new-user" {
            cold.handle().user_message(prompt.into()).await.unwrap();
        } else {
            cold.handle().continue_active_task().await.unwrap();
        }
        collect_until(&mut events, |e| matches!(e, RuntimeEvent::TurnCompleted)).await;
        cold.shutdown().await.unwrap();
        let reqs = next.requests.lock().unwrap();
        assert_eq!(reqs.len(), if case == "continue" { 1 } else { 4 }, "{case}");
        let parent = reqs.last().unwrap();
        if case == "denied" {
            assert_eq!(gate.restored.lock().unwrap().len(), 1);
            assert!(parent.messages.iter().all(|m| !m.content.contains(HANDOFF)));
            continue;
        }
        if case == "continue" {
            assert_eq!(*gate.restored.lock().unwrap(), [LEFT, RIGHT]);
        }
        assert!(parent.metadata["research_round"].is_null());
        assert!(parent.messages.iter().any(|m| m.role == ModelRole::User
            && m.content.starts_with(HANDOFF)
            && m.content.contains("Child conclusion")));
        assert!(
            parent
                .messages
                .iter()
                .all(|m| !m.content.contains("PRIVATE_BODY"))
        );
    }
}

#[tokio::test]
async fn research_reads_across_modules_without_dispatching_parent_tools() {
    for mode in [ResearchMode::Sequential, ResearchMode::Dynamic] {
        let root = tempfile::tempdir().unwrap();
        let model = Arc::new(FixtureModel::default());
        let runtime = setup(root.path(), model.clone(), 4, mode).await;
        let mut events = runtime.handle().subscribe();
        runtime
            .handle()
            .user_message("Trace the interface.".into())
            .await
            .unwrap();
        let seen = collect_until(&mut events, |event| {
            matches!(event, RuntimeEvent::TurnCompleted)
        })
        .await;
        runtime.shutdown().await.unwrap();
        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 4, "{mode:?}");
        for (index, request) in requests[..3].iter().enumerate() {
            assert_eq!(request.metadata["research_round"], index + 1);
            assert_eq!(request.tools.len(), 1);
            assert_eq!(request.tools[0].name, "research.read");
            assert!(request.messages.iter().any(|message| {
                message.role == ModelRole::System && message.content.starts_with(CHILD)
            }));
            assert!(
                request
                    .messages
                    .iter()
                    .all(|message| !message.content.contains("OUT_OF_SCOPE_SECRET"))
            );
        }
        assert!(
            requests[1]
                .messages
                .iter()
                .any(|message| message.content.contains("LEFT_PRIVATE_BODY"))
        );
        assert!(
            requests[2]
                .messages
                .iter()
                .any(|message| message.content.contains("RIGHT_PRIVATE_BODY"))
        );
        let parent = &requests[3];
        assert!(parent.tools.iter().all(|tool| tool.name != "research.read"));
        assert!(
            parent
                .messages
                .iter()
                .all(|message| !message.content.contains("PRIVATE_BODY"))
        );
        assert!(parent.messages.iter().any(|message| {
            message.role == ModelRole::User
                && message.content.starts_with(HANDOFF)
                && message.content.contains("Child conclusion")
                && message.content.contains(LEFT)
                && message.content.contains(RIGHT)
        }));
        assert!(!root.path().join("must-not-exist.txt").exists());
        assert!(
            !seen
                .iter()
                .any(|event| matches!(event, RuntimeEvent::ToolFinished { .. }))
        );
        assert_eq!(
            seen.iter()
                .filter(|event| matches!(event, RuntimeEvent::ContextConsumed { .. }))
                .count(),
            1
        );
        assert_eq!(
            seen.iter()
                .filter(|event| matches!(
                    event,
                    RuntimeEvent::ModelAttempt {
                        state: ModelAttemptState::Settled { usage: Some(_) },
                        ..
                    }
                ))
                .count(),
            4
        );
        assert!(
            !seen
                .iter()
                .any(|event| matches!(event, RuntimeEvent::ResearchStopped { .. }))
        );
    }
}

#[tokio::test]
async fn research_leaves_the_last_decision_for_the_parent() {
    let root = tempfile::tempdir().unwrap();
    let model = Arc::new(FixtureModel::default());
    let runtime = setup(root.path(), model.clone(), 2, ResearchMode::Sequential).await;
    let mut events = runtime.handle().subscribe();
    runtime
        .handle()
        .user_message("Trace the interface.".into())
        .await
        .unwrap();
    let seen = collect_until(&mut events, |event| {
        matches!(event, RuntimeEvent::TurnCompleted)
    })
    .await;
    assert!(seen.iter().any(|event| matches!(
        event,
        RuntimeEvent::ResearchStopped {
            child_decisions: 1,
            reason: ResearchStopReason::SharedDecisionBudget,
            ..
        }
    )));
    runtime.shutdown().await.unwrap();
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].metadata["research_round"], 1);
    assert!(requests[1].metadata["research_round"].is_null());
    assert!(
        requests[1]
            .messages
            .iter()
            .all(|message| !message.content.contains(HANDOFF))
    );
}

#[tokio::test]
async fn research_report_is_withheld_if_a_read_source_changes_before_handoff() {
    let root = tempfile::tempdir().unwrap();
    let model = Arc::new(FixtureModel {
        change_source_on_report: Some(root.path().join(LEFT)),
        ..Default::default()
    });
    let runtime = setup(root.path(), model.clone(), 4, ResearchMode::Dynamic).await;
    let mut events = runtime.handle().subscribe();
    runtime
        .handle()
        .user_message("Trace the interface.".into())
        .await
        .unwrap();
    let seen = collect_until(&mut events, |event| {
        matches!(event, RuntimeEvent::TurnCompleted)
    })
    .await;
    assert!(seen.iter().any(|event| matches!(
        event,
        RuntimeEvent::ResearchStopped {
            child_decisions: 3,
            reason: ResearchStopReason::SourceVersionChanged,
            ..
        }
    )));
    runtime.shutdown().await.unwrap();
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    assert!(
        requests[3]
            .messages
            .iter()
            .all(|message| !message.content.contains(HANDOFF))
    );
}

#[tokio::test]
async fn later_parent_decisions_retain_only_current_research_reports() {
    for change_source in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let model = Arc::new(FixtureModel {
            parent_read: true,
            change_source_during_parent: change_source.then(|| root.path().join(LEFT)),
            ..Default::default()
        });
        let runtime = setup(root.path(), model.clone(), 5, ResearchMode::Sequential).await;
        let mut events = runtime.handle().subscribe();
        runtime
            .handle()
            .user_message("Trace the interface and verify the implementation.".into())
            .await
            .unwrap();
        let seen = collect_until(&mut events, |event| {
            matches!(event, RuntimeEvent::TurnCompleted)
        })
        .await;
        runtime.shutdown().await.unwrap();
        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 5);
        assert!(
            seen.iter()
                .any(|event| matches!(event, RuntimeEvent::ToolFinished { .. }))
        );
        let has_report = |request: &ModelRequest| {
            request
                .messages
                .iter()
                .any(|message| message.content.starts_with(HANDOFF))
        };
        assert!(has_report(&requests[3]));
        assert_eq!(has_report(&requests[4]), !change_source);
    }
}

#[tokio::test]
async fn cancelled_child_keeps_its_late_cost_without_resuming_the_parent() {
    let root = tempfile::tempdir().unwrap();
    let model = Arc::new(FixtureModel {
        gate_child: true,
        ..Default::default()
    });
    let runtime = setup(root.path(), model.clone(), 4, ResearchMode::Sequential).await;
    let mut events = runtime.handle().subscribe();
    runtime
        .handle()
        .user_message("Trace the interface.".into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), model.child_entered.notified())
        .await
        .unwrap();
    let cancellation = tokio::time::timeout(Duration::from_secs(2), runtime.handle().cancel_turn())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(cancellation, TurnCancelAck::Cancelled { .. }));
    let op = model.requests.lock().unwrap()[0]
        .attempt_observer
        .as_ref()
        .unwrap()
        .operation_id()
        .unwrap();
    model.release_child.notify_one();
    let seen = collect_until(&mut events, |event| {
        matches!(
            event,
            RuntimeEvent::ModelUsed {
                usage: Some(usage),
                ..
            } if usage.attempt_accounting.as_ref().is_some_and(|attempt| {
                attempt.operation_id == op && attempt.complete()
            })
        )
    })
    .await;
    assert!(seen.iter().any(|event| matches!(
        event,
        RuntimeEvent::ResearchStopped {
            operation_id: Some(child_operation),
            child_decisions: 1,
            reason: ResearchStopReason::TurnInterrupted {
                cancellation: TurnCancellationReason::Requested,
            },
            ..
        } if *child_operation == op
    )));
    runtime.shutdown().await.unwrap();
    assert_eq!(model.requests.lock().unwrap().len(), 1);
    assert!(!root.path().join("must-not-exist.txt").exists());
}

#[tokio::test]
async fn child_output_limit_retains_only_verified_read_coverage_and_settles() {
    let root = tempfile::tempdir().unwrap();
    let model = Arc::new(FixtureModel {
        output_limit: Some(OutputLimitSettlement::Physical),
        ..Default::default()
    });
    let runtime = setup(root.path(), model.clone(), 4, ResearchMode::Sequential).await;
    let handle = runtime.handle();
    let run_id = handle.run_id();
    let mut events = handle.subscribe();
    handle
        .user_message("Trace the interface.".into())
        .await
        .unwrap();
    collect_until(&mut events, |event| {
        matches!(event, RuntimeEvent::TurnCompleted)
    })
    .await;
    runtime.shutdown().await.unwrap();

    let op = {
        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 4);
        assert!(requests[3].metadata["research_round"].is_null());
        let handoff = requests[3]
            .messages
            .iter()
            .find(|message| message.content.starts_with(HANDOFF))
            .expect("the parent receives verified evidence after a settled output limit");
        assert_eq!(handoff.role, ModelRole::User);
        assert!(handoff.content.contains("Partial (model_output_limit)"));
        assert!(handoff.content.contains("findings are unresolved"));
        for path in [LEFT, RIGHT] {
            let revision = agent_contracts::ContentDigest::sha256_bytes(
                &std::fs::read(root.path().join(path)).unwrap(),
            );
            assert!(
                handoff
                    .content
                    .contains(&json!([path, revision, 1, 1, false]).to_string())
            );
        }
        assert!(handoff.content.contains("Windows shown: 2/2"));
        for secret in [
            "PRIVATE_BODY",
            "PRIVATE_PROVIDER_DETAIL",
            "outside.txt",
            "Child conclusion",
        ] {
            assert!(!handoff.content.contains(secret));
        }
        requests[2]
            .attempt_observer
            .as_ref()
            .unwrap()
            .operation_id()
            .unwrap()
    };
    let journal = FileEventJournal::open(root.path().join("research-journal"))
        .await
        .unwrap();
    let (rows, complete) = journal.read_tail(run_id, 256).await.unwrap().unwrap();
    assert!(complete);
    let reasons: Vec<_> = rows
        .into_iter()
        .filter(|row| matches!(row.event, RuntimeEvent::ResearchStopped { .. }))
        .map(|row| serde_json::to_value(row.event).unwrap())
        .collect();
    assert_eq!(reasons.len(), 1);
    let fact = &reasons[0];
    assert_eq!(fact["type"], "research_stopped");
    assert_eq!(fact["operation_id"], json!(op));
    assert_eq!(fact["child_decisions"], 3);
    assert_eq!(
        fact["reason"],
        json!({
            "kind": "model_failed",
            "class": RuntimeFailureClass::ModelOutputLimit,
            "usage_covers_dispatch": true,
        })
    );
    assert!(!fact.to_string().contains("PRIVATE_PROVIDER_DETAIL"));
}

#[tokio::test]
async fn output_limited_child_requires_physical_settlement_and_current_sources_for_handoff() {
    for (settlement, change_source) in [
        (OutputLimitSettlement::Physical, true),
        (OutputLimitSettlement::CountersOnly, false),
    ] {
        let root = tempfile::tempdir().unwrap();
        let model = Arc::new(FixtureModel {
            output_limit: Some(settlement),
            change_source_on_report: change_source.then(|| root.path().join(LEFT)),
            ..Default::default()
        });
        let runtime = setup(root.path(), model.clone(), 4, ResearchMode::Sequential).await;
        let mut events = runtime.handle().subscribe();
        runtime
            .handle()
            .user_message("Trace the interface.".into())
            .await
            .unwrap();
        let seen = collect_until(&mut events, |event| {
            matches!(event, RuntimeEvent::TurnCompleted)
        })
        .await;
        runtime.shutdown().await.unwrap();
        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 4, "the child is not retried");
        assert!(
            requests[3]
                .messages
                .iter()
                .all(|message| !message.content.starts_with(HANDOFF))
        );
        assert_eq!(
            seen.iter().any(|event| matches!(
                event,
                RuntimeEvent::ResearchStopped {
                    reason: ResearchStopReason::SourceVersionChanged,
                    ..
                }
            )),
            change_source
        );
    }
}

#[tokio::test]
async fn unconfirmed_child_output_limit_cannot_resume_from_read_coverage() {
    let root = tempfile::tempdir().unwrap();
    let model = Arc::new(FixtureModel {
        output_limit: Some(OutputLimitSettlement::Unconfirmed),
        ..Default::default()
    });
    let runtime = setup(root.path(), model.clone(), 4, ResearchMode::Sequential).await;
    let mut events = runtime.handle().subscribe();
    runtime
        .handle()
        .user_message("Trace the interface.".into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut stopped = false;
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::ResearchStopped {
                    reason:
                        ResearchStopReason::ModelFailed {
                            class: RuntimeFailureClass::ModelOutputLimit,
                            usage_covers_dispatch: false,
                        },
                    ..
                } => stopped = true,
                RuntimeEvent::TurnFailed { .. } => {
                    assert!(stopped);
                    break;
                }
                RuntimeEvent::TurnCompleted => panic!("unconfirmed work cannot complete"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    runtime.shutdown().await.unwrap();
    assert_eq!(model.requests.lock().unwrap().len(), 3);
}
