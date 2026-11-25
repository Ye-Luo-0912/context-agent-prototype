//! Exercise final Context trimming through the real actor, with local reads/model.
use agent_contracts::*;
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{ModuleHost, RuntimeInstance, RuntimeServices};
use serde_json::json;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;

const DIRECTIVE: &str = "Read a.txt and report the exact evidence for operator review.";
const RESERVE: usize = 256;
const WIDE_WINDOW: usize = 30_000;
const HISTORICAL_BODY: &str = "CONTEXT_HISTORICAL_BODY_MUST_NOT_REAPPEAR";

struct Model {
    next_window: usize,
    extra_list: bool,
    requests: Mutex<Vec<ModelRequest>>,
}
#[async_trait::async_trait]
impl ModelTransport for Model {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            context_window: Some(if self.requests.lock().unwrap().is_empty() {
                WIDE_WINDOW
            } else {
                self.next_window
            }),
            max_output_tokens: RESERVE,
            ..Default::default()
        }
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let round = {
            let mut requests = self.requests.lock().unwrap();
            let round = requests.len();
            requests.push(request);
            round
        };
        assert!(round < 2, "the fixture has exactly one read and one answer");
        let mut tool_calls = Vec::new();
        if round == 0 {
            tool_calls.push(ToolCall {
                id: "read-current".into(),
                name: "fs.read".into(),
                arguments: json!({"path":"a.txt"}),
            });
            if self.extra_list {
                tool_calls.push(ToolCall {
                    id: "list-unrelated".into(),
                    name: "fs.list".into(),
                    arguments: json!({"path":"bulk"}),
                });
            }
        }
        Ok(ModelOutput {
            content: if round == 0 {
                String::new()
            } else {
                "Evidence is ready for operator review.".into()
            },
            tool_calls,
            usage: Default::default(),
            response_state: None,
        })
    }
}

/// Keep the production fs.read formatter, facts and actual Core dispatch.
struct Reader(tool_runtime::BuiltinToolDispatcher);
#[async_trait::async_trait]
impl ToolDispatcher for Reader {
    fn specs(&self) -> Vec<ToolSpec> {
        self.0
            .specs()
            .into_iter()
            .filter(|tool| matches!(tool.name.as_str(), "fs.read" | "fs.list"))
            .collect()
    }
    fn execution_facts(&self, output: &ToolOutput) -> ToolExecutionFacts {
        self.0.execution_facts(output)
    }
    async fn execute(&self, request: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
        self.0.execute(request).await
    }
}

