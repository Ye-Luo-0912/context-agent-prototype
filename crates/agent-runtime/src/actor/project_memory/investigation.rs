//! A costly read-only investigation can justify an optional decision note.
//! Across tasks only the project index can supply a lead, never a private note.
use super::*;
use agent_contracts::{FileBodyWindow, ResourceFreshness};

const MIN_FILES: usize = 4;
const MAX_STEPS: usize = 96;

impl RuntimeActor {
    pub(in crate::actor) fn investigation_pages(&self) -> Option<Vec<FileBodyWindow>> {
        if !self.services.investigation_lessons() {
            return None;
        }
        let turn = self.state.turn.as_ref()?;
        let recall = &turn.project_recall;
        if recall.lesson_seen
            || self.services.learning()
                && (recall.directive_offer.is_some() || recall.observation_offer.is_some())
            || recall.directive_revision != Some(turn.execution.directive_revision)
            || self.handoff_decisions_used(turn) >= self.decision_round_limit()
            || self.services.tools().inspect_tool("task.notes").is_none()
        {
            return None;
        }
        let steps = turn.turn_frame.steps.get(recall.lesson_start..)?;
        if steps.len() > MAX_STEPS
            || !matches!(steps.last(),Some(TurnFrameStep::ToolResult{output,..}) if output.tool_name=="fs.read" && output.ok)
        {
            return None;
        }
        let mut batches = 0;
        let mut paths = std::collections::HashSet::new();
        let mut pages = Vec::new();
        for step in steps.iter().rev() {
            match step {
                TurnFrameStep::AssistantToolCalls { calls, .. } => {
                    if calls.iter().any(|c| {
                        !matches!(
                            c.name.as_str(),
                            "fs.read" | "fs.list" | "search.grep" | "capability.manage"
                        )
                    }) {
                        return None;
                    }
                    batches += usize::from(calls.iter().any(|c| c.name == "fs.read"));
                }
                TurnFrameStep::ToolResult {
                    output,
                    facts: Some(facts),
                    disposition: ToolResultDisposition::PersistObservation,
                    ..
                } if output.tool_name == "fs.read" => {
                    let w = super::super::evidence_review::admitted_file_window(output, facts)?;
                    // A newer narrow read excludes an older full page from a
                    // learned proposal. Preserve ordinary inquiry behavior.
                    if !w.covers_file && !self.services.learning() {
                        continue;
                    }
                    if !paths.insert(w.path.clone()) || !w.covers_file {
                        continue;
                    }
                    if turn.execution.fact_for(&w.path).is_some_and(|f| {
                        f.freshness == ResourceFreshness::Fresh
                            && Some(&f.digest) == w.revision.as_ref()
                    }) {
                        pages.push(w);
                    }
                }
                TurnFrameStep::ToolResult { output, .. }
                    if matches!(
                        output.tool_name.as_str(),
                        "fs.list" | "search.grep" | "capability.manage"
                    ) => {}
                _ => return None,
            }
        }
        (batches >= 2 && pages.len() >= MIN_FILES).then_some(pages)
    }

    pub(in crate::actor) fn investigation_lesson(
        &self,
        input: &ModelInput,
        visible: &[FileBodyWindow],
    ) -> Option<ModelMessage> {
        if !self.services.investigation_lessons()
            || !input
                .tool_schemas
                .iter()
                .any(super::super::task_notes::offers_decision)
        {
            return None;
        }
        let pages = self.investigation_pages()?;
        let mut paths: Vec<_> = pages
            .iter()
            .filter(|w| visible.contains(w))
            .take(MAX_TASK_NOTE_SOURCES)
            .map(|w| &w.path)
            .collect();
        if paths.len() < MIN_FILES {
            return None;
        }
        paths.reverse();
        let optional = if self.services.inquiry()
            && input
                .tool_schemas
                .iter()
                .any(super::super::task_notes::inquiry::offered)
        {
            "Optional task.notes plan with id, expected_revision 0, text and evidence_paths. For unresolved work choose inquiry with why, next_check and stop_when. For a reusable integer rule, test the units and boundary examples. Skip routine work. Sharing needs separate approval."
        } else {
            "If tracing these files uncovered a reusable rule, task.notes decision can save the rule, applies_when, rejected alternative and evidence_paths. Prefer conditions and units over case answers. Use a new id, expected_revision 0 and scope sources. Skip routine work. Local only. Sharing requires separate approval."
        };
        let body = serde_json::json!({"whole_files":paths,"optional":optional}).to_string();
        if body.len() > 768 {
            return None;
        }
        let mut m = ModelMessage::user(body);
        m.name = Some("investigation_lesson".into());
        Some(m)
    }

    pub(super) fn investigation_lead(
        &self,
        round: usize,
        specs: &[ToolSpec],
    ) -> Option<ModelMessage> {
        let turn = self.state.turn.as_ref()?;
        let recall = &turn.project_recall;
        if recall.directive_revision!=Some(turn.execution.directive_revision)
            || !specs.iter().any(|s|s.name==PROJECT_MEMORY_TOOL)
            || turn.turn_frame.steps.get(recall.lesson_start..)?.iter().any(|step|
                 matches!(step,TurnFrameStep::AssistantToolCalls{calls,..} if calls.iter().any(|c|c.name==PROJECT_MEMORY_TOOL))) {
            return None;
        }
        let (record, basis) =
            if let Some((_, hit)) = recall.directive_offer.as_ref().filter(|(r, _)| *r == round) {
                (hit, "directive")
            } else {
                let (_, hit) = recall
                    .observation_offer
                    .as_ref()
                    .filter(|(r, _)| *r == round)?;
                (hit, "observation")
            };
        let content=serde_json::json!({
            "basis":basis,"matched_terms":record.matching_observation_terms,
            "lookup":{"op":"search","query":record.memory_id,"limit":1},
            "optional":"A published project note may be relevant. To inspect it, call project.memory with lookup. Check source status and applicability before relying on the claim. Skip if unrelated."
        }).to_string();
        if content.len() > 768 {
            return None;
        }
        let mut m = ModelMessage::user(content);
        m.name = Some("project_memory_lead".into());
        Some(m)
    }
}
