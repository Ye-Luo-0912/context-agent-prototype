//! `RuntimeCheckpoint`: the actor/context/capability snapshot plus a durable
//! Core-authority checkpoint marker.
//!
//! `ContextEngine::checkpoint` alone is not a full checkpoint since the
//! actor gained its own state: the engine captures items, the scope tree,
//! focus and GC state, but not the runtime's `TaskManager`, dynamic
//! capability surface, or Core operation authority. Restoring only the
//! engine state resurrects task scopes the runtime knows nothing about.
//! This type bundles the actor-owned planes and references — but never
//! embeds or rewinds — the durable Core authority journal:
//!
//! ```text
//! RuntimeCheckpoint
//!   ├─ version
//!   ├─ run metadata (run id, creation time)
//!   ├─ TaskManager snapshot (task table + active task)
//!   ├─ current TaskId (the actor's belief, kept in sync with the engine)
//!   ├─ focus and last-issued surface revisions
//!   ├─ context checkpoint (the engine's own JSON state)
//!   ├─ capability surface state (activation + loaded tools per capability)
//!   └─ authority marker (journal lineage + verified durable prefix)
//! ```
//!
//! Tool lifecycle and context-store generation are deliberately optional
//! today: tool lifecycle is derived from the catalog + loaded flags, and
//! store files are durable on disk (only the in-memory `external` list is
//! part of the engine checkpoint).

use std::collections::HashSet;

use agent_contracts::EffectAckDebt;
use agent_contracts::{
    AgentError, AgentResult, AuthorityCheckpointMarker, MAX_COMPLETION_ARTIFACTS,
    MAX_COMPLETION_REF_CHARS, MAX_COMPLETION_SUMMARY_CHARS, RunId, TaskId,
};
use serde::{Deserialize, Serialize};

use crate::task::{
    CompletionDisposition, CompletionRecord, MAX_COMPLETION_BLOCKERS, TaskAnchor, TaskManager,
    TaskRecord, TaskStatus, TaskToolRequirementSet, validate_anchor, validate_tool_requirement_set,
};

/// Bounded reasons why a fully settled batch owes a durable resume
/// checkpoint. Reasons coalesce into one candidate snapshot. Read-only
/// exploration can save new evidence at turn end without writing per read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointDebtReason {
    /// A newly applied full directive must survive process death before its
    /// first model/provider dispatch, even if no tool has run yet.
    DirectiveApplied,
    TaskAnchorChanged,
    TaskNotesChanged,
    ResearchHandoffPrepared,
    ReadWindowsChanged,
    EvidenceReviewRecorded,
    DurableWorkspaceMutation,
    VerificationChanged,
    /// Consumed regeneration allowance is operational history, not tool work.
    ModelOutputRecoveryChanged,
    /// A derived completion-opportunity key was persisted into the bounded
    /// resume state. Once-per-basis offer discipline must survive recovery,
    /// so the write owes a durable snapshot like any other resume change.
    OpportunityOffered,
    /// A deferred terminal completion failed after its operation had been
    /// accepted; the bounded failure projection must survive continuation.
    CompletionCommitFailed,
    /// A completion-gate refusal wrote a durable repair stage that must
    /// survive the deferred safe-point and restart.
    CompletionRepairChanged,
    /// A deliberate round-budget yield with an active task must leave a
    /// resumable snapshot even when the final round was read-only: the
    /// task and its stored directive live only in the runtime planes, so
    /// without a snapshot a later `--restore=latest` finds nothing and the
    /// task cannot be continued across processes.
    BudgetStopYield,
    /// A settled failed turn must retain its latest accepted directive and
    /// execution facts before publishing the terminal and dropping the frame.
    FailedTurnYield,
    /// Cover the committed answer and settled budget of a named autonomous turn.
    CommittedAutonomousTurn,
    /// Anchor the settled budget before a prepared effect can change the workspace.
    BeforeAutonomousEffect,
    /// A workspace observation cursor changed after a committed turn.
    WorkspaceObservationChanged,
}

impl CheckpointDebtReason {
    pub fn name(self) -> &'static str {
        match self {
            Self::DirectiveApplied => "directive_applied",
            Self::TaskAnchorChanged => "task_anchor_changed",
            Self::TaskNotesChanged => "task_notes_changed",
            Self::ResearchHandoffPrepared => "research_handoff_prepared",
            Self::ReadWindowsChanged => "read_windows_changed",
            Self::EvidenceReviewRecorded => "evidence_review_recorded",
            Self::DurableWorkspaceMutation => "durable_workspace_mutation",
            Self::VerificationChanged => "verification_changed",
            Self::ModelOutputRecoveryChanged => "model_output_recovery_changed",
            Self::OpportunityOffered => "opportunity_offered",
            Self::CompletionCommitFailed => "completion_commit_failed",
            Self::CompletionRepairChanged => "completion_repair_changed",
            Self::BudgetStopYield => "budget_stop_yield",
            Self::FailedTurnYield => "failed_turn_yield",
            Self::CommittedAutonomousTurn => "committed_autonomous_turn",
            Self::BeforeAutonomousEffect => "before_autonomous_effect",
            Self::WorkspaceObservationChanged => "workspace_observation_changed",
        }
    }
}

/// Acknowledgement record of one durably written safe-point artifact.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredCheckpoint {
    /// File name inside the store directory.
    pub artifact: String,
    /// Total stored byte length (envelope incl. payload).
    pub bytes: u64,
    /// Sha256 hex over the raw checkpoint payload bytes.
    pub checksum: String,
}

const CHECKPOINT_ENVELOPE_FORMAT: &str = "runtime-checkpoint-envelope-v1";

/// Refuse absurd header lines before parsing; a legitimate envelope of the
/// three fixed keys never approaches this.
pub(crate) const MAX_CHECKPOINT_HEADER_BYTES: usize = 4 * 1024;
/// Hard payload ceiling. A full-plane checkpoint is bounded state, not an
/// archive; larger inputs mean a runaway plane and must fail closed.
pub const MAX_CHECKPOINT_PAYLOAD_BYTES: usize = 16 * 1024 * 1024;
/// Header + payload + newline combined ceiling for one stored artifact.
pub const MAX_CHECKPOINT_ARTIFACT_BYTES: usize =
    MAX_CHECKPOINT_PAYLOAD_BYTES + 2 * MAX_CHECKPOINT_HEADER_BYTES;
/// Artifacts a store retains by default after each durable write; older
/// ones are pruned best-effort while the newest always survives.
pub const DEFAULT_MAX_RETAINED_CHECKPOINTS: usize = 32;
/// Aggregate stored-bytes budget retention enforces on top of the count
/// window: once the surviving artifacts exceed it, the oldest are pruned
/// until they fit (the newest always survives).
pub const DEFAULT_MAX_RETAINED_CHECKPOINT_BYTES: u64 = 64 * 1024 * 1024;
/// Hard row cap for `CheckpointStore::list`; callers may ask for fewer.
pub const MAX_CHECKPOINT_LIST_ROWS: usize = 64;

/// Identify files that may own retained checkpoint references.
/// A matching name requires verification before it can justify deletion.
pub fn is_store_artifact_name(name: &str) -> bool {
    name.starts_with("checkpoint-") && name.ends_with(".json")
}

/// One parsed envelope header line. `payload_bytes` is the declared
/// payload length; the checksum is verified only by
/// [`CheckpointStore::load_verified`], not by listing or retention.
#[derive(Debug, Clone)]
struct EnvelopeHeader {
    payload_bytes: u64,
    resume: Option<ResumeIndex>,
}

/// Emitted only after validating a typed checkpoint. Bind discovery metadata
/// to the payload digest so header damage cannot silently reorder history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResumeIndex {
    snapshot_sequence: u64,
    event_cover_seq: u64,
    workspace_fingerprint: Option<String>,
}

impl ResumeIndex {
    fn of(checkpoint: &RuntimeCheckpoint) -> Self {
        Self {
            snapshot_sequence: checkpoint.snapshot_sequence,
            event_cover_seq: checkpoint.event_cover_seq,
            workspace_fingerprint: workspace_fingerprint(
                checkpoint.run_metadata.task_workspace_binding.as_deref(),
            ),
        }
    }

    fn order(&self) -> (u64, u64) {
        (self.snapshot_sequence, self.event_cover_seq)
    }

    fn checksum(&self, payload_checksum: &str) -> String {
        sha256_hex(
            &serde_json::to_vec(&(payload_checksum, self)).expect("serializable resume index"),
        )
    }

    fn from_header(header: &serde_json::Value) -> Result<Option<Self>, &'static str> {
        let Some(raw) = header.get("resume") else {
            return Ok(None);
        };
        let index: Self =
            serde_json::from_value(raw.clone()).map_err(|_| "resume index is malformed")?;
        let stored = header["resume_checksum"]
            .as_str()
            .ok_or("resume index checksum is missing")?;
        let payload = header["checksum"]
            .as_str()
            .ok_or("payload checksum is missing")?;
        if index.checksum(payload) != stored {
            return Err("resume index checksum mismatch");
        }
        Ok(Some(index))
    }
}

fn workspace_fingerprint(
    binding: Option<&agent_workspace::TaskWorkspaceBinding>,
) -> Option<String> {
    binding.map(agent_workspace::TaskWorkspaceBinding::fingerprint)
}

/// Read and parse the envelope header of one candidate artifact file.
/// `None` for anything that is not a store artifact (missing header,
/// non-envelope JSON, unreadable) — callers skip those instead of failing.
async fn read_envelope_header(path: &std::path::Path) -> Option<EnvelopeHeader> {
    use tokio::io::AsyncReadExt as _;
    let file = tokio::fs::File::open(path).await.ok()?;
    let mut buf = Vec::new();
    file.take(MAX_CHECKPOINT_HEADER_BYTES as u64)
        .read_to_end(&mut buf)
        .await
        .ok()?;
    let split = buf.iter().position(|byte| *byte == b'\n')?;
    let header: serde_json::Value = serde_json::from_slice(&buf[..split]).ok()?;
    if header["format"].as_str()? != CHECKPOINT_ENVELOPE_FORMAT {
        return None;
    }
    Some(EnvelopeHeader {
        payload_bytes: header["payload_bytes"].as_u64()?,
        resume: ResumeIndex::from_header(&header).ok()?,
    })
}

/// Actor-owned atomic checkpoint artifact store under the workspace state
/// directory. A write lands as a unique temp file renamed onto its final
/// name inside the same directory, so a reader never observes a partial
/// checkpoint. The stored form is one header line (format + payload
/// checksum + length) followed by the raw checkpoint payload bytes; load
/// verifies both before returning anything, so corruption or truncation is
/// refused instead of silently restored. File data crosses an OS sync
/// barrier before the rename; parent-directory sync is attempted on a
/// best-effort basis because Windows does not expose it portably — that
/// platform limitation stays explicit rather than claimed away.
pub struct CheckpointStore {
    dir: std::path::PathBuf,
}

