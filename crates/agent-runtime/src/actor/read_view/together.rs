//! Turn-local read preferences. Only an actual, successful native read can
//! carry a choice. The choice never changes what the read returned.
use super::{
    ActiveTurn, ArgumentDigest, CONTEXT_MANAGE, FileBodyWindow, LIMIT, ReadView, RuntimeActor,
    ToolOperationIdentity, ToolOutput, ToolSpec, TurnFrameStep, accepted_window, exact_read_window,
    last_selection, ranges, tools,
};
use crate::execution::body_cache::covers_read_window;
use agent_contracts::{ModelMessage, visible_body_windows_cover};
use serde_json::{Value, json};

const KEY: &str = "keep_lines";
const HISTORY_STEPS: usize = 128;

#[derive(Default)]
pub(in crate::actor) struct Pressure {
    /// Only the preceding consumed parent request, never a packing preview.
    before: Vec<FileBodyWindow>,
    consumed_steps: usize,
    pub(in crate::actor) indexed_revision: Option<u64>,
    pub(in crate::actor) refill_operation: Option<(agent_contracts::OperationId, u64)>,
    pub(super) held: Option<(u64, Vec<FileBodyWindow>)>,
    offered: bool,
    hints: u8,
}

fn exposed(specs: &[ToolSpec]) -> bool {
    specs
        .iter()
        .any(|s| s.name == "fs.read" && s.input_schema["properties"].get(KEY).is_some())
}

pub(super) fn requested(turn: &ActiveTurn) -> bool {
    let Some((_, calls)) = latest_batch(turn) else {
        return false;
    };
    turn.tool_surface
        .as_ref()
        .is_some_and(|s| exposed(&s.specs))
        && calls
            .iter()
            .any(|c| c.name == "fs.read" && c.arguments.get(KEY).is_some())
}

impl Pressure {
    pub(in crate::actor) fn consumed_steps(&self) -> usize {
        self.consumed_steps
    }

    pub(in crate::actor) fn previous(&self) -> &[FileBodyWindow] {
        &self.before
    }

    pub(in crate::actor) fn consumed(&mut self, windows: Vec<FileBodyWindow>, steps: usize) {
        self.before = windows;
        self.consumed_steps = steps;
    }

    pub(in crate::actor) fn dispatched(&mut self, specs: &[ToolSpec], hint: bool) {
        // Avoid oscillating the schema as different bodies enter and leave.
        self.offered |= exposed(specs);
        self.hints += u8::from(hint);
    }
}

pub(super) fn visible(windows: &[FileBodyWindow], w: &FileBodyWindow) -> bool {
    visible_body_windows_cover(
        windows,
        &w.path,
        w.revision.as_deref(),
        w.start_line,
        w.end_line,
    )
}

pub(super) fn latest_batch(turn: &ActiveTurn) -> Option<(usize, &[agent_contracts::ToolCall])> {
    turn.turn_frame
        .steps
        .iter()
        .enumerate()
        .rev()
        .find_map(|(i, step)| match step {
            TurnFrameStep::AssistantToolCalls { calls, .. } => Some((i, calls.as_slice())),
            _ => None,
        })
}

/// A repeated interval was missing when the model asked for it, and a
/// different earlier read was present. At final packing also require the
/// reverse transition before announcing a competition for space.
pub(super) fn competing(
    turn: &ActiveTurn,
    after: Option<&[FileBodyWindow]>,
) -> Option<(FileBodyWindow, FileBodyWindow)> {
    let before = &turn.view_usage.pressure.before;
    if before.is_empty() {
        return None;
    }
    let (earlier, latest) = turn.turn_frame.steps.split_at(latest_batch(turn)?.0);
    let earlier: Vec<_> = earlier
        .iter()
        .rev()
        .take(HISTORY_STEPS)
        .filter_map(accepted_window)
        .collect();
    for back in latest.iter().filter_map(accepted_window) {
        if visible(before, &back)
            || !ranges::current(&turn.execution, &back)
            || !earlier.iter().any(|old| covers_read_window(old, &back))
            || after.is_some_and(|now| !visible(now, &back))
        {
            continue;
        }
        if let Some(other) = earlier.iter().find(|w| {
            w.path != back.path
                && ranges::current(&turn.execution, w)
                && visible(before, w)
                && after.is_none_or(|now| !visible(now, w))
        }) {
            return Some((back, other.clone()));
        }
    }
    None
}

