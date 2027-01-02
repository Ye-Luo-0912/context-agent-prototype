//! Compare public claims only on the same complete set of cited files.
//! The comparison is disposable. A new task decision is grounded in the
//! parent's own reads, never in a claim or the discovery index.
use super::*;
#[cfg(test)]
mod tests;
use crate::actor::evidence_review::{admitted_file_window, unique_file_review_source};
use agent_contracts::{FileBodyWindow, NoteReplyDependency, TaskNoteKind};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

type Versions = BTreeMap<String, ContentDigest>;

pub(super) fn plain_finding(note: &TaskNote) -> bool {
    note.kind == TaskNoteKind::Finding
        && note
            .basis
            .as_ref()
            .is_some_and(|b| b.scope == TaskNoteScope::Sources && b.plan.is_none())
        && (1..=MAX_TASK_NOTE_SOURCES).contains(&note.evidence.len())
        && note.evidence.iter().all(|e| {
            e.ok && e.failure.is_none()
                && e.tool == "fs.read"
                && e.resources.len() == 1
                && e.absent_path.is_none()
                && e.observed_body
                    .as_ref()
                    .is_some_and(|w| w.complete && w.covers_file)
        })
}

#[derive(Clone, PartialEq, Eq)]
struct Head {
    id: ContentDigest,
    task: TaskId,
    note_id: String,
    revision: u64,
    claim: ContentDigest,
    files: Versions,
}

/// A dependency is a reference, not a body. A line interval is present
/// here only for a complete original observation of that version.
pub(super) fn files(d: &NoteReplyDependency) -> Option<Versions> {
    if !d.absent_paths.is_empty() || !(1..=MAX_TASK_NOTE_SOURCES).contains(&d.files.len()) {
        return None;
    }
    let mut versions = Versions::new();
    for w in &d.files {
        if w.start_line != Some(1)
            || w.end_line.is_none_or(|end| end == 0)
            || !w.covers_file
            || agent_contracts::canonical_workspace_relative_path(&w.path).as_deref()
                != Some(w.path.as_str())
            || versions
                .insert(w.path.clone(), w.revision.as_deref()?.parse().ok()?)
                .is_some()
        {
            return None;
        }
    }
    Some(versions)
}

impl Head {
    fn from_hit(hit: &ProjectMemoryHit, dep: &NoteReplyDependency) -> Option<Self> {
        if hit.kind != TaskNoteKind::Finding
            || hit.applicability != TaskNoteApplicability::SourceBound
            || hit.superseded_by_revision.is_some()
            || !matches!(
                hit.status,
                ProjectMemoryStatus::SourcesUnchanged | ProjectMemoryStatus::SourceChanged
            )
            || hit.coverage.unconfirmed != 0
            || hit.coverage.missing != 0
            || hit.coverage.historical != 0
            || hit.coverage.confirmed.checked_add(hit.coverage.changed)? != dep.files.len()
            || (hit.coverage.changed != 0) != (hit.status == ProjectMemoryStatus::SourceChanged)
            || hit.evidence_count.unwrap_or(hit.evidence.len()) != dep.files.len()
            || hit.note_id != dep.note_id
            || hit.note_revision != dep.revision
        {
            return None;
        }
        Some(Self {
            id: hit.memory_id,
            task: hit.task_id,
            note_id: hit.note_id.clone(),
            revision: hit.note_revision,
            claim: ContentDigest::sha256_bytes(hit.claim.as_bytes()),
            files: files(dep)?,
        })
    }

    fn matches(&self, c: &ProjectMemoryCandidate) -> bool {
        let note = &c.note;
        c.memory_id == self.id
            && c.superseded_by_revision.is_none()
            && note.task_id == self.task
            && note.id == self.note_id
            && note.revision == self.revision
            && plain_finding(note)
            && ContentDigest::sha256_bytes(note.text.as_bytes()) == self.claim
            && c.artifacts
                .iter()
                .flatten()
                .all(|v| *v == ProjectArtifactStatus::Verified)
            && note.evidence.len() == self.files.len()
            && files(&crate::execution::task_notes::reply_dependency(note)).as_ref()
                == Some(&self.files)
    }
}

