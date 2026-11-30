//! Confined, immutable bodies referenced by context-engine checkpoints.

use std::{
    ffi::OsStr,
    io::{ErrorKind, Read},
    path::PathBuf,
    sync::{Arc, OnceLock},
};

use agent_contracts::{AgentError, AgentResult, ContentDigest, ContextCheckpointBlobStore};

use crate::ConfinedDir;

/// Owns only the context checkpoint body directory inside the trusted state root.
/// Checkpoint retention and removal of these bodies are separate operations.
pub struct ContextCheckpointFiles {
    state_root: PathBuf,
    published_directory: OnceLock<Arc<ConfinedDir>>,
}

impl ContextCheckpointFiles {
    pub fn new(state_root: PathBuf) -> Self {
        Self {
            state_root,
            published_directory: OnceLock::new(),
        }
    }

    fn directory(&self, for_write: bool) -> AgentResult<Arc<ConfinedDir>> {
        if let Some(directory) = self.published_directory.get() {
            return Ok(Arc::clone(directory));
        }
        let root = ConfinedDir::open_root(&self.state_root).map_err(storage_error)?;
        let name = OsStr::new("context-checkpoint-bodies");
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
