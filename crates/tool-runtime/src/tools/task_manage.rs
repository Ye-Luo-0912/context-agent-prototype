//! `task.manage` — the model's bounded autonomous progress proposal.
//!
//! The tool does no work itself: it packages the proposal (a compare-and-swap
//! base anchor revision plus optional interpretation / plan / open-loops /
//! one next-action) as a typed `RuntimeDirective::UpdateTaskProgress`. The
//! runtime applies it synchronously at the operation-commit point and writes
//! the authoritative CAS outcome back into the model-visible result, so a
//! stale revision is retryable in the very next round.
//!
//! User and completion authority stay structurally out of reach: the argument
//! schema has no goal, constraints, completion policy, criteria or receipt
//! fields and unknown keys are rejected. Goal/constraint changes keep flowing
//! through the boundary/approval path; trusted hosts declare completion
//! authority through runtime APIs. The catalog-cold default means ordinary
//! turns never see this tool; explicit long-task runs add it as a requirement.

use agent_contracts::{
    AgentError, AgentResult, CancellationToken, MAX_TASK_ANCHOR_ITEM_CHARS,
    MAX_TASK_ANCHOR_LIST_ITEMS, MAX_TASK_ANCHOR_TEXT_CHARS, RunId, RuntimeDirective,
    TaskProgressProposal, ToolOutcome, ToolOutput, ToolRisk, ToolSpec,
};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

use super::Tool;

pub struct TaskManageTool;

