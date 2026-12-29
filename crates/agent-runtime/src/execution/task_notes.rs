//! Task-local notes retain exact historical observations across context
//! compaction. Current source checks are ephemeral and never authorize work.
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::panic::AssertUnwindSafe;

use agent_contracts::{
    ArtifactLocator, ContentDigest, MAX_RESOURCE_TOUCHES, MAX_TASK_NOTE_SOURCES,
    MAX_TASK_NOTE_TEXT, MAX_TASK_NOTES, ResourceKey, ResourceVersionOracle, RunId, TaskId,
    TaskNote, TaskNoteApplicability, TaskNoteAttention, TaskNoteCoverage, TaskNoteEvidence,
    TaskNoteKind, TaskNoteScope, TaskNoteValidity, TaskNoteView, ToolFailureClass,
    ToolResultDisposition, TurnFrame, TurnFrameStep, TurnId, bounded_text_chars,
    canonical_workspace_relative_path, resource_path_has_exact_identity,
};
use futures_util::FutureExt as _;
use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use super::freshness::{ResourceRevisionChecks, check_resource_revisions_until};
use super::state::path_mentioned_in_query;

pub(crate) mod guide_history;
pub(crate) mod guide_learning;
pub(crate) mod guide_outcomes;
pub(crate) mod hypotheses;
pub(crate) mod observations;

const MAX_SOURCE_SUMMARY: usize = 200;
// Enough to check every source of a single explicit note lookup.
const MAX_NOTE_SOURCE_CHECKS: usize = MAX_TASK_NOTE_SOURCES * MAX_RESOURCE_TOUCHES;
const MAX_PREVIOUS_REVISIONS_PER_NOTE: usize = 2;
const MAX_NOTE_HISTORY_BYTES: usize = 32 * 1024;

pub(crate) struct TaskNoteQuery {
    text: String,
    terms: BTreeSet<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum TaskNotePriority {
    Background,
    Related,
    Named,
}

/// A secondary key used only for notes competing for optional space.
#[derive(Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum NotePreference {
    Background,
    #[default]
    Auto,
    Watch,
    Focus,
    Resume(std::cmp::Reverse<usize>),
    Requested(Option<std::cmp::Reverse<usize>>),
}

pub(crate) struct EarlierTaskNote {
    pub(crate) id: String,
    pub(crate) revision: u64,
    pub(crate) directive_revision: u64,
    pub(crate) claim: String,
}

pub(crate) fn mentions_note_id(text: &str, id: &str) -> bool {
    text.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '-' || ch == '_'))
        .any(|token| token.eq_ignore_ascii_case(id))
}

impl TaskNoteQuery {
    pub(crate) fn new(query: &str) -> Self {
        let text = query.to_lowercase().replace('\\', "/");
        let terms = text
            .split(|ch: char| !ch.is_alphanumeric())
            .filter(|term| term.len() >= 3)
            .map(str::to_owned)
            .collect();
        Self { text, terms }
    }

    pub(crate) fn relevance(&self, note: &TaskNote) -> (bool, u8, usize) {
        let claim = note.text.to_lowercase();
        let terms = claim
            .split(|ch: char| !ch.is_alphanumeric())
            .filter(|term| self.terms.contains(*term))
            .collect::<BTreeSet<_>>();
        (
            self.names(note),
            source_paths(note)
                .map(|path| {
                    let path = path.to_lowercase();
                    if path.contains('/') && self.text.contains(&path) {
                        2
                    } else {
                        u8::from(path_mentioned_in_query(&self.text, &path))
                    }
                })
                .max()
                .unwrap_or(0),
            terms.len(),
        )
    }

    pub(crate) fn names(&self, note: &TaskNote) -> bool {
        mentions_note_id(&self.text, &note.id)
    }

    /// Reuse the history tokenizer without requiring a superseded revision.
    /// A distinct business identifier is stronger than a shared topic.
    pub(crate) fn concerns_claim(&self, note: &TaskNote, implicit_followup: bool) -> bool {
        let claim = note.text.to_lowercase();
        let mut ids = business_ids(&self.text).peekable();
        if ids.peek().is_some() && business_ids(&claim).next().is_some() {
            return ids.any(|id| business_ids(&claim).any(|other| id == other));
        }
        if ids.peek().is_none()
            && implicit_followup
            && (self
                .text
                .split(|ch: char| !ch.is_ascii_alphanumeric())
                .any(|w| matches!(w, "it" | "they" | "them"))
                || ["这批", "这项", "这件", "这笔", "它", "接手", "接下来"]
                    .iter()
                    .any(|cue| self.text.contains(cue)))
        {
            return true;
        }
        let mut subject = history_terms(&self.text);
        subject.retain(|term| {
            !matches!(
                term.as_str(),
                "now"
                    | "latest"
                    | "today"
                    | "still"
                    | "actual"
                    | "currently"
                    | "current"
                    | "当前"
                    | "目前"
                    | "最新"
                    | "今天"
                    | "现行"
            )
        });
        let terms = history_terms(&claim);
        let mut same = subject.intersection(&terms);
        same.next().is_some() && (implicit_followup || same.next().is_some())
    }
}

