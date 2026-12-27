//! A model can follow an explicit entry or recover a single bad file
//! read. Never turn a path seen in a failed call into a new suggestion.
use super::investigation::{SearchReason, after_first_exchange};
use super::*;
use agent_contracts::{FileBodyWindow, ToolRisk};

mod saved_note;

#[derive(Debug, PartialEq, Eq)]
struct Entry<'a> {
    tool: &'static str,
    path: &'a str,
}

pub(super) fn plain_path(path: &str) -> bool {
    path.len() <= 180
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-/".contains(&b))
        && !path.split('/').any(|c| c.is_empty() || c.starts_with('.'))
        && agent_contracts::canonical_workspace_relative_path(path).as_deref() == Some(path)
}

fn entry<'a>(text: &'a str, attempted: Option<&str>) -> Option<Entry<'a>> {
    let mut parts = text.split('`');
    parts.next()?;
    let Some(quoted) = parts.next() else {
        // No path or symbol was supplied. Do not infer a larger scope
        // from a guessed filename. The workspace root is a special case.
        return matches!(attempted, Some("." | "./")).then_some(Entry {
            tool: "fs.list",
            path: ".",
        });
    };
    parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let directory = quoted.ends_with('/');
    let path = quoted.strip_suffix('/').unwrap_or(quoted);
    if !plain_path(path) {
        return None;
    }
    if directory {
        return Some(Entry {
            tool: "fs.list",
            path,
        });
    }
    if !path.contains('/') && !path.contains('.') || attempted == Some(path) {
        return None;
    }
    Some(Entry {
        tool: "fs.read",
        path,
    })
}

// A provider allocation is independent of the task's round ceiling. Do
// not force a discretionary answer on an extension, a pending reservation
// or a ledger with unsettled usage.
fn last_settled_slot(feedback: agent_contracts::CumulativeBudgetFeedback) -> bool {
    super::pace::settled(feedback)
        .is_some_and(|s| s.requests_used > 0 && s.remaining_forwards() == 1)
}

fn only_inspection(steps: &[TurnFrameStep], checked_handoff: bool) -> bool {
    if steps.is_empty() || steps.len() > 128 {
        return false;
    }
    let mut observed = false;
    for (i, step) in steps.iter().enumerate() {
        match step {
            TurnFrameStep::AssistantToolCalls { calls, .. } => {
                for c in calls {
                    if c.name == PROJECT_MEMORY_TOOL && c.arguments["op"] != "search"
                        || c.name == "capability.manage"
                            && !matches!(
                                c.arguments["op"].as_str(),
                                Some("load" | "search" | "inspect" | "find_load")
                            )
                    {
                        return false;
                    }
                }
            }
            TurnFrameStep::ToolResult {
                output,
                facts,
                disposition,
                ..
            } => {
                if !output.ok
                    && *disposition == ToolResultDisposition::TransientNoPersist
                    && output.failure_class()
                        == Some(agent_contracts::ToolFailureClass::SurfaceUnavailable)
                    && output.metadata["executed"] == false
                {
                    continue;
                }
                if output.tool_name == "capability.manage"
                    && (output.ok
                        || observed
                            && (super::refusals::inspection_miss(&steps[i.saturating_sub(1)..=i])
                                || super::refusals::inspection_beside_read(steps, i)))
                {
                    continue;
                }
                if checked_handoff
                    && output.ok
                    && output.tool_name == agent_contracts::RESEARCH_REQUEST_TOOL
                {
                    observed = true;
                    continue;
                }
                // A malformed request supplied no evidence. Only allow it
                // in an otherwise observed inspection with a subsequent
                // confirmed handoff or confirmed no-child decision.
                if observed
                    && checked_handoff
                    && super::refusals::invalid_independent(&steps[i.saturating_sub(1)..=i])
                {
                    continue;
                }
                let Some(f) = facts else { return false };
                if f.may_mutate_workspace() != Some(false)
                    || f.approval_refusal().is_some()
                    || !matches!(
                        output.tool_name.as_str(),
                        "fs.read" | "fs.list" | "search.grep" | PROJECT_MEMORY_TOOL
                    )
                    || output.native_execution_facts().is_none()
                    || f.failure_diagnosis().is_some_and(|d| {
                        d.class == agent_contracts::ToolFailureClass::ApprovalDenied
                    })
                {
                    return false;
                }
                observed = true;
            }
        }
    }
    observed
}

