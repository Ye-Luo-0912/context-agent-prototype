//! A model may trade optional earlier bodies for a comparison of exact
//! lines. This affects one projected copy of the conversation at a time.
use super::*;
use crate::actor::evidence_review::unique_file_review_source;
use crate::execution::body_cache::covers_read_window;
use agent_contracts::{
    ModelInput, ModelMessage, ToolResultDisposition, visible_body_windows_cover,
};
use serde_json::Value;

pub(in crate::actor) fn offered(spec: &ToolSpec) -> bool {
    let fields = &spec.input_schema["properties"];
    spec.name == CONTEXT_MANAGE
        && fields["op"]["enum"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == "view"))
        && fields["ranges"]["items"]["properties"]["path"]["type"] == "string"
        && fields["background"]["items"]["type"] == "string"
}

fn current_page(turn: &ActiveTurn, step: &TurnFrameStep) -> Option<FileBodyWindow> {
    let TurnFrameStep::ToolResult {
        output,
        disposition: ToolResultDisposition::PersistObservation,
        ..
    } = step
    else {
        return None;
    };
    let w = accepted_window(step)?;
    if !w.complete
        || output.artifact_ref.is_some()
        || !ranges::current(&turn.execution, &w)
        || unique_file_review_source(&turn.turn_frame, &output.call_id).is_none()
    {
        return None;
    }
    Some(w)
}

pub(super) fn bind_background(
    turn: &ActiveTurn,
    batch: usize,
    view: &mut ReadView,
    paths: Vec<String>,
) -> Result<(), &'static str> {
    if view.focus.is_empty() || paths.is_empty() || paths.len() + view.focus.len() > LIMIT {
        return Err(
            "Select lines and distinct background paths, at most eight files. Clear with ranges=[] alone",
        );
    }
    let start = turn
        .project_recall
        .directive_start(turn.execution.directive_revision)
        .ok_or("No active read directive")?;
    let previous = turn
        .turn_frame
        .steps
        .get(start..batch)
        .ok_or("No earlier reads")?;
    if !view.focus.iter().all(|w| {
        previous
            .iter()
            .rev()
            .take(128)
            .filter_map(|s| current_page(turn, s))
            .any(|p| covers_read_window(&p, w))
    }) {
        return Err("Use lines from a recent read on this directive");
    }
    for path in paths {
        if view
            .focus
            .iter()
            .chain(&view.background)
            .any(|w| w.path == path)
        {
            return Err("Each path may appear only once");
        }
        let w = previous
            .iter()
            .rev()
            .take(128)
            .find(|s| accepted_window(s).is_some_and(|w| w.path == path))
            .and_then(|s| current_page(turn, s))
            .ok_or("Use current reads from the same directive for background paths")?;
        view.background.push(w);
    }
    Ok(())
}

/// Return only exact earlier windows explicitly set aside. A new view,
/// new directive or change of version immediately ends this projection.
pub(super) fn background(turn: &ActiveTurn) -> Vec<FileBodyWindow> {
    if turn.view_usage.selection_revision != Some(turn.execution.directive_revision) {
        return Vec::new();
    }
    let Some((_, receipt)) = crate::prompt::context_blocks::last_view_receipt(&turn.turn_frame)
        .filter(|(_, o)| o.tool_name == CONTEXT_MANAGE && o.metadata["read_range_view"] == true)
    else {
        return Vec::new();
    };
    serde_json::from_value::<ReadView>(receipt.metadata["read_view"].clone())
        .map(|v| v.background)
        .unwrap_or_default()
}

pub(super) fn project_reference(
    turn: &ActiveTurn,
    step: &mut TurnFrameStep,
    source: &FileBodyWindow,
) {
    let Some(exact) = current_page(turn, step) else {
        return;
    };
    if &exact != source {
        return;
    }
    let TurnFrameStep::ToolResult { output, .. } = step else {
        return;
    };
    let text = json!({"path":source.path,"revision":source.revision,
        "background_lines":[source.start_line,source.end_line],
        "body_in_this_entry":false})
    .to_string();
    if text.len() < output.model_content.len() {
        output.model_content = text;
        output.metadata["window_truncated"] = json!(true);
        output.metadata["background_reference_projected"] = json!(true);
        output.metadata["range_view_projected"] = json!(true);
    }
}

impl RuntimeActor {
    pub(in crate::actor) fn mixed_read_view(&self) -> bool {
        self.services.context_choices
            && self.services.read_view
            && self.services.deliberate_guides()
            && self.services.resource_version_oracle().is_some()
    }

    /// Enrich the ordinary historical index only at a confirmed loss of
    /// coverage. Never address the model using a trial pack as its history.
    pub(in crate::actor) fn indexed_read_choice(
        &self,
        index: &ModelMessage,
        input: &ModelInput,
        visible: &[FileBodyWindow],
    ) -> Option<ModelMessage> {
        let turn = self.state.turn.as_ref()?;
        let pressure = &turn.view_usage.pressure;
        let revision = turn.execution.directive_revision;
        if !self.mixed_read_view()
            || turn.autonomous_review_pending
            || pressure.indexed_revision == Some(revision)
            || turn.turn_frame.user_message != input.turn_frame.user_message
            || !input.tool_schemas.iter().any(offered)
            || last_selection(turn).is_some()
        {
            return None;
        }
        let (actions, basis) = self.trial_room()?;
        if actions < 2 {
            return None;
        }
        let start = turn.project_recall.directive_start(revision)?;
        let steps = &turn.turn_frame.steps;
        let batch = pressure.consumed_steps();
        let [
            TurnFrameStep::AssistantToolCalls { calls, .. },
            results @ ..,
        ] = steps.get(batch..)?
        else {
            return None;
        };
        if batch <= start
            || calls.is_empty()
            || calls.len() != results.len()
            || !calls.iter().all(|c| c.name == "fs.read")
            || !results.iter().all(|s| current_page(turn, s).is_some())
        {
            return None;
        }
        let mut data: Value = serde_json::from_str(&index.content).ok()?;
        let rows = data["earlier_reads_outside_protocol"].as_array()?;
        let mut lost = Vec::new();
        let mut present = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for step in steps[start..].iter().rev().take(128) {
            let Some(w) = accepted_window(step) else {
                continue;
            };
            if !seen.insert(w.path.clone()) || current_page(turn, step).is_none() {
                continue;
            }
            let covered = |pages: &[FileBodyWindow]| {
                visible_body_windows_cover(
                    pages,
                    &w.path,
                    w.revision.as_deref(),
                    w.start_line,
                    w.end_line,
                )
            };
            let row = json!({"path":w.path,"lines":[w.start_line,w.end_line]});
            if covered(visible) {
                if present.len() < 3 && row.to_string().len() <= 160 {
                    present.push(row);
                }
            } else if covered(pressure.previous())
                && let Some(i) = rows.iter().position(|r| r == &row)
            {
                lost.push(i + 1);
            }
        }
        if lost.is_empty() {
            return None;
        }
        lost.sort_unstable();
        data["view_choice"] = json!({
            "tool":self.services.model_transport().model_tool_name(CONTEXT_MANAGE),
            "op":"view","just_displaced_1_based":lost,
            "tool_rounds_before_reply_at_most":actions,"basis":basis,
            "optional":"Compare via ranges. Optionally background a recent unneeded path. References lack text. Answer if supported."
        });
        while !present.is_empty() {
            data["view_choice"]["visible_examples"] = json!(present);
            let text = data.to_string();
            if text.len() <= 960 {
                let mut choice = index.clone();
                choice.content = text;
                return Some(choice);
            }
            present.pop();
        }
        None
    }
}