// Business identifiers are compared as complete tokens. Their number and
// prefix must stay together even when the surrounding sentence is not Latin.
fn business_ids(text: &str) -> impl Iterator<Item = &str> {
    text.split(|ch: char| !(ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_')))
        .map(|word| word.trim_matches(['-', '_']))
        .filter(|word| {
            word.bytes().any(|ch| ch.is_ascii_alphabetic())
                && word.bytes().any(|ch| ch.is_ascii_digit())
                && (word.contains(['-', '_'])
                    || word.bytes().filter(u8::is_ascii_digit).count() >= 2)
        })
}

// Function and recall words do not distinguish the subject of a prior judgment.
const HISTORY_STOP_WORDS: &[&str] = &[
    "and",
    "are",
    "can",
    "check",
    "could",
    "current",
    "did",
    "does",
    "earlier",
    "failed",
    "failure",
    "for",
    "from",
    "had",
    "has",
    "how",
    "into",
    "investigation",
    "its",
    "not",
    "note",
    "notes",
    "our",
    "previous",
    "reconsider",
    "reopen",
    "resume",
    "revisit",
    "should",
    "that",
    "the",
    "then",
    "this",
    "was",
    "were",
    "what",
    "when",
    "where",
    "which",
    "why",
    "with",
    "would",
];

fn history_word(word: &str) -> Option<&str> {
    if word.chars().count() < 3 || HISTORY_STOP_WORDS.binary_search(&word).is_ok() {
        return None;
    }
    // Light inflection handling lets an observation and the follow-up use
    // different tenses without expanding to unrelated word prefixes.
    Some(
        ["ing", "ed", "s"]
            .into_iter()
            .find_map(|suffix| {
                word.strip_suffix(suffix)
                    .filter(|stem| stem.is_ascii() && stem.len() >= 4)
            })
            .unwrap_or(word),
    )
}

pub(crate) fn history_terms(text: &str) -> BTreeSet<String> {
    let cjk = |ch: char| {
        !ch.is_ascii()
            && agent_contracts::query_fragment_uses_substring(ch.encode_utf8(&mut [0; 4]))
    };
    let mut terms = BTreeSet::new();
    for token in agent_contracts::tokenize_query(text) {
        for word in token.split(cjk).filter_map(history_word) {
            terms.insert(word.to_owned());
            if terms.len() >= agent_contracts::search::MAX_QUERY_TOKENS {
                return terms;
            }
        }
        if !token.is_ascii() {
            for (a, b) in token.chars().zip(token.chars().skip(1)) {
                if cjk(a) && cjk(b) {
                    let term = String::from_iter([a, b]);
                    const COMMON: &[&str] = &[
                        "这个", "那个", "之前", "现在", "我们", "是否", "什么", "当时", "需要",
                        "怎么", "如何", "问题", "检查", "上次", "这次", "为什", "条件", "可以",
                    ];
                    if !COMMON.contains(&term.as_str()) {
                        terms.insert(term);
                    }
                }
                if terms.len() >= agent_contracts::search::MAX_QUERY_TOKENS {
                    return terms;
                }
            }
        }
        if terms.len() >= agent_contracts::search::MAX_QUERY_TOKENS {
            break;
        }
    }
    terms
}

pub(crate) fn task_note_priority(note: &TaskNote, named: &[&TaskNote]) -> TaskNotePriority {
    if named.is_empty() {
        return TaskNotePriority::Background;
    }
    if named.iter().any(|row| row.id == note.id) {
        return TaskNotePriority::Named;
    }
    // A source-bound finding can give the model a reason to revisit the
    // selected claim. A link is an exact note reference or shared path.
    // Applicability and source validity are still evaluated separately.
    if matches!(
        note.kind,
        TaskNoteKind::Finding | TaskNoteKind::Failure | TaskNoteKind::Hypothesis
    ) && note
        .basis
        .as_ref()
        .is_some_and(|basis| basis.scope == TaskNoteScope::Sources)
        && source_paths(note).next().is_some()
        && named.iter().any(|row| {
            mentions_note_id(&note.text, &row.id)
                || source_paths(row).any(|path| source_paths(note).any(|other| path == other))
        })
    {
        return TaskNotePriority::Related;
    }
    TaskNotePriority::Background
}

pub(crate) fn note_applicability(
    note: &TaskNote,
    directive_revision: u64,
) -> TaskNoteApplicability {
    if note
        .basis
        .as_ref()
        .is_some_and(|basis| basis.scope == TaskNoteScope::Sources)
    {
        TaskNoteApplicability::SourceBound
    } else if directive_revision == note.directive_revision {
        TaskNoteApplicability::CurrentTask
    } else {
        TaskNoteApplicability::InstructionChanged
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Attention {
    revision: u64,
    mode: TaskNoteAttention,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskNotes {
    #[serde(default, skip_serializing_if = "guide_learning::Holds::is_empty")]
    pub(crate) guide_learning: guide_learning::Holds,
    #[serde(default, skip_serializing_if = "guide_outcomes::History::is_empty")]
    pub(crate) guide_outcomes: guide_outcomes::History,
    #[serde(
        default,
        skip_serializing_if = "guide_outcomes::methods::calibration::Reviews::is_empty"
    )]
    pub(crate) guide_reviews: guide_outcomes::methods::calibration::Reviews,
    #[serde(default, skip_serializing_if = "guide_history::Preferences::is_empty")]
    pub(crate) guide_preferences: guide_history::Preferences,
    #[serde(default, skip_serializing_if = "guide_history::History::is_empty")]
    pub(crate) guide_history: guide_history::History,
    #[serde(default, skip_serializing_if = "observations::History::is_empty")]
    pub(crate) rule_history: observations::History,
    #[serde(default)]
    pub(crate) entries: Vec<TaskNote>,
    /// Superseded versions are excluded from active-source checks and views.
    #[serde(default, skip_serializing_if = "VecDeque::is_empty")]
    previous_revisions: VecDeque<TaskNote>,
    // Preferences belong to the owning task, never to TaskNote itself.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    attention: BTreeMap<String, Attention>,
    #[serde(skip)]
    pub(crate) attention_enabled: bool,
    /// One continuation's ordered selection, derived from TaskAnchor.
    #[serde(skip)]
    pub(crate) resume_order: Vec<agent_contracts::TaskResumeNote>,
    #[serde(skip)]
    source_checks: HashMap<String, Option<String>>,
    // Rebuilt from public task records at the start of each decision.
    // This is neither retained state nor an authorization or validity flag.
    #[serde(skip)]
    pub(crate) hypotheses: Option<hypotheses::Group>,
}

impl TaskNotes {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
            && self.attention.is_empty()
            && self.rule_history.is_empty()
            && self.guide_history.is_empty()
            && self.guide_learning.is_empty()
            && self.guide_preferences.is_empty()
            && self.guide_outcomes.is_empty()
            && self.guide_reviews.is_empty()
    }

    pub(crate) fn attention(&self, note: &TaskNote) -> TaskNoteAttention {
        self.attention
            .get(&note.id)
            .filter(|entry| entry.revision == note.revision)
            .map(|entry| entry.mode)
            .unwrap_or_default()
    }

    pub(crate) fn set_attention(&mut self, note: &TaskNote, mode: TaskNoteAttention) {
        debug_assert_eq!(self.get(&note.id), Some(note));
        if mode == TaskNoteAttention::Focus {
            self.attention
                .retain(|_, entry| entry.mode != TaskNoteAttention::Focus);
        }
        if mode == TaskNoteAttention::Auto {
            self.attention.remove(&note.id);
        } else {
            self.attention.insert(
                note.id.clone(),
                Attention {
                    revision: note.revision,
                    mode,
                },
            );
        }
    }

    pub(crate) fn uses_attention(&self) -> bool {
        self.attention_enabled && (!self.attention.is_empty() || !self.resume_order.is_empty())
    }

    pub(crate) fn has_watches(&self) -> bool {
        self.attention_enabled
            && self
                .attention
                .values()
                .any(|a| a.mode == TaskNoteAttention::Watch)
    }

    /// Only rank the otherwise optional background pool. Explicit note,
    /// source and subject references keep the original selection rules.
    pub(crate) fn preference(&self, note: &TaskNote, query: &TaskNoteQuery) -> NotePreference {
        if !self.uses_attention() {
            return NotePreference::Auto;
        }
        let link = self
            .resume_order
            .iter()
            .enumerate()
            .find(|(_, link)| link.id == note.id);
        if link.is_some_and(|(_, link)| link.revision != note.revision) && !query.names(note) {
            return NotePreference::Background;
        }
        let rank = link
            .filter(|(_, link)| link.revision == note.revision)
            .map(|(rank, _)| Reverse(rank));
        // Explicit subjects still outrank unrelated handoff notes. Several
        // notes about the very same file can share the subject match.
        if query.names(note) || query.relevance(note).1 > 0 || query.concerns_claim(note, false) {
            return NotePreference::Requested(rank);
        }
        if let Some(rank) = rank
            && matches!(
                self.attention(note),
                TaskNoteAttention::Auto | TaskNoteAttention::Focus
            )
        {
            return NotePreference::Resume(rank);
        }
        match self.attention(note) {
            TaskNoteAttention::Auto => NotePreference::Auto,
            TaskNoteAttention::Focus => NotePreference::Focus,
            TaskNoteAttention::Background => NotePreference::Background,
            TaskNoteAttention::Watch => NotePreference::Watch,
        }
    }

    pub(crate) fn clear_checks(&mut self) {
        self.source_checks.clear();
    }

    pub(crate) fn has_resources(&self) -> bool {
        self.entries
            .iter()
            .any(|note| source_paths(note).next().is_some())
    }

    pub(crate) fn has_resources_for_query(&self, query: &str) -> bool {
        if self.has_resources() {
            return true;
        }
        if self.previous_revisions.is_empty() {
            return false;
        }
        let query = TaskNoteQuery::new(query);
        self.previous_revisions
            .iter()
            .any(|note| query.names(note) && source_paths(note).next().is_some())
            || self
                .history_match(&query)
                .is_some_and(|(_, old)| source_paths(old).next().is_some())
    }

    /// Return at most one history entry. Current claims compete with old
    /// ones so a good match to the head alone never resurrects a former
    /// judgment. A literal identifier also competes across the whole scope.
    pub(crate) fn history_match(&self, query: &TaskNoteQuery) -> Option<(&TaskNote, &TaskNote)> {
        if self.previous_revisions.is_empty() {
            return None;
        }
        let mut ids = BTreeSet::new();
        for id in business_ids(&query.text) {
            if !self
                .entries
                .iter()
                .any(|note| note.id.eq_ignore_ascii_case(id))
            {
                ids.insert(id);
                if ids.len() > 1 {
                    return None;
                }
            }
        }
        let mut terms = history_terms(&query.text);
        // Do not let the pieces of an unrecognized or partial label count
        // as lexical evidence. Independent subject words remain usable.
        for id in &ids {
            for term in history_terms(id) {
                terms.remove(&term);
            }
        }
        if ids.is_empty() && terms.len() < 2 {
            return None;
        }
        let explicit = self.entries.iter().any(|note| query.names(note));
        let failure_query = query.terms.contains("failed")
            || query.terms.contains("failure")
            || query.text.contains("失败");
        let mut matches = Vec::new();
        for head in self
            .entries
            .iter()
            .filter(|note| !explicit || query.names(note))
        {
            for note in std::iter::once(head).chain(self.earlier_revisions(&head.id)) {
                let literal = !ids.is_empty() && {
                    let claim = note.text.to_ascii_lowercase();
                    business_ids(&claim).any(|id| ids.contains(id))
                };
                let overlap = history_terms(&note.text).intersection(&terms).count();
                if literal || overlap >= 2 {
                    let failure = literal && failure_query && note.kind == TaskNoteKind::Failure;
                    matches.push(((literal, failure, overlap), head, note));
                }
            }
        }
        matches.sort_unstable_by_key(|(score, _, _)| Reverse(*score));
        let &(rank, head, note) = matches.first()?;
        if head.revision == note.revision
            || matches[1..].iter().any(|&(other, owner, _)| {
                other == rank
                    || (other.0 == rank.0
                        && owner.id != head.id
                        && (rank.0 || rank.2.saturating_sub(other.2) < 2))
            })
        {
            return None;
        }
        Some((head, note))
    }

    /// Add the current round's file checks, then spend at most one note's
    /// allowance on additional paths. Check relevant, applicable notes
    /// first so an older finding can be considered for the next request.
    pub(crate) async fn check_sources(
        &mut self,
        oracle: &dyn ResourceVersionOracle,
        mut checks: ResourceRevisionChecks,
        query: &str,
        directive_revision: u64,
        deadline: Instant,
    ) {
        if self.entries.is_empty() {
            return;
        }
        let query = TaskNoteQuery::new(query);
        let selected = self.history_match(&query);
        let mut named = self
            .entries
            .iter()
            .filter(|note| query.names(note))
            .collect::<Vec<_>>();
        let explicit = !named.is_empty();
        if named.is_empty()
            && let Some((head, _)) = selected
        {
            named.push(head);
        }
        let mut candidates = self.entries.iter().rev().collect::<Vec<_>>();
        candidates.sort_by_cached_key(|note| {
            let attention = if named.is_empty() {
                self.preference(note, &query)
            } else {
                NotePreference::Auto
            };
            Reverse((
                hypotheses::priority(self.hypotheses.as_ref(), note, &named),
                attention,
                note_applicability(note, directive_revision)
                    != TaskNoteApplicability::InstructionChanged,
                query.relevance(note),
            ))
        });
        let split = candidates.partition_point(|note| named.iter().any(|head| head.id == note.id));
        let (heads, remaining) = candidates.split_at(split);
        let history = selected.iter().map(|(_, old)| *old).chain(
            heads
                .iter()
                .filter(|_| explicit)
                .flat_map(|head| self.earlier_revisions(&head.id)),
        );
        let mut seen = HashSet::new();
        let pending = heads
            .iter()
            .copied()
            .chain(history)
            .chain(remaining.iter().copied())
            .flat_map(source_paths)
            .filter(|path| {
                !checks.contains_key(*path)
                    && !self.source_checks.contains_key(*path)
                    && seen.insert(*path)
            })
            .take(MAX_NOTE_SOURCE_CHECKS)
            .map(str::to_owned)
            .collect::<Vec<_>>();
        if !pending.is_empty() && Instant::now() < deadline {
            // An advisory lookup cannot undo completed execution checks.
            let additional =
                AssertUnwindSafe(check_resource_revisions_until(oracle, pending, deadline))
                    .catch_unwind();
            if let Ok(additional) = additional.await {
                checks.extend(additional);
            }
        }
        for (path, result) in checks {
            if let Ok(revision) = result {
                self.source_checks.insert(path, revision);
            }
        }
    }

    pub(crate) fn observed_file_windows(
        &self,
    ) -> impl Iterator<Item = &agent_contracts::FileBodyWindow> {
        self.entries
            .iter()
            .rev()
            .flat_map(|note| &note.evidence)
            .filter_map(|source| source.observed_body.as_ref())
    }

    pub(crate) fn revision_assessment(
        &self,
        note: &TaskNote,
        directive_revision: u64,
    ) -> (TaskNoteValidity, NoteAssessment) {
        let assessment = assess_sources(note, |path| {
            self.source_checks.get(path).map(|value| value.as_deref())
        });
        (
            assessment.validity(note_applicability(note, directive_revision)),
            assessment,
        )
    }

    /// A checked current version is separate from the original note's
    /// dependency. It conveys no body coverage. Missing map entries mean
    /// the oracle did not establish a current version within the budget.
    pub(crate) fn checked_reply_dependency(
        &self,
        note: &TaskNote,
    ) -> agent_contracts::NoteReplyDependency {
        let original = reply_dependency(note);
        let mut files = Vec::new();
        let mut absent_paths = BTreeSet::new();
        for mut scope in
            original
                .files
                .into_iter()
                .chain(original.absent_paths.into_iter().map(|path| {
                    agent_contracts::FileBodyWindow {
                        path,
                        covers_file: true,
                        ..Default::default()
                    }
                }))
        {
            match self.source_checks.get(&scope.path) {
                Some(Some(current)) => {
                    scope.revision = Some(current.clone());
                    scope.complete = false;
                    if !files.contains(&scope) {
                        files.push(scope);
                    }
                }
                Some(None) => {
                    absent_paths.insert(scope.path);
                }
                None => {}
            }
        }
        agent_contracts::NoteReplyDependency {
            note_id: original.note_id,
            revision: note.revision,
            files,
            absent_paths: absent_paths.into_iter().collect(),
        }
    }

    pub(crate) fn listing_snapshot(&self, id: Option<&str>, revision: Option<u64>) -> Self {
        match id {
            Some(id) => Self {
                entries: self
                    .get(id)
                    .filter(|note| revision.is_none_or(|selected| selected == note.revision))
                    .or_else(|| {
                        self.earlier_revisions(id)
                            .find(|note| revision == Some(note.revision))
                    })
                    .cloned()
                    .into_iter()
                    .collect(),
                // A detail lookup observes the workspace at tool time. A
                // check from before the model call may already be stale.
                ..Default::default()
            },
            None => self.clone(),
        }
    }

    pub(crate) fn views(&self, directive_revision: u64) -> Vec<TaskNoteView> {
        self.entries
            .iter()
            .rev()
            .map(|note| {
                let (validity, assessment) = self.revision_assessment(note, directive_revision);
                let applicability = note_applicability(note, directive_revision);
                TaskNoteView {
                    validity,
                    changed_resources: assessment
                        .changed
                        .union(&assessment.missing)
                        .cloned()
                        .collect(),
                    coverage: assessment.coverage,
                    applicability,
                    note: note.clone(),
                }
            })
            .collect()
    }

    pub(crate) fn prepare(
        &self,
        mut proposed: TaskNote,
        expected_revision: u64,
    ) -> Result<TaskNote, String> {
        let old = self.entries.iter().find(|note| note.id == proposed.id);
        let revision = old.map_or(0, |note| note.revision);
        if expected_revision != revision {
            return Err(format!(
                "note {} has revision {revision}; expected {expected_revision}",
                proposed.id
            ));
        }
        if old.is_none() && self.entries.len() >= MAX_TASK_NOTES {
            return Err(
                "task note storage is full; replace an existing note by its ID and revision".into(),
            );
        }
        proposed.revision = revision;
        if old == Some(&proposed) {
            return Ok(proposed);
        }
        proposed.revision = revision
            .checked_add(1)
            .ok_or("task note revision exhausted")?;
        validate_note(&proposed)?;
        Ok(proposed)
    }

    pub(crate) fn install(&mut self, note: TaskNote) {
        self.hypotheses = None;
        if self.get(&note.id) != Some(&note) {
            self.attention.remove(&note.id);
        }
        if let Some(index) = self.entries.iter().position(|old| old.id == note.id) {
            let old = self.entries.remove(index);
            if old.task_id == note.task_id && old.revision.checked_add(1) == Some(note.revision) {
                if self.earlier_revisions(&note.id).count() >= MAX_PREVIOUS_REVISIONS_PER_NOTE
                    && let Some(first) = self
                        .previous_revisions
                        .iter()
                        .position(|row| row.id == note.id)
                {
                    self.previous_revisions.remove(first);
                }
                self.previous_revisions.push_back(old);
                while self.history_exceeds_budget() {
                    self.previous_revisions.pop_front();
                }
            } else if old != note {
                self.previous_revisions
                    .retain(|previous| previous.id != note.id);
            }
        }
        self.entries.push(note);
        self.clear_checks();
    }

    pub(crate) fn get(&self, id: &str) -> Option<&TaskNote> {
        self.entries.iter().find(|note| note.id == id)
    }

    pub(crate) fn earlier_revisions<'a>(
        &'a self,
        id: &'a str,
    ) -> impl Iterator<Item = &'a TaskNote> + 'a {
        self.previous_revisions
            .iter()
            .rev()
            .filter(move |note| note.id == id)
    }

    fn history_exceeds_budget(&self) -> bool {
        !self.previous_revisions.is_empty()
            && !serde_json::to_vec(&self.previous_revisions)
                .is_ok_and(|bytes| bytes.len() <= MAX_NOTE_HISTORY_BYTES)
    }

    pub(crate) fn validate(&self, task: Option<TaskId>) -> Result<(), String> {
        self.guide_history.validate(task)?;
        self.guide_preferences.validate(task)?;
        self.guide_outcomes.validate(task)?;
        self.guide_reviews.validate(task, &self.guide_outcomes)?;
        self.validate_learning(task)?;
        self.rule_history.validate(task)?;
        if self.entries.len() > MAX_TASK_NOTES {
            return Err("too many task notes".into());
        }
        let mut lineage = HashMap::new();
        for note in &self.entries {
            validate_note(note)?;
            if task.is_some_and(|task| note.task_id != task)
                || lineage
                    .insert(note.id.as_str(), (note.task_id, note.revision, 0))
                    .is_some()
            {
                return Err("task note owner or ID is inconsistent".into());
            }
        }
        if self.attention.len() > self.entries.len()
            || self
                .attention
                .values()
                .filter(|pref| pref.mode == TaskNoteAttention::Focus)
                .count()
                > 1
            || self.attention.iter().any(|(id, pref)| {
                pref.mode == TaskNoteAttention::Auto
                    || self.get(id).is_none_or(|n| {
                        n.revision != pref.revision
                            || pref.mode == TaskNoteAttention::Watch
                                && source_paths(n).next().is_none()
                    })
            })
        {
            return Err("invalid task note attention or revision".into());
        }
        if self.previous_revisions.len() > MAX_TASK_NOTES * MAX_PREVIOUS_REVISIONS_PER_NOTE
            || self.history_exceeds_budget()
        {
            return Err("task note revision history exceeds its bounds".into());
        }
        // Each retained history is a suffix of the active note's lineage.
        // Older checkpoints may start with a head and no history.
        for previous in self.previous_revisions.iter().rev() {
            validate_note(previous)?;
            let Some((owner, revision, count)) = lineage.get_mut(previous.id.as_str()) else {
                return Err("task note history has no active note".into());
            };
            if previous.task_id != *owner
                || previous.revision.checked_add(1) != Some(*revision)
                || *count >= MAX_PREVIOUS_REVISIONS_PER_NOTE
            {
                return Err("task note history owner or revision is inconsistent".into());
            }
            *revision = previous.revision;
            *count += 1;
        }
        Ok(())
    }
}

fn source_bindings(source: &TaskNoteEvidence) -> impl Iterator<Item = (&str, Option<&str>)> {
    source
        .resources
        .iter()
        .filter(|resource| {
            source.tool != "fs.list" && resource_path_has_exact_identity(&resource.path)
        })
        .filter_map(|resource| Some((resource.path.as_str(), Some(resource.revision.as_deref()?))))
        .chain(source.absent_path.iter().map(|path| (path.as_str(), None)))
}

pub(crate) fn source_paths(note: &TaskNote) -> impl Iterator<Item = &str> {
    note.evidence
        .iter()
        .flat_map(source_bindings)
        .map(|(path, _)| path)
}

pub(crate) fn reply_dependency(note: &TaskNote) -> agent_contracts::NoteReplyDependency {
    let mut files = Vec::new();
    let mut absent_paths = Vec::new();
    for source in &note.evidence {
        for (path, revision) in source_bindings(source) {
            let Some(revision) = revision else {
                absent_paths.push(path.to_owned());
                continue;
            };
            let body = source.observed_body.as_ref().filter(|body| {
                body.path == path && body.revision.as_deref() == Some(revision) && body.complete
            });
            files.push(agent_contracts::FileBodyWindow {
                path: path.to_owned(),
                revision: Some(revision.to_owned()),
                start_line: body.and_then(|b| b.start_line),
                end_line: body.and_then(|b| b.end_line),
                covers_file: body.is_none_or(|b| b.covers_file),
                complete: false,
            });
        }
    }
    agent_contracts::NoteReplyDependency {
        note_id: note.id.clone(),
        revision: note.revision,
        files,
        absent_paths,
    }
}

#[derive(Default)]
pub(crate) struct NoteAssessment {
    pub coverage: TaskNoteCoverage,
    pub changed: BTreeSet<String>,
    pub missing: BTreeSet<String>,
    unbound_history: bool,
}

impl NoteAssessment {
    pub(crate) fn validity(&self, applicability: TaskNoteApplicability) -> TaskNoteValidity {
        use TaskNoteValidity as Validity;
        if !self.changed.is_empty() {
            Validity::SourceChanged
        } else if !self.missing.is_empty() {
            Validity::SourceMissing
        } else if applicability == TaskNoteApplicability::InstructionChanged {
            Validity::InstructionChanged
        } else if self.coverage.unconfirmed != 0 {
            Validity::NeedsRevalidation
        } else if self.coverage.confirmed == 0 || self.unbound_history {
            Validity::Historical
        } else {
            Validity::SourcesUnchanged
        }
    }
}

pub(crate) fn assess_sources<'a>(
    note: &TaskNote,
    current: impl Fn(&str) -> Option<Option<&'a str>>,
) -> NoteAssessment {
    let mut result = NoteAssessment::default();
    for source in &note.evidence {
        let mut changed = false;
        let mut missing = false;
        let mut bound = 0;
        let mut unknown = false;
        for (path, expected) in source_bindings(source) {
            bound += 1;
            match current(path) {
                Some(actual) if actual == expected => {}
                Some(None) => {
                    result.missing.insert(path.to_owned());
                    missing = true;
                }
                Some(Some(_)) => {
                    result.changed.insert(path.to_owned());
                    changed = true;
                }
                None => unknown = true,
            }
        }
        if changed {
            result.coverage.changed += 1;
        } else if missing {
            result.coverage.missing += 1;
        } else if unknown || bound < source.resources.len() {
            // A directory snapshot uses its own revision format.
            result.coverage.unconfirmed += 1;
        } else if bound == 0 {
            result.coverage.historical += 1;
            result.unbound_history |= source.artifact_ref.is_none();
        } else {
            result.coverage.confirmed += 1;
        }
    }
    result
}