pub(in crate::actor) fn offer_on_read(
    turn: &ActiveTurn,
    spec: &mut ToolSpec,
    services: &crate::RuntimeServices,
    checkpointed: bool,
) {
    if !services.transfer() && !turn.view_usage.pressure.offered && competing(turn, None).is_none()
    {
        return;
    }
    if let Some(props) = spec
        .input_schema
        .get_mut("properties")
        .and_then(Value::as_object_mut)
    {
        props.insert(KEY.into(), json!({
            "type":"array","maxItems":LIMIT,"items":{"type":"string"},
            "description":"Optional on one read per batch. Keep key lines together this turn: [\"path:2-6\",\"other:9\"]. Use this or earlier reads, one range per file, 64 lines and 4096 bytes total. Replaces selection. [] clears."
        }));
        if services.deliberate_guides() {
            props[KEY]["description"] = json!(
                "Each read: [\"this\"] or [\"3-5\"] replaces, [\"extend\",\"3-5\"] adds files, [\"revise\",\"3-5\"] edits. One mode per batch. Or one [\"a:4-8\"]. [] clears. This turn, 8 files, 64 lines, 4096 bytes."
            );
            if services.context_choices
                && services.effort_profile().is_some()
                && turn.has_quoted_names()
            {
                props[KEY]["description"] = json!(
                    "Each read: [\"this\"], [\"3-5\"], [\"extend\",\"3-5\"], [\"revise\",\"3-5\"]. All first 2-4 full reads: [\"quoted\"] keeps literal spans. Next single new read: [\"also\",\"a:7-9\"] adds 1-9 disjoint lines. Or [\"a:4-8\"] replaces. [] clears. 8 files, 64 lines, 4096 bytes."
                );
                if checkpointed && services.view_evidence() {
                    props[KEY]["description"] = json!(
                        "Each read [\"this\"], [\"3-5\"], [\"extend\",\"3-5\"], [\"revise\",\"3-5\"]. All first 2-4 whole reads [\"quoted\"] or [\"plan\",\"name\"] for a future view, unsaved until confirmed. Next new read [\"also\",\"a:7-9\"] adds disjoint lines. Or [\"a:4-8\"]. [] clears. 64 lines, 4096 bytes."
                    );
                }
            }
        } else if services.adaptive_guides() {
            props[KEY]["description"] = json!(
                "Keep lines this turn. Mark every fs.read in a read-only batch with [\"this\"] or [\"3-5\"] on its own page. Absolute lines, distinct files. Or one read selects [\"a:4-8\"]. Replaces selection, [] clears. 64 lines, 4096 bytes total."
            );
        }
    }
}

fn note(name: &str, data: Value) -> Option<ModelMessage> {
    let content = data.to_string();
    if content.len() > 768 {
        return None;
    }
    let mut msg = ModelMessage::user(content);
    msg.name = Some(name.into());
    Some(msg)
}

