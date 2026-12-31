//! Read preferences are not authorization. Named views can retain bounded
//! references at turn commit, never file bodies or a new artifact lease.
mod after_read;
mod extra;
mod plan;
pub(super) use after_read::BackgroundReads;
pub(super) use extra::{price_extra, selected_excerpt};
pub(super) use plan::{Pending, observe_plan, offer_plan, plan_receipt_due};
mod ranges;
mod reopened;
mod selection;
pub(super) use reopened::Reopened;
pub(super) mod refill;
mod review;
mod together;
pub(super) use ranges::{active as selected_ranges, excerpt as range_excerpt};
pub(super) use ranges::{range_gaps, recheck_ranges};
pub(super) use review::ReadCheck;
pub(super) use selection::offered as view_offered;
pub(super) use together::{Pressure, offer_on_read, read_note, selection_size};

use super::{ActiveTurn, RuntimeActor, evidence_review::admitted_file_window, tools};
use crate::execution::{
    Investigation,
    read_views::{MAX_PATHS as LIMIT, MAX_VIEWS},
};
use crate::prompt::context_blocks::ReadView;
use agent_contracts::{
    ArgumentDigest, CONTEXT_MANAGE, FileBodyWindow, ResourceFreshness, ToolOperationIdentity,
    ToolOutput, ToolSpec, TurnFrameStep,
};
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    op: String,
    focus: Option<Vec<String>>,
    background: Option<Vec<String>>,
    ranges: Option<Vec<ranges::LineRange>>,
    #[serde(default, deserialize_with = "explicit_plan")]
    remember_lines: Option<Vec<ranges::LineRange>>,
    #[serde(default, deserialize_with = "plan::confirmation")]
    remember_selection: bool,
    name: Option<String>,
    question: Option<String>,
}

fn explicit_plan<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Vec<ranges::LineRange>>, D::Error> {
    Vec::deserialize(d).map(Some)
}

pub(super) fn offer(
    spec: &mut ToolSpec,
    named: bool,
    allow_ranges: bool,
    allow_background: bool,
    allow_plan: bool,
) {
    let props = &mut spec.input_schema["properties"];
    let Some(ops) = props["op"]["enum"].as_array_mut() else {
        return;
    };
    ops.push(json!("view"));
    props["op"]["description"] =
        json!("view replaces restoration preferences for earlier reads. Empty focus clears them.");
    for (name, meaning) in [
        ("focus", "Prefer these earlier bodies"),
        ("background", "Prefer other bodies first"),
    ] {
        props[name] = json!({"type":"array", "maxItems":LIMIT,
            "items":{"type":"string","minLength":1,"maxLength":agent_contracts::MAX_RESOURCE_PATH_CHARS},
            "description":format!("For view. {meaning}. Exact paths, latest earlier read per path.")});
    }
    spec.description="View earlier reads without re-reading: op=view, focus and/or background paths. Also search, inspect, fetch, tag, lease, admit, derive.".into();
    if named {
        props["name"] = json!({"type":"string","maxLength":64,"minLength":1,"pattern":"^[a-zA-Z0-9_-]+$",
            "description":"With op=view and focus, save or replace a task view. With op=view and name alone, switch to it."});
        props["question"] = json!({"type":"string","maxLength":160,
            "description":"Optional investigation question for a named focus."});
        spec.description="View prior reads by path without rereading. op=view: focus paths, or switch by name. Search and fetch available.".into();
    }
    if allow_ranges {
        props["ranges"] = ranges::schema();
        if named && allow_plan {
            let mut plan = ranges::schema();
            plan["minItems"] = json!(1);
            plan["description"] = json!(
                "op=view with name and optional question only. Save references at commit. On a later mention of this name prefer these lines if current. One interval of 1-9 lines per visible whole file (>=2048 bytes), under half and <=1536 bytes each, 64 lines/4096 bytes total."
            );
            props["remember_lines"] = plan;
        }
        if allow_background {
            props["ranges"]["description"] = json!(
                "op=view with ranges. Optionally background other paths as references. One interval per file, 8 paths, 64 lines, 4096 bytes. Replaces this turn's view. [] alone clears."
            );
        }
        spec.description
            .push_str(" Use view with ranges to keep key lines together across files.");
    }
}

