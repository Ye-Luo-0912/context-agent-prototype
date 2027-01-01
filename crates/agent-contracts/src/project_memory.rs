//! Model-facing queries and advisory results for published project notes.
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    AgentError, AgentResult, ContentDigest, FileBodyWindow, ResourceKey, RunId, TaskId,
    TaskNoteApplicability, TaskNoteBasis, TaskNoteCoverage, TaskNoteKind, ToolFailureClass, TurnId,
    VerificationProbe,
};

pub const PROJECT_MEMORY_TOOL: &str = "project.memory";
pub const MAX_PROJECT_MEMORY_QUERY_CHARS: usize = 160;
pub const MAX_PROJECT_MEMORY_HITS: usize = 4;
pub const MAX_PROJECT_MEMORY_CURSOR_CHARS: usize = 96;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectMemoryQuery {
    pub query: String,
    pub limit: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(default, skip_serializing_if = "ProjectMemoryView::is_full")]
    pub view: ProjectMemoryView,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectMemoryView {
    #[default]
    Full,
    Summary,
    /// Exact record only. Never a candidate for current project guidance.
    Previous,
    /// One retained, superseded publication per page, newest first.
    History,
}

impl ProjectMemoryView {
    fn is_full(&self) -> bool {
        *self == Self::Full
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProjectMemoryRequest {
    Search(ProjectMemoryQuery),
    Publish {
        id: String,
        expected_revision: u64,
    },
    Withdraw {
        id: String,
        expected_revision: u64,
    },
    /// Atomically replace the existing shared head with a new source-bound
    /// finding. The admitted call always includes the exact prior revision.
    Revise {
        id: String,
        expected_revision: u64,
        text: String,
        evidence_paths: Vec<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectMemoryWriteKind {
    Publish,
    Withdraw,
    Revise,
}

/// Host-bound authority for one catalog change. The model never supplies
/// project scope. The operation digest binds the full admitted arguments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectMemoryWrite {
    pub project: ContentDigest,
    pub kind: ProjectMemoryWriteKind,
    pub note_id: String,
    pub note_revision: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectMemoryArguments {
    op: String,
    query: Option<String>,
    limit: Option<usize>,
    cursor: Option<String>,
    view: Option<ProjectMemoryView>,
    id: Option<String>,
    expected_revision: Option<u64>,
    text: Option<String>,
    evidence_paths: Option<Vec<String>>,
}

impl ProjectMemoryRequest {
    pub fn write_target(&self, project: ContentDigest) -> Option<ProjectMemoryWrite> {
        let (kind, note_id, note_revision) = match self {
            Self::Search(_) => return None,
            Self::Publish {
                id,
                expected_revision,
            } => (ProjectMemoryWriteKind::Publish, id, expected_revision),
            Self::Withdraw {
                id,
                expected_revision,
            } => (ProjectMemoryWriteKind::Withdraw, id, expected_revision),
            Self::Revise {
                id,
                expected_revision,
                ..
            } => (ProjectMemoryWriteKind::Revise, id, expected_revision),
        };
        Some(ProjectMemoryWrite {
            project,
            kind,
            note_id: note_id.clone(),
            note_revision: if kind == ProjectMemoryWriteKind::Revise {
                note_revision.checked_add(1)?
            } else {
                *note_revision
            },
        })
    }

    /// Shared decoder for the built-in handler and host effect binding.
    pub fn from_tool_arguments(arguments: &Value) -> AgentResult<Self> {
        let args = ProjectMemoryArguments::deserialize(arguments)
            .map_err(|error| AgentError::InvalidRequest(format!("project.memory: {error}")))?;
        let invalid = || {
            AgentError::InvalidRequest(
                "project.memory requires a search query or an exact note write. Revision also needs text and evidence_paths.".into()
            )
        };
        let no_query = args.query.is_none()
            && args.limit.is_none()
            && args.cursor.is_none()
            && args.view.is_none();
        let no_finding = args.text.is_none() && args.evidence_paths.is_none();
        let request = match args.op.as_str() {
            "search" if args.id.is_none() && args.expected_revision.is_none() && no_finding => {
                Self::Search(ProjectMemoryQuery {
                    query: args.query.ok_or_else(invalid)?,
                    limit: args.limit.unwrap_or(if args.view == Some(ProjectMemoryView::History) {1} else {3}),
                    cursor: args.cursor,
                    view: args.view.unwrap_or_default(),
                })
            }
            "publish" | "withdraw" if no_query && no_finding => {
                let id = args.id.ok_or_else(invalid)?;
                let expected_revision = args.expected_revision.ok_or_else(invalid)?;
                if args.op == "publish" {
                    Self::Publish {
                        id,
                        expected_revision,
                    }
                } else {
                    Self::Withdraw {
                        id,
                        expected_revision,
                    }
                }
            }
            "revise" if no_query => Self::Revise {
                id: args.id.ok_or_else(invalid)?,
                expected_revision: args.expected_revision.ok_or_else(|| {
                    AgentError::InvalidRequest(
                        "Revision needs an observed shared head in this turn or its exact expected_revision.".into()
                    )
                })?,
                text: args.text.ok_or_else(invalid)?,
                evidence_paths: args.evidence_paths.ok_or_else(invalid)?,
            },
            _ => return Err(invalid()),
        };
        request.validate().map_err(AgentError::InvalidRequest)?;
        Ok(request)
    }

    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Search(query) => query.validate(),
            Self::Revise {
                id,
                expected_revision,
                text,
                evidence_paths,
            } => {
                if *expected_revision == 0 || *expected_revision == u64::MAX {
                    return Err("revise requires an existing revision with a successor".into());
                }
                crate::TaskNoteRequest::Put {
                    attention: None,
                    id: id.clone(),
                    expected_revision: *expected_revision,
                    text: text.clone(),
                    scope: crate::TaskNoteScope::Sources,
                    kind: crate::TaskNoteKind::Finding,
                    evidence_call_ids: Vec::new(),
                    evidence_paths: evidence_paths.clone(),
                }
                .validate()
            }
            Self::Publish {
                id,
                expected_revision,
            }
            | Self::Withdraw {
                id,
                expected_revision,
            } => {
                crate::validate_note_id(id)?;
                if *expected_revision == 0 {
                    return Err("project memory writes require an exact note revision".into());
                }
                Ok(())
            }
        }
    }
}

impl ProjectMemoryQuery {
    pub fn validate(&self) -> Result<(), String> {
        if self.view == ProjectMemoryView::History
            && (self.limit != 1 || self.query.parse::<ContentDigest>().is_err())
        {
            return Err("history requires the exact memory_id and limit 1".into());
        }
        if self.view == ProjectMemoryView::Previous
            && (self.cursor.is_some() || self.query.trim().parse::<ContentDigest>().is_err())
        {
            return Err("previous requires the exact memory_id and no cursor".into());
        }
        if self.query.trim().is_empty()
            || self.query.chars().count() > MAX_PROJECT_MEMORY_QUERY_CHARS
        {
            return Err("project memory query must contain 1..=160 characters".into());
        }
        if !(1..=MAX_PROJECT_MEMORY_HITS).contains(&self.limit) {
            return Err("project memory limit must be 1..=4".into());
        }
        if self.cursor.as_ref().is_some_and(|cursor| {
            cursor.is_empty() || cursor.len() > MAX_PROJECT_MEMORY_CURSOR_CHARS
        }) {
            return Err("invalid project memory cursor".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectMemoryStatus {
    SourcesUnchanged,
    SourceChanged,
    SourceMissing,
    EvidenceMissing,
    EvidenceInvalid,
    NeedsRevalidation,
    Historical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectArtifactStatus {
    Verified,
    Missing,
    Invalid,
    Unavailable,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectMemoryEvidence {
    pub run_id: RunId,
    pub turn_id: TurnId,
    pub call_id: String,
    pub tool: String,
    pub ok: bool,
    pub failure: Option<ToolFailureClass>,
    pub summary: String,
    pub output_digest: ContentDigest,
    pub resources: Vec<ResourceKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub absent_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_body: Option<FileBodyWindow>,
    pub verification: Option<VerificationProbe>,
    pub artifact: Option<ProjectArtifactStatus>,
}

/// Only compares what two retained authorship records cited. Never a
/// current source check, a statement of correctness or a causal claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PublishedFiles {
    Same,
    Changed,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicationChange {
    pub claim_changed: bool,
    pub kind_changed: bool,
    pub cited_files: PublishedFiles,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectMemoryHit {
    pub memory_id: ContentDigest,
    pub source_session: String,
    pub task_id: TaskId,
    pub note_id: String,
    pub note_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by_revision: Option<u64>,
    /// Number of predecessor references, not proof their files are readable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_indexed: Option<usize>,
    /// Absent across a retention gap, even if another later note exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_to_successor: Option<PublicationChange>,
    #[serde(default)]
    pub source_directive_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_basis: Option<TaskNoteBasis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher_directive_revision: Option<u64>,
    #[serde(default)]
    pub applicability: TaskNoteApplicability,
    #[serde(default)]
    pub coverage: TaskNoteCoverage,
    pub kind: TaskNoteKind,
    pub claim: String,
    pub status: ProjectMemoryStatus,
    pub changed_resources: Vec<String>,
    pub missing_resources: Vec<String>,
    pub evidence: Vec<ProjectMemoryEvidence>,
    /// Present in the requested summary view. Use the full memory ID with
    /// the default view and compare the note revision to read these rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_count: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectMemoryPage {
    pub shown: usize,
    pub matching: usize,
    pub source_current: usize,
    #[serde(default)]
    pub usable: usize,
    pub invalidated: usize,
    pub has_more: bool,
}

/// A bounded scan beyond the ranked page, when it has no usable hit.
/// The recommendation is advisory and does not advance the ranked cursor.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectMemoryLookahead {
    pub reviewed: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommendation: Option<ProjectMemoryHit>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectMemoryContinuation {
    pub name: String,
    pub arguments: ProjectMemoryRequest,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectMemorySearch {
    // Keep actionable coverage before the potentially long evidence rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<ProjectMemoryPage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lookahead: Option<ProjectMemoryLookahead>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_next_call: Option<ProjectMemoryContinuation>,
    #[serde(default, skip_serializing_if = "ProjectMemoryView::is_full")]
    pub view: ProjectMemoryView,
    pub matches: Vec<ProjectMemoryHit>,
    pub matching: usize,
    pub truncated: bool,
    /// Resume the same query at the first match not shown in this response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    /// Published notes describe historical observations and model claims.
    pub advisory_only: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn revision_requires_one_bound_head_and_an_exact_finding() {
        let args = json!({"op":"revise","id":"source","expected_revision":1,
            "text":"Updated finding","evidence_paths":["a.txt"]});
        let parse = ProjectMemoryRequest::from_tool_arguments;
        let write = parse(&args)
            .unwrap()
            .write_target(ContentDigest::sha256_bytes(b"p"))
            .unwrap();
        assert_eq!(write.kind, ProjectMemoryWriteKind::Revise);
        assert_eq!(write.note_revision, 2);
        for bad in [
            json!({"expected_revision":null}),
            json!({"expected_revision":0}),
            json!({"expected_revision":u64::MAX}),
            json!({"text":"x".repeat(401)}),
            json!({"op":"publish"}),
            json!({"op":"withdraw"}),
            json!({"query":"x"}),
            json!({"kind":"decision"}),
            json!({"evidence_paths":[]}),
            json!({"evidence_paths":["a","b","c","d","e"]}),
        ] {
            let mut changed = args.clone();
            changed
                .as_object_mut()
                .unwrap()
                .extend(bad.as_object().unwrap().clone());
            assert!(parse(&changed).is_err(), "{bad}");
        }
    }

    #[test]
    fn history_is_a_single_identity_read_with_a_separate_continuation() {
        let id = ContentDigest::sha256_bytes(b"public").to_string();
        let parse = |v| ProjectMemoryRequest::from_tool_arguments(&v);
        let req = parse(json!({"op":"search","query":id,"view":"history"})).unwrap();
        assert!(
            matches!(&req,ProjectMemoryRequest::Search(q) if q.view==ProjectMemoryView::History && q.limit==1 && q.cursor.is_none())
        );
        assert!(
            req.write_target(ContentDigest::sha256_bytes(b"project"))
                .is_none()
        );
        assert!(
            parse(json!({"op":"search","query":id,"view":"history","cursor":"opaque","limit":1}))
                .is_ok()
        );
        for bad in [
            json!({"op":"search","query":"symbol","view":"history"}),
            json!({"op":"search","query":id,"view":"history","limit":2}),
            json!({"op":"search","query":id,"view":"history","cursor":""}),
            json!({"op":"publish","id":"finding","expected_revision":1,"view":"history"}),
            json!({"op":"withdraw","id":"finding","expected_revision":1,"view":"history"}),
            json!({"op":"revise","id":"finding","expected_revision":1,"view":"history","text":"x","evidence_paths":["a"]}),
        ] {
            assert!(parse(bad).is_err());
        }
    }

    #[test]
    fn previous_is_a_point_lookup_not_a_search_or_a_write() {
        let id = ContentDigest::sha256_bytes(b"record").to_string();
        let parse = |value| ProjectMemoryRequest::from_tool_arguments(&value);
        assert!(parse(json!({"op":"search","query":id,"view":"previous"})).is_ok());
        for bad in [
            json!({"op":"search","query":"words","view":"previous"}),
            json!({"op":"search","query":id,"view":"previous","cursor":"x"}),
            json!({"op":"publish","id":"x","expected_revision":1,"view":"previous"}),
            json!({"op":"withdraw","id":"x","expected_revision":1,"view":"previous"}),
        ] {
            assert!(parse(bad).is_err());
        }
    }

    #[test]
    fn memory_search_keeps_the_existing_wire_shape_and_accepts_a_cursor() {
        let original = json!({"op":"search","query":"source","limit":3});
        let request: ProjectMemoryRequest = serde_json::from_value(original.clone()).unwrap();
        assert_eq!(serde_json::to_value(request).unwrap(), original);

        let mut continued = original;
        continued["cursor"] = json!("opaque cursor");
        let request: ProjectMemoryRequest = serde_json::from_value(continued.clone()).unwrap();
        assert_eq!(serde_json::to_value(request).unwrap(), continued);
        continued["unexpected"] = json!(true);
        assert!(serde_json::from_value::<ProjectMemoryRequest>(continued).is_err());
    }
}