impl CheckpointStore {
    pub fn new(dir: impl Into<std::path::PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// Write one checkpoint payload atomically and return its artifact
    /// acknowledgement. Unique names keep every successful write
    /// addressable; retention/cleanup stays a host concern.
    pub async fn write_atomic(&self, payload: &[u8]) -> AgentResult<StoredCheckpoint> {
        self.write_atomic_bounded(payload, DEFAULT_MAX_RETAINED_CHECKPOINTS)
            .await
    }

    /// The bounded form of [`Self::write_atomic`]: refuses payloads or
    /// projected artifacts beyond the explicit caps, and after a durable
    /// rename prunes the store down to `keep` newest artifacts (the just-
    /// written one is the newest and is never pruned).
    pub async fn write_atomic_bounded(
        &self,
        payload: &[u8],
        keep: usize,
    ) -> AgentResult<StoredCheckpoint> {
        self.write_envelope(payload, keep, None).await
    }

    pub async fn write_runtime_checkpoint(
        &self,
        snapshot: &RuntimeCheckpoint,
    ) -> AgentResult<StoredCheckpoint> {
        snapshot.validate()?;
        let payload = serde_json::to_vec(snapshot)
            .map_err(|error| AgentError::Internal(format!("serialize checkpoint: {error}")))?;
        let resume = ResumeIndex::of(snapshot);
        self.write_envelope(&payload, DEFAULT_MAX_RETAINED_CHECKPOINTS, Some(&resume))
            .await
    }

    async fn write_envelope(
        &self,
        payload: &[u8],
        keep: usize,
        resume: Option<&ResumeIndex>,
    ) -> AgentResult<StoredCheckpoint> {
        if payload.len() > MAX_CHECKPOINT_PAYLOAD_BYTES {
            return Err(AgentError::InvalidRequest(format!(
                "checkpoint payload is {} bytes; the limit is {MAX_CHECKPOINT_PAYLOAD_BYTES}",
                payload.len()
            )));
        }
        if keep == 0 {
            return Err(AgentError::InvalidRequest(
                "checkpoint retention must keep at least one artifact".into(),
            ));
        }
        tokio::fs::create_dir_all(&self.dir)
            .await
            .map_err(|error| {
                AgentError::InvalidRequest(format!("checkpoint dir unavailable: {error}"))
            })?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|since| since.as_millis())
            .unwrap_or_default();
        let artifact = format!("checkpoint-{now}-{}.json", RunId::new());
        let checksum = sha256_hex(payload);
        let mut stored: Vec<u8> = Vec::with_capacity(payload.len() + 160);
        let mut header = serde_json::json!({
            "format": CHECKPOINT_ENVELOPE_FORMAT,
            "checksum": checksum,
            "payload_bytes": payload.len(),
        });
        if let Some(resume) = resume {
            header["resume"] = serde_json::json!(resume);
            header["resume_checksum"] = serde_json::json!(resume.checksum(&checksum));
        }
        stored.extend_from_slice(header.to_string().as_bytes());
        stored.push(b'\n');
        stored.extend_from_slice(payload);
        if stored.len() > MAX_CHECKPOINT_ARTIFACT_BYTES {
            return Err(AgentError::InvalidRequest(format!(
                "checkpoint artifact is {} bytes; the limit is {MAX_CHECKPOINT_ARTIFACT_BYTES}",
                stored.len()
            )));
        }
        let temp = self.dir.join(format!(".{artifact}.tmp"));
        let final_path = self.dir.join(&artifact);
        write_and_sync(&temp, &stored).await.map_err(|error| {
            AgentError::InvalidRequest(format!("checkpoint write failed: {error}"))
        })?;
        // Durability acceptance kill point: the temp file is synced but the
        // atomic rename never happens, leaving a torn write on disk.
        crate::crash::failpoint("checkpoint-after-temp-write");
        tokio::fs::rename(&temp, &final_path)
            .await
            .map_err(|error| {
                AgentError::InvalidRequest(format!("checkpoint rename failed: {error}"))
            })?;
        sync_directory_best_effort(&self.dir).await;
        self.prune_retained(
            keep,
            DEFAULT_MAX_RETAINED_CHECKPOINT_BYTES,
            Some(&final_path),
            resume.is_some(),
        )
        .await;
        Ok(StoredCheckpoint {
            artifact,
            bytes: stored.len() as u64,
            checksum,
        })
    }

    /// Protect the artifact this write will acknowledge, regardless of the
    /// filesystem clock. Typed checkpoints carry the Actor's logical order.
    /// A failed unlink leaves extra retained bytes without invalidating the
    /// publication that triggered retention.
    async fn prune_retained(
        &self,
        keep: usize,
        max_total_bytes: u64,
        published: Option<&std::path::Path>,
        prefer_logical_order: bool,
    ) {
        let mut entries = Vec::new();
        let Ok(mut reader) = tokio::fs::read_dir(&self.dir).await else {
            return;
        };
        while let Ok(Some(entry)) = reader.next_entry().await {
            let Ok(metadata) = entry.metadata().await else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            if !metadata.is_file() || !is_store_artifact_name(&name) {
                continue;
            }
            // Only artifacts this store actually wrote compete for the
            // retention window; a foreign or corrupt file must neither be
            // deleted by, nor evict a real artifact from, retention.
            let Some(header) = read_envelope_header(&entry.path()).await else {
                continue;
            };
            let path = entry.path();
            entries.push((
                published.is_some_and(|published| published == path),
                header
                    .resume
                    .filter(|_| prefer_logical_order)
                    .map(|index| index.order()),
                metadata.modified().unwrap_or(std::time::UNIX_EPOCH),
                path,
                metadata.len(),
            ));
        }
        // A legacy file has no verified order in its header. Preserve the
        // legacy retention rule until the entire comparison set is indexed.
        let logical = entries.iter().all(|entry| entry.1.is_some());
        entries.sort_unstable_by(|left, right| {
            (right.0, right.1.filter(|_| logical), right.2, &right.3).cmp(&(
                left.0,
                left.1.filter(|_| logical),
                left.2,
                &left.3,
            ))
        });
        let mut kept_bytes = 0u64;
        for (index, (_, _, _, path, size)) in entries.into_iter().enumerate() {
            if index > 0 && (index >= keep || kept_bytes.saturating_add(size) > max_total_bytes) {
                let _ = tokio::fs::remove_file(path).await;
                continue;
            }
            kept_bytes += size;
        }
    }

    /// Load and verify one acknowledged artifact by name. Refuses unknown
    /// files, truncated payloads, checksum mismatches and wrong envelopes
    /// before any bytes reach the caller.
    pub async fn load_verified(&self, artifact: &str) -> AgentResult<Vec<u8>> {
        let stored = self.load_stored(artifact).await?;
        verify_envelope_bytes(artifact, &stored)
    }

    async fn load_stored(&self, artifact: &str) -> AgentResult<Vec<u8>> {
        // The name comes from an ack/event, never from model output; still,
        // refuse anything path-like outright.
        if !valid_artifact_name(artifact) {
            return Err(AgentError::InvalidRequest(
                "invalid checkpoint artifact name".into(),
            ));
        }
        let path = self.dir.join(artifact);
        let file = tokio::fs::File::open(&path).await.map_err(|error| {
            AgentError::InvalidRequest(format!(
                "checkpoint artifact {artifact} unreadable: {error}"
            ))
        })?;
        read_checkpoint_bounded(file, artifact).await
    }

    /// Select by the logical checkpoint clock. Always verify retained bytes;
    /// indexed artifacts avoid rebuilding every older task and context plane.
    pub async fn load_latest_runtime_checkpoint(
        &self,
        binding: Option<&agent_workspace::TaskWorkspaceBinding>,
    ) -> AgentResult<Option<RuntimeCheckpoint>> {
        let mut inventory = self.scan_retained().await?;
        let fingerprint = workspace_fingerprint(binding);
        let mut latest = None::<(ResumeIndex, VerifiedRetainedCheckpoint)>;
        let mut latest_conflicts = false;
        while let Some(candidate) = inventory.next_verified().await? {
            let index = match &candidate.resume {
                Some(index) => index.clone(),
                None => ResumeIndex::of(&decode_checkpoint_bytes(candidate.payload())?),
            };
            if index.workspace_fingerprint != fingerprint {
                return Err(AgentError::RecoveryRequired(
                    "session checkpoint workspace binding does not match its verified storage"
                        .into(),
                ));
            }
            if let Some((existing, retained)) = &latest
                && index.order() <= existing.order()
            {
                // Two captures can have the same logical clock and state,
                // with different metadata timestamps and byte checksums.
                latest_conflicts |= index.order() == existing.order()
                    && candidate.checksum != retained.checksum
                    && !same_snapshot_at_different_capture_times(
                        retained.payload(),
                        candidate.payload(),
                    );
                continue;
            }
            latest_conflicts = false;
            latest = Some((index, candidate));
        }
        if latest_conflicts {
            return Err(AgentError::RecoveryRequired(
                "different checkpoints claim the same newest session snapshot sequence".into(),
            ));
        }
        let Some((index, artifact)) = latest else {
            return Ok(None);
        };
        let checkpoint = decode_checkpoint_bytes(artifact.payload())?;
        if ResumeIndex::of(&checkpoint) != index
            || checkpoint.run_metadata.task_workspace_binding.as_deref() != binding
        {
            return Err(AgentError::RecoveryRequired(
                "session checkpoint resume index does not match its payload".into(),
            ));
        }
        Ok(Some(checkpoint))
    }

    /// Stream all retained owners under the caller's existing session lease.
    /// Consuming this scan to EOF verifies each envelope with bounded storage.
    pub async fn scan_retained(&self) -> AgentResult<RetainedCheckpointScan> {
        let directory = agent_workspace::ConfinedDir::open_root(&self.dir).map_err(|error| {
            AgentError::RecoveryRequired(format!("open retained checkpoint directory: {error}"))
        })?;
        let entries = tokio::fs::read_dir(&self.dir).await.map_err(|error| {
            AgentError::RecoveryRequired(format!("scan retained checkpoint directory: {error}"))
        })?;
        Ok(RetainedCheckpointScan { directory, entries })
    }

    /// Bounded newest-first listing of verified store artifacts. Foreign
    /// files and envelope-less lookalikes are skipped rather than surfaced
    /// or failed upon: the listing is discovery, not validation.
    pub async fn list(&self, limit: usize) -> AgentResult<Vec<ListedCheckpoint>> {
        Ok(self.list_with_status(limit).await?.rows)
    }

