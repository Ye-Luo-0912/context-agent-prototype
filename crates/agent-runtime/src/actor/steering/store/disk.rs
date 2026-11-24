//! Copy-on-write receipt pages. Only the synced selector commits a write.
//! The named session and Core already own the workspace for this authority.
use super::{HEAD_FILE, LEGACY_FILE, MAX_PENDING, PAGE_ROWS, Record};
use crate::autonomous_budget_store::Publisher;
use agent_contracts::{
    AgentError, AgentResult, AuthorityJournalId, ContentDigest, USER_INPUT_MAX_BYTES,
};
use agent_platform_protocol::InputDelivery;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File},
    io::{self, Read, Write as _},
    path::{Path, PathBuf},
};

const VERSION: u32 = 2;
const LEGACY_MAX_BYTES: usize = 4 * 1024 * 1024;
const LEGACY_MAX_ROWS: usize = 8192;
const MAX_HEAD_BYTES: usize = 16 * 1024 * 1024;
// JSON may escape an input byte as six ASCII characters.
const MAX_PAGE_BYTES: usize = MAX_PENDING * USER_INPUT_MAX_BYTES * 6 + PAGE_ROWS * 1024 + 4096;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Legacy {
    journal: AuthorityJournalId,
    checksum: ContentDigest,
    records: Vec<Record>,
}

