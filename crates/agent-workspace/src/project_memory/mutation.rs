//! Staged catalog replacement and exact Core-effect recovery. The next
//! writer seals the previous commit before replacing its catalog anchor.
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::{Read, Write},
};

use agent_contracts::{
    CancellationToken, Effect, EffectDurability, EffectReceipt, EffectReconciliation,
    OperationEffectContext, PROJECT_MEMORY_TOOL, ProjectMemoryWrite, ProjectMemoryWriteKind,
    TaskId,
};

use super::*;

const RECEIPTS: &str = "receipts";
const RECEIPT_STAGE: &str = "receipt.stage";
const MAX_RECEIPT_BYTES: u64 = 16 * 1024;

struct PublicationOptions {
    directive_revision: Option<u64>,
    retain_previous: bool,
    retain_older: bool,
    base: Option<TaskNote>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PublicationReceipt {
    context: OperationEffectContext,
    target: ProjectMemoryWrite,
    session: String,
    memory_id: ContentDigest,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SealedReceipt {
    digest: ContentDigest,
    receipt: PublicationReceipt,
}

impl Catalog {
    pub(super) fn payload_digest(&self) -> AgentResult<ContentDigest> {
        if matches!(
            self.version,
            HISTORY_VERSION | REVISION_VERSION | ARCHIVE_VERSION
        ) {
            return digest(&(self.version, &self.entries, &self.heads, &self.last_write));
        }
        digest(&(&self.entries, &self.heads, &self.last_write))
    }
}

impl Workspace {
    /// Trusted host entry used to seed project findings.
    pub async fn publish_project_note(&self, note: TaskNote) -> AgentResult<ContentDigest> {
        let scope = self.project_memory_scope()?;
        let retain_previous = self.retain_project_predecessor;
        let retain_older = self.supports_project_archive();
        tokio::task::spawn_blocking(move || {
            let target = ProjectMemoryWrite {
                project: scope.project,
                kind: ProjectMemoryWriteKind::Publish,
                note_id: note.id.clone(),
                note_revision: note.revision,
            };
            let prepared = scope.prepare(
                note.task_id,
                target,
                Some(note),
                PublicationOptions {
                    directive_revision: None,
                    retain_previous,
                    retain_older,
                    base: None,
                },
                None,
                &CancellationToken::new(),
            )?;
            let id = prepared.memory_id;
            match prepared.apply() {
                EffectReceipt::Applied {
                    durability: EffectDurability::Durable,
                    ..
                } => Ok(id),
                receipt => Err(AgentError::Storage(receipt.summary())),
            }
        })
        .await
        .map_err(|error| storage("publish worker", error))?
    }

    pub async fn prepare_project_memory_write(
        &self,
        context: OperationEffectContext,
        target: ProjectMemoryWrite,
        note: Option<TaskNote>,
        publisher_revision: u64,
        cancel: CancellationToken,
    ) -> AgentResult<(ContentDigest, Box<dyn Effect>)> {
        self.prepare_bound_change(context, target, note, None, publisher_revision, cancel)
            .await
    }

    pub async fn prepare_project_revision(
        &self,
        context: OperationEffectContext,
        target: ProjectMemoryWrite,
        base: TaskNote,
        note: TaskNote,
        cancel: CancellationToken,
    ) -> AgentResult<(ContentDigest, Box<dyn Effect>)> {
        if !self.supports_project_revision() || target.kind != ProjectMemoryWriteKind::Revise {
            return Err(AgentError::InvalidRequest(
                "One-call project revision is unavailable".into(),
            ));
        }
        let revision = note.directive_revision;
        self.prepare_bound_change(context, target, Some(note), Some(base), revision, cancel)
            .await
    }

    async fn prepare_bound_change(
        &self,
        context: OperationEffectContext,
        target: ProjectMemoryWrite,
        note: Option<TaskNote>,
        base: Option<TaskNote>,
        publisher_revision: u64,
        cancel: CancellationToken,
    ) -> AgentResult<(ContentDigest, Box<dyn Effect>)> {
        let scope = self.project_memory_scope()?;
        context.validate().map_err(AgentError::InvalidRequest)?;
        let task = context
            .identity
            .task_id
            .filter(|_| context.identity.tool_name == PROJECT_MEMORY_TOOL)
            .ok_or_else(|| {
                AgentError::InvalidRequest("project memory write requires its original task".into())
            })?;
        #[cfg(feature = "test-faults")]
        let test_cancel = cancel.clone();
        let retain_previous = self.retain_project_predecessor;
        let retain_older = self.supports_project_archive();
        let prepared = tokio::task::spawn_blocking(move || {
            scope.prepare(
                task,
                target,
                note,
                PublicationOptions {
                    directive_revision: Some(publisher_revision),
                    retain_previous,
                    retain_older,
                    base,
                },
                Some(context),
                &cancel,
            )
        })
        .await
        .map_err(|error| {
            AgentError::RecoveryRequired(format!("project memory preparation stopped: {error}"))
        })??;
        #[cfg(feature = "test-faults")]
        if let Some(delay) = crate::storage_faults::active_plan(&self.storage_faults)
            .and_then(|plan| plan.project_memory_prepare_delay)
        {
            tokio::select! {
                biased;
                _ = test_cancel.cancelled() => {
                    Box::new(prepared).rollback("cancelled project memory preparation").await?;
                    return Err(AgentError::Cancelled);
                }
                _ = tokio::time::sleep(delay) => {}
            }
        }
        Ok((prepared.memory_id, Box::new(prepared)))
    }

    /// Recovery-only read of this session's current, paired publications.
    /// The caller must match the predecessor AND Core's durable terminal.
    pub async fn committed_project_revisions(
        &self,
        task: TaskId,
    ) -> AgentResult<Vec<(OperationEffectContext, TaskNote, TaskNote)>> {
        let scope = self.project_memory_scope()?;
        tokio::task::spawn_blocking(move || {
            let Some(snapshot) = scope.search_catalog()? else {
                return Ok(vec![]);
            };
            Ok(snapshot
                .catalog
                .entries
                .iter()
                .filter(|entry| entry.session == scope.session && entry.note.task_id == task)
                .filter_map(|entry| {
                    Some((
                        entry.revision_receipt.as_ref()?.context.clone(),
                        entry.previous.as_ref()?.note.clone(),
                        entry.note.clone(),
                    ))
                })
                .collect())
        })
        .await
        .map_err(|e| storage("read committed revisions", e))?
    }

    pub(crate) fn reconcile_project_memory_write(
        &self,
        context: &OperationEffectContext,
    ) -> AgentResult<EffectReconciliation> {
        if context.identity.tool_name == PROJECT_MEMORY_TOOL
            && let Some(scope) = &self.project_memory
        {
            return scope.reconcile(context);
        }
        Ok(EffectReconciliation::NotManaged)
    }
}

impl ProjectMemoryScope {
    pub(super) fn verify_heads(&self, catalog: &Catalog) -> AgentResult<()> {
        if let Some(receipt) = &catalog.last_write {
            self.verify_receipt(receipt)?;
        }
        if catalog.heads.values().any(|head| {
            head.revision == 0
                || head
                    .replaces_revision
                    .is_some_and(|revision| revision == 0 || revision >= head.revision)
        }) {
            return Err(storage(
                "verify catalog",
                "invalid project memory revision history",
            ));
        }
        for entry in &catalog.entries {
            let note_digest = digest(&entry.note)?;
            if let Some(receipt) = &entry.revision_receipt {
                self.verify_receipt(receipt)?;
                if catalog.version < REVISION_VERSION
                    || receipt.target.kind != ProjectMemoryWriteKind::Revise
                    || receipt.session != entry.session
                    || receipt.memory_id != self.entry_id(entry)
                    || receipt.target.note_revision != entry.note.revision
                    || entry
                        .previous
                        .as_ref()
                        .and_then(|old| old.note.revision.checked_add(1))
                        != Some(entry.note.revision)
                    || !matches_revision(&receipt.context, &entry.note)
                {
                    return Err(storage(
                        "verify revision",
                        "record differs from committed revision identity",
                    ));
                }
            }
            if let Some(p) = &entry.previous
                && (p.note.task_id != entry.note.task_id
                    || p.note.id != entry.note.id
                    || p.note.revision == 0
                    || p.note.revision >= entry.note.revision
                    || encode(&p.note)?.len() > MAX_TASK_NOTE_BYTES
                    || catalog
                        .heads
                        .get(&self.entry_id(entry))
                        .and_then(|h| h.replaces_revision)
                        != Some(p.note.revision))
            {
                return Err(storage("verify catalog", "invalid predecessor binding"));
            }
            if catalog.heads.get(&self.entry_id(entry)).is_none_or(|head| {
                head.revision != entry.note.revision
                    || head.note_digest != note_digest
                    || head.withdrawn
            }) {
                return Err(storage(
                    "verify catalog",
                    "retained note disagrees with its revision",
                ));
            }
        }
        Ok(())
    }

    fn mutable_catalog(&self, dir: &ConfinedDir) -> AgentResult<Catalog> {
        let mut catalog = self.read_catalog(dir)?.map_or_else(
            || Catalog {
                version: VERSION,
                project: self.project,
                digest: ContentDigest::sha256_bytes(b""),
                entries: Vec::new(),
                heads: BTreeMap::new(),
                last_write: None,
            },
            |snapshot| snapshot.catalog.clone(),
        );
        if catalog.version == LEGACY_VERSION {
            for entry in &catalog.entries {
                catalog.heads.insert(
                    self.entry_id(entry),
                    RevisionHead {
                        revision: entry.note.revision,
                        note_digest: digest(&entry.note)?,
                        withdrawn: false,
                        replaces_revision: None,
                    },
                );
            }
        }
        if catalog.version < HISTORY_VERSION {
            catalog.version = VERSION;
        }
        Ok(catalog)
    }

    fn prepare(
        &self,
        task: TaskId,
        target: ProjectMemoryWrite,
        note: Option<TaskNote>,
        options: PublicationOptions,
        context: Option<OperationEffectContext>,
        cancel: &CancellationToken,
    ) -> AgentResult<PreparedProjectMemory> {
        validate_note_id(&target.note_id).map_err(AgentError::InvalidRequest)?;
        if target.project != self.project || task.0.is_nil() || target.note_revision == 0 {
            return Err(AgentError::InvalidRequest(
                "project memory write has an invalid project, task or revision".into(),
            ));
        }
        cancelled(cancel)?;
        let memory_id = self.note_id(&self.session, task, &target.note_id);
        let dir = open_or_create_child_dir(&self.directory, OsStr::new(DIR), "project memory")?;
        self.directory
            .sync_all()
            .map_err(|error| storage("sync project directory", error))?;
        let lock = writer_lock(&dir)?;
        let mut catalog = self.mutable_catalog(&dir)?;
        let displaced = if options.retain_older && target.kind != ProjectMemoryWriteKind::Withdraw {
            catalog
                .entries
                .iter()
                .find(|e| {
                    self.entry_id(e) == memory_id
                        && e.note.revision < target.note_revision
                        && e.previous.is_some()
                })
                .cloned()
        } else {
            None
        };
        match (target.kind, note) {
            (ProjectMemoryWriteKind::Revise, Some(note)) => {
                let original = options.base.as_ref().ok_or_else(|| {
                    AgentError::InvalidRequest("Missing project revision base".into())
                })?;
                let operation = context.as_ref().ok_or_else(|| {
                    AgentError::InvalidRequest("Missing project revision operation".into())
                })?;
                // Compare the full checkpointed base under the same writer lock
                // held until commit. A tombstone is never a replaceable entry.
                if !catalog
                    .entries
                    .iter()
                    .any(|row| self.entry_id(row) == memory_id && row.note == *original)
                {
                    return Err(AgentError::InvalidRequest("The shared record is absent, withdrawn, or differs from the task revision. Nothing was replaced.".into()));
                }
                if !options.retain_previous
                    || note.task_id != task
                    || note.id != target.note_id
                    || note.revision != target.note_revision
                    || original.revision.checked_add(1) != Some(note.revision)
                    || !matches_revision(operation, &note)
                    || encode(&note)?.len() > MAX_TASK_NOTE_BYTES
                {
                    return Err(AgentError::InvalidRequest(
                        "Project revision does not match its admitted finding and sources".into(),
                    ));
                }
                let receipt = PublicationReceipt {
                    context: operation.clone(),
                    target: target.clone(),
                    session: self.session.clone(),
                    memory_id,
                };
                publish_entry(
                    self,
                    &mut catalog,
                    memory_id,
                    note,
                    options.directive_revision,
                    true,
                )?;
                let entry = catalog
                    .entries
                    .last_mut()
                    .filter(|entry| self.entry_id(entry) == memory_id)
                    .ok_or_else(|| storage("prepare revision", "missing staged successor"))?;
                entry.revision_receipt = Some(Box::new(receipt));
                catalog.version = catalog.version.max(REVISION_VERSION);
            }
            (ProjectMemoryWriteKind::Publish, Some(note))
                if note.task_id == task
                    && note.id == target.note_id
                    && note.revision == target.note_revision =>
            {
                publish_entry(
                    self,
                    &mut catalog,
                    memory_id,
                    note,
                    options.directive_revision,
                    options.retain_previous,
                )?;
            }
            (ProjectMemoryWriteKind::Withdraw, None) => {
                let head = catalog
                    .heads
                    .get_mut(&memory_id)
                    .filter(|head| head.revision == target.note_revision)
                    .ok_or_else(|| {
                        AgentError::InvalidRequest(
                            "withdraw requires this task's exact published revision".into(),
                        )
                    })?;
                head.withdrawn = true;
                catalog
                    .entries
                    .retain(|entry| self.entry_id(entry) != memory_id);
            }
            _ => {
                return Err(AgentError::InvalidRequest(
                    "project memory write does not match its captured note".into(),
                ));
            }
        }

        let update = if let Some(old) = displaced {
            let (reference, payload) = old.rotate(&dir, memory_id)?;
            let successor = catalog
                .entries
                .last_mut()
                .filter(|p| self.entry_id(p) == memory_id)
                .ok_or_else(|| storage("prepare history", "missing successor"))?;
            successor.archive = Some(reference);
            catalog.version = ARCHIVE_VERSION;
            Some((reference.filename(memory_id), payload))
        } else {
            None
        };
        // An unacknowledged publication from another session remains
        // recoverable even if this call replaces or evicts its note.
        if let Some(previous) = catalog.last_write.take() {
            self.seal_receipt(&dir, previous)?;
        }
        catalog.last_write = context.map(|context| PublicationReceipt {
            context,
            target: target.clone(),
            session: self.session.clone(),
            memory_id,
        });
        catalog.digest = catalog.payload_digest()?;
        let bytes = encode(&catalog)?;
        if bytes.len() as u64 > MAX_CATALOG_BYTES {
            return Err(storage("encode catalog", "catalog capacity reached"));
        }
        cancelled(cancel)?;
        let mut stage = StagedFile::new(dir, STAGE, &bytes)?;
        let archive = if let Some((name, payload)) = update {
            match StagedFile::new(stage.dir.clone(), archive::STAGE_NAME, &payload) {
                Ok(file) => Some((name, file)),
                Err(e) => {
                    stage.rollback()?;
                    return Err(e);
                }
            }
        } else {
            None
        };
        let pending = PreparedProjectMemory {
            stage,
            archive,
            target,
            memory_id,
            _lock: lock,
        };
        if cancel.is_cancelled() {
            pending.discard()?;
            return Err(AgentError::Cancelled);
        }
        Ok(pending)
    }

    fn verify_receipt(&self, receipt: &PublicationReceipt) -> AgentResult<()> {
        receipt
            .context
            .validate()
            .map_err(|error| storage("verify receipt", error))?;
        if receipt.target.project != self.project
            || receipt.context.identity.tool_name != PROJECT_MEMORY_TOOL
            || !valid_project_session_name(&receipt.session)
            || validate_note_id(&receipt.target.note_id).is_err()
            || receipt.target.note_revision == 0
            || receipt.context.identity.task_id.is_none_or(|task| {
                self.note_id(&receipt.session, task, &receipt.target.note_id) != receipt.memory_id
            })
        {
            return Err(storage(
                "verify receipt",
                "project memory effect identity mismatch",
            ));
        }
        Ok(())
    }

    fn seal_receipt(
        &self,
        catalog_dir: &ConfinedDir,
        receipt: PublicationReceipt,
    ) -> AgentResult<()> {
        self.verify_receipt(&receipt)?;
        let dir =
            open_or_create_child_dir(catalog_dir, OsStr::new(RECEIPTS), "project memory receipts")?;
        // Both the receipt file and its path must survive a catalog replacement.
        catalog_dir
            .sync_all()
            .map_err(|error| storage("sync receipts directory entry", error))?;
        let name = receipt.context.effect_id.to_string();
        if let Some(prior) = self.read_receipt(&dir, &name)? {
            if prior != receipt {
                return Err(storage(
                    "seal receipt",
                    "effect ID is already bound to another publication",
                ));
            }
            return dir
                .sync_all()
                .map_err(|error| storage("sync prior receipt", error));
        }
        let seal = SealedReceipt {
            digest: digest(&receipt)?,
            receipt,
        };
        let mut staged = StagedFile::new(dir, RECEIPT_STAGE, &encode(&seal)?)?;
        match staged.install(&name, None) {
            EffectReceipt::Applied {
                durability: EffectDurability::Durable,
                ..
            } => Ok(()),
            receipt => Err(storage("seal prior commit", receipt.summary())),
        }
    }

    fn read_receipt(
        &self,
        dir: &ConfinedDir,
        name: &str,
    ) -> AgentResult<Option<PublicationReceipt>> {
        let file = match dir.open_existing(OsStr::new(name)) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(storage("open receipt", error)),
        };
        let mut bytes = Vec::new();
        file.take(MAX_RECEIPT_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| storage("read receipt", error))?;
        if bytes.len() as u64 > MAX_RECEIPT_BYTES {
            return Err(storage("read receipt", "receipt exceeds its byte limit"));
        }
        let seal: SealedReceipt =
            serde_json::from_slice(&bytes).map_err(|error| storage("decode receipt", error))?;
        if seal.digest != digest(&seal.receipt)?
            || seal.receipt.context.effect_id.to_string() != name
        {
            return Err(storage(
                "verify receipt",
                "receipt digest or effect ID disagrees",
            ));
        }
        self.verify_receipt(&seal.receipt)?;
        Ok(Some(seal.receipt))
    }

    fn reconcile(&self, context: &OperationEffectContext) -> AgentResult<EffectReconciliation> {
        let dir = match self.directory.open_child_dir(OsStr::new(DIR)) {
            Ok(dir) => dir,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(EffectReconciliation::NotApplied { evidence: None });
            }
            Err(error) => return Err(storage("open catalog for recovery", error)),
        };
        let _lock = writer_lock(&dir)?;
        let catalog = self.read_catalog(&dir)?;
        let latest = catalog
            .as_ref()
            .and_then(|snapshot| snapshot.catalog.last_write.as_ref())
            .filter(|last| last.context.effect_id == context.effect_id);
        let sealed = match dir.open_child_dir(OsStr::new(RECEIPTS)) {
            Ok(receipts) => {
                let matched = self.read_receipt(&receipts, &context.effect_id.to_string())?;
                receipts
                    .sync_all()
                    .map_err(|error| storage("confirm receipt durability", error))?;
                matched
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(storage("open receipts for recovery", error)),
        };
        if let (Some(latest), Some(sealed)) = (latest, sealed.as_ref())
            && latest != sealed
        {
            return Err(storage(
                "reconcile effect",
                "catalog and sealed receipt disagree",
            ));
        }
        clear_stage(&dir, OsStr::new(STAGE))?;
        clear_stage(&dir, OsStr::new(archive::STAGE_NAME))?;
        dir.sync_all()
            .map_err(|error| storage("confirm catalog durability", error))?;
        self.directory
            .sync_all()
            .map_err(|error| storage("confirm project durability", error))?;
        Ok(match latest.or(sealed.as_ref()) {
            Some(receipt) if &receipt.context == context && receipt.session == self.session => {
                EffectReconciliation::Applied {
                    durability: EffectDurability::Durable,
                    evidence: Some(effect_evidence(
                        receipt.memory_id,
                        receipt.target.note_revision,
                    )),
                }
            }
            Some(_) => EffectReconciliation::Ambiguous {
                reason: "project memory receipt belongs to another operation or session".into(),
            },
            None => EffectReconciliation::NotApplied { evidence: None },
        })
    }
}

// The effect binds the exact approved value and ordered evidence paths,
// not merely the public record name. The source versions are verified by
// Runtime again after approval and remain bound to the original reads.
fn matches_revision(context: &OperationEffectContext, note: &TaskNote) -> bool {
    let Some(base) = note.revision.checked_sub(1).filter(|n| *n > 0) else {
        return false;
    };
    if context.identity.task_id != Some(note.task_id)
        || note.kind != agent_contracts::TaskNoteKind::Finding
        || note
            .basis
            .as_ref()
            .is_none_or(|basis| basis.scope != agent_contracts::TaskNoteScope::Sources)
        || note.evidence.is_empty()
        || note.evidence.len() > agent_contracts::MAX_TASK_NOTE_SOURCES
    {
        return false;
    }
    let mut paths = Vec::new();
    for source in &note.evidence {
        let Some(window) = source.observed_body.as_ref() else {
            return false;
        };
        if !source.ok
            || source.tool != "fs.read"
            || source.run_id != context.identity.run_id
            || source.turn_id != context.identity.turn_id
            || !window.complete
            || !window.covers_file
            || !source.resources.iter().any(|r| {
                r.path == window.path && r.revision.is_some() && r.revision == window.revision
            })
        {
            return false;
        }
        paths.push(&window.path);
    }
    let args = serde_json::json!({"op":"revise","id":note.id,"expected_revision":base,"text":note.text,"evidence_paths":paths});
    context.identity.argument_digest == agent_contracts::ArgumentDigest::from_json(&args)
}

fn publish_entry(
    scope: &ProjectMemoryScope,
    catalog: &mut Catalog,
    id: ContentDigest,
    note: TaskNote,
    publisher_revision: Option<u64>,
    retain_previous: bool,
) -> AgentResult<()> {
    if encode(&note)?.len() > MAX_TASK_NOTE_BYTES {
        return Err(AgentError::InvalidRequest(
            "project note exceeds its byte limit".into(),
        ));
    }
    let prior = catalog.heads.get(&id);
    let new_head = RevisionHead {
        revision: note.revision,
        note_digest: digest(&note)?,
        withdrawn: false,
        replaces_revision: prior.and_then(|head| {
            if head.revision == note.revision {
                head.replaces_revision
            } else {
                Some(head.revision)
            }
        }),
    };
    if let Some(head) = prior {
        if head.revision > note.revision || head.revision == note.revision && head != &new_head {
            return Err(AgentError::InvalidRequest(
                "project memory has a different, withdrawn or newer revision".into(),
            ));
        }
    } else if catalog.heads.len() >= MAX_REVISION_HEADS {
        return Err(storage("publish note", "revision catalog capacity reached"));
    }
    let mut previous = None;
    let mut archive = None;
    if let Some(index) = catalog
        .entries
        .iter()
        .position(|entry| scope.entry_id(entry) == id)
    {
        let entry = &mut catalog.entries[index];
        if entry.note.revision == note.revision {
            entry.publisher_directive_revision =
                entry.publisher_directive_revision.max(publisher_revision);
            return Ok(());
        }
        let prior = catalog.entries.remove(index);
        archive = prior.archive;
        // In the same staged catalog as the new head. A failed prepare,
        // cancellation or rejected commit leaves the active record intact.
        if retain_previous || prior.previous.is_some() {
            catalog.version = catalog.version.max(HISTORY_VERSION);
            previous = Some(Box::new(PreviousPublication {
                note: prior.note,
                publisher_directive_revision: prior.publisher_directive_revision,
            }));
        }
    }
    catalog.heads.insert(id, new_head);
    catalog.entries.push(Publication {
        session: scope.session.clone(),
        note,
        publisher_directive_revision: publisher_revision,
        previous,
        archive,
        revision_receipt: None,
    });
    Ok(())
}

struct PreparedProjectMemory {
    stage: StagedFile,
    archive: Option<(String, StagedFile)>,
    target: ProjectMemoryWrite,
    memory_id: ContentDigest,
    _lock: ProjectMemoryWriteLock,
}

impl PreparedProjectMemory {
    fn apply(mut self) -> EffectReceipt {
        // The inactive slot contains only already published predecessors.
        // It must be durable before the catalog can point to it. An orphan
        // after interruption cannot prove that the publication committed.
        if let Some((name, mut archive)) = self.archive.take() {
            match archive.install(&name, None) {
                EffectReceipt::Applied {
                    durability: EffectDurability::Durable,
                    ..
                } => {}
                other => {
                    if let Err(e) = self.stage.rollback() {
                        return EffectReceipt::Unknown {
                            error: e.to_string(),
                        };
                    }
                    return match other {
                        EffectReceipt::NotApplied { .. } | EffectReceipt::Unknown { .. } => other,
                        _ => EffectReceipt::Unknown {
                            error: format!("history durability unconfirmed: {}", other.summary()),
                        },
                    };
                }
            }
        }
        self.stage.install(
            CATALOG,
            Some(effect_evidence(self.memory_id, self.target.note_revision)),
        )
    }

