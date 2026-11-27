//! Bounded, provider-independent final-wire observations. No cache, billing,
//! retry or task authority is derived from these diagnostics.
use crate::{CacheUsageSummary, ContentDigest, ModelUsage, OperationId, TaskId, UsageIdentity};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

pub const CACHE_DIAGNOSTIC_BLOCK_BYTES: usize = 1024;
pub const CACHE_DIAGNOSTIC_MAX_BLOCKS: usize = 256;
pub const CACHE_DIAGNOSTIC_MAX_ITEMS: usize = 128;

/// Streaming JSON/component hashing avoids allocating a second prompt body.
pub struct CacheFingerprintWriter {
    digest: Sha256,
    buffer: [u8; 1024],
    filled: usize,
}
impl Default for CacheFingerprintWriter {
    fn default() -> Self {
        Self {
            digest: Sha256::new(),
            buffer: [0; 1024],
            filled: 0,
        }
    }
}
impl Write for CacheFingerprintWriter {
    #[inline]
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        if bytes.len() <= self.buffer.len() - self.filled {
            self.buffer[self.filled..self.filled + bytes.len()].copy_from_slice(bytes);
            self.filled += bytes.len();
            Ok(())
        } else {
            self.write(bytes).map(|_| ())
        }
    }
    #[inline]
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        // JSON escaping can produce millions of 1-2 byte writes. Coalesce
        // those on the stack, while hashing large spans without copying them.
        let mut remaining = bytes;
        while !remaining.is_empty() {
            if self.filled == 0 && remaining.len() >= self.buffer.len() {
                self.digest.update(remaining);
                break;
            }
            let take = remaining.len().min(self.buffer.len() - self.filled);
            self.buffer[self.filled..self.filled + take].copy_from_slice(&remaining[..take]);
            self.filled += take;
            remaining = &remaining[take..];
            if self.filled == self.buffer.len() {
                self.flush_buffer();
            }
        }
        Ok(bytes.len())
    }
    #[inline]
    fn flush(&mut self) -> io::Result<()> {
        self.flush_buffer();
        Ok(())
    }
}
impl CacheFingerprintWriter {
    #[inline]
    fn flush_buffer(&mut self) {
        self.digest.update(&self.buffer[..self.filled]);
        self.filled = 0;
    }
    #[inline]
    pub fn finish(mut self) -> ContentDigest {
        self.flush_buffer();
        ContentDigest::from_bytes(self.digest.finalize().into())
    }
}

/// Adapter-supplied component identities after final rendering. The format
/// digest must change when the adapter's encoding/protocol changes. Hashes
/// name exact serialized components; they are not provider token identities.
pub struct CacheWireComponents {
    pub format: ContentDigest,
    pub input: ContentDigest,
    pub tools: ContentDigest,
    pub settings: ContentDigest,
    pub input_items: usize,
    pub item_digests: Vec<ContentDigest>,
}

/// Holds hashes only, never a body, header, endpoint, credential or model text.
#[derive(Debug)]
pub struct CacheWireFingerprint {
    body: ContentDigest,
    bytes: usize,
    blocks: Box<[ContentDigest]>,
    format: ContentDigest,
    input: ContentDigest,
    tools: ContentDigest,
    settings: ContentDigest,
    routing: Option<ContentDigest>,
    input_items: usize,
    items: Box<[ContentDigest]>,
    kinds: Box<[CacheInputItemKind]>,
}
impl CacheWireFingerprint {
    pub fn capture(body: &[u8], mut components: CacheWireComponents) -> Self {
        components
            .item_digests
            .truncate(CACHE_DIAGNOSTIC_MAX_ITEMS.min(components.input_items));
        Self {
            body: ContentDigest::sha256_bytes(body),
            bytes: body.len(),
            blocks: body
                .chunks(CACHE_DIAGNOSTIC_BLOCK_BYTES)
                .take(CACHE_DIAGNOSTIC_MAX_BLOCKS)
                .map(ContentDigest::sha256_bytes)
                .collect(),
            format: components.format,
            input: components.input,
            tools: components.tools,
            settings: components.settings,
            routing: None,
            input_items: components.input_items,
            items: components.item_digests.into_boxed_slice(),
            kinds: Box::new([]),
        }
    }

    /// Attach the identity of adapter-selected routing fields outside the body.
    pub fn with_routing_digest(mut self, routing: Option<ContentDigest>) -> Self {
        self.routing = routing;
        self
    }

