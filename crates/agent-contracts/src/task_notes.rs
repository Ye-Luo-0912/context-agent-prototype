//! Task-local model notes and immutable observation bindings. Note text is
//! an interpretation. Only the original execution and acceptance ledgers
//! decide whether an operation succeeded or a task is complete.
use serde::{Deserialize, Serialize};

use crate::{
    ContentDigest, FileBodyWindow, ResourceKey, RunId, RuntimeInputId, TaskId, ToolFailureClass,
    TurnId, VerificationProbe,
};

pub const MAX_TASK_NOTES: usize = 16;
pub const MAX_TASK_NOTE_TEXT: usize = 400;
pub const MAX_TASK_NOTE_SOURCES: usize = 4;
pub const MAX_TASK_NOTE_BYTES: usize = 8192;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskNoteKind {
    Finding,
    /// A condition for revisiting a judgment. It does not establish a cause.
    Condition,
    /// A provisional interpretation that may precede source collection.
    Hypothesis,
    Work,
    Failure,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskNoteScope {
    #[default]
    Task,
    /// Proposed applicability tied to the observed sources. The claim remains advisory.
    Sources,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskNoteBasis {
    pub scope: TaskNoteScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directive_id: Option<RuntimeInputId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directive_digest: Option<ContentDigest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<TaskNoteCitation>,
    /// The first bindings came from the quoted record; subsequent ones were
    /// attached to this note itself. All bindings participate in freshness.
    #[serde(default, skip_serializing_if = "zero_sources")]
    pub cited_source_count: u8,
}

fn zero_sources(count: &u8) -> bool {
    *count == 0
}

/// Verbatim words of a task-local record. Its native source bindings remain
/// historical dependencies; quoting the record does not verify an interpretation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskNoteCitation {
    pub id: String,
    pub revision: u64,
    pub quote: String,
}

impl TaskNoteCitation {
    pub const MAX_QUOTE_CHARS: usize = 240;

    pub fn validate(&self) -> Result<(), String> {
        validate_note_id(&self.id)?;
        if self.revision == 0
            || self.quote.trim().is_empty()
            || self.quote.chars().count() > Self::MAX_QUOTE_CHARS
        {
            return Err(
                "citation needs a positive revision and 1..=240 characters of quoted text".into(),
            );
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum TaskNoteRequest {
    List {
        #[serde(default)]
        id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision: Option<u64>,
    },
    Put {
        id: String,
        expected_revision: u64,
        kind: TaskNoteKind,
        #[serde(default)]
        scope: TaskNoteScope,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        evidence_call_ids: Vec<String>,
        /// Alternative selector for complete file reads owned by this turn.
        /// Runtime resolves these paths into the original call identities.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        evidence_paths: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        citation: Option<TaskNoteCitation>,
    },
}

impl TaskNoteRequest {
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::List { id, revision } => {
                if let Some(id) = id {
                    validate_note_id(id)?;
                }
                if revision.is_some() && (id.is_none() || *revision == Some(0)) {
                    return Err(
                        "task note revision lookup requires an ID and a positive revision".into(),
                    );
                }
            }
            Self::Put {
                id,
                kind,
                scope,
                text,
                evidence_call_ids,
                evidence_paths,
                citation,
                ..
            } => {
                validate_note_id(id)?;
                if text.trim().is_empty() || text.chars().count() > MAX_TASK_NOTE_TEXT {
                    return Err("task note text must contain 1..=400 characters".into());
                }
                let has_no_source = evidence_call_ids.is_empty() && evidence_paths.is_empty();
                if let Some(citation) = citation {
                    citation.validate()?;
                    if !matches!(kind, TaskNoteKind::Condition | TaskNoteKind::Hypothesis) {
                        return Err("a note citation belongs to a condition or hypothesis".into());
                    }
                }
                if (!evidence_call_ids.is_empty() && !evidence_paths.is_empty())
                    || has_no_source
                        && citation.is_none()
                        && (!matches!(kind, TaskNoteKind::Hypothesis | TaskNoteKind::Condition)
                            || *scope != TaskNoteScope::Task)
                {
                    return Err(
                        "task notes require exactly one of evidence_call_ids or evidence_paths"
                            .into(),
                    );
                }
                if evidence_call_ids.len() > MAX_TASK_NOTE_SOURCES
                    || evidence_call_ids.iter().any(|id| {
                        id.is_empty() || id.len() > 128 || id.chars().any(char::is_control)
                    })
                    || evidence_call_ids
                        .iter()
                        .collect::<std::collections::HashSet<_>>()
                        .len()
                        != evidence_call_ids.len()
                {
                    return Err(
                        "task notes require 1..=4 distinct observed evidence call IDs".into(),
                    );
                }
                if evidence_paths.len() > MAX_TASK_NOTE_SOURCES
                    || evidence_paths.iter().any(|path| {
                        !crate::resource_path_has_exact_identity(path)
                            || crate::canonical_workspace_relative_path(path).as_deref()
                                != Some(path.as_str())
                    })
                    || evidence_paths
                        .iter()
                        .collect::<std::collections::HashSet<_>>()
                        .len()
                        != evidence_paths.len()
                {
                    return Err(
                        "evidence_paths requires 1..=4 distinct exact workspace-relative paths"
                            .into(),
                    );
                }
            }
        }
        Ok(())
    }
}

pub fn validate_note_id(id: &str) -> Result<(), String> {
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        Err("task note ID must contain 1..=64 letters, digits, hyphens or underscores".into())
    } else {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskNoteEvidence {
    pub run_id: RunId,
    pub turn_id: TurnId,
    pub call_id: String,
    pub tool: String,
    pub ok: bool,
    pub failure: Option<ToolFailureClass>,
    pub summary: String,
    pub output_digest: ContentDigest,
    pub artifact_ref: Option<String>,
    pub resources: Vec<ResourceKey>,
    /// Exact workspace-relative path the native reader observed to be absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub absent_path: Option<String>,
    /// Range rendered by a native file read, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_body: Option<FileBodyWindow>,
    pub verification: Option<VerificationProbe>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskNote {
    pub task_id: TaskId,
    pub id: String,
    pub revision: u64,
    pub kind: TaskNoteKind,
    pub text: String,
    pub directive_revision: u64,
    pub evidence: Vec<TaskNoteEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis: Option<TaskNoteBasis>,
}

impl TaskNote {
    pub fn citation(&self) -> Option<&TaskNoteCitation> {
        self.basis.as_ref()?.citation.as_ref()
    }

    pub fn cited_source_count(&self) -> usize {
        self.basis
            .as_ref()
            .map_or(0, |b| usize::from(b.cited_source_count))
    }

    pub fn direct_observations(&self) -> impl Iterator<Item = &TaskNoteEvidence> {
        self.evidence.iter().skip(self.cited_source_count())
    }
}

/// A returned record's dependencies for final freshness checks. These
/// describe historical scope and never supply a current body or permission.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NoteReplyDependency {
    pub note_id: String,
    pub revision: u64,
    pub files: Vec<FileBodyWindow>,
    pub absent_paths: Vec<String>,
}

/// Counts sources by the coverage of their workspace observations. Sealed
/// artifact integrity is a separate property of the original observation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskNoteCoverage {
    pub confirmed: usize,
    pub changed: usize,
    pub missing: usize,
    pub unconfirmed: usize,
    pub historical: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskNoteApplicability {
    #[default]
    Unknown,
    SourceBound,
    CurrentTask,
    OriginalTaskOnly,
    InstructionChanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskNoteValidity {
    /// Captured resource hashes match. Execution outcomes stay historical
    /// observations and their verification authority is evaluated separately.
    SourcesUnchanged,
    SourceChanged,
    SourceMissing,
    NeedsRevalidation,
    Historical,
    InstructionChanged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskNoteView {
    pub note: TaskNote,
    pub validity: TaskNoteValidity,
    pub changed_resources: Vec<String>,
    #[serde(default)]
    pub coverage: TaskNoteCoverage,
    #[serde(default)]
    pub applicability: TaskNoteApplicability,
}
