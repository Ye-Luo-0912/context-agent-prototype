//! A process journal keeps the legacy file as its stable owner lock and
//! first segment. Subsequent segments are linked by checksummed records.
//!
//! Rotation syncs a header-only staging file, seals the old segment, then
//! publishes the successor. A restart can finish only that exact rename.
//! Earlier data stays immutable, including any spawn awaiting an exit.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::Path;

use agent_contracts::{AgentError, AgentResult, ContentDigest, EffectId, RunId};
use sha2::{Digest as _, Sha256};

use super::retirement::{self, ArchiveCut, ArchiveInventory, Manifest, Retirement, SealedArchive};
use super::{
    ConfinedDir, JournalRecord, JournalTransition, RecoveryState, StoredFrame, apply_transition,
    transition_effect, validate_fold, validate_transition,
};

pub(super) const BASE_NAME: &str = "process-effects.jsonl";
const STAGING: &str = "process-effects.next.tmp";
const VERSION: u32 = 1;
const MAX_FRAME_BYTES: usize = 16 * 1024;
const MAX_FRAME_LINE_BYTES: usize = MAX_FRAME_BYTES + 1;
const MAX_DATA_BYTES: u64 = 256 * 1024 * 1024;
const MAX_RECORDS: usize = 65_536;
// Keep the anchor inode for the owner lock. A single byte has no partial
// write, and the leading empty frame makes older readers fail closed both
// before and after truncation. The manifest carries the versioned cut.
const RETIRED_ANCHOR: &[u8] = b"\n";

pub(super) struct Segments {
    directory: ConfinedDir,
    anchor: OwnerAnchor,
}

struct OwnerAnchor(File);

impl Drop for OwnerAnchor {
    fn drop(&mut self) {
        // Release the lock when the writer closes, even if a concurrent
        // fork still holds an inherited copy of this descriptor.
        let _ = self.0.unlock();
    }
}

pub(super) struct ActiveSegment {
    number: u64,
    file: File,
    len: u64,
    data_bytes: u64,
    records: usize,
}

struct Scan {
    successor: Option<RunId>,
    torn_tail: bool,
    effects: HashSet<EffectId>,
    digest: ContentDigest,
}

pub(super) struct Opened {
    pub segments: Segments,
    pub active: ActiveSegment,
    pub recovery: RecoveryState,
    pub retirement: Retirement,
    pub inventory: ArchiveInventory,
}

impl Segments {
    pub(super) fn open(directory: ConfinedDir) -> AgentResult<Opened> {
        let base = OsStr::new(BASE_NAME);
        let (anchor, created) = match directory.open_existing_journal(base) {
            Ok(file) => (file, false),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if retirement::has_manifest(&directory)? {
                    return Err(retirement::invalid(
                        "retired journal is missing its owner anchor",
                    ));
                }
                require_absent(&directory, &segment_name(1), "first segment is missing")?;
                require_absent(&directory, OsStr::new(STAGING), "first segment is missing")?;
                (
                    directory
                        .open_or_create_regular_file(base)
                        .map_err(storage)?,
                    true,
                )
            }
            Err(error) => return Err(storage(error)),
        };
        anchor.try_lock().map_err(storage)?;
        let anchor = OwnerAnchor(anchor);
        if created {
            anchor.0.sync_all().map_err(storage)?;
            directory.sync_all().map_err(storage)?;
        }