struct Preview {
    windows: Vec<FileBodyWindow>,
    has_body: bool,
}
struct Context {
    item_ids: Vec<ContextItemId>,
    different_revision: bool,
    read: Mutex<Option<ToolOutput>>,
    previews: Mutex<Vec<Preview>>,
    acks: Mutex<Vec<ContextConsumptionAck>>,
    serial: AtomicUsize,
}
#[async_trait::async_trait]
impl ContextEngine for Context {
    async fn ingest(&self, ingress: ContextIngress) -> AgentResult<()> {
        if let ContextIngress::ToolObservation { output, .. } = ingress
            && output.tool_name == "fs.read"
        {
            *self.read.lock().unwrap() = Some(output);
        }
        Ok(())
    }
    async fn maintain(
        &self,
        _trigger: ContextMaintenanceTrigger,
    ) -> AgentResult<ContextMaintenanceReport> {
        Ok(Default::default())
    }
    async fn materialize(&self, query: ContextQuery) -> AgentResult<MaterializedContext> {
        let read = self.read.lock().unwrap().clone();
        self.previews.lock().unwrap().push(Preview {
            windows: query.hints.visible_body_windows,
            has_body: read.is_some(),
        });
        let mut frame = MaterializedContext {
            materialization_id: self.serial.fetch_add(1, Ordering::SeqCst) as u64 + 1,
            ..Default::default()
        };
        if let Some(read) = read {
            for item_id in &self.item_ids {
                let content = format!("{HISTORICAL_BODY}\n{}", "historical detail ".repeat(300));
                let item = MaterializedItem {
                    item_id: *item_id,
                    kind: ContextKind::FileObservation,
                    scope: ContextScope::Task,
                    attention: AttentionState::Active,
                    semantic: SemanticState::Live,
                    retention: ContextRetention::Working,
                    content,
                    source: Some("tool:fs.read".into()),
                    file_path: Some("a.txt".into()),
                    file_revision: Some(if self.different_revision {
                        ContentDigest::sha256_bytes(b"a different old revision").to_string()
                    } else {
                        read.metadata["revision"].as_str().unwrap().into()
                    }),
                    file_start_line: None,
                    file_end_line: None,
                    partial_body: false,
                };
                frame.approx_tokens += tokens::approx_tokens(&item.content);
                frame.selected.push(ContextSelection {
                    item_id: *item_id,
                    approx_tokens: tokens::approx_tokens(&item.content),
                    reason: "fixture required historical file observation".into(),
                    ..Default::default()
                });
                frame.items.push(item);
                frame.required_item_ids.push(*item_id);
            }
        }
        Ok(frame)
    }
    async fn acknowledge_consumption(&self, ack: ContextConsumptionAck) -> AgentResult<()> {
        self.acks.lock().unwrap().push(ack);
        Ok(())
    }
    async fn open_scope(&self, _kind: ScopeKind, _parent: Option<ScopeId>) -> AgentResult<ScopeId> {
        Ok(ScopeId::new())
    }
    async fn close_scope(&self, _scope: ScopeId) -> AgentResult<Vec<ContextStateTransition>> {
        Ok(vec![])
    }
    async fn diagnostics(&self) -> AgentResult<ContextDiagnostics> {
        Ok(Default::default())
    }
    async fn inspect(&self, _limit: usize) -> AgentResult<Vec<ContextItemSummary>> {
        Ok(vec![])
    }
    async fn checkpoint(&self) -> AgentResult<serde_json::Value> {
        Ok(serde_json::Value::Null)
    }
    async fn restore(&self, _data: serde_json::Value) -> AgentResult<()> {
        Ok(())
    }
}

struct Observed {
    context: Arc<Context>,
    requests: Vec<ModelRequest>,
    events: Vec<RuntimeEvent>,
    text: String,
}
async fn scenario(window: usize, different_revision: bool, rows: usize) -> Observed {
    scenario_with_list(window, different_revision, rows, false).await
}

async fn scenario_with_list(
    window: usize,
    different_revision: bool,
    rows: usize,
    extra_list: bool,
) -> Observed {
    let dir = tempfile::tempdir().unwrap();
    let text = format!(
        "ACTUAL_CURRENT_FILE_BODY\n{}\n",
        "current bytes ".repeat(64)
    );
    std::fs::write(dir.path().join("a.txt"), &text).unwrap();
    if extra_list {
        let bulk = dir.path().join("bulk");
        std::fs::create_dir(&bulk).unwrap();
        for index in 0..100 {
            let name = format!("file-{index:03}-{}.log", "unrelated-list-entry-".repeat(4));
            std::fs::write(bulk.join(name), b"").unwrap();
        }
    }
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let model = Arc::new(Model {
        next_window: window,
        extra_list,
        requests: Mutex::new(vec![]),
    });
    let context = Arc::new(Context {
        item_ids: (0..rows).map(|_| ContextItemId::new()).collect(),
        different_revision,
        read: Mutex::new(None),
        previews: Mutex::new(vec![]),
        acks: Mutex::new(vec![]),
        serial: AtomicUsize::new(0),
    });
    let tools = tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap();
    let services = RuntimeServices::new(
        CoreAuthorityConfig {
            host_policies: Some(Arc::new(tool_runtime::BuiltinToolPolicies)),
            ..Default::default()
        },
        context.clone(),
        model.clone(),
        Arc::new(Reader(tools)),
        Arc::new(PolicyApprovalGate::read_only()),
        None,
    )
    .with_artifact_workspace(workspace.clone())
    .with_resource_version_oracle(workspace);
    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let runtime = RuntimeInstance::spawn(host, services);
    runtime.start().await.unwrap();
    runtime.handle().set_focus(DIRECTIVE.into()).await.unwrap();
    let mut receiver = runtime.handle().subscribe();
    runtime
        .handle()
        .user_message(DIRECTIVE.into())
        .await
        .unwrap();
    let events = tokio::time::timeout(Duration::from_secs(30), async {
        let mut events = vec![];
        loop {
            let event = receiver.recv().await.unwrap().event;
            let terminal = matches!(
                event,
                RuntimeEvent::TurnCompleted
                    | RuntimeEvent::TurnFailed { .. }
                    | RuntimeEvent::RecoveryRequired
            );
            events.push(event);
            if terminal {
                break events;
            }
        }
    })
    .await
    .unwrap();
    let checkpoint = runtime.checkpoint().await.unwrap();
    runtime.shutdown().await.unwrap();
    assert!(checkpoint.tasks.completed.is_empty());
    let requests = model.requests.lock().unwrap().clone();
    Observed {
        context,
        requests,
        events,
        text,
    }
}

