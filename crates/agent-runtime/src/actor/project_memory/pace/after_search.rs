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

/// The parent may check its local list alongside a source search. A real
/// empty list says nothing about project publications. Require an exact
/// current-task result, not a filtered lookup or a model-authored claim.
fn empty_local_list(
    steps: &[TurnFrameStep],
    input: &ModelInput,
    owner: TaskId,
    symbol: &str,
) -> Option<Vec<String>> {
    let (TurnFrameStep::AssistantToolCalls { calls, .. }, results) = steps.split_first()? else {
        return None;
    };
    if !(1..=2).contains(&calls.len())
        || results.len() != calls.len()
        || !calls.iter().any(|c| c.name == "task.notes")
    {
        return None;
    }
    let mut listed = false;
    let mut paths = Vec::new();
    let mut ids = BTreeSet::new();
    for call in calls {
        if call.id.is_empty() || !ids.insert(&call.id) {
            return None;
        }
        let mut paired = results.iter().filter(
            |s| matches!(s,TurnFrameStep::ToolResult{output,..} if output.call_id==call.id),
        );
        let step = paired.next()?;
        if paired.next().is_some() {
            return None;
        }
        if call.name == "search.grep" && call.arguments["pattern"] == symbol {
            let (output, facts) = sources::visible_search_result(steps, call, step, input)?;
            let observed = sources::searched(output, facts, &call.arguments)?;
            let found = sources::matches(
                observed,
                &output.model_content,
                output.metadata["returned"].as_u64()?,
            )?;
            if found.len() <= sources::MAX_OPTIONS {
                paths = found.into_iter().map(str::to_owned).collect();
            }
            continue;
        }
        // A listing is a transient projection. It must never become a new
        // note or a claim that the shared catalog is empty.
        let TurnFrameStep::ToolResult {
            output,
            facts: Some(facts),
            disposition: ToolResultDisposition::TransientNoPersist,
            ..
        } = step
        else {
            return None;
        };
        let native = output.native_execution_facts()?;
        let mut visible = input.turn_frame.steps.iter().filter_map(|s| match s {
            TurnFrameStep::ToolResult { output: sent, .. } if sent.call_id == call.id => Some(sent),
            _ => None,
        });
        let sent = visible.next()?;
        if listed
            || call.name != "task.notes"
            || output.tool_name != call.name
            || !output.ok
            || output.artifact_ref.is_some()
            || !matches!(
                agent_contracts::TaskNoteRequest::from_tool_arguments(&call.arguments),
                Ok(agent_contracts::TaskNoteRequest::List {
                    id: None,
                    revision: None
                })
            )
            || output.metadata["count"] != 0
            || output.metadata["task_id"] != json!(owner)
            || [facts.as_ref(), &native].iter().any(|f| {
                f.approval_refusal().is_some()
                    || f.failure_diagnosis().is_some()
                    || f.may_mutate_workspace() != Some(false)
                    || !f.note_dependencies().is_empty()
            })
            || visible.next().is_some()
            || sent.tool_name != call.name
            || !sent.ok
            || sent.model_content != output.model_content
        {
            return None;
        }
        listed = true;
    }
    listed.then_some(paths)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Discovery {
    Catalog,
    ProjectList,
}

/// A capability search can coincide with the source search. A rejected
/// project list is not a lookup. Neither sibling supplies a location.
fn discovery_sibling(
    call: &agent_contracts::ToolCall,
    result: &TurnFrameStep,
    symbol: &str,
) -> Option<Discovery> {
    let TurnFrameStep::ToolResult {
        output,
        facts: Some(facts),
        disposition: ToolResultDisposition::TransientNoPersist,
        ..
    } = result
    else {
        return None;
    };
    if call.id.is_empty()
        || output.call_id != call.id
        || output.tool_name != call.name
        || output.artifact_ref.is_some()
    {
        return None;
    }
    let native = output.native_execution_facts()?;
    if ![facts.as_ref(), &native].iter().all(|f| {
        f.may_mutate_workspace() == Some(false)
            && f.approval_refusal().is_none()
            && f.failure_diagnosis().is_none()
            && f.resource_touches().is_empty()
    }) {
        return None;
    }
    if call.name == "capability.manage"
        && output.ok
        && output.metadata["op"] == "search"
        && call.arguments["op"] == "search"
        && call
            .arguments
            .as_object()?
            .keys()
            .all(|k| matches!(k.as_str(), "op" | "query" | "limit"))
        && call
            .arguments
            .get("limit")
            .is_none_or(|n| n.as_u64().is_some_and(|v| v > 0))
        && call.arguments["query"]
            .as_str()
            .is_some_and(|q| q.len() <= 256 && guide::has_word(q, symbol))
    {
        return Some(Discovery::Catalog);
    }
    if call.name == PROJECT_MEMORY_TOOL
        && call.arguments["op"] == "list"
        && call
            .arguments
            .as_object()?
            .keys()
            .all(|k| matches!(k.as_str(), "op" | "limit"))
        && call
            .arguments
            .get("limit")
            .is_none_or(serde_json::Value::is_u64)
        && !output.ok
        && output.metadata["executed"] == false
        && output.failure_class() == Some(agent_contracts::ToolFailureClass::SchemaMismatch)
        && native.argument_schema_repair()?.pointer == "/op"
        && native.argument_schema_repair() == facts.argument_schema_repair()
    {
        return Some(Discovery::ProjectList);
    }
    None
}

/// A tool-catalog miss about the named symbol, alone or alongside
/// a rejected local list. Neither result came from project memory.
fn empty_catalog(steps: &[TurnFrameStep], symbol: &str) -> bool {
    let Some((
        TurnFrameStep::AssistantToolCalls {
            calls,
            response_state,
            ..
        },
        results,
    )) = steps.split_first()
    else {
        return false;
    };
    if !(1..=2).contains(&calls.len())
        || calls.len() != results.len()
        || response_state.as_ref().is_some_and(|s| !s.items.is_empty())
        || calls.len() == 2 && calls[0].id == calls[1].id
    {
        return false;
    }
    let mut catalog = false;
    for call in calls {
        let Some(step @ TurnFrameStep::ToolResult { output, .. }) = results.iter().find(
            |step| matches!(step, TurnFrameStep::ToolResult{output,..} if output.call_id==call.id),
        ) else {
            return false;
        };
        if call.arguments["op"] == "list" && refusals::invalid_note_arguments(step, call) {
            continue;
        }
        if catalog
            || discovery_sibling(call, step, symbol) != Some(Discovery::Catalog)
            || output.metadata["total"] != 0
            || output.metadata["returned"] != 0
            || output.metadata["has_more"] != false
        {
            return false;
        }
        catalog = true;
    }
    catalog
}

fn first_search<'a>(
    steps: &'a [TurnFrameStep],
    input: &ModelInput,
    symbol: &str,
) -> Option<(Search<'a>, Option<Discovery>)> {
    let (
        TurnFrameStep::AssistantToolCalls {
            calls,
            response_state,
            ..
        },
        results,
    ) = steps.split_first()?
    else {
        return None;
    };
    if !(1..=2).contains(&calls.len()) || results.len() != calls.len() {
        return None;
    }
    let mut sibling = None;
    let mut found = None;
    let mut ids = BTreeSet::new();
    for call in calls {
        if !ids.insert(&call.id) {
            return None;
        }
        let step = results.iter().find(|step| {
            matches!(step,TurnFrameStep::ToolResult{output,..}
            if output.call_id==call.id)
        })?;
        if call.name == "search.grep" && found.is_none() {
            found = Some((call, step));
        } else {
            if response_state.as_ref().is_some_and(|s| !s.items.is_empty()) || sibling.is_some() {
                return None;
            }
            sibling = Some(discovery_sibling(call, step, symbol)?);
        }
    }
    let (q, step) = found?;
    if q.arguments.get("literal").is_some_and(|v| v != true)
        || q.arguments["pattern"] != symbol
        || q.arguments
            .as_object()?
            .keys()
            .any(|k| !matches!(k.as_str(), "pattern" | "literal" | "limit"))
        || q.arguments
            .get("limit")
            .is_some_and(|n| n.as_u64().is_none_or(|v| v == 0))
    {
        return None;
    }
    let (output, facts) = sources::visible_search_result(steps, q, step, input)?;
    let observed = sources::searched(output, facts, &q.arguments)?;
    let matches = sources::matches(
        observed,
        &output.model_content,
        output.metadata["returned"].as_u64()?,
    )?;
    Some((Search { observed, matches }, sibling))
}