    fn discard(mut self) -> AgentResult<()> {
        let cleanup = self
            .archive
            .as_mut()
            .map(|(_, file)| file.rollback())
            .transpose();
        self.stage.rollback()?;
        cleanup.map(|_| ())
    }
}

#[async_trait::async_trait]
impl Effect for PreparedProjectMemory {
    fn describe(&self) -> String {
        format!(
            "{:?} project note {} revision {}",
            self.target.kind, self.target.note_id, self.target.note_revision
        )
    }

    fn actual_project_memory_write(&self) -> Option<&ProjectMemoryWrite> {
        Some(&self.target)
    }

    async fn commit(self: Box<Self>) -> EffectReceipt {
        tokio::task::spawn_blocking(move || self.apply())
            .await
            .unwrap_or_else(|error| EffectReceipt::Unknown {
                error: format!("project memory commit worker stopped: {error}"),
            })
    }

    async fn rollback(self: Box<Self>, _reason: &str) -> AgentResult<()> {
        tokio::task::spawn_blocking(move || self.discard())
            .await
            .map_err(|error| {
                AgentError::RecoveryRequired(format!(
                    "project memory rollback worker stopped: {error}"
                ))
            })?
    }
}

struct StagedFile {
    dir: Arc<ConfinedDir>,
    name: OsString,
    file: Option<File>,
}

impl StagedFile {
    fn new(dir: impl Into<Arc<ConfinedDir>>, name: &str, bytes: &[u8]) -> AgentResult<Self> {
        let dir = dir.into();
        let name = OsString::from(name);
        clear_stage(&dir, &name)?;
        let file = dir
            .create_new_file(&name)
            .map_err(|error| storage("create stage", error))?;
        let mut staged = Self {
            dir,
            name,
            file: Some(file),
        };
        let file = staged.file.as_mut().expect("opened stage");
        if let Err(error) = file.write_all(bytes).and_then(|_| file.sync_all()) {
            staged.rollback()?;
            return Err(storage("sync stage", error));
        }
        Ok(staged)
    }

