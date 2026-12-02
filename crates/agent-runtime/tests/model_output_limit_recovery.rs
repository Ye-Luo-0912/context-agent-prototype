//! Offline model + real Actor/Core/builtins. Truncated calls never dispatch;
//! regeneration stays in the same turn/task and original decision budget.
use agent_contracts::{
    AgentError, AgentResult, ModelCapabilities, ModelChunk, ModelEventSink, ModelOutput,
    ModelProtocolErrorKind, ModelRequest, ModelTransport, ModelUsage, RuntimeEvent,
    RuntimeFailureClass, ToolCall,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{AutonomousExecutionPolicy, ModuleHost, RuntimeInstance, RuntimeServices};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::json;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

#[derive(Clone, Copy)]
enum Mode {
    Recover,
    AlwaysLimit,
    MalformedOnce,
    MalformedTwice,
    LimitThenMalformed,
    MalformedAlways,
    MalformedUnknownUsage,
    Transport,
    Cancel,
}

struct Model {
    mode: Mode,
    requests: Mutex<Vec<ModelRequest>>,
    recovering: tokio::sync::Notify,
}

impl Model {
    fn new(mode: Mode) -> Self {
        Self {
            mode,
            requests: Mutex::new(vec![]),
            recovering: Default::default(),
        }
    }
    async fn respond(
        &self,
        request: ModelRequest,
        sink: Option<&dyn ModelEventSink>,
    ) -> AgentResult<ModelOutput> {
        let cancel = request.cancel.clone();
        let step = {
            let mut rows = self.requests.lock().unwrap();
            let step = rows.len();
            rows.push(request);
            step
        };
        if matches!(self.mode, Mode::Transport) {
            return Err(AgentError::Transport {
                retryable: false,
                message: "unrelated transport failure".into(),
            });
        }
        if matches!(self.mode, Mode::Cancel) && step > 0 {
            self.recovering.notify_one();
            cancel.cancelled().await;
            return Err(AgentError::Cancelled);
        }
        let malformed = matches!(
            self.mode,
            Mode::MalformedAlways | Mode::MalformedUnknownUsage
        ) || matches!(self.mode, Mode::MalformedOnce) && step == 1
            || matches!(self.mode, Mode::MalformedTwice) && matches!(step, 1 | 2)
            || matches!(self.mode, Mode::LimitThenMalformed) && step == 2;
        if matches!(self.mode, Mode::AlwaysLimit | Mode::Cancel) || step == 1 || malformed {
            if let Some(sink) = sink {
                sink.on_chunk(ModelChunk::ToolCallDelta {
                    call_id: "truncated-write".into(),
                    name: Some("fs.write".into()),
                    arguments_delta: r#"{"path":"danger.txt","content":"PARTIAL"#.into(),
                })
                .await?;
            }
            let error = if malformed {
                AgentError::ModelProtocol {
                    kind: ModelProtocolErrorKind::MalformedToolCall,
                    message: "arguments contain a duplicate path".into(),
                }
            } else {
                AgentError::ModelOutputLimit {
                    reason: "max_output_tokens".into(),
                }
            };
            if matches!(self.mode, Mode::MalformedUnknownUsage) {
                return Err(error);
            }
            return Err(AgentError::failed_with_usage(
                ModelUsage {
                    input_tokens: Some(7),
                    output_tokens: Some(64),
                    cached_input_tokens: Some(0),
                    attempts: 1,
                    ..Default::default()
                },
                error,
            ));
        }
        let write_next = step == 0
            || step
                == if matches!(self.mode, Mode::MalformedTwice | Mode::LimitThenMalformed) {
                    3
                } else {
                    2
                };
        Ok(ModelOutput {
            content: if !write_next {
                "done; operator review remains open".into()
            } else {
                String::new()
            },
            tool_calls: if write_next {
                vec![ToolCall {
                    id: format!("safe-{step}"),
                    name: "fs.write".into(),
                    arguments: json!({"path":if step==0 {"before.txt"} else {"after.txt"},"content":"COMPLETE"}),
                }]
            } else {
                vec![]
            },
            usage: Default::default(),
            response_state: None,
        })
    }
}

#[async_trait::async_trait]
impl ModelTransport for Model {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            tool_calls: true,
            context_window: Some(16_000),
            max_output_tokens: 512,
            ..Default::default()
        }
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        self.respond(request, None).await
    }
    async fn complete_stream(
        &self,
        request: ModelRequest,
        sink: &dyn ModelEventSink,
    ) -> AgentResult<ModelOutput> {
        self.respond(request, Some(sink)).await
    }
}

