//! Rebuild a navigation proposal from newly read originals after a single
//! stale guide lookup. Nothing in this path makes a stale page usable.
use super::*;
use crate::execution::task_notes::observations::Key;
use agent_contracts::{GuideVerdict, ToolRisk};
use std::collections::BTreeMap;

#[derive(Clone)]
pub(in crate::actor) struct Renewal {
    pub(in crate::actor::project_memory) simultaneous: bool,
    key: Key,
    after: usize,
    current: BTreeMap<String, String>,
}

fn exact_versions(files: &[FileBodyWindow]) -> Option<BTreeMap<String, String>> {
    let mut versions = BTreeMap::new();
    for w in files {
        let revision = w.revision.as_ref()?;
        if revision.parse::<ContentDigest>().is_err()
            || !super::super::startup::plain_path(&w.path)
            || versions.insert(w.path.clone(), revision.clone()).is_some()
        {
            return None;
        }
    }
    Some(versions)
}

/// An import may be the first occurrence while a nearby use determines
/// the answer. Extend only a proposed pointer on a rechecked whole page.
/// Do not move the start, join distant ranges, or edit a model selection.
pub(super) fn nearby_uses(question: &str, pages: &Pages) -> Option<TaskNoteRequest> {
    let mut proposal = from_pages(question, pages)?;
    let symbol = subject(question)?;
    let TaskNoteRequest::Plan { plan, .. } = &mut proposal else {
        return None;
    };
    let TaskNotePlan::Guide { ranges } = plan.as_mut() else {
        return None;
    };
    for range in ranges {
        let body = pages.get(&range.path)?;
        let lines = body.lines().count();
        for (index, line) in body.lines().enumerate() {
            if !has_word(line, symbol) {
                continue;
            }
            let end = (index + 2).min(lines) as u32;
            if end <= range.end_line {
                continue;
            }
            let longer = GuideRange {
                end_line: end,
                ..range.clone()
            };
            if !longer.valid() {
                break;
            }
            *range = longer;
        }
    }
    proposal.validate().ok()?;
    Some(proposal)
}

