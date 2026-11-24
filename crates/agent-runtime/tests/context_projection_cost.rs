//! Price duplicate native receipts through the real Context/assembler path.
//! The actor case also checks Core's actual durable edit and hint production.
use agent_contracts::*;
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{ModuleHost, PromptAssembler, RuntimeInstance, RuntimeServices};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const DIRECTIVE: &str = "continue editing a.txt";
const INDEPENDENT: &str = "INDEPENDENT_EVIDENCE";

fn edit_receipt() -> (ToolOutput, ToolExecutionFacts, String) {
    let text = "x".repeat(3500);
    let revision = ContentDigest::sha256_bytes(text.as_bytes()).to_string();
    let literal = serde_json::to_string(&text).unwrap();
    let header = "applied a.txt\nfull_text_utf8=";
    let output = ToolOutput {
        call_id: "edit".into(),
        tool_name: "edit.patch".into(),
        ok: true,
        summary: "patched".into(),
        model_content: format!("{header}{literal}\n"),
        artifact_ref: None,
        metadata: json!({"path":"a.txt","revision":revision}),
    };
    let facts = ToolExecutionFacts::from_resource_touches([("a.txt", Some(revision))])
        .with_mutation_bound(true)
        .with_observed_file_bodies(vec![RenderedFileBody {
            path: "a.txt".into(),
            revision: ContentDigest::sha256_bytes(text.as_bytes()).to_string(),
            json_start: header.len() as u32,
            json_end: (header.len() + literal.len()) as u32,
        }]);
    assert_eq!(observed_file_bodies(&output, &facts).len(), 1);
    let projected = format!(
        "applied a.txt\nfile_body_reference={}\n",
        json!({"source_call_id":"edit","path":"a.txt"})
    );
    (output, facts, projected)
}

async fn populated_engine(
    config: SimpleContextConfig,
    output: ToolOutput,
    facts: ToolExecutionFacts,
) -> (SimpleContextEngine, FocusState) {
    let engine = SimpleContextEngine::new(config);
    let focus = FocusState::for_task(TaskId::new(), DIRECTIVE);
    engine
        .ingest(ContextIngress::FocusChanged {
            focus: focus.clone(),
        })
        .await
        .unwrap();
    engine
        .ingest(ContextIngress::UserMessage {
            content: DIRECTIVE.into(),
        })
        .await
        .unwrap();
    engine
        .ingest(ContextIngress::ToolObservation {
            output: ToolOutput {
                call_id: "other".into(),
                tool_name: "shell.exec".into(),
                ok: true,
                summary: "useful independent observation".into(),
                model_content: format!("{INDEPENDENT} {}", "y".repeat(1600)),
                artifact_ref: None,
                metadata: json!({}),
            },
            scope_id: None,
            facts: Some(Box::new(
                ToolExecutionFacts::from_resource_touches([("b.txt", None)])
                    .with_mutation_bound(false),
            )),
        })
        .await
        .unwrap();
    engine
        .ingest(ContextIngress::ToolObservation {
            output,
            scope_id: None,
            facts: Some(Box::new(facts)),
        })
        .await
        .unwrap();
    (engine, focus)
}

async fn materialize(
    engine: &SimpleContextEngine,
    hints: ContextHints,
    budget_tokens: usize,
) -> MaterializedContext {
    engine
        .materialize(ContextQuery {
            current_input: DIRECTIVE.into(),
            budget_tokens,
            hints,
        })
        .await
        .unwrap()
}

fn receipt_selection<'a>(frame: &'a MaterializedContext, source: &str) -> &'a ContextSelection {
    frame
        .selected
        .iter()
        .find(|selection| selection.source.as_deref() == Some(source))
        .expect("the latest native receipt must remain selected")
}

