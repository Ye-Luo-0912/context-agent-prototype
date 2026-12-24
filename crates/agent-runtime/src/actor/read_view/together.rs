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

fn visible(windows: &[FileBodyWindow], w: &FileBodyWindow) -> bool {
    visible_body_windows_cover(
        windows,
        &w.path,
        w.revision.as_deref(),
        w.start_line,
        w.end_line,
    )
}

fn latest_batch(turn: &ActiveTurn) -> Option<(usize, &[agent_contracts::ToolCall])> {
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
    early: bool,
    adaptive: bool,
) {
    if !early && !turn.view_usage.pressure.offered && competing(turn, None).is_none() {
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
        if adaptive {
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
    specs: &[ToolSpec],
    windows: &[FileBodyWindow],
) -> Option<(ModelMessage, bool)> {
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
                ));
            }
            return Some((note("read_selection", status.clone())?, false));
        }
    }
    if turn.view_usage.pressure.hints >= 2 || !exposed(specs) || last_selection(turn).is_some() {
        return None;
    }
    let (back, out) = competing(turn, Some(windows))?;
    let row = |w: FileBodyWindow| json!({"path":w.path,"lines":[w.start_line,w.end_line]});
    let data = json!({"returned":row(back),"no_longer_fully_covered":row(out),
        "option":"To compare files without repeating whole reads, choose short ranges together with fs.read.keep_lines. Omit to skip."});
    Some((note("read_pressure", data)?, true))
}

fn line_range(value: &Value) -> Result<ranges::LineRange, &'static str> {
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

fn local_mark(call: &agent_contracts::ToolCall) -> Option<&str> {
    let [one] = call.arguments.get(KEY)?.as_array()?.as_slice() else {
        return None;
    };
    let s = one.as_str()?;
    (!s.contains(':')).then_some(s)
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
) -> Result<Option<ReadView>, &'static str> {
    let invalid = "Mark each read's own page in one read-only batch, one interval per file";
    if calls.len() > LIMIT
        || calls.iter().enumerate().any(|(i, c)| {
            c.id.is_empty()
                || c.name != "fs.read"
                || local_mark(c).is_none()
                || calls[..i].iter().any(|other| other.id == c.id)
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
    let mut wanted = Vec::new();
    for call in calls {
        let mut hits = pages.iter().filter(|(page, _)| page.call_id == call.id);
        let Some((_, w)) = hits.next() else {
            continue;
        };
        if hits.next().is_some() {
            return Err(invalid);
        }
        wanted.push(own_range(local_mark(call).ok_or(invalid)?, w)?);
    }
    if wanted.len() != pages.len() {
        return Err(invalid);
    }
    let view = ranges::bind_resolved(wanted, |r| {
        let (o, w) = pages
            .iter()
            .find(|(_, w)| w.path == r.path)
            .ok_or(invalid)?;
        Ok((*o, w.clone()))
    })?;
    Ok((pages.len() == calls.len()).then_some(view))
}

fn bind(
    turn: &ActiveTurn,
    output: &ToolOutput,
    id: &ToolOperationIdentity,
    batch: usize,
    calls: &[agent_contracts::ToolCall],
    adaptive: bool,
) -> Result<Option<ReadView>, &'static str> {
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
    if adaptive && local_mark(call).is_some() {
        let facts = output
            .native_execution_facts()
            .ok_or("Missing read facts")?;
        let w = exact_read_window(output, &facts).ok_or("A complete read page is required")?;
        return joint(turn, batch, calls, output, w);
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
    let wanted = items
        .iter()
        .map(line_range)
        .collect::<Result<Vec<_>, _>>()?;
    let facts = output
        .native_execution_facts()
        .ok_or("Missing read facts")?;
    let w = exact_read_window(output, &facts).ok_or("A complete read page is required")?;
    ranges::bind(&steps[..batch], &turn.execution, wanted, Some((output, &w))).map(Some)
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
        match bind(
            turn,
            output,
            id,
            batch,
            calls,
            self.services.adaptive_guides(),
        ) {
            Ok(None) => {
                output.metadata["keep_lines_status"] =
                    json!({"applied":false,"pending_batch":true});
            }
            Ok(Some(view)) => {
                turn.view_usage.reset_selection();
                output.metadata["read_range_view"] = json!(true);
                output.metadata["read_view"] = json!(view);
                output.metadata["keep_lines_status"] = json!({"applied":true,"selected_files":view.focus.len(),"scope":"this turn, subject to version and space"});
            }
            Err(reason) => {
                output.metadata["keep_lines_status"] =
                    json!({"applied":false,"view_unchanged":true,"reason":reason});
            }
        }
    }
}
