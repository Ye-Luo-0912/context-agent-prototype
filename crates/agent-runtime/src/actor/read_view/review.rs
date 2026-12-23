//! Request-local accounting for the first multi-file read and an existing
//! autonomous answer review. A read receipt does not imply current coverage.
use super::{ActiveTurn, FileBodyWindow, LIMIT, TurnFrameStep, accepted_window, ranges};
use agent_contracts::{
    ModelInput, ModelMessage, path_exactly_in_directive, visible_body_windows_cover,
};
use serde_json::json;
use std::collections::HashSet;

const MAX_BYTES: usize = 1152;

pub(in crate::actor) struct ReadCheck {
    review: bool,
    windows: Vec<FileBodyWindow>,
    more: bool,
}

fn batch(steps: &[TurnFrameStep]) -> bool {
    let mut paths = steps.iter().filter_map(accepted_window).map(|w| w.path);
    paths.next().is_some_and(|first| paths.any(|p| p != first))
}

fn first_batch(steps: &[TurnFrameStep]) -> bool {
    let mut batches = steps.rsplit(|s| matches!(s, TurnFrameStep::AssistantToolCalls { .. }));
    batches.next().is_some_and(batch) && !batches.any(batch)
}

fn draft(steps: &[TurnFrameStep]) -> Option<&str> {
    match steps.last()? {
        TurnFrameStep::AssistantToolCalls { calls, content, .. }
            if calls.is_empty() && !content.trim().is_empty() =>
        {
            Some(content)
        }
        _ => None,
    }
}

fn read_only(steps: &[TurnFrameStep]) -> bool {
    let mut batch = &[][..];
    for step in steps {
        match step {
            TurnFrameStep::AssistantToolCalls { calls, .. } => batch = calls,
            TurnFrameStep::ToolResult { output, facts, .. } => {
                if facts.as_deref().and_then(|f| f.may_mutate_workspace()) != Some(false) {
                    return false;
                }
                match output.tool_name.as_str() {
                    "fs.read" | "fs.list" | "search.grep" | "context.manage"
                    | "capability.manage" => {}
                    // A search may accompany file inspection. It cannot
                    // contribute a source page or qualify a draft for removal.
                    agent_contracts::PROJECT_MEMORY_TOOL
                        if batch.iter().any(|c| {
                            c.id == output.call_id
                                && c.name == output.tool_name
                                && c.arguments["op"] == "search"
                        }) => {}
                    _ => return false,
                }
            }
        }
    }
    true
}

fn covered(visible: &[FileBodyWindow], w: &FileBodyWindow) -> bool {
    visible_body_windows_cover(
        visible,
        &w.path,
        w.revision.as_deref(),
        w.start_line,
        w.end_line,
    )
}

fn overlaps(visible: &[FileBodyWindow], w: &FileBodyWindow) -> bool {
    visible.iter().any(|other| {
        other.complete
            && other.path == w.path
            && other.revision == w.revision
            && matches!((w.start_line,w.end_line,other.start_line,other.end_line),
                (Some(a),Some(b),Some(c),Some(d)) if a <= d && c <= b)
    })
}

fn numeric_answer(text: &str) -> bool {
    use serde_json::Value;
    fn contains_number(v: &Value) -> bool {
        match v {
            Value::Number(_) => true,
            Value::Array(rows) => rows.iter().any(contains_number),
            Value::Object(row) => row.values().any(contains_number),
            _ => false,
        }
    }
    serde_json::from_str::<Value>(text)
        .is_ok_and(|v| (v.is_object() || v.is_array()) && contains_number(&v))
}

impl ReadCheck {
    pub(in crate::actor) fn collect(
        turn: &ActiveTurn,
        batch_gaps: bool,
        answer_review: bool,
    ) -> Option<Self> {
        if !batch_gaps && !answer_review {
            return None;
        }
        let steps = &turn.turn_frame.steps;
        // An outdated draft can trigger a normal recovery decision without
        // adding a protocol exchange. Do not repeat a prior batch or review.
        if steps.len() <= turn.view_usage.pressure.consumed_steps() {
            return None;
        }
        let review = answer_review && turn.autonomous_review_pending && draft(steps).is_some();
        if !(review || batch_gaps && first_batch(steps)) {
            return None;
        }
        // Leave the specialized write, verification and recovery lanes alone.
        if !read_only(steps) {
            return None;
        }
        Self::inventory(turn, review)
    }

    pub(in crate::actor) fn dispatch_refill(
        turn: &mut ActiveTurn,
        next: Option<agent_contracts::OperationId>,
    ) {
        if Self::held(turn).is_none() {
            turn.view_usage.pressure.held = None;
        }
        turn.view_usage.pressure.refill_operation =
            next.map(|op| (op, turn.execution.directive_revision));
    }

    pub(in crate::actor) fn recheck_held(turn: &mut ActiveTurn, priority: &mut Vec<String>) {
        if let Some(pages) = Self::held(turn).map(<[_]>::to_vec) {
            ranges::recheck(turn, priority, &pages);
        }
    }