/// Left at the original path so an older binary refuses the session. Only
/// the generation-one selector can finish an interrupted migration.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Upgrade {
    version: u32,
    journal: AuthorityJournalId,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PageRef {
    generation: u64,
    digest: ContentDigest,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Head {
    version: u32,
    journal: AuthorityJournalId,
    generation: u64,
    count: usize,
    legacy_digest: Option<ContentDigest>,
    pages: Vec<PageRef>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SealedHead {
    head: Head,
    digest: ContentDigest,
}

#[derive(Clone)]
pub(in crate::actor::steering) struct Disk {
    dir: PathBuf,
    prefix: String,
    head: Head,
    publish: Publisher,
}

pub(in crate::actor::steering) struct Write {
    disk: Disk,
    pages: BTreeMap<usize, Vec<Record>>,
    count: usize,
}

impl Write {
    pub(super) fn new(disk: Disk, pages: BTreeMap<usize, Vec<Record>>, count: usize) -> Self {
        Self { disk, pages, count }
    }

    pub(in crate::actor::steering) fn commit(self) -> AgentResult<Disk> {
        self.disk.commit(self.pages, self.count)
    }
}

pub(in crate::actor::steering) fn storage(error: impl std::fmt::Display) -> AgentError {
    AgentError::Storage(format!("input receipts: {error}"))
}

fn invalid(detail: &str) -> AgentError {
    AgentError::RecoveryRequired(format!("input receipts: {detail}"))
}

impl Disk {
    pub(super) fn open(
        dir: PathBuf,
        journal: AuthorityJournalId,
        publish: Publisher,
    ) -> AgentResult<(Self, Vec<Record>)> {
        let prefix = format!("input-receipts-v2-{journal}-");
        let legacy = read_optional(&dir.join(LEGACY_FILE), LEGACY_MAX_BYTES)?;
        if let Some(bytes) = read_optional(&dir.join(HEAD_FILE), MAX_HEAD_BYTES)? {
            let sealed: SealedHead = serde_json::from_slice(&bytes).map_err(storage)?;
            let head = sealed.head;
            if head.version != VERSION
                || head.journal != journal
                || head.generation == 0
                || head.count.div_ceil(PAGE_ROWS) != head.pages.len()
                || head
                    .pages
                    .iter()
                    .any(|p| p.generation == 0 || p.generation > head.generation)
                || sealed.digest != digest(&encode(&head)?)
            {
                return Err(invalid(
                    "invalid selector identity, checksum or page coverage",
                ));
            }
            let disk = Self {
                dir,
                prefix,
                head,
                publish,
            };
            let rows = disk.read_pages()?;
            disk.finish_upgrade(legacy.as_deref())?;
            return Ok((disk, rows));
        }

        let rows = match legacy.as_deref() {
            Some(bytes) => load_legacy(bytes, journal)?,
            None => Vec::new(),
        };
        let disk = Self {
            dir,
            prefix,
            publish,
            head: Head {
                version: VERSION,
                journal,
                generation: 0,
                count: 0,
                legacy_digest: legacy.as_deref().map(digest),
                pages: Vec::new(),
            },
        };
        // Before first publication only generation-one candidates can exist.
        // A missing selector after normal writes is a recovery failure.
        for entry in fs::read_dir(&disk.dir).map_err(storage)? {
            let entry = entry.map_err(storage)?;
            if disk
                .page_identity(&entry.file_name())
                .is_some_and(|(_, g)| g != 1 || legacy.is_none())
            {
                return Err(invalid("selector missing with receipt pages present"));
            }
        }
        let pages = rows
            .chunks(PAGE_ROWS)
            .enumerate()
            .map(|(i, p)| (i, p.to_vec()))
            .collect();
        let disk = disk.commit(pages, rows.len())?;
        crate::crash::failpoint("receipt-upgrade-before-marker");
        disk.finish_upgrade(legacy.as_deref())?;
        Ok((disk, rows))
    }

    fn finish_upgrade(&self, legacy: Option<&[u8]>) -> AgentResult<()> {
        if let Some(upgrade) =
            legacy.and_then(|bytes| serde_json::from_slice::<Upgrade>(bytes).ok())
        {
            return if upgrade.version == VERSION && upgrade.journal == self.head.journal {
                Ok(())
            } else {
                Err(invalid(
                    "upgrade marker belongs to a different authority or version",
                ))
            };
        }
        if self.head.generation != 1 || legacy.map(digest) != self.head.legacy_digest {
            return Err(invalid("legacy receipts differ from the migration source"));
        }
        self.publish_file(
            &self.dir.join(LEGACY_FILE),
            &encode(&Upgrade {
                version: VERSION,
                journal: self.head.journal,
            })?,
        )
    }

    fn read_pages(&self) -> AgentResult<Vec<Record>> {
        let pages = self.head.pages.len();
        let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
        let rows = if pages < 8 || workers == 1 {
            self.read_page_range(0..pages)?
        } else {
            std::thread::scope(|scope| {
                let per_worker = pages.div_ceil(workers);
                let readers: Vec<_> = (0..pages)
                    .step_by(per_worker)
                    .map(|start| {
                        let end = (start + per_worker).min(pages);
                        scope.spawn(move || self.read_page_range(start..end))
                    })
                    .collect();
                let mut rows = Vec::new();
                for reader in readers {
                    let mut chunk = reader
                        .join()
                        .map_err(|_| invalid("receipt page reader panicked"))??;
                    rows.append(&mut chunk);
                }
                Ok::<_, AgentError>(rows)
            })?
        };
        validate_rows(&rows)?;
        Ok(rows)
    }

    fn read_page_range(&self, pages: std::ops::Range<usize>) -> AgentResult<Vec<Record>> {
        let mut rows = Vec::new();
        for page in pages {
            let pointer = &self.head.pages[page];
            let bytes = read_optional(&self.page_path(page, pointer.generation), MAX_PAGE_BYTES)?
                .ok_or_else(|| invalid("committed receipt page missing"))?;
            if digest(&bytes) != pointer.digest {
                return Err(invalid("committed receipt page checksum mismatch"));
            }
            let mut contents: Vec<Record> = serde_json::from_slice(&bytes).map_err(storage)?;
            if contents.len() != (self.head.count - page * PAGE_ROWS).min(PAGE_ROWS) {
                return Err(invalid("committed page has wrong receipt count"));
            }
            rows.append(&mut contents);
        }
        Ok(rows)
    }

    fn commit(mut self, pages: BTreeMap<usize, Vec<Record>>, count: usize) -> AgentResult<Self> {
        let old_generation = self.head.generation;
        let generation = old_generation
            .checked_add(1)
            .ok_or_else(|| invalid("generation exhausted"))?;
        let mut obsolete = Vec::new();
        for (page, rows) in pages {
            let bytes = encode(&rows)?;
            if bytes.len() > MAX_PAGE_BYTES {
                return Err(invalid("receipt page exceeds its format bound"));
            }
            self.publish_file(&self.page_path(page, generation), &bytes)?;
            let pointer = PageRef {
                generation,
                digest: digest(&bytes),
            };
            if page == self.head.pages.len() {
                self.head.pages.push(pointer);
            } else {
                let previous = std::mem::replace(&mut self.head.pages[page], pointer);
                obsolete.push(self.page_path(page, previous.generation));
            }
        }
        self.head.generation = generation;
        self.head.count = count;
        let seal = SealedHead {
            digest: digest(&encode(&self.head)?),
            head: self.head.clone(),
        };
        let bytes = encode(&seal)?;
        if bytes.len() > MAX_HEAD_BYTES {
            return Err(invalid("receipt selector exceeds its format bound"));
        }
        if old_generation != 0 {
            crate::crash::failpoint("receipt-before-selector");
        }
        self.publish_file(&self.dir.join(HEAD_FILE), &bytes)?;
        if old_generation != 0 {
            crate::crash::failpoint("receipt-after-selector");
        }
        for path in obsolete {
            reclaim(&path);
        }
        Ok(self)
    }

    fn publish_file(&self, path: &Path, bytes: &[u8]) -> AgentResult<()> {
        let mut temp = tempfile::Builder::new()
            .prefix(&format!("{}stage-", self.prefix))
            .tempfile_in(&self.dir)
            .map_err(storage)?;
        temp.write_all(bytes).map_err(storage)?;
        temp.as_file().sync_all().map_err(storage)?;
        (self.publish)(&temp.into_temp_path(), path)
    }

    fn page_path(&self, page: usize, generation: u64) -> PathBuf {
        self.dir
            .join(format!("{}{page:020}.{generation:020}.page", self.prefix))
    }

    fn page_identity(&self, name: &std::ffi::OsStr) -> Option<(usize, u64)> {
        let key = name
            .to_str()?
            .strip_prefix(&self.prefix)?
            .strip_suffix(".page")?;
        let (page, generation) = key.split_once('.')?;
        let (page, generation) = (page.parse().ok()?, generation.parse().ok()?);
        (self.page_path(page, generation).file_name() == Some(name)).then_some((page, generation))
    }

    pub(in crate::actor::steering) fn reclaim_unselected(&self) {
        // Reading/validating the chosen chain precedes every retirement. Any
        // file carrying a different journal prefix is outside this store.
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) => {
                tracing::warn!(%error, "could not enumerate superseded input receipt files");
                return;
            }
        };
        let stage = format!("{}stage-", self.prefix);
        for entry in entries.filter_map(Result::ok) {
            let name = entry.file_name();
            let obsolete = self.page_identity(&name).is_some_and(|(p, g)| {
                self.head
                    .pages
                    .get(p)
                    .is_none_or(|pointer| pointer.generation != g)
            }) || name.to_str().is_some_and(|n| n.starts_with(&stage));
            if obsolete {
                reclaim(&entry.path());
            }
        }
    }
}

