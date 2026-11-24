use std::fs::{self, File};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use agent_contracts::{AgentError, AgentResult, ContentDigest, StandingGrant};
use serde::{Deserialize, Serialize};

const MAX_RECEIPT_BYTES: usize = 1024;

type Publisher = fn(&Path, &Path) -> AgentResult<()>;

/// The composition root holds the exclusive session owner lock for the
/// lifetime of this store. The Core grant-book lock serializes local debits.
pub(super) struct GrantUseStore {
    directory: PathBuf,
    publisher: Publisher,
    require_existing: bool,
}

pub(super) struct GrantReceipt {
    path: PathBuf,
    binding: ContentDigest,
    publisher: Publisher,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Count {
    binding: ContentDigest,
    used: u32,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct StoredCount {
    count: Count,
    digest: ContentDigest,
}

impl GrantUseStore {
    pub(super) fn new(directory: PathBuf, require_existing: bool, publisher: Publisher) -> Self {
        Self {
            directory,
            publisher,
            require_existing,
        }
    }

    pub(super) fn install(
        &self,
        grant: &StandingGrant,
        max: u32,
    ) -> AgentResult<Option<(GrantReceipt, u32)>> {
        let id = ContentDigest::sha256_bytes(grant.id.as_bytes());
        let receipt = GrantReceipt {
            path: self.directory.join(format!("standing-grant-{id}.json")),
            binding: ContentDigest::sha256_bytes(
                &serde_json::to_vec(grant).map_err(storage_error)?,
            ),
            publisher: self.publisher,
        };
        let used = match read(&receipt.path)? {
            Some(count) if count.binding == receipt.binding && count.used <= max => count.used,
            Some(_) => return Ok(None),
            None if self.require_existing => return Ok(None),
            None => {
                receipt.persist(0)?;
                0
            }
        };
        Ok(Some((receipt, used)))
    }
}

impl GrantReceipt {
    pub(super) fn persist(&self, used: u32) -> AgentResult<()> {
        let count = Count {
            binding: self.binding,
            used,
        };
        let digest =
            ContentDigest::sha256_bytes(&serde_json::to_vec(&count).map_err(storage_error)?);
        let parent = self.path.parent().expect("grant receipt has a parent");
        let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(storage_error)?;
        serde_json::to_writer(&mut temp, &StoredCount { count, digest }).map_err(storage_error)?;
        temp.flush().map_err(storage_error)?;
        temp.as_file().sync_all().map_err(storage_error)?;
        (self.publisher)(&temp.into_temp_path(), &self.path)
    }
}

fn read(path: &Path) -> AgentResult<Option<Count>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(storage_error(error)),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(storage_error("unexpected reparse point"));
        }
    }
    if !metadata.is_file() || metadata.len() > MAX_RECEIPT_BYTES as u64 {
        return Err(storage_error("invalid receipt file"));
    }
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(storage_error)?
        .take(MAX_RECEIPT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(storage_error)?;
    if bytes.len() > MAX_RECEIPT_BYTES {
        return Err(storage_error("invalid receipt size"));
    }
    let record: StoredCount = serde_json::from_slice(&bytes).map_err(storage_error)?;
    let payload = serde_json::to_vec(&record.count).map_err(storage_error)?;
    if ContentDigest::sha256_bytes(&payload) != record.digest {
        return Err(storage_error("receipt checksum mismatch"));
    }
    Ok(Some(record.count))
}

fn storage_error(error: impl std::fmt::Display) -> AgentError {
    AgentError::Storage(format!("standing grant use receipt: {error}"))
}