#[tokio::test]
async fn projected_receipt_price_admits_independent_evidence_without_rewriting_storage() {
    let (output, facts, projected) = edit_receipt();
    let source = "tool:edit.patch";
    let cost =
        ContextReceiptProjectionCost::for_projection(source, &output.model_content, &projected)
            .unwrap();
    let (engine, focus) = populated_engine(
        SimpleContextConfig::default(),
        output.clone(),
        facts.clone(),
    )
    .await;
    let raw = materialize(&engine, ContextHints::default(), 10_000).await;
    let raw_price = receipt_selection(&raw, source).approx_tokens;
    let budget = raw_price + 100;
    let hints = ContextHints {
        visible_body_windows: observed_file_bodies(&output, &facts)
            .iter()
            .map(|body| body.window())
            .collect(),
        receipt_projection_costs: vec![cost],
        ..Default::default()
    };
    let tight = materialize(&engine, hints, budget).await;
    let projected_price = receipt_selection(&tight, source).approx_tokens;
    assert!(projected_price < raw_price);
    assert!(
        tight
            .items
            .iter()
            .any(|item| item.content.contains(INDEPENDENT))
    );
    assert!(
        tight
            .items
            .iter()
            .any(|item| item.content == output.model_content)
    );
    assert!(tight.approx_tokens <= budget);

    let mut turn = TurnFrame::new(DIRECTIVE);
    turn.push_tool_calls(vec![ToolCall {
        id: output.call_id.clone(),
        name: output.tool_name.clone(),
        arguments: json!({}),
    }]);
    turn.push_tool_result(output.clone(), None, facts);
    let assembler = PromptAssembler::new("local receipt-pricing fixture");
    let input = assembler.assemble(Some(&focus), None, None, &tight, &turn, vec![]);
    let messages = input.clone().into_messages();
    assert_eq!(
        messages
            .iter()
            .map(|message| message.content.matches("full_text_utf8=").count())
            .sum::<usize>(),
        1
    );
    assert!(input.context_frame.iter().any(|message| {
        message.content.contains(INDEPENDENT) && message.content.contains("file_body_reference=")
    }));
    let mut empty = tight.clone();
    empty.items.clear();
    let empty_input = assembler.assemble(Some(&focus), None, None, &empty, &turn, vec![]);
    let text_tokens = |messages: &[ModelMessage]| {
        messages
            .iter()
            .map(|message| tokens::approx_tokens(&message.content))
            .sum::<usize>()
    };
    let actual_marginal =
        text_tokens(&messages).saturating_sub(text_tokens(&empty_input.into_messages()));
    assert!(actual_marginal <= budget);
    println!(
        "CONTEXT_PROJECTED_PRICING={}",
        json!({"raw_receipt_tokens":raw_price,"projected_receipt_tokens":projected_price,
            "budget":budget,"final_item_marginal_tokens":actual_marginal,
            "independent_selected":true,"supplier_calls":0})
    );

    // Request-local information cannot discount the next query after the
    // original source has left that request. No consumption/storage change
    // is needed to restore the original conservative price.
    let source_left = materialize(&engine, ContextHints::default(), budget).await;
    assert_eq!(
        receipt_selection(&source_left, source).approx_tokens,
        raw_price
    );
    assert!(
        !source_left
            .items
            .iter()
            .any(|item| item.content.contains(INDEPENDENT))
    );
    assert!(
        source_left
            .items
            .iter()
            .any(|item| item.content == output.model_content)
    );
}

#[tokio::test]
async fn source_or_original_bytes_mismatch_cannot_borrow_another_receipts_price() {
    for different_source in [false, true] {
        let (mut output, facts, projected) = edit_receipt();
        let cost = ContextReceiptProjectionCost::for_projection(
            "tool:edit.patch",
            &output.model_content,
            &projected,
        )
        .unwrap();
        if different_source {
            output.tool_name = "edit.replace".into();
        } else {
            output
                .model_content
                .push_str("additional original receipt evidence\n");
        }
        let source = format!("tool:{}", output.tool_name);
        let (engine, _) =
            populated_engine(SimpleContextConfig::default(), output.clone(), facts).await;
        let hints = ContextHints {
            receipt_projection_costs: vec![cost],
            ..Default::default()
        };
        let frame = materialize(&engine, hints, 10_000).await;
        assert_eq!(
            receipt_selection(&frame, &source).approx_tokens,
            tokens::approx_tokens(&output.model_content)
        );
        assert!(
            frame
                .items
                .iter()
                .any(|item| item.content == output.model_content)
        );
    }
}