    pub fn with_input_kinds(mut self, mut kinds: Vec<CacheInputItemKind>) -> Self {
        kinds.truncate(self.items.len());
        self.kinds = kinds.into_boxed_slice();
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheInputItemKind {
    Instruction,
    User,
    Assistant,
    ToolCall,
    ToolResult,
    ContextOrCurrentState,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheInputChange {
    /// Zero-based final-wire item index, never a token position.
    pub index: usize,
    pub previous: CacheInputItemKind,
    pub current: CacheInputItemKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheRequestChange {
    NoPreviousRequest,
    StaleOperation,
    WireFormatChanged,
    IdenticalRequest,
    ToolsChanged,
    SettingsChanged,
    RoutingChanged,
    InputAppended,
    InputTruncated,
    InputModified,
    InputChangedOutsideSample,
    OtherWireChange,
}

/// A context correlated with an explicitly reported zero read count. None of
/// these variants assert the upstream cause (routing, expiry, etc. stay unknown).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ZeroCacheReadContext {
    NoBaseline,
    IdenticalRequest,
    ChangedRequest,
    UnavailableComparison,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheReportedRejection {
    BreakpointsUnsupported,
    OptionsUnsupported,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheAttemptObservation {
    pub operation_id: OperationId,
    pub task_id: Option<TaskId>,
    pub generation: u64,
    pub attempt: u64,
    pub body_sha256: ContentDigest,
    pub body_bytes: usize,
    /// Whole-byte block lower bound, not a token count or actual cache reuse.
    pub common_prefix_bytes_lower_bound: Option<usize>,
    pub prefix_sample_limited: bool,
    pub changes: Vec<CacheRequestChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_changed_input: Option<CacheInputChange>,
    pub reported_rejection: Option<CacheReportedRejection>,
}

/// Process-lifetime main-lane counters. Separate from ModelUsed accounting.
/// Only the last attempt is retained; change/correlation vocabularies are fixed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheDiagnosticsSnapshot {
    pub available: bool,
    pub operations: u64,
    pub operations_observed: u64,
    pub wire_attempts: u64,
    pub completed_attempts: u64,
    pub failed_attempts: u64,
    pub abandoned_attempts: u64,
    pub cache_read_missing: u64,
    pub cache_read_invalid: u64,
    pub positive_cache_reads: u64,
    pub zero_cache_reads: u64,
    pub reported_rejections: u64,
    pub changes: BTreeMap<CacheRequestChange, u64>,
    pub zero_read_contexts: BTreeMap<ZeroCacheReadContext, u64>,
    /// Reported misses correlated with an input rewrite while the sampled
    /// tools, settings and routing remain stable. They do not assert a cause.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub uncached_input_by_changed_item: BTreeMap<CacheInputItemKind, u64>,
    pub last_attempt: Option<CacheAttemptObservation>,
}
impl Default for CacheDiagnosticsSnapshot {
    fn default() -> Self {
        Self {
            available: true,
            operations: 0,
            operations_observed: 0,
            wire_attempts: 0,
            completed_attempts: 0,
            failed_attempts: 0,
            abandoned_attempts: 0,
            cache_read_missing: 0,
            cache_read_invalid: 0,
            positive_cache_reads: 0,
            zero_cache_reads: 0,
            reported_rejections: 0,
            changes: BTreeMap::new(),
            zero_read_contexts: BTreeMap::new(),
            uncached_input_by_changed_item: BTreeMap::new(),
            last_attempt: None,
        }
    }
}

#[derive(Debug, Default)]
struct State {
    epoch: u64,
    scope: Option<(Option<TaskId>, u64)>,
    previous: Option<CacheWireFingerprint>,
    summary: CacheDiagnosticsSnapshot,
}

/// Runtime-owned observation state. Not checkpointed, never used for dispatch.
#[derive(Debug, Clone, Default)]
pub struct ModelCacheDiagnostics(Arc<Mutex<State>>);
impl ModelCacheDiagnostics {
    pub fn begin_operation(
        &self,
        operation_id: OperationId,
        task_id: Option<TaskId>,
        generation: u64,
    ) -> CacheRequestDiagnostics {
        let epoch = self.0.lock().ok().and_then(|mut state| {
            let next = state.epoch.checked_add(1)?;
            state.epoch = next;
            if state.scope != Some((task_id, generation)) {
                state.previous = None;
                state.scope = Some((task_id, generation));
            }
            state.summary.operations = state.summary.operations.saturating_add(1);
            Some(next)
        });
        CacheRequestDiagnostics {
            session: self.clone(),
            epoch,
            operation_id,
            task_id,
            generation,
            observed: Arc::new(AtomicBool::new(false)),
        }
    }
    pub fn snapshot(&self) -> CacheDiagnosticsSnapshot {
        self.0
            .lock()
            .map(|state| state.summary.clone())
            .unwrap_or_else(|_| CacheDiagnosticsSnapshot {
                available: false,
                ..Default::default()
            })
    }
}

/// Cloned with a logical request across retries; never serialized into payloads.
#[derive(Debug, Clone)]
pub struct CacheRequestDiagnostics {
    session: ModelCacheDiagnostics,
    epoch: Option<u64>,
    operation_id: OperationId,
    task_id: Option<TaskId>,
    generation: u64,
    observed: Arc<AtomicBool>,
}
impl CacheRequestDiagnostics {
    pub fn attempt(&self) -> CacheDiagnosticAttempt {
        CacheDiagnosticAttempt {
            request: self.clone(),
            observation: None,
        }
    }
}

/// One physical protocol attempt, including auto negotiation and retries.
/// Dropping an unfinished attempt records an abandoned observation, not usage.
pub struct CacheDiagnosticAttempt {
    request: CacheRequestDiagnostics,
    observation: Option<CacheAttemptObservation>,
}
impl CacheDiagnosticAttempt {
    pub fn observe_wire(&mut self, fingerprint: CacheWireFingerprint) {
        if self.observation.is_some() {
            return;
        }
        let Ok(mut state) = self.request.session.0.lock() else {
            return;
        };
        let current = self.request.epoch == Some(state.epoch);
        let (prefix, limited, changes) = if current {
            compare(state.previous.as_ref(), &fingerprint)
        } else {
            (None, false, vec![CacheRequestChange::StaleOperation])
        };
        let first_changed_input = if changes.contains(&CacheRequestChange::InputModified) {
            state.previous.as_ref().and_then(|previous| {
                let index = previous
                    .items
                    .iter()
                    .zip(fingerprint.items.iter())
                    .position(|(a, b)| a != b)?;
                Some(CacheInputChange {
                    index,
                    previous: *previous.kinds.get(index)?,
                    current: *fingerprint.kinds.get(index)?,
                })
            })
        } else {
            None
        };
        let summary = &mut state.summary;
        summary.wire_attempts = summary.wire_attempts.saturating_add(1);
        if !self.request.observed.swap(true, Ordering::Relaxed) {
            summary.operations_observed = summary.operations_observed.saturating_add(1);
        }
        for change in &changes {
            let count = summary.changes.entry(*change).or_default();
            *count = count.saturating_add(1);
        }
        let observation = CacheAttemptObservation {
            operation_id: self.request.operation_id,
            task_id: self.request.task_id,
            generation: self.request.generation,
            attempt: summary.wire_attempts,
            body_sha256: fingerprint.body,
            body_bytes: fingerprint.bytes,
            common_prefix_bytes_lower_bound: prefix,
            prefix_sample_limited: limited,
            changes,
            first_changed_input,
            reported_rejection: None,
        };
        summary.last_attempt = Some(observation.clone());
        self.observation = Some(observation);
        if current {
            state.previous = Some(fingerprint);
        }
    }

    pub fn reported_rejection(&mut self, rejection: CacheReportedRejection) {
        if let Some(observation) = self.observation.as_mut() {
            observation.reported_rejection = Some(rejection);
        }
    }

    pub fn finish(mut self, usage: Option<&ModelUsage>, succeeded: bool) {
        self.settle(usage, Some(succeeded));
    }

    fn settle(&mut self, usage: Option<&ModelUsage>, succeeded: Option<bool>) {
        let Some(observation) = self.observation.take() else {
            return;
        };
        let Ok(mut state) = self.request.session.0.lock() else {
            return;
        };
        let summary = &mut state.summary;
        match succeeded {
            Some(success) => {
                summary.completed_attempts = summary.completed_attempts.saturating_add(1);
                if !success {
                    summary.failed_attempts = summary.failed_attempts.saturating_add(1);
                }
            }
            None => summary.abandoned_attempts = summary.abandoned_attempts.saturating_add(1),
        }
        if observation.reported_rejection.is_some() {
            summary.reported_rejections = summary.reported_rejections.saturating_add(1);
        }
        let mut validation = CacheUsageSummary::default();
        validation.observe(UsageIdentity::Observed, usage);
        if validation.invalid_cache_observations != 0 {
            summary.cache_read_invalid = summary.cache_read_invalid.saturating_add(1);
        } else {
            if observation.changes == [CacheRequestChange::InputModified]
                && let Some(delta) = observation.first_changed_input.as_ref()
                && let Some(usage) = usage
                && let (Some(input), Some(cached)) = (usage.input_tokens, usage.cached_input_tokens)
                && let Some(uncached) = input.checked_sub(cached)
            {
                let total = summary
                    .uncached_input_by_changed_item
                    .entry(delta.current)
                    .or_default();
                *total = total.saturating_add(uncached);
            }
            match usage.and_then(|usage| usage.cached_input_tokens) {
                None => summary.cache_read_missing = summary.cache_read_missing.saturating_add(1),
                Some(0) => {
                    summary.zero_cache_reads = summary.zero_cache_reads.saturating_add(1);
                    use CacheRequestChange as Change;
                    let context = if observation.changes.contains(&Change::NoPreviousRequest) {
                        ZeroCacheReadContext::NoBaseline
                    } else if observation.changes.contains(&Change::StaleOperation)
                        || observation.changes.contains(&Change::WireFormatChanged)
                    {
                        ZeroCacheReadContext::UnavailableComparison
                    } else if observation.changes.contains(&Change::IdenticalRequest) {
                        ZeroCacheReadContext::IdenticalRequest
                    } else {
                        ZeroCacheReadContext::ChangedRequest
                    };
                    let count = summary.zero_read_contexts.entry(context).or_default();
                    *count = count.saturating_add(1);
                }
                Some(_) => {
                    summary.positive_cache_reads = summary.positive_cache_reads.saturating_add(1)
                }
            }
        }
        if summary
            .last_attempt
            .as_ref()
            .is_some_and(|last| last.attempt == observation.attempt)
        {
            summary.last_attempt = Some(observation);
        }
    }
}
impl Drop for CacheDiagnosticAttempt {
    fn drop(&mut self) {
        self.settle(None, None);
    }
}

fn compare(
    previous: Option<&CacheWireFingerprint>,
    current: &CacheWireFingerprint,
) -> (Option<usize>, bool, Vec<CacheRequestChange>) {
    use CacheRequestChange as Change;
    let Some(previous) = previous else {
        return (None, false, vec![Change::NoPreviousRequest]);
    };
    if previous.format != current.format {
        return (None, false, vec![Change::WireFormatChanged]);
    }
    let routing_changed = previous.routing != current.routing;
    if previous.body == current.body {
        let change = if routing_changed {
            Change::RoutingChanged
        } else {
            Change::IdenticalRequest
        };
        return (Some(current.bytes), false, vec![change]);
    }
    let blocks = previous
        .blocks
        .iter()
        .zip(current.blocks.iter())
        .take_while(|(a, b)| a == b)
        .count();
    let prefix = (blocks * CACHE_DIAGNOSTIC_BLOCK_BYTES)
        .min(previous.bytes)
        .min(current.bytes);
    let limited =
        blocks == CACHE_DIAGNOSTIC_MAX_BLOCKS && prefix < previous.bytes.min(current.bytes);
    let mut changes = Vec::with_capacity(4);
    if previous.tools != current.tools {
        changes.push(Change::ToolsChanged);
    }
    if previous.settings != current.settings {
        changes.push(Change::SettingsChanged);
    }
    if previous.input != current.input {
        let shared_items = previous
            .items
            .iter()
            .zip(current.items.iter())
            .take_while(|(a, b)| a == b)
            .count();
        changes.push(
            if shared_items < previous.items.len().min(current.items.len()) {
                Change::InputModified
            } else if shared_items == previous.input_items
                && previous.input_items < current.input_items
            {
                Change::InputAppended
            } else if shared_items == current.input_items
                && current.input_items < previous.input_items
            {
                Change::InputTruncated
            } else {
                Change::InputChangedOutsideSample
            },
        );
    }
    if changes.is_empty() {
        changes.push(Change::OtherWireChange);
    }
    if routing_changed {
        changes.push(Change::RoutingChanged);
    }
    (Some(prefix), limited, changes)
}

#[cfg(test)]
mod tests;