#[derive(Clone)]
pub(in crate::actor) struct Pair {
    query: ProjectMemoryQuery,
    count: usize,
    selected: [(usize, Head); 2],
    current: Versions,
}

impl Pair {
    pub(in crate::actor) fn same_paths(&self, paths: &[String]) -> bool {
        self.current.len() == paths.len()
            && paths.iter().all(|p| self.current.contains_key(p))
            && paths.iter().collect::<BTreeSet<_>>().len() == paths.len()
    }
    /// Keep an existing watched judgement discoverable without copying
    /// private text into the comparison. Matching files do not imply a
    /// matching question. Never offer a creation beyond the ledger limit.
    fn inspect_local(&self, turn: &ActiveTurn, card: &mut serde_json::Value) -> bool {
        let notes = &turn.execution.task_notes;
        let full = notes.entries.len() >= agent_contracts::MAX_TASK_NOTES;
        let related: Vec<_> = notes
            .entries
            .iter()
            .filter(|n| {
                notes.attention(n) == agent_contracts::TaskNoteAttention::Watch
                    && plain_finding(n)
                    && files(&crate::execution::task_notes::reply_dependency(n)).as_ref()
                        == Some(&self.current)
            })
            .collect();
        if !full && related.is_empty() {
            return false;
        }
        if full {
            card["notes_full"] = json!(true);
        }
        card["watched_same_files"] = json!(related.len());
        card["inspect_local"] = match related.as_slice() {
            [one] => json!({"op":"list","id":one.id,"expected_revision":one.revision}),
            _ => json!({"op":"list"}),
        };
        card["optional"] = if full {
            json!(
                "Local notes are full. Inspect before deciding whether to revise one. Nothing was replaced."
            )
        } else {
            json!(
                "An existing watched finding used these file versions. Check whether it covers this question before saving another."
            )
        };
        true
    }

    /// Re-run the one bounded page query. Both records must still coexist
    /// on the same snapshot and be the exact observed publications.
    pub(in crate::actor) async fn confirm(
        &self,
        workspace: Option<&Workspace>,
        note: &TaskNote,
    ) -> AgentResult<()> {
        let stale = || {
            AgentError::InvalidRequest("The publications or the reviewed evidence changed. Compare current summaries and originals again.".into())
        };
        if files(&crate::execution::task_notes::reply_dependency(note)).as_ref()
            != Some(&self.current)
        {
            return Err(stale());
        }
        let workspace = workspace.ok_or_else(stale)?;
        let page = tokio::time::timeout(
            crate::actor::revalidation::REVALIDATION_TIMEOUT,
            workspace.search_project_notes_page(self.query.clone()),
        )
        .await
        .map_err(|_| stale())??;
        if page.matching != self.count
            || page.matches.len() != self.count
            || !self
                .selected
                .iter()
                .all(|(i, head)| page.matches.get(*i).is_some_and(|v| head.matches(v)))
        {
            return Err(stale());
        }
        Ok(())
    }

