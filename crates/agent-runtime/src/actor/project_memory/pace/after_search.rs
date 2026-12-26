//! Alternatives after the parent has actually consumed a native search.
//! A rejected call supplies no path. A catalog entry supplies no read.
use super::*;
use crate::actor::evidence_review::{admitted_file_window, unique_file_review_source};
use crate::actor::project_memory::{guide, refusals};
use agent_contracts::{GuideVerdict, SearchObservation};
use std::collections::BTreeSet;

struct Search<'a> {
    observed: &'a SearchObservation,
    matches: BTreeSet<&'a str>,
}

fn search<'a>(turn: &'a ActiveTurn, input: &ModelInput, through: usize) -> Option<Search<'a>> {
    let start = turn.project_recall.lesson_start;
    let all = turn.turn_frame.steps.get(start..)?;
    let (call, output, facts) = sources::visible_result(all, all.get(..through)?, input)?;
    if call.name != "search.grep" {
        return None;
    }
    let observed = sources::searched(output, facts, &call.arguments)?;
    let matches = sources::matches(
        observed,
        &output.model_content,
        output.metadata["returned"].as_u64()?,
    )?;
    Some(Search { observed, matches })
}

/// Only a fresh, whole read of a match can narrow the set. In particular,
/// a mixed group never gets the ordinary whole-refusal retry.
pub(super) fn remaining(
    turn: &ActiveTurn,
    input: &ModelInput,
    visible: &[FileBodyWindow],
) -> Option<Vec<String>> {
    let start = turn.project_recall.lesson_start;
    let steps = turn.turn_frame.steps.get(start..)?;
    let through = steps
        .iter()
        .rposition(|s| matches!(s, TurnFrameStep::AssistantToolCalls { .. }))?;
    let (TurnFrameStep::AssistantToolCalls { calls, .. }, results) =
        steps[through..].split_first()?
    else {
        return None;
    };
    if !(2..=sources::MAX_OPTIONS).contains(&calls.len())
        || calls.len() != results.len()
        || turn.view_usage.pressure.consumed_steps() != start + through
        || !results
            .iter()
            .any(|step| matches!(step, TurnFrameStep::ToolResult{output,..} if !output.ok))
        || !results
            .iter()
            .any(|step| matches!(step, TurnFrameStep::ToolResult{output,..} if output.ok))
    {
        return None;
    }
    let Search {
        observed,
        mut matches,
    } = search(turn, input, through)?;
    if !(2..=sources::MAX_OPTIONS).contains(&matches.len()) {
        return None;
    }
    let mut seen = BTreeSet::new();
    let mut refused = false;
    for c in calls {
        if c.id.is_empty() || !seen.insert(&c.id) {
            return None;
        }
        let step = results
            .iter()
            .find(|s| matches!(s, TurnFrameStep::ToolResult{output,..} if output.call_id==c.id))?;
        if refusals::refused(step, c) {
            refused = true;
            continue;
        }
        let TurnFrameStep::ToolResult {
            output,
            facts: Some(f),
            disposition: ToolResultDisposition::PersistObservation,
            ..
        } = step
        else {
            return None;
        };
        let w = admitted_file_window(output, f)?;
        let (sent, _) = unique_file_review_source(&input.turn_frame, &c.id)?;
        let fact = turn.execution.fact_for(&w.path)?;
        if c.name != "fs.read"
            || c.name != output.tool_name
            || c.arguments["path"] != w.path
            || c.arguments.get("keep_lines").is_some()
            || output.artifact_ref.is_some()
            || !w.covers_file
            || !visible.contains(&w)
            || !sent.ok
            || sent.model_content != output.model_content
            || unique_file_review_source(&turn.turn_frame, &c.id).is_none()
            || fact.freshness != agent_contracts::ResourceFreshness::Fresh
            || w.revision.as_ref() != Some(&fact.digest)
            || observed.files.get(&w.path)?.to_string() != fact.digest
            || !matches.remove(w.path.as_str())
        {
            return None;
        }
    }
    if !refused {
        return None;
    }
    let mut missing = Vec::new();
    for path in matches {
        let version = observed.files.get(path)?.to_string();
        if let Some(fact) = turn.execution.fact_for(path)
            && (fact.freshness != agent_contracts::ResourceFreshness::Fresh
                || fact.digest != version)
        {
            return None;
        }
        if !visible.iter().any(|w| {
            w.path == path && w.complete && w.covers_file && w.revision.as_ref() == Some(&version)
        }) {
            missing.push(path.to_owned());
        }
    }
    (!missing.is_empty()).then_some(missing)
}

impl RuntimeActor {
    /// Offer a previously seen guide again only at a new decision point:
    /// the first literal symbol search returned more files than one batch.
    pub(in crate::actor::project_memory) async fn guide_after_search(
        &self,
        turn: &ActiveTurn,
        input: &ModelInput,
        owner: TaskId,
    ) -> Option<ModelMessage> {
        let start = turn.project_recall.lesson_start;
        let [
            TurnFrameStep::AssistantToolCalls { calls, .. },
            TurnFrameStep::ToolResult { .. },
        ] = turn.turn_frame.steps.get(start..)?
        else {
            return None;
        };
        let [q] = calls.as_slice() else { return None };
        if q.name != "search.grep"
            || q.arguments["literal"] != true
            || q.arguments["pattern"] != guide::subject(&turn.turn_frame.user_message)?
            || q.arguments.as_object()?.len() != 2
            || !self.inspection_context(true)
            || !input
                .tool_schemas
                .iter()
                .any(|s| s.name == PROJECT_MEMORY_TOOL)
            || !input
                .tool_schemas
                .iter()
                .any(|s| s.name == "fs.read" && s.risk == ToolRisk::ReadOnly)
        {
            return None;
        }
        let key = turn.initial_guide(owner)?;
        if matches!(
            turn.execution.task_notes.guide_preferences.get(owner, key),
            Some(GuideVerdict::Defer | GuideVerdict::Retire)
        ) || self
            .route_comparison(turn, owner, key)
            .is_some_and(|h| h.lower_work == "direct")
        {
            return None;
        }
        let budget = room(
            self.decision_round_limit()
                .saturating_sub(self.research_decisions_used()),
            self.services.model_transport().cumulative_budget_feedback(),
        )?;
        if budget.actions < 2 {
            return None;
        }
        let result = search(turn, input, 2)?;
        if result.matches.len() <= sources::MAX_OPTIONS {
            return None;
        }
        let count = guide::management::guide_in_search(
            &self.services,
            key,
            result.observed,
            &result.matches,
        )
        .await?;
        let body = json!({
            "matching_files":result.matches.len(),"guide_files":count,
            "lookup_tool":self.services.model_transport().model_tool_name(PROJECT_MEMORY_TOOL),
            "lookup":{"op":"search","query":key.memory_id,"limit":1},
            "guidance":"Matches exceed one read batch. The earlier guide covers a subset at the searched versions. Inspect it if the entry is unclear, or read the active path directly. Verify the current originals."
        }).to_string();
        if body.len() > 768 {
            return None;
        }
        let mut msg = ModelMessage::user(body);
        msg.name = Some("guide_choice".into());
        Some(msg)
    }
}