async fn setup(
    path: &std::path::Path,
    model: Arc<Model>,
    rounds: usize,
    autonomous: bool,
) -> RuntimeInstance {
    let workspace = Arc::new(agent_workspace::Workspace::open(path).await.unwrap());
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig {
            max_tool_rounds: rounds,
            ..Default::default()
        },
        Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
        model,
        Arc::new(tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap()),
        Arc::new(PolicyApprovalGate::permissive()),
        None,
        agent_runtime::AuthorityRecoveryServices::new(
            Arc::new(
                agent_storage::FileOperationJournal::open(path.join("operations.jsonl"))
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
    let instance = RuntimeInstance::spawn(host, services);
    instance.start().await.unwrap();
    if autonomous {
        instance
            .handle()
            .enable_autonomous_execution(AutonomousExecutionPolicy {
                max_final_reviews: 2,
                max_duration_ms: 60_000,
            })
            .await
            .unwrap();
    }
    instance
        .handle()
        .set_focus("ORIGINAL_GOAL".into())
        .await
        .unwrap();
    instance
}

async fn run(instance: &RuntimeInstance) -> Vec<RuntimeEvent> {
    let mut rx = instance.handle().subscribe();
    instance
        .handle()
        .user_message("Keep ORIGINAL_GOAL and write only authorized complete files".into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut events = vec![];
        loop {
            let event = rx.recv().await.unwrap().event;
            let done = matches!(
                event,
                RuntimeEvent::TurnCompleted
                    | RuntimeEvent::TurnFailed { .. }
                    | RuntimeEvent::TurnCancelled { .. }
            );
            events.push(event);
            if done {
                return events;
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn output_limit_keeps_task_and_prior_work_discards_partial_call_and_regenerates() {
    assert_rejected_response_recovers(Mode::Recover, "MODEL OUTPUT LIMIT RECOVERY").await;
}

#[tokio::test]
async fn malformed_tool_arguments_recover_without_losing_the_accepted_prefix() {
    assert_rejected_response_recovers(Mode::MalformedOnce, "MODEL TOOL CALL RECOVERY").await;
}

#[tokio::test]
async fn repeated_settled_format_failure_can_reach_the_final_answer_in_the_same_task() {
    assert_two_settled_rejections_recover(Mode::MalformedTwice, "MODEL TOOL CALL RECOVERY").await;
}

#[tokio::test]
async fn limit_then_malformed_tool_arguments_recover_in_the_same_task() {
    assert_two_settled_rejections_recover(Mode::LimitThenMalformed, "MODEL OUTPUT LIMIT RECOVERY")
        .await;
}

async fn assert_two_settled_rejections_recover(mode: Mode, first_recovery: &str) {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Model::new(mode));
    let instance = setup(dir.path(), model.clone(), 8, true).await;
    let events = run(&instance).await;
    let checkpoint = instance.checkpoint().await.unwrap();
    instance.shutdown().await.unwrap();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, RuntimeEvent::TurnCompleted))
    );
    assert!(!dir.path().join("danger.txt").exists());
    assert_eq!(
        std::fs::read_to_string(dir.path().join("after.txt")).unwrap(),
        "COMPLETE"
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, RuntimeEvent::ToolStarted { .. }))
            .count(),
        2
    );
    assert_eq!(
        events
            .iter()
            .filter(
                |e| matches!(e, RuntimeEvent::ModelUsed { usage: Some(usage), .. }
        if usage.input_tokens == Some(7) && usage.output_tokens == Some(64))
            )
            .count(),
        2
    );
    let requests = model.requests.lock().unwrap();
    let budget = checkpoint.tasks.tasks[0]
        .resume
        .autonomous_budget
        .as_ref()
        .unwrap();
    assert_eq!(budget.decision_limit, 8);
    assert_eq!(budget.decisions_used, requests.len());
    assert!((5..=7).contains(&requests.len()));
    assert_eq!(requests[2].metadata["runtime_serial_tool_recovery"], true);
    assert_eq!(requests[3].metadata["runtime_serial_tool_recovery"], true);
    assert!(
        requests[0]
            .metadata
            .get("runtime_serial_tool_recovery")
            .is_none()
    );
    assert!(
        requests[4]
            .metadata
            .get("runtime_serial_tool_recovery")
            .is_none()
    );
    assert!(
        requests[2]
            .messages
            .iter()
            .any(|m| m.content.contains(first_recovery))
    );
    assert!(
        requests[3]
            .messages
            .iter()
            .any(|m| m.content.contains("MODEL TOOL CALL RECOVERY"))
    );
    assert!(
        requests
            .iter()
            .all(|r| r.metadata["task_id"] == requests[0].metadata["task_id"])
    );
}

