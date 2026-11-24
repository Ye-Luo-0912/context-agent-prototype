//! Per-query source verification. Only source bodies needed by this query
//! are retained. The other inputs are streamed through the same hash.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Read},
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use agent_contracts::{AgentError, AgentResult, CancellationToken, ContentDigest};
use agent_workspace::Workspace;
use sha2::{Digest, Sha256};

use super::{MAX_SOURCE_BYTES, index::Snapshot};

const BUFFER_BYTES: usize = 64 * 1024;

pub(super) enum BasisResult {
    Verified(VerifiedBasis),
    Changed(String),
    Unavailable(String),
}

pub(super) struct VerifiedBasis {
    pub(super) sources: BTreeMap<String, String>,
    pub(super) elapsed: Duration,
    pub(super) bytes: usize,
}

pub(super) async fn verify(
    workspace: &Workspace,
    snapshot: &Arc<Snapshot>,
    origin: &str,
    origin_bytes: usize,
    retained: BTreeSet<String>,
    cancel: &CancellationToken,
) -> AgentResult<BasisResult> {
    let workspace = workspace.clone();
    let snapshot = snapshot.clone();
    let origin = origin.to_owned();
    let token = cancel.clone();
    let work = tokio::task::spawn_blocking(move || {
        verify_on_worker(
            &workspace,
            &snapshot,
            &origin,
            origin_bytes,
            &retained,
            &token,
        )
    });
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(AgentError::Cancelled),
        result = work => result.map_err(|_| AgentError::Tool("semantic source verification stopped".into()))?,
    }
}

fn verify_on_worker(
    workspace: &Workspace,
    snapshot: &Snapshot,
    origin: &str,
    origin_bytes: usize,
    retained: &BTreeSet<String>,
    cancel: &CancellationToken,
) -> AgentResult<BasisResult> {
    let start = Instant::now();
    let mut sources = BTreeMap::new();
    let mut bytes = origin_bytes;
    let mut buffer = vec![0; BUFFER_BYTES];
    for (path, expected) in &snapshot.inputs {
        if cancel.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        if path == origin {
            // The caller already matched its exact digest, and reopens it
            // after this batch before sending any results.
            continue;
        }
        let cap = (super::index::MAX_SOURCE_READ_BYTES - bytes).min(MAX_SOURCE_BYTES);
        let file = workspace
            .confined_open_read_sync(Path::new(path))
            .map(|file| file.into_std());
        let result = file.ok().and_then(|mut file| {
            let metadata = file.metadata().ok()?;
            if !metadata.is_file() || metadata.len() > cap as u64 {
                return None;
            }
            read_revision(&mut file, cap, retained.contains(path), &mut buffer, cancel).ok()
        });
        if cancel.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        let Some((actual, size, text)) = result else {
            return Ok(BasisResult::Unavailable(path.clone()));
        };
        bytes += size;
        if actual != *expected {
            return Ok(BasisResult::Changed(path.clone()));
        }
        if let Some(text) = text {
            sources.insert(path.clone(), text);
        }
    }
    Ok(BasisResult::Verified(VerifiedBasis {
        sources,
        elapsed: start.elapsed(),
        bytes,
    }))
}

fn read_revision(
    file: &mut std::fs::File,
    cap: usize,
    retain: bool,
    buffer: &mut [u8],
    cancel: &CancellationToken,
) -> io::Result<(ContentDigest, usize, Option<String>)> {
    let mut hash = Sha256::new();
    let mut body = retain.then(Vec::new);
    let mut reader = file.take(cap as u64 + 1);
    let mut size = 0;
    loop {
        if cancel.is_cancelled() {
            return Err(io::Error::other("source verification cancelled"));
        }
        let count = reader.read(buffer)?;
        if count == 0 {
            break;
        }
        size += count;
        if size > cap {
            return Err(io::Error::other("source grew beyond its read limit"));
        }
        let chunk = &buffer[..count];
        hash.update(chunk);
        if let Some(body) = &mut body {
            body.extend_from_slice(chunk);
        }
    }
    let text = body
        .map(String::from_utf8)
        .transpose()
        .map_err(io::Error::other)?;
    Ok((
        ContentDigest::from_bytes(hash.finalize().into()),
        size,
        text,
    ))
}