fn accepted_window(step: &TurnFrameStep) -> Option<FileBodyWindow> {
    let TurnFrameStep::ToolResult {
        output,
        facts: Some(facts),
        ..
    } = step
    else {
        return None;
    };
    exact_read_window(output, facts)
}

fn exact_read_window(
    output: &ToolOutput,
    facts: &agent_contracts::ToolExecutionFacts,
) -> Option<FileBodyWindow> {
    let w = admitted_file_window(output, facts)?;
    if !agent_contracts::resource_path_has_exact_identity(&w.path)
        || w.path.len() > agent_contracts::MAX_RESOURCE_PATH_CHARS
        || w.revision
            .as_deref()?
            .parse::<agent_contracts::ContentDigest>()
            .is_err()
    {
        return None;
    }
    Some(w)
}

pub(super) fn available(steps: &[TurnFrameStep]) -> bool {
    steps
        .iter()
        .rev()
        .any(|step| accepted_window(step).is_some())
}

struct Selection {
    view: ReadView,
    named: Option<Investigation>,
    save: bool,
    ranges: bool,
}

pub(super) fn selections(turn: &ActiveTurn) -> &[Investigation] {
    turn.staged_investigations
        .as_deref()
        .unwrap_or(&turn.execution.investigations)
}

/// Reuse the native range binder, but save exact full-page references.
/// Only the interval is optional on a future, explicitly named question.
/// The current request keeps the original page and its normal protections.
fn remember(
    turn: &ActiveTurn,
    previous: &[TurnFrameStep],
    name: String,
    question: Option<String>,
    ranges: Vec<ranges::LineRange>,
    task_id: agent_contracts::TaskId,
    input_id: agent_contracts::RuntimeInputId,
) -> Result<Selection, &'static str> {
    use crate::execution::read_views::Citation;
    let pressure = &turn.view_usage.pressure;
    if ranges.is_empty() || pressure.consumed_steps() != previous.len() {
        return Err("Plan lines only from whole originals in the last received request");
    }
    let mut entry = Investigation {
        task_id,
        input_id,
        name,
        question,
        view: ReadView::default(),
        citations: vec![],
        planned: vec![],
    };
    ranges::bind_resolved(ranges, |r| {
        let (out, source) = ranges::source_page(previous, &turn.execution, r, None)?;
        let c = Citation {
            slot: entry.view.focus.len(),
            first: r.start_line,
            last: r.end_line,
        };
        if !source.covers_file || !pressure.previous().contains(&source) {
            return Err("Plan lines only from whole originals in the last received request");
        }
        if !super::view_evidence::can_plan(&source, &out.model_content, c) {
            return Err(
                "Choose 1-9 lines under half of a visible full file of at least 2048 bytes, up to 1536 bytes per selection",
            );
        }
        entry.view.focus.push(source.clone());
        entry.planned.push(c);
        Ok((out, source))
    })?;
    validate_entry(turn, &entry)?;
    Ok(Selection {
        view: entry.view.clone(),
        named: Some(entry),
        save: true,
        ranges: false,
    })
}

fn validate_entry(turn: &ActiveTurn, entry: &Investigation) -> Result<(), &'static str> {
    if !entry.valid() {
        return Err("Named views require a nonempty focus and a bounded question");
    }
    if selections(turn).len() >= MAX_VIEWS && !selections(turn).iter().any(|v| v.name == entry.name)
    {
        return Err("Four task views already exist. Replace one by name");
    }
    Ok(())
}