pub(in crate::actor) fn read_note(
    turn: &ActiveTurn,
    input: &agent_contracts::ModelInput,
    windows: &[FileBodyWindow],
    describe_coverage: bool,
    can_read: impl FnOnce() -> bool,
) -> Option<(ModelMessage, bool, Option<ModelMessage>)> {
    let specs = &input.tool_schemas;
    let latest = &turn.turn_frame.steps[latest_batch(turn)?.0..];
    for step in latest.iter().rev() {
        if let TurnFrameStep::ToolResult { output, .. } = step
            && output.tool_name == "fs.read"
            && output.ok
            && output.native_execution_facts().is_some()
            && let Some(status) = output.metadata.get("keep_lines_status")
        {
            if status["pending_batch"] == true {
                return Some((
                    note(
                        "read_selection",
                        json!({"applied":false,"view_unchanged":true,"reason":"Batch selection incomplete"}),
                    )?,
                    false,
                    None,
                ));
            }
            if describe_coverage
                && status["applied"] == true
                && output.metadata["read_range_view"] == true
                && let Ok(selection) =
                    serde_json::from_value::<ReadView>(output.metadata["read_view"].clone())
            {
                let mut receipt = status.clone();
                let selected = &selection.focus;
                let shown = selected
                    .iter()
                    .filter(|w| ranges::current(&turn.execution, w) && visible(windows, w))
                    .count();
                if status["selection"] == "quoted_mentions" {
                    let compact = selected
                        .iter()
                        .map(|w| json!([w.path, w.start_line, w.end_line]))
                        .collect::<Vec<_>>();
                    if json!(compact).to_string().len() <= 300 {
                        receipt["selected_lines"] = json!(compact);
                    }
                }
                receipt["visible_now"] = json!(shown);
                receipt["unconfirmed_or_outside"] = json!(selected.len() - shown);
                if selected.len() > shown {
                    receipt["optional"] = json!(
                        "Some selected lines are missing or stale. Recheck decisive gaps or report them."
                    );
                } else if !selected.is_empty() {
                    receipt["optional"] = json!(
                        "Check for omitted conditions. Replace or clear the selection if it no longer fits the task."
                    );
                }
                if let Some(w) = super::extra::selected(turn)
                    && status.get("separate_window").is_some()
                {
                    receipt["separate_visible"] =
                        json!(ranges::current(&turn.execution, &w) && visible(windows, &w));
                    if super::extra::recent_gap(turn, windows) {
                        receipt["new_read_outside"] = json!(true);
                        receipt["optional"] = json!(
                            "The newest read is not fully visible. Check decisive lines or report the gap before relying on earlier evidence."
                        );
                    }
                }
                if status["selection"] == "quoted_mentions"
                    && selected.len() == shown
                    && can_read()
                    && let Some(gap) = turn.quoted_gap(input, windows, selected)
                {
                    let mut wider = receipt.clone();
                    wider["optional"] = json!(if gap.get("separate").is_some() {
                        "A call recurs outside the lines. If another read is needed, add the separate interval to keep both. Check what the omitted lines might change."
                    } else if gap.get("on_next_read").is_some() {
                        "A call name recurs outside the lines. Check whether it changes the answer. If another read is needed, you can widen then."
                    } else {
                        "A call name recurs beyond the lines. Wider ranges exceed the limits. Check the full page now or select decisive lines."
                    });
                    wider["possible_gap"] = gap;
                    if wider.to_string().len() > 768 {
                        wider["possible_gap"]
                            .as_object_mut()?
                            .remove("previous_parent_input");
                    }
                    if wider.get("planned_view").is_some() && wider.to_string().len() > 768 {
                        wider.as_object_mut()?.remove("selected_lines");
                    }
                    if wider.get("planned_view").is_some() {
                        // Spend the available space on the actual decision.
                        // The original range and version remain in the native receipt.
                        wider.as_object_mut()?.remove("scope");
                        wider["optional"] =
                            json!("Check the repeated call before saving. No lines saved yet.");
                    }
                    // Price a shorter warning too. A useful comparison
                    // should never crowd out the actual coverage count.
                    let fallback = note(
                        "read_selection",
                        if let Some(name) = status.get("planned_view") {
                            json!({"applied":true,"planned_view":name,"visible_now":shown,
                             "selected_files":selected.len(),"unconfirmed_or_outside":0,
                             "call_name_outside":true,"optional":"Check the repeated call. Unsaved."})
                        } else {
                            json!({
                                "applied":true,"selected_files":selected.len(),"visible_now":shown,
                                "unconfirmed_or_outside":0,"call_name_outside":true,
                                "optional":"Check the repeated call before relying on these lines."
                            })
                        },
                    );
                    if let Some(message) = note("read_selection", wider) {
                        return Some((message, false, fallback));
                    }
                    receipt["optional"] =
                        json!("Check a call name that also occurs beyond the selection.");
                    if let Some(message) = note("read_selection", receipt.clone()) {
                        return Some((message, false, fallback));
                    }
                }
                let compact=receipt.get("planned_view").and_then(|name|{
                    let mut short=json!({"applied":true,"planned_view":name,"visible_now":shown,
                        "selected_files":selected.len(),"unconfirmed_or_outside":selected.len()-shown});
                    for k in ["separate_visible","new_read_outside"]{
                        if let Some(v)=receipt.get(k){ short[k]=v.clone();}
                    }
                    note("read_selection",short)
                });
                if let Some(message) = note("read_selection", receipt) {
                    return Some((message, false, compact));
                }
                if let Some(s) = compact {
                    return Some((s, false, None));
                }
            }
            return Some((note("read_selection", status.clone())?, false, None));
        }
    }
    if turn.view_usage.pressure.hints >= 2 || !exposed(specs) || last_selection(turn).is_some() {
        return None;
    }
    let (back, out) = competing(turn, Some(windows))?;
    let row = |w: FileBodyWindow| json!({"path":w.path,"lines":[w.start_line,w.end_line]});
    let data = json!({"returned":row(back),"no_longer_fully_covered":row(out),
        "option":"To compare files without repeating whole reads, choose short ranges together with fs.read.keep_lines. Omit to skip."});
    Some((note("read_pressure", data)?, true, None))
}