    /// Available rows and whether every possible retained owner was inspected.
    /// This bounded listing is for display. Recovery uses the retained scan.
    pub async fn list_with_status(&self, limit: usize) -> AgentResult<CheckpointListing> {
        let limit = limit.min(MAX_CHECKPOINT_LIST_ROWS);
        let mut complete = true;
        let mut rows: Vec<ListedCheckpoint> = Vec::new();
        let mut reader = tokio::fs::read_dir(&self.dir).await.map_err(|error| {
            AgentError::InvalidRequest(format!("checkpoint dir unavailable: {error}"))
        })?;
        while let Some(entry) = reader.next_entry().await.map_err(|error| {
            AgentError::InvalidRequest(format!("checkpoint dir read failed: {error}"))
        })? {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !is_store_artifact_name(&name) {
                continue;
            }
            let Ok(metadata) = entry.metadata().await else {
                complete = false;
                continue;
            };
            if !metadata.is_file() {
                complete = false;
                continue;
            }
            let Some(header) = read_envelope_header(&entry.path()).await else {
                complete = false;
                continue;
            };
            rows.push(ListedCheckpoint {
                artifact: name,
                payload_bytes: header.payload_bytes,
                modified: metadata
                    .modified()
                    .unwrap_or(std::time::SystemTime::UNIX_EPOCH),
            });
        }
        rows.sort_by_key(|row| std::cmp::Reverse(row.modified));
        complete &= rows.len() <= limit;
        rows.truncate(limit);
        Ok(CheckpointListing { rows, complete })
    }
}

/// Complete, unsorted inventory used by restore and recovery-root collection.
pub struct RetainedCheckpointScan {
    directory: agent_workspace::ConfinedDir,
    entries: tokio::fs::ReadDir,
}

pub struct VerifiedRetainedCheckpoint {
    stored: Vec<u8>,
    payload_offset: usize,
    checksum: String,
    resume: Option<ResumeIndex>,
}

impl VerifiedRetainedCheckpoint {
    pub fn payload(&self) -> &[u8] {
        &self.stored[self.payload_offset..]
    }
}

impl RetainedCheckpointScan {
    pub async fn next_verified(&mut self) -> AgentResult<Option<VerifiedRetainedCheckpoint>> {
        while let Some(entry) = self.entries.next_entry().await.map_err(|error| {
            AgentError::RecoveryRequired(format!("read retained checkpoint directory: {error}"))
        })? {
            let name = entry.file_name();
            if !is_store_artifact_name(&name.to_string_lossy()) {
                continue;
            }
            let artifact = name
                .to_str()
                .filter(|name| valid_artifact_name(name))
                .ok_or_else(|| {
                    AgentError::RecoveryRequired("invalid retained checkpoint artifact name".into())
                })?;
            // Open relative to the pinned directory. A symlink, reparse
            // point or changed file type cannot be a verified owner.
            let file = self.directory.child_file(&name).map_err(|error| {
                AgentError::RecoveryRequired(format!(
                    "open retained checkpoint {artifact}: {error}"
                ))
            })?;
            let stored = read_checkpoint_bounded(tokio::fs::File::from_std(file), artifact).await?;
            let envelope = verify_envelope(artifact, &stored)?;
            return Ok(Some(VerifiedRetainedCheckpoint {
                payload_offset: stored.len() - envelope.payload.len(),
                checksum: envelope.checksum,
                resume: envelope.resume,
                stored,
            }));
        }
        Ok(None)
    }
}

fn valid_artifact_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn same_snapshot_at_different_capture_times(left: &[u8], right: &[u8]) -> bool {
    fn normalized(payload: &[u8]) -> Option<serde_json::Value> {
        let mut value: serde_json::Value = serde_json::from_slice(payload).ok()?;
        let stamp = value.get_mut("run_metadata")?.get_mut("created_at_ms")?;
        stamp.as_u64()?;
        *stamp = serde_json::Value::from(0);
        Some(value)
    }

    normalized(left).is_some_and(|left_state| normalized(right).as_ref() == Some(&left_state))
        && decode_checkpoint_bytes(left).is_ok()
        && decode_checkpoint_bytes(right).is_ok()
}

async fn read_checkpoint_bounded(
    reader: impl tokio::io::AsyncRead + Unpin,
    artifact: &str,
) -> AgentResult<Vec<u8>> {
    use tokio::io::AsyncReadExt as _;
    let mut stored = Vec::new();
    reader
        .take(MAX_CHECKPOINT_ARTIFACT_BYTES as u64 + 1)
        .read_to_end(&mut stored)
        .await
        .map_err(|error| {
            AgentError::InvalidRequest(format!(
                "checkpoint artifact {artifact} unreadable: {error}"
            ))
        })?;
    if stored.len() > MAX_CHECKPOINT_ARTIFACT_BYTES {
        return Err(AgentError::InvalidRequest(format!(
            "checkpoint artifact {artifact} exceeds its byte bounds"
        )));
    }
    Ok(stored)
}

#[derive(Debug, Clone)]
pub struct CheckpointListing {
    pub rows: Vec<ListedCheckpoint>,
    pub complete: bool,
}

/// One discovered store artifact. `payload_bytes` is the envelope-declared
/// checkpoint size (not the on-disk envelope size).
#[derive(Debug, Clone)]
pub struct ListedCheckpoint {
    /// File name inside the store directory; restore accepts it back.
    pub artifact: String,
    pub payload_bytes: u64,
    pub modified: std::time::SystemTime,
}

/// Verify a stored envelope artifact (header line + payload) and return
/// the payload bytes. Shared by store loads and product-file decoding.
fn verify_envelope_bytes(artifact: &str, stored: &[u8]) -> AgentResult<Vec<u8>> {
    Ok(verify_envelope(artifact, stored)?.payload.to_vec())
}

struct VerifiedEnvelope<'a> {
    payload: &'a [u8],
    checksum: String,
    resume: Option<ResumeIndex>,
}

fn verify_envelope<'a>(artifact: &str, stored: &'a [u8]) -> AgentResult<VerifiedEnvelope<'a>> {
    let split = stored
        .iter()
        .position(|byte| *byte == b'\n')
        .ok_or_else(|| {
            AgentError::InvalidRequest(format!("checkpoint artifact {artifact} has no header"))
        })?;
    if split > MAX_CHECKPOINT_HEADER_BYTES {
        return Err(AgentError::InvalidRequest(format!(
            "checkpoint artifact {artifact} header exceeds its byte bound"
        )));
    }
    let header: serde_json::Value = serde_json::from_slice(&stored[..split]).map_err(|error| {
        AgentError::InvalidRequest(format!(
            "checkpoint artifact {artifact} header malformed: {error}"
        ))
    })?;
    if header["format"] != CHECKPOINT_ENVELOPE_FORMAT {
        return Err(AgentError::InvalidRequest(format!(
            "checkpoint artifact {artifact} is not a {} envelope",
            CHECKPOINT_ENVELOPE_FORMAT
        )));
    }
    let expected_checksum = header["checksum"].as_str().ok_or_else(|| {
        AgentError::InvalidRequest(format!(
            "checkpoint artifact {artifact} header has no checksum"
        ))
    })?;
    let payload_bytes = header["payload_bytes"].as_u64().ok_or_else(|| {
        AgentError::InvalidRequest(format!(
            "checkpoint artifact {artifact} header has no payload length"
        ))
    })? as usize;
    if payload_bytes > MAX_CHECKPOINT_PAYLOAD_BYTES || stored.len() > MAX_CHECKPOINT_ARTIFACT_BYTES
    {
        return Err(AgentError::InvalidRequest(format!(
            "checkpoint artifact {artifact} exceeds its byte bounds"
        )));
    }
    let payload = &stored[split + 1..];
    if payload.len() != payload_bytes {
        return Err(AgentError::InvalidRequest(format!(
            "checkpoint artifact {artifact} is truncated: {} of {payload_bytes} bytes",
            payload.len()
        )));
    }
    if sha256_hex(payload) != expected_checksum {
        return Err(AgentError::InvalidRequest(format!(
            "checkpoint artifact {artifact} fails its checksum"
        )));
    }
    let resume = ResumeIndex::from_header(&header).map_err(|error| {
        AgentError::InvalidRequest(format!("checkpoint artifact {artifact}: {error}"))
    })?;
    Ok(VerifiedEnvelope {
        payload,
        checksum: expected_checksum.to_owned(),
        resume,
    })
}

/// Decode one checkpoint file in any format a product host may have
/// written: an envelope artifact (checksum-verified, the authoritative
/// store form) or the legacy raw pretty JSON the first TUI releases saved
/// by hand. Anything else — truncated envelopes, foreign JSON, other
/// formats — fails closed with a typed error before any restore can start.
///
/// EXEC-4 residual (R2-12): the read itself is bounded — one open handle,
/// a `take(cap + 1)` read, so an oversized file is refused BY NAME during
/// the read and its bytes never fully land in memory. Reading from the
/// handle (not from a stat) also makes a post-open size change irrelevant:
/// the file that is read is exactly the file that is judged. Startup
/// `--restore`, latest-restore and the interactive TUI entry all share this
/// helper, so one bound covers every product entry.
pub fn decode_checkpoint_file(path: &std::path::Path) -> AgentResult<RuntimeCheckpoint> {
    let label = path.display().to_string();
    use std::io::Read;
    let file = std::fs::File::open(path).map_err(|error| {
        AgentError::InvalidRequest(format!("checkpoint file {label} unreadable: {error}"))
    })?;
    let mut stored = Vec::new();
    file.take(MAX_CHECKPOINT_ARTIFACT_BYTES as u64 + 1)
        .read_to_end(&mut stored)
        .map_err(|error| {
            AgentError::InvalidRequest(format!("checkpoint file {label} unreadable: {error}"))
        })?;
    if stored.len() > MAX_CHECKPOINT_ARTIFACT_BYTES {
        return Err(AgentError::InvalidRequest(format!(
            "checkpoint file {label} exceeds the checkpoint artifact bound ({MAX_CHECKPOINT_ARTIFACT_BYTES}); nothing was loaded"
        )));
    }
    decode_checkpoint_bytes(&stored).map_err(|error| {
        AgentError::InvalidRequest(format!(
            "checkpoint file {label} refused before any mutation: {error}"
        ))
    })
}

/// The in-memory core of [`decode_checkpoint_file`]: envelope first (its
/// errors stay fatal — an envelope-looking file is never reinterpreted),
/// then the legacy raw `RuntimeCheckpoint` JSON with full validation.
pub fn decode_checkpoint_bytes(stored: &[u8]) -> AgentResult<RuntimeCheckpoint> {
    if let Some(split) = stored.iter().position(|byte| *byte == b'\n')
        && let Ok(header) = serde_json::from_slice::<serde_json::Value>(&stored[..split])
        && header["format"].as_str() == Some(CHECKPOINT_ENVELOPE_FORMAT)
    {
        let payload = verify_envelope_bytes("file", stored)?;
        let checkpoint: RuntimeCheckpoint = serde_json::from_slice(&payload).map_err(|error| {
            AgentError::InvalidRequest(format!("checkpoint payload parse failed: {error}"))
        })?;
        checkpoint.validate()?;
        return Ok(checkpoint);
    }
    let checkpoint: RuntimeCheckpoint = serde_json::from_slice(stored).map_err(|error| {
        AgentError::InvalidRequest(format!(
            "not a runtime checkpoint (tried envelope v1 and legacy raw JSON): {error}"
        ))
    })?;
    checkpoint.validate()?;
    Ok(checkpoint)
}