    pub(in crate::actor) fn remember_refill(turn: &mut ActiveTurn, windows: &[FileBodyWindow]) {
        // A locator may refer to a smaller excerpt. Never cache its text or
        // admit a checkpoint-only source into this turn's read preferences.
        let mut pages = Vec::new();
        for w in windows {
            if pages.len() >= LIMIT || turn.turn_frame.steps.len() > 128 {
                break;
            }
            if ranges::current(&turn.execution, w)
                && turn
                    .turn_frame
                    .steps
                    .iter()
                    .filter_map(accepted_window)
                    .any(|page| crate::execution::body_cache::covers_read_window(&page, w))
                && !pages.contains(w)
            {
                pages.push(w.clone());
            }
        }
        if pages.windows(2).any(|pair| pair[0].path != pair[1].path) {
            turn.view_usage.pressure.held = Some((turn.execution.directive_revision, pages));
        }
    }

    pub(in crate::actor) fn held(turn: &ActiveTurn) -> Option<&[FileBodyWindow]> {
        let (rev, windows) = turn.view_usage.pressure.held.as_ref()?;
        (*rev == turn.execution.directive_revision
            && turn.turn_frame.steps.len() <= 128
            && super::last_selection(turn).is_none()
            && read_only(&turn.turn_frame.steps)
            && windows.iter().all(|w| ranges::current(&turn.execution, w)))
        .then_some(windows)
    }

    pub(in crate::actor) fn refill(turn: &ActiveTurn) -> Option<Self> {
        if turn.turn_frame.steps.len() > 128
            || turn.turn_frame.steps.len() <= turn.view_usage.pressure.consumed_steps()
            || super::last_selection(turn).is_some()
            || turn.turn_frame.steps.iter().any(|step| {
                matches!(
                    step,
                    TurnFrameStep::AssistantToolCalls {
                        response_state: Some(_),
                        ..
                    }
                )
            })
            || !read_only(&turn.turn_frame.steps)
        {
            return None;
        }
        if turn.view_usage.pressure.held.is_some() {
            let held = Self::held(turn)?;
            return Some(Self {
                windows: held.to_vec(),
                review: false,
                more: false,
            });
        }
        super::together::competing(turn, None)?;
        Self::inventory(turn, false)
    }

    fn inventory(turn: &ActiveTurn, review: bool) -> Option<Self> {
        let steps = &turn.turn_frame.steps;
        let selected = ranges::active(turn)
            .map(|(_, windows)| windows)
            .unwrap_or_default();
        let mut windows = Vec::new();
        let mut seen = HashSet::new();
        let mut more = false;
        for window in steps.iter().rev().filter_map(accepted_window) {
            if !seen.insert(window.path.clone()) {
                more = true;
                continue;
            }
            if windows.len() == LIMIT {
                more = true;
                break;
            }
            let wanted = selected
                .iter()
                .find(|s| s.path == window.path && s.revision == window.revision);
            windows.push(wanted.cloned().unwrap_or(window));
        }
        if windows.is_empty() {
            return None;
        }
        windows.reverse();
        Some(Self {
            review,
            windows,
            more,
        })
    }

    pub(in crate::actor) fn recheck(&self, turn: &mut ActiveTurn, priority: &mut Vec<String>) {
        ranges::recheck(turn, priority, &self.windows);
    }

    pub(in crate::actor) fn complete_map(&self) -> bool {
        !self.more
    }

