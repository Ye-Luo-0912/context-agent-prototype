//! A costly read-only investigation can justify an optional decision note.
//! Across tasks only the project index can supply a lead, never a private note.
use super::*;
use agent_contracts::{FileBodyWindow, ResourceFreshness};

const MIN_FILES: usize = 4;
const MAX_STEPS: usize = 96;

// All recovery choices come from a single, completed first exchange on
// the current directive. Never use a path, failed arguments or the memory
// text as search terms. Failed calls cannot relax a policy restriction.
#[derive(Clone, Copy)]
pub(super) enum SearchReason {
    Initial,
    Selected,
    LookupFailed,
    ReadFailed,
    Unresolved,
    Changed,
}

pub(super) fn after_first_exchange(steps: &[TurnFrameStep]) -> Option<SearchReason> {
    use agent_contracts::ToolFailureClass::{InvalidRequest, PathNotFound};

    let [
        TurnFrameStep::AssistantToolCalls {
            calls,
            response_state: None,
            ..
        },
        TurnFrameStep::ToolResult {
            output,
            facts: Some(facts),
            disposition,
            ..
        },
    ] = steps
    else {
        return None;
    };
    let [call] = calls.as_slice() else {
        return None;
    };
    if call.id.is_empty()
        || call.id != output.call_id
        || call.name != output.tool_name
        || facts.may_mutate_workspace() != Some(false)
        || facts.approval_refusal().is_some()
        || output.native_execution_facts().is_none()
    {
        return None;
    }
    if call.name == "fs.read" && !output.ok {
        return matches!(
            facts.failure_diagnosis()?.class,
            InvalidRequest | PathNotFound
        )
        .then_some(SearchReason::ReadFailed);
    }
    if call.name != PROJECT_MEMORY_TOOL
        || !output.ok
        || *disposition != ToolResultDisposition::TransientNoPersist
        || !matches!(ProjectMemoryRequest::from_tool_arguments(&call.arguments),
            Ok(ProjectMemoryRequest::Search(q)) if q.cursor.is_none())
    {
        return None;
    }
    let response: ProjectMemorySearch = serde_json::from_str(&output.model_content).ok()?;
    let page = response.page?;
    if !response.advisory_only
        || page.shown != response.matches.len()
        || (page.usable > 0 && response.matching == 1)
    {
        return None;
    }
    Some(
        if response.matches.iter().any(|hit| {
            hit.status == ProjectMemoryStatus::SourceChanged
                && hit.source_basis.as_ref().is_some_and(|b| {
                    matches!(
                        b.plan.as_deref(),
                        Some(agent_contracts::TaskNotePlan::Guide { .. })
                    )
                })
        }) {
            SearchReason::Changed
        } else {
            SearchReason::Unresolved
        },
    )
}

impl RuntimeActor {
    /// One explicit selection can still leave its callers unknown. Offer
    /// workspace search for the user's symbol on that decision only.
    fn first_selection(&self, turn: &ActiveTurn, steps: &[TurnFrameStep]) -> bool {
        let [
            TurnFrameStep::AssistantToolCalls {
                calls,
                response_state: None,
                ..
            },
            TurnFrameStep::ToolResult {
                output,
                facts: Some(facts),
                disposition: ToolResultDisposition::PersistObservation,
                ..
            },
        ] = steps
        else {
            return false;
        };
        let [call] = calls.as_slice() else {
            return false;
        };
        if call.name != "fs.read"
            || call.id.is_empty()
            || call.id != output.call_id
            || output.metadata["keep_lines_status"]["applied"] != true
            || turn.autonomous_review_pending
            || turn.view_usage.selection_revision != Some(turn.execution.directive_revision)
            || !self.services.read_together()
            || !self.inspection_task()
            || !self.can_follow_lookup()
        {
            return false;
        }
        let Some(page) = crate::actor::evidence_review::admitted_file_window(output, facts) else {
            return false;
        };
        crate::actor::read_view::selected_ranges(turn).is_some_and(|(at, selected)| {
            at + 1 == turn.turn_frame.steps.len()
                && matches!(selected.as_slice(), [w] if w.path == page.path && w.revision == page.revision)
                && turn.execution.fact_for(&page.path).is_some_and(|f| {
                    f.freshness == ResourceFreshness::Fresh && page.revision.as_ref() == Some(&f.digest)
                })
        })
    }