        let retirement = retirement::load(&directory)?;
        let mut recovery = RecoveryState::default();
        let mut inventory = ArchiveInventory::default();
        let mut expected_start = None;
        let mut number = 0;
        let mut active = loop {
            let name = segment_name(number);
            let path = directory.display().join(&name);
            let before_seq = recovery.last_seq;
            if let Some(cut) = retirement
                .manifest
                .as_ref()
                .and_then(|manifest| manifest.cuts.get(&number))
            {
                if cut.before_seq != before_seq
                    || cut.start_nonce != expected_start
                    || cut.bytes > MAX_DATA_BYTES + 2 * MAX_FRAME_LINE_BYTES as u64
                {
                    return Err(corrupt(
                        &path,
                        "retired segment does not extend the verified chain",
                    ));
                }
                recovery.last_seq = cut.last_seq;
                expected_start = Some(cut.successor);
                number = next(number)?;
                continue;
            }
            let file = if number == 0 {
                anchor.0.try_clone().map_err(storage)?
            } else {
                match directory.open_existing_journal(&name) {
                    Ok(file) => file,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        finish_interrupted_rename(
                            &directory,
                            &name,
                            next(before_seq)?,
                            expected_start.expect("successor has a seal"),
                        )?
                    }
                    Err(error) => return Err(storage(error)),
                }
            };
            let mut active = ActiveSegment::new(number, file);
            let scan = active.recover(&path, expected_start, &mut recovery)?;
            if let Some(nonce) = scan.successor {
                inventory.sealed.push(SealedArchive {
                    number,
                    effects: scan.effects,
                    cut: ArchiveCut {
                        before_seq,
                        start_nonce: expected_start,
                        last_seq: recovery.last_seq,
                        successor: nonce,
                        bytes: active.len,
                        digest: scan.digest,
                    },
                });
                number = next(number)?;
                expected_start = Some(nonce);
                continue;
            }

            if retirement
                .manifest
                .as_ref()
                .is_some_and(|manifest| manifest.cuts.range(number..).next().is_some())
            {
                return Err(corrupt(
                    &path,
                    "retirement manifest extends beyond the active segment",
                ));
            }
            require_absent(
                &directory,
                &segment_name(next(number)?),
                "successor has no durable seal",
            )?;
            if scan.torn_tail {
                active.file.set_len(active.len).map_err(storage)?;
                active.file.sync_all().map_err(storage)?;
            }
            discard_unlinked_stage(&directory)?;
            inventory.active_effects = scan.effects;
            break active;
        };
        if recovery
            .spawns
            .values()
            .any(|row| retirement.contains(&row.context))
        {
            return Err(retirement::invalid(
                "retained trace repeats a retired process identity",
            ));
        }
        let segments = Self { directory, anchor };
        // A previously compacted journal awaits Core admission before it
        // can mutate, including recycling the last segment.
        if retirement.verified {
            segments.rotate_if_needed(&mut active, &mut recovery.last_seq)?;
        }
        Ok(Opened {
            segments,
            active,
            recovery,
            retirement,
            inventory,
        })
    }

    pub(super) fn pruning_enabled(&self) -> bool {
        #[cfg(feature = "test-faults")]
        if retirement::test_mode(&self.directory, "skip") {
            return false;
        }
        true
    }

    pub(super) fn publish_retirement(&self, manifest: &Manifest) -> AgentResult<bool> {
        retirement::publish(&self.directory, manifest)
    }

    pub(super) fn cleanup_retired(&self, manifest: &Manifest) -> AgentResult<()> {
        for (&number, cut) in &manifest.cuts {
            if self.remove_retired(number, cut)? {
                #[cfg(feature = "test-faults")]
                if retirement::test_mode(&self.directory, "pause") {
                    std::fs::write(
                        self.directory.display().join("process-archive-prune-cut"),
                        number.to_string(),
                    )
                    .map_err(storage)?;
                    loop {
                        std::thread::park();
                    }
                }
            }
        }
        Ok(())
    }

    fn remove_retired(&self, number: u64, cut: &ArchiveCut) -> AgentResult<bool> {
        let name = segment_name(number);
        let mut file = if number == 0 {
            self.anchor.0.try_clone().map_err(storage)?
        } else {
            match self.directory.open_staged_for_cleanup(&name) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
                Err(error) => return Err(storage(error)),
            }
        };
        let len = file.metadata().map_err(storage)?.len();
        let mut anchor_prefix = [0; RETIRED_ANCHOR.len()];
        let has_anchor = if number == 0 && len >= RETIRED_ANCHOR.len() as u64 {
            file.seek(SeekFrom::Start(0))
                .and_then(|_| file.read_exact(&mut anchor_prefix))
                .map_err(storage)?;
            anchor_prefix == *RETIRED_ANCHOR
        } else {
            false
        };
        if has_anchor && len == RETIRED_ANCHOR.len() as u64 {
            return Ok(false);
        }
        if !has_anchor && (len != cut.bytes || file_digest(&mut file, len)? != cut.digest) {
            return Err(corrupt(
                &self.directory.display().join(&name),
                "retired file no longer matches its certified bytes",
            ));
        }
        if number == 0 {
            if !self
                .directory
                .named_entry_matches_file(&name, &file)
                .map_err(storage)?
            {
                return Err(retirement::invalid(
                    "owner anchor changed before truncation",
                ));
            }
            // Publish the sentinel before shrinking the original inode. A
            // restarted owner can finish shrinking a marked archive.
            if !has_anchor {
                file.seek(SeekFrom::Start(0))
                    .and_then(|_| file.write_all(RETIRED_ANCHOR))
                    .and_then(|_| file.sync_all())
                    .map_err(storage)?;
            }
            file.set_len(RETIRED_ANCHOR.len() as u64)
                .and_then(|_| file.sync_all())
                .map_err(storage)?;
        } else {
            self.directory
                .remove_open_file(&file, &name)
                .map_err(storage)?;
            drop(file);
        }
        self.directory.sync_all().map_err(storage)?;
        Ok(true)
    }

    pub(super) fn rotate_if_needed(
        &self,
        active: &mut ActiveSegment,
        last_seq: &mut u64,
    ) -> AgentResult<()> {
        if active.records < MAX_RECORDS
            && active.data_bytes + MAX_FRAME_LINE_BYTES as u64 <= MAX_DATA_BYTES
        {
            return Ok(());
        }
        self.rotate(active, last_seq)
    }

    pub(super) fn rotate(&self, active: &mut ActiveSegment, last_seq: &mut u64) -> AgentResult<()> {
        let number = next(active.number)?;
        let name = segment_name(number);
        require_absent(&self.directory, &name, "unlinked successor blocks rotation")?;
        let nonce = RunId::new();
        let seal_seq = next(*last_seq)?;
        let start_seq = next(seal_seq)?;
        let stage_name = OsStr::new(STAGING);
        let mut successor = ActiveSegment::new(
            number,
            self.directory
                .create_new_file(stage_name)
                .map_err(storage)?,
        );
        successor.persist(&start_frame(start_seq, nonce)?)?;
        self.directory.sync_all().map_err(storage)?;

        active.persist(&encode_record(&JournalRecord {
            version: VERSION,
            seq: seal_seq,
            transition: JournalTransition::SegmentSealed { successor: nonce },
        })?)?;
        publish_successor(&self.directory, &successor.file, &name)?;
        *active = successor;
        *last_seq = start_seq;
        Ok(())
    }
}

