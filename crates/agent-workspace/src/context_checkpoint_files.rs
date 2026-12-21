//! Confined, immutable bodies referenced by context-engine checkpoints.

use std::{
    collections::BTreeSet,
    ffi::OsStr,
    fs::File,
    io::{BufReader, BufWriter, ErrorKind, Read, Seek, Write},
    path::PathBuf,
    sync::{Arc, OnceLock},
};

use agent_contracts::{AgentError, AgentResult, ContentDigest, ContextCheckpointBlobStore};

use crate::ConfinedDir;

/// Owns only the context checkpoint body directory inside the trusted state root.
/// Checkpoint retention and removal of these bodies are separate operations.
pub struct ContextCheckpointFiles {
    state_root: ConfinedDir,
    published_directory: OnceLock<Arc<ConfinedDir>>,
    _lease: File,
}

const BODY_DIR: &str = "context-checkpoint-bodies";
const LEASE_NAME: &str = "context-checkpoint-bodies.lock";
const GC_BATCH_SIZE: usize = 2_048;

/// Exclusive offline ownership for a retained-checkpoint scan and sweep.
pub struct ContextCheckpointBodyGc {
    state: ConfinedDir,
    _lease: crate::ExclusiveFileLock,
}

#[derive(Debug, Default, serde::Serialize)]
pub struct ContextCheckpointBodyGcReport {
    pub protected: usize,
    pub deleted: usize,
    pub deleted_bytes: u64,
}

impl ContextCheckpointBodyGc {
    pub fn acquire(state_dir: &std::path::Path) -> AgentResult<Self> {
        let state = ConfinedDir::open_root(state_dir).map_err(storage_error)?;
        let lease = state
            .lock_state_file(OsStr::new(LEASE_NAME))
            .map_err(storage_error)?;
        Ok(Self {
            state,
            _lease: lease,
        })
    }

    /// The caller supplies a complete manifest inventory gathered under this
    /// same lease. Only digest-named regular files are owned by this store.
    pub fn reclaim(
        self,
        protected: &BTreeSet<ContentDigest>,
    ) -> AgentResult<ContextCheckpointBodyGcReport> {
        let mut report = ContextCheckpointBodyGcReport {
            protected: protected.len(),
            ..Default::default()
        };
        let directory = match self.state.child_directory(OsStr::new(BODY_DIR)) {
            Ok(directory) => directory,
            Err(error) if error.kind() == ErrorKind::NotFound && protected.is_empty() => {
                return Ok(report);
            }
            Err(error) => return Err(storage_error(error)),
        };
        // Never start unlinking while any retained body is missing or corrupt.
        for digest in protected {
            let mut file = directory
                .child_file(OsStr::new(&digest.to_string()))
                .map_err(storage_error)?;
            let (_, actual) =
                super::bounded_open_file_revision(&mut file, super::MAX_MUTATION_BYTES)
                    .map_err(storage_error)?;
            if actual != *digest {
                return Err(AgentError::Storage(
                    "retained context checkpoint body digest mismatch".into(),
                ));
            }
        }
        // Spool fixed-width digests to an anonymous temporary file. Finish
        // validating the whole inventory before any unlink, without retaining
        // an unbounded list or deleting while iterating the live directory.
        let mut inventory = BufWriter::new(tempfile::tempfile().map_err(storage_error)?);
        let mut remaining = 0;
        for entry in std::fs::read_dir(directory.display()).map_err(storage_error)? {
            let name = entry.map_err(storage_error)?.file_name();
            let Some(digest) = name
                .to_str()
                .and_then(|name| name.parse::<ContentDigest>().ok())
            else {
                continue;
            };
            if name != OsStr::new(&digest.to_string()) || protected.contains(&digest) {
                continue;
            }
            directory.child_file(&name).map_err(storage_error)?;
            inventory
                .write_all(digest.as_bytes())
                .map_err(storage_error)?;
            remaining += 1;
        }
        let mut inventory = inventory
            .into_inner()
            .map_err(|error| storage_error(error.into_error()))?;
        inventory.rewind().map_err(storage_error)?;
        let mut inventory = BufReader::new(inventory);
        loop {
            if !self
                .state
                .still_child_directory(OsStr::new(BODY_DIR), &directory)
                .map_err(storage_error)?
            {
                return Err(AgentError::Storage(
                    "context checkpoint body directory changed during reclamation".into(),
                ));
            }
            if remaining == 0 {
                break;
            }
            let batch = remaining.min(GC_BATCH_SIZE);
            for _ in 0..batch {
                let mut digest = [0; 32];
                inventory.read_exact(&mut digest).map_err(storage_error)?;
                let digest = ContentDigest::from_bytes(digest).to_string();
                let name = OsStr::new(&digest);
                let file = directory
                    .open_staged_for_cleanup(name)
                    .map_err(storage_error)?;
                let bytes = file.metadata().map_err(storage_error)?.len();
                directory
                    .remove_open_file(&file, name)
                    .map_err(storage_error)?;
                report.deleted += 1;
                report.deleted_bytes = report.deleted_bytes.saturating_add(bytes);
            }
            // The next process rebuilds the root set and visits only entries
            // still present. No old deletion plan survives a restart.
            directory.sync_all().map_err(storage_error)?;
            remaining -= batch;
        }
        Ok(report)
    }
}