/// Preflight the very same argument shape and source lookup as a path-qualified
/// keep_lines. Nothing is selected here and the next call must still rebind.
pub(in crate::actor) fn selection_size(turn: &ActiveTurn, items: &[Value]) -> Option<usize> {
    let steps = &turn.turn_frame.steps;
    let ranges = items
        .iter()
        .map(line_range)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let view = ranges::bind(steps, &turn.execution, ranges, None).ok()?;
    view.focus.iter().try_fold(0usize, |n, w| {
        let range = ranges::LineRange {
            path: w.path.clone(),
            start_line: w.start_line?,
            end_line: w.end_line?,
        };
        let (out, source) = ranges::source_page(steps, &turn.execution, &range, None).ok()?;
        n.checked_add(ranges::excerpt(out, &source, w)?.len())
    })
}
pub(super) fn line_range(value: &Value) -> Result<ranges::LineRange, &'static str> {
    let bad = "Use path:first-last or path:line with positive absolute line numbers";
    let (path, lines) = value.as_str().and_then(|s| s.rsplit_once(':')).ok_or(bad)?;
    let (start, end) = lines.split_once('-').unwrap_or((lines, lines));
    let parse = |n: &str| {
        if !n.bytes().all(|c| c.is_ascii_digit()) {
            return Err(bad);
        }
        n.parse::<u32>().map_err(|_| bad)
    };
    Ok(ranges::LineRange {
        path: path.to_owned(),
        start_line: parse(start)?,
        end_line: parse(end)?,
    })
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum Mark {
    Replace,
    Quoted,
    Plan,
    Extend,
    Revise,
}

fn local_mark(call: &agent_contracts::ToolCall) -> Option<(&str, Mark)> {
    let (one, mode) = match call.arguments.get(KEY)?.as_array()?.as_slice() {
        [one] if one == "quoted" => (one, Mark::Quoted),
        [mode, name] if mode == "plan" => (name, Mark::Plan),
        [one] => (one, Mark::Replace),
        [mode, one] if mode == "extend" => (one, Mark::Extend),
        [mode, one] if mode == "revise" => (one, Mark::Revise),
        _ => return None,
    };
    let s = one.as_str()?;
    (!s.contains(':')).then_some((s, mode))
}

fn own_range(mark: &str, w: &FileBodyWindow) -> Result<ranges::LineRange, &'static str> {
    if mark == "this" {
        return Ok(ranges::LineRange {
            path: w.path.clone(),
            start_line: w.start_line.ok_or("Missing start line")?,
            end_line: w.end_line.ok_or("Missing end line")?,
        });
    }
    line_range(&Value::String(format!("{}:{mark}", w.path)))
}

