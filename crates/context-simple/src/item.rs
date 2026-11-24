use agent_contracts::{
    AttentionState, ContextItem, ContextItemId, ContextKind, ContextResidency, ContextRetention,
    ContextScope, SemanticState,
};

use crate::engine::{SimpleContextConfig, State};
use crate::index::entity::extract_entities;

/// Build a fresh item stamped with the current turn, tick and task. Content
/// is truncated to the configured bound before it enters the heap, and the
/// entity signature is precomputed once so dependency linking, supersession,
/// scoring and GC never re-parse the content.
#[allow(clippy::too_many_arguments)]
pub(crate) fn make_item(
    state: &State,
    config: &SimpleContextConfig,
    content: String,
    kind: ContextKind,
    scope: ContextScope,
    retention: ContextRetention,
    importance: f32,
    source: Option<String>,
) -> ContextItem {
    let content = truncate_chars(content, config.max_item_chars);
    let entities = if is_raw_evidence_kind(kind) {
        Vec::new()
    } else {
        extract_entities(&content)
    };
    ContextItem {
        id: ContextItemId::new(),
        task_id: state.focus.as_ref().map(|f| f.task_id),
        scope_id: state.active_scope_id,
        content,
        kind,
        scope,
        retention,
        attention: AttentionState::Active,
        semantic: SemanticState::Live,
        importance,
        relevance: 0.5,
        created_tick: state.event_seq,
        last_access_tick: state.event_seq,
        access_count: 0,
        created_turn: state.turn,
        last_access_turn: state.turn,
        last_selected_turn: state.turn,
        dependencies: Vec::new(),
        tags: Vec::new(),
        keep_alive: false,
        lease_until_turn: None,
        source,
        verify_recipe: None,
        residency: ContextResidency::Resident,
        gc_generation: 0,
        evicted_at_tick: None,
        entities,
        file_path: None,
        file_revision: None,
        file_start_line: None,
        file_end_line: None,
    }
}

/// Token estimate shared across the crate (ascii chars / 4 + non-ascii chars).
/// Delegates to the workspace-wide convention so engines, the prompt
/// assembler and the replay harness measure the same quantity.
pub(crate) fn approx_tokens(text: &str) -> usize {
    agent_contracts::tokens::approx_tokens(text)
}

pub(crate) fn truncate_chars(mut text: String, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text;
    }
    text = text.chars().take(max_chars).collect();
    text.push_str(ENGINE_CLIP_MARK);
    text
}

/// Marker appended when the engine clips an item body to `max_item_chars`.
/// A clipped body cannot prove same-revision coverage by substring.
pub(crate) const ENGINE_CLIP_MARK: &str = "\n...[truncated by context engine]";

/// Producer/broker clipping survives ingestion so later materialization,
/// range supersession and required evidence checks cannot promote the
/// declared interval into complete-body proof.
pub(crate) const INCOMPLETE_BODY_MARK: &str = "\n...[file body incomplete at tool delivery]";
/// The body remains intact, but a shortened/trimmed resource path cannot
/// identify the exact source for range coverage or supersession proof.
pub(crate) const INEXACT_FILE_IDENTITY_MARK: &str =
    "\n...[file identity unavailable for exact coverage]";

pub(crate) fn content_was_clipped(content: &str) -> bool {
    content.contains(ENGINE_CLIP_MARK)
        || content.contains(INCOMPLETE_BODY_MARK)
        || content.contains(INEXACT_FILE_IDENTITY_MARK)
}

pub(crate) fn short_id(id: &ContextItemId) -> String {
    id.to_string().chars().take(8).collect()
}

/// Search/prompt identity for raw evidence. Its body stays Fetch-only; every
/// surface uses this same path@revision card so the catalog and final verifier
/// cannot drift apart.
pub(crate) fn raw_evidence_identity(
    kind: ContextKind,
    file_path: Option<&str>,
    file_revision: Option<&str>,
) -> Option<String> {
    if !is_raw_evidence_kind(kind) {
        return None;
    }
    let path = file_path.map(str::trim).filter(|path| !path.is_empty());
    Some(match path {
        Some(path) => match file_revision
            .map(str::trim)
            .filter(|revision| !revision.is_empty())
        {
            Some(revision) => format!("{path}@{revision}"),
            None => path.to_string(),
        },
        None => kind.as_str().to_string(),
    })
}

pub(crate) fn is_raw_evidence_kind(kind: ContextKind) -> bool {
    matches!(
        kind,
        ContextKind::ToolObservation | ContextKind::FileObservation
    )
}