fn is_work_observation(
    output: &agent_contracts::ToolOutput,
    disposition: ToolResultDisposition,
) -> bool {
    disposition == ToolResultDisposition::PersistObservation
        && !output.tool_name.starts_with("task.")
        && !output.tool_name.starts_with("capability.")
        && output.tool_name != "context.manage"
        && output.tool_name != agent_contracts::PROJECT_MEMORY_TOOL
}

/// Expose copyable call IDs only after an invalid citation. These are choices
/// from the same frame the binder will recheck on a subsequent request.
fn source_choices(frame: &TurnFrame) -> serde_json::Value {
    let mut ids = HashMap::new();
    for step in &frame.steps {
        if let TurnFrameStep::ToolResult { output, .. } = step {
            *ids.entry(output.call_id.as_str()).or_insert(0usize) += 1;
        }
    }
    let rows = frame.steps.iter().rev().filter_map(|step| {
        let TurnFrameStep::ToolResult { output, facts: Some(facts), disposition, .. } = step else {
            return None;
        };
        if !is_work_observation(output, *disposition) || ids[output.call_id.as_str()] != 1
            || output.call_id.is_empty() || output.call_id.len() > 128
            || output.call_id.chars().any(char::is_control) {
            return None;
        }
        Some(serde_json::json!({
            "call_id": output.call_id, "tool": bounded_text_chars(&output.tool_name, 64), "ok": output.ok,
            "path": facts.resource_touches().first().map(|resource| bounded_text_chars(&resource.path, 100)),
        }))
    }).take(4).collect::<Vec<_>>();
    serde_json::json!(rows)
}