    fn search_route(&self) -> Option<(&str, SearchReason)> {
        if !self.services.transfer() || self.state.recovery_required {
            return None;
        }
        let turn = self.state.turn.as_ref()?;
        let recall = &turn.project_recall;
        if recall.directive_revision != Some(turn.execution.directive_revision) {
            return None;
        }
        let symbol = super::guide::subject(&turn.turn_frame.user_message)?;
        let steps = turn.turn_frame.steps.get(recall.lesson_start..)?;
        let reason = if steps.is_empty()
            || self.services.deliberate_guides() && super::refusals::single_refusal(steps)
        {
            SearchReason::Initial
        } else if self.services.deliberate_guides()
            && super::refusals::rejected_lookup(steps)
            && self.inspection_task()
            && self.can_follow_lookup()
        {
            SearchReason::LookupFailed
        } else if self.first_selection(turn, steps) {
            SearchReason::Selected
        } else if self.services.adaptive_guides() {
            after_first_exchange(steps)?
        } else {
            return None;
        };
        Some((symbol, reason))
    }

    pub(in crate::actor) fn offer_symbol_search(&self) -> bool {
        self.search_route().is_some() || self.pending_method_search().is_some()
    }

    fn symbol_search(&self, input: &ModelInput) -> Option<(serde_json::Value, SearchReason)> {
        let (symbol, reason) = self.search_route()?;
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
        Some((serde_json::json!({"pattern":symbol,"literal":true}), reason))
    }