    /// The Windows staging handle pins its original entry. That alone
    /// cannot confirm that another name points to the file after rename.
    fn verify_name(&self, name: &OsStr, file: &File) -> io::Result<()> {
        #[cfg(windows)]
        {
            self.dir.verify_staged_sibling(name, file)
        }
        #[cfg(not(windows))]
        {
            if self.dir.named_entry_matches_file(name, file)? {
                Ok(())
            } else {
                Err(io::Error::other("project memory file identity changed"))
            }
        }
    }

    fn install(&mut self, destination: &str, evidence: Option<String>) -> EffectReceipt {
        let file = self.file.as_ref().expect("staged file");
        let destination = OsStr::new(destination);
        if let Err(e) = self.dir.child_file(destination)
            && e.kind() != io::ErrorKind::NotFound
        {
            return self.failed_replacement(e);
        }
        let result = self
            .verify_name(&self.name, file)
            .and_then(|()| self.dir.replace_file(file, &self.name, destination));
        if let Err(check) = self.verify_name(destination, file) {
            if let Err(error) = result
                && self.verify_name(&self.name, file).is_ok()
            {
                return self.failed_replacement(error);
            }
            // Ownership after a possibly completed rename is uncertain.
            // In particular Drop must not unlink the destination by handle.
            self.file.take();
            return EffectReceipt::Unknown {
                error: format!("project memory replacement could not be confirmed: {check}"),
            };
        }
        self.file.take();
        let durability = match self.dir.sync_all() {
            Ok(()) => EffectDurability::Durable,
            Err(error) => {
                EffectDurability::DurabilityFailed(storage("sync replaced file", error).to_string())
            }
        };
        EffectReceipt::Applied {
            durability,
            evidence,
        }
    }