pub(crate) fn resolve_source_paths(
    frame: &TurnFrame,
    paths: &[String],
) -> Result<Vec<String>, String> {
    paths.iter().map(|path| {
        let latest = frame.steps.iter().rev().find_map(|step| {
            let TurnFrameStep::ToolResult { output, facts: Some(facts), disposition, .. } = step else {
                return None;
            };
            if output.tool_name != "fs.read" || !output.ok || !is_work_observation(output, *disposition) {
                return None;
            }
            let touch = facts.resource_touches().iter().find(|touch| touch.path == *path)?;
            Some((output, touch))
        });
        latest
            .filter(|(output, touch)| {
                touch.revision.as_ref().is_some_and(|revision| !revision.is_empty())
                    && output.file_path() == Some(path.as_str())
                    && crate::prompt::file_read_window_from_output(output, touch)
                        .is_some_and(|window| window.complete && window.covers_file)
            })
            .map(|(output, _)| output.call_id.clone())
            .ok_or_else(|| format!("note source path {path:?} needs a complete current-turn file read. Read it in full or select an exact evidence_call_ids value for a narrower observation."))
    }).collect()
}

pub(crate) fn bind_evidence(
    frame: &TurnFrame,
    run_id: RunId,
    turn_id: TurnId,
    call_ids: &[String],
    retained: Option<&TaskNote>,
) -> Result<Vec<TaskNoteEvidence>, String> {
    let mut evidence = Vec::new();
    for id in call_ids {
        let mut matches = frame.steps.iter().filter_map(|step| match step {
            TurnFrameStep::ToolResult {
                output,
                facts,
                disposition,
                ..
            } if &output.call_id == id => Some((output, facts, disposition)),
            _ => None,
        });
        let Some((output, facts, disposition)) = matches.next() else {
            let mut prior = retained
                .into_iter()
                .flat_map(|note| &note.evidence)
                .filter(|source| &source.call_id == id);
            let source = prior.next().ok_or_else(|| format!(
                "note source {id} is absent from this turn and note. Use evidence_paths for complete current file reads, or copy an applicable call_id. Recent work observations: {}",
                source_choices(frame)
            ))?;
            if prior.next().is_some() {
                return Err(format!("retained note source {id} is ambiguous"));
            }
            evidence.push(source.clone());
            continue;
        };
        if matches.next().is_some() || !is_work_observation(output, *disposition) {
            return Err(format!(
                "note source {id} has ambiguous identity or is control feedback"
            ));
        }
        let facts = facts
            .as_deref()
            .ok_or_else(|| format!("note source {id} has no captured execution facts"))?;
        let resources: Vec<ResourceKey> = facts
            .resource_touches()
            .iter()
            .filter_map(|touch| {
                let revision = touch
                    .revision
                    .as_ref()
                    .filter(|revision| !revision.is_empty())?;
                agent_contracts::resource_path_has_exact_identity(&touch.path).then(|| {
                    ResourceKey {
                        path: touch.path.clone(),
                        revision: Some(revision.clone()),
                    }
                })
            })
            .collect();
        let artifact_ref = output
            .artifact_ref
            .as_ref()
            .filter(|reference| ArtifactLocator::parse_sealed(reference).is_ok())
            .cloned();
        let observed_body = (output.ok && output.tool_name == "fs.read")
            .then(|| facts.resource_touches().first())
            .flatten()
            .and_then(|touch| crate::prompt::file_read_window_from_output(output, touch))
            .filter(|window| {
                resources.iter().any(|resource| {
                    resource.path == window.path && resource.revision == window.revision
                }) && window
                    .start_line
                    .zip(window.end_line)
                    .is_none_or(|(start, end)| start > 0 && end >= start)
            });
        evidence.push(TaskNoteEvidence {
            run_id,
            turn_id,
            call_id: id.clone(),
            tool: output.tool_name.clone(),
            ok: output.ok,
            failure: output.failure_class(),
            summary: bounded_text_chars(&output.summary, MAX_SOURCE_SUMMARY),
            output_digest: ContentDigest::sha256_bytes(
                &serde_json::to_vec(output).map_err(|error| error.to_string())?,
            ),
            artifact_ref,
            resources,
            absent_path: facts.observed_absence().map(str::to_owned),
            observed_body,
            verification: facts.verification_probe().cloned(),
        });
    }
    Ok(evidence)
}

