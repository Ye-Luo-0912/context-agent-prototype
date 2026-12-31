//! Keep a verified excerpt of an optional, previously exposed document.
//! Selection is advisory. It never authenticates a file or grants read access.
use super::{ActiveTurn, read_view};
use crate::execution::{
    Investigation,
    body_cache::compact_whole_read,
    read_views::{Citation, MAX_EXCERPT_LINES},
};
use crate::prompt::ProtocolBodyRow;
use agent_contracts::{
    ArgumentDigest, ContentDigest, FileBodyWindow, ResourceFreshness, ToolOutput, TurnFrameStep,
};
use serde_json::{Value, json};
use std::collections::HashSet;
mod question;

#[derive(Default)]
pub(super) struct ViewUsage {
    pub(super) pressure: read_view::Pressure,
    pub(super) pending_plan: Option<read_view::Pending>,
    pub(super) background: read_view::BackgroundReads,
    pub(super) reopened: Option<Box<read_view::Reopened>>,
    /// Only an explicit choice on this directive can be extended.
    pub(super) selection_revision: Option<u64>,
    // This is a list of full windows in one admitted request, not cached bodies.
    shown: Vec<FileBodyWindow>,
    pub(super) acknowledged: bool,
    used: bool,
    changes: Vec<Change>,
    // Computed once after the version check, not per packing attempt.
    question: Option<question::Match>,
}

impl ViewUsage {
    pub(super) fn reset_selection(&mut self, revision: u64) {
        *self = Self {
            selection_revision: Some(revision),
            pressure: std::mem::take(&mut self.pressure),
            ..Self::default()
        };
    }
}

// Transient proof for a particular native read. No new whole-file exposure,
// no workspace write and no modification of the saved view's original stamp.
struct Change {
    previous: String,
    window: FileBodyWindow,
    call: String,
    text: ContentDigest,
}

pub(super) fn prior_for_update<'a>(
    turn: &'a ActiveTurn,
    now: &FileBodyWindow,
) -> Option<&'a FileBodyWindow> {
    if now.covers_file || !now.complete || !current(turn, now) {
        return None;
    }
    let view = selection(turn, true)?;
    view.citations.iter().find_map(|c| {
        let old = view.view.focus.get(c.slot)?;
        (old.path == now.path
            && old.revision != now.revision
            && old.covers_file
            && now.start_line? <= c.first
            && now.end_line? >= c.last)
            .then_some(old)
    })
}

// Reuse exact byte boundaries including CRLF and the last newline. A
// different line count, an omitted line or any edit outside the new read
// must fail the digest check, even if the requested line numbers match.
fn reconstructs(body: &str, now: &FileBodyWindow, rendered: &str) -> Option<()> {
    let (first, last) = (now.start_line?, now.end_line?);
    if first == 0 || last < first || last as usize > body.lines().count() {
        return None;
    }
    let (header, numbered) = rendered.split_once('\n')?;
    if !header.starts_with("file=") {
        return None;
    }
    let mut updates = numbered.split_terminator('\n');
    let mut bytes = String::with_capacity(body.len());
    for (i, old) in body.split_inclusive('\n').enumerate() {
        let n = i as u32 + 1;
        if !(first..=last).contains(&n) {
            bytes.push_str(old);
            continue;
        }
        let (label, line) = updates.next()?.split_once(" | ")?;
        if label.trim().parse::<u32>().ok()? != n {
            return None;
        }
        bytes.push_str(line);
        if old.ends_with("\r\n") {
            bytes.push_str("\r\n")
        } else if old.ends_with('\n') {
            bytes.push('\n')
        }
    }
    // The native renderer may append one continuation footer after
    // the last numbered line. It never contributes bytes to the file.
    if let Some(tail) = updates.next() {
        let metadata: Value =
            serde_json::from_str(tail.strip_prefix("[coverage] continuation=")?).ok()?;
        if metadata["suggestion_only"] != true {
            return None;
        }
    }
    (updates.next().is_none()
        && ContentDigest::sha256_bytes(bytes.as_bytes()).to_string() == *now.revision.as_ref()?)
    .then_some(())
}

