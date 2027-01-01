//! Shared advisory storage for named sessions rooted in one project.
//! The pinned project directory owns the catalog and confines evidence reads.
use std::{
    collections::{BTreeMap, HashMap},
    ffi::OsStr,
    io::{self, Read},
    sync::{Arc, Mutex, OnceLock},
};

use agent_contracts::{
    AgentError, AgentResult, ArtifactLocator, ContentDigest, MAX_TASK_NOTE_BYTES,
    ProjectArtifactStatus, ProjectMemoryQuery, TaskNote, validate_note_id,
};
use serde::{Deserialize, Serialize};

use super::{
    ConfinedDir, MAX_MUTATION_BYTES, Workspace, bounded_open_file_revision,
    open_or_create_child_dir,
};

mod archive;
mod mutation;
mod ranking;

const LEGACY_VERSION: u8 = 1;
const EVICTING_VERSION: u8 = 2;
const VERSION: u8 = 3;
const HISTORY_VERSION: u8 = 4;
const REVISION_VERSION: u8 = 5;
const ARCHIVE_VERSION: u8 = 6;
const DIR: &str = ".project-memory-v1";
const CATALOG: &str = "catalog.json";
const LOCK: &str = "writer.lock";
const STAGE: &str = "catalog.stage";
const LEGACY_MAX_ENTRIES: usize = 128;
const MAX_CATALOG_BYTES: u64 = 4 * 1024 * 1024;
const MAX_REVISION_HEADS: usize = 8192;
const CURSOR_PREFIX: &str = "memory-page/v2:";