impl ActiveSegment {
    fn new(number: u64, file: File) -> Self {
        Self {
            number,
            file,
            len: 0,
            data_bytes: 0,
            records: 0,
        }
    }

    pub(super) fn append(&mut self, seq: u64, transition: &JournalTransition) -> AgentResult<()> {
        let frame = encode_record(&JournalRecord {
            version: VERSION,
            seq,
            transition: transition.clone(),
        })?;
        self.count_data(frame.len())
            .map_err(|error| AgentError::RecoveryRequired(error.into()))?;
        self.persist(&frame)
    }

    fn persist(&mut self, bytes: &[u8]) -> AgentResult<()> {
        let offset = self.file.seek(SeekFrom::End(0)).map_err(storage)?;
        if offset != self.len {
            return Err(AgentError::RecoveryRequired(
                "process effect journal changed under its owner".into(),
            ));
        }
        self.file
            .write_all(bytes)
            .and_then(|_| self.file.sync_all())
            .map_err(storage)?;
        self.len += bytes.len() as u64;
        Ok(())
    }

    fn count_data(&mut self, bytes: usize) -> Result<(), &'static str> {
        if self.records == MAX_RECORDS || self.data_bytes + bytes as u64 > MAX_DATA_BYTES {
            return Err("segment exceeds its effect record or byte bound");
        }
        self.records += 1;
        self.data_bytes += bytes as u64;
        Ok(())
    }

    fn recover(
        &mut self,
        path: &Path,
        expected_start: Option<RunId>,
        state: &mut RecoveryState,
    ) -> AgentResult<Scan> {
        let size = self.file.metadata().map_err(storage)?.len();
        if size > MAX_DATA_BYTES + 2 * MAX_FRAME_LINE_BYTES as u64 {
            return Err(corrupt(path, "segment exceeds hard limit"));
        }
        self.file.seek(SeekFrom::Start(0)).map_err(storage)?;
        let mut reader = BufReader::new(self.file.try_clone().map_err(storage)?);
        let mut bytes = Vec::new();
        let mut successor = None;
        let mut torn_tail = false;
        let mut effects = HashSet::new();
        let mut digest = Sha256::new();
        while self.len < size {
            bytes.clear();
            let read = reader
                .by_ref()
                .take((MAX_FRAME_LINE_BYTES + 1) as u64)
                .read_until(b'\n', &mut bytes)
                .map_err(storage)?;
            if self.len + read as u64 > size {
                return Err(corrupt(path, "segment changed during recovery"));
            }
            if read == 0 || !bytes.ends_with(b"\n") {
                if read != 0 && read <= MAX_FRAME_BYTES && self.len + read as u64 == size {
                    torn_tail = true;
                    break;
                }
                return Err(corrupt(path, "partial middle frame or oversized frame"));
            }
            let record = decode_record(path, &bytes)?;
            if record.seq != next(state.last_seq)? {
                return Err(corrupt(path, "sequence gap"));
            }
            match &record.transition {
                JournalTransition::SegmentStarted { nonce }
                    if self.len == 0 && expected_start == Some(*nonce) => {}
                _ if self.len == 0 && expected_start.is_some() => {
                    return Err(corrupt(path, "successor header does not match its seal"));
                }
                JournalTransition::SegmentStarted { .. } => {
                    return Err(corrupt(path, "unexpected successor header"));
                }
                JournalTransition::SegmentSealed { successor: nonce } => {
                    if self.records == 0 || self.len + read as u64 != size {
                        return Err(corrupt(path, "invalid segment seal position"));
                    }
                    successor = Some(*nonce);
                }
                transition => {
                    self.count_data(read)
                        .map_err(|error| corrupt(path, error))?;
                    validate_transition(transition).map_err(|error| corrupt(path, &error))?;
                    validate_fold(state, transition).map_err(|error| corrupt(path, &error))?;
                    let effect = transition_effect(transition, state)
                        .ok_or_else(|| corrupt(path, "missing effect identity"))?;
                    effects.insert(effect);
                    apply_transition(state, transition).map_err(|error| corrupt(path, &error))?;
                }
            }
            digest.update(&bytes);
            state.last_seq = record.seq;
            self.len += read as u64;
        }
        if self.len == 0 && expected_start.is_some() {
            return Err(corrupt(path, "successor header is missing"));
        }
        Ok(Scan {
            successor,
            torn_tail,
            effects,
            digest: ContentDigest::from_bytes(digest.finalize().into()),
        })
    }
}

