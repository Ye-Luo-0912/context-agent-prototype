//! A rejected tool or invalid read can carry arbitrary guessed paths.
//! Keep call/result identity and the audit trail. Drop the arguments only
//! from the preparation copy, before any budgeting, compaction or dispatch.
use super::*;
use agent_contracts::{MAX_MODEL_TOOL_CALLS_PER_ROUND, ToolCall, ToolFailureClass};

pub(super) fn refused(step: &TurnFrameStep, call: &ToolCall) -> bool {
    matches!(step, TurnFrameStep::ToolResult {
        output, disposition:ToolResultDisposition::TransientNoPersist, facts, ..
    } if !call.id.is_empty() && output.call_id == call.id && output.tool_name == call.name
        && !output.ok && output.failure_class()==Some(ToolFailureClass::SurfaceUnavailable)
        && output.metadata["executed"]==false
        && facts.as_deref().is_none_or(|f|f.approval_refusal().is_none() && f.may_mutate_workspace()!=Some(true)))
}

fn unique(calls: &[ToolCall]) -> bool {
    let mut seen = std::collections::BTreeSet::new();
    (1..=MAX_MODEL_TOOL_CALLS_PER_ROUND).contains(&calls.len())
        && calls.iter().all(|c| !c.id.is_empty() && seen.insert(&c.id))
}