impl RuntimeActor {
    /// Revisit a previously seen guide when the first source search was
    /// ambiguous, or a local note listing could be mistaken for its absence.
    pub(in crate::actor::project_memory) async fn guide_after_search(
        &self,
        turn: &ActiveTurn,
        input: &ModelInput,
        owner: TaskId,
    ) -> Option<ModelMessage> {
        let start = turn.project_recall.lesson_start;
        let key = turn.initial_guide(owner)?;
        let steps = turn.turn_frame.steps.get(start..)?;
        let symbol = guide::subject(&turn.turn_frame.user_message)?;
        if !self.inspection_task()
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
        let rejected = refusals::rejected_lookup(steps);
        let catalog = empty_catalog(steps, symbol);
        if let Some(paths) = empty_local_list(steps, input, owner, symbol)
            .or_else(|| (rejected || catalog).then(Vec::new))
        {
            if !guide::management::still_published(&self.services, key).await {
                return None;
            }
            let transport = self.services.model_transport();
            let tool = transport.model_tool_name(PROJECT_MEMORY_TOOL);
            let mut data = json!({
                "basis":if catalog {"empty_tool_catalog"} else if rejected {"rejected_lookup"} else {"empty_task_list"},
                "lookup_tool":tool,
                "lookup":{"op":"search","query":key.memory_id,"limit":1},
                "guidance":if catalog {
                    format!("The tool catalog had no match. For the earlier shared guide call {tool} with lookup unchanged. This tool is already available. Inspect the current files before relying on it.")
                } else if rejected {
                    format!("No project lookup ran. A task-local list takes no limit. Use {tool} with lookup for the earlier project guide. Recheck current sources.")
                } else {
                    format!("Only the task-local list was empty. To inspect the earlier project guide use {tool} with lookup. Recheck current sources.")
                }
            });
            if !paths.is_empty() {
                let mut extra = data.clone();
                extra["read_tool"] = json!(transport.model_tool_name("fs.read"));
                extra["matches"] =
                    json!(paths.iter().map(|p| json!({"path":p})).collect::<Vec<_>>());
                if extra.to_string().len() <= 768 {
                    data = extra;
                }
            }
            let content = data.to_string();
            if content.len() > 768 {
                return None;
            }
            let mut msg = ModelMessage::user(content);
            msg.name = Some("guide_choice".into());
            return Some(msg);
        }
        let (result, sibling) = first_search(steps, input, symbol)?;
        if sibling != Some(Discovery::ProjectList) && !self.inspection_context(true) {
            return None;
        }
        if result.matches.len() <= sources::MAX_OPTIONS {
            return None;
        }
        let (count, changed) = guide::management::guide_in_search(
            &self.services,
            key,
            result.observed,
            &result.matches,
        )
        .await?;
        // Never offer stale locations as a current route. The model can
        // inspect the existing public version if there is room to check the
        // files, optionally save the result locally, and still answer.
        if changed > 0 {
            if budget.actions < 3 {
                return None;
            }
            let body = json!({
                "matching_files":result.matches.len(),"guide_files":count,
                "different_at_search":changed,
                "lookup_tool":self.services.model_transport().model_tool_name(PROJECT_MEMORY_TOOL),
                "lookup":{"op":"search","query":key.memory_id,"limit":1},
                "guidance":"The earlier guide has changed sources. Do not rely on old locations. Read current files directly or use lookup to check which files to revisit for an optional local revision."
            }).to_string();
            if body.len() > 768 {
                return None;
            }
            let mut msg = ModelMessage::user(body);
            msg.name = Some("guide_refresh".into());
            return Some(msg);
        }
        let tool = self
            .services
            .model_transport()
            .model_tool_name(PROJECT_MEMORY_TOOL);
        let body = json!({
            "matching_files":result.matches.len(),"guide_files":count,
            "lookup_tool":tool,
            "lookup":{"op":"search","query":key.memory_id,"limit":1},
            "guidance":match sibling {
                Some(Discovery::Catalog) => format!("The catalog did not consult project memory. To narrow these matches use {tool} with lookup unchanged, or inspect known files. Verify the originals."),
                Some(_) => format!("The project list was rejected. To narrow these matches use {tool} with lookup unchanged, or inspect known files. Verify the originals."),
                None => "Matches exceed one read batch. The earlier guide covers a subset at the searched versions. Inspect it if the entry is unclear, or read the active path directly. Verify the current originals.".to_owned()
            }
        }).to_string();
        if body.len() > 768 {
            return None;
        }
        let mut msg = ModelMessage::user(body);
        msg.name = Some("guide_choice".into());
        Some(msg)
    }
}