async fn write_and_sync(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt as _;
    let mut file = tokio::fs::File::create(path).await?;
    file.write_all(bytes).await?;
    file.sync_all().await?;
    Ok(())
}

/// Best-effort directory-entry durability. Platforms without portable
/// directory fsync (Windows) simply skip it; the limitation is part of the
/// contract, not hidden behind a fake success.
async fn sync_directory_best_effort(dir: &std::path::Path) {
    if let Ok(file) = tokio::fs::File::open(dir).await {
        let _ = file.sync_all().await;
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    // agent-runtime depends on agent-contracts only for hashing-free
    // types; pull the digest through the workspace-shared sha2 crate.
    use sha2::{Digest as _, Sha256};
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

/// Bump when the checkpoint shape changes; restore rejects mismatches.
pub const RUNTIME_CHECKPOINT_VERSION: u32 = 4;

/// Bounded set of unresolved effect-acknowledgement debts a checkpoint may
/// carry. The recovery fence makes later mutation impossible while any
/// debt is unresolved, so a bounded newest-window cannot silently drop a
/// growing backlog: overflow refuses the checkpoint capture instead.
pub const MAX_CHECKPOINT_ACK_DEBTS: usize = 8;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeCheckpoint {
    pub version: u32,
    pub run_metadata: RunMetadata,
    pub tasks: TaskManagerSnapshot,
    /// The task the actor believes is current. Restored so the runtime and
    /// the engine agree on which scopes are active.
    pub current_task_id: Option<TaskId>,
    /// Revision of runtime-owned focus inputs used to fence derived round
    /// surfaces. Defaults only so a v1 payload can deserialize and receive
    /// the explicit unsupported-version error from `validate`.
    #[serde(default)]
    pub focus_revision: u64,
    /// Last issued round-surface identity. Persisting it prevents revision
    /// reuse after restore.
    #[serde(default)]
    pub last_surface_revision: u64,
    /// The context engine's own checkpoint (items, scope tree, focus, GC
    /// state, external store entries).
    pub context: serde_json::Value,
    /// Dynamic capability surface state, applied by the host on restore.
    #[serde(default)]
    pub capabilities: Vec<CapabilitySnapshot>,
    /// A read-only reference to one verified durable prefix of Core's
    /// operation-authority journal. It is absent only for explicitly
    /// ephemeral, in-process compositions with no operation journal.
    /// Restore validates this marker against the live Core before any
    /// mutation and never installs its epoch or journal state.
    #[serde(default)]
    pub authority: Option<AuthorityCheckpointMarker>,
    /// Actor-owned monotonic snapshot-sequence allocator watermark at
    /// capture time. Ordering identity for durability, independent of
    /// task-anchor revisions. Serde-defaulted so version-4 payloads written
    /// before the field existed still load; restore takes the max against
    /// the live allocator so a continued lineage never moves backwards.
    #[serde(default)]
    pub snapshot_sequence: u64,
    /// Capability-surface generation the capabilities plane was captured
    /// under (handshake-verified stable). Zero without a registry.
    #[serde(default)]
    pub capability_generation: u64,
    /// Unresolved effect-acknowledgement debts captured with the run. A
    /// restored runtime re-fences mutation until each debt is reconciled
    /// against the broker journal's durable truth; Applied/NotApplied
    /// resolutions leave the set, an Ambiguous resolution keeps it and the
    /// fence. Serde-defaulted so older payloads still load. Bounded: the
    /// validator refuses more than `MAX_CHECKPOINT_ACK_DEBTS` entries.
    #[serde(default)]
    pub unresolved_ack_debts: Vec<EffectAckDebt>,
    /// Last event-journal sequence already reflected by the captured
    /// runtime/context planes. Recovery replays strictly after this cursor;
    /// old v4 payloads default to zero and retain legacy behavior.
    #[serde(default)]
    pub event_cover_seq: u64,
    /// This checkpoint is itself the durable commit anchor for one terminal
    /// task/context transaction. It may be newer than the last journal
    /// barrier if the process dies in the checkpoint-to-audit window.
    #[serde(default)]
    pub terminal_commit: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunMetadata {
    pub run_id: RunId,
    pub created_at_ms: u64,
    /// An operator-selected rollout pins the actual effective policy text.
    /// It is restored only against a policy loaded by the current host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_policy_pin: Option<agent_contracts::ContentDigest>,
    /// Key-free identity of the serving this run was captured under
    /// (`provider_profile_digest` from the composition root). Empty when
    /// the composition did not provide one (demo/mock or eval harnesses
    /// that record the tuple in their own manifests). Serde-defaulted so
    /// older v4 payloads still load.
    #[serde(default)]
    pub provider_profile_digest: String,
    /// Host allocation binding, including immutable snapshot/object identity.
    /// It is checked against the current host before any restore mutation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_workspace_binding: Option<Box<agent_workspace::TaskWorkspaceBinding>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskManagerSnapshot {
    pub tasks: Vec<TaskRecordSnapshot>,
    pub active: Option<TaskId>,
    /// One immutable outcome per completed task, in completion order.
    /// Defaults only to permit explicit rejection of legacy v2 payloads.
    #[serde(default)]
    pub completed: Vec<CompletionRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskRecordSnapshot {
    /// Cost reservations only: no prompt bodies, KV or speculative residency.
    #[serde(
        default,
        skip_serializing_if = "agent_contracts::PromptCacheLedger::is_empty"
    )]
    pub cache_ledger: agent_contracts::PromptCacheLedger,
    pub id: TaskId,
    pub goal: String,
    pub status: TaskStatus,
    pub created_at_ms: u64,
    pub last_active_ms: u64,
    /// Defaults only to permit explicit rejection of legacy v1 payloads;
    /// there is intentionally no v1-to-v2 migration.
    #[serde(default)]
    pub tool_requirements: TaskToolRequirementSet,
    /// Defaults only to permit explicit rejection of legacy v2 payloads;
    /// there is intentionally no v2-to-v3 migration.
    #[serde(default)]
    pub anchor: TaskAnchor,
    #[serde(default)]
    pub resume: crate::execution::ExecutionState,
    /// Current user-turn directive. Empty on legacy checkpoints.
    #[serde(default)]
    pub turn_intent: String,
    /// The complete current instruction is an existing sealed input ref,
    /// or a byte-bounded inline body for compositions without artifacts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_directive: Option<crate::TaskDirective>,
    #[serde(
        default,
        skip_serializing_if = "crate::TaskDirectiveHistory::is_legacy_empty"
    )]
    pub directive_history: crate::TaskDirectiveHistory,
}

/// One dynamic capability's activation plus bounded mechanical tool
/// readiness/residency. The checkpoint intentionally does not carry a live
/// host-persistent source: current composition must re-establish that intent,
/// while restored-only rows remain eligible for lease reconciliation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapabilitySnapshot {
    pub id: String,
    pub activation: agent_contracts::CapabilityActivation,
    /// Legacy whole-capability loaded flag, kept so old checkpoints round
    /// trip. New checkpoints write it as "at least one tool loaded" so
    /// older readers still see a non-empty surface; a non-empty `loaded_tools`
    /// list is the authoritative form.
    #[serde(default)]
    pub loaded: bool,
    /// Per-tool readiness state (authoritative since the per-tool lifecycle).
    /// It includes Loaded and Warm rows so reload remains cheap; empty means
    /// no retained readiness for this capability.
    #[serde(default)]
    pub loaded_tools: Vec<String>,
}

