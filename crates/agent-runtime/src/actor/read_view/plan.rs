//! Draft a future reference on the initial read. A draft is turn-local.
//! Only a separate, admitted, single-call view can commit it. The draft
//! holds neither the text nor an entitlement to see that text again.
use super::*;
use crate::execution::read_views::Citation;
use serde_json::Value;

pub(in crate::actor) struct Pending {
    pub(in crate::actor) name: String,
    originals: Vec<FileBodyWindow>,
}

impl Pending {
    pub(super) fn new(name: &str) -> Self {
        Self {
            name: name.into(),
            originals: vec![],
        }
    }
}

pub(super) fn confirmation<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    match bool::deserialize(d)? {
        true => Ok(true),
        false => Err(serde::de::Error::custom("Use true to confirm a draft")),
    }
}

fn selected(turn: &ActiveTurn) -> Option<Vec<FileBodyWindow>> {
    let plan = turn.view_usage.pending_plan.as_ref()?;
    if turn.view_usage.selection_revision != Some(turn.execution.directive_revision) {
        return None;
    }
    let (_, out) = crate::prompt::context_blocks::last_view_receipt(&turn.turn_frame)?;
    if out.tool_name != "fs.read"
        || !out.ok
        || out.metadata["keep_lines_status"]["planned_view"].as_str() != Some(plan.name.as_str())
    {
        return None;
    }
    let (_, focus) = ranges::active(turn)?;
    (2..=4).contains(&focus.len()).then_some(focus)
}

/// Only the final, consumed model input can establish whole-file exposure.
pub(in crate::actor) fn observe_plan(turn: &mut ActiveTurn, windows: &[FileBodyWindow]) {
    if !turn
        .view_usage
        .pending_plan
        .as_ref()
        .is_some_and(|p| p.originals.is_empty())
    {
        return;
    }
    let Some(focus) = selected(turn) else { return };
    let originals = focus
        .iter()
        .map(|w| {
            windows
                .iter()
                .find(|v| {
                    v.complete
                        && v.covers_file
                        && v.path == w.path
                        && v.revision == w.revision
                        && v.start_line == Some(1)
                        && ranges::current(&turn.execution, v)
                })
                .cloned()
        })
        .collect::<Option<Vec<_>>>();
    if let Some(originals) = originals
        && let Some(plan) = turn.view_usage.pending_plan.as_mut()
    {
        plan.originals = originals;
    }
}

pub(in crate::actor) fn plan_receipt_due(turn: &ActiveTurn) -> bool {
    together::latest_batch(turn).is_some_and(|(_, calls)| {
        calls
            .iter()
            .any(|c| c.name == "fs.read" && c.arguments.get("keep_lines").is_some())
    })
}

pub(in crate::actor) fn offer_plan(turn: &ActiveTurn, spec: &mut ToolSpec) {
    let p = &mut spec.input_schema["properties"];
    if p["remember_lines"]["type"] == "array" && selected(turn).is_some() {
        // Avoid evicting the very operation that can confirm a plan.
        // Shorten redundant view help, preserving every parameter, type,
        // bound and all other operations on this tool.
        spec.description =
            "View earlier reads by path or name. Search, inspect and fetch available.".into();
        p["focus"]["description"] = json!("Prefer latest reads by exact path.");
        p["background"]["description"] = json!("Defer latest reads by exact path.");
        p["name"]["description"] = json!("View by name. With focus, save or replace.");
        p["question"]["description"] = json!("Open question for a named view.");
        p["ranges"]["description"] = json!(
            "Turn only. One range per path, 64 lines/4096 bytes total. [] clears. Optional background."
        );
        p["remember_lines"]["description"] = json!(
            "With name. One range of 1-9 lines per whole visible file >=2048 bytes. Under half and <=1536 bytes each. 64 lines/4096 bytes total."
        );
        p["remember_selection"] = json!({"type":"boolean","enum":[true],
          "description":"op=view alone with name=planned_view. Save all selected intervals at commit. Optional question."});
    }
}

pub(super) fn offered(spec: &ToolSpec) -> bool {
    spec.name == CONTEXT_MANAGE
        && spec.input_schema["properties"]["remember_selection"]["enum"] == json!([true])
}

pub(super) fn confirm(
    turn: &ActiveTurn,
    previous: &[TurnFrameStep],
    name: Option<&str>,
    question: Option<String>,
    task_id: agent_contracts::TaskId,
    input_id: agent_contracts::RuntimeInputId,
) -> Result<Selection, &'static str> {
    let absent = "Confirm the current planned_view by its exact name on this directive";
    let unseen = "Recheck the full originals and selected lines before saving";
    let pending = turn.view_usage.pending_plan.as_ref().ok_or(absent)?;
    let focus = selected(turn).ok_or(absent)?;
    let pressure = &turn.view_usage.pressure;
    if name != Some(pending.name.as_str()) || pressure.consumed_steps() != previous.len() {
        return Err(absent);
    }
    if pending.originals.len() != focus.len() {
        return Err(unseen);
    }
    let mut entry = Investigation {
        task_id,
        input_id,
        name: pending.name.clone(),
        question,
        view: ReadView {
            focus: pending.originals.clone(),
            background: vec![],
        },
        citations: vec![],
        planned: vec![],
    };
    let mut bytes = 0;
    for w in focus.into_iter().chain(extra::selected(turn)) {
        let slot = entry
            .view
            .focus
            .iter()
            .position(|f| f.path == w.path && f.revision == w.revision)
            .ok_or(unseen)?;
        let expected = &entry.view.focus[slot];
        if !together::visible(pressure.previous(), &w)
            || !ranges::current(&turn.execution, expected)
        {
            return Err(unseen);
        }
        // Even after a narrower re-read, recover the exact full page.
        let all = ranges::LineRange {
            path: w.path.clone(),
            start_line: 1,
            end_line: expected.end_line.ok_or(unseen)?,
        };
        let (out, page) = ranges::source_page(previous, &turn.execution, &all, None)?;
        let c = Citation {
            slot,
            first: w.start_line.ok_or(unseen)?,
            last: w.end_line.ok_or(unseen)?,
        };
        let prior = entry.planned.get(slot).copied();
        if page != *expected
            || !super::super::view_evidence::can_plan_together(&page, &out.model_content, prior, c)
        {
            return Err(
                "Choose short independent intervals on complete files of at least 2048 bytes",
            );
        }
        bytes += ranges::excerpt(out, &page, &w).ok_or(unseen)?.len();
        if bytes > ranges::MAX_BYTES {
            return Err("The plan exceeds 4096 bytes");
        }
        entry.planned.push(c);
    }
    validate_entry(turn, &entry)?;
    Ok(Selection {
        view: entry.view.clone(),
        named: Some(entry),
        save: true,
        ranges: false,
    })
}

pub(super) fn receipt(v: &Investigation, save: bool) -> Value {
    let mut data = json!({"name":v.name,"question":v.question,
        "selection":v.view,"planned_lines":v.planned.iter().take(v.view.focus.len()).map(|c|[c.first,c.last]).collect::<Vec<_>>(),
        "scope":"Only references. Mention the name on a later question to prefer these lines when retained and current.",
        "state":if save {"staged_until_turn_commit"} else {"selected"}});
    if let Some(c) = v.separate_plan() {
        data["separate_lines"] = json!({"path":v.view.focus[c.slot].path,"lines":[c.first,c.last]});
    }
    data
}