fn input_tokens(request: &ModelRequest) -> usize {
    tokens::approx_tokens(&serde_json::to_string(&request.messages).unwrap())
        + tokens::approx_tokens(&serde_json::to_string(&request.tools).unwrap())
}
fn narrowed_window(calibration: &Observed) -> usize {
    assert!(
        calibration.requests[1].messages.iter().any(|message| {
            message
                .content
                .contains(&format!("id={}", calibration.context.item_ids[0]))
        }),
        "the wide calibration request must retain the Context descriptor"
    );
    assert!(
        calibration.requests[1]
            .messages
            .iter()
            .all(|message| !message.content.contains(HISTORICAL_BODY)),
        "calibration must prove the historical body already collapsed to a descriptor"
    );
    input_tokens(&calibration.requests[1]) + RESERVE - 50
}
fn repacks(observed: &Observed) -> usize {
    observed.events.iter().filter(|event| {
        matches!(event, RuntimeEvent::Warning { message } if message.contains("input preparation repack"))
    }).count()
}

#[tokio::test]
async fn trimming_a_required_descriptor_keeps_actual_protocol_coverage_without_repacking() {
    let calibration = scenario(WIDE_WINDOW, false, 8).await;
    let window = narrowed_window(&calibration);
    let observed = scenario(window, false, 8).await;
    assert!(
        observed
            .events
            .iter()
            .any(|event| matches!(event, RuntimeEvent::TurnCompleted)),
        "covered evidence must keep the local turn sendable: {:?}",
        observed.events
    );
    assert_eq!(observed.requests.len(), 2);
    assert_eq!(
        observed.context.previews.lock().unwrap().len(),
        2,
        "one materialization per model decision; removing a covered descriptor must not shrink the protocol tail"
    );
    assert_eq!(repacks(&observed), 0);
    assert!(observed.events.iter().all(|event| {
        !matches!(event, RuntimeEvent::ContextDegraded { required_misses, .. } if !required_misses.is_empty())
    }));
    let request = &observed.requests[1];
    assert!(input_tokens(request) <= window - RESERVE);
    assert!(request.messages.iter().any(|message| {
        message.tool_call_id.as_deref() == Some("read-current")
            && message.content.contains("ACTUAL_CURRENT_FILE_BODY")
    }));
    assert!(
        observed.context.item_ids.iter().any(|id| request
            .messages
            .iter()
            .all(|message| !message.content.contains(&format!("id={id}")))),
        "the final guard must actually remove a required Context descriptor"
    );
    assert!(
        request
            .messages
            .iter()
            .all(|message| !message.content.contains(HISTORICAL_BODY))
    );
    let previews = observed.context.previews.lock().unwrap();
    assert!(previews[1].has_body);
    assert!(visible_body_windows_cover(
        &previews[1].windows,
        "a.txt",
        Some(&ContentDigest::sha256_bytes(observed.text.as_bytes()).to_string()),
        None,
        None,
    ));
    let acks = observed.context.acks.lock().unwrap();
    assert_eq!(acks.len(), 2);
    assert!(acks[1].item_ids.len() < observed.context.item_ids.len());
    assert!(
        acks[1].item_ids.iter().all(|id| request
            .messages
            .iter()
            .any(|message| message.content.contains(&format!("id={id}")))),
        "a removed Context identity cannot receive a consumption acknowledgement"
    );
    assert!(visible_body_windows_cover(
        &acks[1].file_body_windows,
        "a.txt",
        Some(&ContentDigest::sha256_bytes(observed.text.as_bytes()).to_string()),
        None,
        None,
    ));
}