pub(super) fn compare_read(
    turn: &mut ActiveTurn,
    old: &FileBodyWindow,
    body: &str,
    now: &FileBodyWindow,
    output: &ToolOutput,
) {
    if output.call_id.is_empty()
        || output.native_execution_facts().is_none()
        || prior_for_update(turn, now) != Some(old)
    {
        return;
    }
    let Some(raw) = original(old, body) else {
        return;
    };
    if reconstructs(&raw, now, &output.model_content).is_none() {
        return;
    }
    let Some(previous) = old.revision.clone() else {
        return;
    };
    let changes = &mut turn.view_usage.changes;
    changes.retain(|c| c.window.path != now.path);
    if changes.len() < crate::execution::read_views::MAX_PATHS {
        changes.push(Change {
            previous,
            window: now.clone(),
            call: output.call_id.clone(),
            text: ContentDigest::sha256_bytes(output.model_content.as_bytes()),
        });
    }
}

pub(super) fn visible_update<'a>(
    turn: &'a ActiveTurn,
    previous: &FileBodyWindow,
    frame: &agent_contracts::TurnFrame,
    visible: &[FileBodyWindow],
) -> Option<&'a FileBodyWindow> {
    let proof = turn.view_usage.changes.iter().find(|p| {
        p.window.path == previous.path
            && previous.revision.as_ref() == Some(&p.previous)
            && current(turn, &p.window)
            && visible.contains(&p.window)
    })?;
    let mut outputs = frame.steps.iter().filter_map(|step| match step {
        TurnFrameStep::ToolResult {
            output,
            facts: Some(facts),
            ..
        } if output.call_id == proof.call => Some((output, facts)),
        _ => None,
    });
    let (output, facts) = outputs.next()?;
    (outputs.next().is_none()
        && super::evidence_review::admitted_file_window(output, facts).as_ref()
            == Some(&proof.window)
        && ContentDigest::sha256_bytes(output.model_content.as_bytes()) == proof.text)
        .then_some(&proof.window)
}

pub(super) fn selection(turn: &ActiveTurn, enabled: bool) -> Option<&Investigation> {
    if !enabled || read_view::last_selection(turn).is_some() {
        return read_view::active(turn);
    }
    // A unique explicit mention can retrieve old citations in a later
    // directive. An anonymous selection, including reset, always wins.
    let mut named = read_view::selections(turn).iter().filter(|v| {
        (!v.citations.is_empty() || !v.planned.is_empty())
            && crate::execution::task_notes::mentions_note_id(
                &turn.turn_frame.user_message,
                &v.name,
            )
    });
    let first = named.next()?;
    named.next().is_none().then_some(first)
}