    fn from_page(
        query: ProjectMemoryQuery,
        page: &ProjectMemorySearch,
        deps: &[NoteReplyDependency],
    ) -> Option<Self> {
        let count = page.matches.len();
        if query.cursor.is_some()
            || !matches!(
                query.view,
                ProjectMemoryView::Full | ProjectMemoryView::Summary
            )
            || page.view != query.view
            || !page.advisory_only
            || page.truncated
            || page.matching != count
            || page.next_cursor.is_some()
            || page.lookahead.is_some()
            || !(2..=agent_contracts::MAX_PROJECT_MEMORY_HITS).contains(&count)
            || !page
                .page
                .as_ref()
                .is_some_and(|p| p.shown == count && p.matching == count && !p.has_more)
            || deps.len() != count
        {
            return None;
        }
        let eligible: Vec<_> = page
            .matches
            .iter()
            .zip(deps)
            .enumerate()
            .filter_map(|(i, (hit, d))| Some((i, Head::from_hit(hit, d)?)))
            .collect();
        let mut chosen = None;
        for (k, (i, a)) in eligible.iter().enumerate() {
            for (j, b) in eligible.iter().skip(k + 1) {
                if a.id == b.id || !a.files.keys().eq(b.files.keys()) {
                    continue;
                }
                // A third alternative is a reason to narrow the search,
                // never a licence to silently choose two sides.
                if chosen.is_some() {
                    return None;
                }
                let current = match (
                    current_and_applicable(&page.matches[*i]),
                    current_and_applicable(&page.matches[*j]),
                ) {
                    (true, true) if a.files == b.files => &a.files,
                    (true, false) if a.files != b.files => &a.files,
                    (false, true) if a.files != b.files => &b.files,
                    _ => return None,
                };
                chosen = Some(([(*i, a.clone()), (*j, b.clone())], current.clone()));
            }
        }
        let (selected, current) = chosen?;
        Some(Self {
            query,
            count,
            selected,
            current,
        })
    }
}

pub(super) struct Offer {
    pub(super) token: String,
    pub(super) digest: ContentDigest,
    pub(super) pair: Pair,
}

/// The original summary must still be visible. Permit at most four
/// subsequent whole reads. No hidden excerpts, mixed tools or child work.
fn reviewed(
    turn: &ActiveTurn,
    input: &ModelInput,
    visible: &[FileBodyWindow],
) -> Option<(Pair, bool)> {
    let [
        TurnFrameStep::AssistantToolCalls {
            calls,
            response_state: None,
            ..
        },
        TurnFrameStep::ToolResult {
            output,
            facts: Some(facts),
            ..
        },
        tail @ ..,
    ] = turn
        .turn_frame
        .steps
        .get(turn.project_recall.lesson_start..)?
    else {
        return None;
    };
    let [call] = calls.as_slice() else {
        return None;
    };
    if call.name != PROJECT_MEMORY_TOOL
        || call.id.is_empty()
        || call.id != output.call_id
        || !output.ok
        || output.tool_name != call.name
        || output.metadata["plain_findings"] != true
        || output.artifact_ref.is_some()
        || facts.may_mutate_workspace() != Some(false)
        || tail.len() > 2 * MAX_TASK_NOTE_SOURCES
    {
        return None;
    }
    let ProjectMemoryRequest::Search(query) =
        ProjectMemoryRequest::from_tool_arguments(&call.arguments).ok()?
    else {
        return None;
    };
    if query.limit < 2 || query.cursor.is_some() {
        return None;
    }
    let mut shown = input.turn_frame.steps.iter().filter_map(|s| match s {
        TurnFrameStep::ToolResult { output: o, .. } if o.call_id == call.id => Some(o),
        _ => None,
    });
    let sent = shown.next()?;
    if !sent.ok
        || sent.tool_name != call.name
        || sent.model_content != output.model_content
        || shown.next().is_some()
    {
        return None;
    }
    let page: ProjectMemorySearch = serde_json::from_str(&sent.model_content).ok()?;
    let pair = Pair::from_page(query, &page, facts.note_dependencies())?;
    if tail.is_empty() {
        return Some((pair, false));
    }
    let mut pending = BTreeSet::new();
    let mut used = BTreeSet::new();
    let mut originals = Versions::new();
    for step in tail {
        match step {
            TurnFrameStep::AssistantToolCalls {
                calls,
                response_state: None,
                ..
            } if pending.is_empty() && !calls.is_empty() => {
                for c in calls {
                    if c.name != "fs.read"
                        || c.id.is_empty()
                        || c.id == call.id
                        || !used.insert(&c.id)
                    {
                        return None;
                    }
                    pending.insert(&c.id);
                }
            }
            TurnFrameStep::ToolResult {
                output,
                facts: Some(f),
                disposition: ToolResultDisposition::PersistObservation,
                ..
            } if pending.remove(&output.call_id)
                && output.tool_name == "fs.read"
                && output.ok
                && output.artifact_ref.is_none()
                && f.may_mutate_workspace() == Some(false) =>
            {
                let w = admitted_file_window(output, f)?;
                let (sent, _) = unique_file_review_source(&input.turn_frame, &output.call_id)?;
                if !sent.ok
                    || sent.model_content != output.model_content
                    || !visible.contains(&w)
                    || !w.complete
                    || !w.covers_file
                    || originals
                        .insert(w.path, w.revision?.parse().ok()?)
                        .is_some()
                {
                    return None;
                }
            }
            _ => return None,
        }
    }
    (pending.is_empty() && originals == pair.current).then_some((pair, true))
}

