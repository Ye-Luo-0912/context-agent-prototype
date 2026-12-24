//! Parent-owned open questions. The pointer is always the current head of a
//! durably bound task note. No private plan is sent to a research child.
use super::*;
use agent_contracts::{FileBodyWindow, ModelMessage, TaskNotePlan, ToolSpec};
use serde_json::{Value, json};

pub(in crate::actor) fn offered(spec: &ToolSpec) -> bool {
    spec.name == "task.notes"
        && spec.input_schema["properties"]["op"]["enum"]
            .as_array()
            .is_some_and(|ops| ops.iter().any(|op| op == "plan"))
        && spec.input_schema["properties"].get("plan").is_some()
}

pub(in crate::actor) fn guide_offered(spec: &ToolSpec) -> bool {
    offered(spec)
        && spec.input_schema["properties"]["plan"]["properties"]["kind"]["enum"]
            .as_array()
            .is_some_and(|kinds| kinds.iter().any(|k| k == "guide"))
}

pub(in crate::actor) fn transfer_schema() -> Value {
    let mut plan = schema();
    let fields = &mut plan["properties"];
    fields["kind"]["enum"] = json!(["inquiry", "rule", "guide"]);
    fields["ranges"] = json!({
        "type":"array", "minItems":1, "maxItems":4,
        "items":{"type":"object","additionalProperties":false,
            "required":["path","start_line","end_line"],
            "properties":{"path":{"type":"string","minLength":1,"maxLength":agent_contracts::MAX_RESOURCE_PATH_CHARS},
                "start_line":{"type":"integer","minimum":1},"end_line":{"type":"integer","minimum":1}}},
        "description":"For guide, mark 1-8 lines per visible whole file, once per path. Paths supply evidence_paths."
    });
    plan
}

pub(in crate::actor) fn schema() -> Value {
    let line = json!({"type":"string","maxLength":128,"minLength":1});
    json!({
        "type":"object","additionalProperties":false,"required":["kind"],
        "description":"For op=plan, give id, expected_revision, text and evidence_paths from complete reads. inquiry: text is the question, add why, next_check, stop_when. rule: give applies_when, units, integer steps and examples. Optional. No automatic publication.",
        "properties":{
            "kind":{"type":"string","enum":["inquiry","rule"]},
            "why":line,"next_check":line,"stop_when":line,"applies_when":line,
            "input_unit":{"type":"string","maxLength":32},"output_unit":{"type":"string","maxLength":32},
            "if_true":{"type":"integer","description":"Optional early return for a true flag."},
            "steps":{"type":"array","minItems":1,"maxItems":8,"items":{"type":"object","properties":{"op":{"type":"string","enum":["add","sub","mul","min","max","floor_div","ceil_div"]},"by":{"type":"integer"}},"required":["op","by"],"additionalProperties":false},
                "description":"Apply operations in order, starting with the input. Divisors must be positive."},
            "examples":{"type":"array","minItems":2,"maxItems":6,"items":{"type":"object","properties":{"input":{"type":"integer"},"flag":{"type":"boolean"},"expected":{"type":"integer"}},"required":["input","flag","expected"],"additionalProperties":false},
                "description":"Test two distinct false inputs and any true exit. For each division include a boundary where opposite rounding changes the final result."}
        }
    })
}

pub(in crate::actor) fn active(turn: &ActiveTurn, task: TaskId) -> Option<&TaskNote> {
    let notes = &turn.execution.task_notes;
    let mut candidates = notes.entries.iter().rev().filter(|note| {
        note.task_id == task
            && note.directive_revision == turn.execution.directive_revision
            && matches!(
                note.basis.as_ref().and_then(|b| b.plan.as_deref()),
                Some(TaskNotePlan::Inquiry { .. })
            )
            && !matches!(
                notes.attention(note),
                TaskNoteAttention::Background | TaskNoteAttention::Watch
            )
    });
    let first = candidates.next()?;
    // A specific choice outranks recency. Ambiguous active inquiries stay in
    // the ordinary list instead of silently picking one to pass to a child.
    let mut focused = std::iter::once(first)
        .chain(candidates.clone())
        .filter(|n| notes.attention(n) == TaskNoteAttention::Focus);
    if let Some(chosen) = focused.next() {
        return focused.next().is_none().then_some(chosen);
    }
    candidates.next().is_none().then_some(first)
}