#[tokio::test]
async fn error_and_engine_clipped_receipts_keep_their_own_full_projection_price() {
    for clipped in [false, true] {
        let (mut output, facts, _) = edit_receipt();
        output.ok = clipped;
        let config = if clipped {
            SimpleContextConfig {
                max_item_chars: 2000,
                ..Default::default()
            }
        } else {
            SimpleContextConfig::default()
        };
        let (engine, _) = populated_engine(config, output, facts).await;
        let baseline = materialize(&engine, ContextHints::default(), 10_000).await;
        let item = baseline
            .items
            .iter()
            .find(|item| item.source.as_deref() == Some("tool:edit.patch"))
            .unwrap();
        assert_eq!(item.partial_body, clipped);
        assert_eq!(item.kind == ContextKind::Error, !clipped);
        // Deliberately match the actual ingested bytes, including the clip
        // marker: checking only the original hash would miss these guards.
        let cost = ContextReceiptProjectionCost::for_projection(
            "tool:edit.patch",
            &item.content,
            "file_body_reference=fixture",
        )
        .unwrap();
        let frame = materialize(
            &engine,
            ContextHints {
                receipt_projection_costs: vec![cost],
                ..Default::default()
            },
            10_000,
        )
        .await;
        assert_eq!(
            receipt_selection(&frame, "tool:edit.patch").approx_tokens,
            tokens::approx_tokens(&item.content)
        );
        assert!(
            frame
                .items
                .iter()
                .any(|actual| actual.content == item.content)
        );
    }
}

struct RecordingContext {
    engine: SimpleContextEngine,
    previews: Mutex<Vec<(ContextQuery, MaterializedContext)>>,
    edits: Mutex<Vec<(ToolOutput, ToolExecutionFacts)>>,
}

#[async_trait::async_trait]
impl ContextEngine for RecordingContext {
    async fn ingest(&self, ingress: ContextIngress) -> AgentResult<()> {
        if let ContextIngress::ToolObservation { output, facts, .. } = &ingress
            && output.tool_name == "edit.patch"
        {
            self.edits.lock().unwrap().push((
                output.clone(),
                facts
                    .as_deref()
                    .expect("native ingress carries trusted facts")
                    .clone(),
            ));
        }
        self.engine.ingest(ingress).await
    }
    async fn maintain(
        &self,
        trigger: ContextMaintenanceTrigger,
    ) -> AgentResult<ContextMaintenanceReport> {
        self.engine.maintain(trigger).await
    }
    async fn gc(&self) -> AgentResult<ContextGcReport> {
        self.engine.gc().await
    }
    async fn materialize(&self, query: ContextQuery) -> AgentResult<MaterializedContext> {
        let frame = self.engine.materialize(query.clone()).await?;
        self.previews.lock().unwrap().push((query, frame.clone()));
        Ok(frame)
    }
    async fn acknowledge_consumption(&self, ack: ContextConsumptionAck) -> AgentResult<()> {
        self.engine.acknowledge_consumption(ack).await
    }
    async fn open_scope(&self, kind: ScopeKind, parent: Option<ScopeId>) -> AgentResult<ScopeId> {
        self.engine.open_scope(kind, parent).await
    }
    async fn close_scope(&self, scope: ScopeId) -> AgentResult<Vec<ContextStateTransition>> {
        self.engine.close_scope(scope).await
    }
    async fn diagnostics(&self) -> AgentResult<ContextDiagnostics> {
        self.engine.diagnostics().await
    }
    async fn inspect(&self, limit: usize) -> AgentResult<Vec<ContextItemSummary>> {
        self.engine.inspect(limit).await
    }
    async fn checkpoint(&self) -> AgentResult<serde_json::Value> {
        self.engine.checkpoint().await
    }
    async fn restore(&self, data: serde_json::Value) -> AgentResult<()> {
        self.engine.restore(data).await
    }
}

struct EditModel {
    requests: Mutex<Vec<ModelRequest>>,
    before: String,
    after: String,
}