pub(super) fn dispatched(turn: &mut ActiveTurn, visible: &[FileBodyWindow]) {
    turn.view_usage.acknowledged = false;
    turn.view_usage.shown = read_view::active(turn)
        .map(|v| {
            v.view
                .focus
                .iter()
                .filter(|w| {
                    w.covers_file && visible.contains(w) && turn.investigation_only.contains(w)
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();
}

fn original<'a>(w: &FileBodyWindow, body: &'a str) -> Option<std::borrow::Cow<'a, str>> {
    if !w.covers_file || !w.complete || w.start_line != Some(1) || body.len() < 2048 {
        return None;
    }
    let raw = if ContentDigest::sha256_bytes(body.as_bytes()).to_string() == *w.revision.as_ref()? {
        std::borrow::Cow::Borrowed(body)
    } else {
        std::borrow::Cow::Owned(compact_whole_read(w, body)?)
    };
    (raw.len() >= 2048 && raw.lines().count() == w.end_line? as usize).then_some(raw)
}

fn identifiers(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric() && !matches!(c, '-' | '_'))
        .map(|s| s.trim_matches(['-', '_']))
        .filter(|s| {
            (5..=96).contains(&s.len())
                && s.bytes().any(|c| c.is_ascii_digit())
                && s.chars().any(char::is_alphabetic)
        })
}

// No semantic summarization: a reference token or verbatim line connects
// the submitted text to the source. Wide, scattered matches stay expanded.
fn cited(slot: usize, body: &str, text: &str, ids: &HashSet<&str>) -> Option<Citation> {
    let mut first = None;
    let mut last = 0;
    let mut count = 0;
    for (i, line) in body.lines().enumerate() {
        count = i as u32 + 1;
        let line = line.trim();
        if identifiers(line).any(|id| ids.contains(id))
            || line.chars().count() >= 12 && line.len() <= 384 && text.contains(line)
        {
            first.get_or_insert(count);
            last = count;
        }
    }
    let first = first?.saturating_sub(1).max(1);
    let last = (last + 1).min(count);
    (last - first < MAX_EXCERPT_LINES && last - first + 1 < count).then_some(Citation {
        slot,
        first,
        last,
    })
}

fn slice(body: &str, c: Citation) -> Option<&str> {
    if c.first == 0 || c.last < c.first || c.last - c.first >= MAX_EXCERPT_LINES {
        return None;
    }
    let mut lines = body.split_inclusive('\n');
    let mut offset = 0;
    for _ in 1..c.first {
        offset += lines.next()?.len();
    }
    let mut end = offset;
    for _ in c.first..=c.last {
        end += lines.next()?.len();
    }
    let excerpt = &body[offset..end];
    (!excerpt.trim().is_empty() && excerpt.len() <= 1536 && 2 * excerpt.len() < body.len())
        .then_some(excerpt)
}

/// Check the exact same size, line and byte constraints at save and
/// restore. A plan never creates a citation from a model assertion.
pub(super) fn can_plan(w: &FileBodyWindow, body: &str, plan: Citation) -> bool {
    original(w, body).is_some_and(|raw| slice(&raw, plan).is_some())
}

/// A planned pair must still be a small excerpt when read together.
pub(super) fn can_plan_together(
    w: &FileBodyWindow,
    body: &str,
    prior: Option<Citation>,
    c: Citation,
) -> bool {
    let Some(raw) = original(w, body) else {
        return false;
    };
    let Some(next) = slice(&raw, c) else {
        return false;
    };
    prior.is_none_or(|p| slice(&raw, p).is_some_and(|a| 2 * (a.len() + next.len()) < raw.len()))
}

fn written<'a>(turn: &'a ActiveTurn, output: &ToolOutput, digest: &str) -> Option<&'a str> {
    if !turn.view_usage.acknowledged
        || turn.view_usage.shown.is_empty()
        || output.tool_name != "fs.write"
        || !output.ok
    {
        return None;
    }
    let facts = output.native_execution_facts()?;
    let [touch] = facts.resource_touches() else {
        return None;
    };
    let calls = turn.turn_frame.steps.iter().rev().find_map(|s| match s {
        TurnFrameStep::AssistantToolCalls { calls, .. } => Some(calls),
        _ => None,
    })?;
    let [call] = calls.as_slice() else {
        return None;
    };
    let text = call.arguments["content"].as_str()?;
    (facts.may_mutate_workspace() == Some(true)
        && call.id == output.call_id
        && call.name == output.tool_name
        && ArgumentDigest::from_json(&call.arguments).to_string() == digest
        && call.arguments["path"].as_str() == Some(touch.path.as_str())
        && agent_contracts::path_exactly_in_directive(&turn.turn_frame.user_message, &touch.path)
        && !turn.view_usage.shown.iter().any(|w| w.path == touch.path)
        && text.len() <= 16384
        && ContentDigest::sha256_bytes(text.as_bytes()).to_string() == *touch.revision.as_ref()?)
    .then_some(text)
}