// The directory named by the user is still relevant if the first step
// only inspected capabilities. Limit this route to a short, unproductive
// startup sequence; never reopen it after a successful read or denial.
fn directory_retry(steps: &[TurnFrameStep], path: &str) -> bool {
    if !(2..=10).contains(&steps.len()) || !steps.len().is_multiple_of(2) {
        return false;
    }
    let mut searches = 0;
    let mut directory_errors = 0;
    let mut eligible = false;
    for pair in steps.chunks_exact(2) {
        let [
            TurnFrameStep::AssistantToolCalls {
                calls,
                response_state: None,
                ..
            },
            TurnFrameStep::ToolResult {
                output,
                facts,
                disposition,
                ..
            },
        ] = pair
        else {
            return false;
        };
        let [call] = calls.as_slice() else {
            return false;
        };
        if call.id.is_empty() || call.id != output.call_id || call.name != output.tool_name {
            return false;
        }
        eligible = false;
        if !output.ok
            && *disposition == ToolResultDisposition::TransientNoPersist
            && output.failure_class() == Some(agent_contracts::ToolFailureClass::SurfaceUnavailable)
            && output.metadata["executed"] == false
        {
            continue;
        }
        let Some(f) = facts else { return false };
        if f.may_mutate_workspace() != Some(false)
            || f.approval_refusal().is_some()
            || output.native_execution_facts().is_none()
        {
            return false;
        }
        match call.name.as_str() {
            "capability.manage"
                if output.ok
                    && call.arguments["op"] == "search"
                    && output.metadata["op"] == "search" =>
            {
                searches += 1;
                eligible = searches == 1;
            }
            "fs.read"
                if !output.ok
                    && f.failure_diagnosis().is_some_and(|d| {
                        d.class == agent_contracts::ToolFailureClass::InvalidRequest
                    }) =>
            {
                if call.arguments["path"] == path && output.metadata["target_kind"] == "directory" {
                    directory_errors += 1;
                    eligible = directory_errors == 1;
                } else if call.arguments["path"] != "." && call.arguments["path"] != "./" {
                    return false;
                }
            }
            _ => return false,
        }
    }
    eligible
}

impl RuntimeActor {
    pub(in crate::actor) fn no_handoff_review_slot(
        feedback: agent_contracts::CumulativeBudgetFeedback,
    ) -> bool {
        let current = feedback.sanitized();
        current.state == agent_contracts::CumulativeBudgetState::Current
            && current.snapshot.is_some_and(|s| {
                s.requests_used > 0
                    && s.remaining_forwards() == 0
                    && s.unknown_requests == 0
                    && s.input_reserved == 0
                    && s.output_reserved == 0
                    && !s.admission_closed
            })
    }

    pub(in crate::actor) fn last_investigation_request(&self) -> bool {
        self.services
            .model_transport()
            .cumulative_budget_feedback()
            .is_some_and(last_settled_slot)
            && (self.inspection_context(false)
                || self.received_read_only_handoff()
                || self.after_local_source_note()
                || self.after_learning_control())
    }

    pub(in crate::actor) fn guide_reply_surface(&self) -> bool {
        self.inspection_task() && self.checkpoint_store().is_some()
    }

    pub(in crate::actor) fn guide_reply_available(&self) -> bool {
        self.guide_reply_surface()
            && self.state.turn.as_ref().is_some_and(|t| {
                t.autonomous_report.is_none()
                    && t.pending_completion.is_none()
                    && !t.autonomous_review_pending
            })
    }

    pub(super) fn inspection_task(&self) -> bool {
        if !self.services.deliberate_guides()
            || !self.autonomous_enabled()
            || self.state.recovery_required
            || self.state.autonomous_require_verified_completion
        {
            return false;
        }
        let Some(task) = self.state.task_id.and_then(|id| self.state.tasks.get(id)) else {
            return false;
        };
        let Some(turn) = self.state.turn.as_ref() else {
            return false;
        };
        task.anchor.completion_policy == crate::task::TaskCompletionPolicy::OperatorClosureOnly
            && task.anchor.open_loops.is_empty()
            && task.anchor.acceptance_criteria.is_empty()
            && task.anchor.validation_checks.is_empty()
            && !task.tool_requirements.entries.iter().any(|r| {
                r.demand == agent_contracts::ToolSurfaceDemand::MustSurface
                    && r.tool_name != "task.manage"
            })
            && turn.project_recall.directive_revision == Some(turn.execution.directive_revision)
            && turn.execution.unresolved_failed_command_count() == 0
    }

    pub(super) fn inspection_context(&self, allow_start: bool) -> bool {
        self.inspection_with_handoff(allow_start, false)
    }

