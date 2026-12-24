//! A costly read-only investigation can justify an optional decision note.
//! Across tasks only the project index can supply a lead, never a private note.
use super::*;
use agent_contracts::{FileBodyWindow, ResourceFreshness};

const MIN_FILES: usize = 4;
const MAX_STEPS: usize = 96;

impl RuntimeActor {
    /// Offer a route for an explicitly named symbol on the first parent
    /// request. Never infer terms from credentials, tool results or notes.
    pub(in crate::actor) fn initial_symbol(&self) -> Option<&str> {
        if !self.services.transfer() || self.state.recovery_required {
            return None;
        }
        let turn = self.state.turn.as_ref()?;
        let recall = &turn.project_recall;
        if recall.directive_revision != Some(turn.execution.directive_revision)
            || recall.lesson_start != turn.turn_frame.steps.len()
        {
            return None;
        }
        super::guide::subject(&turn.turn_frame.user_message)
    }

    fn symbol_search(&self, input: &ModelInput) -> Option<serde_json::Value> {
        let symbol = self.initial_symbol()?;
        if self.state.turn.as_ref()?.turn_frame.user_message != input.turn_frame.user_message
            || !input.tool_schemas.iter().any(|s| {
                s.name == "search.grep"
                    && s.risk == agent_contracts::ToolRisk::ReadOnly
                    && s.input_schema["properties"]["literal"]["type"] == "boolean"
                    && s.input_schema["properties"]["pattern"]["type"] == "string"
            })
        {
            return None;
        }
        Some(serde_json::json!({"pattern":symbol,"literal":true}))
    }

    pub(in crate::actor) fn symbol_search_hint(&self, input: &ModelInput) -> Option<ModelMessage> {
        let search = self.symbol_search(input)?;
        let mut note=ModelMessage::user(serde_json::json!({
            "find_source":search,
            "optional":"If you need locations, use the available workspace text search. Capability discovery lists tools. Respect the requested scope and verify relevant matches."
        }).to_string());
        note.name = Some("source_lookup".into());
        Some(note)
    }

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
        input: &ModelInput,
    ) -> Option<ModelMessage> {
        let specs = &input.tool_schemas;
        let turn = self.state.turn.as_ref()?;
        let recall = &turn.project_recall;
        if recall.directive_revision!=Some(turn.execution.directive_revision)
            || !specs.iter().any(|s|s.name==PROJECT_MEMORY_TOOL)
            || turn.turn_frame.steps.get(recall.lesson_start..)?.iter().any(|step|
                 matches!(step,TurnFrameStep::AssistantToolCalls{calls,..} if calls.iter().any(|c|c.name==PROJECT_MEMORY_TOOL))) {
            return None;
        }
        let (entry, basis) =
            if let Some((_, hit)) = recall.directive_offer.as_ref().filter(|(r, _)| *r == round) {
                (hit, "directive")
            } else {
                let (_, hit) = recall
                    .observation_offer
                    .as_ref()
                    .filter(|(r, _)| *r == round)?;
                (hit, "observation")
            };
        let record = &entry.record;
        let mut detail = serde_json::json!({
            "basis":basis,"matched_terms":record.matching_observation_terms,
            "lookup":{"op":"search","query":record.memory_id,"limit":1},
            "optional":"A published project note may be relevant. To inspect it, call project.memory with lookup. Check source status and applicability before relying on the claim. Skip if unrelated."
        });
        if self.services.transfer() {
            if entry.related_count > 1 {
                // A single exact ID would conceal competing publications.
                // Keep discovery separate from a result's actual page count.
                let terms = record
                    .matching_observation_terms
                    .iter()
                    .take(4)
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join(" ");
                if terms.is_empty() {
                    return None;
                }
                detail["related_records"] = serde_json::json!(entry.related_count);
                detail["lookup"] =
                    serde_json::json!({"op":"search","query":terms,"limit":4,"view":"summary"});
                detail["optional"] = serde_json::json!(
                    "Multiple related publications. Compare summaries with project memory search before choosing an exact ID. Check current sources."
                );
            } else if let Some(count) = entry.guide_files {
                detail["guide_files"] = serde_json::json!(count);
                detail["optional"] = serde_json::json!(
                    "To find likely files and lines, use project memory search with lookup. Verify current contents. Skip if you know the paths."
                );
            }
            if let Some(search) = self.symbol_search(input) {
                detail["find_source"] = search;
                detail["alternative"] = serde_json::json!(
                    "For direct workspace text search, use find_source within the requested scope. Capability discovery only lists tools."
                );
            }
        }
        let content = detail.to_string();
        if content.len() > 768 {
            return None;
        }
        let mut m = ModelMessage::user(content);
        m.name = Some("project_memory_lead".into());
        Some(m)
    }
}