pub(super) fn observe_write(turn: &mut ActiveTurn, output: &ToolOutput, digest: &str) {
    let Some(text) = written(turn, output, digest) else {
        return;
    };
    let Some(view) = read_view::active(turn) else {
        return;
    };
    let ids: HashSet<_> = identifiers(text).collect();
    let rows = turn.protocol_bodies.eligible_rows(&[]);
    let mut citations = Vec::new();
    for (slot, w) in view.view.focus.iter().enumerate() {
        if !turn.view_usage.shown.contains(w) || !current(turn, w) {
            continue;
        }
        let Some(row) = rows
            .iter()
            .find(|r| r.carried && r.window.as_ref() == Some(w))
        else {
            continue;
        };
        if let Some(raw) = original(w, &row.body)
            && let Some(c) = cited(slot, &raw, text, &ids)
            && slice(&raw, c).is_some()
        {
            citations.push(c);
        }
    }
    if citations.is_empty() {
        return;
    }
    let name = view.name.clone();
    let entries = turn
        .staged_investigations
        .get_or_insert_with(|| turn.execution.investigations.clone());
    if let Some(v) = entries.iter_mut().find(|v| v.name == name) {
        v.citations = citations;
        turn.view_usage.used = true;
    }
}

fn current(turn: &ActiveTurn, w: &FileBodyWindow) -> bool {
    turn.execution.fact_for(&w.path).is_some_and(|f| {
        f.freshness == ResourceFreshness::Fresh && Some(&f.digest) == w.revision.as_ref()
    })
}

fn excerpt_interval(turn: &ActiveTurn, v: &Investigation, w: &FileBodyWindow) -> Option<Citation> {
    if !turn.view_usage.used && read_view::active(turn).is_some() {
        return None;
    }
    v.citations
        .iter()
        .chain(&v.planned)
        .copied()
        .find(|c| v.view.focus.get(c.slot) == Some(w))
}

/// Only change a temporary restoration candidate. Never trim the protocol
/// cache, a current tool result or independently requested evidence.
fn project(turn: &ActiveTurn, v: &Investigation, row: &mut ProtocolBodyRow) -> bool {
    let Some(w) = row.window.as_ref() else {
        return true;
    };
    if !row.carried || !v.view.focus.contains(w) {
        return true;
    }
    if !current(turn, w) {
        return false;
    }
    if !turn.investigation_only.contains(w) {
        return true;
    }
    row.view_focus = true;
    let Some(c) = excerpt_interval(turn, v, w) else {
        return read_view::active(turn).is_some();
    };
    let Some(raw) = original(w, &row.body) else {
        return false;
    };
    let Some(body) = slice(&raw, c) else {
        return true;
    };
    row.body = body.to_owned();
    row.window = Some(FileBodyWindow {
        start_line: Some(c.first),
        end_line: Some(c.last),
        covers_file: false,
        ..w.clone()
    });
    true
}

/// Clone only a request-local row, without adding a retained body or
/// marking the gap between the two disjoint windows as covered.
fn separate_row(
    turn: &ActiveTurn,
    v: &Investigation,
    rows: &[ProtocolBodyRow],
) -> Option<ProtocolBodyRow> {
    let c = v.separate_plan()?;
    let w = v.view.focus.get(c.slot)?;
    if !current(turn, w)
        || !turn.investigation_only.contains(w)
        || !v.citations.is_empty()
        || turn.view_usage.question.is_some()
        || excerpt_interval(turn, v, w)? != *v.planned.get(c.slot)?
    {
        return None;
    }
    let row = rows
        .iter()
        .find(|r| r.carried && r.window.as_ref() == Some(w))?;
    let raw = original(w, &row.body)?;
    let primary = slice(&raw, v.planned[c.slot])?;
    let body = slice(&raw, c)?;
    if 2 * (primary.len() + body.len()) >= raw.len() {
        return None;
    }
    Some(ProtocolBodyRow {
        identity: row.identity.clone(),
        window: Some(FileBodyWindow {
            start_line: Some(c.first),
            end_line: Some(c.last),
            covers_file: false,
            ..w.clone()
        }),
        carried: true,
        view_focus: true,
        body: body.to_owned(),
    })
}