    pub(super) fn inspection_with_handoff(&self, allow_start: bool, partial_shown: bool) -> bool {
        self.inspection_task()
            && self.state.turn.as_ref().is_some_and(|turn| {
                turn.turn_frame
                    .steps
                    .get(turn.project_recall.lesson_start..)
                    .is_some_and(|steps| {
                        allow_start && steps.is_empty()
                            || only_inspection(
                                steps,
                                if allow_start {
                                    partial_shown || turn.research.parent_targets().is_some()
                                } else {
                                    turn.research
                                        .excerpts_received(turn.execution.directive_revision)
                                        || turn
                                            .research
                                            .skip_notice_received(turn.execution.directive_revision)
                                },
                            )
                    })
            })
    }

    /// A partial handoff only supports communicating the limits. A
    /// confirmed last slot can be reserved without inferring coverage.
    pub(in crate::actor) fn received_read_only_handoff(&self) -> bool {
        self.inspection_task()
            && self.state.turn.as_ref().is_some_and(|turn| {
                turn.research
                    .handoff_received(turn.execution.directive_revision)
                    && turn
                        .turn_frame
                        .steps
                        .get(turn.project_recall.lesson_start..)
                        .is_some_and(|steps| only_inspection(steps, true))
            })
    }
    fn startup_entry(&self) -> Option<Entry<'_>> {
        if !self.services.deliberate_guides() || self.state.recovery_required {
            return None;
        }
        let turn = self.state.turn.as_ref()?;
        let recall = &turn.project_recall;
        if recall.directive_revision != Some(turn.execution.directive_revision) {
            return None;
        }
        let tail = turn.turn_frame.steps.get(recall.lesson_start..)?;
        if let Some(e) = entry(&turn.turn_frame.user_message, None)
            && e.tool == "fs.list"
            && directory_retry(tail, e.path)
        {
            return Some(e);
        }
        let attempted = if tail.is_empty() || super::refusals::single_refusal(tail) {
            None
        } else if matches!(after_first_exchange(tail), Some(SearchReason::ReadFailed)) {
            let TurnFrameStep::AssistantToolCalls { calls, .. } = &tail[0] else {
                return None;
            };
            Some(calls.first()?.arguments.get("path")?.as_str()?)
        } else {
            return None;
        };
        entry(&turn.turn_frame.user_message, attempted)
    }

    pub(in crate::actor) fn startup_tool(&self) -> Option<&'static str> {
        self.startup_entry().map(|a| a.tool)
    }

    pub(super) fn named_directory(&self) -> Option<&str> {
        let e = entry(&self.state.turn.as_ref()?.turn_frame.user_message, None)?;
        (e.tool == "fs.list").then_some(e.path)
    }

    pub(in crate::actor) fn startup_hint(
        &self,
        input: &ModelInput,
        visible: &[FileBodyWindow],
    ) -> Option<ModelMessage> {
        let e = self.startup_entry()?;
        let turn = self.state.turn.as_ref()?;
        if input.turn_frame.user_message != turn.turn_frame.user_message
            || !input.tool_schemas.iter().any(|s| {
                s.name == e.tool
                    && s.risk == ToolRisk::ReadOnly
                    && s.input_schema["properties"]["path"]["type"] == "string"
            })
            || e.tool == "fs.read"
                && visible.iter().any(|w| {
                    w.complete && w.covers_file && w.path == e.path && w.revision.is_some()
                })
        {
            return None;
        }
        let mut msg=ModelMessage::user(serde_json::json!({
            "tool":self.services.model_transport().model_tool_name(e.tool),"arguments":{"path":e.path},
            "optional":if e.tool=="fs.list"{
                "Already callable. List files in this directory directly. Capability search lists tools, never files."
            }else{
                "User-named entry. Read directly if relevant. Existence is unchecked."
            }
        }).to_string());
        msg.name = Some("source_start".into());
        Some(msg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_confirmed_last_allocation_without_reservations_can_close() {
        use agent_contracts::{CumulativeBudgetFeedback, CumulativeBudgetState};
        let basis = serde_json::json!({
            "schema":agent_contracts::CUMULATIVE_BUDGET_SCHEMA,"scope":"b".repeat(32),"sequence":6,
            "request_limit":10,"requests_used":3,"forward_ceiling":4,"input_limit":1000,"output_limit":500,
            "input_committed":400,"output_committed":50,"input_reserved":0,"output_reserved":0,
            "unknown_input_reserved":0,"unknown_output_reserved":0,"unknown_requests":0,
            "observed_input_reservation_peak":300,"observed_output_reservation_peak":100,"admission_closed":false
        });
        let current = |s| CumulativeBudgetFeedback {
            state: CumulativeBudgetState::Current,
            snapshot: Some(Box::new(serde_json::from_value(s).unwrap())),
        };
        assert!(last_settled_slot(current(basis.clone())));
        assert!(!RuntimeActor::no_handoff_review_slot(current(
            basis.clone()
        )));
        let mut spent = basis.clone();
        spent["forward_ceiling"] = serde_json::json!(3);
        assert!(RuntimeActor::no_handoff_review_slot(current(spent.clone())));
        for field in [
            "unknown_requests",
            "input_reserved",
            "output_reserved",
            "admission_closed",
            "scope",
        ] {
            let mut bad = spent.clone();
            bad[field] = match field {
                "admission_closed" => serde_json::json!(true),
                "scope" => serde_json::json!("invalid"),
                _ => serde_json::json!(1),
            };
            assert!(
                !RuntimeActor::no_handoff_review_slot(current(bad)),
                "{field}"
            );
        }
        for state in [
            CumulativeBudgetState::Unavailable,
            CumulativeBudgetState::Awaiting,
        ] {
            let mut f = current(spent.clone());
            f.state = state;
            assert!(!RuntimeActor::no_handoff_review_slot(f));
        }
        for (field, v) in [
            ("forward_ceiling", serde_json::json!(5)),
            ("forward_ceiling", serde_json::json!(3)),
            ("scope", serde_json::json!("invalid")),
            ("unknown_requests", serde_json::json!(1)),
            ("input_reserved", serde_json::json!(1)),
            ("output_reserved", serde_json::json!(1)),
            ("admission_closed", serde_json::json!(true)),
            ("output_committed", serde_json::json!(500)),
        ] {
            let mut data = basis.clone();
            data[field] = v;
            assert!(!last_settled_slot(current(data)), "{field}");
        }
        let mut f = current(basis);
        f.state = CumulativeBudgetState::Unavailable;
        assert!(!last_settled_slot(f));
    }

    #[test]
    fn mutations_approval_failures_and_publication_do_not_get_the_read_only_closeout() {
        use agent_contracts::{RuntimeDiagnosis, ToolExecutionFacts, ToolFailureClass};
        let mut frame = TurnFrame::new("Look at these files.");
        let append = |frame: &mut TurnFrame, name: &str, facts: ToolExecutionFacts, op: &str| {
            frame.push_tool_calls(vec![ToolCall {
                id: name.into(),
                name: name.into(),
                arguments: serde_json::json!({"op":op}),
            }]);
            let out = ToolOutput {
                call_id: name.into(),
                tool_name: name.into(),
                ok: facts.failure_diagnosis().is_none(),
                summary: String::new(),
                model_content: String::new(),
                artifact_ref: None,
                metadata: serde_json::json!({}),
            }
            .with_native_execution_facts(facts.clone());
            frame.push_tool_result(out, None, facts);
        };
        let read = ToolExecutionFacts::empty().with_mutation_bound(false);
        append(&mut frame, "fs.read", read.clone(), "");
        assert!(only_inspection(&frame.steps, false));
        let mut researched = frame.clone();
        append(
            &mut researched,
            agent_contracts::RESEARCH_REQUEST_TOOL,
            read.clone(),
            "",
        );
        assert!(only_inspection(&researched.steps, true));
        assert!(!only_inspection(&researched.steps, false));
        for (name, facts, op) in [
            ("fs.write", read.clone().with_mutation_bound(true), ""),
            (
                "fs.list",
                read.clone().with_failure(RuntimeDiagnosis {
                    class: ToolFailureClass::ApprovalDenied,
                    hint: String::new(),
                }),
                "",
            ),
            ("fs.list", ToolExecutionFacts::empty(), ""),
            (PROJECT_MEMORY_TOOL, read.clone(), "publish"),
            ("verify.run", read, ""),
        ] {
            let mut other = frame.clone();
            append(&mut other, name, facts, op);
            assert!(!only_inspection(&other.steps, false), "{name}");
        }
    }
    #[test]
    fn paths_are_explicit_and_failed_arguments_supply_no_search_text() {
        assert_eq!(
            entry("Inspect `svc/main.rs`", None).unwrap().tool,
            "fs.read"
        );
        assert_eq!(entry("See `svc/`", Some("guessed")).unwrap().path, "svc");
        assert_eq!(entry("Find a file", Some(".")).unwrap().tool, "fs.list");
        assert!(entry("Find a file", Some("guessed/path")).is_none());
        assert!(entry("Inspect `file.py`", Some("file.py")).is_none());
        for text in [
            "`../a`",
            "`.env`",
            "`x/.git/config`",
            "`/root/foo`",
            "`A.B` and `C.D`",
            "`word`",
            "`c:/x`",
            "`a//b`",
            "`foo/",
        ] {
            assert!(entry(text, None).is_none(), "{text}");
        }
    }
}