pub(in crate::actor::project_memory) async fn notice(
    services: &RuntimeServices,
    turn: &ActiveTurn,
    input: &ModelInput,
    owner: TaskId,
    visible: &[FileBodyWindow],
) -> Option<(ModelMessage, Box<Renewal>, NoteReplyDependency)> {
    subject(&turn.turn_frame.user_message)?;
    // A refused plain answer can re-enter preparation without adding
    // steps. Do not invite the same maintenance twice after its ACK.
    if turn
        .project_recall
        .renewal
        .as_ref()
        .is_some_and(|prior| prior.after == turn.turn_frame.steps.len())
    {
        return None;
    }
    if !input.tool_schemas.iter().any(|s| {
        s.name == "fs.read"
            && s.risk == ToolRisk::ReadOnly
            && s.input_schema["properties"]["path"]["type"] == "string"
    }) {
        return None;
    }
    let steps = turn
        .turn_frame
        .steps
        .get(turn.project_recall.lesson_start..)?;
    let ((call, result), reads) = discovery::lookup(steps, &input.turn_frame.steps)?;
    let TurnFrameStep::ToolResult {
        output,
        facts: Some(facts),
        disposition: ToolResultDisposition::TransientNoPersist,
        ..
    } = result
    else {
        return None;
    };
    if output.tool_name != PROJECT_MEMORY_TOOL
        || !output.ok
        || output.artifact_ref.is_some()
        || facts.may_mutate_workspace() != Some(false)
        || facts.failure_diagnosis().is_some()
        || facts.approval_refusal().is_some()
    {
        return None;
    }
    query(call, output)?;
    let page: ProjectMemorySearch = serde_json::from_str(&output.model_content).ok()?;
    let [hit] = page.matches.as_slice() else {
        return None;
    };
    let [prior] = facts.note_dependencies() else {
        return None;
    };
    let [status] = facts.note_status_dependencies()? else {
        return None;
    };
    let native = output.native_execution_facts()?;
    let same = |rows: &[NoteReplyDependency], expected: &NoteReplyDependency| {
        matches!(rows,[r]
        if r.note_id==expected.note_id && r.revision==expected.revision &&
            r.files==expected.files && r.absent_paths==expected.absent_paths)
    };
    if !page.advisory_only
        || page.truncated
        || page.matching != 1
        || page.next_cursor.is_some()
        || page.lookahead.is_some()
        || page.view != ProjectMemoryView::Full
        || hit.status != ProjectMemoryStatus::SourceChanged
        || hit.kind != TaskNoteKind::Finding
        || hit.applicability != TaskNoteApplicability::SourceBound
        || hit.superseded_by_revision.is_some()
        || !hit.missing_resources.is_empty()
        || hit.changed_resources.is_empty()
        || hit.source_basis.as_ref()?.scope != TaskNoteScope::Sources
        || !(2..=MAX_TASK_NOTE_SOURCES).contains(&hit.evidence.len())
        || !same(native.note_status_dependencies()?, status)
        || !same(native.note_dependencies(), prior)
        || [prior, status].iter().any(|d| {
            d.note_id != hit.note_id
                || d.revision != hit.note_revision
                || !d.absent_paths.is_empty()
                || d.files.len() != hit.evidence.len()
        })
    {
        return None;
    }
    let current = exact_versions(&status.files)?;
    let simultaneous = !reads.is_empty();
    if simultaneous
        && (reads.len() != current.len()
            || reads
                .iter()
                .any(|w| !visible.contains(w) || current.get(&w.path) != w.revision.as_ref()))
    {
        return None;
    }
    let old = exact_versions(&prior.files)?;
    if current.keys().ne(old.keys()) || old == current {
        return None;
    }
    let changed = current
        .iter()
        .filter(|(p, d)| old.get(*p) != Some(*d))
        .map(|(p, _)| p)
        .collect::<Vec<_>>();
    if changed.len() != hit.changed_resources.len()
        || changed.iter().any(|p| !hit.changed_resources.contains(p))
    {
        return None;
    }
    // The invalidated lookup intentionally carries no old plan. Consult the
    // exact head only for identity and original coverage; do not re-emit it.
    let head = management::head(
        services,
        hit.memory_id,
        hit.note_revision,
        Instant::now() + crate::actor::revalidation::REVALIDATION_TIMEOUT,
    )
    .await
    .ok()?;
    if head.owner != hit.task_id
        || head.id != hit.note_id
        || exact_versions(&head.files)? != old
        || hit
            .evidence
            .iter()
            .zip(&head.files)
            .any(|(e, w)| !e.ok || e.tool != "fs.read" || e.observed_body.as_ref() != Some(w))
        || matches!(
            turn.execution
                .task_notes
                .guide_preferences
                .get(owner, head.key),
            Some(GuideVerdict::Defer | GuideVerdict::Retire)
        )
    {
        return None;
    }
    let mut body = json!({
        "status":"source_changed","changed":changed,"read_tool":services.model_transport().model_tool_name("fs.read"),
        "whole_files":current.keys().map(|p|json!({"path":p})).collect::<Vec<_>>(),
        "guidance":"Old locations are unconfirmed. Check the changed originals before relying on them. For a new local guide, read the whole set together and inspect the fresh locations. Saving is optional."
    });
    if services.read_together()
        && input.tool_schemas.iter().any(|s| {
            s.name == "fs.read" && s.input_schema["properties"].get("keep_lines").is_some()
        })
    {
        body["guidance"] = json!(
            "Old locations are unconfirmed. Check current originals. For an optional local guide read each whole file once. To choose locations, mark each with keep_lines (up to 8 lines per file). Across batches use extend. You can also inspect first and edit when saving."
        );
    }
    if simultaneous {
        body.as_object_mut()?.remove("whole_files");
        body["current_files_visible"] = json!(current.len());
        body["guidance"] = json!(
            "The published locations are stale. All current originals were read in this batch. Inspect these originals before answering or saving any local replacement."
        );
    }
    let msg = super::super::learning::message("guide_maintenance", body)?;
    Some((
        msg,
        Box::new(Renewal {
            simultaneous,
            key: head.key,
            after: turn.turn_frame.steps.len(),
            current,
        }),
        status.clone(),
    ))
}

impl Renewal {
    async fn still_current(&self, services: &RuntimeServices) -> Option<()> {
        let until = Instant::now() + crate::actor::revalidation::REVALIDATION_TIMEOUT;
        let head = management::head(services, self.key.memory_id, self.key.revision, until)
            .await
            .ok()?;
        if head.key != self.key {
            return None;
        }
        let versions = check_resource_revisions_until(
            services.resource_version_oracle()?,
            self.current.keys().cloned().collect(),
            until,
        )
        .await;
        self.current
            .iter()
            .all(|(p, d)| matches!(versions.get(p),Some(Ok(Some(v)))if v==d))
            .then_some(())
    }