fn bind(
    turn: &ActiveTurn,
    identity: &ToolOperationIdentity,
    source: Option<agent_contracts::RuntimeInputId>,
    allow_ranges: bool,
    allow_background: bool,
    allow_plan: bool,
) -> Result<Selection, &'static str> {
    let steps = &turn.turn_frame.steps;
    let batch = steps
        .iter()
        .rposition(|s| matches!(s, TurnFrameStep::AssistantToolCalls { .. }))
        .ok_or("Missing current batch")?;
    let TurnFrameStep::AssistantToolCalls { calls, .. } = &steps[batch] else {
        unreachable!()
    };
    let mut matching = calls.iter().filter(|c| c.id == identity.call_id);
    let call = matching.next().ok_or("Missing view request")?;
    if matching.next().is_some()
        || call.name != CONTEXT_MANAGE
        || turn.turn_id != identity.turn_id
        || ArgumentDigest::from_json(&call.arguments) != identity.argument_digest
    {
        return Err("View request identity mismatch");
    }
    let args: Request =
        serde_json::from_value(call.arguments.clone()).map_err(|_| "Invalid view fields")?;
    if args.op != "view" || (args.question.is_some() && args.name.is_none()) {
        return Err("Invalid view request");
    }
    if args.remember_selection {
        if !allow_plan
            || !allow_ranges
            || calls.len() != 1
            || args.remember_lines.is_some()
            || args.ranges.is_some()
            || args.focus.is_some()
            || args.background.is_some()
            || !turn
                .tool_surface
                .as_ref()
                .is_some_and(|s| s.specs.iter().any(plan::offered))
        {
            return Err("Confirm the offered plan alone by name");
        }
        return plan::confirm(
            turn,
            &steps[..batch],
            args.name.as_deref(),
            args.question,
            identity.task_id.ok_or("No active task")?,
            source.ok_or("No active user input")?,
        );
    }
    if let Some(plan) = args.remember_lines {
        if !allow_plan
            || !allow_ranges
            || calls.len() != 1
            || args.ranges.is_some()
            || args.focus.is_some()
            || args.background.is_some()
        {
            return Err("Save planned lines in a separate offered named view");
        }
        return remember(
            turn,
            &steps[..batch],
            args.name.ok_or("Missing view name")?,
            args.question,
            plan,
            identity.task_id.ok_or("No active task")?,
            source.ok_or("No active user input")?,
        );
    }
    if let Some(ranges) = args.ranges {
        if !allow_ranges
            || args.name.is_some()
            || args.focus.is_some()
            || (args.background.is_some() && (!allow_background || calls.len() != 1))
        {
            return Err("Use ranges alone on an available op=view");
        }
        let mut view = ranges::bind(&steps[..batch], &turn.execution, ranges, None)?;
        if let Some(paths) = args.background {
            selection::bind_background(turn, batch, &mut view, paths)?;
        }
        return Ok(Selection {
            view,
            named: None,
            save: false,
            ranges: true,
        });
    }
    if let Some(name) = &args.name {
        if source.is_none() || agent_contracts::validate_note_id(name).is_err() {
            return Err("Named views require a task and a valid short name");
        }
        if calls.iter().any(|c| {
            c.id != call.id
                && c.name == CONTEXT_MANAGE
                && c.arguments["op"] == "view"
                && c.arguments["name"].as_str() == Some(name.as_str())
        }) {
            return Err("One operation per view name in a batch");
        }
        if args.focus.is_none() && args.background.is_none() && args.question.is_none() {
            let saved = selections(turn)
                .iter()
                .find(|v| v.name == *name && Some(v.task_id) == identity.task_id)
                .ok_or("Unknown task view")?;
            for w in saved.view.focus.iter().chain(&saved.view.background) {
                let bound = turn.execution.fact_for(&w.path).is_some_and(|fact| {
                    fact.freshness == ResourceFreshness::Fresh
                        && Some(&fact.digest) == w.revision.as_ref()
                });
                if !bound {
                    return Err("A saved source changed, is missing or is unconfirmed");
                }
                if !steps[..batch]
                    .iter()
                    .any(|s| accepted_window(s).as_ref() == Some(w))
                    && !turn
                        .execution
                        .carried_reads
                        .iter()
                        .any(|r| r.validate() && r.window == *w)
                {
                    return Err("Exact window no longer retained");
                }
            }
            return Ok(Selection {
                view: saved.view.clone(),
                named: Some(saved.clone()),
                save: false,
                ranges: false,
            });
        }
    }
    if args.focus.is_none() && args.background.is_none() {
        return Err("View needs focus or background paths");
    }
    let focus = args.focus.unwrap_or_default();
    let background = args.background.unwrap_or_default();
    if focus.len() + background.len() > LIMIT {
        return Err("At most eight paths per view");
    }
    let mut view = ReadView::default();
    let mut seen = std::collections::HashSet::new();
    for (paths, dest) in [
        (&focus, &mut view.focus),
        (&background, &mut view.background),
    ] {
        for path in paths {
            if !seen.insert(path) {
                return Err("Each path may appear only once");
            }
            // Never bind against parallel siblings, a historical artifact
            // locator, a partial tool failure, or a stale revision.
            let w = steps[..batch]
                .iter()
                .rev()
                .filter_map(accepted_window)
                .find(|w| w.path == *path)
                .ok_or("No earlier native read for a requested path")?;
            if !turn.execution.fact_for(path).is_some_and(|fact| {
                fact.freshness == ResourceFreshness::Fresh
                    && Some(&fact.digest) == w.revision.as_ref()
            }) {
                return Err("Earlier read version is no longer confirmed");
            }
            dest.push(w);
        }
    }
    let named = if let Some(name) = args.name {
        let entry = Investigation {
            task_id: identity.task_id.ok_or("No active task")?,
            input_id: source.ok_or("No active user input")?,
            name,
            question: args.question,
            citations: Vec::new(),
            planned: Vec::new(),
            view: view.clone(),
        };
        validate_entry(turn, &entry)?;
        Some(entry)
    } else {
        None
    };
    Ok(Selection {
        view,
        save: named.is_some(),
        named,
        ranges: false,
    })
}