impl RuntimeActor {
    pub(super) fn review_publications(
        &self,
        turn: &ActiveTurn,
        input: &ModelInput,
        visible: &[FileBodyWindow],
    ) -> Option<(ModelMessage, Option<Box<Offer>>)> {
        if !self.services.learning_review()
            || !self.guide_reply_available()
            || !input
                .tool_schemas
                .iter()
                .any(super::super::task_notes::offers_decision)
            || self.trial_room()?.0 < 2
        {
            return None;
        }
        let (pair, ready) = reviewed(turn, input, visible)?;
        let [(i, a), (j, b)] = &pair.selected;
        let same_text = a.claim == b.claim;
        let same_files = a.files == b.files;
        let mut card = json!({"rows_from_one":[i+1,j+1],"same_wording":same_text,
            "same_cited_files":same_files,"paths":pair.current.keys().collect::<Vec<_>>()});
        let offer = if same_text && same_files {
            if ready {
                return None;
            }
            card["optional"] = json!(
                "Repeated wording and file versions are not independent support. Check the originals before reusing either. No extra copy needed."
            );
            None
        } else if ready && pair.inspect_local(turn, &mut card) {
            let list_available = input.tool_schemas.iter().any(|s| {
                s.name == "task.notes"
                    && s.input_schema["properties"]["op"]["enum"]
                        .as_array()
                        .is_some_and(|ops| ops.iter().any(|v| v == "list"))
            });
            if !list_available {
                return None;
            }
            card["tool"] = json!(
                self.services
                    .model_transport()
                    .model_tool_name("task.notes")
            );
            None
        } else if ready {
            let token = super::guide::management::fresh_token();
            card["optional"] = json!(
                "If useful, copy decision including candidate and add the four fields. Describe the originals, limits and rejected alternative. Private save only. Call alone now or skip."
            );
            card["tool"] = json!(
                self.services
                    .model_transport()
                    .model_tool_name("task.notes")
            );
            card["decision"] = json!({"op":"decision","scope":"sources","expected_revision":0,"candidate":token,
                "evidence_paths":pair.current.keys().collect::<Vec<_>>()});
            card.as_object_mut()?.remove("paths");
            card["add"] = json!(["id", "text", "applies_when", "rejected"]);
            Some(Box::new(Offer {
                token,
                pair,
                digest: ContentDigest::sha256_bytes(card.to_string().as_bytes()),
            }))
        } else {
            card["optional"] = if same_files {
                json!(
                    "Different wording on the same versions need not conflict. Check each original and the conditions before deciding."
                )
            } else {
                json!(
                    "The cited file versions differ. Check current originals before keeping, separating or revising a conclusion."
                )
            };
            None
        };
        if card.to_string().len() > 768 {
            return None;
        }
        Some((super::learning::message("publication_review", card)?, offer))
    }
}
