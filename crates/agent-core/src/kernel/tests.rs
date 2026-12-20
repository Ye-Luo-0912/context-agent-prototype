use super::*;
use agent_contracts::{
    AccessSignal, ApprovalDecision, ApprovalGate, AttentionState, CONTEXT_SEARCH_MAX_LIMIT,
    CONTEXT_SEARCH_MAX_QUERY_CHARS, ContextDiagnostics, ContextIngress, ContextItem, ContextItemId,
    ContextItemSummary, ContextKind, ContextMaintenanceReport, ContextMaintenanceTrigger,
    ContextQuery, ContextRef, ContextResidency, ContextRetention, ContextScope,
    ContextSearchCoverage, ContextSearchCoverageStop, ContextSearchObservation,
    ContextStateTransition, ExternalizedContext, MaterializedContext, ScopeId, ScopeKind,
    SemanticState, ToolRisk, ToolSemanticRole, ToolSpec, ToolSurfaceDemand, ToolSurfaceOmission,
    ToolSurfaceOmissionReason, TurnId,
};
fn call(name: &str) -> ToolCall {
    ToolCall {
        id: "call-1".into(),
        name: name.into(),
        arguments: serde_json::json!({}),
    }
}

#[test]
fn maximal_registered_reference_refusal_keeps_a_bounded_native_field_repair() {
    let ids = (0..agent_contracts::MAX_VALIDATION_CHECKS)
        .map(|index| serde_json::json!(format!("{index:048}")))
        .chain(std::iter::once(serde_json::Value::Null))
        .collect::<Vec<_>>();
    let schema = serde_json::json!({"type":"object","properties":{"validation_check_id":{"type":["string","null"],"enum":ids}}});
    let profile = agent_contracts::SchemaProfile::compile(&schema).unwrap();
    let mut invocation = call("process.run");
    invocation.arguments = serde_json::json!({"validation_check_id":"unknown"});
    let violation = profile.validate(&invocation.arguments).unwrap_err();
    let output = schema_mismatch_output(
        &invocation,
        Some(profile.repair_shape(&violation.pointer)),
        violation,
        false,
    );
    let facts = output.native_execution_facts().unwrap();
    let repair = facts
        .argument_schema_repair()
        .expect("large exact enums still need a durable correction lane");
    assert!(repair.is_bounded());
    assert_eq!(repair.pointer, "/validation_check_id");
    assert_eq!(output.metadata["executed"], false);
    // A refusal can be retained into a text-only decision. Describe what
    // happened and the schema, without asking for another dispatch.
    assert!(output.model_content.contains("argument_schema_repair:"));
    assert!(output.model_content.contains("did not execute the tool"));
    assert!(!output.model_content.contains("Submit corrected arguments"));
}

fn operation_identity(
    kernel: &CoreAuthority,
    call: &ToolCall,
    generation: u64,
) -> ToolOperationIdentity {
    ToolOperationIdentity {
        run_id: kernel.run_id(),
        task_id: None,
        turn_id: TurnId::new(),
        scope_id: None,
        operation_id: OperationId::new(),
        generation,
        call_id: call.id.clone(),
        tool_name: call.name.clone(),
        argument_digest: ArgumentDigest::from_json(&call.arguments),
    }
}

#[test]
fn off_surface_rejection_uses_only_the_captured_omission_reason() {
    let surface = ToolSurfaceSnapshot {
        surface_revision: 9,
        omissions: vec![ToolSurfaceOmission {
            tool_name: "optional.large".into(),
            demand: ToolSurfaceDemand::PreferSurface,
            origin: agent_contracts::ToolSurfaceOrigin::CatalogLoadedOptional,
            reason: ToolSurfaceOmissionReason::ProviderInputBudget,
            approx_tokens: 2_500,
        }],
        omitted_total: 1,
        ..ToolSurfaceSnapshot::default()
    };

    let message = tool_not_on_surface_message(&call("optional.large"), &surface);

    assert!(message.contains("model surface revision 9"));
    assert!(message.contains("provider input budget"));
    assert!(!message.contains("capability.manage"));
    assert!(!message.contains("load"));
    let output = surface_unavailable_output(&call("optional.large"), message);
    assert_eq!(
        output.failure_class(),
        Some(agent_contracts::ToolFailureClass::SurfaceUnavailable)
    );
    assert_eq!(output.metadata["executed"], false);
}

#[test]
fn unrecorded_off_surface_call_is_rejected_without_live_catalog_claims() {
    let surface = ToolSurfaceSnapshot {
        surface_revision: 12,
        omitted_total: 7,
        ..ToolSurfaceSnapshot::default()
    };

    let message = tool_not_on_surface_message(&call("unlisted.tool"), &surface);

    assert!(message.contains("model surface revision 12"));
    assert!(message.contains("only schemas in that captured surface may be called"));
    assert!(!message.contains("unknown tool"));
    assert!(!message.contains("loaded"));
}

// --- trusted output broker + execution-enforced query limits ---

#[derive(Default)]
struct RecordingBroker {
    calls: std::sync::Mutex<usize>,
    last_output: std::sync::Mutex<Option<ToolOutput>>,
}

#[async_trait::async_trait]
impl OutputBroker for RecordingBroker {
    async fn bound(
        &self,
        _run_id: RunId,
        _budget: Option<usize>,
        output: ToolOutput,
    ) -> ToolOutput {
        *self.calls.lock().unwrap() += 1;
        *self.last_output.lock().unwrap() = Some(output.clone());
        output
    }
}

struct BigOutputDispatcher {
    output: ToolOutput,
}

#[async_trait::async_trait]
impl ToolDispatcher for BigOutputDispatcher {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "big.tool".into(),
            description: "returns oversized output".into(),
            input_schema: serde_json::json!({}),
            risk: ToolRisk::ReadOnly,
            output_budget: None,
            roles: Vec::new(),
        }]
    }
    async fn execute(&self, request: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
        assert_eq!(request.call.name, "big.tool");
        Ok(ToolOutcome::Value(self.output.clone()))
    }
}

/// Returns a fixed output for any call — for tests that exercise the
/// approval/lease path without caring about the dispatched value.
struct EchoDispatcher {
    output: ToolOutput,
}

#[async_trait::async_trait]
impl ToolDispatcher for EchoDispatcher {
    fn specs(&self) -> Vec<ToolSpec> {
        Vec::new()
    }
    async fn execute(&self, _request: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
        Ok(ToolOutcome::Value(self.output.clone()))
    }
}

struct AllowAllApproval;

#[tokio::test]
async fn dispatched_fact_channel_requires_the_exact_accepted_call_and_tool() {
    struct FactDispatcher {
        output: ToolOutput,
        fact_reads: Arc<std::sync::atomic::AtomicUsize>,
    }
    #[async_trait::async_trait]
    impl ToolDispatcher for FactDispatcher {
        fn specs(&self) -> Vec<ToolSpec> {
            surface_with("big.tool").specs
        }
        fn execution_facts(&self, _: &ToolOutput) -> agent_contracts::ToolExecutionFacts {
            self.fact_reads
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            agent_contracts::ToolExecutionFacts::empty().with_observation_window(100, 150)
        }
        async fn execute(&self, _: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
            Ok(ToolOutcome::Value(self.output.clone()))
        }
    }
    for (id, name, trusted) in [
        ("call-1", "big.tool", true),
        ("foreign-call", "big.tool", false),
        ("call-1", "process.run", false),
    ] {
        let fact_reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let output = ToolOutput {
            call_id: id.into(),
            tool_name: name.into(),
            ok: true,
            summary: "fixture result".into(),
            model_content: "fixture body".into(),
            artifact_ref: None,
            metadata: serde_json::json!({}),
        }
        .with_native_execution_facts(
            agent_contracts::ToolExecutionFacts::empty().with_observation_window(1, 2),
        );
        let kernel = CoreAuthority::new(
            CoreAuthorityConfig::default(),
            Arc::new(RecordingEngine::default()),
            Arc::new(FactDispatcher {
                output,
                fact_reads: fact_reads.clone(),
            }),
            Arc::new(AllowAllApproval),
            None,
            None,
        );
        let call = call("big.tool");
        let generation = kernel.current_authority_epoch();
        let execution = kernel
            .execute_tool(
                operation_identity(&kernel, &call, generation),
                call,
                CancellationToken::new(),
                &surface_with("big.tool"),
                generation,
            )
            .await;
        let ToolOutcome::Value(output) = execution.outcome else {
            panic!("value result")
        };
        assert!(output.ok, "{}", output.model_content);
        assert_eq!(
            fact_reads.load(std::sync::atomic::Ordering::SeqCst),
            usize::from(trusted)
        );
        assert_eq!(
            output
                .native_execution_facts()
                .and_then(|facts| facts.observation_window_ms()),
            trusted.then_some((100, 150))
        );
    }
}

#[tokio::test]
async fn actual_approval_refusal_stamps_a_typed_no_dispatch_result() {
    struct Deny;
    #[async_trait::async_trait]
    impl ApprovalGate for Deny {
        async fn authorize(
            &self,
            _: &ToolCall,
            _: &ToolSpec,
            _: &CancellationToken,
        ) -> AgentResult<ApprovalDecision> {
            Ok(ApprovalDecision::Deny)
        }
    }
    let kernel = CoreAuthority::new(
        CoreAuthorityConfig::default(),
        Arc::new(RecordingEngine::default()),
        Arc::new(BigOutputDispatcher {
            output: tool_error_output(&call("big.tool"), "must not dispatch".into()),
        }),
        Arc::new(Deny),
        None,
        None,
    );
    let surface = ToolSurfaceSnapshot {
        specs: kernel.tools.specs(),
        ..ToolSurfaceSnapshot::default()
    };
    let tool_call = call("big.tool");
    let epoch = kernel.current_authority_epoch();
    let execution = kernel
        .execute_tool(
            operation_identity(&kernel, &tool_call, epoch),
            tool_call,
            CancellationToken::new(),
            &surface,
            epoch,
        )
        .await;
    assert!(execution.lease.is_none());
    let ToolOutcome::Value(output) = execution.outcome else {
        panic!("value refusal");
    };
    assert_eq!(
        output.failure_class(),
        Some(agent_contracts::ToolFailureClass::ApprovalDenied)
    );
    assert_eq!(output.metadata["executed"], false);
    let facts = output.native_execution_facts().unwrap();
    assert_eq!(
        facts.approval_refusal().unwrap().kind,
        agent_contracts::ApprovalRefusalKind::PolicyDenied
    );
    assert!(facts.approval_refusal().unwrap().write_target.is_none());
    assert!(facts.resource_touches().is_empty());
    assert_eq!(facts.may_mutate_workspace(), Some(false));
}

#[async_trait::async_trait]
impl ApprovalGate for AllowAllApproval {
    async fn authorize(
        &self,
        _call: &ToolCall,
        _spec: &ToolSpec,
        _cancel: &CancellationToken,
    ) -> AgentResult<ApprovalDecision> {
        Ok(ApprovalDecision::Allow)
    }
}

