use agent_contracts::{
    AgentResult, CancellationToken, RunId, RuntimeDirective, TaskNoteRequest, ToolOutcome,
    ToolOutput, ToolRisk, ToolSpec,
};
use serde_json::{Value, json};

pub(crate) struct TaskNotesTool;

#[async_trait::async_trait]
impl super::Tool for TaskNotesTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "task.notes".into(),
            description: "Keep a useful hypothesis or observation across turns. Attach evidence_paths or evidence_call_ids when available. Findings, work and failures require evidence. List for source validity.".into(),
            input_schema: json!({
                "type":"object","additionalProperties":false,"required":["op"],
                "properties":{
                    "op":{"type":"string","enum":["list","put"],"description":format!(
                        "list: optional id, expected_revision only with id. put: id, expected_revision (0 to create), kind, text (max {} characters).",
                        agent_contracts::MAX_TASK_NOTE_TEXT)},
                    "id":{"type":"string","minLength":1,"maxLength":64,"pattern":"^[A-Za-z0-9_-]+$","description":"Stable note ID. On list, supply it to recheck this note's source versions. Omit for summaries using available round checks."},
                    "expected_revision":{"type":"integer","minimum":0,"description":"On put, 0 for creation or the current note revision for replacement. On list with an ID, selects that exact saved revision and its sources."},
                    "kind":{"type":"string","enum":["finding","hypothesis","work","failure"]},
                    "scope":{"type":"string","enum":["task","sources"],"description":"Task by default. Use sources for a finding tied to the observed sources."},
                    "text":{"type":"string","minLength":1,"maxLength":agent_contracts::MAX_TASK_NOTE_TEXT},
                    "evidence_call_ids":{"type":"array","minItems":1,"maxItems":agent_contracts::MAX_TASK_NOTE_SOURCES,"items":{"type":"string","maxLength":128}},
                    "evidence_paths":{"type":"array","minItems":1,"maxItems":agent_contracts::MAX_TASK_NOTE_SOURCES,"items":{"type":"string","maxLength":agent_contracts::MAX_RESOURCE_PATH_CHARS},"description":"Exact relative paths already read in full in this turn. Supply this or evidence_call_ids."}
                }
            }),
            risk: ToolRisk::ReadOnly,
            output_budget: None,
            roles: Vec::new(),
        }
    }

    async fn execute(
        &self,
        _run: RunId,
        call_id: &str,
        arguments: Value,
        _effect: Option<agent_contracts::OperationEffectContext>,
        _cancel: CancellationToken,
    ) -> AgentResult<ToolOutcome> {
        let request = TaskNoteRequest::from_tool_arguments(&arguments)?;
        Ok(ToolOutcome::RuntimeDirective {
            output: ToolOutput {
                call_id: call_id.into(),
                tool_name: "task.notes".into(),
                ok: true,
                summary: "task note request awaits Runtime".into(),
                model_content: String::new(),
                artifact_ref: None,
                metadata: json!({}),
            },
            directive: RuntimeDirective::TaskNotes(request),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guide_assessments_accept_only_a_candidate_and_typed_verdict() {
        let valid = json!({"op":"assess_guide","candidate":"a".repeat(32),"verdict":"defer"});
        assert!(matches!(
            TaskNoteRequest::from_tool_arguments(&valid).unwrap(),
            TaskNoteRequest::AssessGuide {
                verdict: agent_contracts::GuideVerdict::Defer,
                ..
            }
        ));
        for (k, v) in [
            ("candidate", json!("no")),
            ("verdict", json!("publish")),
            ("id", json!("x")),
            ("expected_revision", json!(1)),
            ("text", json!("write")),
            ("attention", json!("focus")),
            ("evidence_paths", json!(["x"])),
            ("op", json!("list")),
            ("op", json!("retain")),
        ] {
            let mut args = valid.clone();
            args[k] = v;
            assert!(TaskNoteRequest::from_tool_arguments(&args).is_err(), "{k}");
        }
    }

    #[test]
    fn attention_requires_a_current_revision_and_cannot_mutate_content() {
        let args = json!({"op":"attention","id":"plan","expected_revision":2,"attention":"focus"});
        assert!(matches!(
            TaskNoteRequest::from_tool_arguments(&args).unwrap(),
            TaskNoteRequest::Attention {
                expected_revision: 2,
                attention: agent_contracts::TaskNoteAttention::Focus,
                ..
            }
        ));
        for (key, value) in [
            ("expected_revision", json!(0)),
            ("id", json!("bad id")),
            ("attention", json!("pin")),
            ("text", json!("hidden change")),
            ("kind", json!("work")),
            ("scope", json!("sources")),
            ("evidence_paths", json!(["other"])),
            ("op", json!("list")),
        ] {
            let mut invalid = args.clone();
            invalid[key] = value;
            assert!(
                TaskNoteRequest::from_tool_arguments(&invalid).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn nullable_schema_fields_do_not_change_the_list_operation() {
        let args = TaskNoteRequest::from_tool_arguments(&json!({"op":"list","id":null,"kind":null,
            "expected_revision":null,"text":null,"evidence_call_ids":null}))
        .unwrap();
        assert_eq!(
            args,
            TaskNoteRequest::List {
                id: None,
                revision: None
            }
        );
        assert!(TaskNoteRequest::from_tool_arguments(&json!({"op":"list","grant":null})).is_err());
    }

    #[test]
    fn revision_selection_uses_the_same_argument_name_as_write_cas() {
        let arguments = TaskNoteRequest::from_tool_arguments(&json!({
            "op":"list","id":"finding","expected_revision":3
        }))
        .unwrap();
        assert_eq!(
            arguments,
            TaskNoteRequest::List {
                id: Some("finding".into()),
                revision: Some(3),
            }
        );
        let arguments = TaskNoteRequest::from_tool_arguments(&json!({
            "op":"put","id":"finding","expected_revision":3,"kind":"hypothesis","text":"Revisit after collecting data"
        })).unwrap();
        assert!(matches!(
            arguments,
            TaskNoteRequest::Put {
                expected_revision: 3,
                ..
            }
        ));
    }
}