impl ContextCheckpointFiles {
    pub fn open(state_root: PathBuf) -> AgentResult<Self> {
        let state = ConfinedDir::open_root(&state_root).map_err(storage_error)?;
        let lease = state
            .open_or_create_regular_file(OsStr::new(LEASE_NAME))
            .map_err(storage_error)?;
        lease
            .try_lock_shared()
            .map_err(|error| storage_error(error.into()))?;
        Ok(Self {
            state_root: state,
            published_directory: OnceLock::new(),
            _lease: lease,
        })
    }

    fn directory(&self, for_write: bool) -> AgentResult<Arc<ConfinedDir>> {
        if let Some(directory) = self.published_directory.get() {
            return Ok(Arc::clone(directory));
        }
        let root = &self.state_root;
        let name = OsStr::new(BODY_DIR);
        if !for_write {
            return root
                .child_directory(name)
                .map(Arc::new)
                .map_err(storage_error);
        }
        let directory = Arc::new(root.state_directory(name).map_err(storage_error)?);
        // Persist the directory entry before a manifest can refer to any
        // published body. A reader never creates the directory.
        root.sync_all().map_err(storage_error)?;
        Ok(Arc::clone(
            self.published_directory.get_or_init(|| directory),
        ))
    }
}

impl ContextCheckpointBlobStore for ContextCheckpointFiles {
    fn put(&self, digest: ContentDigest, body: &[u8]) -> AgentResult<()> {
        if body.len() > super::MAX_MUTATION_BYTES || ContentDigest::sha256_bytes(body) != digest {
            return Err(AgentError::Storage(
                "invalid context checkpoint body".into(),
            ));
        }
        let directory = self.directory(true)?;
        let filename = digest.to_string();
        let name = OsStr::new(&filename);
        match directory.child_file(name) {
            Ok(file) => {
                let current = read_exact_body(file, body.len())?;
                if current != body {
                    return Err(AgentError::Storage(
                        "context checkpoint body differs from its immutable name".into(),
                    ));
                }
                // Another writer may have published the same durable file
                // without yet syncing its directory entry.
                directory.sync_all().map_err(storage_error)
            }
            Err(error) if error.kind() == ErrorKind::NotFound => directory
                .write_state_file(name, body, true)
                .map_err(storage_error),
            Err(error) => Err(storage_error(error)),
        }
    }

    fn get(&self, digest: ContentDigest, size: usize) -> AgentResult<Vec<u8>> {
        if size > super::MAX_MUTATION_BYTES {
            return Err(AgentError::Storage(
                "oversized context checkpoint body".into(),
            ));
        }
        let name = digest.to_string();
        let file = self
            .directory(false)?
            .child_file(OsStr::new(&name))
            .map_err(storage_error)?;
        read_exact_body(file, size)
    }
}

fn read_exact_body(file: std::fs::File, size: usize) -> AgentResult<Vec<u8>> {
    if file.metadata().map_err(storage_error)?.len() != size as u64 {
        return Err(AgentError::Storage(
            "context checkpoint body size does not match its receipt".into(),
        ));
    }
    let mut body = Vec::with_capacity(size);
    file.take(size as u64 + 1)
        .read_to_end(&mut body)
        .map_err(storage_error)?;
    if body.len() != size {
        return Err(AgentError::Storage(
            "context checkpoint body changed during read".into(),
        ));
    }
    Ok(body)
}

fn storage_error(error: std::io::Error) -> AgentError {
    AgentError::Storage(format!("context checkpoint body: {error}"))
}
