//! Exercise exact retained receipts through real Core, RuntimeActor and SimpleContext.
use agent_contracts::*;
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{ModuleHost, RuntimeInstance, RuntimeServices};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;
const DIRECTIVE: &str = "Inspect the audit receipt listing and report it for operator review";
struct RecordingContext {
    engine: SimpleContextEngine,
    previews: Mutex<Vec<(ContextQuery, MaterializedContext)>>,
    observations: Mutex<Vec<(ToolOutput, ToolExecutionFacts)>>,
}

#[async_trait::async_trait]
impl ContextEngine for RecordingContext {
    async fn ingest(&self, ingress: ContextIngress) -> AgentResult<()> {
        if let ContextIngress::ToolObservation { output, facts, .. } = &ingress
            && output.tool_name == "fs.list"
        {
            self.observations.lock().unwrap().push((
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

struct ListingModel {
    requests: Mutex<Vec<ModelRequest>>,
}
#[async_trait::async_trait]
impl ModelTransport for ListingModel {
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
        assert!(round < 2);
        Ok(ModelOutput {
            content: if round == 1 {
                "Listing is ready for operator review.".into()
            } else {
                String::new()
            },
            tool_calls: if round == 0 {
                vec![ToolCall {
                    id: "native-listing".into(),
                    name: "fs.list".into(),
                    arguments: json!({"path":"audit","limit":500}),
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
async fn native_listing_body_is_sent_once_and_its_selected_identity_stays_visible() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("audit")).unwrap();
    for index in 0..300 {
        std::fs::write(
            dir.path().join(format!(
                "audit/delivery-certificate-north-{index:03}-approved.receipt"
            )),
            "receipt",
        )
        .unwrap();
    }
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let context = Arc::new(RecordingContext {
        engine: SimpleContextEngine::new(SimpleContextConfig::default()),
        previews: Mutex::new(vec![]),
        observations: Mutex::new(vec![]),
    });
    let model = Arc::new(ListingModel {
        requests: Mutex::new(vec![]),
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
                RuntimeEvent::RecoveryRequired => panic!("unexpected recovery fence"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    let checkpoint = runtime.checkpoint().await.unwrap();
    runtime.shutdown().await.unwrap();
    assert!(checkpoint.tasks.completed.is_empty());
    let observations = context.observations.lock().unwrap();
    assert_eq!(observations.len(), 1);
    let (output, facts) = &observations[0];
    assert!(output.ok && output.artifact_ref.is_none());
    assert!(output.model_content.len() > 15000);
    assert!(observed_file_bodies(output, facts).is_empty());
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let messages = requests[1].messages.clone();
    let raw_copies: usize = messages
        .iter()
        .map(|m| m.content.matches(output.model_content.as_str()).count())
        .sum();
    let encoded: Vec<_> = messages
        .iter()
        .filter_map(|message| {
            let value: serde_json::Value = serde_json::from_str(&message.content).ok()?;
            value.get("fs_list_lossless_v1").cloned()
        })
        .collect();
    let copies = raw_copies + encoded.len();
    assert_eq!(
        copies, 1,
        "a retained native listing must not be embedded again in selected Context"
    );
    for listing in &encoded {
        let decoded = listing["middles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|middle| {
                format!(
                    "{}{}{}",
                    listing["prefix"].as_str().unwrap(),
                    middle.as_str().unwrap(),
                    listing["suffix"].as_str().unwrap()
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            decoded.as_bytes(),
            output.model_content.as_bytes(),
            "all 300 rows must round-trip byte for byte"
        );
    }
    let previews = context.previews.lock().unwrap();
    assert_eq!(previews.len(), 2);
    let (query, frame) = &previews[1];
    let price = projected_receipt_tokens(
        &query.hints.receipt_projection_costs,
        Some("tool:fs.list"),
        &output.model_content,
    )
    .expect("Actor publishes current-request source/SHA-bound projected price");
    assert!(price < tokens::approx_tokens(&output.model_content) / 4);
    let selection = frame
        .selected
        .iter()
        .find(|r| r.source.as_deref() == Some("tool:fs.list"))
        .unwrap();
    assert_eq!(selection.approx_tokens, price);
    let item = frame
        .items
        .iter()
        .find(|r| r.item_id == selection.item_id)
        .unwrap();
    assert_eq!(
        item.content, output.model_content,
        "stored and served raw evidence is not rewritten"
    );
    let selected = messages
        .iter()
        .filter(|message| message.content.starts_with("SELECTED WORKING CONTEXT"))
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(selected.contains(&item.item_id.to_string()));
    assert!(selected.contains("ToolObservation"));
    assert!(selected.contains("native-listing"));
    println!(
        "NATIVE_LISTING_PROJECTION={}",
        json!({"raw_bytes":output.model_content.len(),"raw_tokens":tokens::approx_tokens(&output.model_content),"selected_price":price,"final_copies":copies,"model_requests":requests.len(),"supplier_calls":0})
    );
}
