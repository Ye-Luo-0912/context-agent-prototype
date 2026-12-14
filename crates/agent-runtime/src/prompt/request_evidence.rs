//! Select progress rows using the bytes of this assembly only. Never mutate
//! the execution ledger or the freshness inputs used for body restoration.
use super::{ProtocolBodyAssemblyStats, ProtocolBodyRow};
use crate::execution::{
    ExecutionState, ResourceFactKind,
    body_cache::{MAX_PROTOCOL_BODY_TOTAL_BYTES, compact_whole_read},
    task_notes::{TaskNotePriority, TaskNoteQuery, task_note_priority},
};
use agent_contracts::{
    ContentDigest, EvidenceValidity, FileBodyWindow, ResourceFreshness, TaskProgressView,
    TurnFrame, TurnFrameStep,
};

/// The note assessment owns the change signal. Similar-looking files and
/// unrelated old failures do not compete with a specifically named judgment.
pub(super) fn changed_paths<'a>(progress: &'a TaskProgressView, directive: &str) -> Vec<&'a str> {
    if !progress
        .task_notes
        .iter()
        .any(|r| !r.changed_resources.is_empty())
    {
        return Vec::new();
    }
    let query = TaskNoteQuery::new(directive);
    let named: Vec<_> = progress
        .task_notes
        .iter()
        .map(|r| &r.note)
        .filter(|n| query.names(n))
        .collect();
    let mut selected = Vec::new();
    for row in &progress.task_notes {
        if row.changed_resources.is_empty() {
            continue;
        }
        let priority = task_note_priority(&row.note, &named);
        for path in &row.changed_resources {
            if priority != TaskNotePriority::Background
                || crate::execution::references_document(directive, path)
                || (named.is_empty() && query.concerns_claim(&row.note, false))
            {
                selected.push((priority, path.as_str()));
            }
        }
    }
    selected.sort_by_key(|(p, _)| std::cmp::Reverse(*p));
    let mut paths = Vec::new();
    for (_, path) in selected {
        if !paths.contains(&path) {
            paths.push(path);
        }
        if paths.len() == agent_contracts::MAX_TASK_NOTE_SOURCES {
            break;
        }
    }
    paths
}

pub(super) struct RequestEvidence {
    pub operational: Vec<String>,
    pub checked: Vec<String>,
    pub changed: Vec<String>,
    pub missing: Vec<String>,
    pub other_missing: Vec<String>,
}

impl RequestEvidence {
    pub fn project(
        state: &ExecutionState,
        progress: &TaskProgressView,
        turn: &TurnFrame,
        restored: &[ProtocolBodyRow],
        stats: &ProtocolBodyAssemblyStats,
    ) -> Option<Self> {
        if progress.workspace_revision != state.workspace_revision {
            return None;
        }
        let changes = changed_paths(progress, &turn.user_message);
        let rows = state.current_evidence_rows().collect::<Vec<_>>();
        // A different snapshot or a caller-provided filtered projection must
        // not acquire additional facts by positional association.
        if !rows
            .iter()
            .take(6)
            .map(|row| ExecutionState::evidence_summary(row))
            .eq(progress.operational_evidence.iter().cloned())
        {
            return None;
        }
        let whole = verified_whole_windows(state, turn, restored, stats, &changes);
        if whole.is_empty() && changes.is_empty() {
            return None;
        }
        let mut compacted = Vec::new();
        let mut operational = Vec::new();
        let mut changed = Vec::new();
        for (age, row) in rows.into_iter().enumerate() {
            let mut priority = 0;
            let mut brief = None;
            let mut important = false;
            if let EvidenceValidity::Resource { path, digest } = &row.validity {
                important = changes.contains(&path.as_str());
                if age >= 6 && !important {
                    continue;
                }
                if crate::execution::references_document(&turn.user_message, path) {
                    priority = 1;
                }
                if row.key == format!("fs.read:{path}")
                    && let [window] = row.coverage.as_slice()
                    && window.path == *path
                    && window.revision.as_ref() == Some(digest)
                    && whole.contains(&window)
                {
                    compacted.push(format!("{path}@{digest}"));
                    brief = Some(format!(
                        "{}: current full text @ world={}",
                        row.key, row.observed_world_revision
                    ));
                    priority = -1;
                }
            } else if age >= 6 {
                continue;
            }
            let text = brief.unwrap_or_else(|| ExecutionState::evidence_summary(row));
            if important {
                changed.push(text);
            } else {
                operational.push((priority, text));
            }
        }
        // The bounded renderer takes the tail first. Within a tier prefer
        // recent observations. Changed rows share the existing six slots.
        changed.truncate(6);
        changed.reverse();
        operational.reverse();
        operational.sort_by_key(|(priority, _)| *priority);
        let omit = operational.len().saturating_sub(6 - changed.len());
        let operational = operational
            .into_iter()
            .skip(omit)
            .map(|(_, text)| text)
            .collect();
        // A path may have left the six operational rows. Its separate
        // checked identity must not refill the space with the same digest.
        let brief: Vec<_> = whole
            .iter()
            .filter_map(|w| Some((format!("{}@{}", w.path, w.revision.as_deref()?), &w.path)))
            .collect();
        let mut checked = Vec::new();
        for identity in &progress.checked_files {
            if compacted.contains(identity) {
                continue;
            }
            if let Some((_, path)) = brief.iter().find(|(key, _)| key == identity) {
                checked.push(format!("{path} (current full text)"));
            } else {
                checked.push(identity.clone());
            }
        }
        let (missing, other_missing) = progress
            .missing_files
            .iter()
            .cloned()
            .partition(|path| changes.contains(&path.as_str()));
        Some(Self {
            operational,
            checked,
            changed,
            missing,
            other_missing,
        })
    }
}