    pub(in crate::actor::project_memory) async fn proposal(
        &self,
        services: &RuntimeServices,
        turn: &ActiveTurn,
        input: &ModelInput,
        visible: &[FileBodyWindow],
        read_end: usize,
    ) -> Option<TaskNoteRequest> {
        if turn.autonomous_review_pending || self.after <= turn.project_recall.lesson_start {
            return None;
        }
        let tail = turn.turn_frame.steps.get(self.after..read_end)?;
        if tail.is_empty() != self.simultaneous || tail.len() > MAX_TASK_NOTE_SOURCES * 2 {
            return None;
        }
        let mut seen = HashSet::new();
        if self.simultaneous {
            // Even on a corrected decision the full, original batch must
            // remain represented by the exact same current pages.
            let suffix = turn.turn_frame.steps.len().checked_sub(read_end)?;
            let sent = &input.turn_frame.steps;
            let (_, pages) = discovery::lookup(
                turn.turn_frame.steps.get(..read_end)?,
                sent.get(..sent.len().checked_sub(suffix)?)?,
            )?;
            for w in pages {
                if !visible.contains(&w)
                    || self.current.get(&w.path) != w.revision.as_ref()
                    || !seen.insert(w.path)
                {
                    return None;
                }
            }
        }
        let marked = tail.iter().any(|s| {
            matches!(s,
            TurnFrameStep::AssistantToolCalls { calls, .. }
            if calls.iter().any(|c| c.arguments.get("keep_lines").is_some()))
        });
        for step in tail {
            match step {
                TurnFrameStep::AssistantToolCalls { calls, .. }
                    if !calls.is_empty()
                        && calls.iter().all(|c| {
                            c.name == "fs.read" && c.arguments.get("keep_lines").is_some() == marked
                        }) => {}
                TurnFrameStep::ToolResult {
                    output,
                    facts: Some(f),
                    disposition: ToolResultDisposition::PersistObservation,
                    ..
                } => {
                    let w = crate::actor::evidence_review::admitted_file_window(output, f)?;
                    if !w.covers_file
                        || (!marked && !visible.contains(&w))
                        || (marked
                            && output.metadata["keep_lines_status"]["applied"] != true
                            && output.metadata["keep_lines_status"]["pending_batch"] != true)
                        || self.current.get(&w.path) != w.revision.as_ref()
                        || !seen.insert(w.path)
                    {
                        return None;
                    }
                }
                _ => return None,
            }
        }
        if seen.len() != self.current.len() {
            return None;
        }
        let note = if marked {
            // A model-selected revision must cover the same set of fresh
            // whole reads. A stale or incomplete choice never falls back to
            // a guessed location. An excerpt counts only after the original
            // was consumed, and only for this exact selected interval.
            let (at, windows) = crate::actor::read_view::selected_ranges(turn)?;
            if !services.read_together()
                || at < self.after
                || at + 1 != read_end
                || windows.len() != seen.len()
                || windows
                    .iter()
                    .any(|w| self.current.get(&w.path) != w.revision.as_ref())
            {
                return None;
            }
            let pages = selected_pages(turn, input, visible, &windows)?;
            from_selection(&turn.turn_frame.user_message, &windows, &pages)?
        } else {
            let pages = super::super::learning::whole_pages(turn, input, visible);
            if pages.len() != seen.len() || pages.keys().any(|p| !seen.contains(p)) {
                return None;
            }
            nearby_uses(&turn.turn_frame.user_message, &pages)?
        };
        let TaskNoteRequest::Plan { evidence_paths, .. } = &note else {
            return None;
        };
        if evidence_paths.len() != seen.len() {
            return None;
        }
        self.still_current(services).await?;
        Some(note)
    }

    pub(in crate::actor) async fn confirm_save(
        &self,
        services: &RuntimeServices,
        note: &TaskNote,
    ) -> AgentResult<()> {
        let fail = || {
            AgentError::InvalidRequest(
                "Guide or source changed. Recheck before saving a new local guide.".into(),
            )
        };
        let Some(TaskNotePlan::Guide { ranges }) =
            note.basis.as_ref().and_then(|b| b.plan.as_deref())
        else {
            return Err(fail());
        };
        if note.evidence.len() != self.current.len()
            || ranges.len() != self.current.len()
            || note.evidence.iter().zip(ranges).any(|(e, r)| {
                !e.ok
                    || e.tool != "fs.read"
                    || !e.observed_body.as_ref().is_some_and(|w| {
                        r.within_original(w) && self.current.get(&w.path) == w.revision.as_ref()
                    })
            })
        {
            return Err(fail());
        }
        self.still_current(services).await.ok_or_else(fail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_current_use_can_extend_the_import_but_a_distant_match_cannot() {
        let pages = Pages::from([
            ("a.py".into(), "class RouteName:\n    value = 1\n".into()),
            ("b.py".into(), "from a import RouteName\n\ndef fee():\n    n = RouteName.value\n    return n\n\n\n\n\n# RouteName".into()),
        ]);
        let TaskNoteRequest::Plan { plan, .. } =
            nearby_uses("Inspect `RouteName`.", &pages).unwrap()
        else {
            panic!()
        };
        let TaskNotePlan::Guide { ranges } = *plan else {
            panic!()
        };
        assert_eq!((ranges[1].start_line, ranges[1].end_line), (1, 5));
    }
}