pub(super) fn prepare_question(turn: &mut ActiveTurn) {
    turn.view_usage.question = question::choose(turn);
}

pub(super) fn project_rows(turn: &ActiveTurn, v: &Investigation, rows: &mut Vec<ProtocolBodyRow>) {
    let separate = separate_row(turn, v, rows);
    let extra = turn
        .view_usage
        .question
        .as_ref()
        .and_then(|m| m.row(turn, v, rows));
    rows.retain_mut(|row| {
        if let Some((_, true)) = extra.as_ref()
            && row.carried
            && row.window.as_ref().is_some_and(|w| {
                turn.investigation_only.contains(w) && excerpt_interval(turn, v, w).is_some()
            })
        {
            return false;
        }
        project(turn, v, row)
    });
    if let Some((new, _)) = extra {
        rows.push(new);
    } else if let Some(also) = separate {
        rows.push(also);
    }
}

pub(super) fn reference(
    turn: &ActiveTurn,
    v: &Investigation,
    item: &FileBodyWindow,
    content: &str,
) -> Option<String> {
    let w = v.view.focus.iter().find(|w| {
        w.path == item.path
            && w.revision == item.revision
            && w.start_line == item.start_line
            && w.end_line == item.end_line
            && w.covers_file
    })?;
    let raw = original(w, content)?;
    if !current(turn, w) {
        return Some(json!({"prior_version":true,"body_in_this_entry":false}).to_string());
    }
    if !turn.investigation_only.contains(w) || !turn.protocol_bodies.has_carried_window(w) {
        return None;
    }
    slice(&raw, excerpt_interval(turn, v, w)?)?;
    Some(json!({"view":v.name,"body_in_this_entry":false}).to_string())
}

