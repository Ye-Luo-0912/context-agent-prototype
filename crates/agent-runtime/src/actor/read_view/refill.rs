//! Optional, turn-local candidates. Quoted input values help locate lines,
//! never establish file identity, version, scope, or verification.
use super::{ActiveTurn, FileBodyWindow, TurnFrameStep, accepted_window, ranges};
use crate::execution::body_cache::{compact_whole_read, covers_read_window};
use agent_contracts::{TurnFrame, path_exactly_in_directive};
use std::collections::{BTreeMap, BTreeSet};

/// Keep the latest batch and every still-visible draft. In particular the
/// parent may ask for another read *after* drafting the proposed answer.
pub(in crate::actor) fn keep_tail(tail: &TurnFrame, holding: bool) -> Option<usize> {
    let mut groups = 0;
    let mut keep = 1;
    for step in tail.steps.iter().rev() {
        match step {
            TurnFrameStep::AssistantToolCalls {
                calls,
                content,
                response_state: None,
            } => {
                groups += 1;
                if holding && calls.is_empty() && !content.is_empty() {
                    keep = groups;
                } else if !content.is_empty()
                    || calls.is_empty()
                    || calls.iter().any(|c| c.name != "fs.read")
                {
                    return None;
                }
            }
            TurnFrameStep::ToolResult {
                output,
                facts: Some(facts),
                ..
            } => {
                super::admitted_file_window(output, facts)?;
            }
            _ => return None,
        }
    }
    (groups > 0).then_some(keep)
}