impl RuntimeActor {
    pub(in crate::actor) fn inquiry_progress(
        &self,
        visible: &[FileBodyWindow],
        handoff: bool,
        findings: bool,
        can_delegate: bool,
    ) -> Option<(ModelMessage, agent_contracts::NoteReplyDependency)> {
        if !self.services.inquiry() {
            return None;
        }
        let task = self.state.task_id?;
        let turn = self.state.turn.as_ref()?;
        let note = active(turn, task)?;
        let basis = note.basis.as_ref()?;
        let directive = &self
            .state
            .tasks
            .get(task)?
            .current_directive
            .as_ref()?
            .input;
        if basis.directive_id? != directive.input_id?
            || basis.directive_digest?
                != directive.digest.as_deref()?.parse::<ContentDigest>().ok()?
        {
            return None;
        }
        let TaskNotePlan::Inquiry {
            why,
            next_check,
            stop_when,
        } = basis.plan.as_deref()?
        else {
            return None;
        };
        let notes = &turn.execution.task_notes;
        let (validity, _) = notes.revision_assessment(note, turn.execution.directive_revision);
        let dependency = notes.checked_reply_dependency(note);
        let mut rows = Vec::new();
        for source in &note.evidence {
            let w = source.observed_body.as_ref()?;
            let status = match dependency.files.iter().find(|item| item.path == w.path) {
                Some(item) if item.revision == w.revision => "same_version",
                Some(_) => "changed",
                None if dependency.absent_paths.contains(&w.path) => "missing",
                None => "unconfirmed",
            };
            let parent = status == "same_version"
                && visible
                    .iter()
                    .any(|page| crate::execution::body_cache::covers_read_window(page, w));
            let child = handoff
                .then(|| turn.research.inquiry_coverage(&note.text, w))
                .flatten();
            rows.push(json!([w.path, status, parent, child]));
        }
        let mut data = json!({"id":note.id,"revision":note.revision,"question":note.text,
            "source_validity":validity,"columns":["path","source","parent_page_in_request","child_read"],
            "sources":rows,"guidance":"Advisory only. Recheck gaps. Reading does not settle the question. Replace by revision when resolved or set attention to background to park."});
        if let Some(decisions) = turn.research.inquiry_decisions(&note.text) {
            let received = if findings {
                "analysis_and_coverage"
            } else if handoff {
                "coverage_only"
            } else {
                "none"
            };
            data["research"] = json!({"received":received,"decisions_this_turn":decisions});
        } else if can_delegate && validity == agent_contracts::TaskNoteValidity::SourcesUnchanged {
            data["optional"] = json!(
                "To compare an independent read, use research.request alone with this exact question and allowed paths. Share no private reasoning."
            );
        }
        if validity == agent_contracts::TaskNoteValidity::SourcesUnchanged {
            data["why"] = json!(why);
            data["next_check"] = json!(next_check);
            data["stop_when"] = json!(stop_when);
        } else {
            data["prior_plan_withheld"] = json!(true);
        }
        let text = data.to_string();
        if text.len() > 1792 {
            return None;
        }
        let mut message = ModelMessage::user(text);
        message.name = Some("open_inquiry".into());
        Some((message, dependency))
    }
}
#[cfg(test)]
#[test]
fn plan_uses_a_compilable_bounded_schema() {
    agent_contracts::schema_profile::SchemaProfile::compile(&schema()).unwrap();
}