#[derive(Debug)]
pub(super) struct ProjectMemoryScope {
    project: ContentDigest,
    directory: ConfinedDir,
    session: String,
    cached: Mutex<Option<Arc<CatalogSnapshot>>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Publication {
    session: String,
    note: TaskNote,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    publisher_directive_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous: Option<Box<PreviousPublication>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    archive: Option<archive::Reference>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revision_receipt: Option<Box<mutation::PublicationReceipt>>,
}

// Deliberately non-recursive. The previous published note can differ from
// the immediately preceding local draft. It is not in the active index.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PreviousPublication {
    note: TaskNote,
    publisher_directive_revision: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Catalog {
    version: u8,
    project: ContentDigest,
    digest: ContentDigest,
    entries: Vec<Publication>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    heads: BTreeMap<ContentDigest, RevisionHead>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_write: Option<mutation::PublicationReceipt>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RevisionHead {
    revision: u64,
    note_digest: ContentDigest,
    withdrawn: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replaces_revision: Option<u64>,
}

#[derive(Debug)]
struct CatalogSnapshot {
    bytes: Box<[u8]>,
    entries_digest: ContentDigest,
    catalog: Catalog,
    positions: HashMap<ContentDigest, usize>,
    ranking: Arc<OnceLock<ranking::MemoryIndex>>,
}

impl CatalogSnapshot {
    fn index(&self) -> &ranking::MemoryIndex {
        self.ranking
            .get_or_init(|| ranking::MemoryIndex::build(&self.catalog.entries))
    }
}

#[derive(Default)]
pub struct ProjectMemoryCandidates {
    pub matches: Vec<ProjectMemoryCandidate>,
    pub matching: usize,
    offset: usize,
    revision: Option<ContentDigest>,
}

impl ProjectMemoryCandidates {
    /// Advance past the rows that actually fit in the tool response, not
    /// past every candidate read from storage.
    pub fn next_cursor_after(&self, shown: usize) -> Option<String> {
        let end = self.offset.checked_add(shown)?;
        let revision = self.revision?;
        (shown > 0 && end < self.matching).then(|| format!("{CURSOR_PREFIX}{revision}:{end}"))
    }
}

pub struct ProjectMemoryCandidate {
    pub memory_id: ContentDigest,
    pub source_session: String,
    pub note: TaskNote,
    pub publisher_directive_revision: Option<u64>,
    pub replaces_revision: Option<u64>,
    pub superseded_by_revision: Option<u64>,
    pub history_indexed: Option<usize>,
    pub change_to_successor: Option<agent_contracts::PublicationChange>,
    pub artifacts: Vec<Option<ProjectArtifactStatus>>,
}

/// Index information only. The search tool checks applicability and sources.
#[derive(Serialize)]
pub struct ProjectMemoryDiscovery {
    pub memory_id: ContentDigest,
    pub note_id: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub matching_observation_terms: Vec<String>,
}

/// Shape of a published index match, before source checks. No filenames
/// or note content. Keep the original discovery contract independent.
pub struct ProjectMemoryMatch {
    pub record: ProjectMemoryDiscovery,
    pub related_count: usize,
    pub guide_files: Option<usize>,
    /// Historical identity only. No claim that the original files are current.
    pub guide_revision: Option<(u64, ContentDigest)>,
}

/// Distinguish a missing catalog from a completed search of a catalog.
/// Consumers that need only a lead keep their existing optional result.
pub enum ProjectMemoryProbe {
    NoCatalog,
    NoMatch,
    Match(ProjectMemoryMatch),
}
impl ProjectMemoryProbe {
    fn into_match(self) -> Option<ProjectMemoryMatch> {
        match self {
            Self::Match(v) => Some(v),
            _ => None,
        }
    }
}
pub fn valid_project_session_name(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        && !matches!(value, "con" | "prn" | "aux" | "nul")
        && !(value.len() == 4
            && matches!(&value[..3], "com" | "lpt")
            && value.as_bytes()[3].is_ascii_digit())
}

impl Workspace {
    /// Opt into retaining one predecessor on same-identity replacement.
    pub fn with_project_revision_history(mut self, enabled: bool) -> Self {
        self.retain_project_predecessor = enabled;
        self
    }

    pub fn retains_project_predecessor(&self) -> bool {
        self.retain_project_predecessor
    }

    /// Opt into indexed history of already published versions. Only
    /// accessible through a named workspace with predecessor retention.
    pub fn with_project_archive(mut self, enabled: bool) -> Self {
        self.project_archive = enabled;
        self
    }

    pub fn supports_project_archive(&self) -> bool {
        self.project_archive && self.retains_project_predecessor() && self.has_project_memory()
    }

    pub fn with_project_revision(mut self, enabled: bool) -> Self {
        self.revise_project_note = enabled;
        self
    }

    pub fn supports_project_revision(&self) -> bool {
        self.revise_project_note && self.retain_project_predecessor && self.has_project_memory()
    }

    /// Host-only association after opening a named shared workspace.
    pub fn with_named_project_memory(mut self, session: &str) -> AgentResult<Self> {
        let root = std::fs::canonicalize(self.root())
            .map_err(|error| storage("identify project", error))?;
        let project = ContentDigest::sha256_bytes(root.as_os_str().as_encoded_bytes());
        let key = project.to_string();
        let parent = self
            .state_dir()
            .parent()
            .filter(|parent| parent.file_name() == Some(OsStr::new(&key)));
        let parent = parent
            .filter(|_| {
                self.task_binding().is_none()
                    && valid_project_session_name(session)
                    && self.state_dir().file_name() == Some(OsStr::new(session))
            })
            .ok_or_else(|| {
                AgentError::InvalidRequest("invalid named project memory binding".into())
            })?;
        let directory =
            ConfinedDir::open_root(parent).map_err(|error| storage("open project", error))?;
        if !directory
            .named_entry_matches_dir(OsStr::new(session), &self.state_handle)
            .map_err(|error| storage("verify project session binding", error))?
        {
            return Err(AgentError::InvalidRequest(
                "project memory session directory changed".into(),
            ));
        }
        self.project_memory = Some(Arc::new(ProjectMemoryScope {
            project,
            directory,
            session: session.into(),
            cached: Mutex::default(),
        }));
        Ok(self)
    }

    pub fn has_project_memory(&self) -> bool {
        self.project_memory.is_some()
    }

    /// Check a previously observed record's scope without reading the catalog.
    pub fn owns_project_note(
        &self,
        task: agent_contracts::TaskId,
        note: &str,
        id: ContentDigest,
    ) -> bool {
        self.project_memory
            .as_ref()
            .is_some_and(|scope| scope.note_id(&scope.session, task, note) == id)
    }

    pub fn project_memory_project(&self) -> Option<ContentDigest> {
        self.project_memory.as_ref().map(|scope| scope.project)
    }

    /// A navigation hint for a task's own current publication. Never infer
    /// a publication just because its stable ID can be computed. A draft,
    /// withdrawn head, evicted body or another session's note is not a match.
    pub async fn discover_own_publication(
        &self,
        note: TaskNote,
    ) -> AgentResult<Option<ContentDigest>> {
        let scope = self.project_memory_scope()?;
        tokio::task::spawn_blocking(move || {
            let Some(snapshot) = scope.search_catalog()? else {
                return Ok(None);
            };
            let id = scope.note_id(&scope.session, note.task_id, &note.id);
            Ok(snapshot
                .positions
                .get(&id)
                .and_then(|&index| snapshot.catalog.entries.get(index))
                .filter(|entry| entry.session == scope.session && entry.note == note)
                .map(|_| id))
        })
        .await
        .map_err(|error| storage("publication discovery worker", error))?
    }

    pub async fn search_project_notes(
        &self,
        query: String,
        limit: usize,
    ) -> AgentResult<ProjectMemoryCandidates> {
        self.search_project_notes_page(ProjectMemoryQuery {
            query,
            limit,
            cursor: None,
            view: Default::default(),
        })
        .await
    }

    pub async fn search_project_notes_page(
        &self,
        query: ProjectMemoryQuery,
    ) -> AgentResult<ProjectMemoryCandidates> {
        query.validate().map_err(AgentError::InvalidRequest)?;
        let scope = self.project_memory_scope()?;
        let archive = self.supports_project_archive();
        if query.view == agent_contracts::ProjectMemoryView::History && !archive {
            return Err(AgentError::InvalidRequest(
                "Project history is disabled".into(),
            ));
        }
        tokio::task::spawn_blocking(move || scope.search(query, archive))
            .await
            .map_err(|error| storage("search worker", error))?
    }

    /// Cheap discovery hint based on the published index. Search still has
    /// to validate each source and its applicability to the active task.
    pub async fn has_related_project_notes(&self, directive: String) -> AgentResult<bool> {
        Ok(self.discover_project_note(vec![directive]).await?.is_some())
    }

    /// Reuse one catalog snapshot and compare observations independently.
    /// A term in one observation cannot complete a match in another.
    pub async fn discover_project_note(
        &self,
        observations: Vec<String>,
    ) -> AgentResult<Option<ProjectMemoryDiscovery>> {
        Ok(self
            .discover_project_match(observations)
            .await?
            .map(|v| v.record))
    }

    pub async fn discover_project_match(
        &self,
        observations: Vec<String>,
    ) -> AgentResult<Option<ProjectMemoryMatch>> {
        self.discover_match(observations, false)
            .await
            .map(ProjectMemoryProbe::into_match)
    }

    /// A deliberate, user-named investigation may discover a single
    /// published guide without a second shared keyword. No note text,
    /// location, freshness or authority is granted by this hint.
    pub async fn discover_project_directive(
        &self,
        directive: String,
    ) -> AgentResult<Option<ProjectMemoryMatch>> {
        self.probe_project_directive(directive)
            .await
            .map(ProjectMemoryProbe::into_match)
    }

    pub async fn probe_project_directive(
        &self,
        directive: String,
    ) -> AgentResult<ProjectMemoryProbe> {
        self.discover_match(vec![directive], true).await
    }

    async fn discover_match(
        &self,
        observations: Vec<String>,
        named_guide: bool,
    ) -> AgentResult<ProjectMemoryProbe> {
        let scope = self.project_memory_scope()?;
        tokio::task::spawn_blocking(move || {
            let Some(catalog) = scope.search_catalog()? else {
                return Ok(ProjectMemoryProbe::NoCatalog);
            };
            let related = observations
                .iter()
                .find_map(|text| catalog.index().related(&text.to_lowercase()));
            let fallback = named_guide && related.is_none();
            let entry = related
                .or_else(|| {
                    if !fallback {
                        return None;
                    }
                    catalog
                        .index()
                        .unique_guide_name(observations.first()?, &catalog.catalog.entries)
                })
                .and_then(|(index, terms, count)| {
                    catalog
                        .catalog
                        .entries
                        .get(index)
                        .map(|entry| (entry, terms, count))
                });
            Ok(entry
                .map(|(entry, matching_observation_terms, related_count)| {
                    let note = &entry.note;
                    let guide = note.basis.as_ref().and_then(|basis| {
                        let plan = basis.plan.as_deref()?;
                        let agent_contracts::TaskNotePlan::Guide { ranges } = plan else {
                            return None;
                        };
                        (plan.kind_and_scope() == (note.kind, basis.scope)
                            && plan.validate().is_ok()
                            && note.evidence.len() == ranges.len())
                        .then_some((plan, ranges))
                    });
                    ProjectMemoryMatch {
                        record: ProjectMemoryDiscovery {
                            memory_id: scope.entry_id(entry),
                            note_id: note.id.clone(),
                            matching_observation_terms,
                        },
                        related_count,
                        guide_files: guide.map(|(_, ranges)| ranges.len()),
                        guide_revision: guide.and_then(|(plan, ranges)| {
                            if ranges.iter().zip(&note.evidence).any(|(range, e)| {
                                !e.ok
                                    || e.tool != "fs.read"
                                    || !e
                                        .observed_body
                                        .as_ref()
                                        .is_some_and(|w| range.within_original(w))
                            }) {
                                return None;
                            }
                            let windows = note
                                .evidence
                                .iter()
                                .filter_map(|e| e.observed_body.as_ref());
                            Some((
                                note.revision,
                                plan.source_binding(note.task_id, &note.id, windows),
                            ))
                        }),
                    }
                })
                .filter(|matched| {
                    !fallback
                        || matched.guide_revision.is_some()
                            && matched.guide_files.is_some_and(|n| n >= 2)
                })
                .map_or(ProjectMemoryProbe::NoMatch, ProjectMemoryProbe::Match))
        })
        .await
        .map_err(|error| storage("discovery worker", error))?
    }

    fn project_memory_scope(&self) -> AgentResult<Arc<ProjectMemoryScope>> {
        self.project_memory.clone().ok_or_else(|| {
            AgentError::InvalidRequest("project memory requires a named shared workspace".into())
        })
    }
}

impl ProjectMemoryScope {
    fn search_catalog(&self) -> AgentResult<Option<Arc<CatalogSnapshot>>> {
        match self.directory.open_child_dir(OsStr::new(DIR)) {
            Ok(dir) => self.read_catalog(&dir),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(storage("open catalog directory", error)),
        }
    }

    fn search(
        &self,
        request: ProjectMemoryQuery,
        archive: bool,
    ) -> AgentResult<ProjectMemoryCandidates> {
        if request.view == agent_contracts::ProjectMemoryView::History {
            return self.history(&request);
        }
        let Some(catalog) = self.search_catalog()? else {
            return if request.cursor.is_none() {
                Ok(ProjectMemoryCandidates::default())
            } else {
                Err(stale_cursor())
            };
        };
        let query = request.query.trim().to_lowercase();
        // Continuation binds both the checked catalog contents and the query.
        // Similar-looking results in a different project cannot reuse it.
        let revision = ContentDigest::sha256_bytes(
            format!(
                "{CURSOR_PREFIX}{}\n{}\n{query}",
                self.project, catalog.entries_digest
            )
            .as_bytes(),
        );
        let offset = match request.cursor.as_deref() {
            Some(cursor) => page_offset(cursor, revision)?,
            None => 0,
        };
        // The full digest is the public record identity. Search prose only
        // for text queries so a later note mentioning an ID cannot replace it.
        let requested_id = query.parse::<ContentDigest>().ok();
        let matches = if let Some(id) = requested_id {
            catalog
                .positions
                .get(&id)
                .copied()
                .into_iter()
                .collect::<Arc<[usize]>>()
        } else {
            catalog.index().search(&query)
        };
        let previous = request.view == agent_contracts::ProjectMemoryView::Previous;
        if previous
            && let Some(&index) = matches.first()
            && catalog.catalog.entries[index].previous.is_none()
        {
            return Err(AgentError::InvalidRequest(
                "No previous published revision retained for this record.".into(),
            ));
        }
        let matching = matches.len();
        if offset > 0 && offset >= matching {
            return Err(invalid_cursor());
        }
        let mut checked = HashMap::new();
        let matches = matches
            .iter()
            .copied()
            .skip(offset)
            .take(request.limit)
            .map(|index| {
                let entry = &catalog.catalog.entries[index];
                let memory_id = self.entry_id(entry);
                let prior = entry.previous.as_deref().filter(|_| previous);
                let (note, publisher) = prior
                    .map_or((&entry.note, entry.publisher_directive_revision), |p| {
                        (&p.note, p.publisher_directive_revision)
                    });
                let artifacts = note
                    .evidence
                    .iter()
                    .map(|source| {
                        source.artifact_ref.as_deref().map(|reference| {
                            *checked
                                .entry((entry.session.clone(), reference.to_owned()))
                                .or_insert_with(|| self.check_artifact(&entry.session, reference))
                        })
                    })
                    .collect();
                ProjectMemoryCandidate {
                    memory_id,
                    source_session: entry.session.clone(),
                    note: note.clone(),
                    publisher_directive_revision: publisher,
                    superseded_by_revision: prior.map(|_| entry.note.revision),
                    change_to_successor: None,
                    history_indexed: archive.then(|| entry.history_count()).filter(|&v| v != 0),
                    replaces_revision: catalog
                        .catalog
                        .heads
                        .get(&memory_id)
                        .and_then(|head| head.replaces_revision)
                        .filter(|_| !previous),
                    artifacts,
                }
            })
            .collect();
        Ok(ProjectMemoryCandidates {
            matches,
            matching,
            offset,
            revision: Some(revision),
        })
    }

    fn entry_id(&self, entry: &Publication) -> ContentDigest {
        self.note_id(&entry.session, entry.note.task_id, &entry.note.id)
    }

    fn note_id(
        &self,
        session: &str,
        task: agent_contracts::TaskId,
        note_id: &str,
    ) -> ContentDigest {
        ContentDigest::sha256_bytes(
            format!("{}\n{}\n{}\n{}", self.project, session, task, note_id).as_bytes(),
        )
    }

    fn read_catalog(&self, dir: &ConfinedDir) -> AgentResult<Option<Arc<CatalogSnapshot>>> {
        let mut file = match dir.open_existing(OsStr::new(CATALOG)) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(storage("open catalog", error)),
        };
        let cached = self
            .cached
            .lock()
            .expect("project catalog cache")
            .as_ref()
            .cloned();
        let len = file
            .metadata()
            .map_err(|error| storage("stat catalog", error))?
            .len();
        if len > MAX_CATALOG_BYTES {
            return Err(AgentError::Storage(
                "project memory catalog exceeds its byte limit".into(),
            ));
        }
        let mut bytes = Vec::with_capacity(len as usize);
        (&mut file)
            .take(MAX_CATALOG_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| storage("read catalog", error))?;
        if bytes.len() as u64 > MAX_CATALOG_BYTES {
            return Err(AgentError::Storage(
                "project memory catalog exceeds its byte limit".into(),
            ));
        }
        // Timestamp resolution can give an in-place rewrite the same stat
        // identity. Compare the bounded bytes and reuse the parsed ranking.
        if let Some(cached) = cached.as_ref().filter(|cached| *cached.bytes == bytes[..]) {
            return Ok(Some(cached.clone()));
        }
        let catalog: Catalog =
            serde_json::from_slice(&bytes).map_err(|error| storage("decode catalog", error))?;
        let entries_digest = ContentDigest::sha256_bytes(&encode(&catalog.entries)?);
        let digest = match catalog.version {
            LEGACY_VERSION if catalog.heads.is_empty() && catalog.last_write.is_none() => {
                entries_digest
            }
            EVICTING_VERSION | VERSION | HISTORY_VERSION | REVISION_VERSION | ARCHIVE_VERSION => {
                catalog.payload_digest()?
            }
            _ => return Err(storage("verify catalog", "unsupported version")),
        };
        let entry_limit = if matches!(
            catalog.version,
            VERSION | HISTORY_VERSION | REVISION_VERSION | ARCHIVE_VERSION
        ) {
            MAX_REVISION_HEADS
        } else {
            LEGACY_MAX_ENTRIES
        };
        if catalog.project != self.project
            || catalog.entries.len() > entry_limit
            || catalog.heads.len() > MAX_REVISION_HEADS
            || catalog.digest != digest
        {
            return Err(AgentError::Storage(
                "project memory catalog identity or integrity check failed".into(),
            ));
        }
        let mut positions = HashMap::with_capacity(catalog.entries.len());
        for (index, entry) in catalog.entries.iter().enumerate() {
            if !valid_project_session_name(&entry.session)
                || (entry.previous.is_some() && catalog.version < HISTORY_VERSION)
                || (entry.revision_receipt.is_some() && catalog.version < REVISION_VERSION)
                || entry.archive.is_some_and(|a| {
                    catalog.version != ARCHIVE_VERSION || !a.valid() || entry.previous.is_none()
                })
                || positions.insert(self.entry_id(entry), index).is_some()
            {
                return Err(storage(
                    "verify catalog",
                    "duplicate or invalid publication identity",
                ));
            }
        }
        if catalog.version != LEGACY_VERSION {
            self.verify_heads(&catalog)?;
        }
        let snapshot = Arc::new(CatalogSnapshot {
            bytes: bytes.into_boxed_slice(),
            entries_digest,
            catalog,
            positions,
            ranking: cached
                .filter(|cache| cache.entries_digest == entries_digest)
                .map(|cache| cache.ranking.clone())
                .unwrap_or_default(),
        });
        *self.cached.lock().expect("project catalog cache") = Some(snapshot.clone());
        Ok(Some(snapshot))
    }

    fn check_artifact(&self, session: &str, reference: &str) -> ProjectArtifactStatus {
        let Ok(locator) = ArtifactLocator::parse_sealed(reference) else {
            return ProjectArtifactStatus::Invalid;
        };
        let expected = locator.digest().expect("sealed locator");
        let result = (|| {
            let dir = self
                .directory
                .open_child_dir(OsStr::new(session))?
                .open_child_dir(OsStr::new("artifacts"))?
                .open_child_dir(OsStr::new(&locator.run_id().to_string()))?
                .open_child_dir(OsStr::new(locator.owner()))?;
            let mut file = dir.open_existing(OsStr::new(&expected.to_string()))?;
            bounded_open_file_revision(&mut file, MAX_MUTATION_BYTES)
        })();
        match result {
            Ok((_, actual)) if actual == expected => ProjectArtifactStatus::Verified,
            Ok(_) => ProjectArtifactStatus::Invalid,
            Err(error) if error.kind() == io::ErrorKind::NotFound => ProjectArtifactStatus::Missing,
            Err(_) => ProjectArtifactStatus::Unavailable,
        }
    }
}

fn page_offset(cursor: &str, revision: ContentDigest) -> AgentResult<usize> {
    if cursor.starts_with("memory-page/v1:") {
        return Err(stale_cursor());
    }
    let (snapshot, offset) = cursor
        .strip_prefix(CURSOR_PREFIX)
        .and_then(|token| token.split_once(':'))
        .ok_or_else(invalid_cursor)?;
    let snapshot = snapshot
        .parse::<ContentDigest>()
        .map_err(|_| invalid_cursor())?;
    let index = offset.parse::<usize>().map_err(|_| invalid_cursor())?;
    if !(1..MAX_REVISION_HEADS).contains(&index) || offset != index.to_string() {
        return Err(invalid_cursor());
    }
    if snapshot != revision {
        return Err(stale_cursor());
    }
    Ok(index)
}

fn invalid_cursor() -> AgentError {
    AgentError::InvalidRequest("invalid project memory cursor".into())
}

fn stale_cursor() -> AgentError {
    AgentError::InvalidRequest(
        "project memory cursor no longer matches the catalog and query; restart without cursor"
            .into(),
    )
}

fn encode<T: Serialize>(value: &T) -> AgentResult<Vec<u8>> {
    serde_json::to_vec(value).map_err(|error| storage("encode catalog", error))
}

fn storage(action: &str, error: impl std::fmt::Display) -> AgentError {
    AgentError::Storage(format!("project memory {action}: {error}"))
}

#[cfg(test)]
mod tests;