async fn assert_rejected_response_recovers(mode: Mode, recovery_note: &str) {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Model::new(mode));
    let instance = setup(dir.path(), model.clone(), 8, false).await;
    let events = run(&instance).await;
    let checkpoint = instance.checkpoint().await.unwrap();
    instance.shutdown().await.unwrap();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, RuntimeEvent::TurnCompleted))
    );
    assert!(!events.iter().any(|e| matches!(
        e,
        RuntimeEvent::TurnFailed { .. } | RuntimeEvent::Failure { .. }
    )));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("before.txt")).unwrap(),
        "COMPLETE"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("after.txt")).unwrap(),
        "COMPLETE"
    );
    assert!(!dir.path().join("danger.txt").exists());
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, RuntimeEvent::ToolStarted { .. }))
            .count(),
        2
    );
    assert_eq!(events.iter().filter(|e|matches!(e,RuntimeEvent::ModelUsed {usage:Some(usage),..} if usage.input_tokens==Some(7)&&usage.output_tokens==Some(64))).count(),1);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    let text = requests[2]
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains(recovery_note));
    assert!(text.contains("ORIGINAL_GOAL"));
    assert!(text.contains("before.txt"));
    assert!(!text.contains("PARTIAL"));
    let planned = events
        .iter()
        .filter_map(|event| match event {
            RuntimeEvent::ToolSurfacePlanned { report } => Some(report),
            _ => None,
        })
        .nth(2)
        .unwrap();
    assert_eq!(
        planned.estimated_input_tokens,
        agent_runtime::budget::model_message_tokens(&requests[2].messages)
            + agent_runtime::budget::approx_layer_tokens(&requests[2].tools)
    );
    assert!(
        requests
            .iter()
            .all(|r| r.metadata["task_id"] == requests[0].metadata["task_id"])
    );
    checkpoint.validate().unwrap();
    assert_eq!(
        serde_json::to_value(&checkpoint.tasks.tasks[0].resume.model_output_recovery).unwrap(),
        json!({"attempts":1,"consecutive":0})
    );
    assert!(checkpoint.tasks.completed.is_empty());
}