fn invalid_read_path(step: &TurnFrameStep, call: &ToolCall) -> bool {
    use std::path::{Component, Path};
    if !matches!(call.name.as_str(), "fs.read" | "fs.list" | "search.grep")
        || !call.arguments["path"].as_str().is_some_and(|path| {
            Path::new(path).components().any(|c| {
                matches!(
                    c,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
        })
    {
        return false;
    }
    invalid_read_only_request(step, call)
}

fn invalid_read_only_request(step: &TurnFrameStep, call: &ToolCall) -> bool {
    invalid_arguments(step, call, ToolResultDisposition::PersistObservation)
}

pub(super) fn invalid_note_arguments(step: &TurnFrameStep, call: &ToolCall) -> bool {
    call.name == "task.notes"
        && invalid_arguments(step, call, ToolResultDisposition::TransientNoPersist)
}

fn invalid_arguments(
    step: &TurnFrameStep,
    call: &ToolCall,
    expected: ToolResultDisposition,
) -> bool {
    let TurnFrameStep::ToolResult {
        output,
        facts: Some(facts),
        disposition,
        ..
    } = step
    else {
        return false;
    };
    if *disposition != expected
        || call.id.is_empty()
        || call.id != output.call_id
        || call.name != output.tool_name
        || output.ok
        || output.failure_class() != Some(ToolFailureClass::InvalidRequest)
        || output.artifact_ref.is_some()
    {
        return false;
    }
    let Some(native) = output.native_execution_facts() else {
        return false;
    };
    [facts.as_ref(), &native].iter().all(|f| {
        f.may_mutate_workspace() == Some(false)
            && f.resource_touches().is_empty()
            && f.approval_refusal().is_none()
            && f.failure_diagnosis()
                .is_some_and(|d| d.class == ToolFailureClass::InvalidRequest)
    })
}

fn rejected_local_list(step: &TurnFrameStep, call: &ToolCall) -> bool {
    let TurnFrameStep::ToolResult {
        output,
        facts: Some(facts),
        ..
    } = step
    else {
        return false;
    };
    if call.name != "task.notes"
        || call.arguments["op"] != "list"
        || call.arguments.as_object().is_none_or(|a| a.len() != 2)
        || !call.arguments["limit"].is_u64()
        || output.ok
        || output.call_id != call.id
        || output.tool_name != call.name
        || output.failure_class() != Some(ToolFailureClass::SchemaMismatch)
        || output.metadata["executed"] != false
        || output.artifact_ref.is_some()
    {
        return false;
    }
    let Some(native) = output.native_execution_facts() else {
        return false;
    };
    native.argument_schema_repair().is_some()
        && native.argument_schema_repair() == facts.argument_schema_repair()
        && [facts.as_ref(), &native].iter().all(|f| {
            f.may_mutate_workspace() == Some(false)
                && f.approval_refusal().is_none()
                && f.resource_touches().is_empty()
                && f.failure_diagnosis().is_none()
        })
}

/// A failed filesystem lookup or malformed local list must never count
/// as a completed search of the project catalog.
pub(super) fn rejected_lookup(steps: &[TurnFrameStep]) -> bool {
    let Some((TurnFrameStep::AssistantToolCalls { calls, .. }, results)) = steps.split_first()
    else {
        return false;
    };
    calls.len() <= 2
        && calls.len() == results.len()
        && unique(calls)
        && calls.iter().all(|call| {
            results.iter().any(|result| {
                (call.name == "search.grep" && invalid_read_path(result, call))
                    || rejected_local_list(result, call)
            })
        })
}

/// Recognize an invalid, read-only independent request without copying its
/// paths, proposed answer or proposed limits into a later instruction.
pub(super) fn invalid_independent(steps: &[TurnFrameStep]) -> bool {
    let [TurnFrameStep::AssistantToolCalls { calls, .. }, result] = steps else {
        return false;
    };
    let [call] = calls.as_slice() else {
        return false;
    };
    if call.name != agent_contracts::RESEARCH_REQUEST_TOOL
        || !invalid_read_only_request(result, call)
    {
        return false;
    }
    serde_json::from_value::<agent_contracts::ResearchRequest>(call.arguments.clone()).is_ok_and(
        |r| {
            r.review
                .as_ref()
                .is_some_and(|goal| goal.intent == agent_contracts::ResearchIntent::Independent)
                && r.validate().is_err()
        },
    )
}

impl RuntimeActor {
    pub(in crate::actor) fn independent_repair(&self) -> bool {
        self.inspection_task()
            && self.state.turn.as_ref().is_some_and(|turn| {
                turn.turn_frame
                    .steps
                    .get(turn.project_recall.lesson_start..)
                    .and_then(|steps| steps.last_chunk::<2>())
                    .is_some_and(|pair| invalid_independent(pair))
            })
    }
}

/// Only one wholly rejected group can re-offer a source action. It carries
/// no path, search predicate or instruction into the new hint.
pub(super) fn single_refusal(steps: &[TurnFrameStep]) -> bool {
    let Some((TurnFrameStep::AssistantToolCalls { calls, .. }, results)) = steps.split_first()
    else {
        return false;
    };
    calls.len() <= 4
        && calls.len() == results.len()
        && unique(calls)
        && calls
            .iter()
            .all(|c| results.iter().any(|step| refused(step, c)))
}

/// An unsuccessful, standalone catalog inspection can follow a rejected
/// tool name. It is neither a new source nor a reason to spend the reply
/// slot searching again. Never derive a replacement call from its arguments.
pub(super) fn inspection_miss(steps: &[TurnFrameStep]) -> bool {
    let [TurnFrameStep::AssistantToolCalls { calls, .. }, result] = steps else {
        return false;
    };
    let [call] = calls.as_slice() else {
        return false;
    };
    confirmed_inspection_miss(call, result)
}

fn confirmed_inspection_miss(call: &ToolCall, result: &TurnFrameStep) -> bool {
    let TurnFrameStep::ToolResult {
        output,
        facts: Some(facts),
        ..
    } = result
    else {
        return false;
    };
    if call.name != "capability.manage"
        || call.arguments["op"] != "inspect"
        || call.id.is_empty()
        || call.id != output.call_id
        || output.tool_name != call.name
        || output.ok
        || output.artifact_ref.is_some()
    {
        return false;
    }
    let Some(native) = output.native_execution_facts() else {
        return false;
    };
    let refused = output.failure_class() == Some(ToolFailureClass::SchemaMismatch)
        && output.metadata["executed"] == false
        && native.argument_schema_repair().is_some()
        && native.argument_schema_repair() == facts.argument_schema_repair();
    let missing = output.metadata["op"] == "inspect"
        && output.metadata["miss"] == "not_found"
        && output.metadata.get("executed").is_none()
        && output.metadata.get("failure_class").is_none();
    [facts.as_ref(), &native].iter().all(|f| {
        f.may_mutate_workspace() == Some(false)
            && f.resource_touches().is_empty()
            && f.approval_refusal().is_none()
            && match f.failure_diagnosis() {
                Some(d) => missing && d.class == ToolFailureClass::NoSearchMatch,
                None => refused,
            }
    })
}

/// Only for an already observed inspection approaching the final slot.
/// Unlike the single-miss discovery rule, this never revives read options.
pub(super) fn inspection_beside_read(steps: &[TurnFrameStep], at: usize) -> bool {
    let Some(start) = steps.get(..at).and_then(|prior| {
        prior
            .iter()
            .rposition(|s| matches!(s, TurnFrameStep::AssistantToolCalls { .. }))
    }) else {
        return false;
    };
    let Some((TurnFrameStep::AssistantToolCalls { calls, .. }, rest)) =
        steps.get(start..).and_then(|s| s.split_first())
    else {
        return false;
    };
    let results = &rest[..rest
        .iter()
        .position(|s| matches!(s, TurnFrameStep::AssistantToolCalls { .. }))
        .unwrap_or(rest.len())];
    if !(2..=4).contains(&calls.len()) || results.len() != calls.len() || !unique(calls) {
        return false;
    }
    calls.iter().all(|call| {
        let Some((
            i,
            result @ TurnFrameStep::ToolResult {
                output,
                facts: Some(facts),
                ..
            },
        )) = results.iter().enumerate().find(|(_, step)| {
            matches!(step, TurnFrameStep::ToolResult{output,..}
                if output.call_id == call.id && output.tool_name == call.name)
        })
        else {
            return false;
        };
        if start + 1 + i == at {
            return confirmed_inspection_miss(call, result);
        }
        if call.name != "fs.read" || output.artifact_ref.is_some() {
            return false;
        }
        let Some(path) = call.arguments["path"].as_str() else {
            return false;
        };
        let Some(native) = output.native_execution_facts() else {
            return false;
        };
        if output.ok {
            use crate::actor::evidence_review::admitted_file_window;
            return [facts.as_ref(), &native]
                .iter()
                .all(|f| f.approval_refusal().is_none() && f.failure_diagnosis().is_none())
                && admitted_file_window(output, facts).is_some_and(|w| {
                    w.path == path && admitted_file_window(output, &native).as_ref() == Some(&w)
                });
        }
        output.failure_class() == Some(ToolFailureClass::PathNotFound)
            && output.metadata["path"] == path
            && [facts.as_ref(), &native].iter().all(|f| {
                f.may_mutate_workspace() == Some(false)
                    && f.observed_absence() == Some(path)
                    && f.approval_refusal().is_none()
                    && f.resource_touches().is_empty()
                    && f.failure_diagnosis()
                        .is_some_and(|d| d.class == ToolFailureClass::PathNotFound)
            })
    })
}

pub(in crate::actor) fn project_tool_arguments(frame: &mut TurnFrame) {
    let mut tail = frame.steps.as_mut_slice();
    while !tail.is_empty() {
        let next = tail
            .iter()
            .skip(1)
            .position(|s| matches!(s, TurnFrameStep::AssistantToolCalls { .. }))
            .map_or(tail.len(), |n| n + 1);
        let (group, rest) = tail.split_at_mut(next);
        tail = rest;
        let Some((
            TurnFrameStep::AssistantToolCalls {
                calls,
                response_state,
                ..
            },
            results,
        )) = group.split_first_mut()
        else {
            continue;
        };
        if calls.len() != results.len()
            || !(calls.iter().any(|c| c.name == "task.notes" && c.arguments.get("reply").is_some())
                || results.iter().any(|step| matches!(step,
                TurnFrameStep::ToolResult { output, .. } if !output.ok &&
                    matches!(output.failure_class(), Some(ToolFailureClass::SurfaceUnavailable | ToolFailureClass::InvalidRequest)))))
            || !unique(calls)
        {
            continue;
        }
        let mut omitted = None;
        for call in calls {
            let mut paired = results.iter_mut().filter(
                |s| matches!(s, TurnFrameStep::ToolResult{output,..} if output.call_id==call.id),
            );
            let Some(result) = paired.next() else {
                continue;
            };
            if paired.next().is_some() {
                continue;
            }
            let replacement = if refused(result, call) {
                omitted.get_or_insert("unavailable_tool_arguments");
                "Tool unavailable in that request. Not executed. Arguments omitted. Use an exact name from the current tools."
            } else if invalid_read_path(result, call) {
                omitted = Some("rejected_read_arguments");
                "Invalid read request. Arguments omitted. Use a workspace-relative path within the requested scope. For workspace-wide text search omit path."
            } else {
                // A saved guide's answer reaches review as an ordinary
                // draft. Omit its duplicate and any rejected draft (also
                // in mixed batches) only on the paired preparation copy.
                if call.name == "task.notes"
                    && call.arguments["op"] == "retain"
                    && matches!(result, TurnFrameStep::ToolResult { output, .. } if output.tool_name == call.name)
                    && let Some(args) = call.arguments.as_object_mut()
                    && args.remove("reply").is_some()
                {
                    omitted.get_or_insert("guide_reply_arguments");
                }
                continue;
            };
            call.arguments = serde_json::json!({});
            if let TurnFrameStep::ToolResult { output, .. } = result {
                output.model_content = replacement.into();
            }
        }
        // A Responses carrier can contain the original function arguments.
        // Use the existing explicit public replay fallback for this group.
        if let Some(reason) = omitted
            && let Some(old) = response_state.take()
        {
            *response_state = Some(old.omit(reason));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::{
        ModelResponseState, ToolExecutionFacts, ToolOutput, tool_failure_output,
    };
    use serde_json::json;

    #[test]
    fn independent_repair_requires_a_matching_invalid_read_only_request() {
        let name = agent_contracts::RESEARCH_REQUEST_TOOL;
        let mut frame = TurnFrame::new("Check this condition.");
        frame.push_tool_calls(vec![ToolCall {
            name: name.into(),
            id: "check".into(),
            arguments: json!({"question":"Check.", "paths":["rule.py"], "gaps_only":true,
                "review":{"intent":"independent","targets":[{"path":"rule.py","start_line":1,"end_line":3}]}}),
        }]);
        let facts = ToolExecutionFacts::empty()
            .with_mutation_bound(false)
            .with_failure(agent_contracts::RuntimeDiagnosis {
                class: ToolFailureClass::InvalidRequest,
                hint: "invalid".into(),
            });
        let output = tool_failure_output(
            "check",
            name,
            ToolFailureClass::InvalidRequest,
            "invalid",
            "fix",
            json!({}),
        )
        .with_native_execution_facts(facts.clone());
        frame.push_tool_result(output, None, facts.clone());
        assert!(invalid_independent(&frame.steps));
        for case in 0..9 {
            let mut f = frame.clone();
            let [
                TurnFrameStep::AssistantToolCalls { calls, .. },
                TurnFrameStep::ToolResult {
                    output,
                    facts: binding,
                    disposition,
                    ..
                },
            ] = f.steps.as_mut_slice()
            else {
                unreachable!()
            };
            match case {
                0 => calls[0].id = "different".into(),
                1 => calls[0].arguments["gaps_only"] = json!(false),
                2 => calls[0].arguments["review"]["intent"] = json!("challenge"),
                3 => output.ok = true,
                4 => *binding = None,
                5 => *binding = Some(Box::new(facts.clone().with_mutation_bound(true))),
                6 => output.metadata = json!({}),
                7 => *disposition = ToolResultDisposition::TransientNoPersist,
                _ => {
                    *binding = Some(Box::new(facts.clone().with_failure(
                        agent_contracts::RuntimeDiagnosis {
                            class: ToolFailureClass::ApprovalDenied,
                            hint: "denied".into(),
                        },
                    )))
                }
            }
            assert!(
                !invalid_independent(&f.steps),
                "unexpected eligibility at {case}"
            );
        }
    }

    #[test]
    fn only_paired_read_only_inspection_misses_can_preserve_read_options() {
        let mut lookup = TurnFrame::new("Check current sources.");
        lookup.push_tool_calls(vec![ToolCall {
            id: "inspect-1".into(),
            name: "capability.manage".into(),
            arguments: json!({"op":"inspect","name":"unknown"}),
        }]);
        let facts = ToolExecutionFacts::empty()
            .with_mutation_bound(false)
            .with_failure(agent_contracts::RuntimeDiagnosis {
                class: ToolFailureClass::NoSearchMatch,
                hint: "unknown".into(),
            });
        let out = ToolOutput {
            call_id: "inspect-1".into(),
            tool_name: "capability.manage".into(),
            ok: false,
            summary: String::new(),
            model_content: String::new(),
            artifact_ref: None,
            metadata: json!({"op":"inspect","miss":"not_found"}),
        }
        .with_native_execution_facts(facts.clone());
        lookup.push_tool_result(out, None, facts.clone());
        assert!(inspection_miss(&lookup.steps));
        for i in 0..10 {
            let mut t = lookup.clone();
            let [
                TurnFrameStep::AssistantToolCalls { calls, .. },
                TurnFrameStep::ToolResult {
                    output,
                    facts: sent,
                    ..
                },
            ] = t.steps.as_mut_slice()
            else {
                unreachable!()
            };
            match i {
                0 => calls[0].arguments["op"] = json!("load"),
                1 => calls.push(calls[0].clone()),
                2 => output.call_id = "different".into(),
                3 => output.ok = true,
                4 => output.metadata["executed"] = json!(true),
                5 => output.metadata["failure_class"] = json!("approval_denied"),
                6 => output.metadata = json!({"op":"inspect","miss":"not_found"}),
                7 => *sent = None,
                8 => *sent = Some(Box::new(facts.clone().with_mutation_bound(true))),
                _ => {
                    *sent = Some(Box::new(facts.clone().with_failure(
                        agent_contracts::RuntimeDiagnosis {
                            class: ToolFailureClass::ApprovalDenied,
                            hint: "denied".into(),
                        },
                    )))
                }
            }
            assert!(!inspection_miss(&t.steps), "case {i}");
        }
    }

    #[test]
    fn sibling_absence_needs_the_bound_path_and_both_read_only_observations() {
        let mut frame = TurnFrame::new("Inspect current sources.");
        let path = "lib/none.rs";
        frame.push_tool_calls(vec![
            ToolCall {
                id: "catalog".into(),
                name: "capability.manage".into(),
                arguments: json!({"op":"inspect","name":"unlisted"}),
            },
            ToolCall {
                id: "file".into(),
                name: "fs.read".into(),
                arguments: json!({"path":path}),
            },
        ]);
        let append = |f: &mut TurnFrame,
                      id: &str,
                      tool: &str,
                      metadata,
                      class,
                      facts: ToolExecutionFacts| {
            let facts =
                facts
                    .with_mutation_bound(false)
                    .with_failure(agent_contracts::RuntimeDiagnosis {
                        class,
                        hint: "missing".into(),
                    });
            let out = ToolOutput {
                call_id: id.into(),
                tool_name: tool.into(),
                ok: false,
                summary: String::new(),
                model_content: String::new(),
                artifact_ref: None,
                metadata,
            }
            .with_native_execution_facts(facts.clone());
            f.push_tool_result(out, None, facts);
        };
        append(
            &mut frame,
            "catalog",
            "capability.manage",
            json!({"op":"inspect","miss":"not_found"}),
            ToolFailureClass::NoSearchMatch,
            ToolExecutionFacts::empty(),
        );
        append(
            &mut frame,
            "file",
            "fs.read",
            json!({"path":path,"_runtime":{"failure_class":"path_not_found"}}),
            ToolFailureClass::PathNotFound,
            ToolExecutionFacts::empty().with_observed_absence(path),
        );
        assert!(inspection_beside_read(&frame.steps, 1));
        assert!(!inspection_miss(&frame.steps));
        assert!(!inspection_beside_read(&frame.steps[..2], 1));
        for i in 0..7 {
            let mut changed = frame.clone();
            let [
                TurnFrameStep::AssistantToolCalls { calls, .. },
                _,
                TurnFrameStep::ToolResult {
                    output,
                    facts: Some(facts),
                    ..
                },
            ] = changed.steps.as_mut_slice()
            else {
                panic!("missing fixture");
            };
            match i {
                0 => calls[1].arguments["path"] = json!("other.rs"),
                1 => calls[1].id = calls[0].id.clone(),
                2 => output.metadata["path"] = json!("other.rs"),
                3 => **facts = facts.as_ref().clone().with_mutation_bound(true),
                4 => **facts = facts.as_ref().clone().with_observed_absence("other.rs"),
                5 => {
                    **facts =
                        facts
                            .as_ref()
                            .clone()
                            .with_failure(agent_contracts::RuntimeDiagnosis {
                                class: ToolFailureClass::ApprovalDenied,
                                hint: "denied".into(),
                            })
                }
                _ => output.metadata = json!({"path":path}),
            }
            assert!(
                !inspection_beside_read(&changed.steps, 1),
                "unsafe sibling accepted {i}"
            );
        }
    }

    fn frame() -> TurnFrame {
        let mut turn = TurnFrame::new("same user");
        let calls = vec![
            ToolCall {
                id: "a".into(),
                name: "shell".into(),
                arguments: json!({"command":"reject-marker"}),
            },
            ToolCall {
                id: "b".into(),
                name: "fs.read".into(),
                arguments: json!({"path":"allowed.rs"}),
            },
        ];
        let state = ModelResponseState {
            protocol: "openai.responses.v1".into(),
            provider_key: "fixture".into(),
            items: vec![
                json!({"type":"function_call","call_id":"a","name":"shell","arguments":calls[0].arguments.to_string()}),
            ],
            estimated_input_tokens: Some(20),
            phase: Some("commentary".into()),
            omitted_reason: None,
        };
        turn.push_model_response("preserve commentary".into(), calls, Some(state));
        turn.push_tool_result(
            ToolOutput {
                call_id: "b".into(),
                tool_name: "fs.read".into(),
                ok: true,
                summary: "read".into(),
                model_content: "keep this receipt".into(),
                artifact_ref: None,
                metadata: json!({}),
            },
            None,
            ToolExecutionFacts::empty().with_mutation_bound(false),
        );
        turn.push_tool_result_with(
            tool_failure_output(
                "a",
                "shell",
                ToolFailureClass::SurfaceUnavailable,
                "not offered",
                "refused",
                json!({"executed":false}),
            ),
            None,
            ToolResultDisposition::TransientNoPersist,
            ToolExecutionFacts::empty(),
        );
        turn
    }

    #[test]
    fn guide_drafts_do_not_replay_through_public_or_opaque_calls() {
        for ok in [false, true] {
            let mut f = frame();
            let [
                TurnFrameStep::AssistantToolCalls {
                    calls,
                    response_state,
                    ..
                },
                _,
                TurnFrameStep::ToolResult { output, .. },
            ] = f.steps.as_mut_slice()
            else {
                unreachable!()
            };
            calls[0].name = "task.notes".into();
            calls[0].arguments = json!({"op":"retain","candidate":"a","reply":"private draft"});
            response_state.as_mut().unwrap().items =
                vec![json!({"arguments":calls[0].arguments.to_string()})];
            output.ok = ok;
            output.tool_name = "task.notes".into();
            output.metadata = json!({});
            let mut copy = f.clone();
            project_tool_arguments(&mut copy);
            let wire = copy.messages();
            let m = wire.iter().find(|m| !m.tool_calls.is_empty()).unwrap();
            assert_eq!(
                m.tool_calls[0].arguments,
                json!({"op":"retain","candidate":"a"})
            );
            assert_eq!(m.tool_calls[1].arguments, json!({"path":"allowed.rs"}));
            let state = m.response_state.as_ref().unwrap();
            assert!(state.items.is_empty() && state.estimated_input_tokens.is_none());
            assert_eq!(
                state.omitted_reason.as_deref(),
                Some("guide_reply_arguments")
            );
            assert!(serde_json::to_string(&f).unwrap().contains("private draft"));
            assert!(
                !serde_json::to_string(&copy)
                    .unwrap()
                    .contains("private draft")
            );
        }
    }

    #[test]
    fn omitted_arguments_preserve_pairs_and_invalidate_only_their_opaque_carrier() {
        let original = frame();
        let mut outgoing = original.clone();
        assert!(!single_refusal(&outgoing.steps));
        project_tool_arguments(&mut outgoing);
        let wire = outgoing.messages();
        let assistant = wire.iter().find(|m| !m.tool_calls.is_empty()).unwrap();
        assert_eq!(assistant.tool_calls[0].arguments, json!({}));
        assert_eq!(assistant.tool_calls[0].id, "a");
        assert_eq!(
            assistant.tool_calls[1].arguments,
            json!({"path":"allowed.rs"})
        );
        assert_eq!(assistant.content, "preserve commentary");
        let state = assistant.response_state.as_ref().unwrap();
        assert!(state.items.is_empty() && state.estimated_input_tokens.is_none());
        assert_eq!(state.phase.as_deref(), Some("commentary"));
        assert_eq!(
            state.omitted_reason.as_deref(),
            Some("unavailable_tool_arguments")
        );
        let projected = json!(wire).to_string();
        assert!(!projected.contains("reject-marker") && projected.contains("keep this receipt"));
        assert!(json!(original).to_string().contains("reject-marker"));
        assert!(
            original
                .messages()
                .iter()
                .filter_map(|m| m.response_state.as_ref())
                .any(|s| !s.items.is_empty())
        );
        project_tool_arguments(&mut outgoing);
        assert_eq!(wire, outgoing.messages());
    }

    #[test]
    fn invalid_read_scope_omits_only_the_rejected_arguments_from_the_prompt() {
        let mut original = frame();
        let TurnFrameStep::AssistantToolCalls { calls, .. } = &mut original.steps[0] else {
            unreachable!()
        };
        calls[0].name = "search.grep".into();
        calls[0].arguments = json!({"path":"../reject-marker","pattern":"InspectName"});
        let facts = ToolExecutionFacts::empty()
            .with_mutation_bound(false)
            .with_failure(agent_contracts::RuntimeDiagnosis {
                class: ToolFailureClass::InvalidRequest,
                hint: "invalid".into(),
            });
        let TurnFrameStep::ToolResult {
            output,
            disposition,
            facts: recorded,
            ..
        } = &mut original.steps[2]
        else {
            unreachable!()
        };
        *output = tool_failure_output(
            "a",
            "search.grep",
            ToolFailureClass::InvalidRequest,
            "invalid",
            "check",
            json!({}),
        )
        .with_native_execution_facts(facts.clone());
        output.model_content = "invalid: ../reject-marker".into();
        *recorded = Some(Box::new(facts));
        *disposition = ToolResultDisposition::PersistObservation;
        let mut projected = original.clone();
        project_tool_arguments(&mut projected);
        let wire = projected.messages();
        let assistant = wire.iter().find(|m| !m.tool_calls.is_empty()).unwrap();
        assert_eq!(assistant.tool_calls[0].arguments, json!({}));
        assert_eq!(
            assistant.tool_calls[1].arguments,
            json!({"path":"allowed.rs"})
        );
        let state = assistant.response_state.as_ref().unwrap();
        assert!(state.items.is_empty());
        assert_eq!(
            state.omitted_reason.as_deref(),
            Some("rejected_read_arguments")
        );
        assert!(!json!(wire).to_string().contains("reject-marker"));
        assert!(json!(original).to_string().contains("reject-marker"));
        assert!(!rejected_lookup(&original.steps));
        for case in 0..5 {
            let mut unchanged = original.clone();
            let [
                TurnFrameStep::AssistantToolCalls { calls, .. },
                _,
                TurnFrameStep::ToolResult { facts, output, .. },
            ] = unchanged.steps.as_mut_slice()
            else {
                unreachable!()
            };
            match case {
                0 => calls[0].arguments["path"] = json!("./src"),
                1 => {
                    *facts = Some(Box::new(
                        ToolExecutionFacts::empty().with_mutation_bound(true),
                    ))
                }
                2 => *facts = None,
                3 => output.call_id = "different".into(),
                _ => calls[0].name = "edit.patch".into(),
            }
            let before = unchanged.messages();
            project_tool_arguments(&mut unchanged);
            assert_eq!(before, unchanged.messages(), "case {case}");
        }
    }

    #[test]
    fn unconfirmed_or_denied_or_mismatched_results_retain_original_calls() {
        for i in 0..7 {
            let mut f = frame();
            let TurnFrameStep::ToolResult {
                output,
                disposition,
                ..
            } = &mut f.steps[2]
            else {
                unreachable!()
            };
            match i {
                0 => output.ok = true,
                1 => output.metadata["executed"] = json!(true),
                2 => output.metadata["failure_class"] = json!("approval_denied"),
                3 => output.call_id = "unknown".into(),
                4 => *disposition = ToolResultDisposition::PersistObservation,
                5 => output.tool_name = "different".into(),
                _ => {
                    f.steps.pop();
                }
            }
            let before = f.messages();
            project_tool_arguments(&mut f);
            assert_eq!(f.messages(), before, "case {i}");
        }
    }
}