impl RuntimeCheckpoint {
    /// Validate the redundant task authority fields before any restore-side
    /// mutation. A checkpoint is untrusted input: `tasks.active`, the
    /// actor's `current_task_id`, and the record carrying `Active` must name
    /// exactly the same task.
    pub fn validate(&self) -> AgentResult<()> {
        if let Some(binding) = &self.run_metadata.task_workspace_binding
            && (self
                .tasks
                .tasks
                .iter()
                .any(|task| task.id != binding.task_id)
                || self.current_task_id.is_some_and(|id| id != binding.task_id))
        {
            return Err(AgentError::InvalidRequest(
                "checkpoint task does not match its isolated workspace binding".into(),
            ));
        }
        if self.version != RUNTIME_CHECKPOINT_VERSION {
            return Err(AgentError::InvalidRequest(format!(
                "checkpoint version {} is not supported (expected {}); automatic migration is not available",
                self.version, RUNTIME_CHECKPOINT_VERSION
            )));
        }

        if let Some(marker) = &self.authority {
            marker.validate().map_err(|error| {
                AgentError::InvalidRequest(format!(
                    "checkpoint has an invalid authority marker: {error}"
                ))
            })?;
        }

        if self.unresolved_ack_debts.len() > MAX_CHECKPOINT_ACK_DEBTS {
            return Err(AgentError::InvalidRequest(format!(
                "checkpoint carries {} unresolved ack debts, above the {} cap",
                self.unresolved_ack_debts.len(),
                MAX_CHECKPOINT_ACK_DEBTS
            )));
        }
        for debt in &self.unresolved_ack_debts {
            debt.validate().map_err(|error| {
                AgentError::InvalidRequest(format!(
                    "checkpoint carries an invalid ack debt: {error}"
                ))
            })?;
        }

        if self.tasks.active != self.current_task_id {
            return Err(AgentError::InvalidRequest(
                "checkpoint task authority is inconsistent: tasks.active and current_task_id differ"
                    .into(),
            ));
        }

        if self.terminal_commit
            && (self.current_task_id.is_some()
                || self.tasks.active.is_some()
                || self.tasks.completed.is_empty())
        {
            return Err(AgentError::InvalidRequest(
                "terminal checkpoint must have no active/current task and at least one completion record"
                    .into(),
            ));
        }

        let mut task_ids = HashSet::new();
        let mut active_records = Vec::new();
        for task in &self.tasks.tasks {
            if !task_ids.insert(task.id) {
                return Err(AgentError::InvalidRequest(format!(
                    "checkpoint contains duplicate task id {}",
                    task.id
                )));
            }
            if task.status == TaskStatus::Active {
                active_records.push(task.id);
            }
            validate_tool_requirement_set(&task.tool_requirements).map_err(|error| {
                AgentError::InvalidRequest(format!(
                    "checkpoint task {} has invalid tool requirements: {error}",
                    task.id
                ))
            })?;
            validate_anchor(task.id, &task.anchor).map_err(|error| {
                AgentError::InvalidRequest(format!(
                    "checkpoint task {} has an invalid anchor: {error}",
                    task.id
                ))
            })?;
            crate::execution::validate_resume(&task.resume)
                .and_then(|()| {
                    task.resume
                        .workspace_baseline
                        .as_deref()
                        .map_or(Ok(()), |v| v.validate(Some(task.id)))
                })
                .and_then(|()| task.resume.validate_validation_task_identity(task.id))
                .and_then(|()| task.resume.task_notes.validate(Some(task.id)))
                .and_then(|()| {
                    task.anchor
                        .resume_notes
                        .as_ref()
                        .map_or(Ok(()), |selection| {
                            selection.validate_ledger(&task.resume.task_notes, true)
                        })
                })
                .and_then(|()| {
                    if task
                        .resume
                        .research_handoff
                        .as_deref()
                        .is_some_and(|h| h.task_id != task.id)
                    {
                        return Err("retained research belongs to another task".into());
                    }
                    Ok(())
                })
                .and_then(|()| {
                    crate::execution::read_views::validate(
                        &task.resume.investigations,
                        Some(task.id),
                    )
                })
                .and_then(|()| {
                    if task.resume.investigations.iter().all(|v| {
                        task.directive_history
                            .prior
                            .iter()
                            .chain(task.current_directive.iter())
                            .any(|d| d.input.input_id == Some(v.input_id))
                    }) {
                        Ok(())
                    } else {
                        Err("investigation belongs to a retired input".into())
                    }
                })
                .map_err(|error| {
                    AgentError::InvalidRequest(format!(
                        "checkpoint task {} has an invalid resume point: {error}",
                        task.id
                    ))
                })?;
            if task.turn_intent.chars().count() > agent_contracts::MAX_TASK_ANCHOR_TEXT_CHARS {
                return Err(AgentError::InvalidRequest(
                    "checkpoint directive preview exceeds its character limit".into(),
                ));
            }
            if let Some(directive) = &task.current_directive {
                directive.validate(task.id)?;
            }
            task.directive_history
                .validate(task.id, task.current_directive.as_ref())?;
        }

        match self.current_task_id {
            Some(current) if active_records.as_slice() != [current] => {
                return Err(AgentError::InvalidRequest(format!(
                    "checkpoint current task {current} must be the only active task record"
                )));
            }
            None if !active_records.is_empty() => {
                return Err(AgentError::InvalidRequest(
                    "checkpoint has an active task record but no current task".into(),
                ));
            }
            _ => {}
        }

        // A completed task must own exactly one committed completion record,
        // and every record must name a completed task with a matching anchor
        // revision — the outcome is measured against exactly that authority.
        let mut completed_without_record = Vec::new();
        let mut records_by_task = std::collections::HashMap::new();
        for task in &self.tasks.tasks {
            if task.status == TaskStatus::Completed {
                completed_without_record.push(task.id);
            }
        }
        for record in &self.tasks.completed {
            validate_completion_record(record).map_err(|error| {
                AgentError::InvalidRequest(format!(
                    "checkpoint has an invalid completion record: {error}"
                ))
            })?;
            if let Some(position) = completed_without_record
                .iter()
                .position(|id| *id == record.task_id)
            {
                completed_without_record.swap_remove(position);
                if records_by_task.insert(record.task_id, record).is_some() {
                    return Err(AgentError::InvalidRequest(format!(
                        "checkpoint task {} has more than one committed completion record",
                        record.task_id
                    )));
                }
            } else {
                return Err(AgentError::InvalidRequest(format!(
                    "checkpoint completion record names task {} which is not completed",
                    record.task_id
                )));
            }
        }
        if let Some(task_id) = completed_without_record.first() {
            return Err(AgentError::InvalidRequest(format!(
                "checkpoint completed task {task_id} has no committed completion record"
            )));
        }
        for task in &self.tasks.tasks {
            if let Some(record) = records_by_task.get(&task.id)
                && record.anchor_revision != task.anchor.revision
            {
                return Err(AgentError::InvalidRequest(format!(
                    "checkpoint completion record for task {} names anchor revision {}, but the task anchor is at {}",
                    task.id, record.anchor_revision, task.anchor.revision
                )));
            }
        }

        let mut capability_ids = HashSet::new();
        for capability in &self.capabilities {
            if !capability_ids.insert(capability.id.as_str()) {
                return Err(AgentError::InvalidRequest(format!(
                    "checkpoint contains duplicate capability id '{}'",
                    capability.id
                )));
            }
        }
        Ok(())
    }
}

/// Bound and validate one completion record from a checkpoint. A record is
/// immutable authority: every field is capped and refs are short strings.
pub(crate) fn validate_completion_record(record: &CompletionRecord) -> AgentResult<()> {
    if record.summary.chars().count() > MAX_COMPLETION_SUMMARY_CHARS {
        return Err(AgentError::InvalidRequest(format!(
            "completion summary has {} chars, above the {MAX_COMPLETION_SUMMARY_CHARS} cap",
            record.summary.chars().count()
        )));
    }
    if record.artifacts.len() > MAX_COMPLETION_ARTIFACTS {
        return Err(AgentError::InvalidRequest(format!(
            "completion record carries {} artifacts, above the {MAX_COMPLETION_ARTIFACTS} cap",
            record.artifacts.len()
        )));
    }
    if record.verification_refs.len() > MAX_COMPLETION_ARTIFACTS {
        return Err(AgentError::InvalidRequest(format!(
            "completion record carries {} verification refs, above the {MAX_COMPLETION_ARTIFACTS} cap",
            record.verification_refs.len()
        )));
    }
    if record.unmet_reasons.len() > MAX_COMPLETION_BLOCKERS {
        return Err(AgentError::InvalidRequest(format!(
            "completion record carries {} unmet reasons, above the {MAX_COMPLETION_BLOCKERS} cap",
            record.unmet_reasons.len()
        )));
    }
    match record.disposition {
        CompletionDisposition::Verified
            if !record.unmet_reasons.is_empty()
                || record.verification_status
                    != crate::task::CompletionVerificationStatus::Current =>
        {
            return Err(AgentError::InvalidRequest(
                "a verified completion record requires Current verification and no unmet reasons"
                    .into(),
            ));
        }
        CompletionDisposition::OperatorOverride if record.unmet_reasons.is_empty() => {
            return Err(AgentError::InvalidRequest(
                "an operator override must retain at least one unmet reason".into(),
            ));
        }
        _ => {}
    }
    for reference in record
        .final_output_ref
        .iter()
        .chain(record.final_output_digest.iter())
        .chain(record.verification_refs.iter())
    {
        if reference.chars().count() > MAX_COMPLETION_REF_CHARS {
            return Err(AgentError::InvalidRequest(format!(
                "completion ref has {} chars, above the {MAX_COMPLETION_REF_CHARS} cap",
                reference.chars().count()
            )));
        }
    }
    for artifact in &record.artifacts {
        if artifact.chars().count() > MAX_COMPLETION_REF_CHARS {
            return Err(AgentError::InvalidRequest(format!(
                "completion artifact ref has {} chars, above the {MAX_COMPLETION_REF_CHARS} cap",
                artifact.chars().count()
            )));
        }
    }
    Ok(())
}

impl TaskManagerSnapshot {
    pub(crate) fn from_manager(tasks: &TaskManager) -> Self {
        Self {
            tasks: tasks
                .list_records()
                .iter()
                .map(|task| TaskRecordSnapshot {
                    cache_ledger: task.cache_session.ledger(),
                    id: task.id,
                    goal: task.goal.clone(),
                    status: task.status,
                    created_at_ms: task.created_at_ms,
                    last_active_ms: task.last_active_ms,
                    tool_requirements: task.tool_requirements.clone(),
                    anchor: task.anchor.clone(),
                    resume: task.resume.clone(),
                    turn_intent: task.turn_intent.clone(),
                    directive_history: task.directive_history.clone(),
                    current_directive: task.current_directive.clone(),
                })
                .collect(),
            active: tasks.active(),
            completed: tasks.completed_records().to_vec(),
        }
    }
}

impl From<TaskRecordSnapshot> for TaskRecord {
    fn from(snapshot: TaskRecordSnapshot) -> Self {
        Self {
            cache_session: agent_contracts::PromptCacheSession::restored(snapshot.cache_ledger),
            id: snapshot.id,
            goal: snapshot.goal,
            status: snapshot.status,
            created_at_ms: snapshot.created_at_ms,
            last_active_ms: snapshot.last_active_ms,
            tool_requirements: snapshot.tool_requirements,
            anchor: snapshot.anchor,
            resume: snapshot.resume,
            turn_intent: snapshot.turn_intent,
            directive_history: snapshot.directive_history,
            current_directive: snapshot.current_directive,
        }
    }
}

/// Store-contract unit coverage: byte caps fail closed on both write and
/// load, and bounded retention keeps exactly the newest artifacts.
#[cfg(test)]
mod store_tests {
    use super::*;