impl TaskManageTool {
    pub(crate) fn new() -> Self {
        Self
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ManageArgs {
    base_anchor_revision: u64,
    #[serde(default)]
    resume_notes: Option<Vec<agent_contracts::TaskResumeNote>>,
    #[serde(default)]
    execution_disposition: Option<agent_contracts::ExecutionDispositionReport>,
    #[serde(default)]
    final_answer: Option<String>,
    #[serde(default)]
    validation_checks: Option<Vec<agent_contracts::ValidationCheckProposal>>,
    #[serde(default)]
    current_interpretation: Option<String>,
    #[serde(default)]
    plan_progress: Option<Vec<String>>,
    #[serde(default)]
    open_loops: Option<Vec<String>>,
    #[serde(default)]
    next_action: Option<String>,
}

/// Fail fast on the same bounds the runtime re-validates during the CAS, so
/// a malformed proposal never reaches the task transaction.
fn validate_proposal(args: &ManageArgs) -> AgentResult<()> {
    if let Some(links) = &args.resume_notes {
        agent_contracts::validate_resume_notes(args.next_action.as_deref(), links)
            .map_err(AgentError::InvalidRequest)?;
    }
    if let Some(answer) = &args.final_answer {
        args.execution_disposition
            .as_ref()
            .ok_or_else(|| {
                AgentError::InvalidRequest(
                    "final_answer requires an execution_disposition in the same call".into(),
                )
            })?
            .validate_final_answer(answer)
            .map_err(AgentError::InvalidRequest)?;
    }
    if let Some(report) = &args.execution_disposition {
        report.validate().map_err(AgentError::InvalidRequest)?;
        if let Some(checks) = &args.validation_checks
            && (!checks.is_empty()
                || report.kind != agent_contracts::ExecutionDispositionKind::ReadyForReview
                || args.final_answer.is_none())
        {
            return Err(AgentError::InvalidRequest(
                "Run a registered recipe directly with verify.run. Declare new validation_checks in a separate progress call without execution_disposition or final_answer.".into(),
            ));
        }
        if args.final_answer.is_none()
            && (args.current_interpretation.is_some()
                || args.plan_progress.is_some()
                || args.open_loops.is_some()
                || args.next_action.is_some())
        {
            return Err(AgentError::InvalidRequest(
                "a report-only call uses base_anchor_revision and execution_disposition. Include final_answer to deliver the user reply with descriptive progress, or submit progress separately.".into(),
            ));
        }
    }
    if let Some(checks) = &args.validation_checks {
        agent_contracts::validate_validation_checks(checks).map_err(AgentError::InvalidRequest)?;
    }
    let check_text = |name: &str, value: &str, limit: usize| {
        if value.chars().count() > limit {
            return Err(AgentError::InvalidRequest(format!(
                "{name} is limited to {limit} chars"
            )));
        }
        Ok(())
    };
    if let Some(value) = &args.current_interpretation {
        check_text("current_interpretation", value, MAX_TASK_ANCHOR_TEXT_CHARS)?;
    }
    for (name, list) in [
        ("plan_progress", &args.plan_progress),
        ("open_loops", &args.open_loops),
    ] {
        if let Some(list) = list {
            if list.len() > MAX_TASK_ANCHOR_LIST_ITEMS {
                return Err(AgentError::InvalidRequest(format!(
                    "{name} is limited to {MAX_TASK_ANCHOR_LIST_ITEMS} items"
                )));
            }
            for item in list {
                check_text(name, item, MAX_TASK_ANCHOR_ITEM_CHARS)?;
            }
        }
    }
    if let Some(value) = &args.next_action {
        check_text("next_action", value, MAX_TASK_ANCHOR_ITEM_CHARS)?;
    }
    Ok(())
}

#[async_trait]
impl Tool for TaskManageTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "task.manage".into(),
            description: "CAS progress<=200 chars, reason<=512. Check tags for actual tests, not ordinary work. No grants/PASS/goal edits.".into(),
            input_schema: json!({
                "type": "object",
                "required": ["base_anchor_revision"],
                "additionalProperties": false,
                "description": "Fields replace; omitted stay. Run registered recipes with verify.run. Declare new checks separately. Opaque checks invalidate peers; prefer one complete final consumer with a stable id. Keep details in artifacts. parent_id groups goals; depends_on lists prerequisites. Absent links are unknown; invalid links refuse. Retired evidence stays history.",
                "properties": {
                    "validation_checks": {"type":"array","maxItems":agent_contracts::MAX_VALIDATION_CHECKS,
                        "description":"Replace nodes; required_coverage=needed consumer dimensions, never PASS.",
                        "items":{"type":"object","additionalProperties":false,"required":["id","requirement"],"properties":{
                            "id":{"type":"string","minLength":1,"maxLength":agent_contracts::MAX_VALIDATION_CHECK_ID_CHARS,"pattern":"^[A-Za-z0-9_-]+$"},
                            "requirement":{"type":"string","minLength":1,"maxLength":MAX_TASK_ANCHOR_ITEM_CHARS},
                            "source_paths":{"type":"array","maxItems":agent_contracts::MAX_VALIDATION_SOURCES,"items":{"type":"string","minLength":1,"maxLength":MAX_TASK_ANCHOR_ITEM_CHARS}},
                            "runtime_mode":{"type":"string","maxLength":MAX_TASK_ANCHOR_ITEM_CHARS},
                            "runtime_target":{"type":["string","null"],"maxLength":36,
                                "pattern":"^(?:[0-9a-fA-F]{32}|[0-9a-fA-F]{8}(?:-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})$",
                                "description":"Session UUID; omit if unbound."},
                            "required_coverage":{"type":"array","maxItems":4,"items":{"type":"string","enum":["write_readback","content","freshness","latency"]}},
                            "relations":{"type":"object","additionalProperties":false,"properties":{
                                "parent_id":{"type":"string","minLength":1,"maxLength":agent_contracts::MAX_VALIDATION_CHECK_ID_CHARS,"pattern":"^[A-Za-z0-9_-]+$"},
                                "depends_on":{"type":"array","maxItems":agent_contracts::MAX_VALIDATION_CHECKS-1,"description":"Distinct existing other node ids.","items":{"type":"string","minLength":1,"maxLength":agent_contracts::MAX_VALIDATION_CHECK_ID_CHARS,"pattern":"^[A-Za-z0-9_-]+$"}}
                            }}
                        }}},
                    "base_anchor_revision": {"type": "integer", "minimum": 0, "description": "Observed anchor revision"},
                    "current_interpretation": {"type": "string", "maxLength": MAX_TASK_ANCHOR_TEXT_CHARS},
                    "plan_progress": {"type": "array", "maxItems": MAX_TASK_ANCHOR_LIST_ITEMS, "items": {"type": "string", "maxLength": MAX_TASK_ANCHOR_ITEM_CHARS}},
                    "open_loops": {"type": "array", "maxItems": MAX_TASK_ANCHOR_LIST_ITEMS, "items": {"type": "string", "maxLength": MAX_TASK_ANCHOR_ITEM_CHARS}},
                    "next_action": {"type": "string", "maxLength": MAX_TASK_ANCHOR_ITEM_CHARS}
                }
            }),
            risk: ToolRisk::ReadOnly,
            output_budget: None,
            roles: Vec::new(),
        }
    }

    async fn execute(
        &self,
        _run_id: RunId,
        call_id: &str,
        arguments: Value,
        _effect_context: Option<agent_contracts::OperationEffectContext>,
        _cancel: CancellationToken,
    ) -> AgentResult<ToolOutcome> {
        let args: ManageArgs = serde_json::from_value(arguments)
            .map_err(|e| AgentError::InvalidRequest(format!("task.manage args: {e}")))?;
        validate_proposal(&args)?;

        if let Some(report) = args.execution_disposition {
            // Only the report travels in the directive. Runtime takes any
            // user-facing answer from the Core-admitted model arguments.
            return Ok(ToolOutcome::RuntimeDirective {
                output: ToolOutput {
                    call_id: call_id.into(),
                    tool_name: "task.manage".into(),
                    ok: true,
                    summary: "execution disposition proposed; Runtime must validate the active run"
                        .into(),
                    model_content: String::new(),
                    artifact_ref: None,
                    metadata: json!({"base_anchor_revision":args.base_anchor_revision}),
                }
                .with_native_execution_facts(super::builtin_bound(false)),
                directive: RuntimeDirective::ReportExecutionDisposition {
                    base_anchor_revision: args.base_anchor_revision,
                    report: Box::new(report),
                },
            });
        }

        // Only requested fields move; omitted fields keep their values, so
        // a partial proposal never resets sibling autonomous state.
        let touched = [
            args.validation_checks.is_some(),
            args.current_interpretation.is_some(),
            args.plan_progress.is_some(),
            args.open_loops.is_some(),
            args.next_action.is_some(),
        ]
        .iter()
        .filter(|touched| **touched)
        .count();
        let proposal = TaskProgressProposal {
            base_anchor_revision: args.base_anchor_revision,
            resume_notes: args.resume_notes,
            validation_checks: args.validation_checks,
            current_interpretation: args.current_interpretation,
            plan_progress: args.plan_progress,
            open_loops: args.open_loops,
            next_action: args.next_action,
        };
        Ok(ToolOutcome::RuntimeDirective {
            output: ToolOutput {
                call_id: call_id.into(),
                tool_name: "task.manage".into(),
                ok: true,
                summary: format!(
                    "progress proposed ({touched} field(s)); the runtime applies it against anchor revision {}",
                    proposal.base_anchor_revision
                ),
                model_content: String::new(),
                artifact_ref: None,
                metadata: json!({
                    "base_anchor_revision": proposal.base_anchor_revision,
                    "requested_fields": touched,
                }),
            }
            .with_native_execution_facts(super::builtin_bound(false)),
            directive: RuntimeDirective::UpdateTaskProgress(proposal),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn runtime_target_schema_rejects_endpoint_labels_with_an_exact_repair_path() {
        for spec in [
            TaskManageTool::new().spec(),
            TaskManageTool::new().spec().compact_for_model_surface(),
        ] {
            let profile = agent_contracts::SchemaProfile::compile(&spec.input_schema).unwrap();
            for target in [
                "main:8080",
                "fresh-container",
                "123",
                "aaaaaaaa-bbbbcccc-dddd-eeeeeeeeeeee",
            ] {
                let value = json!({"base_anchor_revision":0,"validation_checks":[{"id":"check","requirement":"fixture","runtime_target":target}]});
                let error = profile.validate(&value).unwrap_err();
                assert_eq!(error.pointer, "/validation_checks/0/runtime_target");
                assert!(profile.repair_shape(&error.pointer)["pattern"].is_string());
            }
            for target in [
                json!(null),
                json!("00112233-4455-6677-8899-aabbccddeeff"),
                json!("00112233445566778899AABBCCDDEEFF"),
            ] {
                let value = json!({"base_anchor_revision":0,"validation_checks":[{"id":"check","requirement":"fixture","runtime_target":target}]});
                assert!(profile.validate(&value).is_ok());
                assert!(serde_json::from_value::<ManageArgs>(value).is_ok());
            }
        }
    }

    #[tokio::test]
    async fn resume_notes_are_bounded_and_cannot_be_submitted_as_a_report_alone() {
        let link = json!({"id":"risk","revision":1});
        let tool = TaskManageTool::new();
        for fields in [
            json!({"resume_notes":[link]}),
            json!({"next_action":" ","resume_notes":[link]}),
            json!({"next_action":"inspect","resume_notes":[]}),
            json!({"next_action":"inspect","resume_notes":[link,link]}),
            json!({"next_action":"inspect","resume_notes":[link,{"id":"b","revision":1},{"id":"c","revision":1}]}),
            json!({"next_action":"inspect","resume_notes":[{"id":"risk","revision":0}]}),
            json!({"next_action":"inspect","resume_notes":[{"id":"risk","revision":1,"text":"untrusted"}]}),
            json!({"next_action":"inspect","resume_notes":[link],"execution_disposition":{"kind":"needs_user_input","reason":"unresolved"}}),
        ] {
            let mut args = fields;
            args["base_anchor_revision"] = json!(0);
            assert!(
                tool.execute(RunId::new(), "test", args, None, CancellationToken::new())
                    .await
                    .is_err()
            );
        }
    }

    #[tokio::test]
    async fn packages_a_bounded_progress_directive() {
        let tool = TaskManageTool::new();
        let completion = tool
            .execute(
                RunId::new(),
                "c",
                json!({
                    "base_anchor_revision": 4,
                    "plan_progress": ["config parsed"],
                    "next_action": "implement delay saturation"
                }),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        match completion {
            ToolOutcome::RuntimeDirective { output, directive } => {
                assert!(output.ok);
                assert_eq!(output.tool_name, "task.manage");
                assert!(output.model_content.is_empty(), "no body may be echoed");
                match directive {
                    RuntimeDirective::UpdateTaskProgress(proposal) => {
                        assert_eq!(proposal.base_anchor_revision, 4);
                        assert_eq!(
                            proposal.plan_progress.as_deref(),
                            Some(&["config parsed".to_string()][..])
                        );
                        assert_eq!(
                            proposal.next_action.as_deref(),
                            Some("implement delay saturation")
                        );
                        assert!(proposal.current_interpretation.is_none());
                        assert!(proposal.open_loops.is_none());
                    }
                    other => panic!("expected a progress directive, got {other:?}"),
                }
            }
            other => panic!("expected a runtime directive, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn unknown_fields_are_rejected_instead_of_silently_ignored() {
        let tool = TaskManageTool::new();
        let refused = tool
            .execute(
                RunId::new(),
                "c",
                json!({"base_anchor_revision": 1, "constraints": ["no network"]}),
                None,
                CancellationToken::new(),
            )
            .await
            .expect_err("user-authority fields must not pass through");
        assert!(refused.to_string().contains("task.manage args"));

        let acceptance = tool
            .execute(
                RunId::new(),
                "c2",
                json!({
                    "base_anchor_revision": 1,
                    "completion_policy": "evidence_required",
                    "acceptance_criteria": [{
                        "description": "tests pass",
                        "coverage_domain": "workspace-tests",
                        "domain_declaration_revision": 3,
                        "domain_source_digest": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                    }]
                }),
                None,
                CancellationToken::new(),
            )
            .await
            .expect_err("model progress cannot mint completion authority");
        assert!(acceptance.to_string().contains("task.manage args"));
    }

    #[tokio::test]
    async fn oversized_fields_fail_before_the_runtime_sees_them() {
        let tool = TaskManageTool::new();
        let oversized = "x".repeat(MAX_TASK_ANCHOR_ITEM_CHARS + 1);
        let refused = tool
            .execute(
                RunId::new(),
                "c",
                json!({
                    "base_anchor_revision": 0,
                    "next_action": oversized
                }),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("limited to"));

        let too_many = vec!["loop".to_string(); MAX_TASK_ANCHOR_LIST_ITEMS + 1];
        let refused = tool
            .execute(
                RunId::new(),
                "c",
                json!({
                    "base_anchor_revision": 0,
                    "open_loops": too_many
                }),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("limited to"));
    }

    #[tokio::test]
    async fn missing_base_revision_is_a_clear_error() {
        let tool = TaskManageTool::new();
        let refused = tool
            .execute(
                RunId::new(),
                "c",
                json!({"next_action": "x"}),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("task.manage args"));
    }

    #[test]
    fn spec_stays_readonly_and_named() {
        let spec = TaskManageTool::new().spec();
        assert_eq!(spec.name, "task.manage");
        assert!(matches!(spec.risk, ToolRisk::ReadOnly));
    }

    #[tokio::test]
    async fn execution_disposition_is_a_separate_bounded_runtime_claim() {
        let tool = TaskManageTool::new();
        let args = json!({"base_anchor_revision":2,"execution_disposition":{"kind":"blocked","blocker":"uncertain_effects","reason":"inspect existing effects before deciding","evidence_call_ids":["observed-call"]}});
        let mut schema = tool.spec().input_schema;
        schema["properties"]["execution_disposition"] =
            agent_contracts::ExecutionDispositionReport::input_schema();
        agent_contracts::SchemaProfile::compile(&schema)
            .unwrap()
            .validate(&args)
            .unwrap();
        let outcome = tool
            .execute(RunId::new(), "report", args, None, CancellationToken::new())
            .await
            .unwrap();
        assert!(matches!(
            outcome,
            ToolOutcome::RuntimeDirective {
                directive: RuntimeDirective::ReportExecutionDisposition {
                    base_anchor_revision: 2,
                    ..
                },
                ..
            }
        ));
        for report in [
            json!({"kind":"blocked","reason":"missing blocker"}),
            json!({"kind":"blocked","blocker":"permission","reason":"missing observation"}),
            json!({"kind":"ready_for_review","blocker":"permission","reason":"not blocked"}),
            json!({"kind":"ready_for_review","reason":"界".repeat(513)}),
            json!({"kind":"ready_for_review","reason":"   "}),
            json!({"kind":"ready_for_review","reason":"claim","task_completed":true}),
            json!({"kind":"blocked","blocker":"permission","reason":"duplicate evidence","evidence_call_ids":["x","x"]}),
        ] {
            assert!(
                tool.execute(
                    RunId::new(),
                    "bad",
                    json!({"base_anchor_revision":0,"execution_disposition":report}),
                    None,
                    CancellationToken::new()
                )
                .await
                .is_err()
            );
        }
        let mixed = tool
            .execute(
                RunId::new(),
                "mixed",
                json!({
                    "base_anchor_revision": 0,
                    "next_action": "change state",
                    "execution_disposition": {"kind": "ready_for_review", "reason": "claim"}
                }),
                None,
                CancellationToken::new(),
            )
            .await;
        assert!(matches!(mixed, Err(AgentError::InvalidRequest(reason))
                if reason.contains("a report-only call uses base_anchor_revision and execution_disposition")));
    }

    #[test]
    fn final_answer_is_explicit_bounded_and_cannot_declare_checks() {
        let args = |kind: &str, answer: &str| -> ManageArgs {
            serde_json::from_value(json!({"base_anchor_revision":0,
                "execution_disposition":{"kind":kind, "reason":"audit reason"},
                "final_answer":answer}))
            .unwrap()
        };
        let cap = agent_contracts::MAX_TOOL_MODEL_CONTENT_CHARS;
        assert!(validate_proposal(&args("ready_for_review", &"界".repeat(cap))).is_ok());
        assert!(validate_proposal(&args("ready_for_review", &"界".repeat(cap + 1))).is_err());
        assert!(validate_proposal(&args("needs_user_input", " \n ")).is_err());
        assert!(validate_proposal(&args("continue", "unissued reply")).is_err());
        let mut no_report = args("ready_for_review", "reply");
        no_report.execution_disposition = None;
        assert!(validate_proposal(&no_report).is_err());
        let mut mixed = args("ready_for_review", "reply");
        mixed.next_action = Some("other work".into());
        assert!(validate_proposal(&mixed).is_ok());
        mixed.validation_checks = Some(Vec::new());
        assert!(validate_proposal(&mixed).is_ok());
        mixed.validation_checks = Some(vec![agent_contracts::ValidationCheckProposal {
            id: "extra".into(),
            requirement: "Validate an additional requirement".into(),
            ..Default::default()
        }]);
        assert!(
            matches!(validate_proposal(&mixed), Err(AgentError::InvalidRequest(reason))
            if reason.contains("directly with verify.run")
                && reason.contains("without execution_disposition or final_answer"))
        );
        mixed.validation_checks = Some(Vec::new());
        mixed.final_answer = None;
        assert!(validate_proposal(&mixed).is_err());
    }

    #[test]
    fn requirement_graph_schema_is_admitted_and_structural_claims_are_checked() {
        let profile =
            agent_contracts::SchemaProfile::compile(&TaskManageTool::new().spec().input_schema)
                .unwrap();
        let valid = json!({"base_anchor_revision":0,"validation_checks":[
            {"id":"a","requirement":"root","relations":{}},
            {"id":"b","requirement":"write","relations":{"parent_id":"a","depends_on":["a"]}}
        ]});
        profile.validate(&valid).unwrap();
        validate_proposal(&serde_json::from_value(valid.clone()).unwrap()).unwrap();
        let mut duplicate = valid.clone();
        duplicate["validation_checks"][1]["relations"]["depends_on"] = json!(["a", "a"]);
        assert!(validate_proposal(&serde_json::from_value(duplicate).unwrap()).is_err());
        let mut forged = valid;
        forged["validation_checks"][1]["relations"]["status"] = json!("done");
        assert!(profile.validate(&forged).is_err());
        assert!(serde_json::from_value::<ManageArgs>(forged).is_err());
    }

    #[test]
    fn schema_and_execution_agree_on_unicode_and_list_bounds() {
        let schema = TaskManageTool::new().spec().input_schema;
        let profile = agent_contracts::SchemaProfile::compile(&schema).unwrap();
        let valid =
            json!({"base_anchor_revision":0,"next_action":"界".repeat(MAX_TASK_ANCHOR_ITEM_CHARS)});
        assert!(profile.validate(&valid).is_ok());
        let args: ManageArgs = serde_json::from_value(valid).unwrap();
        assert!(validate_proposal(&args).is_ok());
        for invalid in [
            json!({"base_anchor_revision":0,"next_action":"界".repeat(MAX_TASK_ANCHOR_ITEM_CHARS+1)}),
            json!({"base_anchor_revision":0,"current_interpretation":"x".repeat(MAX_TASK_ANCHOR_TEXT_CHARS+1)}),
            json!({"base_anchor_revision":0,"open_loops":vec!["loop";MAX_TASK_ANCHOR_LIST_ITEMS+1]}),
            json!({"base_anchor_revision":0,"plan_progress":["x".repeat(MAX_TASK_ANCHOR_ITEM_CHARS+1)]}),
        ] {
            assert!(profile.validate(&invalid).is_err());
            assert!(validate_proposal(&serde_json::from_value(invalid).unwrap()).is_err());
        }
    }
}