/// Extension is explicit. Carry only a selection from this directive whose
/// lines were visible in the parent request that asked for the extension.
/// Resolve the ranges again from the original observations below, so both
/// retained and new lines count against the same display limits.
fn prior_selection(
    turn: &ActiveTurn,
    batch: usize,
) -> Result<Vec<ranges::LineRange>, &'static str> {
    let unavailable = "Extend and revise need a visible, current selection on this directive";
    let (at, selected) = ranges::active(turn).ok_or(unavailable)?;
    let pressure = &turn.view_usage.pressure;
    if turn.view_usage.selection_revision != Some(turn.execution.directive_revision)
        || at >= batch
        || pressure.consumed_steps() != batch
    {
        return Err(unavailable);
    }
    let mut prior = Vec::new();
    for w in selected {
        if !w.complete || !ranges::current(&turn.execution, &w) || !visible(pressure.previous(), &w)
        {
            return Err(unavailable);
        }
        prior.push(ranges::LineRange {
            path: w.path,
            start_line: w.start_line.ok_or(unavailable)?,
            end_line: w.end_line.ok_or(unavailable)?,
        });
    }
    Ok(prior)
}

/// Each member may select only its own native result. Earlier members have
/// already passed the operation-identity check and carry a pending receipt.
/// Install a single view on the final success, keeping the previous view if
/// any sibling is incomplete, refused, outside its own page or over budget.
fn joint(
    turn: &ActiveTurn,
    batch: usize,
    calls: &[agent_contracts::ToolCall],
    output: &ToolOutput,
    current: FileBodyWindow,
    mode: Mark,
) -> Result<Option<ReadView>, &'static str> {
    let invalid = "Mark each read's own page in one read-only batch, one interval per file";
    if calls.len() > LIMIT
        || calls.iter().enumerate().any(|(i, c)| {
            c.id.is_empty()
                || c.name != "fs.read"
                || local_mark(c).is_none_or(|(_, op)| op != mode)
                || calls[..i]
                    .iter()
                    .any(|other| other.id == c.id || other.arguments["path"] == c.arguments["path"])
        })
    {
        return Err(invalid);
    }
    let prior = &turn.turn_frame.steps[batch + 1..];
    if prior.len() >= calls.len() {
        return Err(invalid);
    }
    let mut pages = Vec::with_capacity(calls.len());
    for step in prior {
        let TurnFrameStep::ToolResult {
            output: old,
            disposition: agent_contracts::ToolResultDisposition::PersistObservation,
            ..
        } = step
        else {
            return Err(invalid);
        };
        if old.metadata["keep_lines_status"]["pending_batch"] != true {
            return Err(invalid);
        }
        let w = accepted_window(step).ok_or(invalid)?;
        if !ranges::current(&turn.execution, &w) {
            return Err("Sibling version is no longer current");
        }
        pages.push((old, w));
    }
    pages.push((output, current));
    if matches!(mode, Mark::Quoted | Mark::Plan) {
        if mode == Mark::Plan {
            let name = local_mark(&calls[0]).ok_or(invalid)?.0;
            if agent_contracts::validate_note_id(name).is_err()
                || calls
                    .iter()
                    .any(|c| local_mark(c).is_none_or(|(s, _)| s != name))
            {
                return Err("Use the same valid future view name on every initial read");
            }
        }
        if !(2..=4).contains(&calls.len())
            || turn
                .project_recall
                .directive_start(turn.execution.directive_revision)
                != Some(batch)
            || pages.iter().any(|(p, w)| {
                !p.ok
                    || p.artifact_ref.is_some()
                    || !w.complete
                    || !w.covers_file
                    || !calls
                        .iter()
                        .any(|c| c.id == p.call_id && c.arguments["path"] == w.path)
            })
        {
            return Err("Use quoted only on all initial full reads on this directive");
        }
        if pages.len() < calls.len() {
            return Ok(None);
        }
        let requested = turn
            .quoted_batch_ranges(&pages,mode==Mark::Plan)
            .ok_or(if mode==Mark::Plan {"Plan needs all quoted names, each original at least 2048 bytes and its mentions within nine lines"} else {"Each original needs a mention and all quoted identifiers must appear"})?
            .into_iter()
            .map(|(path, start_line, end_line)| ranges::LineRange {
                path,
                start_line,
                end_line,
            })
            .collect();
        return ranges::bind_resolved(requested, |r| {
            pages
                .iter()
                .find(|(_, w)| w.path == r.path)
                .map(|(p, w)| (*p, w.clone()))
                .ok_or(invalid)
        })
        .map(Some);
    }
    let mut wanted = if mode != Mark::Replace {
        prior_selection(turn, batch)?
    } else {
        Vec::new()
    };
    let carried = wanted.len();
    if mode != Mark::Revise && carried + calls.len() > LIMIT {
        return Err("Select at most eight files including the earlier lines");
    }
    let mut bound = 0;
    for call in calls {
        let mut hits = pages.iter().filter(|(page, _)| page.call_id == call.id);
        let Some((_, w)) = hits.next() else {
            continue;
        };
        if hits.next().is_some() {
            return Err(invalid);
        }
        let range = own_range(local_mark(call).ok_or(invalid)?.0, w)?;
        if mode == Mark::Revise {
            // Preserve order and rebind the replacement to this new read.
            // An earlier, wider page is not proof of this call's bounds.
            let slot = wanted
                .iter_mut()
                .find(|r| r.path == range.path)
                .ok_or("Use revise only for paths already selected")?;
            *slot = range;
        } else {
            wanted.push(range);
        }
        bound += 1;
    }
    if bound != pages.len() {
        return Err(invalid);
    }
    let view = ranges::bind_resolved(wanted, |r| {
        if let Some((o, w)) = pages.iter().find(|(_, w)| w.path == r.path) {
            return Ok((*o, w.clone()));
        }
        ranges::source_page(&turn.turn_frame.steps[..batch], &turn.execution, r, None)
    })?;
    Ok((pages.len() == calls.len()).then_some(view))
}