    pub(in crate::actor) fn missing<'a>(
        &'a self,
        turn: &ActiveTurn,
        visible: &[FileBodyWindow],
    ) -> Vec<&'a FileBodyWindow> {
        self.windows
            .iter()
            .filter(|w| ranges::current(&turn.execution, w) && !covered(visible, w))
            .collect()
    }

    /// Recompute a structured numeric answer without an anchor only when
    /// both decisions have the same complete set of observed pages. Never
    /// remove a call, a tool response, or a provider continuation carrier.
    pub(in crate::actor) fn independent(
        &self,
        turn: &ActiveTurn,
        input: &ModelInput,
        visible: &[FileBodyWindow],
    ) -> bool {
        self.review
            && !self.more
            && self.windows.len() >= 2
            // One read call group, one admitted result per inventoried
            // source, and the draft. A filtered or clipped read disqualifies.
            && input.turn_frame.steps.len() == self.windows.len() + 2
            && input.turn_frame.steps.len() == turn.turn_frame.steps.len()
            && crate::prompt::context_blocks::single_batch_review(&input.turn_frame)
            && !input.turn_frame.steps.iter().any(|s| {
                matches!(
                    s,
                    TurnFrameStep::AssistantToolCalls {
                        response_state: Some(_),
                        ..
                    }
                )
            })
            && draft(&input.turn_frame.steps).is_some_and(numeric_answer)
            && self.windows.iter().all(|w| {
                ranges::current(&turn.execution, w)
                    && covered(visible, w)
                    && covered(turn.view_usage.pressure.previous(), w)
            })
    }

    pub(in crate::actor) fn message(
        &self,
        turn: &ActiveTurn,
        input: &ModelInput,
        visible: &[FileBodyWindow],
        compact: bool,
        independent: bool,
        reopened: Option<&(serde_json::Value, Vec<usize>)>,
    ) -> Option<ModelMessage> {
        let can_read = input.tool_schemas.iter().any(|t| t.name == "fs.read");
        if !self.review && !can_read {
            return None;
        }
        let mut data = json!({"scope":"direct read pages [path,first,last]"});
        // The draft may affect an advisory label, never the list of reads,
        // their versions, the source query or any authorization.
        let answer = draft(&input.turn_frame.steps);
        let mut cited_gaps = Vec::new();
        let mut gaps = 0;
        let mut shown = 0;
        for w in &self.windows {
            let kind = if !ranges::current(&turn.execution, w) {
                "version_unconfirmed"
            } else if !covered(visible, w) {
                if overlaps(visible, w) {
                    "partial"
                } else {
                    "outside"
                }
            } else if self.review && !covered(turn.view_usage.pressure.previous(), w) {
                "back_for_review"
            } else {
                "present"
            };
            if matches!(kind, "present" | "back_for_review") {
                shown += 1;
                if compact {
                    continue;
                }
            } else {
                gaps += 1;
                if compact && (gaps > 2 || w.path.len() > 128) {
                    data["other_pages_omitted"] = json!(true);
                    continue;
                }
                if !compact && answer.is_some_and(|text| path_exactly_in_directive(text, &w.path)) {
                    cited_gaps.push(&w.path);
                }
            }
            if !data[kind].is_array() {
                data[kind] = json!([]);
            }
            data[kind]
                .as_array_mut()?
                .push(json!([w.path, w.start_line, w.end_line]));
        }
        if !self.review && gaps == 0 {
            return None;
        }
        if compact {
            data["present_count"] = json!(shown);
            data["gap_count"] = json!(gaps);
        }
        if self.more {
            data["other_pages_omitted"] = json!(true);
        }
        if self.review {
            data["draft_in_request"] = json!(answer.is_some());
            if !cited_gaps.is_empty() {
                data["draft_mentions_gaps"] = json!(cited_gaps);
            }
            let check = if let Some((remainder, indices)) = reopened {
                data["draft_remainder"] = remainder.clone();
                data["reopened_differences"] = json!(indices);
                "Draft data only. Reconsider each missing field by difference number. Check the rule, units and inputs against the source. Use the implied value only if applicable, otherwise recompute or investigate. Preserve supported fields. Return the complete requested answer."
            } else if independent {
                data["draft_withheld"] = json!(true);
                "Independently derive the requested answer from the original inputs and source pages. Check each branch and intermediate quantity, including units and rounding. Return the complete answer in the requested format."
            } else if compact {
                "Independently check the inputs, branches and arithmetic before answering."
            } else if answer.is_some() {
                "Trace each result from the original inputs and current sources. Recompute quantities, units and branch conditions independently, then compare with the draft. Correct discrepancies and preserve the requested format."
            } else {
                "Trace each result from the original inputs and current sources. Independently check quantities, units and branch conditions. Preserve the requested format."
            };
            data["check"] = json!(check);
        }
        if gaps > 0 {
            data["option"] = json!(if can_read {
                "If a gap could change the answer, read just the needed lines. Otherwise finish from the evidence available."
            } else {
                "State any material uncertainty within the requested format."
            });
        }
        let content = data.to_string();
        if content.len() > MAX_BYTES {
            return None;
        }
        let mut message = ModelMessage::user(content);
        message.name = Some(
            if self.review {
                "source_review"
            } else {
                "read_batch"
            }
            .into(),
        );
        Some(message)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn consumed_refill_is_retired_on_new_instruction_version_or_missing_confirmation() {
        use super::ReadCheck;
        use crate::actor::edit_attempt_tests::turn_with_fact;
        use agent_contracts::ResourceFreshness;
        let mut turn = turn_with_fact("a.rs", "v1", ResourceFreshness::Fresh);
        let page = agent_contracts::FileBodyWindow {
            path: "a.rs".into(),
            revision: Some("v1".into()),
            complete: true,
            covers_file: false,
            start_line: Some(2),
            end_line: Some(7),
        };
        let rev = turn.execution.directive_revision;
        for reason in ["instruction", "replaced", "unknown"] {
            turn.view_usage.pressure.held = Some((rev, vec![page.clone()]));
            assert!(ReadCheck::held(&turn).is_some());
            match reason {
                "instruction" => turn.execution.directive_revision += 1,
                "replaced" => turn.execution.checked_files[0].digest = "v2".into(),
                _ => {
                    turn.execution.checked_files[0].freshness = ResourceFreshness::NeedsRevalidation
                }
            }
            assert!(ReadCheck::held(&turn).is_none());
            ReadCheck::dispatch_refill(&mut turn, None);
            turn.execution.directive_revision = rev;
            turn.execution.checked_files[0].digest = "v1".into();
            turn.execution.checked_files[0].freshness = ResourceFreshness::Fresh;
            assert!(ReadCheck::held(&turn).is_none());
        }
    }
}
