use agent_contracts::{
    AgentError, AgentResult, CancellationToken, RunId, RuntimeDirective, TaskNoteRequest,
    ToolOutcome, ToolOutput, ToolRisk, ToolSpec,
};
use serde::Deserialize;
use serde_json::{Value, json};

pub(crate) struct TaskNotesTool;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    op: String,
    id: Option<String>,
    expected_revision: Option<u64>,
    kind: Option<agent_contracts::TaskNoteKind>,
    scope: Option<agent_contracts::TaskNoteScope>,
    text: Option<String>,
    evidence_call_ids: Option<Vec<String>>,
    evidence_paths: Option<Vec<String>>,
    citation: Option<agent_contracts::TaskNoteCitation>,
}

impl Arguments {
    fn request(self) -> AgentResult<TaskNoteRequest> {
        let required = || {
            AgentError::InvalidRequest(
                "task.notes put requires id, expected_revision, kind, text and a source selector"
                    .into(),
            )
        };
        match self.op.as_str() {
            "put" => Ok(TaskNoteRequest::Put {
                id: self.id.ok_or_else(required)?,
                expected_revision: self.expected_revision.ok_or_else(required)?,
                kind: self.kind.ok_or_else(required)?,
                scope: self.scope.unwrap_or_default(),
                text: self.text.ok_or_else(required)?,
                evidence_call_ids: self.evidence_call_ids.unwrap_or_default(),
                evidence_paths: self.evidence_paths.unwrap_or_default(),
                citation: self.citation,
            }),
            "list"
                if self.kind.is_none()
                    && self.scope.is_none()
                    && self.text.is_none()
                    && self.evidence_call_ids.is_none()
                    && self.citation.is_none()
                    && self.evidence_paths.is_none() =>
            {
                Ok(TaskNoteRequest::List {
                    id: self.id,
                    revision: self.expected_revision,
                })
            }
            _ => Err(AgentError::InvalidRequest(
                "task.notes requires list with optional id, or a complete put request".into(),
            )),
        }
    }
}

#[async_trait::async_trait]
impl super::Tool for TaskNotesTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "task.notes".into(),
            description: "Task notes have independent IDs and versions. A condition records when to revisit; a hypothesis records an interpretation. Findings, work and failures require observed evidence.".into(),
            input_schema: json!({
                "type":"object","additionalProperties":false,"required":["op"],
                "properties":{
                    "op":{"type":"string","enum":["list","put"]},
                    "id":{"type":"string","minLength":1,"maxLength":64,"pattern":"^[A-Za-z0-9_-]+$","description":"Stable note ID. On list, supply it to recheck this note's source versions. Omit for summaries using available round checks."},
                    "expected_revision":{"type":"integer","minimum":0,"description":"On put, 0 for creation or the current note revision for replacement. On list with an ID, selects that exact saved revision and its sources."},
                    "kind":{"type":"string","enum":["finding","condition","hypothesis","work","failure"]},
                    "citation":{"type":"object","additionalProperties":false,"required":["id","revision","quote"],
                        "description":"Exact words from a saved task-note revision for a condition or hypothesis. New observations can be attached separately.",
                        "properties":{"id":{"type":"string","maxLength":64},"revision":{"type":"integer","minimum":1},
                            "quote":{"type":"string","minLength":1,"maxLength":agent_contracts::TaskNoteCitation::MAX_QUOTE_CHARS}}},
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
        let args: Arguments = serde_json::from_value(arguments)
            .map_err(|error| AgentError::InvalidRequest(format!("task.notes: {error}")))?;
        let request = args.request()?;
        request.validate().map_err(AgentError::InvalidRequest)?;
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
    fn nullable_schema_fields_do_not_change_the_list_operation() {
        let args: Arguments = serde_json::from_value(json!({"op":"list","id":null,"kind":null,
            "expected_revision":null,"text":null,"evidence_call_ids":null}))
        .unwrap();
        assert_eq!(
            args.request().unwrap(),
            TaskNoteRequest::List {
                id: None,
                revision: None
            }
        );
        assert!(serde_json::from_value::<Arguments>(json!({"op":"list","grant":null})).is_err());
    }

    #[test]
    fn quoted_conditions_and_hypotheses_can_add_separate_native_evidence() {
        let citation = json!({"id":"prior","revision":2,"quote":"after a signed tally"});
        for kind in ["hypothesis", "condition", "work", "finding", "failure"] {
            let args: Arguments = serde_json::from_value(json!({"op":"put","id":"followup",
                "expected_revision":0,"kind":kind,"text":"A claim","citation":citation,
                "evidence_paths":["log.txt"]}))
            .unwrap();
            assert_eq!(
                args.request().unwrap().validate().is_ok(),
                matches!(kind, "hypothesis" | "condition")
            );
        }
        let args: Arguments =
            serde_json::from_value(json!({"op":"list","citation":citation})).unwrap();
        assert!(args.request().is_err());
    }

    #[test]
    fn revision_selection_uses_the_same_argument_name_as_write_cas() {
        let arguments = serde_json::from_value::<Arguments>(json!({
            "op":"list","id":"finding","expected_revision":3
        }))
        .unwrap();
        assert_eq!(
            arguments.request().unwrap(),
            TaskNoteRequest::List {
                id: Some("finding".into()),
                revision: Some(3),
            }
        );
        let arguments = serde_json::from_value::<Arguments>(json!({
            "op":"put","id":"finding","expected_revision":3,"kind":"hypothesis","text":"Revisit after collecting data"
        })).unwrap();
        assert!(matches!(
            arguments.request().unwrap(),
            TaskNoteRequest::Put {
                expected_revision: 3,
                ..
            }
        ));
    }
}