/// Resolve only the last accepted view. An anonymous view (including
/// reset) ends the active selection without deleting saved references.
pub(super) fn last_selection(turn: &ActiveTurn) -> Option<&ToolOutput> {
    crate::prompt::context_blocks::last_view_receipt(&turn.turn_frame).map(|(_, output)| output)
}

pub(super) fn active(turn: &ActiveTurn) -> Option<&Investigation> {
    let output = last_selection(turn)?;
    let name = output.metadata["selected_name"].as_str()?;
    selections(turn)
        .iter()
        .find(|v| v.name == name && output.metadata["read_view"] == json!(v.view))
}

pub(super) fn directory(
    turn: &ActiveTurn,
    visible: &[FileBodyWindow],
    evidence: bool,
) -> Option<agent_contracts::ModelMessage> {
    let entries = selections(turn);
    if entries.is_empty() {
        return None;
    }
    let names = entries.iter().map(|v| &v.name).collect::<Vec<_>>();
    let mut data = json!({"available_views":names});
    if let Some(entry) = super::view_evidence::selection(turn, evidence) {
        let windows = entry
            .view
            .focus
            .iter()
            .map(|w| {
                let current = turn.execution.fact_for(&w.path).is_some_and(|f| {
                    f.freshness == ResourceFreshness::Fresh
                        && Some(&f.digest) == w.revision.as_ref()
                });
                let included = current
                    && visible.iter().any(|obs| {
                        obs.complete && crate::execution::body_cache::covers_read_window(obs, w)
                    });
                let mut row =
                    json!({"path":w.path,"version_confirmed":current,"window_in_packet":included});
                if evidence {
                    super::view_evidence::describe(turn, entry, w, visible, &mut row);
                }
                row
            })
            .collect::<Vec<_>>();
        data[if active(turn).is_some() {
            "selected"
        } else {
            "related_view"
        }] = json!(entry.name);
        data["advisory_question"] = json!(entry.question);
        data["sources"] = json!(windows);
    }
    let content = data.to_string();
    if content.len() > 1440 {
        return None;
    }
    let mut msg = agent_contracts::ModelMessage::user(content);
    msg.name = Some("investigation_views".into());
    Some(msg)
}