fn literals(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split('"').skip(1).step_by(2).filter_map(|word| {
        let s = word.trim();
        (s.len() >= 2
            && s.len() <= 64
            && s.chars().any(char::is_alphabetic)
            && s.chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.')))
        .then(|| s.to_lowercase())
    })
}

// Require multiple distinct, locally unique matches in a single neighborhood.
// No best-guess tie breaking between widely separated matches.
fn neighborhood(raw: &str, query: &BTreeSet<String>) -> Option<(u32, u32)> {
    let mut hits = BTreeMap::new();
    let mut last = 0;
    for (i, line) in raw.lines().enumerate() {
        last = i as u32 + 1;
        for value in literals(line).filter(|s| query.contains(s)) {
            hits.entry(value).and_modify(|n| *n = 0).or_insert(last);
        }
    }
    let unique: Vec<_> = hits.values().copied().filter(|n| *n > 0).collect();
    if unique.len() < 2 {
        return None;
    }
    let lo = unique.iter().min()?.saturating_sub(2).max(1);
    let hi = unique.iter().max()?.saturating_add(6).min(last);
    (hi - lo < 16 && hi - lo + 1 < last).then_some((lo, hi))
}

pub(in crate::actor) fn improves(
    before: &[FileBodyWindow],
    after: &[FileBodyWindow],
    missing: &[&FileBodyWindow],
    excerpts: &[FileBodyWindow],
) -> bool {
    let covers = |w: &FileBodyWindow| after.iter().any(|r| covers_read_window(r, w));
    before.iter().all(&covers) && (missing.iter().any(|w| covers(w)) || excerpts.iter().any(covers))
}

impl super::RuntimeActor {
    pub(in crate::actor) fn refill_excerpts(
        &self,
        turn: &ActiveTurn,
        frame: &mut TurnFrame,
        original: &[FileBodyWindow],
        missing: &[&FileBodyWindow],
        keep: usize,
    ) -> Vec<FileBodyWindow> {
        let mut added = Vec::new();
        let Some(task) = self.state.task_id.and_then(|id| self.state.tasks.get(id)) else {
            return added;
        };
        let (directive, _) = turn.verification_directives(task);
        if directive.len() > 8192 {
            return added;
        }
        let query: BTreeSet<_> = literals(directive).take(64).collect();
        if query.len() < 2 {
            return added;
        }
        let mut protected = turn
            .execution
            .validation_source_paths(&task.anchor.validation_checks, turn.model_round);
        for old in frame.steps.iter().filter_map(accepted_window) {
            if missing
                .iter()
                .any(|w| old.path == w.path && old.revision != w.revision)
            {
                protected.push(old.path);
            }
        }
        let Some(end) = frame
            .steps
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, s)| matches!(s, TurnFrameStep::AssistantToolCalls { .. }))
            .nth(keep - 1)
            .map(|(index, _)| index)
        else {
            return added;
        };
        let mut considered = BTreeSet::new();
        for step in frame.steps[..end].iter_mut().rev().take(128) {
            let Some(w) = accepted_window(step) else {
                continue;
            };
            if !w.covers_file
                || !missing
                    .iter()
                    .any(|m| m.path == w.path && m.revision == w.revision)
                || path_exactly_in_directive(directive, &w.path)
                || path_exactly_in_directive(&task.anchor.next_action, &w.path)
                || protected.contains(&w.path)
                || turn
                    .execution
                    .task_notes
                    .entries
                    .iter()
                    .any(|n| crate::execution::task_notes::source_paths(n).any(|p| p == w.path))
                || !considered.insert(w.path.clone())
            {
                continue;
            }
            let TurnFrameStep::ToolResult { output, .. } = step else {
                continue;
            };
            if output.model_content.len() < 2048
                || output.model_content.len()
                    > crate::execution::body_cache::MAX_PROTOCOL_BODY_BYTES
            {
                continue;
            }
            let Some(raw) = compact_whole_read(&w, &output.model_content) else {
                continue;
            };
            let Some((lo, hi)) = neighborhood(&raw, &query) else {
                continue;
            };
            let wanted = FileBodyWindow {
                start_line: Some(lo),
                end_line: Some(hi),
                covers_file: false,
                ..w.clone()
            };
            if original.iter().any(|r| covers_read_window(r, &wanted)) {
                continue;
            }
            let Some(text) = ranges::excerpt(output, &w, &wanted).filter(|t| t.len() <= 1536)
            else {
                continue;
            };
            output.model_content = text;
            output.metadata["start_line"] = serde_json::json!(lo);
            output.metadata["end_line"] = serde_json::json!(hi);
            output.metadata["covers_file"] = serde_json::json!(false);
            added.push(wanted);
            if added.len() == 2 {
                break;
            }
        }
        added
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excerpts_require_distinct_local_matches_and_save_space() {
        let keys = literals(r#"["blue","gold"]"#).collect();
        let pair = "\"blue\"\r\n\"gold\"";
        assert_eq!(
            neighborhood(&format!("{}{pair}\n", "x\n".repeat(20)), &keys),
            Some((19, 22))
        );
        assert_eq!(neighborhood(pair, &keys), None);
        assert_eq!(
            neighborhood(&format!("{pair}\n\"blue\"\n{}", "x\n".repeat(20)), &keys),
            None
        );
        assert_eq!(
            neighborhood(&format!("\"blue\"\n{}\"gold\"", "x\n".repeat(20)), &keys),
            None
        );
    }

    #[test]
    fn restoring_a_gap_cannot_displace_or_shrink_an_original_page() {
        let first = FileBodyWindow {
            path: "a".into(),
            revision: Some("v".into()),
            complete: true,
            start_line: Some(1),
            end_line: Some(10),
            covers_file: true,
        };
        let gap = FileBodyWindow {
            path: "b".into(),
            ..first.clone()
        };
        let part = FileBodyWindow {
            start_line: Some(4),
            covers_file: false,
            ..gap.clone()
        };
        let a = std::slice::from_ref(&first);
        let b = std::slice::from_ref(&gap);
        assert!(!improves(a, b, &[&gap], &[]));
        assert!(!improves(
            a,
            &[
                FileBodyWindow {
                    covers_file: false,
                    ..first.clone()
                },
                gap.clone()
            ],
            &[&gap],
            &[]
        ));
        let next = [first.clone(), part.clone()];
        assert!(!improves(a, &next, &[&gap], &[]));
        assert!(improves(a, &next, &[&gap], &[part]));
        let replaced = [
            first.clone(),
            FileBodyWindow {
                revision: Some("other".into()),
                ..gap.clone()
            },
        ];
        assert!(!improves(a, &replaced, &[&gap], &[]));
    }
}