#[derive(Default)]
struct RecordingEngine {
    searched_limits: std::sync::Mutex<Vec<usize>>,
    searched_queries: std::sync::Mutex<Vec<String>>,
    search_hits: std::sync::Mutex<Vec<ExternalizedContext>>,
    inspect_external_entry: std::sync::Mutex<Option<ExternalizedContext>>,
    inspect_summaries: std::sync::Mutex<Vec<ContextItemSummary>>,
    fetched: std::sync::Mutex<Option<ContextItem>>,
    search_error: std::sync::Mutex<Option<String>>,
    /// S3: the typed coverage the next search should report, and the
    /// continuation tokens that reached the engine.
    search_coverage: std::sync::Mutex<Option<ContextSearchCoverage>>,
    continued_tokens: std::sync::Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl ContextEngine for RecordingEngine {
    async fn ingest(&self, _ingress: ContextIngress) -> AgentResult<()> {
        unimplemented!()
    }
    async fn maintain(
        &self,
        _trigger: ContextMaintenanceTrigger,
    ) -> AgentResult<ContextMaintenanceReport> {
        unimplemented!()
    }
    async fn materialize(&self, _query: ContextQuery) -> AgentResult<MaterializedContext> {
        unimplemented!()
    }
    async fn open_scope(&self, _kind: ScopeKind, _parent: Option<ScopeId>) -> AgentResult<ScopeId> {
        unimplemented!()
    }
    async fn close_scope(&self, _scope_id: ScopeId) -> AgentResult<Vec<ContextStateTransition>> {
        unimplemented!()
    }
    async fn diagnostics(&self) -> AgentResult<ContextDiagnostics> {
        unimplemented!()
    }
    async fn inspect(&self, _limit: usize) -> AgentResult<Vec<ContextItemSummary>> {
        Ok(self.inspect_summaries.lock().unwrap().clone())
    }
    async fn search_external(
        &self,
        query: ContextSearchQuery,
    ) -> AgentResult<Vec<ExternalizedContext>> {
        if let Some(reason) = self.search_error.lock().unwrap().clone() {
            return Err(AgentError::Context(reason));
        }
        self.searched_limits.lock().unwrap().push(query.limit);
        self.searched_queries
            .lock()
            .unwrap()
            .push(query.query.clone());
        Ok(self.search_hits.lock().unwrap().clone())
    }
    fn last_search_observation(&self) -> ContextSearchObservation {
        ContextSearchObservation {
            cold_reads: 3,
            cold_read_bytes: 12,
            cold_read_ms: 7,
        }
    }
    async fn search_external_continuation(
        &self,
        query: ContextSearchQuery,
        continuation: &str,
    ) -> AgentResult<Vec<ExternalizedContext>> {
        self.continued_tokens
            .lock()
            .unwrap()
            .push(continuation.to_string());
        self.search_external(query).await
    }
    fn last_search_coverage(&self) -> ContextSearchCoverage {
        self.search_coverage
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(ContextSearchCoverage::complete)
    }
    async fn inspect_external(
        &self,
        _item_id: ContextItemId,
    ) -> AgentResult<Option<ExternalizedContext>> {
        Ok(self.inspect_external_entry.lock().unwrap().clone())
    }
    async fn fetch_external(&self, _item_id: ContextItemId) -> AgentResult<Option<ContextItem>> {
        Ok(self.fetched.lock().unwrap().clone())
    }
    async fn checkpoint(&self) -> AgentResult<serde_json::Value> {
        Ok(serde_json::Value::Null)
    }
    async fn restore(&self, _data: serde_json::Value) -> AgentResult<()> {
        Ok(())
    }
}

fn test_item(content: String) -> ContextItem {
    ContextItem {
        id: ContextItemId::new(),
        task_id: None,
        scope_id: None,
        content,
        kind: ContextKind::Note,
        scope: ContextScope::Task,
        retention: ContextRetention::Working,
        attention: AttentionState::Active,
        semantic: SemanticState::Live,
        importance: 0.0,
        relevance: 0.0,
        created_tick: 0,
        last_access_tick: 0,
        access_count: 0,
        created_turn: 0,
        last_access_turn: 0,
        last_selected_turn: 0,
        dependencies: Vec::new(),
        tags: Vec::new(),
        keep_alive: false,
        lease_until_turn: None,
        source: None,
        verify_recipe: None,
        residency: ContextResidency::Resident,
        gc_generation: 0,
        evicted_at_tick: None,
        entities: Vec::new(),
        file_path: None,
        file_revision: None,
        file_start_line: None,
        file_end_line: None,
    }
}

fn test_kernel(
    engine: Arc<dyn ContextEngine>,
    dispatcher: Arc<dyn ToolDispatcher>,
    broker: Option<Arc<dyn OutputBroker>>,
) -> Arc<CoreAuthority> {
    Arc::new(CoreAuthority::new(
        CoreAuthorityConfig {
            output_broker: broker,
            ..CoreAuthorityConfig::default()
        },
        engine,
        dispatcher,
        Arc::new(AllowAllApproval),
        None,
        None,
    ))
}

#[tokio::test]
async fn empty_incomplete_search_keeps_its_unknown_region_and_continuation() {
    let engine = Arc::new(RecordingEngine {
        search_coverage: std::sync::Mutex::new(Some(ContextSearchCoverage {
            complete: false,
            unread_pages: 40,
            stop: ContextSearchCoverageStop::HotCap,
            continuation: Some("unread-window".into()),
        })),
        ..Default::default()
    });
    let kernel = test_kernel(
        engine.clone(),
        Arc::new(BigOutputDispatcher {
            output: placeholder_output(),
        }),
        None,
    );
    let query = |continuation| EngineQuery::SearchExternal {
        query: "still-unread".into(),
        kind: None,
        scope: None,
        task_id: None,
        label: None,
        limit: 20,
        continuation,
    };
    let output = kernel
        .resolve_engine_query(placeholder_output(), query(None))
        .await;
    assert!(output.ok);
    assert_eq!(output.metadata["coverage"]["complete"], false);
    assert_eq!(output.metadata["coverage"]["unread_pages"], 40);
    assert!(
        output.model_content.contains("INCOMPLETE")
            && output.model_content.contains("unread-window"),
        "{}",
        output.model_content
    );
    assert!(
        !output.model_content.contains("no catalog items match"),
        "unknown pages must not become proven absence"
    );
    *engine.search_hits.lock().unwrap() = vec![external_entry(None)];
    let continued = kernel
        .resolve_engine_query(placeholder_output(), query(Some("unread-window".into())))
        .await;
    assert_eq!(
        continued.metadata["descriptors"].as_array().unwrap().len(),
        1
    );
    assert_eq!(*engine.continued_tokens.lock().unwrap(), ["unread-window"]);
}

#[derive(Default)]
struct FailedContextRestore {
    rollback_fails: bool,
    writes: std::sync::atomic::AtomicUsize,
    unavailable_miss: bool,
}
#[async_trait::async_trait]
impl ContextEngine for FailedContextRestore {
    async fn fetch_external(&self, _: ContextItemId) -> AgentResult<Option<ContextItem>> {
        if self.unavailable_miss {
            return Ok(None);
        }
        Err(AgentError::RecoveryRequired(
            "context read state is unprovable".into(),
        ))
    }
    async fn ingest(&self, _: ContextIngress) -> AgentResult<()> {
        unimplemented!()
    }
    async fn maintain(
        &self,
        _: ContextMaintenanceTrigger,
    ) -> AgentResult<ContextMaintenanceReport> {
        unimplemented!()
    }
    async fn materialize(&self, _: ContextQuery) -> AgentResult<MaterializedContext> {
        unimplemented!()
    }
    async fn open_scope(&self, _: ScopeKind, _: Option<ScopeId>) -> AgentResult<ScopeId> {
        unimplemented!()
    }
    async fn close_scope(&self, _: ScopeId) -> AgentResult<Vec<ContextStateTransition>> {
        unimplemented!()
    }
    async fn diagnostics(&self) -> AgentResult<ContextDiagnostics> {
        Ok(ContextDiagnostics::default())
    }
    async fn inspect(&self, _: usize) -> AgentResult<Vec<ContextItemSummary>> {
        if self.unavailable_miss {
            return Err(AgentError::Context("catalog region unread".into()));
        }
        Ok(vec![])
    }
    async fn checkpoint(&self) -> AgentResult<serde_json::Value> {
        Ok(serde_json::json!({"snapshot":true}))
    }
    async fn restore(&self, data: serde_json::Value) -> AgentResult<()> {
        self.writes
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if data["snapshot"] == true && !self.rollback_fails {
            return Ok(());
        }
        Err(AgentError::Context(
            "injected partial context restore".into(),
        ))
    }
}

#[tokio::test]
async fn failed_context_rollback_fences_core_admission_itself() {
    let engine = Arc::new(FailedContextRestore {
        rollback_fails: true,
        ..Default::default()
    });
    let kernel = test_kernel(
        engine.clone(),
        Arc::new(BigOutputDispatcher {
            output: placeholder_output(),
        }),
        None,
    );
    assert!(matches!(
        kernel
            .restore(serde_json::json!({"candidate":true}), None)
            .await,
        Err(AgentError::RecoveryRequired(_))
    ));
    assert_eq!(engine.writes.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert!(matches!(
        kernel.recovery_status(),
        AuthorityRecoveryStatus::RecoveryRequired { .. }
    ));
    let invocation = call("readonly");
    let epoch = kernel.current_authority_epoch();
    assert!(matches!(
        kernel.admit_tool_operation(
            operation_identity(&kernel, &invocation, epoch),
            &invocation,
            epoch
        ),
        Err(AgentError::RecoveryRequired(_))
    ));
}

#[tokio::test]
async fn successful_context_rollback_preserves_recoverable_error_semantics() {
    let kernel = test_kernel(
        Arc::new(FailedContextRestore {
            rollback_fails: false,
            ..Default::default()
        }),
        Arc::new(BigOutputDispatcher {
            output: placeholder_output(),
        }),
        None,
    );
    assert!(matches!(
        kernel
            .restore(serde_json::json!({"candidate":true}), None)
            .await,
        Err(AgentError::Context(_))
    ));
    assert!(kernel.ensure_mutation_allowed().is_ok());
}

#[tokio::test]
async fn context_read_recovery_is_not_downgraded_to_an_ordinary_discovery_miss() {
    let kernel = test_kernel(
        Arc::new(FailedContextRestore {
            rollback_fails: false,
            ..Default::default()
        }),
        Arc::new(BigOutputDispatcher {
            output: placeholder_output(),
        }),
        None,
    );
    let output = kernel
        .resolve_engine_query(
            placeholder_output(),
            EngineQuery::FetchExternal {
                item_id: ContextItemId::new(),
            },
        )
        .await;
    assert!(!output.ok);
    assert!(matches!(
        kernel.recovery_status(),
        AuthorityRecoveryStatus::RecoveryRequired { .. }
    ));
    assert!(kernel.ensure_mutation_allowed().is_err());
}

#[tokio::test]
async fn a_failed_fallback_catalog_read_is_unknown_in_the_model_visible_result() {
    let kernel = test_kernel(
        Arc::new(FailedContextRestore {
            unavailable_miss: true,
            ..Default::default()
        }),
        Arc::new(BigOutputDispatcher {
            output: placeholder_output(),
        }),
        None,
    );
    for query in [
        EngineQuery::InspectExternal {
            item_id: ContextItemId::new(),
        },
        EngineQuery::FetchExternal {
            item_id: ContextItemId::new(),
        },
    ] {
        let output = kernel
            .resolve_engine_query(placeholder_output(), query)
            .await;
        assert!(
            !output.ok,
            "a failed catalog inspection cannot certify absence"
        );
        assert_eq!(output.metadata["miss"], "provider_unavailable");
        assert!(
            output.model_content.contains("unknown"),
            "{}",
            output.model_content
        );
        assert!(!output.model_content.contains("no catalog item"));
        assert!(!output.model_content.contains("no stored item"));
    }
    assert!(
        kernel.ensure_mutation_allowed().is_ok(),
        "a transient read error is still retryable"
    );
}

/// 构造一个带指定来源权威（source）的外部化条目，用于检索输出渲染测试。
fn external_entry(source: Option<&str>) -> ExternalizedContext {
    let item_id = ContextItemId::new();
    ExternalizedContext {
        item_id,
        task_id: None,
        scope_id: None,
        kind: ContextKind::Note,
        scope: ContextScope::Task,
        retention: ContextRetention::Working,
        attention: AttentionState::Archived,
        semantic: SemanticState::Live,
        context_ref: ContextRef {
            uri: format!("context://run/{item_id}"),
            item_id,
            kind: ContextKind::Note,
            scope: ContextScope::Task,
            summary: "a past tool capture".into(),
            created_tick: 0,
        },
        externalized_at_tick: 0,
        last_access_tick: 0,
        residency: ContextResidency::Cold,
        entities: Vec::new(),
        tags: Vec::new(),
        dependencies: Vec::new(),
        keep_alive: false,
        lease_until_turn: None,
        last_access_gc_epoch: Some(0),
        blob_checksum: None,
        source: source.map(|s| s.to_string()),
        verify_recipe: None,
        importance: 0.0,
        relevance: 0.0,
        created_tick: 0,
        created_turn: 0,
        last_access_turn: 0,
        last_selected_turn: 0,
        access_count: 0,
        last_access_signal: AccessSignal::None,
        search_reinforce_count: 0,
        gc_generation: 0,
        evicted_at_tick: None,
        file_path: None,
        file_revision: None,
        file_start_line: None,
        file_end_line: None,
    }
}

/// S3 (R4, red-first): a non-empty but incomplete search must carry the
/// coverage facts in the MODEL-VISIBLE body — distinct from the limit-cap
/// fact — and name the continuation that advances to the next cold page.
/// The continuation token the model sends back must reach the engine.
#[tokio::test]
async fn incomplete_search_coverage_reaches_the_model_body_with_a_continuation() {
    let engine = Arc::new(RecordingEngine {
        searched_limits: Default::default(),
        searched_queries: Default::default(),
        search_hits: Default::default(),
        inspect_external_entry: Default::default(),
        inspect_summaries: Default::default(),
        search_error: Default::default(),
        fetched: Default::default(),
        search_coverage: std::sync::Mutex::new(Some(ContextSearchCoverage {
            complete: false,
            unread_pages: 40,
            stop: ContextSearchCoverageStop::HotCap,
            continuation: Some("cold-window-3".into()),
        })),
        continued_tokens: Default::default(),
    });
    *engine.search_hits.lock().unwrap() = vec![external_entry(None)];
    let kernel = test_kernel(
        engine.clone(),
        Arc::new(BigOutputDispatcher {
            output: ToolOutput {
                call_id: "c1".into(),
                tool_name: "context.manage".into(),
                ok: true,
                summary: "placeholder".into(),
                model_content: "placeholder".into(),
                artifact_ref: None,
                metadata: serde_json::Value::Null,
            },
        }),
        None,
    );
    let placeholder = placeholder_output();
    let output = kernel
        .resolve_engine_query(
            placeholder.clone(),
            EngineQuery::SearchExternal {
                query: "unique-token".into(),
                kind: None,
                scope: None,
                task_id: None,
                label: None,
                limit: 20,
                continuation: None,
            },
        )
        .await;
    assert!(output.ok);
    assert!(
        output.model_content.contains("coverage"),
        "the model-visible body must carry the coverage fact: {}",
        output.model_content
    );
    assert!(
        output.model_content.contains("40"),
        "the body names the unread remainder: {}",
        output.model_content
    );
    assert!(
        output.model_content.contains("cold-window-3"),
        "the body names the continuation token: {}",
        output.model_content
    );
    assert!(
        !output.metadata["result_capped"].as_bool().unwrap_or(true),
        "1 hit against limit 20 is coverage-incomplete, not result-capped"
    );
    assert_eq!(
        output.metadata["coverage"]["complete"].as_bool(),
        Some(false)
    );
    assert_eq!(
        output.metadata["coverage"]["unread_pages"].as_u64(),
        Some(40)
    );

    // The continuation the model sends back reaches the engine.
    let continued = kernel
        .resolve_engine_query(
            placeholder,
            EngineQuery::SearchExternal {
                query: "unique-token".into(),
                kind: None,
                scope: None,
                task_id: None,
                label: None,
                limit: 20,
                continuation: Some("cold-window-3".into()),
            },
        )
        .await;
    assert!(continued.ok);
    assert_eq!(
        engine.continued_tokens.lock().unwrap().as_slice(),
        &["cold-window-3".to_string()],
        "the model's continuation token must reach the engine"
    );
}

fn surface_with(name: &str) -> ToolSurfaceSnapshot {
    ToolSurfaceSnapshot {
        specs: vec![ToolSpec {
            name: name.into(),
            description: "x".into(),
            input_schema: serde_json::json!({}),
            risk: ToolRisk::ReadOnly,
            output_budget: None,
            roles: Vec::new(),
        }],
        ..ToolSurfaceSnapshot::default()
    }
}

#[tokio::test]
async fn output_broker_bounds_tool_results_before_the_actor() {
    let broker = Arc::new(RecordingBroker::default());
    let dispatcher = Arc::new(BigOutputDispatcher {
        output: ToolOutput {
            call_id: "c1".into(),
            tool_name: "big.tool".into(),
            ok: true,
            summary: "done".into(),
            model_content: "x".repeat(100_000),
            artifact_ref: None,
            metadata: serde_json::Value::Null,
        },
    });
    let kernel = test_kernel(
        Arc::new(RecordingEngine {
            searched_limits: Default::default(),
            searched_queries: Default::default(),
            search_hits: Default::default(),
            inspect_external_entry: Default::default(),
            inspect_summaries: Default::default(),
            search_error: Default::default(),
            search_coverage: Default::default(),
            continued_tokens: Default::default(),
            fetched: Default::default(),
        }),
        dispatcher,
        Some(broker.clone()),
    );
    let tool_call = call("big.tool");
    let generation = kernel.current_authority_epoch();
    let execution = kernel
        .execute_tool(
            operation_identity(&kernel, &tool_call, generation),
            tool_call,
            CancellationToken::new(),
            &surface_with("big.tool"),
            generation,
        )
        .await;
    let crate::port::CoreToolExecution { outcome, lease, .. } = execution;
    assert!(
        lease.is_none(),
        "a read-only call carries no commit-time lease"
    );
    assert_eq!(*broker.calls.lock().unwrap(), 1, "broker must run once");
    let ToolOutcome::Value(output) = outcome else {
        panic!("expected a plain value");
    };
    assert_eq!(output.model_content.len(), 100_000);
    let seen = broker
        .last_output
        .lock()
        .unwrap()
        .clone()
        .expect("broker saw the output");
    assert_eq!(seen.model_content, "x".repeat(100_000));
}

#[tokio::test]
async fn no_broker_keeps_the_outcome_untouched() {
    let dispatcher = Arc::new(BigOutputDispatcher {
        output: ToolOutput {
            call_id: "c1".into(),
            tool_name: "big.tool".into(),
            ok: true,
            summary: "done".into(),
            model_content: "x".repeat(100_000),
            artifact_ref: None,
            metadata: serde_json::Value::Null,
        },
    });
    let kernel = test_kernel(
        Arc::new(RecordingEngine {
            searched_limits: Default::default(),
            searched_queries: Default::default(),
            search_hits: Default::default(),
            inspect_external_entry: Default::default(),
            inspect_summaries: Default::default(),
            search_error: Default::default(),
            search_coverage: Default::default(),
            continued_tokens: Default::default(),
            fetched: Default::default(),
        }),
        dispatcher,
        None,
    );
    let tool_call = call("big.tool");
    let generation = kernel.current_authority_epoch();
    let execution = kernel
        .execute_tool(
            operation_identity(&kernel, &tool_call, generation),
            tool_call,
            CancellationToken::new(),
            &surface_with("big.tool"),
            generation,
        )
        .await;
    let crate::port::CoreToolExecution { outcome, lease, .. } = execution;
    assert!(
        lease.is_none(),
        "a read-only call carries no commit-time lease"
    );
    let ToolOutcome::Value(output) = outcome else {
        panic!("expected a plain value");
    };
    assert_eq!(output.model_content.len(), 100_000);
}

#[tokio::test]
async fn context_fetch_results_are_bounded_after_resolve() {
    let broker = Arc::new(RecordingBroker::default());
    let engine = Arc::new(RecordingEngine {
        searched_limits: Default::default(),
        searched_queries: Default::default(),
        search_hits: Default::default(),
        inspect_external_entry: Default::default(),
        inspect_summaries: Default::default(),
        search_error: Default::default(),
        search_coverage: Default::default(),
        continued_tokens: Default::default(),
        fetched: std::sync::Mutex::new(Some(test_item("big".repeat(200_000)))),
    });
    let kernel = test_kernel(
        engine,
        Arc::new(BigOutputDispatcher {
            output: ToolOutput {
                call_id: "c1".into(),
                tool_name: "context.manage".into(),
                ok: true,
                summary: "placeholder".into(),
                model_content: "placeholder".into(),
                artifact_ref: None,
                metadata: serde_json::Value::Null,
            },
        }),
        Some(broker.clone()),
    );
    let placeholder = ToolOutput {
        call_id: "c1".into(),
        tool_name: "context.manage".into(),
        ok: true,
        summary: "placeholder".into(),
        model_content: "placeholder".into(),
        artifact_ref: None,
        metadata: serde_json::Value::Null,
    };
    let output = kernel
        .resolve_engine_query(
            placeholder,
            EngineQuery::FetchExternal {
                item_id: ContextItemId::new(),
            },
        )
        .await;
    assert_eq!(
        *broker.calls.lock().unwrap(),
        1,
        "broker must bound the fetch result"
    );
    assert!(output.model_content.contains("big"));
    let seen = broker
        .last_output
        .lock()
        .unwrap()
        .clone()
        .expect("broker saw the output");
    assert!(
        seen.model_content.contains("big"),
        "the full fetched content reaches the broker"
    );
}

#[tokio::test]
async fn search_limit_is_clamped_in_execution() {
    let engine = Arc::new(RecordingEngine {
        searched_limits: Default::default(),
        searched_queries: Default::default(),
        search_hits: Default::default(),
        inspect_external_entry: Default::default(),
        inspect_summaries: Default::default(),
        search_error: Default::default(),
        search_coverage: Default::default(),
        continued_tokens: Default::default(),
        fetched: Default::default(),
    });
    let kernel = test_kernel(
        engine.clone(),
        Arc::new(BigOutputDispatcher {
            output: ToolOutput {
                call_id: "c1".into(),
                tool_name: "context.manage".into(),
                ok: true,
                summary: "placeholder".into(),
                model_content: "placeholder".into(),
                artifact_ref: None,
                metadata: serde_json::Value::Null,
            },
        }),
        None,
    );
    let placeholder = ToolOutput {
        call_id: "c1".into(),
        tool_name: "context.manage".into(),
        ok: true,
        summary: "placeholder".into(),
        model_content: "placeholder".into(),
        artifact_ref: None,
        metadata: serde_json::Value::Null,
    };
    let _ = kernel
        .resolve_engine_query(
            placeholder.clone(),
            EngineQuery::SearchExternal {
                query: "x".into(),
                kind: None,
                scope: None,
                task_id: None,
                label: None,
                limit: 1_000_000,
                continuation: None,
            },
        )
        .await;
    let limits = engine.searched_limits.lock().unwrap();
    assert_eq!(limits.as_slice(), &[CONTEXT_SEARCH_MAX_LIMIT]);
}

#[tokio::test]
async fn search_limit_zero_keeps_the_engine_default() {
    let engine = Arc::new(RecordingEngine {
        searched_limits: Default::default(),
        searched_queries: Default::default(),
        search_hits: Default::default(),
        inspect_external_entry: Default::default(),
        inspect_summaries: Default::default(),
        search_error: Default::default(),
        search_coverage: Default::default(),
        continued_tokens: Default::default(),
        fetched: Default::default(),
    });
    let kernel = test_kernel(
        engine.clone(),
        Arc::new(BigOutputDispatcher {
            output: ToolOutput {
                call_id: "c1".into(),
                tool_name: "context.manage".into(),
                ok: true,
                summary: "placeholder".into(),
                model_content: "placeholder".into(),
                artifact_ref: None,
                metadata: serde_json::Value::Null,
            },
        }),
        None,
    );
    let placeholder = ToolOutput {
        call_id: "c1".into(),
        tool_name: "context.manage".into(),
        ok: true,
        summary: "placeholder".into(),
        model_content: "placeholder".into(),
        artifact_ref: None,
        metadata: serde_json::Value::Null,
    };
    let _ = kernel
        .resolve_engine_query(
            placeholder,
            EngineQuery::SearchExternal {
                query: "x".into(),
                kind: None,
                scope: None,
                task_id: None,
                label: None,
                limit: 0,
                continuation: None,
            },
        )
        .await;
    let limits = engine.searched_limits.lock().unwrap();
    assert_eq!(
        limits.as_slice(),
        &[0],
        "0 must stay 0 so the engine default applies"
    );
}

#[tokio::test]
async fn search_query_length_is_bounded_in_execution() {
    // 超长查询在执行期被截断到 CONTEXT_SEARCH_MAX_QUERY_CHARS：
    // 引擎只收到有界长度的查询字符串，模型无法用巨型查询冲刷检索路径。
    let engine = Arc::new(RecordingEngine {
        searched_limits: Default::default(),
        searched_queries: Default::default(),
        search_hits: Default::default(),
        inspect_external_entry: Default::default(),
        inspect_summaries: Default::default(),
        search_error: Default::default(),
        search_coverage: Default::default(),
        continued_tokens: Default::default(),
        fetched: Default::default(),
    });
    let kernel = test_kernel(
        engine.clone(),
        Arc::new(BigOutputDispatcher {
            output: ToolOutput {
                call_id: "c1".into(),
                tool_name: "context.manage".into(),
                ok: true,
                summary: "placeholder".into(),
                model_content: "placeholder".into(),
                artifact_ref: None,
                metadata: serde_json::Value::Null,
            },
        }),
        None,
    );
    let placeholder = ToolOutput {
        call_id: "c1".into(),
        tool_name: "context.manage".into(),
        ok: true,
        summary: "placeholder".into(),
        model_content: "placeholder".into(),
        artifact_ref: None,
        metadata: serde_json::Value::Null,
    };
    let _ = kernel
        .resolve_engine_query(
            placeholder,
            EngineQuery::SearchExternal {
                query: "x".repeat(CONTEXT_SEARCH_MAX_QUERY_CHARS * 4),
                kind: None,
                scope: None,
                task_id: None,
                label: None,
                limit: 10,
                continuation: None,
            },
        )
        .await;
    let queries = engine.searched_queries.lock().unwrap();
    assert_eq!(queries.len(), 1);
    assert_eq!(
        queries[0].chars().count(),
        CONTEXT_SEARCH_MAX_QUERY_CHARS,
        "the engine must receive a query truncated to the execution cap"
    );
}

#[tokio::test]
async fn empty_search_distinguishes_no_evidence_from_filter_miss() {
    // 无过滤与带过滤的空结果文案不同，方便换条件，不写工作集说明书。
    let engine = Arc::new(RecordingEngine {
        searched_limits: Default::default(),
        searched_queries: Default::default(),
        search_hits: Default::default(),
        inspect_external_entry: Default::default(),
        inspect_summaries: Default::default(),
        search_error: Default::default(),
        search_coverage: Default::default(),
        continued_tokens: Default::default(),
        fetched: Default::default(),
    });
    let kernel = test_kernel(
        engine.clone(),
        Arc::new(BigOutputDispatcher {
            output: ToolOutput {
                call_id: "c1".into(),
                tool_name: "context.manage".into(),
                ok: true,
                summary: "placeholder".into(),
                model_content: "placeholder".into(),
                artifact_ref: None,
                metadata: serde_json::Value::Null,
            },
        }),
        None,
    );
    let placeholder = ToolOutput {
        call_id: "c1".into(),
        tool_name: "context.manage".into(),
        ok: true,
        summary: "placeholder".into(),
        model_content: "placeholder".into(),
        artifact_ref: None,
        metadata: serde_json::Value::Null,
    };
    let no_filter = kernel
        .resolve_engine_query(
            placeholder.clone(),
            EngineQuery::SearchExternal {
                query: "x".into(),
                kind: None,
                scope: None,
                task_id: None,
                label: None,
                limit: 10,
                continuation: None,
            },
        )
        .await;
    assert!(
        no_filter.model_content.contains("no catalog items match"),
        "no filter must report that there is genuinely no catalog evidence"
    );
    assert_search_cold_read_observation(&no_filter);
    let filtered = kernel
        .resolve_engine_query(
            placeholder,
            EngineQuery::SearchExternal {
                query: "x".into(),
                kind: Some(ContextKind::Note),
                scope: None,
                task_id: None,
                label: None,
                limit: 10,
                continuation: None,
            },
        )
        .await;
    assert!(
        filtered.model_content.contains("requested filter"),
        "a filter miss must name the filter, not absent evidence: {}",
        filtered.model_content
    );
    assert_search_cold_read_observation(&filtered);
}

#[tokio::test]
async fn search_hits_render_the_source_authority() {
    // 检索命中行携带来源权威：带 source 的条目显示真实来源，
    // 无来源的条目显示 "-"，与 task 占位风格一致。
    let engine = Arc::new(RecordingEngine {
        searched_limits: Default::default(),
        searched_queries: Default::default(),
        search_hits: std::sync::Mutex::new(vec![
            external_entry(Some("tool-capture")),
            external_entry(None),
        ]),
        inspect_external_entry: Default::default(),
        inspect_summaries: Default::default(),
        search_error: Default::default(),
        search_coverage: Default::default(),
        continued_tokens: Default::default(),
        fetched: Default::default(),
    });
    let kernel = test_kernel(
        engine.clone(),
        Arc::new(BigOutputDispatcher {
            output: ToolOutput {
                call_id: "c1".into(),
                tool_name: "context.manage".into(),
                ok: true,
                summary: "placeholder".into(),
                model_content: "placeholder".into(),
                artifact_ref: None,
                metadata: serde_json::Value::Null,
            },
        }),
        None,
    );
    let output = kernel
        .resolve_engine_query(
            ToolOutput {
                call_id: "c1".into(),
                tool_name: "context.manage".into(),
                ok: true,
                summary: "placeholder".into(),
                model_content: "placeholder".into(),
                artifact_ref: None,
                metadata: serde_json::Value::Null,
            },
            EngineQuery::SearchExternal {
                query: "x".into(),
                kind: None,
                scope: None,
                task_id: None,
                label: None,
                limit: 10,
                continuation: None,
            },
        )
        .await;
    assert!(
        output.model_content.contains("source=tool-capture"),
        "a hit with a known source must render it: {}",
        output.model_content
    );
    assert!(
        output.model_content.contains("residency="),
        "hits must name residency as data: {}",
        output.model_content
    );
    assert!(
        !output.model_content.contains("next:"),
        "search hits must not include an instruction line: {}",
        output.model_content
    );
    assert!(
        output.model_content.contains("source=-"),
        "a hit without a source must render the dash placeholder"
    );
    assert_eq!(output.metadata["op"], "search");
    assert_eq!(output.metadata["kind"], "context");
    assert_eq!(
        output.metadata["descriptors"].as_array().map(|a| a.len()),
        Some(2),
        "search hits must carry bounded ResourceDescriptors"
    );
    assert_search_cold_read_observation(&output);
}

fn assert_search_cold_read_observation(output: &ToolOutput) {
    assert_eq!(output.metadata["cold_reads"].as_u64(), Some(3));
    assert_eq!(output.metadata["cold_read_bytes"].as_u64(), Some(12));
    assert_eq!(output.metadata["cold_read_ms"].as_u64(), Some(7));
}

#[tokio::test]
async fn a_capped_catalog_search_says_the_cap_in_the_body() {
    // F04：命中数打满 limit 时可能被截断——正文必须声明 cap（正文是
    // 唯一进 TurnFrame 的字段）；未触顶的完整答案保持朴素。
    let engine = Arc::new(RecordingEngine {
        searched_limits: Default::default(),
        searched_queries: Default::default(),
        search_hits: std::sync::Mutex::new(vec![external_entry(None), external_entry(None)]),
        inspect_external_entry: Default::default(),
        inspect_summaries: Default::default(),
        search_error: Default::default(),
        search_coverage: Default::default(),
        continued_tokens: Default::default(),
        fetched: Default::default(),
    });
    let kernel = test_kernel(
        engine.clone(),
        Arc::new(BigOutputDispatcher {
            output: ToolOutput {
                call_id: "c1".into(),
                tool_name: "context.manage".into(),
                ok: true,
                summary: "placeholder".into(),
                model_content: "placeholder".into(),
                artifact_ref: None,
                metadata: serde_json::Value::Null,
            },
        }),
        None,
    );
    let placeholder = || ToolOutput {
        call_id: "c1".into(),
        tool_name: "context.manage".into(),
        ok: true,
        summary: "placeholder".into(),
        model_content: "placeholder".into(),
        artifact_ref: None,
        metadata: serde_json::Value::Null,
    };
    let capped = kernel
        .resolve_engine_query(
            placeholder(),
            EngineQuery::SearchExternal {
                query: "x".into(),
                kind: None,
                scope: None,
                task_id: None,
                label: None,
                limit: 2,
                continuation: None,
            },
        )
        .await;
    assert!(
        capped
            .model_content
            .contains("[coverage] result capped at limit=2"),
        "a limit-filling hit list must carry the cap statement in the body: {}",
        capped.model_content
    );
    assert_eq!(capped.metadata["result_capped"], true);

    // 对照组：命中数低于 limit 的答案不带 cap 声明。
    let uncapped = kernel
        .resolve_engine_query(
            placeholder(),
            EngineQuery::SearchExternal {
                query: "x".into(),
                kind: None,
                scope: None,
                task_id: None,
                label: None,
                limit: 10,
                continuation: None,
            },
        )
        .await;
    assert!(
        !uncapped.model_content.contains("[coverage]"),
        "an answer below the limit stays plain: {}",
        uncapped.model_content
    );
    assert_eq!(uncapped.metadata["result_capped"], false);
}

#[tokio::test]
async fn inspect_renders_the_source_authority() {
    // inspect 元数据视图与 residency/semantic 并列展示来源权威。
    let engine = Arc::new(RecordingEngine {
        searched_limits: Default::default(),
        searched_queries: Default::default(),
        search_hits: Default::default(),
        inspect_external_entry: std::sync::Mutex::new(Some(external_entry(Some("tool-session")))),
        inspect_summaries: Default::default(),
        search_error: Default::default(),
        search_coverage: Default::default(),
        continued_tokens: Default::default(),
        fetched: Default::default(),
    });
    let kernel = test_kernel(
        engine.clone(),
        Arc::new(BigOutputDispatcher {
            output: ToolOutput {
                call_id: "c1".into(),
                tool_name: "context.manage".into(),
                ok: true,
                summary: "placeholder".into(),
                model_content: "placeholder".into(),
                artifact_ref: None,
                metadata: serde_json::Value::Null,
            },
        }),
        None,
    );
    let output = kernel
        .resolve_engine_query(
            ToolOutput {
                call_id: "c1".into(),
                tool_name: "context.manage".into(),
                ok: true,
                summary: "placeholder".into(),
                model_content: "placeholder".into(),
                artifact_ref: None,
                metadata: serde_json::Value::Null,
            },
            EngineQuery::InspectExternal {
                item_id: ContextItemId::new(),
            },
        )
        .await;
    assert!(
        output.model_content.contains("source=tool-session"),
        "inspect must render the source authority: {}",
        output.model_content
    );
    assert_eq!(output.metadata["op"], "inspect");
    assert_eq!(output.metadata["kind"], "context");
}

fn placeholder_output() -> ToolOutput {
    ToolOutput {
        call_id: "c1".into(),
        tool_name: "context.manage".into(),
        ok: true,
        summary: "placeholder".into(),
        model_content: "placeholder".into(),
        artifact_ref: None,
        metadata: serde_json::Value::Null,
    }
}

fn query_kernel(engine: Arc<RecordingEngine>) -> Arc<CoreAuthority> {
    test_kernel(
        engine,
        Arc::new(BigOutputDispatcher {
            output: placeholder_output(),
        }),
        None,
    )
}

fn dead_summary(id: ContextItemId) -> ContextItemSummary {
    ContextItemSummary {
        id,
        kind: ContextKind::Note,
        scope: ContextScope::Task,
        scope_id: None,
        attention: AttentionState::Archived,
        semantic: SemanticState::Tombstoned,
        importance: 0.0,
        relevance: 0.0,
        created_tick: 0,
        created_turn: 0,
        last_access_turn: 0,
        last_selected_turn: 0,
        access_count: 0,
        dependencies: Vec::new(),
        keep_alive: false,
        lease_until_turn: None,
        source: None,
        residency: ContextResidency::Resident,
        selected_current_turn: false,
    }
}

#[tokio::test]
async fn inspect_unknown_is_not_found() {
    let kernel = query_kernel(Arc::new(RecordingEngine::default()));
    let output = kernel
        .resolve_engine_query(
            placeholder_output(),
            EngineQuery::InspectExternal {
                item_id: ContextItemId::new(),
            },
        )
        .await;
    assert!(output.ok);
    assert_eq!(output.metadata["miss"], "not_found");
}

#[tokio::test]
async fn inspect_terminal_item_is_evidence_absent() {
    let item_id = ContextItemId::new();
    let kernel = query_kernel(Arc::new(RecordingEngine {
        inspect_summaries: std::sync::Mutex::new(vec![dead_summary(item_id)]),
        ..Default::default()
    }));
    let output = kernel
        .resolve_engine_query(
            placeholder_output(),
            EngineQuery::InspectExternal { item_id },
        )
        .await;
    assert!(output.ok);
    assert_eq!(output.metadata["miss"], "evidence_absent");
    assert!(
        output.model_content.contains("not current evidence"),
        "{}",
        output.model_content
    );
}

#[tokio::test]
async fn search_provider_error_is_unavailable() {
    let kernel = query_kernel(Arc::new(RecordingEngine {
        search_error: std::sync::Mutex::new(Some("index offline".into())),
        ..Default::default()
    }));
    let output = kernel
        .resolve_engine_query(
            placeholder_output(),
            EngineQuery::SearchExternal {
                query: "x".into(),
                kind: None,
                scope: None,
                task_id: None,
                label: None,
                limit: 10,
                continuation: None,
            },
        )
        .await;
    assert!(!output.ok);
    assert_eq!(output.metadata["miss"], "provider_unavailable");
}

#[tokio::test]
async fn fetch_renders_the_source_authority() {
    // fetch 的头部行携带来源权威，正文仍走有界输出。
    let mut item = test_item("stored body".into());
    item.source = Some("tool-capture".into());
    let engine = Arc::new(RecordingEngine {
        searched_limits: Default::default(),
        searched_queries: Default::default(),
        search_hits: Default::default(),
        inspect_external_entry: Default::default(),
        inspect_summaries: Default::default(),
        search_error: Default::default(),
        search_coverage: Default::default(),
        continued_tokens: Default::default(),
        fetched: std::sync::Mutex::new(Some(item)),
    });
    let kernel = test_kernel(
        engine.clone(),
        Arc::new(BigOutputDispatcher {
            output: ToolOutput {
                call_id: "c1".into(),
                tool_name: "context.manage".into(),
                ok: true,
                summary: "placeholder".into(),
                model_content: "placeholder".into(),
                artifact_ref: None,
                metadata: serde_json::Value::Null,
            },
        }),
        None,
    );
    let output = kernel
        .resolve_engine_query(
            ToolOutput {
                call_id: "c1".into(),
                tool_name: "context.manage".into(),
                ok: true,
                summary: "placeholder".into(),
                model_content: "placeholder".into(),
                artifact_ref: None,
                metadata: serde_json::Value::Null,
            },
            EngineQuery::FetchExternal {
                item_id: ContextItemId::new(),
            },
        )
        .await;
    assert!(
        output.model_content.contains("source=tool-capture"),
        "fetch must render the source authority in the header: {}",
        output.model_content
    );
    assert!(output.model_content.contains("stored body"));
    assert!(output.model_content.contains("currency=not_revalidated"));
    assert!(output.model_content.contains("created_context_turn="));
    assert!(output.model_content.contains("Fetching does not refresh"));
}

#[tokio::test]
async fn fetch_of_resident_names_catalog_not_working_set() {
    let mut entry = external_entry(None);
    entry.residency = ContextResidency::Resident;
    let kernel = query_kernel(Arc::new(RecordingEngine {
        inspect_external_entry: std::sync::Mutex::new(Some(entry)),
        ..Default::default()
    }));
    let output = kernel
        .resolve_engine_query(
            placeholder_output(),
            EngineQuery::FetchExternal {
                item_id: ContextItemId::new(),
            },
        )
        .await;
    assert!(output.ok);
    assert_eq!(output.summary, "item in catalog, not stored");
    assert!(
        output.model_content.contains("lives in the catalog")
            && output
                .model_content
                .contains("not the selected working set"),
        "a Resident fetch names the catalog location, not the working set: {}",
        output.model_content
    );
    assert!(
        !output.model_content.contains("already in the working set"),
        "must not claim the body is already in the prompt: {}",
        output.model_content
    );
}

// --- ACI v2 shadow mode (IntentShadowGate) ---

/// A deterministic shadow gate for the kernel integration test.
struct FixedShadowGate(agent_contracts::ShadowVerdict);

#[async_trait::async_trait]
impl agent_contracts::IntentShadowGate for FixedShadowGate {
    async fn shadow_verdict(
        &self,
        _call: &ToolCall,
        _spec: &ToolSpec,
    ) -> agent_contracts::ShadowVerdict {
        self.0.clone()
    }
}

#[tokio::test]
async fn execute_tool_publishes_the_shadow_decision_event() {
    let shadow = Arc::new(FixedShadowGate(agent_contracts::ShadowVerdict::Denied {
        reason: "no live standing grant matches the derived intent (workspace write to 'x')".into(),
    }));
    let kernel = Arc::new(CoreAuthority::new(
        CoreAuthorityConfig {
            shadow_gate: Some(shadow),
            ..CoreAuthorityConfig::default()
        },
        Arc::new(RecordingEngine {
            searched_limits: Default::default(),
            searched_queries: Default::default(),
            search_hits: Default::default(),
            inspect_external_entry: Default::default(),
            inspect_summaries: Default::default(),
            search_error: Default::default(),
            search_coverage: Default::default(),
            continued_tokens: Default::default(),
            fetched: Default::default(),
        }),
        Arc::new(BigOutputDispatcher {
            output: ToolOutput {
                call_id: "c1".into(),
                tool_name: "big.tool".into(),
                ok: true,
                summary: "done".into(),
                model_content: "ok".into(),
                artifact_ref: None,
                metadata: serde_json::Value::Null,
            },
        }),
        Arc::new(AllowAllApproval),
        None,
        None,
    ));
    let mut events = kernel.event_sender().subscribe();

    let tool_call = call("big.tool");
    let generation = kernel.current_authority_epoch();
    let execution = kernel
        .execute_tool(
            operation_identity(&kernel, &tool_call, generation),
            tool_call,
            CancellationToken::new(),
            &surface_with("big.tool"),
            generation,
        )
        .await;
    let crate::port::CoreToolExecution { outcome, lease, .. } = execution;
    assert!(
        lease.is_none(),
        "a read-only call carries no commit-time lease"
    );
    assert!(
        matches!(outcome, ToolOutcome::Value(_)),
        "the legacy gate still runs and the call executes"
    );

    // Admission publication now precedes every execution lifecycle row;
    // scan the bounded prefix for the shadow comparison under test.
    let mut decision = None;
    for _ in 0..4 {
        let envelope = tokio::time::timeout(std::time::Duration::from_secs(2), events.recv())
            .await
            .expect("a ShadowDecision event must be published")
            .expect("stream open");
        if let RuntimeEvent::ShadowDecision {
            call_name,
            legacy_allowed,
            shadow,
        } = envelope.event
        {
            decision = Some((call_name, legacy_allowed, shadow));
            break;
        }
    }
    let (call_name, legacy_allowed, shadow) =
        decision.expect("the bounded execution prefix must contain ShadowDecision");
    assert_eq!(call_name, "big.tool");
    assert!(legacy_allowed, "the legacy AllowAll gate allowed the call");
    assert!(
        matches!(shadow, agent_contracts::ShadowVerdict::Denied { .. }),
        "the shadow gate recorded its v2 refusal"
    );
}

/// Read the next `LeaseIssued` audit row, skipping any events published
/// before it (the shadow comparison lands first).
async fn next_lease_issued(
    events: &mut tokio::sync::broadcast::Receiver<agent_contracts::RuntimeEventEnvelope>,
) -> agent_contracts::RuntimeEvent {
    for _ in 0..4 {
        let envelope = tokio::time::timeout(std::time::Duration::from_secs(2), events.recv())
            .await
            .expect("a lease audit event must be published")
            .expect("stream open");
        if let agent_contracts::RuntimeEvent::LeaseIssued { .. } = envelope.event {
            return envelope.event;
        }
    }
    panic!("no LeaseIssued event published");
}

#[tokio::test]
async fn execute_tool_mints_a_commit_time_lease_for_side_effecting_calls() {
    let shadow = Arc::new(FixedShadowGate(agent_contracts::ShadowVerdict::Granted {
        grant_id: "g-1".into(),
        reason: "workspace write inside grant g-1".into(),
    }));
    let kernel = Arc::new(CoreAuthority::new(
        CoreAuthorityConfig {
            shadow_gate: Some(shadow),
            lease_ttl_ms: Some(5_000),
            host_policies: Some(Arc::new(tool_runtime::BuiltinToolPolicies)),
            ..CoreAuthorityConfig::default()
        },
        Arc::new(RecordingEngine {
            searched_limits: Default::default(),
            searched_queries: Default::default(),
            search_hits: Default::default(),
            inspect_external_entry: Default::default(),
            inspect_summaries: Default::default(),
            search_error: Default::default(),
            search_coverage: Default::default(),
            continued_tokens: Default::default(),
            fetched: Default::default(),
        }),
        Arc::new(EchoDispatcher {
            output: ToolOutput {
                call_id: "c1".into(),
                tool_name: "fs.write".into(),
                ok: true,
                summary: "done".into(),
                model_content: "ok".into(),
                artifact_ref: None,
                metadata: serde_json::Value::Null,
            },
        }),
        Arc::new(AllowAllApproval),
        None,
        None,
    ));
    let mut events = kernel.event_sender().subscribe();

    let surface = ToolSurfaceSnapshot {
        specs: vec![ToolSpec {
            name: "fs.write".into(),
            description: "write".into(),
            input_schema: serde_json::json!({}),
            risk: ToolRisk::WorkspaceWrite,
            output_budget: None,
            roles: vec![ToolSemanticRole::Mutate],
        }],
        ..ToolSurfaceSnapshot::default()
    };
    let write_call = ToolCall {
        id: "c1".into(),
        name: "fs.write".into(),
        arguments: serde_json::json!({"path": "src/main.rs", "content": "fn main() {}"}),
    };
    let generation = kernel.current_authority_epoch();
    let execution = kernel
        .execute_tool(
            operation_identity(&kernel, &write_call, generation),
            write_call,
            CancellationToken::new(),
            &surface,
            generation,
        )
        .await;
    let crate::port::CoreToolExecution { outcome, lease, .. } = execution;
    assert!(matches!(outcome, ToolOutcome::Value(_)));
    let lease = lease.expect("a side-effecting call must mint a lease");
    assert_eq!(
        lease.operation_generation, generation,
        "the lease is bound to the operation generation"
    );
    assert_eq!(
        lease.grant_id.as_deref(),
        Some("g-1"),
        "the covering grant from the v2 shadow verdict is recorded"
    );
    assert_eq!(
        lease.intent,
        agent_contracts::EffectIntent::WorkspaceWrite {
            path: "src/main.rs".into(),
            content_bytes: "fn main() {}".len() as u64,
        }
    );
    let now = now_ms();
    assert!(
        lease.issued_at_ms <= now && now <= lease.expires_at_ms,
        "the lease window contains the present instant"
    );
    assert_eq!(
        lease.expires_at_ms - lease.issued_at_ms,
        5_000,
        "the configured TTL bounds the lease window"
    );

    // The bounded audit row is published beside the shadow comparison.
    let RuntimeEvent::LeaseIssued {
        lease_id,
        call_name,
        grant_id,
        expires_at_ms,
    } = next_lease_issued(&mut events).await
    else {
        panic!("expected LeaseIssued");
    };
    assert_eq!(lease_id, lease.lease_id);
    assert_eq!(call_name, "fs.write");
    assert_eq!(grant_id.as_deref(), Some("g-1"));
    assert_eq!(expires_at_ms, lease.expires_at_ms);
}

#[tokio::test]
async fn execute_tool_rejects_a_stale_authority_epoch_before_dispatch() {
    let executions = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    struct CountingTools(Arc<std::sync::atomic::AtomicUsize>);
    #[async_trait::async_trait]
    impl ToolDispatcher for CountingTools {
        fn specs(&self) -> Vec<ToolSpec> {
            vec![ToolSpec {
                name: "count.tool".into(),
                description: "count dispatches".into(),
                input_schema: serde_json::json!({}),
                risk: ToolRisk::ReadOnly,
                output_budget: None,
                roles: Vec::new(),
            }]
        }

        async fn execute(&self, request: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(ToolOutcome::Value(ToolOutput {
                call_id: request.call.id,
                tool_name: request.call.name,
                ok: true,
                summary: "executed".into(),
                model_content: "executed".into(),
                artifact_ref: None,
                metadata: serde_json::Value::Null,
            }))
        }
    }

    let kernel = CoreAuthority::new(
        CoreAuthorityConfig::default(),
        Arc::new(RecordingEngine {
            searched_limits: Default::default(),
            searched_queries: Default::default(),
            search_hits: Default::default(),
            inspect_external_entry: Default::default(),
            inspect_summaries: Default::default(),
            search_error: Default::default(),
            search_coverage: Default::default(),
            continued_tokens: Default::default(),
            fetched: Default::default(),
        }),
        Arc::new(CountingTools(executions.clone())),
        Arc::new(AllowAllApproval),
        None,
        None,
    );
    let stale = kernel.current_authority_epoch();
    kernel.advance_authority_epoch(stale).unwrap();
    let surface = ToolSurfaceSnapshot {
        specs: kernel.tools.specs(),
        ..ToolSurfaceSnapshot::default()
    };
    let tool_call = ToolCall {
        id: "stale-call".into(),
        name: "count.tool".into(),
        arguments: serde_json::json!({}),
    };
    let execution = kernel
        .execute_tool(
            operation_identity(&kernel, &tool_call, stale),
            tool_call,
            CancellationToken::new(),
            &surface,
            stale,
        )
        .await;
    let crate::port::CoreToolExecution { outcome, lease, .. } = execution;
    assert!(lease.is_none());
    assert_eq!(executions.load(std::sync::atomic::Ordering::SeqCst), 0);
    let ToolOutcome::Value(output) = outcome else {
        panic!("stale dispatch must return a bounded value error")
    };
    assert!(!output.ok);
    assert!(output.model_content.contains("authority fence"));
}

#[tokio::test]
async fn execute_tool_rechecks_epoch_after_awaiting_approval() {
    struct BlockingApproval {
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    }
    #[async_trait::async_trait]
    impl ApprovalGate for BlockingApproval {
        async fn authorize(
            &self,
            _call: &ToolCall,
            _spec: &ToolSpec,
            _cancel: &CancellationToken,
        ) -> AgentResult<ApprovalDecision> {
            self.entered.notify_one();
            self.release.notified().await;
            Ok(ApprovalDecision::Allow)
        }
    }

    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let executions = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    struct CountingTools(Arc<std::sync::atomic::AtomicUsize>);
    #[async_trait::async_trait]
    impl ToolDispatcher for CountingTools {
        fn specs(&self) -> Vec<ToolSpec> {
            vec![ToolSpec {
                name: "count.tool".into(),
                description: "count dispatches".into(),
                input_schema: serde_json::json!({}),
                risk: ToolRisk::ReadOnly,
                output_budget: None,
                roles: Vec::new(),
            }]
        }
        async fn execute(&self, request: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(ToolOutcome::Value(tool_error_output(
                &request.call,
                "executed".into(),
            )))
        }
    }

    let kernel = Arc::new(CoreAuthority::new(
        CoreAuthorityConfig::default(),
        Arc::new(RecordingEngine {
            searched_limits: Default::default(),
            searched_queries: Default::default(),
            search_hits: Default::default(),
            inspect_external_entry: Default::default(),
            inspect_summaries: Default::default(),
            search_error: Default::default(),
            search_coverage: Default::default(),
            continued_tokens: Default::default(),
            fetched: Default::default(),
        }),
        Arc::new(CountingTools(executions.clone())),
        Arc::new(BlockingApproval {
            entered: entered.clone(),
            release: release.clone(),
        }),
        None,
        None,
    ));
    let generation = kernel.current_authority_epoch();
    let surface = ToolSurfaceSnapshot {
        specs: kernel.tools.specs(),
        ..ToolSurfaceSnapshot::default()
    };
    let running = {
        let kernel = kernel.clone();
        tokio::spawn(async move {
            let tool_call = ToolCall {
                id: "approval-race".into(),
                name: "count.tool".into(),
                arguments: serde_json::json!({}),
            };
            kernel
                .execute_tool(
                    operation_identity(&kernel, &tool_call, generation),
                    tool_call,
                    CancellationToken::new(),
                    &surface,
                    generation,
                )
                .await
        })
    };
    entered.notified().await;
    kernel.advance_authority_epoch(generation).unwrap();
    release.notify_one();
    let crate::port::CoreToolExecution { outcome, lease, .. } = running.await.unwrap();
    assert!(lease.is_none());
    assert_eq!(executions.load(std::sync::atomic::Ordering::SeqCst), 0);
    let ToolOutcome::Value(output) = outcome else {
        panic!("stale post-approval dispatch must be a value error")
    };
    assert!(output.model_content.contains("stale"));
}

#[tokio::test]
async fn lease_is_minted_even_when_the_shadow_gate_denies() {
    // Shadow is observational: the legacy gate allowed the call, so it
    // executes and mints a lease. The lease records that no v2 grant
    // covered the intent — the audit truth, not an enforcement stop.
    let shadow = Arc::new(FixedShadowGate(agent_contracts::ShadowVerdict::Denied {
        reason: "no live standing grant matches the derived intent".into(),
    }));
    let kernel = Arc::new(CoreAuthority::new(
        CoreAuthorityConfig {
            shadow_gate: Some(shadow),
            host_policies: Some(Arc::new(tool_runtime::BuiltinToolPolicies)),
            ..CoreAuthorityConfig::default()
        },
        Arc::new(RecordingEngine {
            searched_limits: Default::default(),
            searched_queries: Default::default(),
            search_hits: Default::default(),
            inspect_external_entry: Default::default(),
            inspect_summaries: Default::default(),
            search_error: Default::default(),
            search_coverage: Default::default(),
            continued_tokens: Default::default(),
            fetched: Default::default(),
        }),
        Arc::new(EchoDispatcher {
            output: ToolOutput {
                call_id: "c1".into(),
                tool_name: "shell.exec".into(),
                ok: true,
                summary: "done".into(),
                model_content: "ok".into(),
                artifact_ref: None,
                metadata: serde_json::Value::Null,
            },
        }),
        Arc::new(AllowAllApproval),
        None,
        None,
    ));

    let surface = ToolSurfaceSnapshot {
        specs: vec![ToolSpec {
            name: "shell.exec".into(),
            description: "run".into(),
            input_schema: serde_json::json!({}),
            risk: ToolRisk::ProcessExecution,
            output_budget: None,
            roles: vec![ToolSemanticRole::EscapeHatch],
        }],
        ..ToolSurfaceSnapshot::default()
    };
    let tool_call = ToolCall {
        id: "c1".into(),
        name: "shell.exec".into(),
        arguments: serde_json::json!({"command": "cargo test"}),
    };
    let generation = kernel.current_authority_epoch();
    let execution = kernel
        .execute_tool(
            operation_identity(&kernel, &tool_call, generation),
            tool_call,
            CancellationToken::new(),
            &surface,
            generation,
        )
        .await;
    let crate::port::CoreToolExecution { lease, .. } = execution;
    let lease = lease.expect("a side-effecting call mints a lease");
    assert_eq!(
        lease.grant_id, None,
        "a shadow-denied call records that no v2 grant covered it"
    );
    assert_eq!(
        lease.intent,
        agent_contracts::shell_exec_intent("", "cargo test")
    );
}

/// 启动对账的经纪咨询面：工作区不管理该效果时，持久预留分类直接
/// 决定终结——Ambiguous 围栏，NotApplied 无围栏地终结。
struct ReconciliationStubBroker {
    result: EffectReconciliation,
}

#[async_trait::async_trait]
impl crate::port::EffectBroker for ReconciliationStubBroker {
    async fn reserve(&self, _reservation: crate::port::EffectReservation) -> AgentResult<String> {
        panic!("startup reconciliation never reserves")
    }

    async fn dispatch(
        &self,
        _reserved: crate::port::ReservedEffect,
    ) -> agent_contracts::EffectReceipt {
        panic!("startup reconciliation never dispatches")
    }

    async fn ack(&self, _ack: crate::port::EffectAck) -> AgentResult<()> {
        panic!("startup reconciliation never acknowledges")
    }

    fn reconcile_reservation(
        &self,
        _context: &OperationEffectContext,
    ) -> AgentResult<Option<EffectReconciliation>> {
        Ok(Some(self.result.clone()))
    }
}

fn registry_with_prepared_effect(
    effect_id: EffectId,
) -> (OperationRegistry, ToolOperationIdentity) {
    let registry = OperationRegistry::new(DEFAULT_OPERATION_REGISTRY_CAPACITY);
    let identity = ToolOperationIdentity {
        run_id: RunId::new(),
        task_id: None,
        turn_id: TurnId::new(),
        scope_id: None,
        operation_id: OperationId::new(),
        generation: 1,
        call_id: "call-1".into(),
        tool_name: "cap.remote".into(),
        argument_digest: ArgumentDigest::sha256_bytes(b"args"),
    };
    registry.accept(identity.clone()).unwrap();
    registry
        .mark_executing(identity.operation_id, Some(effect_id))
        .unwrap();
    registry
        .mark_prepared(identity.operation_id, effect_id)
        .unwrap();
    (registry, identity)
}

#[test]
fn broker_reconciliation_fences_an_ambiguous_reserved_effect() {
    let effect_id = EffectId::new();
    let (registry, identity) = registry_with_prepared_effect(effect_id);
    let broker = ReconciliationStubBroker {
        result: EffectReconciliation::Ambiguous {
            reason: "fixture ambiguity".into(),
        },
    };
    let snapshot = match registry.query(identity.operation_id) {
        OperationQueryResult::Found { snapshot } => snapshot,
        other => panic!("unexpected query result: {other:?}"),
    };
    assert!(reconcile_recovered_effect(
        &registry,
        None,
        Some(&broker as &dyn crate::port::EffectBroker),
        *snapshot,
        effect_id
    ));
    assert!(matches!(
        registry.recovery_status(),
        AuthorityRecoveryStatus::RecoveryRequired { .. }
    ));
}

#[test]
fn broker_reconciliation_settles_not_applied_without_fencing() {
    let effect_id = EffectId::new();
    let (registry, identity) = registry_with_prepared_effect(effect_id);
    let broker = ReconciliationStubBroker {
        result: EffectReconciliation::NotApplied {
            evidence: Some("fixture: never dispatched".into()),
        },
    };
    let snapshot = match registry.query(identity.operation_id) {
        OperationQueryResult::Found { snapshot } => snapshot,
        other => panic!("unexpected query result: {other:?}"),
    };
    assert!(reconcile_recovered_effect(
        &registry,
        None,
        Some(&broker as &dyn crate::port::EffectBroker),
        *snapshot,
        effect_id
    ));
    assert!(matches!(
        registry.recovery_status(),
        AuthorityRecoveryStatus::Ready
    ));
    match registry.query(identity.operation_id) {
        OperationQueryResult::Found { snapshot } => assert!(
            matches!(
                snapshot.state,
                OperationState::Terminal {
                    terminal: OperationTerminal::NotApplied { .. },
                    ..
                }
            ),
            "expected a NotApplied terminal, got {:?}",
            snapshot.state
        ),
        other => panic!("unexpected query result: {other:?}"),
    }
}

/// Counts every approval call; used to prove the schema gate fires strictly
/// before the approval gate.
struct CountingApproval(std::sync::Arc<std::sync::atomic::AtomicUsize>);

#[async_trait::async_trait]
impl ApprovalGate for CountingApproval {
    async fn authorize(
        &self,
        _call: &ToolCall,
        _spec: &ToolSpec,
        _cancel: &CancellationToken,
    ) -> AgentResult<ApprovalDecision> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(ApprovalDecision::Allow)
    }
}

/// Panics if dispatch is reached; proves a refusal happened earlier.
struct PanicDispatcher;

#[async_trait::async_trait]
impl ToolDispatcher for PanicDispatcher {
    fn specs(&self) -> Vec<ToolSpec> {
        Vec::new()
    }
    async fn execute(&self, _request: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
        panic!("dispatch must not run for a schema-refused call")
    }
}

/// A `Path`-typed tool whose round-surface profile is compiled and attached.
fn typed_surface() -> ToolSurfaceSnapshot {
    let profile = agent_contracts::SchemaProfile::compile(&serde_json::json!({
        "type": "object",
        "properties": {"path": {"type": "string"}},
        "required": ["path"],
        "additionalProperties": false,
    }))
    .unwrap();
    ToolSurfaceSnapshot {
        specs: vec![ToolSpec {
            name: "typed.tool".into(),
            description: "typed surface fixture".into(),
            input_schema: serde_json::json!({"type": "object"}),
            risk: ToolRisk::ReadOnly,
            output_budget: None,
            roles: Vec::new(),
        }],
        schema_profiles: std::collections::BTreeMap::from([("typed.tool".to_string(), profile)]),
        ..ToolSurfaceSnapshot::default()
    }
}

/// Arguments that fail the compiled round-surface schema are a typed
/// no-dispatch result: the approval gate is never consulted, dispatch never
/// runs, and the outcome carries the JSON pointer plus expected/observed
/// shapes. No effect journal row and no completion debt can attach.
#[tokio::test]
async fn schema_mismatch_refuses_before_approval_or_dispatch() {
    let approvals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let kernel = Arc::new(CoreAuthority::new(
        CoreAuthorityConfig::default(),
        Arc::new(RecordingEngine::default()),
        Arc::new(PanicDispatcher),
        Arc::new(CountingApproval(approvals.clone())),
        None,
        None,
    ));
    let surface = typed_surface();
    let mut tool_call = call("typed.tool");
    tool_call.arguments = serde_json::json!({"bad": 1});
    let generation = kernel.current_authority_epoch();
    let execution = kernel
        .execute_tool(
            operation_identity(&kernel, &tool_call, generation),
            tool_call,
            CancellationToken::new(),
            &surface,
            generation,
        )
        .await;
    let ToolOutcome::Value(output) = execution.outcome else {
        panic!("schema refusal is a plain value outcome")
    };
    assert!(!output.ok, "{}", output.model_content);
    assert_eq!(output.metadata["schema"]["pointer"], "");
    assert_eq!(
        output.metadata["schema"]["repair_shape"]["required_fields"],
        serde_json::json!(["path"])
    );
    assert!(
        output.model_content.contains("required_fields") && output.model_content.contains("path"),
        "the same immutable schema must provide a bounded actionable repair shape: {}",
        output.model_content
    );
    assert!(
        output.metadata["schema"]["expected"]
            .as_str()
            .is_some_and(|text| text.contains("required field 'path'")),
        "{}",
        output.metadata
    );
    assert!(execution.lease.is_none());
    assert!(execution.effect_id.is_none());
    assert_eq!(approvals.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[test]
fn nested_schema_repair_shape_explains_the_whole_required_object() {
    let schema = serde_json::json!({
        "type":"object", "properties":{"files":{"type":"array","items":{
            "type":"object","required":["path","hunks"],"properties":{
                "path":{"type":"string"},"hunks":{"type":"array","items":{
                    "type":"object","required":["op","old","new"],"properties":{
                        "op":{"type":"string","enum":["replace","insert_before","insert_after"]},
                        "old":{"type":"string"},"new":{"type":"string"}
                    }
                }}
            }
        }}}
    });
    let profile = agent_contracts::SchemaProfile::compile(&schema).unwrap();
    let shape = profile.repair_shape("/files/0/hunks/0");
    assert_eq!(
        shape["required_fields"],
        serde_json::json!(["new", "old", "op"])
    );
    assert!(
        shape["fields"]
            .as_array()
            .unwrap()
            .iter()
            .any(|field| field["name"] == "op"
                && field["enum"]
                    == serde_json::json!(["replace", "insert_before", "insert_after"]))
    );
    assert_eq!(
        profile.repair_shape("/files/0")["required_fields"],
        serde_json::json!(["hunks", "path"])
    );
}

#[test]
fn schema_repair_shape_bounds_output_and_omits_free_form_annotations() {
    let properties: serde_json::Map<String, serde_json::Value> = (0..100)
        .map(|index| {
            (
                format!("field-{index:03}-{}", "x".repeat(45)),
                serde_json::json!({
                    "type":"string","description":"synthetic-private-description",
                    "enum":["one", "two", "x".repeat(200)]
                }),
            )
        })
        .collect();
    let schema = serde_json::json!({"type":"object","properties":properties});
    let shape = agent_contracts::SchemaProfile::compile(&schema)
        .unwrap()
        .repair_shape("");
    assert!(shape.to_string().len() <= 2048);
    assert!(!shape.to_string().contains("synthetic-private-description"));
    assert!(!shape.to_string().contains(&"x".repeat(200)));
}

#[tokio::test]
async fn scalar_schema_refusal_exposes_constraints_without_authorizing_a_repair() {
    let approvals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let kernel = Arc::new(CoreAuthority::new(
        CoreAuthorityConfig::default(),
        Arc::new(RecordingEngine::default()),
        Arc::new(PanicDispatcher),
        Arc::new(CountingApproval(approvals.clone())),
        None,
        None,
    ));
    let schema = serde_json::json!({
        "type":"object", "required":["op","limit"],
        "properties":{
            "op":{"type":"string","enum":["search","inspect","load"]},
            "limit":{"type":"integer","minimum":1,"maximum":8}
        }
    });
    let mut surface = typed_surface();
    surface.specs[0].input_schema = schema.clone();
    surface.schema_profiles.insert(
        "typed.tool".into(),
        agent_contracts::SchemaProfile::compile(&schema).unwrap(),
    );
    for (arguments, pointer) in [
        (serde_json::json!({"op":"fetch","limit":1}), "/op"),
        (serde_json::json!({"op":"inspect","limit":99}), "/limit"),
    ] {
        let mut tool_call = call("typed.tool");
        tool_call.arguments = arguments;
        let generation = kernel.current_authority_epoch();
        let execution = kernel
            .execute_tool(
                operation_identity(&kernel, &tool_call, generation),
                tool_call,
                CancellationToken::new(),
                &surface,
                generation,
            )
            .await;
        let ToolOutcome::Value(output) = execution.outcome else {
            panic!("schema refusal must stay a plain no-dispatch result")
        };
        assert_eq!(output.metadata["schema"]["pointer"], pointer);
        let shape = &output.metadata["schema"]["repair_shape"];
        if pointer == "/op" {
            assert_eq!(
                shape["enum"],
                serde_json::json!(["search", "inspect", "load"])
            );
            assert_eq!(shape["enum_values_omitted"], 0);
        } else {
            assert_eq!(shape["minimum"], 1);
            assert_eq!(shape["maximum"], 8);
        }
        assert!(shape.to_string().len() <= 2048);
        assert!(execution.lease.is_none());
        assert!(execution.effect_id.is_none());
        assert_eq!(approvals.load(std::sync::atomic::Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn malformed_process_executable_is_a_repairable_schema_failure_not_a_grant_denial() {
    let approvals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let kernel = Arc::new(CoreAuthority::new(
        CoreAuthorityConfig::default(),
        Arc::new(RecordingEngine::default()),
        Arc::new(PanicDispatcher),
        Arc::new(CountingApproval(approvals.clone())),
        None,
        None,
    ));
    let schema = serde_json::json!({
        "type": "object", "required": ["argv"],
        "properties": {"argv": {"type": "array", "minItems": 1,
            "items": {"type": "string"}}},
    });
    let spec = ToolSpec {
        name: "process.run".into(),
        description: "run argv".into(),
        input_schema: schema.clone(),
        risk: ToolRisk::ProcessExecution,
        output_budget: None,
        roles: vec![ToolSemanticRole::EscapeHatch],
    };
    let surface = ToolSurfaceSnapshot {
        specs: vec![spec.clone()],
        schema_profiles: std::collections::BTreeMap::from([(
            spec.name.clone(),
            agent_contracts::SchemaProfile::compile(&schema).unwrap(),
        )]),
        ..ToolSurfaceSnapshot::default()
    };
    for (index, executable) in ["", "   ", "\"python3\"", "'python3'"]
        .into_iter()
        .enumerate()
    {
        let mut tool_call = call("process.run");
        tool_call.id = format!("invalid-{index}");
        tool_call.arguments = serde_json::json!({"argv": [executable, "python3"]});
        let generation = kernel.current_authority_epoch();
        let execution = kernel
            .execute_tool(
                operation_identity(&kernel, &tool_call, generation),
                tool_call,
                CancellationToken::new(),
                &surface,
                generation,
            )
            .await;
        let ToolOutcome::Value(output) = execution.outcome else {
            panic!("invalid argv must be a plain no-dispatch result")
        };
        assert_eq!(
            output.failure_class(),
            Some(agent_contracts::ToolFailureClass::SchemaMismatch)
        );
        assert_eq!(output.metadata["schema"]["pointer"], "/argv/0");
        assert!(execution.lease.is_none());
        assert!(execution.effect_id.is_none());
    }
    assert_eq!(approvals.load(std::sync::atomic::Ordering::SeqCst), 0);
    let mut valid = call("process.run");
    valid.arguments = serde_json::json!({"argv": ["python3", "-c", ""]});
    assert!(
        surface.schema_profiles["process.run"]
            .validate(&valid.arguments)
            .is_ok()
    );
    assert!(invalid_process_executable(&valid, &spec).is_none());
}

/// Matching arguments pass the schema gate and reach approval plus dispatch
/// exactly as before.
#[tokio::test]
async fn schema_valid_arguments_reach_approval_and_dispatch() {
    let approvals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let dispatcher = Arc::new(EchoDispatcher {
        output: ToolOutput {
            call_id: "call-ok".into(),
            tool_name: "typed.tool".into(),
            ok: true,
            summary: "ok".into(),
            model_content: "ok".into(),
            artifact_ref: None,
            metadata: serde_json::Value::Null,
        },
    });
    let kernel = Arc::new(CoreAuthority::new(
        CoreAuthorityConfig::default(),
        Arc::new(RecordingEngine::default()),
        dispatcher,
        Arc::new(CountingApproval(approvals.clone())),
        None,
        None,
    ));
    let surface = typed_surface();
    let mut tool_call = call("typed.tool");
    tool_call.arguments = serde_json::json!({"path": "src/lib.rs"});
    let generation = kernel.current_authority_epoch();
    let execution = kernel
        .execute_tool(
            operation_identity(&kernel, &tool_call, generation),
            tool_call,
            CancellationToken::new(),
            &surface,
            generation,
        )
        .await;
    let ToolOutcome::Value(output) = execution.outcome else {
        panic!("a valid call executes to a plain value")
    };
    assert!(output.ok, "{}", output.model_content);
    assert_eq!(approvals.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// A boolean tool argument whose schema narrows to `enum: [false]`.
fn boolean_enum_surface() -> ToolSurfaceSnapshot {
    let profile = agent_contracts::SchemaProfile::compile(&serde_json::json!({
        "type": "object",
        "properties": {"flag": {"type": "boolean", "enum": [false]}},
        "required": ["flag"],
    }))
    .unwrap();
    ToolSurfaceSnapshot {
        specs: vec![ToolSpec {
            name: "typed.tool".into(),
            description: "typed surface fixture".into(),
            input_schema: serde_json::json!({"type": "object"}),
            risk: ToolRisk::ReadOnly,
            output_budget: None,
            roles: Vec::new(),
        }],
        schema_profiles: std::collections::BTreeMap::from([("typed.tool".to_string(), profile)]),
        ..ToolSurfaceSnapshot::default()
    }
}

/// A boolean `enum` must survive schema compilation into the Core gate:
/// `flag: true` against `enum:[false]` is a typed no-dispatch refusal — the
/// approval gate is never consulted, dispatch never runs, no lease or effect
/// row attaches. The profile used to drop the allowed set when building the
/// boolean node, letting `true` pass a gate that only `false` satisfies.
#[tokio::test]
async fn boolean_enum_mismatch_refuses_before_approval_or_dispatch() {
    let approvals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let kernel = Arc::new(CoreAuthority::new(
        CoreAuthorityConfig::default(),
        Arc::new(RecordingEngine::default()),
        Arc::new(PanicDispatcher),
        Arc::new(CountingApproval(approvals.clone())),
        None,
        None,
    ));
    let surface = boolean_enum_surface();
    let mut tool_call = call("typed.tool");
    tool_call.arguments = serde_json::json!({"flag": true});
    let generation = kernel.current_authority_epoch();
    let execution = kernel
        .execute_tool(
            operation_identity(&kernel, &tool_call, generation),
            tool_call,
            CancellationToken::new(),
            &surface,
            generation,
        )
        .await;
    let ToolOutcome::Value(output) = execution.outcome else {
        panic!("schema refusal is a plain value outcome")
    };
    assert!(!output.ok, "{}", output.model_content);
    assert_eq!(output.metadata["schema"]["pointer"], "/flag");
    assert!(
        output.metadata["schema"]["expected"]
            .as_str()
            .is_some_and(|text| text.starts_with("one of [")),
        "{}",
        output.metadata
    );
    assert!(execution.lease.is_none());
    assert!(execution.effect_id.is_none());
    assert_eq!(approvals.load(std::sync::atomic::Ordering::SeqCst), 0);
}

/// The legal control: `flag: false` satisfies `enum:[false]` and reaches
/// approval plus dispatch exactly as before.
#[tokio::test]
async fn boolean_enum_valid_argument_reaches_approval_and_dispatch() {
    let approvals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let dispatcher = Arc::new(EchoDispatcher {
        output: ToolOutput {
            call_id: "call-ok".into(),
            tool_name: "typed.tool".into(),
            ok: true,
            summary: "ok".into(),
            model_content: "ok".into(),
            artifact_ref: None,
            metadata: serde_json::Value::Null,
        },
    });
    let kernel = Arc::new(CoreAuthority::new(
        CoreAuthorityConfig::default(),
        Arc::new(RecordingEngine::default()),
        dispatcher,
        Arc::new(CountingApproval(approvals.clone())),
        None,
        None,
    ));
    let surface = boolean_enum_surface();
    let mut tool_call = call("typed.tool");
    tool_call.arguments = serde_json::json!({"flag": false});
    let generation = kernel.current_authority_epoch();
    let execution = kernel
        .execute_tool(
            operation_identity(&kernel, &tool_call, generation),
            tool_call,
            CancellationToken::new(),
            &surface,
            generation,
        )
        .await;
    let ToolOutcome::Value(output) = execution.outcome else {
        panic!("a valid call executes to a plain value")
    };
    assert!(output.ok, "{}", output.model_content);
    assert_eq!(approvals.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// A plain `integer` profile like any production tool surface.
fn integer_surface() -> ToolSurfaceSnapshot {
    let profile = agent_contracts::SchemaProfile::compile(&serde_json::json!({
        "type": "object",
        "properties": {"n": {"type": "integer"}},
        "required": ["n"],
    }))
    .unwrap();
    ToolSurfaceSnapshot {
        specs: vec![ToolSpec {
            name: "typed.tool".into(),
            description: "typed surface fixture".into(),
            input_schema: serde_json::json!({"type": "object"}),
            risk: ToolRisk::ReadOnly,
            output_budget: None,
            roles: Vec::new(),
        }],
        schema_profiles: std::collections::BTreeMap::from([("typed.tool".to_string(), profile)]),
        ..ToolSurfaceSnapshot::default()
    }
}

/// 9007199254740993 (= 2^53 + 1) passes a plain integer shape check but
/// rounds to 9007199254740992 in the binary64 domain JCS digests, so two
/// distinct arguments would share one `ArgumentDigest` — a canonicalization
/// collision, not a cryptographic one. The Core admission chain must refuse
/// it as a typed no-dispatch result before the approval gate, the effect
/// journal or dispatch ever see it; the executed arguments and the digested
/// identity stay one semantic value.
#[tokio::test]
async fn non_lossless_integer_argument_is_refused_before_approval_or_dispatch() {
    let approvals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let kernel = Arc::new(CoreAuthority::new(
        CoreAuthorityConfig::default(),
        Arc::new(RecordingEngine::default()),
        Arc::new(PanicDispatcher),
        Arc::new(CountingApproval(approvals.clone())),
        None,
        None,
    ));
    let surface = integer_surface();
    let mut tool_call = call("typed.tool");
    tool_call.arguments = serde_json::json!({"n": 9007199254740993i64});
    assert_eq!(tool_call.arguments["n"].as_i64(), Some(9007199254740993));
    assert_ne!(
        tool_call.arguments["n"].as_i64(),
        serde_json::json!(9007199254740992i64).as_i64(),
        "the two raw integers are distinguishable before digesting"
    );
    let generation = kernel.current_authority_epoch();
    let execution = kernel
        .execute_tool(
            operation_identity(&kernel, &tool_call, generation),
            tool_call,
            CancellationToken::new(),
            &surface,
            generation,
        )
        .await;
    let ToolOutcome::Value(output) = execution.outcome else {
        panic!("numeric-domain refusal is a plain value outcome")
    };
    assert!(!output.ok, "{}", output.model_content);
    assert_eq!(output.metadata["schema"]["pointer"], "/n");
    assert!(
        output.metadata["schema"]["expected"]
            .as_str()
            .is_some_and(|text| text.contains("binary64")),
        "{}",
        output.metadata
    );
    assert!(execution.lease.is_none());
    assert!(execution.effect_id.is_none());
    assert_eq!(approvals.load(std::sync::atomic::Ordering::SeqCst), 0);
}

/// The binary64 boundary value itself is exactly representable, keeps its
/// own digest bytes, and executes through the normal admission chain.
#[tokio::test]
async fn integer_at_the_binary64_boundary_still_executes() {
    let approvals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let dispatcher = Arc::new(EchoDispatcher {
        output: ToolOutput {
            call_id: "call-ok".into(),
            tool_name: "typed.tool".into(),
            ok: true,
            summary: "ok".into(),
            model_content: "ok".into(),
            artifact_ref: None,
            metadata: serde_json::Value::Null,
        },
    });
    let kernel = Arc::new(CoreAuthority::new(
        CoreAuthorityConfig::default(),
        Arc::new(RecordingEngine::default()),
        dispatcher,
        Arc::new(CountingApproval(approvals.clone())),
        None,
        None,
    ));
    let surface = integer_surface();
    let mut tool_call = call("typed.tool");
    tool_call.arguments = serde_json::json!({"n": 9007199254740992i64});
    let generation = kernel.current_authority_epoch();
    let execution = kernel
        .execute_tool(
            operation_identity(&kernel, &tool_call, generation),
            tool_call,
            CancellationToken::new(),
            &surface,
            generation,
        )
        .await;
    let ToolOutcome::Value(output) = execution.outcome else {
        panic!("a boundary-valid call executes to a plain value")
    };
    assert!(output.ok, "{}", output.model_content);
    assert_eq!(approvals.load(std::sync::atomic::Ordering::SeqCst), 1);
}