#[tokio::test]
async fn trimming_a_required_descriptor_preserves_actual_restored_body_coverage() {
    let calibration = scenario(WIDE_WINDOW, false, 1).await;
    // The additional listing shares the complete exchange with the read.
    // It makes the retained exchange exceed the measured provider window.
    // The checkpoint summary and one restored read still fit.
    let window = narrowed_window(&calibration) + 128;
    let observed = scenario_with_list(window, false, 1, true).await;
    assert!(
        observed
            .events
            .iter()
            .any(|event| matches!(event, RuntimeEvent::TurnCompleted)),
        "a restored body must satisfy the dropped descriptor: {:?}",
        observed.events
    );
    assert_eq!(observed.requests.len(), 2);
    assert_eq!(observed.context.previews.lock().unwrap().len(), 2);
    assert_eq!(repacks(&observed), 0);
    assert!(observed.events.iter().all(|event| !matches!(event, RuntimeEvent::ContextDegraded {required_misses, ..} if !required_misses.is_empty())));
    let request = &observed.requests[1];
    assert!(input_tokens(request) <= window - RESERVE);
    assert!(
        request
            .messages
            .iter()
            .all(|message| message.tool_call_id.as_deref() != Some("read-current")),
        "the fixed-layer planner must actually remove the original protocol exchange"
    );
    assert!(
        request
            .messages
            .iter()
            .any(|message| message.content.contains("ACTUAL_CURRENT_FILE_BODY"))
    );
    assert!(
        observed.events.iter().any(
            |event| matches!(event, RuntimeEvent::ProtocolBodyCacheStats {hit, ..} if *hit > 0)
        ),
        "the request must use the real cache restoration path"
    );
    let acks = observed.context.acks.lock().unwrap();
    assert_eq!(acks.len(), 2);
    assert!(acks[1].item_ids.is_empty());
    assert!(visible_body_windows_cover(
        &acks[1].file_body_windows,
        "a.txt",
        Some(&ContentDigest::sha256_bytes(observed.text.as_bytes()).to_string()),
        None,
        None
    ));
}

#[tokio::test]
async fn a_different_revision_still_reports_the_required_budget_exclusion() {
    let calibration = scenario(WIDE_WINDOW, false, 8).await;
    let window = narrowed_window(&calibration);
    let observed = scenario(window, true, 8).await;
    assert!(
        repacks(&observed) > 0,
        "real missing evidence keeps the bounded recovery path"
    );
    assert!(observed.events.iter().any(|event| {
        matches!(event, RuntimeEvent::ContextDegraded { required_misses, .. }
            if required_misses.iter().any(|miss| miss.reason == ContextMaterializationMissReason::BudgetExcluded
                && miss.identity.item_id.is_some_and(|id| observed.context.item_ids.contains(&id))))
    }), "another revision in the protocol cannot satisfy the removed historical body");
    assert!(
        observed.events.iter().any(|event| matches!(
            event,
            RuntimeEvent::TurnFailed {
                class: RuntimeFailureClass::InputBudget,
                ..
            }
        )) || observed.requests.get(1).is_some_and(|request| request
            .messages
            .iter()
            .any(|message| message.content.contains("BudgetExcluded")
                || message.content.contains("budget_excluded")))
    );
}