    #[tokio::test]
    async fn review_checkpoint_byte_bound_stops_an_unending_reader() {
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            read_checkpoint_bounded(tokio::io::repeat(b'x'), "unending-fixture"),
        )
        .await
        .unwrap();
        assert!(
            matches!(result, Err(AgentError::InvalidRequest(message)) if message.contains("byte bounds"))
        );
    }

    #[tokio::test]
    async fn review_checkpoint_listing_exposes_incompleteness_and_truncation() {
        let temp = tempfile::tempdir().unwrap();
        let store = CheckpointStore::new(temp.path());
        store.write_atomic(b"one").await.unwrap();
        store.write_atomic(b"two").await.unwrap();
        assert!(!store.list_with_status(1).await.unwrap().complete);
        assert!(store.list_with_status(64).await.unwrap().complete);
        std::fs::write(
            temp.path().join("checkpoint-unreadable.json"),
            b"broken header",
        )
        .unwrap();
        let listed = store.list_with_status(64).await.unwrap();
        assert_eq!(listed.rows.len(), 2);
        assert!(!listed.complete);
    }

    #[tokio::test]
    async fn oversized_payload_refuses_before_any_file_is_created() {
        let dir = tempfile::tempdir().unwrap();
        let store = CheckpointStore::new(dir.path());
        let oversized = vec![b'x'; MAX_CHECKPOINT_PAYLOAD_BYTES + 1];
        let error = store.write_atomic(&oversized).await.unwrap_err();
        assert!(error.to_string().contains("limit"));
        assert!(
            std::fs::read_dir(dir.path()).unwrap().next().is_none(),
            "no artifact or temp file may exist after a refused write"
        );
    }

    #[tokio::test]
    async fn load_refuses_a_header_that_declares_an_over_cap_payload() {
        let dir = tempfile::tempdir().unwrap();
        let header = format!(
            "{{\"format\":\"{CHECKPOINT_ENVELOPE_FORMAT}\",\"checksum\":\"{}\",\"payload_bytes\":{}}}\n",
            "0".repeat(64),
            MAX_CHECKPOINT_PAYLOAD_BYTES + 1,
        );
        std::fs::write(
            dir.path().join("checkpoint-liar.json"),
            [header.as_bytes(), b"big".as_slice()].concat(),
        )
        .unwrap();
        let store = CheckpointStore::new(dir.path());
        let error = store
            .load_verified("checkpoint-liar.json")
            .await
            .unwrap_err();
        assert!(error.to_string().contains("byte bounds"));
    }

    #[tokio::test]
    async fn checkpoint_acknowledgement_survives_retention_with_a_future_mtime() {
        let temp = tempfile::tempdir().unwrap();
        let store = CheckpointStore::new(temp.path());
        let previous = store.write_atomic(b"previous").await.unwrap();
        let future = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
        std::fs::File::options()
            .write(true)
            .open(temp.path().join(previous.artifact))
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(future))
            .unwrap();

        let stored = store.write_atomic_bounded(b"published", 1).await.unwrap();
        assert_eq!(
            store.load_verified(&stored.artifact).await.unwrap(),
            b"published"
        );
        assert_eq!(store.list(2).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn aggregate_byte_budget_prunes_oldest_first() {
        let dir = tempfile::tempdir().unwrap();
        let store = CheckpointStore::new(dir.path());
        let heavy = vec![b'a'; 200 * 1024];
        let mut names = Vec::new();
        for _ in 0..4 {
            let stored = store.write_atomic_bounded(&heavy, 32).await.unwrap();
            names.push(stored.artifact);
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        store.prune_retained(32, 500 * 1024, None, false).await;
        // ~800 KiB total against a 500 KiB budget: the two oldest die, the
        // newest two survive and fit.
        assert!(!dir.path().join(&names[0]).exists());
        assert!(!dir.path().join(&names[1]).exists());
        assert!(dir.path().join(&names[2]).exists());
        assert!(dir.path().join(&names[3]).exists());
        let total: u64 = [&names[2], &names[3]]
            .iter()
            .map(|name| std::fs::metadata(dir.path().join(name)).unwrap().len())
            .sum();
        assert!(total <= 500 * 1024, "survivors exceed the budget: {total}");
    }

    #[tokio::test]
    async fn retention_and_listing_ignore_foreign_json_files() {
        let dir = tempfile::tempdir().unwrap();
        let store = CheckpointStore::new(dir.path());
        // The store's oldest artifact.
        let oldest = store.write_atomic_bounded(b"body-old", 32).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        // A foreign file the first manual TUI export shape would drop in the
        // same directory: newest mtime, no envelope.
        std::fs::write(dir.path().join("manual-export.json"), b"{}").unwrap();
        // A foreign file that forges the store's naming convention but has
        // no envelope header either.
        std::fs::write(dir.path().join("checkpoint-forged.json"), b"{}").unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        // Trigger retention with a window of two.
        let newest = store.write_atomic_bounded(b"body-new", 2).await.unwrap();

        // Foreign files are neither counted nor deleted: both survive, and
        // the retention window fits the two real artifacts.
        assert!(
            dir.path().join("manual-export.json").exists(),
            "retention must not delete foreign files"
        );
        assert!(
            dir.path().join("checkpoint-forged.json").exists(),
            "retention must not delete envelope-less lookalikes"
        );
        assert!(
            dir.path().join(&oldest.artifact).exists(),
            "retention must count only real store artifacts"
        );
        assert!(dir.path().join(&newest.artifact).exists());

        // Listing exposes only verified store artifacts, newest first.
        let listed = store.list(10).await.unwrap();
        let names: Vec<&str> = listed.iter().map(|row| row.artifact.as_str()).collect();
        assert_eq!(
            names,
            vec![newest.artifact.as_str(), oldest.artifact.as_str()]
        );
    }

    #[tokio::test]
    async fn retention_prunes_the_oldest_and_keeps_the_newest() {
        let dir = tempfile::tempdir().unwrap();
        let store = CheckpointStore::new(dir.path());
        for index in 0..4 {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            store
                .write_atomic_bounded(format!("body-{index}").as_bytes(), 2)
                .await
                .unwrap();
        }
        let names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), 2, "bounded retention keeps two: {names:?}");
        let mut saw_newest = false;
        for name in &names {
            let payload = store.load_verified(name).await.unwrap();
            let body = String::from_utf8(payload).unwrap();
            if body.contains("body-3") {
                saw_newest = true;
            } else {
                assert!(
                    body.contains("body-2"),
                    "only the two newest snapshots survive: {body}"
                );
            }
        }
        assert!(saw_newest, "the newest snapshot must always survive");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::{ToolSurfaceDemand, ToolSurfaceRequirement};

    fn requirement(name: &str) -> ToolSurfaceRequirement {
        ToolSurfaceRequirement {
            tool_name: name.into(),
            demand: ToolSurfaceDemand::MustSurface,
            reason: "needed by the active task".into(),
        }
    }

    fn task_manager_with_requirements() -> TaskManager {
        let mut tasks = TaskManager::new();
        let (create, task_id) = tasks.prepare_create("finish the runtime").unwrap();
        tasks.commit(create);
        let (replace, revision) = tasks
            .prepare_replace_tool_requirements(
                task_id,
                0,
                vec![requirement("search.grep"), requirement("fs.read")],
            )
            .unwrap();
        assert_eq!(revision, 1);
        tasks.commit(replace);
        tasks
    }

    fn checkpoint(tasks: &TaskManager) -> RuntimeCheckpoint {
        RuntimeCheckpoint {
            version: RUNTIME_CHECKPOINT_VERSION,
            run_metadata: RunMetadata {
                task_workspace_binding: None,
                run_id: RunId::new(),
                created_at_ms: 1,
                provider_profile_digest: String::new(),
                system_policy_pin: None,
            },
            tasks: TaskManagerSnapshot::from_manager(tasks),
            current_task_id: tasks.active(),
            focus_revision: 7,
            last_surface_revision: 11,
            context: serde_json::json!({}),
            capabilities: Vec::new(),
            authority: None,
            snapshot_sequence: 7,
            capability_generation: 0,
            unresolved_ack_debts: Vec::new(),
            event_cover_seq: 0,
            terminal_commit: false,
        }
    }

    #[tokio::test]
    async fn resume_index_checks_older_bytes_and_orders_by_sequence() {
        let directory = tempfile::tempdir().unwrap();
        let store = CheckpointStore::new(directory.path());
        let mut snapshot = checkpoint(&TaskManager::default());
        let older = store.write_runtime_checkpoint(&snapshot).await.unwrap();
        snapshot.snapshot_sequence += 1;
        let newer = store.write_runtime_checkpoint(&snapshot).await.unwrap();
        let old_path = directory.path().join(&older.artifact);
        std::fs::File::options()
            .write(true)
            .open(&old_path)
            .unwrap()
            .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(3600))
            .unwrap();
        assert_eq!(
            store
                .load_latest_runtime_checkpoint(None)
                .await
                .unwrap()
                .unwrap()
                .snapshot_sequence,
            snapshot.snapshot_sequence
        );

        let mut tampered = std::fs::read(&old_path).unwrap();
        let last = tampered.last_mut().unwrap();
        *last ^= 1;
        std::fs::write(&old_path, tampered).unwrap();
        assert!(
            store
                .load_latest_runtime_checkpoint(None)
                .await
                .unwrap_err()
                .to_string()
                .contains("checksum")
        );
        std::fs::remove_file(old_path).unwrap();

        // A typed receipt indexes only a validated write. An older product's
        // unindexed artifact is still decoded and ordered normally.
        snapshot.snapshot_sequence += 1;
        store
            .write_atomic(&serde_json::to_vec(&snapshot).unwrap())
            .await
            .unwrap();
        assert_eq!(
            store
                .load_latest_runtime_checkpoint(None)
                .await
                .unwrap()
                .unwrap()
                .snapshot_sequence,
            snapshot.snapshot_sequence
        );
        assert!(store.load_verified(&newer.artifact).await.is_ok());
    }

    #[test]
    fn resume_notes_bind_the_saved_action_owner_and_bounded_history() {
        use agent_contracts::{
            TaskNote, TaskNoteBasis, TaskNoteKind, TaskNoteScope, TaskResumeNote,
        };
        let mut tasks = task_manager_with_requirements();
        let task = tasks.active().unwrap();
        let note = TaskNote {
            task_id: task,
            id: "hypothesis".into(),
            revision: 1,
            kind: TaskNoteKind::Hypothesis,
            text: "Possibly a regression.".into(),
            directive_revision: 0,
            evidence: vec![],
            basis: Some(TaskNoteBasis {
                scope: TaskNoteScope::Task,
                plan: None,
                directive_id: None,
                directive_digest: None,
            }),
        };
        let legacy = serde_json::to_value(checkpoint(&tasks)).unwrap();
        assert!(
            legacy["tasks"]["tasks"][0]["anchor"]
                .get("resume_notes")
                .is_none()
        );
        serde_json::from_value::<RuntimeCheckpoint>(legacy)
            .unwrap()
            .validate()
            .unwrap();
        tasks
            .get_mut(task)
            .unwrap()
            .resume
            .task_notes
            .install(note.clone());
        let links = [TaskResumeNote {
            id: note.id.clone(),
            revision: 1,
        }];
        let (txn, rev, _, _) = tasks
            .prepare_progress_anchor(
                task,
                0,
                &crate::AnchorPatch {
                    next_action: Some("Check this hypothesis.".into()),
                    ..Default::default()
                },
                Some(&links),
            )
            .unwrap();
        assert_eq!(rev, 1);
        tasks.commit(txn);
        assert_eq!(tasks.get(task).unwrap().anchor.verification_revision, 0);
        let valid = checkpoint(&tasks);
        valid.validate().unwrap();
        let raw = serde_json::to_value(&valid).unwrap();
        for (path, bad) in [
            ("/next_action", serde_json::json!("Replaced action.")),
            (
                "/resume_notes/task_id",
                serde_json::json!(agent_contracts::TaskId::new()),
            ),
            ("/resume_notes/notes/0/id", serde_json::json!("other")),
            ("/resume_notes/notes/0/revision", serde_json::json!(2)),
            (
                "/resume_notes/notes",
                serde_json::json!([links[0], links[0]]),
            ),
        ] {
            let mut forged = raw.clone();
            *forged["tasks"]["tasks"][0]["anchor"]
                .pointer_mut(path)
                .unwrap() = bad;
            assert!(
                serde_json::from_value::<RuntimeCheckpoint>(forged)
                    .unwrap()
                    .validate()
                    .is_err(),
                "{path}"
            );
        }
        // Retiring old bodies cannot break restoration of the task.
        for revision in 2..=5 {
            tasks
                .get_mut(task)
                .unwrap()
                .resume
                .task_notes
                .install(TaskNote {
                    revision,
                    ..note.clone()
                });
        }
        let later = checkpoint(&tasks);
        later.validate().unwrap();
        assert!(
            tasks
                .get(task)
                .unwrap()
                .resume
                .resume_notes_need_review(&links)
        );
    }

    #[tokio::test]
    async fn only_conflicting_checkpoints_at_the_greatest_order_block_resume() {
        let directory = tempfile::tempdir().unwrap();
        let store = CheckpointStore::new(directory.path());
        let mut snapshot = checkpoint(&TaskManager::default());
        snapshot.event_cover_seq = 9;
        let newest = store.write_runtime_checkpoint(&snapshot).await.unwrap();
        snapshot.event_cover_seq = 3;
        let first = store.write_runtime_checkpoint(&snapshot).await.unwrap();
        snapshot.focus_revision += 1;
        let conflicting = store.write_runtime_checkpoint(&snapshot).await.unwrap();
        for row in [first, conflicting] {
            std::fs::File::options()
                .write(true)
                .open(directory.path().join(row.artifact))
                .unwrap()
                .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(3600))
                .unwrap();
        }
        let loaded = store
            .load_latest_runtime_checkpoint(None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(loaded.event_cover_seq, 9);
        std::fs::remove_file(directory.path().join(newest.artifact)).unwrap();
        assert!(
            store
                .load_latest_runtime_checkpoint(None)
                .await
                .unwrap_err()
                .to_string()
                .contains("same newest")
        );
    }

    #[tokio::test]
    async fn two_captures_of_the_same_checkpoint_allow_resume() {
        let directory = tempfile::tempdir().unwrap();
        let store = CheckpointStore::new(directory.path());
        let mut snapshot = checkpoint(&task_manager_with_requirements());
        let first = store.write_runtime_checkpoint(&snapshot).await.unwrap();
        snapshot.run_metadata.created_at_ms += 2;
        let second = store.write_runtime_checkpoint(&snapshot).await.unwrap();
        assert_ne!(first.checksum, second.checksum);
        let restored = store
            .load_latest_runtime_checkpoint(None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(restored.snapshot_sequence, snapshot.snapshot_sequence);
        assert_eq!(restored.run_metadata.run_id, snapshot.run_metadata.run_id);
        snapshot.focus_revision += 1;
        store.write_runtime_checkpoint(&snapshot).await.unwrap();
        assert!(
            store
                .load_latest_runtime_checkpoint(None)
                .await
                .unwrap_err()
                .to_string()
                .contains("same newest")
        );
    }

    #[test]
    fn v4_round_trip_preserves_task_surface_and_authority_shape() {
        let checkpoint = checkpoint(&task_manager_with_requirements());
        checkpoint.validate().unwrap();

        let encoded = serde_json::to_vec(&checkpoint).unwrap();
        let decoded: RuntimeCheckpoint = serde_json::from_slice(&encoded).unwrap();
        decoded.validate().unwrap();
        assert_eq!(decoded.focus_revision, 7);
        assert_eq!(decoded.last_surface_revision, 11);
        let requirements = &decoded.tasks.tasks[0].tool_requirements;
        assert_eq!(requirements.revision, 1);
        assert_eq!(requirements.entries[0].tool_name, "fs.read");
        assert_eq!(requirements.entries[1].tool_name, "search.grep");
        assert!(decoded.authority.is_none());
    }

    fn validation_identity_checkpoint() -> RuntimeCheckpoint {
        use agent_contracts::{NativeInvocation, OperationId, ToolOperationIdentity, TurnId};
        let mut checkpoint = checkpoint(&task_manager_with_requirements());
        let task = &mut checkpoint.tasks.tasks[0];
        let proposal = agent_contracts::ValidationCheckProposal {
            id: "consumer".into(),
            requirement: "read back the final consumer write".into(),
            ..Default::default()
        };
        let observation = agent_contracts::ValidationObservationView {
            invocation: Some(NativeInvocation {
                identity: ToolOperationIdentity {
                    run_id: checkpoint.run_metadata.run_id,
                    task_id: Some(task.id),
                    turn_id: TurnId::new(),
                    scope_id: None,
                    operation_id: OperationId::new(),
                    generation: 1,
                    call_id: "consumer-call".into(),
                    tool_name: "process.run".into(),
                    argument_digest: agent_contracts::ArgumentDigest::from_json(
                        &serde_json::json!({"argv":["consumer"]}),
                    ),
                },
                resolved_program: "consumer".into(),
                cwd: ".".into(),
                paths_partial: false,
            }),
            call_id: "consumer-call".into(),
            tool_name: "process.run".into(),
            observation_window_ms: (1, 2),
            ..Default::default()
        };
        task.resume
            .validation_observations
            .push(observation.clone());
        task.resume.validation_check_observations = serde_json::from_value(serde_json::json!([{
            "id":proposal.id,
            "definition":agent_contracts::validation_check_definition(&proposal),
            "proposal":proposal,
            "observation":observation,
            "unresolved":{
                "definition":agent_contracts::validation_check_definition(&proposal),
                "proposal":proposal,
                "observation":observation
            }
        }]))
        .unwrap();
        checkpoint.validate().unwrap();
        checkpoint
    }

    #[test]
    fn validation_restore_rejects_cross_task_identity_in_all_retained_positions() {
        let original = serde_json::to_value(validation_identity_checkpoint()).unwrap();
        for pointer in [
            "/tasks/tasks/0/resume/validation_observations/0/invocation/identity/task_id",
            "/tasks/tasks/0/resume/validation_check_observations/0/observation/invocation/identity/task_id",
            "/tasks/tasks/0/resume/validation_check_observations/0/unresolved/observation/invocation/identity/task_id",
        ] {
            let mut wire = original.clone();
            *wire.pointer_mut(pointer).unwrap() = serde_json::json!(TaskId::new());
            let altered: RuntimeCheckpoint = serde_json::from_value(wire).unwrap();
            assert!(
                altered.validate().is_err(),
                "another task's native evidence must not enter this task: {pointer}"
            );
        }
    }

    #[test]
    fn validation_restore_rejects_mismatched_call_tool_and_session_origin() {
        let original = validation_identity_checkpoint();
        for (field, value) in [("call_id", "another-call"), ("tool_name", "another.tool")] {
            let mut wire = serde_json::to_value(&original).unwrap();
            wire["tasks"]["tasks"][0]["resume"]["validation_observations"][0]["invocation"]["identity"]
                [field] = serde_json::json!(value);
            let altered: RuntimeCheckpoint = serde_json::from_value(wire).unwrap();
            assert!(altered.validate().is_err(), "transplanted {field}");
        }
        let mut session = original;
        let row = &mut session.tasks.tasks[0].resume.validation_check_observations[0];
        row.observation.tool_name = "process.session".into();
        row.observation
            .invocation
            .as_mut()
            .unwrap()
            .identity
            .tool_name = "process.session".into();
        row.observation.call_id = "later-poll".into();
        let start = row
            .observation
            .invocation
            .as_ref()
            .unwrap()
            .identity
            .operation_id;
        row.session_start_operation_id = Some(start);
        session.validate().unwrap();
        session.tasks.tasks[0].resume.validation_check_observations[0].session_start_operation_id =
            Some(agent_contracts::OperationId::new());
        assert!(
            session.validate().is_err(),
            "poll evidence must keep its actual start operation"
        );
    }

    #[test]
    fn validation_restore_keeps_ancestor_run_sessions_long_ids_and_legacy_unknowns() {
        let mut checkpoint = validation_identity_checkpoint();
        // Same Task, a prior Run: restoring evidence must not relabel it as
        // this run's invocation, or reject the immutable ancestor identity.
        checkpoint.run_metadata.run_id = RunId::new();
        let resume = &mut checkpoint.tasks.tasks[0].resume;
        let row = &mut resume.validation_check_observations[0];
        row.observation.tool_name = "process.session".into();
        row.observation
            .invocation
            .as_mut()
            .unwrap()
            .identity
            .tool_name = "process.session".into();
        row.observation.call_id = "ancestor-poll".into();
        row.session_start_operation_id = Some(
            row.observation
                .invocation
                .as_ref()
                .unwrap()
                .identity
                .operation_id,
        );
        let standalone = &mut resume.validation_observations[0];
        standalone.invocation.as_mut().unwrap().identity.call_id = "x".repeat(256);
        standalone.call_id = "x".repeat(agent_contracts::MAX_TASK_ANCHOR_ITEM_CHARS);
        checkpoint.validate().unwrap();
        let current = serde_json::to_value(&checkpoint).unwrap();
        let decoded: RuntimeCheckpoint = serde_json::from_value(current.clone()).unwrap();
        decoded.validate().unwrap();
        assert_ne!(
            decoded.tasks.tasks[0].resume.validation_check_observations[0]
                .observation
                .invocation
                .as_ref()
                .unwrap()
                .identity
                .run_id,
            decoded.run_metadata.run_id,
        );

        let mut legacy = current;
        for pointer in [
            "/tasks/tasks/0/resume/validation_observations/0",
            "/tasks/tasks/0/resume/validation_check_observations/0/observation",
            "/tasks/tasks/0/resume/validation_check_observations/0/unresolved/observation",
        ] {
            let observation = legacy
                .pointer_mut(pointer)
                .unwrap()
                .as_object_mut()
                .unwrap();
            for field in [
                "invocation",
                "output_snapshot",
                "output_head",
                "declared_scope",
            ] {
                observation.remove(field);
            }
        }
        let row = legacy["tasks"]["tasks"][0]["resume"]["validation_check_observations"][0]
            .as_object_mut()
            .unwrap();
        row.remove("basis");
        let decoded: RuntimeCheckpoint = serde_json::from_value(legacy).unwrap();
        decoded.validate().unwrap();
        let resume = &decoded.tasks.tasks[0].resume;
        let row = &resume.validation_check_observations[0];
        assert!(row.basis.is_none());
        assert!(row.observation.invocation.is_none());
        assert!(row.observation.output_snapshot.is_none());
        assert!(
            row.unresolved.is_some(),
            "compatibility must not wash out a failure"
        );
        let view = resume.project_validation_checks(&[row.proposal.clone().unwrap()]);
        assert_eq!(view[0].delivery_followup(), Some("unresolved"));
    }

    #[test]
    fn v4_round_trip_preserves_a_progress_proposal_exactly() {
        let mut tasks = task_manager_with_requirements();
        let task_id = tasks.active().unwrap();
        let base = tasks.get(task_id).unwrap().anchor.revision;
        let (txn, _revision, changed_fields, kind) = tasks
            .prepare_patch_anchor(
                task_id,
                base,
                &crate::task::AnchorPatch {
                    current_interpretation: Some(
                        "retry policy spans config, errors and execution".into(),
                    ),
                    plan_progress: Some(vec!["read the runner".into()]),
                    open_loops: Some(vec!["prove saturation at the delay cap".into()]),
                    next_action: Some("add the fake-sleeper unit test".into()),
                    ..crate::task::AnchorPatch::default()
                },
            )
            .unwrap();
        assert!(matches!(kind, agent_contracts::AnchorPatchKind::Autonomous));
        assert!(changed_fields.contains(&"next_action".to_string()));
        tasks.commit(txn);

        let encoded = serde_json::to_vec(&checkpoint(&tasks)).unwrap();
        let decoded: RuntimeCheckpoint = serde_json::from_slice(&encoded).unwrap();
        decoded.validate().unwrap();
        // The proposal survives restore exactly, next_action included.
        assert_eq!(
            decoded.tasks.tasks[0].anchor,
            tasks.get(task_id).unwrap().anchor
        );
        assert_eq!(
            decoded.tasks.tasks[0].anchor.next_action,
            "add the fake-sleeper unit test"
        );
    }

    #[test]
    fn legacy_v4_string_criteria_and_weak_claim_restore_fail_closed() {
        let mut tasks = task_manager_with_requirements();
        let task_id = tasks.active().unwrap();
        let (txn, _, _, _) = tasks
            .prepare_patch_anchor(
                task_id,
                0,
                &crate::task::AnchorPatch {
                    acceptance_criteria: Some(vec!["legacy tests pass".into()]),
                    ..crate::task::AnchorPatch::default()
                },
            )
            .unwrap();
        tasks.commit(txn);
        let mut value = serde_json::to_value(checkpoint(&tasks)).unwrap();
        let anchor = value["tasks"]["tasks"][0]["anchor"]
            .as_object_mut()
            .unwrap();
        anchor.remove("completion_policy");
        anchor.insert(
            "acceptance_criteria".into(),
            serde_json::json!(["legacy tests pass"]),
        );
        anchor.insert(
            "acceptance_coverage".into(),
            serde_json::json!([{
                "criterion_index": 0,
                "verification_identity": agent_contracts::ContentDigest::sha256_bytes(b"legacy")
                    .to_string()
            }]),
        );

        let decoded: RuntimeCheckpoint = serde_json::from_value(value).unwrap();
        decoded.validate().unwrap();
        let restored = &decoded.tasks.tasks[0].anchor;
        assert_eq!(
            restored.completion_policy,
            crate::task::TaskCompletionPolicy::OperatorClosureOnly
        );
        assert_eq!(
            restored.acceptance_criteria[0].description,
            "legacy tests pass"
        );
        assert!(restored.acceptance_criteria[0].coverage_domain.is_empty());
        assert_eq!(
            restored.acceptance_criteria[0].domain_declaration_revision,
            0
        );
        assert!(
            restored.acceptance_criteria[0]
                .domain_source_digest
                .is_empty()
        );
        assert_eq!(restored.acceptance_coverage.len(), 1);
        assert!(restored.acceptance_coverage[0].task_id.is_none());
        assert_eq!(restored.acceptance_coverage[0].verification_revision, 0);
        assert!(
            restored.acceptance_coverage[0]
                .domain_source_digest
                .is_empty()
        );
        let mut restored_tasks = TaskManager::new();
        restored_tasks.restore(decoded.tasks.clone());
        let task = restored_tasks.get(task_id).unwrap();
        let readiness = crate::task::derive_completion_readiness(
            crate::task::CompletionIntent::ModelProposal,
            Some(task.id),
            Some(task),
            Some(&task.resume),
            crate::task::CompletionSafety::default(),
            &[],
        );
        assert!(!readiness.allows_completion());
        assert!(
            readiness
                .applicable_blockers()
                .contains(&crate::task::CompletionBlocker::OperatorClosureOnly),
            "legacy weak coverage must remain inert after restore"
        );
    }

    #[test]
    fn checkpoint_refuses_more_than_the_bounded_ack_debt_set() {
        let debt = || EffectAckDebt {
            operation_id: agent_contracts::OperationId::new(),
            effect_id: agent_contracts::EffectId::new(),
            reservation_id: "pass/1".into(),
            settlement: agent_contracts::EffectAckSettlement::Applied {
                durability: agent_contracts::EffectDurability::Durable,
            },
            error: "ack lost".into(),
        };
        let tasks = TaskManager::new();
        let base = || RuntimeCheckpoint {
            version: RUNTIME_CHECKPOINT_VERSION,
            run_metadata: RunMetadata {
                task_workspace_binding: None,
                run_id: RunId::new(),
                created_at_ms: 0,
                provider_profile_digest: String::new(),
                system_policy_pin: None,
            },
            tasks: TaskManagerSnapshot::from_manager(&tasks),
            current_task_id: tasks.active(),
            focus_revision: 0,
            last_surface_revision: 0,
            context: serde_json::json!({}),
            capabilities: Vec::new(),
            authority: None,
            snapshot_sequence: 0,
            capability_generation: 0,
            unresolved_ack_debts: (0..MAX_CHECKPOINT_ACK_DEBTS).map(|_| debt()).collect(),
            event_cover_seq: 0,
            terminal_commit: false,
        };
        let ok = base();
        ok.validate().unwrap();
        let json = serde_json::to_value(&ok).unwrap();
        let round: RuntimeCheckpoint = serde_json::from_value(json).unwrap();
        assert_eq!(round.unresolved_ack_debts.len(), MAX_CHECKPOINT_ACK_DEBTS);

        let mut over = base();
        over.unresolved_ack_debts.push(debt());
        assert!(over.validate().is_err());
    }

    #[test]
    fn legacy_v1_deserializes_only_to_receive_an_explicit_version_rejection() {
        let mut value =
            serde_json::to_value(checkpoint(&task_manager_with_requirements())).unwrap();
        let object = value.as_object_mut().unwrap();
        object.insert("version".into(), serde_json::json!(1));
        object.remove("focus_revision");
        object.remove("last_surface_revision");
        for task in object["tasks"]["tasks"].as_array_mut().unwrap() {
            task.as_object_mut().unwrap().remove("tool_requirements");
        }

        let decoded: RuntimeCheckpoint = serde_json::from_value(value).unwrap();
        let error = decoded.validate().unwrap_err().to_string();
        assert!(error.contains("checkpoint version 1 is not supported"));
    }

    #[test]
    fn legacy_v3_deserializes_only_to_receive_an_explicit_version_rejection() {
        let mut value =
            serde_json::to_value(checkpoint(&task_manager_with_requirements())).unwrap();
        let object = value.as_object_mut().unwrap();
        object.insert("version".into(), serde_json::json!(3));
        object.remove("authority");

        let decoded: RuntimeCheckpoint = serde_json::from_value(value).unwrap();
        let error = decoded.validate().unwrap_err().to_string();
        assert!(error.contains("checkpoint version 3 is not supported"));
    }

    #[test]
    fn checkpoint_rejects_noncanonical_or_impossible_requirement_sets() {
        let tasks = task_manager_with_requirements();
        let mut unsorted = checkpoint(&tasks);
        unsorted.tasks.tasks[0].tool_requirements.entries.reverse();
        assert!(matches!(
            unsorted.validate(),
            Err(AgentError::InvalidRequest(_))
        ));

        let mut duplicate = checkpoint(&tasks);
        duplicate.tasks.tasks[0]
            .tool_requirements
            .entries
            .push(requirement("fs.read"));
        assert!(matches!(
            duplicate.validate(),
            Err(AgentError::InvalidRequest(_))
        ));

        let mut zero_with_entries = checkpoint(&tasks);
        zero_with_entries.tasks.tasks[0].tool_requirements.revision = 0;
        assert!(matches!(
            zero_with_entries.validate(),
            Err(AgentError::InvalidRequest(_))
        ));
    }

    #[tokio::test]
    async fn decode_accepts_envelope_and_legacy_json_and_fails_closed_otherwise() {
        let dir = tempfile::tempdir().unwrap();
        let store = CheckpointStore::new(dir.path());
        let value = checkpoint(&task_manager_with_requirements());
        let payload = serde_json::to_vec(&value).unwrap();
        let stored = store.write_atomic(&payload).await.unwrap();
        let artifact_path = dir.path().join(&stored.artifact);

        // Envelope path: checksum verified, then validated.
        let decoded = decode_checkpoint_file(&artifact_path);
        assert!(decoded.is_ok(), "envelope decode failed: {decoded:?}");

        // Legacy raw JSON (the first manual TUI export shape): pretty JSON
        // of a bare RuntimeCheckpoint, no envelope.
        let legacy_path = dir.path().join("manual-export.json");
        std::fs::write(&legacy_path, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
        assert!(decode_checkpoint_file(&legacy_path).is_ok());

        // Unknown format fails closed.
        let foreign = dir.path().join("foreign.json");
        std::fs::write(&foreign, br#"{"hello":"world"}"#).unwrap();
        let error = decode_checkpoint_file(&foreign).unwrap_err();
        assert!(error.to_string().contains("not a runtime checkpoint"));

        // A truncated envelope stays fatal (never reinterpreted as legacy):
        // the envelope header is present, so the length guard fires first.
        let truncated_path = dir.path().join("truncated.json");
        let full = std::fs::read(&artifact_path).unwrap();
        std::fs::write(&truncated_path, &full[..full.len() - 8]).unwrap();
        let error = decode_checkpoint_file(&truncated_path).unwrap_err();
        assert!(error.to_string().contains("is truncated"));
    }

    /// EXEC-4 residual (R2-12): the shared startup decode reads through a
    /// capped handle, so a file one byte past the artifact bound is refused
    /// BY NAME at the read itself — never fully buffered and never left to
    /// surface later as an unrelated parse error.
    #[test]
    fn startup_checkpoint_decode_refuses_an_oversized_file_at_the_read_bound() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("oversized.json");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(MAX_CHECKPOINT_ARTIFACT_BYTES as u64 + 1)
            .unwrap();
        drop(file);
        let error = decode_checkpoint_file(&path).unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("exceeds the checkpoint artifact bound"),
            "the bound must be named at read time, got: {message}"
        );

        // A file exactly at the bound passes the read gate and proceeds to
        // (failing) content validation — the error is about the content,
        // not the size.
        let path = dir.path().join("at-bound.json");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(MAX_CHECKPOINT_ARTIFACT_BYTES as u64).unwrap();
        drop(file);
        let error = decode_checkpoint_file(&path).unwrap_err();
        let message = error.to_string();
        assert!(
            !message.contains("exceeds the checkpoint artifact bound"),
            "a file at the bound must reach content validation, got: {message}"
        );
    }
}