impl RuntimeActor {
    pub(super) fn accept_read_view(
        &mut self,
        output: &mut ToolOutput,
        identity: Option<&ToolOperationIdentity>,
    ) {
        let accepted = (|| {
            tools::require_admitted_tool_result(CONTEXT_MANAGE, output, identity)
                .map_err(|_| "Missing admitted context call")?;
            let id = identity.ok_or("Missing context operation")?;
            let turn = self.state.turn.as_ref().ok_or("No active turn")?;
            if !self.services.context_blocks
                || !self.services.read_view
                || !output.ok
                || id.task_id.is_none()
                || self.state.task_id != id.task_id
                || id.run_id != self.core.run_id()
                || output.native_execution_facts().is_none()
                || !turn.tool_surface.as_ref().is_some_and(|s| {
                    s.specs.iter().any(|spec| {
                        spec.name == CONTEXT_MANAGE
                            && spec.input_schema["properties"].get("focus").is_some()
                    })
                })
            {
                return Err("Read view unavailable for this operation");
            }
            let source = self
                .state
                .task_id
                .and_then(|id| self.state.tasks.get(id))
                .filter(|_| self.services.named_views())
                .and_then(|t| t.current_directive.as_ref()?.input.input_id);
            let allow_ranges = self.services.resource_version_oracle().is_some()
                && turn.tool_surface.as_ref().is_some_and(|s| {
                    s.specs.iter().any(|spec| {
                        spec.name == CONTEXT_MANAGE
                            && spec.input_schema["properties"].get("ranges").is_some()
                    })
                });
            if self.services.read_together() && together::requested(turn) {
                return Err("Use one view selection per batch");
            }
            let allow_background = self.mixed_read_view()
                && turn
                    .tool_surface
                    .as_ref()
                    .is_some_and(|s| s.specs.iter().any(selection::offered));
            let allow_plan = self.services.view_evidence()
                && self.checkpoint_store().is_some()
                && turn.tool_surface.as_ref().is_some_and(|s| {
                    s.specs.iter().any(|spec| {
                        spec.name == CONTEXT_MANAGE
                            && spec.input_schema["properties"]["remember_lines"]["type"] == "array"
                            && spec.input_schema["properties"]["name"]["type"] == "string"
                    })
                });
            let selected = bind(turn, id, source, allow_ranges, allow_background, allow_plan)?;
            let text = match &selected.named {
                Some(v) if !v.planned.is_empty()=>plan::receipt(v,selected.save).to_string(),
                Some(v)=>json!({"name":v.name,"question":v.question,
                    "selection":selected.view, "state":if selected.save {"staged_until_turn_commit"} else {"selected"}}).to_string(),
                None if selected.ranges && !selected.view.background.is_empty() => json!({
                    "ranges":selected.view.focus, "background":selected.view.background,
                    "scope":"Preferences for this turn only. Check visible lines. A reference is not a body. Clear with ranges=[] or replace the view."
                }).to_string(),
                None if selected.ranges => json!({"ranges":selected.view.focus,"scope":"this turn, subject to version and space"}).to_string(),
                None=>serde_json::to_string(&selected.view).map_err(|_|"Read view too large")?
            };
            if text.len() > 4800 {
                return Err("Read view too large");
            }
            Ok((selected, text))
        })();
        match accepted {
            Ok((selected, text)) => {
                if let Some(turn) = self.state.turn.as_mut() {
                    turn.view_usage
                        .reset_selection(turn.execution.directive_revision);
                }
                output.summary = "Turn-local window preferences accepted".into();
                output.metadata["read_view"] = json!(selected.view);
                if selected.ranges {
                    output.metadata["read_range_view"] = json!(true);
                }
                if let Some(v) = selected.named {
                    output.metadata["selected_name"] = json!(v.name);
                    if selected.save {
                        let turn = self
                            .state
                            .turn
                            .as_mut()
                            .expect("validated active view turn");
                        let set = turn
                            .staged_investigations
                            .get_or_insert_with(|| turn.execution.investigations.clone());
                        set.retain(|old| old.name != v.name);
                        set.push(v);
                    }
                }
                output.model_content = text;
            }
            Err(message) => {
                output.ok = false;
                output.summary = format!("Read view unchanged. {message}.");
                output.model_content = output.summary.clone();
            }
        }
    }
}