fn file_digest(file: &mut File, len: u64) -> AgentResult<ContentDigest> {
    file.seek(SeekFrom::Start(0)).map_err(storage)?;
    let mut reader = file.take(len + 1);
    let mut bytes = [0; 8192];
    let mut digest = Sha256::new();
    loop {
        let n = reader.read(&mut bytes).map_err(storage)?;
        if n == 0 {
            break;
        }
        digest.update(&bytes[..n]);
    }
    Ok(ContentDigest::from_bytes(digest.finalize().into()))
}

fn finish_interrupted_rename(
    directory: &ConfinedDir,
    name: &OsStr,
    seq: u64,
    nonce: RunId,
) -> AgentResult<File> {
    let stage = directory
        .open_staged_for_cleanup(OsStr::new(STAGING))
        .map_err(|error| {
            corrupt(
                &directory.display().join(name),
                &format!("sealed successor is missing: {error}"),
            )
        })?;
    let expected = start_frame(seq, nonce)?;
    let mut bytes = Vec::new();
    (&stage)
        .take(expected.len() as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(storage)?;
    if bytes != expected {
        return Err(corrupt(
            &directory.display().join(STAGING),
            "staged successor does not match its seal",
        ));
    }
    publish_successor(directory, &stage, name)?;
    drop(stage);
    directory.open_existing_journal(name).map_err(storage)
}

fn publish_successor(directory: &ConfinedDir, stage: &File, name: &OsStr) -> AgentResult<()> {
    require_absent(directory, name, "successor name is already occupied")?;
    directory
        .replace_file(stage, OsStr::new(STAGING), name)
        .map_err(storage)?;
    directory.sync_all().map_err(storage)
}

fn discard_unlinked_stage(directory: &ConfinedDir) -> AgentResult<()> {
    let name = OsStr::new(STAGING);
    match directory.open_staged_for_cleanup(name) {
        Ok(file) => {
            if file.metadata().map_err(storage)?.len() > MAX_FRAME_LINE_BYTES as u64 {
                return Err(corrupt(
                    &directory.display().join(name),
                    "unlinked stage is not header-sized",
                ));
            }
            directory.remove_open_file(&file, name).map_err(storage)?;
            directory.sync_all().map_err(storage)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(storage(error)),
    }
}

fn require_absent(directory: &ConfinedDir, name: &OsStr, detail: &str) -> AgentResult<()> {
    match directory.open_existing(name) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(corrupt(&directory.display().join(name), detail)),
        Err(error) => Err(storage(error)),
    }
}

fn segment_name(number: u64) -> OsString {
    if number == 0 {
        BASE_NAME.into()
    } else {
        format!("process-effects.{number:020}.jsonl").into()
    }
}

fn next(value: u64) -> AgentResult<u64> {
    value.checked_add(1).ok_or_else(|| {
        AgentError::RecoveryRequired("process effect journal sequence exhausted".into())
    })
}

fn start_frame(seq: u64, nonce: RunId) -> AgentResult<Vec<u8>> {
    encode_record(&JournalRecord {
        version: VERSION,
        seq,
        transition: JournalTransition::SegmentStarted { nonce },
    })
}

fn encode_record(record: &JournalRecord) -> AgentResult<Vec<u8>> {
    let payload = serde_json::to_vec(record).map_err(storage)?;
    let mut bytes = serde_json::to_vec(&StoredFrame {
        record: record.clone(),
        checksum: ContentDigest::sha256_bytes(&payload).to_string(),
    })
    .map_err(storage)?;
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(AgentError::Storage(
            "process effect journal frame exceeds its byte bound".into(),
        ));
    }
    bytes.push(b'\n');
    Ok(bytes)
}