fn reclaim(path: &Path) {
    let result = fs::symlink_metadata(path).and_then(|meta| {
        if ordinary_file(&meta) {
            fs::remove_file(path)
        } else {
            Ok(())
        }
    });
    if let Err(error) = result
        && error.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(%error, path = %path.display(), "could not reclaim superseded receipt file");
    }
}

fn ordinary_file(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    meta.is_file()
}

fn read_optional(path: &Path, max: usize) -> AgentResult<Option<Vec<u8>>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(storage(error)),
    };
    if !ordinary_file(&meta) || meta.len() > max as u64 {
        return Err(invalid("invalid receipt file type or size"));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    File::open(path)
        .map_err(storage)?
        .take(max as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(storage)?;
    if bytes.len() > max {
        return Err(invalid("receipt file exceeds its read bound"));
    }
    Ok(Some(bytes))
}

fn encode(value: &impl Serialize) -> AgentResult<Vec<u8>> {
    serde_json::to_vec(value).map_err(storage)
}

fn digest(bytes: &[u8]) -> ContentDigest {
    ContentDigest::sha256_bytes(bytes)
}

fn validate_rows(rows: &[Record]) -> AgentResult<()> {
    let mut ids = HashSet::new();
    let mut pauses = HashSet::new();
    let mut pending = 0;
    for (index, row) in rows.iter().enumerate() {
        row.validate()?;
        pending += usize::from(row.state == InputDelivery::Queued);
        if row.slot() != Some(index)
            || !ids.insert(row.id)
            || (row.state == InputDelivery::Paused && !pauses.insert(row.task))
            || pending > MAX_PENDING
        {
            return Err(invalid(
                "inconsistent sequence, target pause or input identity",
            ));
        }
    }
    Ok(())
}

pub(super) fn load_legacy(bytes: &[u8], journal: AuthorityJournalId) -> AgentResult<Vec<Record>> {
    let seal: Legacy = serde_json::from_slice(bytes)
        .map_err(|_| invalid("legacy receipt store missing its v2 selector or seal"))?;
    if seal.journal != journal
        || seal.records.len() > LEGACY_MAX_ROWS
        || seal.checksum != digest(&encode(&(journal, &seal.records))?)
    {
        return Err(invalid(
            "legacy receipt store identity or checksum mismatch",
        ));
    }
    validate_rows(&seal.records)?;
    Ok(seal.records)
}