fn bind(
    turn: &ActiveTurn,
    output: &ToolOutput,
    id: &ToolOperationIdentity,
    batch: usize,
    calls: &[agent_contracts::ToolCall],
    services: &crate::RuntimeServices,
    checkpointed: bool,
) -> Result<Option<super::extra::Bound>, &'static str> {
    let steps = &turn.turn_frame.steps;
    let mut matching = calls.iter().filter(|call| call.id == id.call_id);
    let call = matching.next().ok_or("Missing read call")?;
    if matching.next().is_some()
        || call.name != "fs.read"
        || ArgumentDigest::from_json(&call.arguments) != id.argument_digest
        || !turn
            .tool_surface
            .as_ref()
            .is_some_and(|s| exposed(&s.specs))
    {
        return Err("Read selection unavailable for this call");
    }
    if services.adaptive_guides()
        && let Some((_, mode)) = local_mark(call)
    {
        if mode != Mark::Replace && !services.deliberate_guides() {
            return Err("Extending or revising a selection is unavailable");
        }
        if mode == Mark::Plan && (!checkpointed || !services.view_evidence()) {
            return Err("Named evidence planning is unavailable");
        }
        if matches!(mode, Mark::Quoted | Mark::Plan)
            && (!services.context_choices
                || services.effort_profile().is_none()
                || !turn.has_quoted_names())
        {
            return Err("Quoted line selection is unavailable");
        }
        let facts = output
            .native_execution_facts()
            .ok_or("Missing read facts")?;
        let w = exact_read_window(output, &facts).ok_or("A complete read page is required")?;
        return joint(turn, batch, calls, output, w, mode).map(|v| v.map(Into::into));
    }
    if calls.iter().any(|c| {
        c.id != call.id
            && ((c.name == "fs.read" && c.arguments.get(KEY).is_some())
                || (c.name == CONTEXT_MANAGE && c.arguments["op"] == "view"))
    }) {
        return Err("Use one view selection per batch");
    }
    let items = call.arguments[KEY]
        .as_array()
        .filter(|v| v.len() <= LIMIT)
        .ok_or("Use a list of up to eight ranges")?;
    let facts = output
        .native_execution_facts()
        .ok_or("Missing read facts")?;
    let w = exact_read_window(output, &facts).ok_or("A complete read page is required")?;
    if let [mode, item] = items.as_slice()
        && mode == "also"
    {
        return super::extra::bind(turn, batch, calls, item, &w, services).map(Some);
    }
    let wanted = items
        .iter()
        .map(line_range)
        .collect::<Result<Vec<_>, _>>()?;
    ranges::bind(&steps[..batch], &turn.execution, wanted, Some((output, &w)))
        .map(|v| Some(v.into()))
}