#[async_trait::async_trait]
impl ModelTransport for EditModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let round = {
            let mut requests = self.requests.lock().unwrap();
            let round = requests.len();
            requests.push(request);
            round
        };
        assert!(round < 2, "one actual edit then one operator-review answer");
        Ok(ModelOutput {
            content: if round == 1 {
                "Exact edit observation is ready for operator review.".into()
            } else {
                String::new()
            },
            tool_calls: if round == 0 {
                vec![ToolCall {
                    id: "actual-edit".into(),
                    name: "edit.patch".into(),
                    arguments: json!({"files":[{"path":"a.txt",
                        "base_revision":ContentDigest::sha256_bytes(self.before.as_bytes()).to_string(),
                        "hunks":[{"op":"replace","old":self.before,"new":self.after}]}]}),
                }]
            } else {
                vec![]
            },
            usage: Default::default(),
            response_state: None,
        })
    }
}

#[tokio::test]
async fn real_durable_edit_publishes_the_price_hint_used_by_simple_context() {
    let dir = tempfile::tempdir().unwrap();
    let before = "before\n".to_string();
    // Stay inside the production edit formatter's bounded full-snapshot
    // allowance; larger edits deliberately publish only a partial preview.
    let after = format!("ACTUAL_EDIT_BODY\n{}\n", "x".repeat(850));
    std::fs::write(dir.path().join("a.txt"), &before).unwrap();
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let context = Arc::new(RecordingContext {
        engine: SimpleContextEngine::new(SimpleContextConfig::default()),
        previews: Mutex::new(vec![]),
        edits: Mutex::new(vec![]),
    });
    let model = Arc::new(EditModel {
        requests: Mutex::new(vec![]),
        before,
        after: after.clone(),
    });
    let tools = tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap();
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig {
            host_policies: Some(Arc::new(tool_runtime::BuiltinToolPolicies)),
            ..Default::default()
        },
        context.clone(),
        model.clone(),
        Arc::new(tools),
        Arc::new(PolicyApprovalGate::permissive()),
        None,
        agent_runtime::AuthorityRecoveryServices::new(
            Arc::new(
                agent_storage::FileOperationJournal::open(dir.path().join("operations.jsonl"))
                    .unwrap()
                    .0,
            ),
            None,
        ),
    )
    .unwrap()
    .with_artifact_workspace(workspace.clone())
    .with_resource_version_oracle(workspace);
    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let runtime = RuntimeInstance::spawn(host, services);
    runtime.start().await.unwrap();
    runtime.handle().set_focus(DIRECTIVE.into()).await.unwrap();
    let mut events = runtime.handle().subscribe();
    runtime
        .handle()
        .user_message(DIRECTIVE.into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::TurnCompleted => break,
                RuntimeEvent::TurnFailed { class, .. } => panic!("actor failed: {class:?}"),
                RuntimeEvent::RecoveryRequired => panic!("actor fenced unexpectedly"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    let checkpoint = runtime.checkpoint().await.unwrap();
    runtime.shutdown().await.unwrap();
    assert!(checkpoint.tasks.completed.is_empty());
    assert_eq!(
        std::fs::read(dir.path().join("a.txt")).unwrap(),
        after.as_bytes()
    );

    let edits = context.edits.lock().unwrap();
    assert_eq!(edits.len(), 1);
    let (edit, facts) = &edits[0];
    assert!(edit.ok);
    assert_eq!(observed_file_bodies(edit, facts).len(), 1);
    let previews = context.previews.lock().unwrap();
    assert_eq!(previews.len(), 2);
    assert!(previews[0].0.hints.receipt_projection_costs.is_empty());
    let (query, frame) = &previews[1];
    let price = projected_receipt_tokens(
        &query.hints.receipt_projection_costs,
        Some("tool:edit.patch"),
        &edit.model_content,
    )
    .expect("the Actor must generate an exact receipt price after Core commit");
    assert!(price < tokens::approx_tokens(&edit.model_content));
    assert_eq!(
        receipt_selection(frame, "tool:edit.patch").approx_tokens,
        price
    );
    assert!(
        frame
            .items
            .iter()
            .any(|item| item.content == edit.model_content)
    );
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let final_request = &requests[1];
    assert_eq!(
        final_request
            .messages
            .iter()
            .map(|message| message.content.matches("full_text_utf8=").count())
            .sum::<usize>(),
        1
    );
    assert!(final_request.messages.iter().any(|message| {
        message.role == ModelRole::User && message.content.contains("file_body_reference=")
    }));
}