    pub(in crate::actor) fn symbol_search_hint(&self, input: &ModelInput) -> Option<ModelMessage> {
        let (search, reason) = self.symbol_search(input)?;
        if self.services.deliberate_guides() {
            let mut note=ModelMessage::user(serde_json::json!({
                "tool":self.services.model_transport().model_tool_name("search.grep"),
                "find_source":search,
                "optional": match reason {
                    SearchReason::LookupFailed=>"Use find_source for workspace text search if in scope. Omit path for the workspace root. Task-local notes are separate from project memory.",
                    SearchReason::Selected=>"You selected lines from one file. To find other uses of the named symbol, search the source with find_source now and read the relevant matches together. Capability search only lists tools. Skip if supported.",
                    SearchReason::ReadFailed=>"The file read failed. Locate the symbol with this available tool. Verify matches.",
                    SearchReason::Changed=>"Recheck complete changed sources. Use this search for current implementations.",
                    _=>"Search the workspace directly if needed. Verify matches within the requested scope."
                }
            }).to_string());
            note.name = Some("source_lookup".into());
            return Some(note);
        }
        let optional = match reason {
            SearchReason::Initial | SearchReason::Selected | SearchReason::LookupFailed => {
                "If you need locations, use the available workspace text search. Capability discovery lists tools. Respect the requested scope and verify relevant matches."
            }
            SearchReason::ReadFailed => {
                "The first file read failed. To find paths, call search.grep with find_source within scope. Then use fs.read on a matched file. Capability discovery lists tools."
            }
            SearchReason::Unresolved => {
                "The lookup did not identify one usable result. Search the workspace directly if helpful. Respect the requested scope."
            }
            SearchReason::Changed => {
                "A guide has changed sources. Recheck each relevant complete file in changed_resources before relying on it. Use search.grep with find_source to locate current implementations within scope."
            }
        };
        let mut note = ModelMessage::user(
            serde_json::json!({
                "find_source":search,
                "optional":optional,
            })
            .to_string(),
        );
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
    ) -> Option<(ModelMessage, Option<RouteAdvice>)> {
        let mut applied = None;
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
        if basis == "directive" && recall.alternate_lead {
            detail["via"] = serde_json::json!("alternate_focus");
        }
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
                detail["optional"] = if self.services.learning_review()
                    && self.guide_reply_surface()
                {
                    serde_json::json!(
                        "Multiple publications. Compare summaries with lookup, then read current files before adopting or reconciling claims."
                    )
                } else {
                    serde_json::json!(
                        "Multiple related publications. Compare summaries with project memory search before choosing an exact ID. Check current sources."
                    )
                };
            } else if let Some(count) = entry.guide_files {
                detail["guide_files"] = serde_json::json!(count);
                detail["optional"] = serde_json::json!(
                    "To find likely files and lines, use project memory search with lookup. Verify current contents. Skip if you know the paths."
                );
            }
            if let Some((search, _)) = self.symbol_search(input) {
                detail["find_source"] = search;
                detail["alternative"] = serde_json::json!(
                    "For direct workspace text search, use find_source within the requested scope. Capability discovery only lists tools."
                );
            }
            if self.services.deliberate_guides() {
                let transport = self.services.model_transport();
                detail["lookup_tool"] =
                    serde_json::json!(transport.model_tool_name(PROJECT_MEMORY_TOOL));
                if detail.get("find_source").is_some() {
                    detail["search_tool"] =
                        serde_json::json!(transport.model_tool_name("search.grep"));
                    detail.as_object_mut()?.remove("alternative");
                }
                if entry.related_count == 1 {
                    detail["optional"] = serde_json::json!(
                        "Use lookup if helpful, or inspect sources directly. Verify current contents."
                    );
                    if entry.guide_files.is_some()
                        && let Some(search) = detail["search_tool"].as_str()
                    {
                        let lookup = detail["lookup_tool"].as_str()?;
                        let mut named = detail.clone();
                        named["optional"] = serde_json::json!(format!(
                            "For the shared guide call {lookup} with lookup. For code call {search} with find_source. Both are available now. Check current originals."
                        ));
                        if named.to_string().len() <= 768 {
                            detail = named;
                        }
                    }
                }
            }
            // Before the model decides to look up a unique guide it may
            // compare its own past use to a direct search. This projection
            // never loads a source or records a visit.
            if self.services.adaptive_guides()
                && entry.related_count == 1
                && entry.guide_files.is_some()
                && let Some((revision, binding)) = entry.guide_revision
                && let Some(owner) = self.state.task_id
            {
                let key = crate::execution::task_notes::observations::Key {
                    memory_id: record.memory_id,
                    revision,
                    binding,
                };
                if self.services.deliberate_guides()
                    && let Some(verdict) =
                        turn.execution.task_notes.guide_preferences.get(owner, key)
                {
                    use agent_contracts::GuideVerdict;
                    let reason = match verdict {
                        GuideVerdict::Retire => return None,
                        GuideVerdict::Defer => {
                            "You deferred this guide. Prefer a known entry or direct search. Explicit lookup is still available."
                        }
                        GuideVerdict::Useful => {
                            "You marked this version useful. Recheck the current sources before relying on it."
                        }
                        GuideVerdict::Reset => return None,
                    };
                    detail["optional"] = serde_json::json!(reason);
                    detail["task_preference"] = serde_json::json!(verdict);
                    detail.as_object_mut()?.remove("alternative");
                }
                if self.services.deliberate_guides()
                    && basis == "directive"
                    && turn.turn_frame.steps.len() == recall.lesson_start
                    && let Some(offer) = recall.result_offer.as_ref()
                {
                    // When the quality warning does not fit, keep the original
                    // actions. Do not replace it with a cheaper-route claim.
                    applied = offer.present(owner, key, input, &mut detail, || self.trial_room());
                } else if self.services.deliberate_guides()
                    && basis == "directive"
                    && let Some(prior) = self.route_comparison(turn, owner, key)
                {
                    // A long symbol or a narrow note budget must not turn
                    // optional historical evidence into a lost action.
                    let without_history = detail.clone();
                    let deferred = detail["task_preference"] == "defer";
                    detail["optional"] = serde_json::json!(match prior.lower_work {
                        "direct" =>
                            "Direct inspection took fewer decisions for matching file reads. Try it if still applicable.",
                        "guide" if !deferred =>
                            "Guide lookup took fewer decisions for matching file reads. Verify current sources.",
                        _ if deferred =>
                            "Prefer direct inspection as requested. The comparison is historical only.",
                        _ =>
                            "No consistent cost advantage for matching file reads. Choose by relevance.",
                    });
                    detail["route_history"] = serde_json::json!(prior);
                    detail["sources_checked_now"] = serde_json::json!(false);
                    if detail.to_string().len() > 768 {
                        detail.as_object_mut()?.remove("matched_terms");
                    }
                    if detail.to_string().len() > 768 {
                        detail = without_history;
                    }
                } else if self.services.deliberate_guides()
                    && basis == "directive"
                    && detail.get("task_preference").is_none()
                    && turn.turn_frame.steps.len() == recall.lesson_start
                    && let Some(related) = self.other_guide_questions(turn, owner, key)
                {
                    let mut hint = detail.clone();
                    hint["optional"] = serde_json::json!(match related.lower_work {
                        Some("guide") =>
                            "Other questions used fewer decisions with this guide on matching pages. Check whether it fits and verify current files.",
                        Some("direct") =>
                            "Other questions used fewer decisions reading directly. Prefer known paths if relevant. Check current files.",
                        Some(_) =>
                            "Other questions showed no consistent advantage. Choose by relevance and check current sources.",
                        None =>
                            "Other tasks used this guide, with insufficient cost comparisons. Check relevance and current sources.",
                    });
                    hint["other_questions"] = serde_json::json!(related);
                    hint["sources_checked_now"] = serde_json::json!(false);
                    if hint.to_string().len() > 768 {
                        hint.as_object_mut()?.remove("matched_terms");
                    }
                    if hint.to_string().len() <= 768 {
                        detail = hint;
                    }
                }
                let stats = self.guide_summary(turn, owner, key);
                if stats.lookups > 0 {
                    detail["past_use"] = serde_json::json!({
                        "lookups":stats.lookups, "already_visible":stats.already_visible,
                        "all_gaps_read":stats.all_gaps_read, "broader_visits":stats.broader_visits,
                        "dismissed":stats.dismissed, "sources_checked_now":applied.is_some()
                    });
                    if detail.to_string().len() > 768 {
                        detail.as_object_mut()?.remove("past_use");
                    }
                }
                if basis == "directive"
                    && turn.turn_frame.steps.len() == recall.lesson_start
                    && detail.get("task_preference").is_none()
                    && (applied.is_none()
                        || detail["route_trial"]["state"] == "counterexample"
                        || detail["route_trial"]["state"] == "conflict")
                    && let Some(option) =
                        self.trial_invitation(owner, key, input, applied.is_some())
                {
                    let mut hint = detail.clone();
                    hint["review_route"] = option;
                    if hint.to_string().len() > 768 && applied.is_some() {
                        hint.as_object_mut()?.remove("past_use");
                        hint.as_object_mut()?.remove("matched_terms");
                    }
                    if hint.to_string().len() <= 768 {
                        applied.get_or_insert_with(|| RouteAdvice {
                            strategy: None,
                            original: detail.to_string(),
                        });
                        detail = hint;
                    }
                }
            }
        }
        let content = detail.to_string();
        if content.len() > 768 {
            return None;
        }
        let mut m = ModelMessage::user(content);
        m.name = Some("project_memory_lead".into());
        Some((m, applied))
    }
}