#[tokio::test]
async fn autonomous_output_budget_precedes_first_dispatch_and_is_priced_after_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Model::new(Mode::Recover));
    let instance = setup(dir.path(), model.clone(), 8, true).await;
    let events = run(&instance).await;
    instance.shutdown().await.unwrap();
    let requests = model.requests.lock().unwrap();
    assert!(requests.len() >= 4);
    for request in requests.iter() {
        let notes = request
            .messages
            .iter()
            .filter(|message| {
                message
                    .content
                    .contains("MODEL OUTPUT BUDGET max_tokens=512 target_new_text_chars=128")
            })
            .collect::<Vec<_>>();
        assert_eq!(notes.len(), 1);
        assert!(notes[0].content.contains("not a tokenizer guarantee"));
    }
    assert!(
        !requests[0]
            .messages
            .iter()
            .any(|message| message.content.contains("MODEL OUTPUT LIMIT RECOVERY"))
    );
    assert!(
        requests[2]
            .messages
            .iter()
            .any(|message| message.content.contains("MODEL OUTPUT LIMIT RECOVERY"))
    );
    let plans = events
        .iter()
        .filter_map(|event| match event {
            RuntimeEvent::ToolSurfacePlanned { report } => Some(report),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(plans.len(), requests.len());
    for (plan, request) in plans.iter().zip(requests.iter()) {
        assert_eq!(
            plan.estimated_input_tokens,
            agent_runtime::budget::model_message_tokens(&request.messages)
                + agent_runtime::budget::approx_layer_tokens(&request.tools)
        );
    }
    assert!(!dir.path().join("danger.txt").exists());
}

#[tokio::test]
async fn output_limit_recovery_is_bounded_and_respects_original_round_limit() {
    assert_rejection_budget(
        Mode::AlwaysLimit,
        RuntimeFailureClass::ModelOutputLimit,
        &[(20, 4), (2, 2)],
    )
    .await;
}

#[tokio::test]
async fn malformed_recovery_is_bounded_and_requires_spare_budget_and_known_usage() {
    assert_rejection_budget(
        Mode::MalformedAlways,
        RuntimeFailureClass::ModelOutputFormat,
        &[(20, 3), (2, 2), (1, 1)],
    )
    .await;
    assert_rejection_budget(
        Mode::MalformedUnknownUsage,
        RuntimeFailureClass::ModelOutputFormat,
        &[(20, 1)],
    )
    .await;
}

async fn assert_rejection_budget(
    mode: Mode,
    terminal_class: RuntimeFailureClass,
    budgets: &[(usize, usize)],
) {
    for &(rounds, expected) in budgets {
        let dir = tempfile::tempdir().unwrap();
        let model = Arc::new(Model::new(mode));
        let instance = setup(dir.path(), model.clone(), rounds, true).await;
        let events = run(&instance).await;
        let checkpoint = instance.checkpoint().await.unwrap();
        instance.shutdown().await.unwrap();
        assert!(events.iter().any(|e| matches!(
            e,
            RuntimeEvent::TurnFailed { class, .. } if *class == terminal_class
        )));
        assert_eq!(model.requests.lock().unwrap().len(), expected);
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, RuntimeEvent::ToolStarted { .. }))
        );
        let budget = checkpoint.tasks.tasks[0]
            .resume
            .autonomous_budget
            .as_ref()
            .unwrap();
        assert_eq!(budget.decision_limit, rounds);
        assert_eq!(budget.decisions_used, expected);
        checkpoint.validate().unwrap();
        assert!(checkpoint.tasks.completed.is_empty());
    }
}

#[tokio::test]
async fn unrelated_transport_failure_does_not_enter_output_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Model::new(Mode::Transport));
    let instance = setup(dir.path(), model.clone(), 8, false).await;
    let events = run(&instance).await;
    assert_eq!(model.requests.lock().unwrap().len(), 1);
    assert!(events.iter().any(|e| matches!(
        e,
        RuntimeEvent::TurnFailed {
            class: RuntimeFailureClass::ProviderTransport,
            ..
        }
    )));
    instance.shutdown().await.unwrap();
}

#[tokio::test]
async fn cancellation_during_recovery_stops_new_decisions() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Model::new(Mode::Cancel));
    let instance = setup(dir.path(), model.clone(), 8, false).await;
    let old_checkpoint = instance.checkpoint().await.unwrap();
    instance
        .handle()
        .user_message("ORIGINAL_GOAL".into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), model.recovering.notified())
        .await
        .unwrap();
    instance.handle().cancel_turn().await.unwrap();
    assert_eq!(model.requests.lock().unwrap().len(), 2);
    let checkpoint = instance.checkpoint().await.unwrap();
    checkpoint.validate().unwrap();
    assert!(
        checkpoint.tasks.tasks[0]
            .resume
            .model_output_recovery
            .is_some()
    );
    assert!(checkpoint.tasks.completed.is_empty());
    instance.restore(old_checkpoint).await.unwrap();
    let restored = instance.checkpoint().await.unwrap();
    assert_eq!(
        restored.tasks.tasks[0].resume.model_output_recovery,
        checkpoint.tasks.tasks[0].resume.model_output_recovery
    );
    instance.shutdown().await.unwrap();
}