    fn failed_replacement(&mut self, error: io::Error) -> EffectReceipt {
        match self.rollback() {
            Ok(()) => EffectReceipt::NotApplied {
                error: storage("replace staged file", error).to_string(),
            },
            Err(error) => EffectReceipt::Unknown {
                error: error.to_string(),
            },
        }
    }

    fn rollback(&mut self) -> AgentResult<()> {
        let Some(file) = self.file.take() else {
            return Ok(());
        };
        let removal = self.dir.remove_open_file(&file, &self.name);
        drop(file);
        removal.and_then(|()| self.dir.sync_all()).map_err(|error| {
            AgentError::RecoveryRequired(format!("project memory stage cleanup failed: {error}"))
        })
    }
}

impl Drop for StagedFile {
    fn drop(&mut self) {
        let _ = self.rollback();
    }
}

struct ProjectMemoryWriteLock(File);

impl Drop for ProjectMemoryWriteLock {
    fn drop(&mut self) {
        // Release even when a concurrent fork still has a descriptor copy.
        let _ = self.0.unlock();
    }
}

fn writer_lock(dir: &ConfinedDir) -> AgentResult<ProjectMemoryWriteLock> {
    let lock = dir
        .open_or_create_regular_file(OsStr::new(LOCK))
        .map_err(|error| storage("open writer lock", error))?;
    lock.try_lock()
        .map_err(|error| storage("acquire writer lock", error))?;
    Ok(ProjectMemoryWriteLock(lock))
}

#[test]
fn project_memory_writer_releases_lock_with_a_live_descriptor_copy() {
    let temp = tempfile::tempdir().unwrap();
    let dir = ConfinedDir::open_root(temp.path()).unwrap();
    let owner = writer_lock(&dir).unwrap();
    let copied = owner.0.try_clone().unwrap();
    assert!(writer_lock(&dir).is_err());
    drop(owner);
    let _next = writer_lock(&dir).unwrap();
    drop(copied);
}

fn clear_stage(dir: &ConfinedDir, name: &OsStr) -> AgentResult<()> {
    match dir.open_staged_for_cleanup(name) {
        Ok(abandoned) => dir
            .remove_open_file(&abandoned, name)
            .map_err(|error| storage("remove abandoned stage", error)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(storage("open abandoned stage", error)),
    }
}

fn digest<T: Serialize>(value: &T) -> AgentResult<ContentDigest> {
    Ok(ContentDigest::sha256_bytes(&encode(value)?))
}

fn effect_evidence(id: ContentDigest, revision: u64) -> String {
    format!("project-memory:{id}:{revision}")
}

fn cancelled(cancel: &CancellationToken) -> AgentResult<()> {
    if cancel.is_cancelled() {
        Err(AgentError::Cancelled)
    } else {
        Ok(())
    }
}