pub(super) fn describe(
    turn: &ActiveTurn,
    v: &Investigation,
    w: &FileBodyWindow,
    visible: &[FileBodyWindow],
    row: &mut Value,
) {
    if !current(turn, w) {
        row["source_state"] = json!(
            match turn.execution.fact_for(&w.path).map(|f| f.freshness) {
                Some(ResourceFreshness::Fresh) => "changed",
                Some(ResourceFreshness::Missing) => "missing",
                _ => "unconfirmed",
            }
        );
    } else if let Some(c) = excerpt_interval(turn, v, w)
        && visible.iter().any(|seen| {
            seen.path == w.path
                && seen.revision == w.revision
                && seen.complete
                && !seen.covers_file
                && seen.start_line == Some(c.first)
                && seen.end_line == Some(c.last)
        })
    {
        row["excerpt_lines"] = json!([c.first, c.last]);
        if !v.citations.contains(&c) {
            row["basis"] = json!("reader_plan");
        }
    }
    if let Some(c) = v.separate_plan()
        && v.view.focus.get(c.slot) == Some(w)
        && v.citations.is_empty()
        && turn.view_usage.question.is_none()
        && current(turn, w)
        && turn.investigation_only.contains(w)
        && excerpt_interval(turn, v, w).is_some()
    {
        let shown = visible.iter().any(|seen| {
            seen.complete
                && !seen.covers_file
                && seen.path == w.path
                && seen.revision == w.revision
                && seen.start_line == Some(c.first)
                && seen.end_line == Some(c.last)
        });
        if shown {
            row["separate_lines"] = json!([c.first, c.last]);
            if row.get("excerpt_lines").is_some() {
                let main = v.planned[c.slot];
                let lo = main.last.min(c.last).saturating_add(1);
                let hi = main.first.max(c.first).saturating_sub(1);
                if lo <= hi
                    && !agent_contracts::visible_body_windows_cover(
                        visible,
                        &w.path,
                        w.revision.as_deref(),
                        Some(lo),
                        Some(hi),
                    )
                {
                    row["between_not_fully_visible"] = json!([lo, hi]);
                }
            } else {
                row["main_outside_packet"] = json!(true);
            }
        } else {
            row["separate_outside_packet"] = json!(true);
        }
    }
    if let Some(selected) = &turn.view_usage.question {
        selected.describe(v, w, visible, row);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(body: &str, submitted: &str) -> Option<Citation> {
        cited(1, body, submitted, &identifiers(submitted).collect())
    }

    #[test]
    fn view_evidence_exact_reference_or_quote_keeps_context_on_both_sides() {
        let body = "intro\nprior\n记录 AB-123\nexcept emergencies\nlast";
        assert!(find(body, "AB-1234 or ab-123 or 123").is_none());
        let c = find(body, "(AB-123)").unwrap();
        assert_eq!((c.slot, c.first, c.last), (1, 2, 4));
        let body = "开头\n前一行\n该批物品只有在复核通过后才能发货\n例外\n下一行";
        let c = find(body, "结论依据「该批物品只有在复核通过后才能发货」").unwrap();
        assert_eq!((c.first, c.last), (2, 4));
        assert!(
            find(
                &format!("AB-123\n{}AB-123\n", "unrelated\n".repeat(12)),
                "AB-123"
            )
            .is_none()
        );
    }

    #[test]
    fn view_evidence_update_reconstructs_only_an_exact_whole_revision() {
        let old = "first\r\nold\r\nlast";
        let w = FileBodyWindow {
            path: "doc".into(),
            start_line: Some(2),
            end_line: Some(2),
            complete: true,
            revision: Some(
                ContentDigest::sha256_bytes("first\r\n修订\r\nlast".as_bytes()).to_string(),
            ),
            ..Default::default()
        };
        let rendered = "file=doc\n     2 | 修订";
        let footer = "\n[coverage] continuation={\"suggestion_only\":true}";
        assert!(reconstructs(old, &w, rendered).is_some());
        assert!(reconstructs(old, &w, &format!("{rendered}{footer}")).is_some());
        for bad in [
            "file=doc\n 3 | 修订",
            "file=doc\n 2 | old",
            "file=doc\n 2 | 修订\n 3 | extra",
        ] {
            assert!(reconstructs(old, &w, bad).is_none());
        }
        for bad in [
            "other\r\nold\r\nlast",
            "first\nold\nlast",
            "first\r\nold\r\nlast\r\n",
        ] {
            assert!(reconstructs(bad, &w, rendered).is_none());
        }
    }

    #[test]
    fn view_evidence_rechecks_exact_bytes_and_never_truncates_lines() {
        let body = format!(
            "{}a\r\n引用 A-999\r\nb\r\n{}",
            "context\r\n".repeat(300),
            "z\r\n".repeat(100)
        );
        let mut w = FileBodyWindow {
            path: "a".into(),
            revision: Some(ContentDigest::sha256_bytes(body.as_bytes()).to_string()),
            start_line: Some(1),
            end_line: Some(403),
            covers_file: true,
            complete: true,
        };
        let c = find(&body, "A-999").unwrap();
        assert_eq!(
            slice(&original(&w, &body).unwrap(), c),
            Some("a\r\n引用 A-999\r\nb\r\n")
        );
        assert!(original(&w, &body.replace("A-999", "A-998")).is_none());
        w.covers_file = false;
        assert!(original(&w, &body).is_none());
        assert!(slice("short", c).is_none());
        assert!(
            slice(
                &format!("{}\nx\n", "x".repeat(1800)),
                Citation {
                    slot: 0,
                    first: 1,
                    last: 1
                }
            )
            .is_none()
        );
    }
}