fn verified_whole_windows<'a>(
    state: &ExecutionState,
    turn: &TurnFrame,
    restored: &[ProtocolBodyRow],
    stats: &'a ProtocolBodyAssemblyStats,
    changes: &[&str],
) -> Vec<&'a FileBodyWindow> {
    let mut whole = Vec::new();
    // With two versions in view, the current digest is the disambiguator.
    let candidates: Vec<_> = stats
        .file_body_windows
        .iter()
        .filter(|w| {
            w.complete
                && w.covers_file
                && w.start_line == Some(1)
                && !changes.contains(&w.path.as_str())
                && state.fact_for(&w.path).is_some_and(|fact| {
                    fact.freshness == ResourceFreshness::Fresh
                        && fact.kind == ResourceFactKind::FileBody
                        && Some(&fact.digest) == w.revision.as_ref()
                })
                && !stats
                    .file_body_windows
                    .iter()
                    .any(|other| other.path == w.path && other.revision != w.revision)
        })
        .collect();
    if candidates.is_empty() {
        return whole;
    }
    let mut remaining = MAX_PROTOCOL_BODY_TOTAL_BYTES;
    for step in turn.steps.iter().rev() {
        let TurnFrameStep::ToolResult {
            output,
            facts: Some(facts),
            ..
        } = step
        else {
            continue;
        };
        if output.tool_name != "fs.read" || !output.ok || output.model_content.len() > remaining {
            continue;
        }
        let [touch] = facts.resource_touches() else {
            continue;
        };
        let Some(window) = agent_contracts::file_read_window_from_output(output, touch) else {
            continue;
        };
        let Some(candidate) = candidates.iter().copied().find(|w| *w == &window) else {
            continue;
        };
        if whole.contains(&candidate) {
            continue;
        }
        remaining -= output.model_content.len();
        if compact_whole_read(candidate, &output.model_content).is_some() {
            whole.push(candidate);
        }
    }
    // Raw restored bytes have a separate aggregate cap in the assembler.
    for row in restored {
        let Some(window) = row.window.as_ref() else {
            continue;
        };
        let Some(candidate) = candidates.iter().copied().find(|w| *w == window) else {
            continue;
        };
        let Some(revision) = window.revision.as_deref() else {
            continue;
        };
        if !whole.contains(&candidate)
            && row.identity == format!("{}@{revision}", window.path)
            && window.end_line == Some(row.body.lines().count().max(1) as u32)
            && ContentDigest::sha256_bytes(row.body.as_bytes()).to_string() == revision
        {
            whole.push(candidate);
        }
    }
    whole
}