fn validate_note(note: &TaskNote) -> Result<(), String> {
    agent_contracts::validate_note_id(&note.id)?;
    if let Some(basis) = note.basis.as_ref()
        && let Some(plan) = basis.plan.as_deref()
    {
        plan.validate()?;
        if let agent_contracts::TaskNotePlan::Guide { ranges } = plan
            && (ranges.len() != note.evidence.len()
                || !ranges.iter().zip(&note.evidence).all(|(range, e)| {
                    e.observed_body
                        .as_ref()
                        .is_some_and(|w| range.within_original(w))
                }))
        {
            return Err(
                "guide requires intervals within the corresponding whole file reads".into(),
            );
        }
        if plan.kind_and_scope() != (note.kind, basis.scope)
            || note.evidence.is_empty()
            || note.evidence.iter().any(|e| {
                !e.ok
                    || e.tool != "fs.read"
                    || !e
                        .observed_body
                        .as_ref()
                        .is_some_and(|w| w.complete && w.covers_file)
            })
        {
            return Err("invalid plan kind, scope or file evidence".into());
        }
    }
    if note.task_id.0.is_nil()
        || note.revision == 0
        || note.text.trim().is_empty()
        || note.text.chars().count() > MAX_TASK_NOTE_TEXT
        || note.evidence.is_empty()
            && (note.kind != TaskNoteKind::Hypothesis
                || note
                    .basis
                    .as_ref()
                    .is_none_or(|basis| basis.scope != TaskNoteScope::Task))
        || note.evidence.len() > MAX_TASK_NOTE_SOURCES
    {
        return Err("invalid task note identity, text or source count".into());
    }
    if note.kind == TaskNoteKind::Failure && note.evidence.iter().all(|source| source.ok) {
        return Err("failure notes require an observed failed result".into());
    }
    if note.kind == TaskNoteKind::Work && note.evidence.iter().all(|source| !source.ok) {
        return Err("work notes require at least one successful observation".into());
    }
    let mut identities = HashSet::new();
    for source in &note.evidence {
        if source.run_id.0.is_nil()
            || source.turn_id.0.is_nil()
            || source.call_id.is_empty()
            || source.call_id.len() > 128
            || source.tool.is_empty()
            || source.tool.len() > 128
            || source.summary.chars().count() > MAX_SOURCE_SUMMARY
            || !identities.insert((source.run_id, source.turn_id, &source.call_id))
            || source
                .artifact_ref
                .as_deref()
                .is_some_and(|reference| ArtifactLocator::parse_sealed(reference).is_err())
            || source.absent_path.as_deref().is_some_and(|path| {
                source.tool != "fs.read"
                    || source.ok
                    || source.failure != Some(ToolFailureClass::PathNotFound)
                    || !source.resources.is_empty()
                    || !resource_path_has_exact_identity(path)
                    || canonical_workspace_relative_path(path).as_deref() != Some(path)
            })
            || source.observed_body.as_ref().is_some_and(|window| {
                !source.ok
                    || source.tool != "fs.read"
                    || !source.resources.iter().any(|resource| {
                        resource.path == window.path && resource.revision == window.revision
                    })
                    || window
                        .start_line
                        .zip(window.end_line)
                        .is_some_and(|(start, end)| start == 0 || end < start)
            })
            || source.resources.len() > MAX_RESOURCE_TOUCHES
            || source.resources.iter().any(|resource| {
                !agent_contracts::resource_path_has_exact_identity(&resource.path)
                    || resource
                        .revision
                        .as_deref()
                        .is_none_or(|revision| revision.is_empty() || revision.len() > 256)
            })
            || source.verification.as_ref().is_some_and(|probe| {
                probe.recipe_id.len() > 200
                    || probe.recipe_revision.len() > 200
                    || probe.definition_digest.len() > 256
            })
        {
            return Err("invalid task note evidence binding".into());
        }
    }
    if serde_json::to_vec(note)
        .map_err(|error| error.to_string())?
        .len()
        > agent_contracts::MAX_TASK_NOTE_BYTES
    {
        return Err("task note and evidence exceed 8192 bytes".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::{AgentResult, ToolExecutionFacts, ToolOutput};

    fn frame() -> TurnFrame {
        let mut frame = TurnFrame::new("preserve public API");
        let output = ToolOutput {
            call_id: "read-api".into(),
            tool_name: "fs.read".into(),
            ok: true,
            summary: "read API definition".into(),
            model_content: "fn public_api() {}".into(),
            artifact_ref: None,
            metadata: serde_json::json!({"path":"src/api.rs","covers_file":true}),
        };
        frame.push_tool_result(
            output,
            None,
            ToolExecutionFacts::from_resource_touches([("src/api.rs", Some("original".into()))])
                .with_mutation_bound(false),
        );
        frame
    }

    fn proposed(frame: &TurnFrame, task: TaskId) -> TaskNote {
        TaskNote {
            task_id: task,
            id: "api".into(),
            revision: 0,
            kind: TaskNoteKind::Finding,
            text: "Keep the public API stable".into(),
            directive_revision: 1,
            evidence: bind_evidence(
                frame,
                RunId::new(),
                TurnId::new(),
                &["read-api".into()],
                None,
            )
            .unwrap(),
            basis: None,
        }
    }

    #[test]
    fn watch_restore_requires_a_bound_source_and_distinguishes_unknown_from_missing() {
        let task = TaskId::new();
        let mut ledger = TaskNotes::default();
        let note = ledger.prepare(proposed(&frame(), task), 0).unwrap();
        ledger.install(note.clone());
        ledger.set_attention(&note, TaskNoteAttention::Watch);
        let saved = serde_json::to_value(&ledger).unwrap();
        let mut cold: TaskNotes = serde_json::from_value(saved.clone()).unwrap();
        cold.validate(Some(task)).unwrap();
        assert!(!cold.has_watches());
        cold.attention_enabled = true;
        assert!(cold.has_watches());
        let (validity, unknown) = cold.revision_assessment(&note, 1);
        assert_eq!(validity, TaskNoteValidity::NeedsRevalidation);
        assert!(unknown.missing.is_empty() && unknown.changed.is_empty());
        cold.source_checks.insert("src/api.rs".into(), None);
        assert_eq!(
            cold.revision_assessment(&note, 1).0,
            TaskNoteValidity::SourceMissing
        );
        let mut forged = saved;
        forged["entries"][0]["kind"] = serde_json::json!("hypothesis");
        forged["entries"][0]["basis"]["scope"] = serde_json::json!("task");
        forged["entries"][0]["evidence"] = serde_json::json!([]);
        let mut orphan: TaskNotes = serde_json::from_value(forged).unwrap();
        assert!(orphan.validate(Some(task)).is_err());
        orphan.attention.clear();
        orphan.validate(Some(task)).unwrap();
    }

    #[test]
    fn attention_is_revision_local_bounded_and_validated_on_restore() {
        use TaskNoteAttention::{Auto, Background, Focus};
        let owner = TaskId::new();
        let mut notes = TaskNotes::default();
        let a = notes.prepare(proposed(&frame(), owner), 0).unwrap();
        let b = TaskNote {
            id: "other".into(),
            ..a.clone()
        };
        notes.install(a.clone());
        notes.install(b.clone());
        let legacy = serde_json::to_value(&notes).unwrap();
        assert!(legacy.get("attention").is_none());
        notes.set_attention(&a, Focus);
        notes.set_attention(&b, Focus);
        assert_eq!(notes.attention(&a), Auto);
        assert_eq!(notes.attention(&b), Focus);
        notes.set_attention(&a, Background);
        let saved = serde_json::to_value(&notes).unwrap();
        let mut restored: TaskNotes = serde_json::from_value(saved.clone()).unwrap();
        restored.validate(Some(owner)).unwrap();
        assert!(restored.validate(Some(TaskId::new())).is_err());
        assert_eq!(restored.attention(&a), Background);
        assert_eq!(restored.attention(&b), Focus);
        for (id, mode, revision) in [
            ("api", "focus", 1),
            ("missing", "focus", 1),
            ("api", "auto", 1),
            ("api", "background", 2),
        ] {
            let mut tampered = saved.clone();
            tampered["attention"][id] = serde_json::json!({"mode":mode,"revision":revision});
            let ledger: TaskNotes = serde_json::from_value(tampered).unwrap();
            assert!(ledger.validate(Some(owner)).is_err());
        }
        restored.set_attention(&a, Auto);
        restored.set_attention(&b, Auto);
        assert_eq!(serde_json::to_value(&restored).unwrap(), legacy);
    }

    fn history_fixture() -> TaskNotes {
        let mut notes = TaskNotes::default();
        let mut note = proposed(&frame(), TaskId::new());
        note.id = "parcel-route".into();
        for (revision, claim) in [
            (1, "CLOVER-126: parcel sorting might duplicate stamps."),
            (
                2,
                "BIRCH-4082: suspend parcel sorting until the manifest can be checked.",
            ),
            (3, "Compare station totals first."),
        ] {
            note.revision = revision;
            note.text = claim.into();
            notes.install(note.clone());
        }
        notes
    }

    #[test]
    fn identifies_a_retained_revision_without_requiring_its_note_id() {
        let mut notes = history_fixture();
        let mut second = notes.get("parcel-route").unwrap().clone();
        second.id = "balance".into();
        second.revision = 1;
        second.text = "The station balance may already exclude stamps.".into();
        notes.install(second);
        for question in [
            "查一下birch-4082，什么时候再看？",
            "Revisit the suspended parcel-sorting investigation.",
            "Resume parcel-route: what about BIRCH-4082?",
        ] {
            let (head, old) = notes.history_match(&TaskNoteQuery::new(question)).unwrap();
            assert_eq!(
                (head.id.as_str(), head.revision, old.revision),
                ("parcel-route", 3, 2)
            );
        }
        for question in [
            "Compare BIRCH-4082 with CLOVER-126.",
            "Why was BIRCH-408 omitted?",
            "查一下BIRCH-4082-EXT",
            "What do the station totals suggest?",
            "What did we check? Should we reopen it?",
            "parcel sorting",
            "Resume balance. Reconsider the suspended parcel sorting.",
        ] {
            assert!(
                notes.history_match(&TaskNoteQuery::new(question)).is_none(),
                "{question}"
            );
        }
    }

    #[test]
    fn current_question_scopes_a_visible_claim_without_its_note_name() {
        let mut note = proposed(&frame(), TaskId::new());
        note.text = "ARBOR-732: today the carrier needs a signed manifest.".into();
        for (question, expected) in [
            ("Can we rely on arbor-732?", true),
            ("What about ARBOR-7320 and its signed manifest?", false),
            ("Can it proceed now?", true),
            ("What is the current carrier rule?", true),
            ("What is the office address today?", false),
            ("What is the current price of this lunch?", false),
        ] {
            assert_eq!(
                TaskNoteQuery::new(question).concerns_claim(&note, true),
                expected,
                "{question}"
            );
        }
        assert!(!TaskNoteQuery::new("carrier").concerns_claim(&note, false));
    }

    #[test]
    fn abstains_on_shared_labels_and_close_competing_topics() {
        let mut notes = history_fixture();
        let mut competitor = notes.get("parcel-route").unwrap().clone();
        competitor.id = "separate-route".into();
        competitor.revision = 1;
        competitor.text = "BIRCH-4082: compare parcel sorting across stations.".into();
        notes.install(competitor);
        for question in ["Investigate BIRCH-4082", "Revisit suspended parcel sorting"] {
            assert!(notes.history_match(&TaskNoteQuery::new(question)).is_none());
        }
    }

    #[test]
    fn matches_distinctive_cjk_text_and_abstains_without_a_shared_anchor() {
        let mut notes = TaskNotes::default();
        let mut note = proposed(&frame(), TaskId::new());
        note.revision = 1;
        note.text = "包裹分拣出现重复印记，等到仓单能核对时再检查。".into();
        notes.install(note.clone());
        note.revision = 2;
        note.text = "先核对驿站总数。".into();
        notes.install(note);
        let matched = notes.history_match(&TaskNoteQuery::new("我们上次为何暂缓包裹分拣？"));
        assert_eq!(matched.unwrap().1.revision, 1);
        assert!(
            notes
                .history_match(&TaskNoteQuery::new("Should we reopen parcel sorting?"))
                .is_none()
        );
        assert!(
            notes
                .history_match(&TaskNoteQuery::new("我们现在应该做什么？"))
                .is_none()
        );
    }

    #[test]
    fn repeated_label_in_one_lineage_can_identify_the_failed_attempt() {
        let mut notes = history_fixture();
        notes.previous_revisions.back_mut().unwrap().kind = TaskNoteKind::Failure;
        let mut head = notes.get("parcel-route").unwrap().clone();
        head.revision += 1;
        head.text =
            "BIRCH-4082: the manifest appeared; the alternate explanation remains open.".into();
        notes.install(head);
        assert!(
            notes
                .history_match(&TaskNoteQuery::new("Resume BIRCH-4082."))
                .is_none()
        );
        let matched = notes
            .history_match(&TaskNoteQuery::new("What failed in BIRCH-4082?"))
            .unwrap();
        assert_eq!(matched.1.revision, 2);
        let matched = notes
            .history_match(&TaskNoteQuery::new(
                "For SHIPPING-777 revisit the suspended parcel sorting.",
            ))
            .unwrap();
        assert_eq!(matched.1.revision, 2);
    }

    #[test]
    fn checkpointed_revisions_require_an_exact_retained_identity() {
        let task = TaskId::new();
        let mut notes = TaskNotes::default();
        let mut candidate = proposed(&frame(), task);
        for revision in 1..=4 {
            candidate.revision = revision;
            candidate.text = format!("Decision after observing version {revision}");
            notes.install(candidate.clone());
        }
        notes.install(candidate);
        let mut restored: TaskNotes =
            serde_json::from_slice(&serde_json::to_vec(&notes).unwrap()).unwrap();
        assert!(restored.validate(Some(task)).is_ok());
        assert_eq!(
            restored
                .earlier_revisions("api")
                .map(|row| row.revision)
                .collect::<Vec<_>>(),
            [3, 2]
        );
        assert_eq!(
            restored.listing_snapshot(Some("api"), Some(2)).entries[0].revision,
            2
        );
        assert!(
            restored
                .listing_snapshot(Some("api"), Some(1))
                .entries
                .is_empty()
        );
        assert!(
            restored
                .listing_snapshot(Some("api"), Some(5))
                .entries
                .is_empty()
        );
        assert_eq!(restored.views(1)[0].note.revision, 4);
        restored.previous_revisions.back_mut().unwrap().task_id = TaskId::new();
        assert!(restored.validate(Some(task)).is_err());

        let legacy = serde_json::json!({"entries": notes.entries});
        let legacy: TaskNotes = serde_json::from_value(legacy).unwrap();
        assert_eq!(legacy.get("api").unwrap().revision, 4);
        assert!(legacy.earlier_revisions("api").next().is_none());
        assert!(legacy.validate(Some(task)).is_ok());
    }

    #[test]
    fn historical_byte_pressure_keeps_current_notes_and_contiguous_suffixes() {
        let task = TaskId::new();
        let mut notes = TaskNotes::default();
        let base = proposed(&frame(), task);
        for index in 0..MAX_TASK_NOTES {
            for revision in 1..=3 {
                let mut note = base.clone();
                note.id = format!("hypothesis-{index}");
                note.revision = revision;
                note.text = format!("{revision}{}", "\u{001b}".repeat(380));
                notes.install(note);
            }
        }
        assert_eq!(notes.entries.len(), MAX_TASK_NOTES);
        assert!(notes.previous_revisions.len() < MAX_TASK_NOTES * MAX_PREVIOUS_REVISIONS_PER_NOTE);
        assert!(notes.validate(Some(task)).is_ok());
        assert!(!notes.history_exceeds_budget());
    }

    #[test]
    fn a_missing_note_source_reports_exact_current_call_ids_for_retry() {
        let frame = frame();
        let run = RunId::new();
        let turn = TurnId::new();
        let error =
            bind_evidence(&frame, run, turn, &["context-item-id".into()], None).unwrap_err();
        assert!(
            error.contains("\"call_id\":\"read-api\"") && error.contains("src/api.rs"),
            "{error}"
        );
        let corrected = bind_evidence(&frame, run, turn, &["read-api".into()], None).unwrap();
        assert_eq!(corrected[0].call_id, "read-api");
        assert_eq!(corrected[0].turn_id, turn);
    }

    #[test]
    fn path_selection_requires_a_full_native_read_in_the_current_turn() {
        let mut frame = frame();
        let paths = vec!["src/api.rs".into()];
        assert_eq!(resolve_source_paths(&frame, &paths).unwrap(), ["read-api"]);
        assert!(resolve_source_paths(&frame, &["other.rs".into()]).is_err());
        let Some(TurnFrameStep::ToolResult { output, .. }) = frame.steps.last_mut() else {
            panic!("expected a file read observation");
        };
        output.metadata["window_truncated"] = serde_json::Value::Bool(true);
        assert!(resolve_source_paths(&frame, &paths).is_err());
    }

    struct Oracle(Result<Option<String>, ()>);
    #[async_trait::async_trait]
    impl ResourceVersionOracle for Oracle {
        async fn revision(&self, _: &str) -> AgentResult<Option<String>> {
            self.0
                .clone()
                .map_err(|_| agent_contracts::AgentError::Io("fixture unavailable".into()))
        }
    }

    impl Oracle {
        async fn check(self, notes: &mut TaskNotes) {
            notes.clear_checks();
            notes
                .check_sources(
                    &self,
                    HashMap::new(),
                    "",
                    1,
                    Instant::now() + std::time::Duration::from_secs(2),
                )
                .await;
        }
    }

    #[tokio::test]
    async fn focused_history_checks_are_ephemeral_and_separate_from_original_observations() {
        let mut notes = history_fixture();
        let head = notes.entries.last_mut().unwrap();
        head.evidence.clear();
        assert!(!notes.has_resources());
        for question in ["BIRCH-4082", "what did parcel-route conclude?"] {
            assert!(notes.has_resources_for_query(question));
        }
        assert!(!notes.has_resources_for_query("irrelevant request"));

        let old = notes
            .listing_snapshot(Some("parcel-route"), Some(2))
            .entries
            .pop()
            .unwrap();
        assert!(notes.checked_reply_dependency(&old).files.is_empty());
        notes
            .check_sources(
                &Oracle(Ok(Some("new".into()))),
                HashMap::new(),
                "BIRCH-4082",
                1,
                Instant::now() + std::time::Duration::from_secs(2),
            )
            .await;
        assert_eq!(
            notes.revision_assessment(&old, 1).0,
            TaskNoteValidity::SourceChanged
        );
        assert!(
            notes
                .revision_assessment(&old, 1)
                .1
                .changed
                .contains("src/api.rs")
        );
        let original = reply_dependency(&old);
        let checked = notes.checked_reply_dependency(&old);
        assert_eq!(original.files[0].revision.as_deref(), Some("original"));
        assert_eq!(checked.files[0].revision.as_deref(), Some("new"));
        assert!(!checked.files[0].complete);

        notes.clear_checks();
        notes
            .check_sources(
                &Oracle(Ok(None)),
                HashMap::new(),
                "parcel-route",
                1,
                Instant::now() + std::time::Duration::from_secs(2),
            )
            .await;
        assert_eq!(
            notes.revision_assessment(&old, 1).0,
            TaskNoteValidity::SourceMissing
        );
        assert_eq!(
            notes.checked_reply_dependency(&old).absent_paths,
            ["src/api.rs"]
        );
        notes.clear_checks();
        assert_eq!(
            notes.revision_assessment(&old, 1).0,
            TaskNoteValidity::NeedsRevalidation
        );
    }

    #[tokio::test]
    async fn note_binding_survives_restore_but_freshness_requires_a_new_hash() {
        let task = TaskId::new();
        let mut notes = TaskNotes::default();
        let note = notes.prepare(proposed(&frame(), task), 0).unwrap();
        notes.install(note.clone());
        Oracle(Ok(Some("original".into()))).check(&mut notes).await;
        assert_eq!(
            notes.views(1)[0].validity,
            TaskNoteValidity::SourcesUnchanged
        );
        let bytes = serde_json::to_vec(&notes).unwrap();
        let mut restored: TaskNotes = serde_json::from_slice(&bytes).unwrap();
        restored.validate(Some(task)).unwrap();
        assert!(restored.validate(Some(TaskId::new())).is_err());
        assert_eq!(
            restored.views(1)[0].validity,
            TaskNoteValidity::NeedsRevalidation
        );
        Oracle(Ok(Some("changed".into())))
            .check(&mut restored)
            .await;
        assert_eq!(
            restored.views(1)[0].validity,
            TaskNoteValidity::SourceChanged
        );
        assert_eq!(restored.views(1)[0].changed_resources, vec!["src/api.rs"]);
        Oracle(Err(())).check(&mut restored).await;
        assert_eq!(
            restored.views(1)[0].validity,
            TaskNoteValidity::NeedsRevalidation
        );
        Oracle(Ok(None)).check(&mut restored).await;
        assert_eq!(
            restored.views(1)[0].validity,
            TaskNoteValidity::SourceMissing
        );
        assert_eq!(restored.entries[0], note);
    }

    #[test]
    fn unknown_ambiguous_and_control_sources_are_refused_and_cas_is_idempotent() {
        let task = TaskId::new();
        let mut frame = frame();
        assert!(
            bind_evidence(
                &frame,
                RunId::new(),
                TurnId::new(),
                &["unseen".into()],
                None
            )
            .is_err()
        );
        let mut notes = TaskNotes::default();
        let original = notes.prepare(proposed(&frame, task), 0).unwrap();
        notes.install(original.clone());
        assert_eq!(notes.prepare(original.clone(), 1).unwrap(), original);
        assert!(notes.prepare(original.clone(), 0).is_err());
        let retained = bind_evidence(
            &TurnFrame::new("continue"),
            RunId::new(),
            TurnId::new(),
            &["read-api".into()],
            Some(&original),
        )
        .unwrap();
        assert_eq!(
            retained, original.evidence,
            "wording changes retain the original run, turn and result digest"
        );
        let mut clarified = original.clone();
        clarified.text = "Keep the public API stable while refactoring internals".into();
        clarified.evidence = retained;
        assert_eq!(notes.prepare(clarified, 1).unwrap().revision, 2);
        let mut failure = original.clone();
        failure.kind = TaskNoteKind::Failure;
        assert!(notes.prepare(failure, 1).is_err());
        frame.steps.push(frame.steps[0].clone());
        assert!(
            bind_evidence(
                &frame,
                RunId::new(),
                TurnId::new(),
                &["read-api".into()],
                None
            )
            .is_err()
        );
        frame.steps.pop();
        let TurnFrameStep::ToolResult { output, .. } = &mut frame.steps[0] else {
            unreachable!()
        };
        output.tool_name = "task.manage".into();
        assert!(
            bind_evidence(
                &frame,
                RunId::new(),
                TurnId::new(),
                &["read-api".into()],
                None
            )
            .is_err()
        );
    }
}
