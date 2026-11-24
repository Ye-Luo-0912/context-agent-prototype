//! The synced retirement manifest is the commit point. Archive files are
//! disposable only after Core has verified every listed terminal again.
//! Its compact directory of cuts preserves the old sequence and nonce chain.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::ffi::OsStr;
use std::io::{self, Read, Write};

use agent_contracts::{
    AgentError, AgentResult, AuthorityJournalId, ContentDigest, EffectId, OperationEffectContext,
    OperationId, RunId,
};
use serde::{Deserialize, Serialize};

use super::{ConfinedDir, RecoveryState};

pub(super) const MANIFEST_NAME: &str = "process-effects.retired.json";
const TEMP_NAME: &str = "process-effects.retired.tmp";
const MAX_MANIFEST_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ArchiveCut {
    /// Global sequence immediately before this segment's first frame.
    pub before_seq: u64,
    pub start_nonce: Option<RunId>,
    pub last_seq: u64,
    pub successor: RunId,
    pub bytes: u64,
    pub digest: ContentDigest,
}

pub(super) struct SealedArchive {
    pub number: u64,
    pub cut: ArchiveCut,
    pub effects: HashSet<EffectId>,
}

#[derive(Default)]
pub(super) struct ArchiveInventory {
    pub sealed: Vec<SealedArchive>,
    pub active_effects: HashSet<EffectId>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RetiredEffect {
    pub operation: OperationId,
    pub effect: EffectId,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Manifest {
    version: u32,
    pub journal: AuthorityJournalId,
    pub cuts: BTreeMap<u64, ArchiveCut>,
    pub retired: Vec<RetiredEffect>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredManifest<M> {
    manifest: M,
    checksum: ContentDigest,
}

pub(super) struct Retirement {
    pub manifest: Option<Manifest>,
    pub verified: bool,
    operations: HashSet<OperationId>,
    effects: HashSet<EffectId>,
}

impl Manifest {
    pub(super) fn new(journal: AuthorityJournalId) -> Self {
        Self {
            version: 1,
            journal,
            cuts: BTreeMap::new(),
            retired: Vec::new(),
        }
    }

    fn verify_shape(&self) -> AgentResult<()> {
        if self.version != 1
            || self.cuts.is_empty()
            || self.retired.is_empty()
            || self.cuts.iter().any(|(&number, cut)| {
                cut.last_seq <= cut.before_seq
                    || cut.bytes == 0
                    || cut.successor.0.is_nil()
                    || (number == 0) != cut.start_nonce.is_none()
            })
        {
            return Err(invalid("invalid retirement manifest shape"));
        }
        Ok(())
    }
}

impl Retirement {
    pub(super) fn new(manifest: Option<Manifest>, verified: bool) -> AgentResult<Self> {
        let mut operations = HashSet::new();
        let mut effects = HashSet::new();
        if let Some(manifest) = &manifest {
            manifest.verify_shape()?;
            for row in &manifest.retired {
                if row.effect.0.is_nil()
                    || row.operation.0.is_nil()
                    || !operations.insert(row.operation)
                    || !effects.insert(row.effect)
                {
                    return Err(invalid("duplicate or invalid retired process identity"));
                }
            }
        }
        Ok(Self {
            manifest,
            verified,
            operations,
            effects,
        })
    }

    pub(super) fn contains(&self, context: &OperationEffectContext) -> bool {
        self.operations.contains(&context.identity.operation_id)
            || self.effects.contains(&context.effect_id)
    }

    pub(super) fn ensure_verified(&self) -> AgentResult<()> {
        if self.verified {
            Ok(())
        } else {
            Err(invalid("retired process evidence requires Core admission"))
        }
    }
}

pub(super) fn has_manifest(directory: &ConfinedDir) -> AgentResult<bool> {
    match directory.open_existing(OsStr::new(MANIFEST_NAME)) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(storage(error)),
    }
}

pub(super) fn load(directory: &ConfinedDir) -> AgentResult<Retirement> {
    let file = match directory.open_existing(OsStr::new(MANIFEST_NAME)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Retirement::new(None, true);
        }
        Err(error) => return Err(storage(error)),
    };
    if !file.metadata().map_err(storage)?.is_file() {
        return Err(invalid("retirement manifest is not a regular file"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_MANIFEST_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(storage)?;
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(invalid("retirement manifest exceeds its bound"));
    }
    let stored: StoredManifest<Manifest> =
        serde_json::from_slice(&bytes).map_err(|_| invalid("malformed retirement manifest"))?;
    let payload = serde_json::to_vec(&stored.manifest).map_err(storage)?;
    if ContentDigest::sha256_bytes(&payload) != stored.checksum {
        return Err(invalid("retirement manifest checksum mismatch"));
    }
    Retirement::new(Some(stored.manifest), false)
}

pub(super) fn publish(directory: &ConfinedDir, manifest: &Manifest) -> AgentResult<bool> {
    let checksum = ContentDigest::sha256_bytes(&serde_json::to_vec(manifest).map_err(storage)?);
    let bytes = serde_json::to_vec(&StoredManifest { manifest, checksum }).map_err(storage)?;
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Ok(false);
    }
    let temp = OsStr::new(TEMP_NAME);
    match directory.open_staged_for_cleanup(temp) {
        Ok(staged) => directory.remove_open_file(&staged, temp).map_err(storage)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(storage(error)),
    }
    let mut staged = directory.create_new_file(temp).map_err(storage)?;
    staged
        .write_all(&bytes)
        .and_then(|_| staged.sync_all())
        .map_err(storage)?;
    directory
        .replace_file(&staged, temp, OsStr::new(MANIFEST_NAME))
        .map_err(storage)?;
    directory.sync_all().map_err(storage)?;
    Ok(true)
}

/// Find the closed set of removable segments. An effect can span segments;
/// one retained member keeps every other segment carrying the same effect.
pub(super) fn select(
    inventory: &ArchiveInventory,
    recovery: &RecoveryState,
    completed: &HashMap<OperationId, &OperationEffectContext>,
) -> Vec<usize> {
    let legacy_pids: HashSet<_> = recovery
        .spawns
        .values()
        .filter(|row| row.legacy_exit)
        .map(|row| row.pid)
        .collect();
    let certified = |effect: &EffectId| {
        recovery.spawns.get(effect).is_some_and(|row| {
            row.exit_code.is_some()
                && !legacy_pids.contains(&row.pid)
                && completed
                    .get(&row.context.identity.operation_id)
                    .is_some_and(|proof| **proof == row.context)
        })
    };
    let mut incidence = HashMap::<EffectId, Vec<usize>>::new();
    let mut retained = vec![false; inventory.sealed.len()];
    let mut pending = VecDeque::new();
    for (index, archive) in inventory.sealed.iter().enumerate() {
        for &effect in &archive.effects {
            incidence.entry(effect).or_default().push(index);
        }
        if archive.effects.is_empty()
            || archive
                .effects
                .iter()
                .any(|effect| inventory.active_effects.contains(effect) || !certified(effect))
        {
            retained[index] = true;
            pending.push_back(index);
        }
    }
    while let Some(index) = pending.pop_front() {
        for effect in &inventory.sealed[index].effects {
            for peer in incidence.remove(effect).into_iter().flatten() {
                if !retained[peer] {
                    retained[peer] = true;
                    pending.push_back(peer);
                }
            }
        }
    }
    retained
        .iter()
        .enumerate()
        .filter_map(|(index, keep)| (!keep).then_some(index))
        .collect()
}

fn storage(error: impl std::fmt::Display) -> AgentError {
    AgentError::Storage(format!("process archive retirement: {error}"))
}

pub(super) fn invalid(detail: impl std::fmt::Display) -> AgentError {
    AgentError::RecoveryRequired(format!("process archive retirement: {detail}"))
}

#[cfg(feature = "test-faults")]
pub(super) fn test_mode(directory: &ConfinedDir, mode: &str) -> bool {
    let Some(target) = std::env::var_os("AGENT_TEST_PROCESS_ARCHIVE_DIRECTORY") else {
        return false;
    };
    std::env::var("AGENT_TEST_PROCESS_ARCHIVE_MODE").as_deref() == Ok(mode)
        && std::fs::canonicalize(target)
            .ok()
            .is_some_and(|target| std::fs::canonicalize(directory.display()).ok() == Some(target))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process_journal::{SpawnEvidence, tests::process_context};

    fn recorded(
        state: &mut RecoveryState,
        pid: u32,
        exited: bool,
        legacy: bool,
    ) -> OperationEffectContext {
        let context = process_context("process.run");
        state.spawns.insert(
            context.effect_id,
            SpawnEvidence {
                context: context.clone(),
                pid,
                identity_token: "1".into(),
                exit_code: exited.then_some(Some(0)),
                legacy_exit: legacy,
            },
        );
        context
    }

    fn archive(number: u64, effects: &[&OperationEffectContext]) -> SealedArchive {
        SealedArchive {
            number,
            effects: effects.iter().map(|proof| proof.effect_id).collect(),
            cut: ArchiveCut {
                before_seq: number,
                start_nonce: None,
                last_seq: number + 1,
                successor: RunId::new(),
                bytes: 1,
                digest: ContentDigest::sha256_bytes(b"fixture"),
            },
        }
    }

    #[test]
    fn pruning_requires_exact_proof_and_preserves_segment_and_pid_dependencies() {
        let mut state = RecoveryState::default();
        let removable = recorded(&mut state, 1, true, false);
        let shared = recorded(&mut state, 2, true, false);
        let pending = recorded(&mut state, 3, false, false);
        let legacy = recorded(&mut state, 4, true, true);
        let reused = recorded(&mut state, 4, true, false);
        let active_exit = recorded(&mut state, 5, true, false);
        let mismatch = recorded(&mut state, 6, true, false);
        let mut wrong = mismatch.clone();
        wrong.effect_id = EffectId::new();
        let proofs = [
            &removable,
            &shared,
            &pending,
            &legacy,
            &reused,
            &active_exit,
            &wrong,
        ]
        .into_iter()
        .map(|proof| (proof.identity.operation_id, proof))
        .collect();
        let mut inventory = ArchiveInventory {
            sealed: vec![
                archive(0, &[&removable]),
                archive(1, &[&shared]),
                archive(2, &[&shared, &pending]),
                archive(3, &[&legacy]),
                archive(4, &[&reused]),
                archive(5, &[&active_exit]),
                archive(6, &[&mismatch]),
            ],
            active_effects: HashSet::from([active_exit.effect_id]),
        };
        assert_eq!(select(&inventory, &state, &proofs), vec![0]);
        // Once the dependency set closes, both members can be cut together.
        state.spawns.get_mut(&pending.effect_id).unwrap().exit_code = Some(Some(0));
        inventory.active_effects.clear();
        assert_eq!(select(&inventory, &state, &proofs), vec![0, 1, 2, 5]);
    }
}