impl ActiveTurn {
    /// A subject supplied by the user can still need a search for
    /// exceptions after reading the first files. Bound the opportunity
    /// to two pure read batches on this exact directive.
    pub(in crate::actor) fn short_read_sequence(&self, requested: bool) -> bool {
        if self.project_recall.directive_revision != Some(self.execution.directive_revision)
            || super::guide::subject(&self.turn_frame.user_message).is_none()
        {
            return false;
        }
        let Some(steps) = self
            .turn_frame
            .steps
            .get(self.project_recall.lesson_start..)
        else {
            return false;
        };
        if steps.is_empty() || steps.len() > 11 {
            return false;
        }
        let mut batches = 0;
        let mut requests = 0;
        let mut calls = std::collections::HashSet::new();
        let mut pending = std::collections::HashSet::new();
        for step in steps {
            match step {
                TurnFrameStep::AssistantToolCalls { calls: batch, .. } if pending.is_empty() => {
                    if batch.is_empty() {
                        continue;
                    }
                    batches += 1;
                    if requested && batches == 1 {
                        requests = batch
                            .iter()
                            .filter(|c| c.arguments["keep_search"] == true)
                            .count();
                    } else if requested
                        && batch
                            .iter()
                            .any(|c| c.arguments.get("keep_search").is_some())
                    {
                        return false;
                    }
                    if batches > 2
                        || batch.len() > 4
                        || batch.iter().any(|c| {
                            c.name != "fs.read"
                                || c.id.is_empty()
                                || !calls.insert(&c.id)
                                || !pending.insert(&c.id)
                        })
                    {
                        return false;
                    }
                }
                TurnFrameStep::ToolResult {
                    output,
                    facts: Some(facts),
                    disposition: ToolResultDisposition::PersistObservation,
                    ..
                } if pending.remove(&output.call_id)
                    && output.ok
                    && output.tool_name == "fs.read"
                    && output.artifact_ref.is_none()
                    && facts.may_mutate_workspace() == Some(false)
                    && crate::actor::evidence_review::admitted_file_window(output, facts)
                        .is_some_and(|w| w.complete && w.covers_file) => {}
                _ => return false,
            }
        }
        batches > 0 && pending.is_empty() && (!requested || requests == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::{
        ApprovalRefusalKind, ApprovalRefusalObservation, RuntimeDiagnosis, ToolExecutionFacts,
        ToolFailureClass,
    };

    #[test]
    fn first_read_recovery_requires_a_native_diagnosis_and_never_follows_a_denial() {
        let failed = |class| {
            ToolExecutionFacts::empty()
                .with_mutation_bound(false)
                .with_failure(RuntimeDiagnosis {
                    class,
                    hint: String::new(),
                })
        };
        let read = failed(ToolFailureClass::InvalidRequest);
        let frame = |facts: ToolExecutionFacts| {
            let mut frame = TurnFrame::new("Find `HarborRoute`.");
            frame.push_tool_calls(vec![ToolCall {
                id: "r".into(),
                name: "fs.read".into(),
                arguments: serde_json::json!({"path":"."}),
            }]);
            let out = ToolOutput {
                call_id: "r".into(),
                tool_name: "fs.read".into(),
                ok: false,
                summary: "invalid request".into(),
                model_content: "file not found".into(),
                artifact_ref: None,
                metadata: serde_json::json!({"failure_class":"invalid_request"}),
            }
            .with_native_execution_facts(read.clone());
            frame.push_tool_result(out, None, facts);
            frame
        };
        assert!(matches!(
            after_first_exchange(&frame(read.clone()).steps),
            Some(SearchReason::ReadFailed)
        ));
        for facts in [
            ToolExecutionFacts::empty().with_mutation_bound(false),
            failed(ToolFailureClass::ApprovalDenied),
            read.clone().with_mutation_bound(true),
            read.clone()
                .with_approval_refusal(ApprovalRefusalObservation {
                    kind: ApprovalRefusalKind::PolicyDenied,
                    write_target: None,
                    write_batch: None,
                }),
        ] {
            assert!(after_first_exchange(&frame(facts).steps).is_none());
        }
    }
}