fn decode_record(path: &Path, bytes: &[u8]) -> AgentResult<JournalRecord> {
    if bytes.len() > MAX_FRAME_LINE_BYTES {
        return Err(corrupt(path, "frame exceeds bound"));
    }
    let frame: StoredFrame = serde_json::from_slice(&bytes[..bytes.len() - 1])
        .map_err(|_| corrupt(path, "malformed frame"))?;
    let payload = serde_json::to_vec(&frame.record).map_err(storage)?;
    if ContentDigest::sha256_bytes(&payload).to_string() != frame.checksum {
        return Err(corrupt(path, "checksum mismatch"));
    }
    if frame.record.version != VERSION {
        return Err(corrupt(path, "unsupported version"));
    }
    Ok(frame.record)
}

fn storage(error: impl std::fmt::Display) -> AgentError {
    AgentError::Storage(format!("process effect journal: {error}"))
}

fn corrupt(path: &Path, detail: &str) -> AgentError {
    AgentError::RecoveryRequired(format!(
        "process effect journal {} is corrupt: {detail}",
        path.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process_journal::tests::process_context;

    fn open(directory: &Path) -> AgentResult<(Segments, ActiveSegment, RecoveryState)> {
        let Opened {
            segments,
            active,
            recovery,
            ..
        } = Segments::open(ConfinedDir::open_root(directory).unwrap())?;
        Ok((segments, active, recovery))
    }

    fn append_spawn(
        active: &mut ActiveSegment,
        state: &mut RecoveryState,
    ) -> agent_contracts::EffectId {
        let context = process_context("process.run");
        let id = context.effect_id;
        let transition = JournalTransition::Spawned {
            context: Box::new(context),
            pid: 30_000,
            identity_token: "1234".into(),
        };
        let seq = state.last_seq + 1;
        active.append(seq, &transition).unwrap();
        apply_transition(state, &transition).unwrap();
        state.last_seq = seq;
        id
    }

    #[test]
    fn recovery_finishes_only_the_rotation_committed_by_a_seal() {
        for sealed in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let (segments, mut active, mut state) = open(dir.path()).unwrap();
            let effect = append_spawn(&mut active, &mut state);
            let nonce = RunId::new();
            let mut stage = segments
                .directory
                .create_new_file(OsStr::new(STAGING))
                .unwrap();
            stage.write_all(&start_frame(3, nonce).unwrap()).unwrap();
            stage.sync_all().unwrap();
            segments.directory.sync_all().unwrap();
            if sealed {
                active
                    .persist(
                        &encode_record(&JournalRecord {
                            version: VERSION,
                            seq: 2,
                            transition: JournalTransition::SegmentSealed { successor: nonce },
                        })
                        .unwrap(),
                    )
                    .unwrap();
            }
            drop((stage, active, segments));

            let (_segments, active, state) = open(dir.path()).unwrap();
            assert_eq!(active.number, u64::from(sealed));
            assert_eq!(state.last_seq, if sealed { 3 } else { 1 });
            assert_eq!(state.spawns[&effect].exit_code, None);
            assert!(!dir.path().join(STAGING).exists());
        }
    }

    #[test]
    fn missing_link_or_member_never_recreates_an_empty_segment() {
        for remove_segment in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let (segments, mut active, mut state) = open(dir.path()).unwrap();
            append_spawn(&mut active, &mut state);
            let before_seal = active.len;
            segments.rotate(&mut active, &mut state.last_seq).unwrap();
            assert!(
                open(dir.path()).is_err(),
                "the original owner holds the anchor lock after rollover"
            );
            drop((active, segments));
            let successor = dir.path().join(segment_name(1));
            if remove_segment {
                std::fs::remove_file(&successor).unwrap();
            } else {
                File::options()
                    .write(true)
                    .open(dir.path().join(BASE_NAME))
                    .unwrap()
                    .set_len(before_seal)
                    .unwrap();
            }
            assert!(matches!(
                open(dir.path()),
                Err(AgentError::RecoveryRequired(_))
            ));
            assert_eq!(successor.exists(), !remove_segment);
        }
    }

    #[test]
    fn released_owner_can_be_reopened_with_a_surviving_descriptor() {
        let dir = tempfile::tempdir().unwrap();
        let (segments, mut active, mut state) = open(dir.path()).unwrap();
        let effect = append_spawn(&mut active, &mut state);
        segments.rotate(&mut active, &mut state.last_seq).unwrap();
        let inherited = segments.anchor.0.try_clone().unwrap();
        assert!(open(dir.path()).is_err());
        drop((active, segments));

        let (_next, active, recovered) = open(dir.path()).unwrap();
        assert_eq!(active.number, 1);
        assert!(recovered.spawns.contains_key(&effect));
        drop(inherited);
    }

    #[test]
    fn torn_active_tail_is_repaired_without_losing_a_predecessor() {
        let dir = tempfile::tempdir().unwrap();
        let (segments, mut active, mut state) = open(dir.path()).unwrap();
        let effect = append_spawn(&mut active, &mut state);
        segments.rotate(&mut active, &mut state.last_seq).unwrap();
        let spawn = &state.spawns[&effect];
        let exit = JournalTransition::ExitedBound {
            context: Box::new(spawn.context.clone()),
            pid: spawn.pid,
            identity_token: spawn.identity_token.clone(),
            exit_code: Some(0),
        };
        state.last_seq += 1;
        active.append(state.last_seq, &exit).unwrap();
        apply_transition(&mut state, &exit).unwrap();
        segments.rotate(&mut active, &mut state.last_seq).unwrap();
        let pending = append_spawn(&mut active, &mut state);
        let good = active.len;
        active.persist(b"{\"record\":").unwrap();
        drop((active, segments));
        let (_segments, active, state) = open(dir.path()).unwrap();
        assert_eq!(active.len, good);
        assert_eq!(active.file.metadata().unwrap().len(), good);
        assert_eq!(active.number, 2);
        assert_eq!(state.last_seq, 7);
        assert_eq!(state.spawns[&effect].exit_code, Some(Some(0)));
        assert_eq!(state.spawns[&pending].exit_code, None);
    }
}