impl RuntimeActor {
    pub(in crate::actor) fn accept_read_lines(
        &mut self,
        output: &mut ToolOutput,
        identity: Option<&ToolOperationIdentity>,
    ) {
        let Some(id) = identity else { return };
        if tools::require_admitted_tool_result("fs.read", output, Some(id)).is_err()
            || id.task_id.is_none()
            || id.task_id != self.state.task_id
            || id.run_id != self.core.run_id()
            || id.generation != self.state.generation
        {
            return;
        }
        let checkpointed = self.checkpoint_store().is_some();
        let Some(turn) = self.state.turn.as_mut() else {
            return;
        };
        if id.turn_id != turn.turn_id {
            return;
        }
        let Some((batch, calls)) = latest_batch(turn) else {
            return;
        };
        if !calls
            .iter()
            .any(|c| c.id == id.call_id && c.arguments.get(KEY).is_some())
        {
            return;
        }
        match bind(turn, output, id, batch, calls, &self.services, checkpointed) {
            Ok(None) => {
                output.metadata["keep_lines_status"] =
                    json!({"applied":false,"pending_batch":true});
            }
            Ok(Some(super::extra::Bound { view, extra })) => {
                let mode = calls.first().and_then(local_mark).map(|(_, mode)| mode);
                let marked = calls.len();
                let pending = if mode == Some(Mark::Plan) {
                    calls
                        .first()
                        .and_then(local_mark)
                        .map(|(name, _)| super::plan::Pending::new(name))
                } else if (extra.is_some() || mode == Some(Mark::Revise))
                    && turn.view_usage.selection_revision == Some(turn.execution.directive_revision)
                {
                    turn.view_usage.pending_plan.take()
                } else {
                    None
                };
                let carried = view.focus.len().saturating_sub(marked);
                turn.view_usage
                    .reset_selection(turn.execution.directive_revision);
                output.metadata["read_range_view"] = json!(true);
                output.metadata["read_view"] = json!(view);
                output.metadata["keep_lines_status"] = json!({"applied":true,"selected_files":view.focus.len(),"scope":"this turn, subject to version and space"});
                if let Some(window) = extra {
                    output.metadata["keep_lines_status"]["separate_window"] = json!(window);
                }
                if let Some(pending) = pending {
                    output.metadata["keep_lines_status"]["planned_view"] = json!(pending.name);
                    turn.view_usage.pending_plan = Some(pending);
                }
                if matches!(mode, Some(Mark::Quoted | Mark::Plan)) {
                    output.metadata["keep_lines_status"]["selection"] = json!("quoted_mentions");
                }
                if matches!(mode, Some(Mark::Extend | Mark::Revise)) {
                    output.metadata["keep_lines_status"]["carried_files"] = json!(carried);
                    if mode == Some(Mark::Revise) {
                        output.metadata["keep_lines_status"]["revised_files"] = json!(marked);
                    }
                }
            }
            Err(reason) => {
                output.metadata["keep_lines_status"] =
                    json!({"applied":false,"view_unchanged":true,"reason":reason});
            }
        }
    }
}
