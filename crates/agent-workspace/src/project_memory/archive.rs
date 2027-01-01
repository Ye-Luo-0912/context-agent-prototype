//! An optional, bounded history of superseded public notes. The catalog
//! is the sole visibility boundary. Two files per published identity let
//! a writer prepare the next history without overwriting the referenced one.
//! No traversal of directories, local drafts, or old session checkpoints.
use super::*;

const KEEP: usize = 4;
const MAX_BYTES: usize = (MAX_TASK_NOTE_BYTES + 512) * KEEP + 512;
pub(super) const STAGE_NAME: &str = "history.stage";

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Reference {
    slot: u8,
    digest: ContentDigest,
    count: u8,
}

impl Reference {
    pub(super) fn valid(self) -> bool {
        self.slot < 2 && (1..=KEEP).contains(&usize::from(self.count))
    }

    pub(super) fn filename(self, id: ContentDigest) -> String {
        format!("history-{id}-{}.json", self.slot)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    memory_id: ContentDigest,
    rows: Vec<Past>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Past {
    prior: PreviousPublication,
    superseded_by: u64,
}

fn invalid() -> AgentError {
    storage(
        "verify history",
        "unavailable or inconsistent published history",
    )
}

impl Publication {
    pub(super) fn history_count(&self) -> usize {
        usize::from(self.previous.is_some()) + self.archive.map_or(0, |r| usize::from(r.count))
    }

    fn read_older(&self, dir: &ConfinedDir, id: ContentDigest) -> AgentResult<Vec<Past>> {
        let Some(reference) = self.archive else {
            return Ok(Vec::new());
        };
        let file = dir
            .open_existing(OsStr::new(&reference.filename(id)))
            .map_err(|e| storage("open history", e))?;
        let mut bytes = Vec::new();
        file.take(MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| storage("read history", e))?;
        if !reference.valid()
            || bytes.len() > MAX_BYTES
            || ContentDigest::sha256_bytes(&bytes) != reference.digest
        {
            return Err(invalid());
        }
        let value: Stored = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if value.memory_id != id || value.rows.len() != usize::from(reference.count) {
            return Err(invalid());
        }
        let mut ceiling = self.previous.as_ref().ok_or_else(invalid)?.note.revision;
        for item in &value.rows {
            let note = &item.prior.note;
            // Gaps are possible when retention was disabled or a writer
            // skipped unpublished drafts. Never infer an adjacent revision.
            if note.task_id != self.note.task_id
                || note.id != self.note.id
                || note.revision == 0
                || note.revision >= item.superseded_by
                || item.superseded_by > ceiling
                || encode(note)?.len() > MAX_TASK_NOTE_BYTES
            {
                return Err(invalid());
            }
            ceiling = note.revision;
        }
        Ok(value.rows)
    }

    /// Called under the existing writer lock with the old committed
    /// publication. The incoming draft is never passed to the cold store.
    pub(super) fn rotate(
        mut self,
        dir: &ConfinedDir,
        id: ContentDigest,
    ) -> AgentResult<(Reference, Vec<u8>)> {
        let mut rows = self.read_older(dir, id)?;
        rows.truncate(KEEP - 1);
        rows.insert(
            0,
            Past {
                prior: *self.previous.take().ok_or_else(invalid)?,
                superseded_by: self.note.revision,
            },
        );
        let count = rows.len() as u8;
        let bytes = encode(&Stored {
            memory_id: id,
            rows,
        })?;
        if bytes.len() > MAX_BYTES {
            return Err(invalid());
        }
        let slot = self.archive.map_or(0, |r| 1 - r.slot);
        Ok((
            Reference {
                slot,
                digest: ContentDigest::sha256_bytes(&bytes),
                count,
            },
            bytes,
        ))
    }
}

fn cited_files(note: &TaskNote) -> Option<BTreeMap<&str, ContentDigest>> {
    let mut files = BTreeMap::new();
    for source in &note.evidence {
        let [key] = source.resources.as_slice() else {
            return None;
        };
        let w = source.observed_body.as_ref()?;
        let version = w.revision.as_deref()?.parse().ok()?;
        if !source.ok
            || source.tool != "fs.read"
            || source.failure.is_some()
            || !w.complete
            || !w.covers_file
            || w.start_line != Some(1)
            || w.end_line.is_none_or(|n| n == 0)
            || w.path != key.path
            || key.revision != w.revision
            || agent_contracts::canonical_workspace_relative_path(&w.path).as_deref()
                != Some(w.path.as_str())
            || files.insert(w.path.as_str(), version).is_some()
        {
            return None;
        }
    }
    (!files.is_empty()).then_some(files)
}

fn changes(item: &Past, next: &TaskNote) -> Option<agent_contracts::PublicationChange> {
    use agent_contracts::PublishedFiles;
    if item.superseded_by != next.revision {
        return None;
    }
    let old = &item.prior.note;
    Some(agent_contracts::PublicationChange {
        claim_changed: old.text != next.text,
        kind_changed: old.kind != next.kind,
        cited_files: match (cited_files(old), cited_files(next)) {
            (Some(a), Some(b)) if a == b => PublishedFiles::Same,
            (Some(_), Some(_)) => PublishedFiles::Changed,
            _ => PublishedFiles::Unknown,
        },
    })
}

impl ProjectMemoryScope {
    /// Only a point lookup can access the history. One page has exactly
    /// one evidence dependency even when versions share their memory ID.
    pub(super) fn history(
        &self,
        request: &ProjectMemoryQuery,
    ) -> AgentResult<ProjectMemoryCandidates> {
        let id = request
            .query
            .parse::<ContentDigest>()
            .map_err(|_| invalid_cursor())?;
        let dir = self
            .directory
            .open_child_dir(OsStr::new(DIR))
            .map_err(|e| storage("open history directory", e))?;
        let catalog = self.read_catalog(&dir)?.ok_or_else(stale_cursor)?;
        let absent = || {
            if request.cursor.is_some() {
                stale_cursor()
            } else {
                AgentError::InvalidRequest(
                    "No retained published history for this memory_id".into(),
                )
            }
        };
        let index = catalog.positions.get(&id).ok_or_else(absent)?;
        let entry = &catalog.catalog.entries[*index];
        let prior = entry.previous.as_deref().ok_or_else(absent)?;
        let matching = entry.history_count();
        let revision = ContentDigest::sha256_bytes(&encode(&(
            "published-history.v1",
            self.project,
            id,
            entry,
        ))?);
        let offset = request
            .cursor
            .as_deref()
            .map(|c| page_offset(c, revision))
            .transpose()?
            .unwrap_or(0);
        if offset >= matching {
            return Err(invalid_cursor());
        }
        let (item, change_to_successor) = if offset == 0 {
            let item = Past {
                prior: prior.clone(),
                superseded_by: entry.note.revision,
            };
            let change = changes(&item, &entry.note);
            (item, change)
        } else {
            let mut rows = entry.read_older(&dir, id)?;
            // The file count was bound to the index and validated before use.
            let item = rows.remove(offset - 1);
            let successor = if offset == 1 {
                &prior.note
            } else {
                &rows[offset - 2].prior.note
            };
            let change = changes(&item, successor);
            (item, change)
        };
        let note = item.prior.note;
        let artifacts = note
            .evidence
            .iter()
            .map(|source| {
                source
                    .artifact_ref
                    .as_deref()
                    .map(|p| self.check_artifact(&entry.session, p))
            })
            .collect();
        // A concurrent withdrawal or replacement must invalidate the
        // result even if a previous slot is still intact on disk.
        let now = self.read_catalog(&dir)?.ok_or_else(stale_cursor)?;
        if now.catalog.heads.get(&id) != catalog.catalog.heads.get(&id) {
            return Err(stale_cursor());
        }
        let candidate = ProjectMemoryCandidate {
            memory_id: id,
            source_session: entry.session.clone(),
            note,
            publisher_directive_revision: item.prior.publisher_directive_revision,
            superseded_by_revision: Some(item.superseded_by),
            replaces_revision: None,
            history_indexed: Some(matching),
            change_to_successor,
            artifacts,
        };
        Ok(ProjectMemoryCandidates {
            matches: vec![candidate],
            matching,
            offset,
            revision: Some(revision),
        })
    }
}
