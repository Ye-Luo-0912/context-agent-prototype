//! Generic retry/backoff wrapper for any `ModelTransport`.
//!
//! Typed retryable transport errors (network failures, timeouts, 5xx, 429,
//! and gateway-wrapped upstream 400 `Upstream request failed`) are retried,
//! and so is a model-emitted tool call whose argument JSON is malformed
//! (`MalformedToolCall`): that is transient output noise the model can fix
//! on re-issue, and in buffering mode nothing from the rejected stream
//! reaches the sink. Wire/protocol damage (`MalformedEvent`), auth errors,
//! and genuine provider-level rejections fail immediately. The backoff
//! yields to the request's cancellation token, so a cancelled request
//! aborts instead of sleeping out the wait.
//!
//! Streaming is retryable only while no chunk has crossed the sink's explicit
//! replay barrier. A sink may consume protocol-internal tool-call deltas
//! without publishing them; text already shown to a user remains irreversible.

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{Duration, SystemTime};

use agent_contracts::{
    AgentError, AgentResult, CancellationToken, LocalResourceLimitKind, ModelCapabilities,
    ModelChunk, ModelEventSink, ModelOutput, ModelProtocolErrorKind, ModelRequest, ModelTransport,
    ModelUsage, RetryAfterMillis,
};
use async_trait::async_trait;
use serde::Serialize;

const DEFAULT_MAX_RETRY_DELAY: Duration = Duration::from_secs(60);
const MAX_BUFFERED_STREAM_CHUNKS: usize = 16_384;
/// A malformed tool-call body is a model-format incident, not an outage.
/// Permit one immediate regeneration, then surface persistent failure instead
/// of spending the transport retry budget and exponential backoff.
const MAX_TOOL_FORMAT_ATTEMPTS: u32 = 2;
type JitterFn = dyn Fn(Duration, u32) -> Duration + Send + Sync;

struct RetrySchedule {
    base_delay: Duration,
    max_delay: Duration,
    jitter: Arc<JitterFn>,
}

impl RetrySchedule {
    fn new(base_delay: Duration) -> Self {
        Self {
            base_delay,
            max_delay: DEFAULT_MAX_RETRY_DELAY,
            jitter: Arc::new(default_jitter),
        }
    }

    fn delay(&self, retry_number: u32, error: &AgentError) -> Duration {
        let exponent = retry_number.saturating_sub(1);
        let multiplier = 1u32.checked_shl(exponent).unwrap_or(u32::MAX);
        let exponential = self
            .base_delay
            .checked_mul(multiplier)
            .unwrap_or(self.max_delay)
            .min(self.max_delay);
        let jittered = (self.jitter)(exponential, retry_number).min(self.max_delay);
        let retry_after = match error.failure_source() {
            AgentError::TransportRetryAfter { retry_after_ms, .. } => {
                Duration::from_millis(u64::from(retry_after_ms.get())).min(self.max_delay)
            }
            _ => Duration::ZERO,
        };
        jittered.max(retry_after)
    }
}

// Equal jitter avoids synchronized retries while preserving half of the
// exponential delay. Tests inject a deterministic function through
// `with_jitter`, so timing assertions never depend on this process-wide state.
fn default_jitter(delay: Duration, retry_number: u32) -> Duration {
    static STATE: AtomicU64 = AtomicU64::new(0x9e37_79b9_7f4a_7c15);
    if delay.is_zero() {
        return delay;
    }
    let clock_bits = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        .min(u64::MAX as u128) as u64;
    let mut sample = STATE.fetch_add(0x9e37_79b9_7f4a_7c15, Ordering::Relaxed)
        ^ u64::from(retry_number)
        ^ clock_bits;
    sample ^= sample >> 30;
    sample = sample.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    sample ^= sample >> 27;
    sample = sample.wrapping_mul(0x94d0_49bb_1331_11eb);
    sample ^= sample >> 31;

    let floor = delay / 2;
    let span_nanos = (delay - floor).as_nanos().min(u64::MAX as u128) as u64;
    let extra_nanos = sample % span_nanos.saturating_add(1);
    floor
        .checked_add(Duration::from_nanos(extra_nanos))
        .unwrap_or(delay)
        .min(delay)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum RetryClass {
    Transport,
    ToolCallFormat,
}

fn retry_class(error: &AgentError) -> Option<RetryClass> {
    // COST-7 (R3-12): classification looks through the usage wrapper — a
    // wrapped transport failure stays retryable, a wrapped output limit
    // stays a budget outcome.
    let error = error.failure_source();
    match error {
        AgentError::Transport {
            retryable: true, ..
        }
        | AgentError::ModelTransport {
            retryable: true, ..
        }
        | AgentError::TransportRetryAfter { .. } => Some(RetryClass::Transport),
        AgentError::ModelProtocol {
            kind: ModelProtocolErrorKind::MalformedToolCall,
            ..
        } => Some(RetryClass::ToolCallFormat),
        _ => None,
    }
}

/// One decided retry of a model call. The record is deliberately free of
/// provider error bodies: those may carry sensitive bytes and belong to
/// durable typed evidence, not to a retry label.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RetryIncident {
    /// Monotonic per-transport call sequence sharing the value of the
    /// call's terminal `CallStage`, so a JSONL observer can pair incidents
    /// with their call.
    pub call_seq: u64,
    pub class: RetryClass,
    /// 1-based number of the attempt about to run.
    pub attempt: u32,
    /// 1-based within-class retry count for this call.
    pub class_retry_number: u32,
    /// Aggregate attempt ceiling of this call.
    pub total_attempt_limit: u32,
    pub delay_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum StageOutcome {
    /// Succeeded with no retries.
    Clean,
    /// Succeeded after at least one retry.
    Recovered,
    /// Failed after the retry budget was exhausted, or the error was not
    /// retryable at all.
    GaveUp,
    /// The request's cancellation token fired during a retry wait; the
    /// call never completed or produced further output.
    Cancelled,
}

/// Terminal stage of one model call once the retry loop exits.
// `known_usage` carries provider counters, which intentionally have no
// equality semantics (absent vs zero is meaningful), so the stage compares
// field-by-field instead of deriving whole-value equality.
#[derive(Debug, Clone, Serialize)]
pub struct CallStage {
    /// Monotonic per-transport call sequence: every incident and stage of
    /// the same model call carry the same value, so JSONL observers can
    /// attribute records to one request even when callers and arms share
    /// the transport.
    pub call_seq: u64,
    /// Attempts executed, including the final one.
    pub attempts: u32,
    /// Retries consumed by the transport credit.
    pub transport_retries: u32,
    /// Retries consumed by the tool-call format credit.
    pub format_retries: u32,
    pub outcome: StageOutcome,
    /// C4 (R6)/W4 (V7): usage counters that completed attempts of this call
    /// already reported, kept on the terminal record as the diagnostic copy.
    /// Since W4 the terminal ERROR carries the same evidence through the
    /// shared `FailedWithUsage` envelope (classification still readable via
    /// `failure_source`), so this record no longer owns the only truth.
    /// `None` when no attempt reported anything — unknown stays unknown,
    /// never an invented zero.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub known_usage: Option<ModelUsage>,
}

fn final_stage(
    budget: &RetryBudget,
    succeeded: bool,
    last_class: Option<RetryClass>,
    call_seq: u64,
) -> CallStage {
    // The failure counters include the final attempt. Actual retries are one
    // less for the class of a failed call; on success every failure was a
    // retry.
    let (transport_retries, format_retries) = match (succeeded, last_class) {
        (true, _) => (budget.transport_failures, budget.format_failures),
        (false, Some(RetryClass::Transport)) => (
            budget.transport_failures.saturating_sub(1),
            budget.format_failures,
        ),
        (false, Some(RetryClass::ToolCallFormat)) => (
            budget.transport_failures,
            budget.format_failures.saturating_sub(1),
        ),
        (false, None) => (budget.transport_failures, budget.format_failures),
    };
    let outcome = if !succeeded {
        StageOutcome::GaveUp
    } else if transport_retries.saturating_add(format_retries) == 0 {
        StageOutcome::Clean
    } else {
        StageOutcome::Recovered
    };
    CallStage {
        call_seq,
        attempts: budget.attempts,
        transport_retries,
        format_retries,
        outcome,
        known_usage: None,
    }
}

/// C4 (R6): the running total of usage counters that completed attempts of
/// this call already reported. Each real attempt settles exactly once — its
/// error carries the attempt's final accumulator snapshot — different real
/// attempts add up, and attempts that reported nothing stay absent: unknown
/// is never filled with an invented zero.
#[derive(Debug, Default, Clone)]
struct KnownAttemptUsage(Option<ModelUsage>);

impl KnownAttemptUsage {
    fn settle_failure(&mut self, error: &AgentError) {
        if let Some(usage) = error.reported_usage() {
            self.settle(usage);
        }
    }

    fn settle(&mut self, usage: &ModelUsage) {
        match &mut self.0 {
            Some(total) => total.add_reported(usage),
            None => self.0 = Some(usage.clone()),
        }
    }

    fn record(&self) -> Option<ModelUsage> {
        self.0.clone()
    }

    fn take_record(&mut self) -> Option<ModelUsage> {
        self.0.take()
    }
}

/// A cancellation must stay readable as a cancellation through
/// `failure_source` (no wrapper nesting), so hosts keep matching it and
/// running their cancellation barrier. W4 (V7): when the loop already
/// settled known usage, the cancellation carries it through the SAME
/// `FailedWithUsage` representation as any other outcome — outcome and
/// usage travel orthogonally, and a usage-less cancellation keeps the bare
/// variant so existing plain matches stay valid.
fn is_cancellation(error: &AgentError) -> bool {
    matches!(error.failure_source(), AgentError::Cancelled)
}

/// Terminal error of the retry loop with the settled known usage attached
/// through the shared `FailedWithUsage` representation. The original failure
/// semantics stay readable through `failure_source` (no wrapper nesting), and
/// a usage-less call keeps its plain typed error — including a usage-less
/// cancellation.
fn terminal_error(error: AgentError, known: &mut KnownAttemptUsage) -> AgentError {
    let source = match error {
        AgentError::FailedWithUsage { source, .. } => *source,
        other => other,
    };
    let Some(usage) = known.take_record() else {
        return source;
    };
    AgentError::failed_with_usage(usage, source)
}

/// Terminal stage for a request cancelled during a retry wait: no further
/// attempt ran, and the counters are the failures the loop already burned.
fn cancelled_stage(budget: &RetryBudget, call_seq: u64) -> CallStage {
    CallStage {
        call_seq,
        attempts: budget.attempts,
        transport_retries: budget.transport_failures,
        format_retries: budget.format_failures,
        outcome: StageOutcome::Cancelled,
        known_usage: None,
    }
}

/// Receives typed retry records of model calls. The provider only produces
/// the records; the host decides persistence (JSONL artifact, event stream,
/// metrics endpoint). `NullRetryObserver` is the default no-op.
pub trait RetryObserver: Send + Sync {
    fn on_incident(&self, incident: &RetryIncident);
    fn on_stage(&self, stage: &CallStage);
}

/// Default observer: every method is a no-op, so an unwired transport does
/// not pay for record formatting.
pub struct NullRetryObserver;

impl RetryObserver for NullRetryObserver {
    fn on_incident(&self, _incident: &RetryIncident) {}
    fn on_stage(&self, _stage: &CallStage) {}
}

/// One typed retry-metrics file is diagnostic, not an audit trail: a runaway
/// provider must not grow the artifact unbounded.
const MAX_RETRY_METRICS_BYTES: u64 = 4 * 1024 * 1024;

/// COST-7 (R2-11): process-unique observer instance tag. The main model and
/// the independent maintenance transport each build their own observer over
/// the SAME metrics file, and each transport's `call_seq` starts at zero —
/// without a per-writer tag, stage/incident records from the two lanes with
/// the same sequence number are ambiguous in one JSONL log.
static NEXT_RETRY_OBSERVER_INSTANCE: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

// Independent transports retain independent tags, but share append ordering.
// A process-wide gate also covers aliases of the same file without retaining
// a registry of host-supplied paths. This bounded diagnostic channel is not a
// hot token stream; cross-process writers remain outside its contract.
static RETRY_METRICS_WRITE_GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Persists the transport's typed retry records as JSONL (one line per
/// record) under the path the host selects. Without a path it is a no-op and
/// the stderr retry line remains the human channel.
pub struct JsonlRetryObserver {
    path: Option<std::path::PathBuf>,
    /// COST-7 (R2-11): which writer produced the line. Two transports
    /// sharing one metrics file stay attributable:
    /// `(transport_instance, call_seq)` pairs uniquely.
    instance: u64,
}

impl JsonlRetryObserver {
    /// The host owns the artifact location; the observer never invents one.
    pub fn new(path: Option<std::path::PathBuf>) -> Self {
        Self {
            path,
            instance: NEXT_RETRY_OBSERVER_INSTANCE
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        }
    }

    /// Reads `OPENAI_RETRY_METRICS_FILE` from the process environment; an
    /// unset or empty value means no artifact.
    pub fn from_env() -> Self {
        Self::new(
            std::env::var("OPENAI_RETRY_METRICS_FILE")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .map(std::path::PathBuf::from),
        )
    }

    fn append(&self, kind: &str, record: &impl serde::Serialize) {
        let Some(path) = &self.path else { return };
        let Ok(mut line) = serde_json::to_vec(
            &serde_json::json!({ "kind": kind, "transport": self.instance, "record": record }),
        ) else {
            return;
        };
        line.push(b'\n');
        use std::io::Write;
        let _guard = RETRY_METRICS_WRITE_GATE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let result = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .and_then(|mut file| {
                let current = file.metadata().map(|meta| meta.len()).unwrap_or(0);
                let line_bytes = line.len() as u64;
                // Capacity and append are serialized across all observers;
                // the complete buffer includes its newline.
                if current.saturating_add(line_bytes) > MAX_RETRY_METRICS_BYTES {
                    return Ok(());
                }
                file.write_all(&line)?;
                file.flush()
            });
        if let Err(error) = result {
            eprintln!("[provider-openai] retry metrics write failed: {error}");
        }
    }
}

impl RetryObserver for JsonlRetryObserver {
    fn on_incident(&self, incident: &RetryIncident) {
        self.append("incident", incident);
    }

    fn on_stage(&self, stage: &CallStage) {
        self.append("stage", stage);
    }
}

#[cfg(test)]
mod jsonl_concurrency_regressions {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Barrier;

    struct LogFile(std::path::PathBuf);

    impl LogFile {
        fn new() -> Self {
            static NEXT_DIRECTORY: std::sync::atomic::AtomicU64 =
                std::sync::atomic::AtomicU64::new(0);
            let directory = std::env::temp_dir().join(format!(
                "retry-log-regression-{}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
                NEXT_DIRECTORY.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            ));
            std::fs::create_dir(&directory).unwrap();
            Self(directory.join("retry.jsonl"))
        }
    }

    impl Drop for LogFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
            let _ = std::fs::remove_dir(self.0.parent().unwrap());
        }
    }

    fn incident(call_seq: u64) -> RetryIncident {
        RetryIncident {
            call_seq,
            class: RetryClass::Transport,
            attempt: 2,
            class_retry_number: 1,
            total_attempt_limit: 3,
            delay_ms: 0,
        }
    }

    #[test]
    fn independent_jsonl_observers_serialize_complete_lines_and_keep_writer_identity() {
        const WRITERS: usize = 8;
        const RECORDS: u64 = 500;
        let file = LogFile::new();
        let barrier = Arc::new(Barrier::new(WRITERS));
        std::thread::scope(|scope| {
            for _ in 0..WRITERS {
                let observer = JsonlRetryObserver::new(Some(file.0.clone()));
                let barrier = barrier.clone();
                scope.spawn(move || {
                    for seq in 0..RECORDS {
                        barrier.wait();
                        observer.on_incident(&incident(seq));
                    }
                });
            }
        });
        let text = std::fs::read_to_string(&file.0).unwrap();
        assert!(text.ends_with('\n'));
        assert!(text.len() < MAX_RETRY_METRICS_BYTES as usize);
        let mut writers = BTreeMap::<u64, BTreeSet<u64>>::new();
        for line in text.lines() {
            let row: serde_json::Value = serde_json::from_str(line).unwrap();
            let transport = row["transport"].as_u64().unwrap();
            let seq = row["record"]["call_seq"].as_u64().unwrap();
            assert!(writers.entry(transport).or_default().insert(seq));
        }
        assert_eq!(writers.len(), WRITERS);
        assert!(writers.values().all(|seqs| seqs.len() == RECORDS as usize));
    }

    #[test]
    fn jsonl_byte_cap_counts_newline_at_exact_and_one_byte_short_boundaries() {
        let file = LogFile::new();
        let observer = JsonlRetryObserver::new(Some(file.0.clone()));
        observer.on_incident(&incident(0));
        let bytes = std::fs::metadata(&file.0).unwrap().len();
        let handle = std::fs::OpenOptions::new()
            .write(true)
            .open(&file.0)
            .unwrap();
        handle.set_len(MAX_RETRY_METRICS_BYTES - bytes).unwrap();
        observer.on_incident(&incident(0));
        assert_eq!(
            std::fs::metadata(&file.0).unwrap().len(),
            MAX_RETRY_METRICS_BYTES
        );
        handle.set_len(MAX_RETRY_METRICS_BYTES - bytes + 1).unwrap();
        observer.on_incident(&incident(0));
        assert_eq!(
            std::fs::metadata(&file.0).unwrap().len(),
            MAX_RETRY_METRICS_BYTES - bytes + 1
        );
    }
}

#[cfg(test)]
fn retryable(error: &AgentError) -> bool {
    retry_class(error).is_some()
}

fn retry_attempt_limit(class: RetryClass, configured: u32) -> u32 {
    match class {
        RetryClass::Transport => configured.max(1),
        RetryClass::ToolCallFormat => configured.clamp(1, MAX_TOOL_FORMAT_ATTEMPTS),
    }
}

/// Independent retry credits with one aggregate ceiling. A format incident
/// cannot consume transport recovery (or vice versa), while alternating
/// failures still cannot create an unbounded call loop.
#[derive(Debug, Clone, Copy)]
struct RetryBudget {
    attempts: u32,
    transport_failures: u32,
    format_failures: u32,
    transport_attempt_limit: u32,
    format_attempt_limit: u32,
    total_attempt_limit: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RetryReservation {
    next_attempt: u32,
    total_attempt_limit: u32,
    class_retry_number: u32,
}

impl RetryBudget {
    fn new(configured: u32) -> Self {
        let transport_attempt_limit = retry_attempt_limit(RetryClass::Transport, configured);
        let format_attempt_limit = retry_attempt_limit(RetryClass::ToolCallFormat, configured);
        Self {
            attempts: 1,
            transport_failures: 0,
            format_failures: 0,
            transport_attempt_limit,
            format_attempt_limit,
            total_attempt_limit: transport_attempt_limit
                .saturating_add(format_attempt_limit.saturating_sub(1)),
        }
    }

    fn reserve_retry(&mut self, class: RetryClass) -> Option<RetryReservation> {
        let (failures, attempt_limit) = match class {
            RetryClass::Transport => (&mut self.transport_failures, self.transport_attempt_limit),
            RetryClass::ToolCallFormat => (&mut self.format_failures, self.format_attempt_limit),
        };
        *failures = failures.saturating_add(1);
        let class_retry_number = *failures;
        if class_retry_number >= attempt_limit || self.attempts >= self.total_attempt_limit {
            return None;
        }
        self.attempts = self.attempts.saturating_add(1);
        Some(RetryReservation {
            next_attempt: self.attempts,
            total_attempt_limit: self.total_attempt_limit,
            class_retry_number,
        })
    }
}

fn retry_delay(
    class: RetryClass,
    schedule: &RetrySchedule,
    attempt: u32,
    error: &AgentError,
) -> Duration {
    match class {
        RetryClass::Transport => schedule.delay(attempt, error),
        RetryClass::ToolCallFormat => Duration::ZERO,
    }
}

/// Short diagnostic label for the retry log line. Retries are real but
/// infrequent; the reason is otherwise swallowed by the retry loop, so it
/// is written to stderr (the eval harness redirects it into the run log).
/// Provider error bodies are deliberately omitted: durable typed evidence is
/// the destination, and intermediate bodies may contain sensitive data.
fn retry_reason_label(error: &AgentError) -> &'static str {
    // Usage envelopes preserve billing evidence, not the diagnostic cause.
    // Peel them only for this fixed label; retry classification, authorization
    // and settlement keep their existing paths and never mutate here.
    let mut cause = error;
    while let AgentError::FailedWithUsage { source, .. } = cause {
        cause = source;
    }
    match cause {
        AgentError::ModelProtocol {
            kind: ModelProtocolErrorKind::MalformedToolCall,
            ..
        } => "malformed tool-call JSON",
        AgentError::ModelTransport {
            problem: agent_contracts::ModelTransportProblem::Timeout,
            ..
        } => "provider wait timeout",
        AgentError::ModelTransport {
            problem: agent_contracts::ModelTransportProblem::IncompleteStream,
            ..
        } => "incomplete provider stream",
        AgentError::TransportRetryAfter { .. }
        | AgentError::Transport {
            retryable: true, ..
        } => "retryable transport error",
        _ => "unexpected retryable error",
    }
}

fn log_retry(attempt_next: u32, max_attempts: u32, delay_ms: u64, error: &AgentError) {
    eprintln!(
        "[provider-openai] retrying model call: reason={} attempt={}/{} delay={}ms",
        retry_reason_label(error),
        attempt_next,
        max_attempts,
        delay_ms,
    );
}

pub struct RetryingTransport<T: ModelTransport> {
    inner: T,
    max_attempts: u32,
    schedule: RetrySchedule,
    observer: Arc<dyn RetryObserver>,
    /// Monotonic call sequence: every `complete`/`complete_stream` call
    /// consumes the next value, so typed retry records stay attributable
    /// to one request even under concurrent callers.
    call_seq: AtomicU64,
    /// Whole-response buffering mode: chunks are collected internally and
    /// only forwarded to the real sink after a successful attempt, so a
    /// retryable mid-stream failure can replay from scratch. Harnesses
    /// measure outcomes rather than render live deltas; interactive hosts
    /// keep the live mode where already-emitted output blocks a replay.
    buffering: bool,
    usage_policy: RetryUsagePolicy,
}

#[derive(Clone, Copy, Default)]
struct RetryUsagePolicy {
    every_retry: bool,
    tool_format_retry: bool,
}

impl RetryUsagePolicy {
    fn rejects(&self, error: &AgentError) -> bool {
        (self.every_retry
            || self.tool_format_retry && retry_class(error) == Some(RetryClass::ToolCallFormat))
            && !fully_reported_usage(error)
    }
}

impl<T: ModelTransport> RetryingTransport<T> {
    /// `max_attempts` is the transport-attempt ceiling. When it permits
    /// retries, one independent malformed-tool regeneration credit may raise
    /// the aggregate call ceiling to `max_attempts + 1`; the mixed budget is
    /// still hard-bounded and each class keeps its own credit.
    pub fn new(inner: T, max_attempts: u32, base_delay: Duration) -> Self {
        Self {
            inner,
            max_attempts: max_attempts.max(1),
            schedule: RetrySchedule::new(base_delay),
            observer: Arc::new(NullRetryObserver),
            call_seq: AtomicU64::new(0),
            buffering: false,
            usage_policy: RetryUsagePolicy::default(),
        }
    }

    /// Buffering variant for outcome-measuring harnesses: any retryable
    /// transport failure is retried from scratch even after chunks were
    /// produced, because nothing reached the real sink until success.
    pub fn new_buffering(inner: T, max_attempts: u32, base_delay: Duration) -> Self {
        Self {
            inner,
            max_attempts: max_attempts.max(1),
            schedule: RetrySchedule::new(base_delay),
            observer: Arc::new(NullRetryObserver),
            call_seq: AtomicU64::new(0),
            buffering: true,
            usage_policy: RetryUsagePolicy::default(),
        }
    }

    /// Attach a typed retry-record observer. The default is a no-op, so
    /// callers that only want the stderr log line do not have to opt in.
    pub fn with_observer(mut self, observer: Arc<dyn RetryObserver>) -> Self {
        self.observer = observer;
        self
    }

    /// A bounded host may refuse replay when this attempt's billable usage
    /// is unknown. An empty visible sink is not evidence of an unstarted
    /// remote request. This never relaxes the existing stream replay barrier.
    pub fn with_require_reported_usage_for_retry(mut self, enabled: bool) -> Self {
        self.usage_policy.every_retry = enabled;
        self
    }

    /// A relay can explicitly authorize an unfinished transport retry, but a
    /// malformed tool call has no such signal. Require this attempt's usage
    /// before consuming its independent regeneration credit; prior attempts'
    /// known usage never settles the current attempt.
    pub fn with_require_reported_usage_for_format_retry(mut self, enabled: bool) -> Self {
        self.usage_policy.tool_format_retry = enabled;
        self
    }

    /// Cap every computed or provider-requested delay. The hard protocol
    /// bound still applies if a caller supplies a larger value.
    pub fn with_max_delay(mut self, max_delay: Duration) -> Self {
        let hard_max = Duration::from_millis(u64::from(RetryAfterMillis::MAX_MILLIS));
        self.schedule.max_delay = max_delay.min(hard_max);
        self
    }

    /// Inject a bounded jitter transform. The result is always clamped to
    /// `max_delay`; deterministic closures make retry schedules exact in
    /// tests and controlled experiments.
    pub fn with_jitter<J>(mut self, jitter: J) -> Self
    where
        J: Fn(Duration, u32) -> Duration + Send + Sync + 'static,
    {
        self.schedule.jitter = Arc::new(jitter);
        self
    }
}

/// Forwards chunks and records whether any successfully delivered chunk crossed
/// the sink's replay barrier. The sink, not the provider adapter, knows which
/// normalized chunks actually became externally visible.
struct EmissionTrackingSink<'a> {
    inner: &'a dyn ModelEventSink,
    emitted: &'a AtomicBool,
}

#[async_trait]
impl ModelEventSink for EmissionTrackingSink<'_> {
    fn creates_replay_barrier(&self, chunk: &ModelChunk) -> bool {
        self.inner.creates_replay_barrier(chunk)
    }

    async fn on_chunk(&self, chunk: ModelChunk) -> AgentResult<()> {
        let creates_barrier = self.inner.creates_replay_barrier(&chunk);
        if creates_barrier {
            // Fail closed before arbitrary sink code: a sink may publish and
            // then return an error, which is already irreversible.
            self.emitted.store(true, Ordering::Relaxed);
        }
        self.inner.on_chunk(chunk).await
    }
}

/// Upper bound on retry attempt slots reserved upfront for a single logical
/// explicit-cache call. High-budget autonomous transports can configure dozens
/// or hundreds of transport retries; reserving all of them upfront multiplies
/// the single-call write ceiling and causes `write_budget_excluded` on round 1.
/// Retries beyond this bound settle the cached preparation and continue on a
/// fresh zero-breakpoint explicit payload, so no unreserved write can occur.
const MAX_CACHED_RETRY_ATTEMPTS: u32 = 4;

fn bounded_cache_attempt_limit(current: u32, max_attempts: u32) -> u32 {
    current.max(1).saturating_mul(
        RetryBudget::new(max_attempts)
            .total_attempt_limit
            .min(MAX_CACHED_RETRY_ATTEMPTS),
    )
}

#[async_trait]
impl<T: ModelTransport> ModelTransport for RetryingTransport<T> {
    fn model_tool_name(&self, canonical: &str) -> String {
        self.inner.model_tool_name(canonical)
    }

    fn cumulative_budget_feedback(&self) -> Option<agent_contracts::CumulativeBudgetFeedback> {
        self.inner.cumulative_budget_feedback()
    }
    async fn refresh_closeout_budget(
        &self,
        cancel: &CancellationToken,
    ) -> Option<agent_contracts::CumulativeBudgetFeedback> {
        self.inner.refresh_closeout_budget(cancel).await
    }
    fn closeout_request_body_bytes(&self, request: &ModelRequest) -> Option<usize> {
        self.inner.closeout_request_body_bytes(request)
    }
    fn cache_capabilities(&self) -> Option<agent_contracts::ModelCacheCapabilities> {
        self.inner.cache_capabilities()
    }
    fn capabilities(&self) -> ModelCapabilities {
        self.inner.capabilities()
    }

    fn prepare_request(&self, request: &mut ModelRequest) -> AgentResult<()> {
        if request.prepared_cache.is_none() {
            request.cache_attempt_limit =
                bounded_cache_attempt_limit(request.cache_attempt_limit, self.max_attempts);
            self.inner.prepare_request(request)?;
        }
        Ok(())
    }

    async fn complete(&self, mut request: ModelRequest) -> AgentResult<ModelOutput> {
        let owns_preparation = request.prepared_cache.is_none();
        self.prepare_request(&mut request)?;
        let cache_limit = request.cache_attempt_limit.max(1);
        let remaining_cached = std::sync::atomic::AtomicU32::new(cache_limit);
        let uncached_fallback = std::sync::Mutex::new(None::<ModelRequest>);
        let result = async {
            let call_seq = self.call_seq.fetch_add(1, Ordering::Relaxed);
            let (mut output, attempts, mut known) = retry_with_usage_policy(
                self.max_attempts,
                &self.schedule,
                &request.cancel,
                call_seq,
                &*self.observer,
                self.usage_policy,
                || {
                    let attempt_request = if owns_preparation
                        && request.prepared_cache.is_some()
                        && remaining_cached
                            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |left| {
                                left.checked_sub(1)
                            })
                            .is_err()
                    {
                        let mut guard = uncached_fallback
                            .lock()
                            .expect("uncached retry fallback lock poisoned");
                        if guard.is_none() {
                            request.finish_cache_request(false);
                            let mut fallback = request.clone();
                            fallback.prepared_cache = None;
                            fallback.cache_session = None;
                            fallback.cache_attempt_limit =
                                RetryBudget::new(self.max_attempts).total_attempt_limit;
                            let _ = self.inner.prepare_request(&mut fallback);
                            *guard = Some(fallback);
                        }
                        guard.as_ref().expect("fallback prepared").clone()
                    } else {
                        request.clone()
                    };
                    self.inner.complete(attempt_request)
                },
            )
            .await?;
            if let Some(usage) = known.take_record() {
                output.usage.add_reported(&usage);
            }
            stamp_attempt_usage(&mut output, attempts);
            Ok(output)
        }
        .await;
        if owns_preparation {
            request.finish_cache_request(result.is_ok());
        }
        result
    }

    async fn complete_stream(
        &self,
        mut request: ModelRequest,
        sink: &dyn ModelEventSink,
    ) -> AgentResult<ModelOutput> {
        let owns_preparation = request.prepared_cache.is_none();
        self.prepare_request(&mut request)?;
        let call_seq = self.call_seq.fetch_add(1, Ordering::Relaxed);
        let result = if self.buffering {
            self.complete_stream_buffered(&mut request, owns_preparation, sink, call_seq)
                .await
        } else {
            self.complete_stream_live(&mut request, owns_preparation, sink, call_seq)
                .await
        };
        if owns_preparation {
            request.finish_cache_request(result.is_ok());
        }
        result
    }
}

impl<T: ModelTransport> RetryingTransport<T> {
    /// Records the terminal stage with the call's settled known usage.
    fn emit_stage(&self, mut stage: CallStage, known: &KnownAttemptUsage) {
        stage.known_usage = known.record();
        self.observer.on_stage(&stage);
    }

    /// Terminal failure that will not be retried: record the stage and
    /// return the error with the settled known usage attached.
    fn finish_failed(
        &self,
        budget: &RetryBudget,
        class: Option<RetryClass>,
        call_seq: u64,
        error: AgentError,
        known: &mut KnownAttemptUsage,
    ) -> AgentError {
        if is_cancellation(&error) {
            self.emit_stage(cancelled_stage(budget, call_seq), known);
            return terminal_error(error, known);
        }
        self.emit_stage(final_stage(budget, false, class, call_seq), known);
        terminal_error(error, known)
    }

    /// Transition to a zero-breakpoint explicit payload once the bounded
    /// upfront cache-retry slots are exhausted, settling the prior preparation
    /// first so retries beyond `MAX_CACHED_RETRY_ATTEMPTS` never send unreserved
    /// breakpoints or fail with `prepared cache request attempt limit exceeded`.
    fn maybe_switch_to_uncached_retry(
        &self,
        request: &mut ModelRequest,
        owns_preparation: bool,
        next_attempt: u32,
        total_attempt_limit: u32,
    ) {
        if owns_preparation
            && request.prepared_cache.is_some()
            && next_attempt > request.cache_attempt_limit.max(1)
        {
            request.finish_cache_request(false);
            request.prepared_cache = None;
            request.cache_session = None;
            request.cache_attempt_limit = total_attempt_limit;
            let _ = self.inner.prepare_request(request);
        }
    }

    /// Live mode: forward chunks as they arrive; a retryable failure after an
    /// irreversible chunk cannot be replayed into the same sink, so it is
    /// surfaced instead of retried. Protocol-internal chunks may remain below
    /// that boundary when the sink explicitly says so.
    async fn complete_stream_live(
        &self,
        request: &mut ModelRequest,
        owns_preparation: bool,
        sink: &dyn ModelEventSink,
        call_seq: u64,
    ) -> AgentResult<ModelOutput> {
        let emitted = AtomicBool::new(false);
        let mut budget = RetryBudget::new(self.max_attempts);
        // C4 (R6): every attempt's reported usage settles into this total
        // exactly once; the final error or output carries the sum.
        let mut known = KnownAttemptUsage::default();
        loop {
            self.maybe_switch_to_uncached_retry(
                request,
                owns_preparation,
                budget.attempts,
                budget.total_attempt_limit,
            );
            let tracking = EmissionTrackingSink {
                inner: sink,
                emitted: &emitted,
            };
            match self.inner.complete_stream(request.clone(), &tracking).await {
                Ok(mut output) => {
                    self.emit_stage(final_stage(&budget, true, None, call_seq), &known);
                    if let Some(usage) = known.take_record() {
                        output.usage.add_reported(&usage);
                    }
                    stamp_attempt_usage(&mut output, budget.attempts);
                    return Ok(output);
                }
                Err(error) => {
                    known.settle_failure(&error);
                    if self.usage_policy.rejects(&error) {
                        return Err(self.finish_failed(&budget, None, call_seq, error, &mut known));
                    }
                    let Some(class) = retry_class(&error) else {
                        return Err(self.finish_failed(&budget, None, call_seq, error, &mut known));
                    };
                    if emitted.load(Ordering::Relaxed) {
                        // A stream that already emitted deltas cannot be
                        // replayed into the same sink: the live listener has
                        // no rewind, and a retry would duplicate the output.
                        return Err(self.finish_failed(
                            &budget,
                            Some(class),
                            call_seq,
                            error,
                            &mut known,
                        ));
                    }
                    let Some(reservation) = budget.reserve_retry(class) else {
                        return Err(self.finish_failed(
                            &budget,
                            Some(class),
                            call_seq,
                            error,
                            &mut known,
                        ));
                    };
                    let delay = retry_delay(
                        class,
                        &self.schedule,
                        reservation.class_retry_number,
                        &error,
                    );
                    self.observer.on_incident(&RetryIncident {
                        call_seq,
                        class,
                        attempt: reservation.next_attempt,
                        class_retry_number: reservation.class_retry_number,
                        total_attempt_limit: reservation.total_attempt_limit,
                        delay_ms: delay.as_millis().min(u64::MAX as u128) as u64,
                    });
                    log_retry(
                        reservation.next_attempt,
                        reservation.total_attempt_limit,
                        delay.as_millis().min(u64::MAX as u128) as u64,
                        &error,
                    );
                    if let Err(error) = sink
                        .on_chunk(ModelChunk::Retrying {
                            attempt: reservation.next_attempt,
                            delay_ms: delay.as_millis().min(u64::MAX as u128) as u64,
                        })
                        .await
                    {
                        // The retry notification itself failed: the call
                        // ends here, and the terminal stage records it.
                        return Err(self.finish_failed(
                            &budget,
                            Some(class),
                            call_seq,
                            error,
                            &mut known,
                        ));
                    }
                    tokio::select! {
                        _ = request.cancel.cancelled() => {
                            // W4 (V7): cancellation keeps its classification
                            // (readable through `failure_source`) while the
                            // already-settled usage travels on the same
                            // terminal error; the stage record keeps its
                            // diagnostic copy.
                            self.emit_stage(cancelled_stage(&budget, call_seq), &known);
                            return Err(terminal_error(AgentError::Cancelled, &mut known));
                        }
                        _ = tokio::time::sleep(delay) => {}
                    }
                }
            }
        }
    }

    /// Buffering mode: collect each attempt's chunks internally; only a
    /// successful attempt is forwarded to the real sink, so every retryable
    /// transport failure can replay from scratch without duplication.
    async fn complete_stream_buffered(
        &self,
        request: &mut ModelRequest,
        owns_preparation: bool,
        sink: &dyn ModelEventSink,
        call_seq: u64,
    ) -> AgentResult<ModelOutput> {
        let mut budget = RetryBudget::new(self.max_attempts);
        // C4 (R6): every attempt's reported usage settles into this total
        // exactly once; the final error or output carries the sum.
        let mut known = KnownAttemptUsage::default();
        loop {
            self.maybe_switch_to_uncached_retry(
                request,
                owns_preparation,
                budget.attempts,
                budget.total_attempt_limit,
            );
            let collected = BufferedSink::default();
            match self
                .inner
                .complete_stream(request.clone(), &collected)
                .await
            {
                Ok(mut output) => {
                    match collected.take() {
                        Ok(chunks) => {
                            for chunk in chunks {
                                if let Err(error) = sink.on_chunk(chunk).await {
                                    // Replay into the real sink failed: the
                                    // call ends here; the successful
                                    // attempt's usage is real evidence too.
                                    known.settle(&output.usage);
                                    return Err(self.finish_failed(
                                        &budget, None, call_seq, error, &mut known,
                                    ));
                                }
                            }
                        }
                        Err(error) => {
                            known.settle(&output.usage);
                            return Err(
                                self.finish_failed(&budget, None, call_seq, error, &mut known)
                            );
                        }
                    }
                    self.emit_stage(final_stage(&budget, true, None, call_seq), &known);
                    if let Some(usage) = known.take_record() {
                        output.usage.add_reported(&usage);
                    }
                    stamp_attempt_usage(&mut output, budget.attempts);
                    return Ok(output);
                }
                Err(error) => {
                    known.settle_failure(&error);
                    if self.usage_policy.rejects(&error) {
                        return Err(self.finish_failed(&budget, None, call_seq, error, &mut known));
                    }
                    let Some(class) = retry_class(&error) else {
                        return Err(self.finish_failed(&budget, None, call_seq, error, &mut known));
                    };
                    let Some(reservation) = budget.reserve_retry(class) else {
                        return Err(self.finish_failed(
                            &budget,
                            Some(class),
                            call_seq,
                            error,
                            &mut known,
                        ));
                    };
                    let delay = retry_delay(
                        class,
                        &self.schedule,
                        reservation.class_retry_number,
                        &error,
                    );
                    self.observer.on_incident(&RetryIncident {
                        call_seq,
                        class,
                        attempt: reservation.next_attempt,
                        class_retry_number: reservation.class_retry_number,
                        total_attempt_limit: reservation.total_attempt_limit,
                        delay_ms: delay.as_millis().min(u64::MAX as u128) as u64,
                    });
                    log_retry(
                        reservation.next_attempt,
                        reservation.total_attempt_limit,
                        delay.as_millis().min(u64::MAX as u128) as u64,
                        &error,
                    );
                    if let Err(error) = sink
                        .on_chunk(ModelChunk::Retrying {
                            attempt: reservation.next_attempt,
                            delay_ms: delay.as_millis().min(u64::MAX as u128) as u64,
                        })
                        .await
                    {
                        return Err(self.finish_failed(
                            &budget,
                            Some(class),
                            call_seq,
                            error,
                            &mut known,
                        ));
                    }
                    tokio::select! {
                        _ = request.cancel.cancelled() => {
                            // W4 (V7): same orthogonal settlement as the
                            // live path — classification stays a
                            // cancellation, known usage rides the error.
                            self.emit_stage(cancelled_stage(&budget, call_seq), &known);
                            return Err(terminal_error(AgentError::Cancelled, &mut known));
                        }
                        _ = tokio::time::sleep(delay) => {}
                    }
                }
            }
        }
    }
}

/// Collects one attempt's chunks for the buffering mode. The wrapper is
/// generic, so it enforces its own chunk and resident-byte limits instead of
/// assuming that every inner transport has an equivalent stream boundary.
struct BufferedSink {
    state: std::sync::Mutex<BufferedState>,
    max_chunks: usize,
    max_bytes: usize,
}

#[derive(Default)]
struct BufferedState {
    chunks: Vec<ModelChunk>,
    /// Count every chunk accepted from the inner transport. The hard chunk
    /// bound is an ingress bound and stays independent from the byte bound.
    received_chunks: usize,
    bytes: usize,
    limit_error: Option<BufferedLimitError>,
}

#[derive(Debug, Clone, Copy)]
struct BufferedLimitError {
    kind: LocalResourceLimitKind,
    observed: usize,
    limit: usize,
}

impl Default for BufferedSink {
    fn default() -> Self {
        Self::with_limits(MAX_BUFFERED_STREAM_CHUNKS, crate::DEFAULT_MAX_STREAM_BYTES)
    }
}

impl BufferedSink {
    fn with_limits(max_chunks: usize, max_bytes: usize) -> Self {
        Self {
            state: std::sync::Mutex::new(BufferedState::default()),
            max_chunks,
            max_bytes,
        }
    }

    fn take(&self) -> AgentResult<Vec<ModelChunk>> {
        let mut state = self.state.lock().expect("buffered sink poisoned");
        if let Some(error) = state.limit_error {
            return Err(buffer_limit_error(error));
        }
        Ok(std::mem::take(&mut state.chunks))
    }
}

#[async_trait]
impl ModelEventSink for BufferedSink {
    async fn on_chunk(&self, chunk: ModelChunk) -> AgentResult<()> {
        let chunk_bytes = buffered_chunk_bytes(&chunk);
        let mut state = self.state.lock().expect("buffered sink poisoned");
        if let Some(error) = state.limit_error {
            return Err(buffer_limit_error(error));
        }
        let next_chunks = state.received_chunks.saturating_add(1);
        let next_bytes = state.bytes.saturating_add(chunk_bytes);
        let limit_error = if next_chunks > self.max_chunks {
            Some(BufferedLimitError {
                kind: LocalResourceLimitKind::BufferedModelStreamChunks,
                observed: next_chunks,
                limit: self.max_chunks,
            })
        } else if next_bytes > self.max_bytes {
            Some(BufferedLimitError {
                kind: LocalResourceLimitKind::BufferedModelStreamBytes,
                observed: next_bytes,
                limit: self.max_bytes,
            })
        } else {
            None
        };
        if let Some(error) = limit_error {
            state.limit_error = Some(error);
            return Err(buffer_limit_error(error));
        }
        state.received_chunks = next_chunks;
        state.bytes = next_bytes;
        state.chunks.push(chunk);
        Ok(())
    }
}

fn buffered_chunk_bytes(chunk: &ModelChunk) -> usize {
    let inline = std::mem::size_of::<ModelChunk>();
    let dynamic = match chunk {
        ModelChunk::TextDelta { delta } => delta.capacity(),
        ModelChunk::ToolCallDelta {
            call_id,
            name,
            arguments_delta,
        } => call_id
            .capacity()
            .saturating_add(name.as_ref().map_or(0, String::capacity))
            .saturating_add(arguments_delta.capacity()),
        ModelChunk::Retrying { .. } | ModelChunk::Done => 0,
    };
    inline.saturating_add(dynamic)
}

fn buffer_limit_error(error: BufferedLimitError) -> AgentError {
    AgentError::LocalResourceLimit {
        kind: error.kind,
        observed: u64::try_from(error.observed).unwrap_or(u64::MAX),
        limit: u64::try_from(error.limit).unwrap_or(u64::MAX),
    }
}

fn stamp_attempt_usage(output: &mut ModelOutput, attempts: u32) {
    output.usage.attempts = attempts.max(1);
    output.usage.retries = output.usage.attempts.saturating_sub(1);
}

fn fully_reported_usage(error: &AgentError) -> bool {
    error
        .reported_usage()
        .is_some_and(|usage| usage.input_tokens.is_some() && usage.output_tokens.is_some())
}

#[cfg(test)]
async fn retry<T, F, Fut>(
    max_attempts: u32,
    schedule: &RetrySchedule,
    cancel: &CancellationToken,
    call_seq: u64,
    observer: &dyn RetryObserver,
    op: F,
) -> AgentResult<(T, u32, KnownAttemptUsage)>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = AgentResult<T>>,
{
    retry_with_usage_policy(
        max_attempts,
        schedule,
        cancel,
        call_seq,
        observer,
        RetryUsagePolicy::default(),
        op,
    )
    .await
}

async fn retry_with_usage_policy<T, F, Fut>(
    max_attempts: u32,
    schedule: &RetrySchedule,
    cancel: &CancellationToken,
    call_seq: u64,
    observer: &dyn RetryObserver,
    usage_policy: RetryUsagePolicy,
    mut op: F,
) -> AgentResult<(T, u32, KnownAttemptUsage)>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = AgentResult<T>>,
{
    let mut budget = RetryBudget::new(max_attempts);
    // C4 (R6): every attempt's reported usage settles into this total exactly
    // once; the final error or value carries the sum.
    let mut known = KnownAttemptUsage::default();
    loop {
        match op().await {
            Ok(value) => {
                let mut stage = final_stage(&budget, true, None, call_seq);
                stage.known_usage = known.record();
                observer.on_stage(&stage);
                return Ok((value, budget.attempts, known));
            }
            Err(error) => {
                known.settle_failure(&error);
                if usage_policy.rejects(&error) {
                    let mut stage = final_stage(&budget, false, None, call_seq);
                    stage.known_usage = known.record();
                    observer.on_stage(&stage);
                    return Err(terminal_error(error, &mut known));
                }
                let Some(class) = retry_class(&error) else {
                    if is_cancellation(&error) {
                        let mut stage = cancelled_stage(&budget, call_seq);
                        stage.known_usage = known.record();
                        observer.on_stage(&stage);
                        return Err(terminal_error(error, &mut known));
                    }
                    let mut stage = final_stage(&budget, false, None, call_seq);
                    stage.known_usage = known.record();
                    observer.on_stage(&stage);
                    return Err(terminal_error(error, &mut known));
                };
                let Some(reservation) = budget.reserve_retry(class) else {
                    let mut stage = final_stage(&budget, false, Some(class), call_seq);
                    stage.known_usage = known.record();
                    observer.on_stage(&stage);
                    return Err(terminal_error(error, &mut known));
                };
                let delay = retry_delay(class, schedule, reservation.class_retry_number, &error);
                observer.on_incident(&RetryIncident {
                    call_seq,
                    class,
                    attempt: reservation.next_attempt,
                    class_retry_number: reservation.class_retry_number,
                    total_attempt_limit: reservation.total_attempt_limit,
                    delay_ms: delay.as_millis().min(u64::MAX as u128) as u64,
                });
                log_retry(
                    reservation.next_attempt,
                    reservation.total_attempt_limit,
                    delay.as_millis().min(u64::MAX as u128) as u64,
                    &error,
                );
                tokio::select! {
                    _ = cancel.cancelled() => {
                        let mut stage = cancelled_stage(&budget, call_seq);
                        stage.known_usage = known.record();
                        observer.on_stage(&stage);
                        // W4 (V7): the known usage travels on the terminal
                        // error too, not only the observer record.
                        return Err(terminal_error(AgentError::Cancelled, &mut known));
                    }
                    _ = tokio::time::sleep(delay) => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::{ModelOutput, ModelProtocolErrorKind, ModelUsage};
    use serde_json::json;
    use std::sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    };

    #[test]
    fn aggregating_attempts_keeps_the_original_conflicting_cache_alias_witness() {
        let mut total = ModelUsage {
            input_tokens: Some(100),
            cached_input_tokens: Some(0),
            cache_accounting_invalid: true,
            cache_read_conflict: agent_contracts::CacheReadConflict::from_aliases(
                Some(0),
                Some(80),
            ),
            ..Default::default()
        };
        total.add_reported(&ModelUsage {
            input_tokens: Some(10),
            cached_input_tokens: Some(8),
            ..Default::default()
        });
        assert_eq!(total.input_tokens, Some(110));
        assert_eq!(total.cached_input_tokens, Some(8));
        assert!(total.cache_accounting_invalid);
        let witness = total.cache_read_conflict.unwrap();
        assert_eq!(
            (
                witness.details_cached_tokens,
                witness.prompt_cache_hit_tokens
            ),
            (0, 80)
        );
    }

    #[test]
    fn review_usage_envelope_preserves_server_retry_after() {
        let schedule = RetrySchedule::new(Duration::ZERO);
        let wrapped = AgentError::failed_with_usage(
            ModelUsage {
                input_tokens: Some(5),
                output_tokens: Some(1),
                ..Default::default()
            },
            AgentError::TransportRetryAfter {
                retry_after_ms: RetryAfterMillis::new(200).unwrap(),
                message: "local cooldown".into(),
            },
        );
        assert_eq!(retry_class(&wrapped), Some(RetryClass::Transport));
        assert_eq!(schedule.delay(1, &wrapped), Duration::from_millis(200));
    }

    #[test]
    fn jsonl_observer_writes_one_typed_line_per_record() {
        let dir = std::env::temp_dir().join(format!("retry-metrics-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("metrics.jsonl");
        let observer = JsonlRetryObserver::new(Some(path.clone()));
        observer.on_incident(&RetryIncident {
            call_seq: 7,
            class: RetryClass::ToolCallFormat,
            attempt: 2,
            class_retry_number: 1,
            total_attempt_limit: 7,
            delay_ms: 0,
        });
        observer.on_stage(&CallStage {
            call_seq: 7,
            attempts: 2,
            transport_retries: 0,
            format_retries: 1,
            outcome: StageOutcome::Recovered,
            known_usage: None,
        });
        let lines = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = lines.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("\"kind\":\"incident\""));
        assert!(lines[1].contains("\"kind\":\"stage\""));
        assert!(lines[1].contains("\"outcome\":\"Recovered\""));
        // The call identity rides inside the typed record, so concurrent
        // cells can attribute each line to its call.
        assert!(lines[0].contains("\"call_seq\":7"));
        assert!(lines[1].contains("\"call_seq\":7"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn jsonl_observer_never_grows_the_artifact_past_the_bound() {
        let dir = std::env::temp_dir().join(format!("retry-metrics-bound-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("metrics.jsonl");
        std::fs::write(&path, "x".repeat(MAX_RETRY_METRICS_BYTES as usize + 1)).unwrap();
        let observer = JsonlRetryObserver::new(Some(path.clone()));
        observer.on_stage(&CallStage {
            call_seq: 0,
            attempts: 1,
            transport_retries: 0,
            format_retries: 0,
            outcome: StageOutcome::Clean,
            known_usage: None,
        });
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            MAX_RETRY_METRICS_BYTES + 1,
            "a full artifact must not grow"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn jsonl_observer_without_a_path_is_a_no_op() {
        let observer = JsonlRetryObserver::new(None);
        observer.on_stage(&CallStage {
            call_seq: 0,
            attempts: 1,
            transport_retries: 0,
            format_retries: 0,
            outcome: StageOutcome::GaveUp,
            known_usage: None,
        });
        observer.on_incident(&RetryIncident {
            call_seq: 0,
            class: RetryClass::Transport,
            attempt: 1,
            class_retry_number: 1,
            total_attempt_limit: 3,
            delay_ms: 0,
        });
    }

    #[test]
    fn retry_reason_label_names_the_retried_kind() {
        assert_eq!(
            retry_reason_label(&AgentError::ModelProtocol {
                kind: ModelProtocolErrorKind::MalformedToolCall,
                message: "arguments ended early".into(),
            }),
            "malformed tool-call JSON"
        );
        assert_eq!(
            retry_reason_label(&AgentError::Transport {
                retryable: true,
                message: "connection reset".into(),
            }),
            "retryable transport error"
        );
        assert_eq!(
            retry_reason_label(&AgentError::InvalidRequest("boot".into())),
            "unexpected retryable error"
        );
    }

    #[test]
    fn retry_reason_label_reads_usage_wrappers_without_changing_retry_semantics() {
        let usage = ModelUsage {
            input_tokens: Some(39_092),
            output_tokens: Some(11_123),
            cached_input_tokens: Some(38_400),
            ..Default::default()
        };
        let cases = [
            (
                AgentError::ModelProtocol {
                    kind: ModelProtocolErrorKind::MalformedToolCall,
                    message: "synthetic tool arguments".into(),
                },
                "malformed tool-call JSON",
                Some(RetryClass::ToolCallFormat),
            ),
            (
                AgentError::Transport {
                    retryable: true,
                    message: "synthetic transport failure".into(),
                },
                "retryable transport error",
                Some(RetryClass::Transport),
            ),
            (
                AgentError::TransportRetryAfter {
                    retry_after_ms: RetryAfterMillis::new(100).unwrap(),
                    message: "synthetic rate limit".into(),
                },
                "retryable transport error",
                Some(RetryClass::Transport),
            ),
            (
                AgentError::Transport {
                    retryable: false,
                    message: "unqualified transport failure".into(),
                },
                "unexpected retryable error",
                None,
            ),
            (
                AgentError::ModelProtocol {
                    kind: ModelProtocolErrorKind::MalformedEvent,
                    message: "synthetic wire damage".into(),
                },
                "unexpected retryable error",
                None,
            ),
        ];
        for (source, expected_label, expected_class) in cases {
            let wrapped = AgentError::failed_with_usage(usage.clone(), source);
            assert_eq!(retry_class(&wrapped), expected_class);
            assert_eq!(retry_reason_label(&wrapped), expected_label);
            assert_eq!(retry_class(&wrapped), expected_class);
            assert_eq!(wrapped.reported_usage().unwrap().input_tokens, Some(39_092));
            assert_eq!(
                wrapped.reported_usage().unwrap().output_tokens,
                Some(11_123)
            );
            assert_eq!(
                wrapped.reported_usage().unwrap().cached_input_tokens,
                Some(38_400)
            );

            let outer_usage = ModelUsage {
                input_tokens: Some(7),
                output_tokens: Some(3),
                ..Default::default()
            };
            let nested = AgentError::failed_with_usage(outer_usage, wrapped);
            // The shared retry classifier peels one envelope. Improving a
            // diagnostic must not grant retries to a previously refused shape.
            assert_eq!(retry_class(&nested), None);
            assert_eq!(retry_reason_label(&nested), expected_label);
            assert_eq!(retry_class(&nested), None);
            assert_eq!(nested.reported_usage().unwrap().input_tokens, Some(7));
            assert_eq!(nested.reported_usage().unwrap().output_tokens, Some(3));
        }
    }

    #[test]
    fn retry_reason_label_keeps_format_usage_gate_and_attempt_limits() {
        let policy = RetryUsagePolicy {
            every_retry: false,
            tool_format_retry: true,
        };
        for (usage, rejected) in [
            (ModelUsage::default(), true),
            (
                ModelUsage {
                    input_tokens: Some(9),
                    ..Default::default()
                },
                true,
            ),
            (
                ModelUsage {
                    input_tokens: Some(9),
                    output_tokens: Some(2),
                    ..Default::default()
                },
                false,
            ),
        ] {
            let error = AgentError::failed_with_usage(
                usage,
                AgentError::ModelProtocol {
                    kind: ModelProtocolErrorKind::MalformedToolCall,
                    message: "synthetic format failure".into(),
                },
            );
            assert_eq!(policy.rejects(&error), rejected);
            assert_eq!(retry_reason_label(&error), "malformed tool-call JSON");
            assert_eq!(policy.rejects(&error), rejected);
            assert_eq!(retry_class(&error), Some(RetryClass::ToolCallFormat));
        }
        let mut budget = RetryBudget::new(3);
        assert_eq!(budget.format_attempt_limit, 2);
        assert_eq!(budget.total_attempt_limit, 4);
        assert!(budget.reserve_retry(RetryClass::ToolCallFormat).is_some());
        assert!(budget.reserve_retry(RetryClass::ToolCallFormat).is_none());
    }

    fn request() -> ModelRequest {
        ModelRequest {
            messages: Vec::new(),
            tools: Vec::new(),
            metadata: json!({}),
            cancel: CancellationToken::new(),
            ..Default::default()
        }
    }

    /// A recording sink, so tests can assert exactly what reached the
    /// listener (and that a retry never duplicates it).
    #[derive(Debug, Default)]
    struct RecordingSink {
        chunks: std::sync::Mutex<Vec<ModelChunk>>,
    }

    #[async_trait]
    impl ModelEventSink for RecordingSink {
        async fn on_chunk(&self, chunk: ModelChunk) -> AgentResult<()> {
            self.chunks.lock().unwrap().push(chunk);
            Ok(())
        }
    }

    /// Simulates a custom sink that publishes before discovering its own
    /// retryable delivery failure. Replay must still fail closed.
    #[derive(Debug, Default)]
    struct PublishesThenFailsSink {
        chunks: std::sync::Mutex<Vec<ModelChunk>>,
    }

    #[async_trait]
    impl ModelEventSink for PublishesThenFailsSink {
        async fn on_chunk(&self, chunk: ModelChunk) -> AgentResult<()> {
            self.chunks.lock().unwrap().push(chunk);
            Err(AgentError::Transport {
                retryable: true,
                message: "sink failed after publish".into(),
            })
        }
    }

    /// Mirrors the product sink: tool-call deltas are consumed internally and
    /// only text creates an externally visible replay boundary.
    #[derive(Debug, Default)]
    struct InternalToolDeltaSink {
        chunks: std::sync::Mutex<Vec<ModelChunk>>,
    }

    #[async_trait]
    impl ModelEventSink for InternalToolDeltaSink {
        fn creates_replay_barrier(&self, chunk: &ModelChunk) -> bool {
            matches!(chunk, ModelChunk::TextDelta { .. })
        }

        async fn on_chunk(&self, chunk: ModelChunk) -> AgentResult<()> {
            self.chunks.lock().unwrap().push(chunk);
            Ok(())
        }
    }

    struct Flaky {
        calls: Arc<AtomicU32>,
        failures_before_success: u32,
        retryable: bool,
    }

    #[async_trait]
    impl ModelTransport for Flaky {
        fn capabilities(&self) -> ModelCapabilities {
            ModelCapabilities::default()
        }

        async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if call <= self.failures_before_success {
                return Err(AgentError::Transport {
                    retryable: self.retryable,
                    message: "boom".into(),
                });
            }
            Ok(ModelOutput {
                content: "ok".into(),
                tool_calls: Vec::new(),
                usage: ModelUsage::default(),
                response_state: None,
            })
        }
    }

    #[tokio::test]
    async fn usage_guard_refuses_unknown_and_partial_attempts_but_keeps_known_retry() {
        struct FailOnce {
            calls: Arc<AtomicU32>,
            usage: Option<ModelUsage>,
        }
        #[async_trait]
        impl ModelTransport for FailOnce {
            fn capabilities(&self) -> ModelCapabilities {
                ModelCapabilities::default()
            }
            async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
                if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    let error = AgentError::Transport {
                        retryable: true,
                        message: "synthetic accepted request lost its final stream".into(),
                    };
                    return Err(match &self.usage {
                        Some(usage) => AgentError::failed_with_usage(usage.clone(), error),
                        None => error,
                    });
                }
                Ok(ModelOutput {
                    content: "known retry completed".into(),
                    tool_calls: Vec::new(),
                    usage: ModelUsage {
                        input_tokens: Some(1),
                        output_tokens: Some(1),
                        ..ModelUsage::default()
                    },
                    response_state: None,
                })
            }
        }
        for usage in [
            None,
            Some(ModelUsage {
                input_tokens: Some(3),
                output_tokens: None,
                ..ModelUsage::default()
            }),
            Some(ModelUsage {
                input_tokens: Some(3),
                output_tokens: Some(1),
                ..ModelUsage::default()
            }),
        ] {
            let fully_known = usage
                .as_ref()
                .is_some_and(|u| u.input_tokens.is_some() && u.output_tokens.is_some());
            let calls = Arc::new(AtomicU32::new(0));
            let transport = RetryingTransport::new(
                FailOnce {
                    calls: calls.clone(),
                    usage,
                },
                3,
                Duration::from_millis(1),
            )
            .with_require_reported_usage_for_retry(true);
            let result = transport.complete(request()).await;
            assert_eq!(result.is_ok(), fully_known);
            assert_eq!(
                calls.load(Ordering::SeqCst),
                if fully_known { 2 } else { 1 }
            );
            if fully_known {
                assert_eq!(result.unwrap().usage.input_tokens, Some(4));
            }
        }
    }

    /// COST-7 (R3-12): a failed attempt whose usage the provider already
    /// reported keeps that evidence when the retry loop gives up — the
    /// final plain failure does not downgrade it to unknown.
    #[tokio::test]
    async fn give_up_keeps_the_earlier_attempts_reported_usage() {
        struct UsageThenFail {
            calls: Arc<AtomicU32>,
        }
        #[async_trait]
        impl ModelTransport for UsageThenFail {
            fn capabilities(&self) -> ModelCapabilities {
                ModelCapabilities::default()
            }
            async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
                let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
                if call == 1 {
                    return Err(AgentError::failed_with_usage(
                        ModelUsage {
                            input_tokens: Some(90),
                            output_tokens: Some(30),
                            attempts: 1,
                            ..ModelUsage::default()
                        },
                        AgentError::Transport {
                            retryable: true,
                            message: "stream dropped after the usage frame".into(),
                        },
                    ));
                }
                Err(AgentError::Transport {
                    retryable: true,
                    message: "link gone".into(),
                })
            }
        }
        let calls = Arc::new(AtomicU32::new(0));
        let transport = RetryingTransport::new(
            UsageThenFail {
                calls: calls.clone(),
            },
            2,
            Duration::from_millis(1),
        );
        let error = transport.complete(request()).await.unwrap_err();
        let usage = error
            .reported_usage()
            .expect("the known usage must survive the give-up");
        assert_eq!(usage.input_tokens, Some(90));
        assert_eq!(usage.output_tokens, Some(30));
        // The original failure semantics stay readable through the wrapper.
        assert!(matches!(
            error.failure_source(),
            AgentError::Transport { .. }
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 2, "both attempts ran");
    }

    /// COST-7 (R3-12): a usage-wrapped TRANSPORT failure stays retryable —
    /// classification looks through the wrapper, so the known usage does
    /// not turn a retryable outage into a terminal one.
    #[tokio::test]
    async fn a_usage_wrapped_transport_failure_stays_retryable() {
        struct UsageFailOnce {
            calls: Arc<AtomicU32>,
        }
        #[async_trait]
        impl ModelTransport for UsageFailOnce {
            fn capabilities(&self) -> ModelCapabilities {
                ModelCapabilities::default()
            }
            async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
                if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Err(AgentError::failed_with_usage(
                        ModelUsage {
                            input_tokens: Some(40),
                            ..ModelUsage::default()
                        },
                        AgentError::Transport {
                            retryable: true,
                            message: "retryable with usage".into(),
                        },
                    ));
                }
                Ok(ModelOutput {
                    content: "recovered".into(),
                    tool_calls: Vec::new(),
                    usage: ModelUsage {
                        input_tokens: Some(10),
                        output_tokens: Some(2),
                        attempts: 1,
                        ..ModelUsage::default()
                    },
                    response_state: None,
                })
            }
        }
        let calls = Arc::new(AtomicU32::new(0));
        let transport = RetryingTransport::new(
            UsageFailOnce {
                calls: calls.clone(),
            },
            3,
            Duration::from_millis(1),
        );
        let output = transport.complete(request()).await.unwrap();
        assert_eq!(output.content, "recovered");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        // C4 (R6): the failed attempt's reported counters ride on the
        // successful round's usage — known values are not lost and each
        // attempt is counted exactly once (40 + 10, not 40 + 10 + 40).
        assert_eq!(output.usage.input_tokens, Some(50));
        assert_eq!(output.usage.output_tokens, Some(2));
        assert_eq!(output.usage.attempts, 2);
    }

    /// C4 (R6) fixture: attempt 1 fails retryable with reported usage; the
    /// next attempt succeeds with its own counters.
    struct UsageThenSucceed {
        calls: Arc<AtomicU32>,
    }

    #[async_trait]
    impl ModelTransport for UsageThenSucceed {
        fn capabilities(&self) -> ModelCapabilities {
            ModelCapabilities::default()
        }
        async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
            unreachable!("streaming model should be driven through complete_stream")
        }
        async fn complete_stream(
            &self,
            _request: ModelRequest,
            sink: &dyn ModelEventSink,
        ) -> AgentResult<ModelOutput> {
            if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                return Err(AgentError::failed_with_usage(
                    ModelUsage {
                        input_tokens: Some(90),
                        output_tokens: Some(30),
                        cached_input_tokens: Some(60),
                        ..ModelUsage::default()
                    },
                    AgentError::Transport {
                        retryable: true,
                        message: "stream dropped after the usage frame".into(),
                    },
                ));
            }
            sink.on_chunk(ModelChunk::Done).await?;
            Ok(ModelOutput {
                content: "ok".into(),
                tool_calls: Vec::new(),
                usage: ModelUsage {
                    input_tokens: Some(10),
                    output_tokens: Some(2),
                    ..ModelUsage::default()
                },
                response_state: None,
            })
        }
    }

    /// C4 (R6) fixture: complete()-path transport whose first
    /// `fail_with_usage` attempts fail retryable WITH a usage report and any
    /// further attempt fails usage-less.
    struct UsageFailures {
        calls: Arc<AtomicU32>,
        fail_with_usage: u32,
    }

    #[async_trait]
    impl ModelTransport for UsageFailures {
        fn capabilities(&self) -> ModelCapabilities {
            ModelCapabilities::default()
        }
        async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            let reported: Option<ModelUsage> = match (call, self.fail_with_usage) {
                (1, 1) | (1, 2) => Some(ModelUsage {
                    input_tokens: Some(90),
                    output_tokens: Some(30),
                    ..ModelUsage::default()
                }),
                (2, 2) => Some(ModelUsage {
                    input_tokens: Some(40),
                    output_tokens: Some(5),
                    ..ModelUsage::default()
                }),
                _ => None,
            };
            match reported {
                Some(usage) => Err(AgentError::failed_with_usage(
                    usage,
                    AgentError::Transport {
                        retryable: true,
                        message: format!("attempt {call} dropped"),
                    },
                )),
                None => Err(AgentError::Transport {
                    retryable: true,
                    message: "link gone".into(),
                }),
            }
        }
        async fn complete_stream(
            &self,
            _request: ModelRequest,
            _sink: &dyn ModelEventSink,
        ) -> AgentResult<ModelOutput> {
            unreachable!("the complete()-path fixture is driven through complete")
        }
    }

    /// C4 (R6) fixture: streaming variant of [`UsageFailures`] — the first
    /// `fail_with_usage` stream attempts fail retryable WITH a usage report,
    /// any further attempt fails usage-less.
    struct UsageStreamFailures {
        calls: Arc<AtomicU32>,
        fail_with_usage: u32,
    }

    #[async_trait]
    impl ModelTransport for UsageStreamFailures {
        fn capabilities(&self) -> ModelCapabilities {
            ModelCapabilities::default()
        }
        async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
            unreachable!("streaming model should be driven through complete_stream")
        }
        async fn complete_stream(
            &self,
            _request: ModelRequest,
            _sink: &dyn ModelEventSink,
        ) -> AgentResult<ModelOutput> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            let reported: Option<ModelUsage> = match (call, self.fail_with_usage) {
                (1, _) => Some(ModelUsage {
                    input_tokens: Some(90),
                    output_tokens: Some(30),
                    ..ModelUsage::default()
                }),
                _ => None,
            };
            match reported {
                Some(usage) => Err(AgentError::failed_with_usage(
                    usage,
                    AgentError::Transport {
                        retryable: true,
                        message: format!("stream attempt {call} dropped"),
                    },
                )),
                None => Err(AgentError::Transport {
                    retryable: true,
                    message: "link gone".into(),
                }),
            }
        }
    }

    /// C4 (R6) stop condition — failure-with-usage → success: the known
    /// counters of the failed attempt survive into the returned output, in
    /// both streaming modes, and the successful attempt adds on top of them.
    #[tokio::test]
    async fn a_usage_reported_before_success_is_kept_and_counted_once() {
        let calls = Arc::new(AtomicU32::new(0));
        let live = RetryingTransport::new(
            UsageThenSucceed {
                calls: calls.clone(),
            },
            3,
            Duration::from_millis(1),
        )
        .with_jitter(|delay, _| delay);
        let output = live
            .complete_stream(request(), &RecordingSink::default())
            .await
            .unwrap();
        assert_eq!(output.content, "ok");
        assert_eq!(output.usage.input_tokens, Some(100));
        assert_eq!(output.usage.output_tokens, Some(32));
        assert_eq!(output.usage.cached_input_tokens, Some(60));
        assert_eq!(output.usage.attempts, 2);

        let calls = Arc::new(AtomicU32::new(0));
        let buffered = RetryingTransport::new_buffering(
            UsageThenSucceed { calls },
            3,
            Duration::from_millis(1),
        )
        .with_jitter(|delay, _| delay);
        let output = buffered
            .complete_stream(request(), &RecordingSink::default())
            .await
            .unwrap();
        assert_eq!(output.usage.input_tokens, Some(100));
        assert_eq!(output.usage.output_tokens, Some(32));
        assert_eq!(output.usage.cached_input_tokens, Some(60));
        assert_eq!(output.usage.attempts, 2);
    }

    /// C4 (R6) stop condition — two failure-with-usage attempts → give-up:
    /// the final error carries the SUM of every attempt that reported, each
    /// settled exactly once, with the original failure class still readable
    /// through `failure_source` (no wrapper nesting).
    #[tokio::test]
    async fn two_usage_reporting_failures_sum_exactly_once_on_give_up() {
        // Two usage-reporting failures, then a usage-less final failure.
        let calls = Arc::new(AtomicU32::new(0));
        let transport = RetryingTransport::new(
            UsageFailures {
                calls: calls.clone(),
                fail_with_usage: 2,
            },
            3,
            Duration::from_millis(1),
        );
        let error = transport.complete(request()).await.unwrap_err();
        let usage = error
            .reported_usage()
            .expect("both reported attempts must survive the give-up");
        assert_eq!(usage.input_tokens, Some(130), "90 + 40, each settled once");
        assert_eq!(usage.output_tokens, Some(35), "30 + 5, each settled once");
        assert!(
            matches!(
                error.failure_source(),
                AgentError::Transport {
                    retryable: true,
                    ..
                }
            ),
            "the original failure stays readable: {error:?}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 3);

        // The final failing attempt itself reports usage: its counters merge
        // with the earlier ones instead of replacing them.
        let calls = Arc::new(AtomicU32::new(0));
        let transport = RetryingTransport::new(
            UsageFailures {
                calls: calls.clone(),
                fail_with_usage: 2,
            },
            2,
            Duration::from_millis(1),
        );
        let error = transport.complete(request()).await.unwrap_err();
        let usage = error.reported_usage().unwrap();
        assert_eq!(usage.input_tokens, Some(130));
        assert_eq!(usage.output_tokens, Some(35));
        assert!(matches!(
            error.failure_source(),
            AgentError::Transport {
                retryable: true,
                ..
            }
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    /// C4 (R6)/W4 (V7) stop condition — cancel after usage: the
    /// classification stays a cancellation (readable through
    /// `failure_source` so hosts keep running their barrier on it) and the
    /// known counters travel BOTH on the terminal error and the stage
    /// record.
    #[tokio::test]
    async fn cancel_after_a_reported_usage_keeps_the_cancel_class_and_both_records() {
        struct UsageThenPending {
            calls: Arc<AtomicU32>,
        }
        #[async_trait]
        impl ModelTransport for UsageThenPending {
            fn capabilities(&self) -> ModelCapabilities {
                ModelCapabilities::default()
            }
            async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
                unreachable!("streaming model should be driven through complete_stream")
            }
            async fn complete_stream(
                &self,
                _request: ModelRequest,
                _sink: &dyn ModelEventSink,
            ) -> AgentResult<ModelOutput> {
                if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Err(AgentError::failed_with_usage(
                        ModelUsage {
                            input_tokens: Some(90),
                            output_tokens: Some(30),
                            ..ModelUsage::default()
                        },
                        AgentError::Transport {
                            retryable: true,
                            message: "stream dropped".into(),
                        },
                    ));
                }
                std::future::pending::<()>().await;
                unreachable!("the pending attempt never resolves")
            }
        }
        let calls = Arc::new(AtomicU32::new(0));
        let observer = Arc::new(RecordingObserver::default());
        let transport =
            RetryingTransport::new(UsageThenPending { calls }, 3, Duration::from_secs(60))
                .with_observer(observer.clone());
        let token = CancellationToken::new();
        let mut request = request();
        request.cancel = token.clone();
        let run = tokio::spawn(async move {
            transport
                .complete_stream(request, &RecordingSink::default())
                .await
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        token.cancel();
        let error = tokio::time::timeout(Duration::from_secs(1), run)
            .await
            .expect("cancellation must abort the wait")
            .expect("retry task panicked")
            .unwrap_err();
        assert!(
            matches!(error.failure_source(), AgentError::Cancelled),
            "cancellation must keep its classification: {error:?}"
        );
        assert!(
            error.reported_usage().is_some(),
            "W4: the known usage must also travel on the error: {error:?}"
        );
        let stages = observer.stages.lock().unwrap();
        let stage = stages.last().unwrap();
        assert_eq!(stage.outcome, StageOutcome::Cancelled);
        let usage = stage
            .known_usage
            .as_ref()
            .expect("the reported usage must stay on the stage record");
        assert_eq!(usage.input_tokens, Some(90));
        assert_eq!(usage.output_tokens, Some(30));
    }

    /// C4 (R6)/W4 (V7): a cancellation DURING a streaming attempt (the
    /// provider reported usage frames and then the request was cancelled)
    /// keeps its cancellation classification through the settled error, and
    /// its reported counters join the error and the stage record together
    /// with the earlier attempt's.
    #[tokio::test]
    async fn a_mid_stream_cancellation_keeps_the_class_and_the_settled_usage() {
        struct UsageThenCancelMidStream {
            calls: Arc<AtomicU32>,
        }
        #[async_trait]
        impl ModelTransport for UsageThenCancelMidStream {
            fn capabilities(&self) -> ModelCapabilities {
                ModelCapabilities::default()
            }
            async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
                unreachable!("streaming model should be driven through complete_stream")
            }
            async fn complete_stream(
                &self,
                _request: ModelRequest,
                _sink: &dyn ModelEventSink,
            ) -> AgentResult<ModelOutput> {
                let call = self.calls.fetch_add(1, Ordering::SeqCst);
                if call == 0 {
                    return Err(AgentError::failed_with_usage(
                        ModelUsage {
                            input_tokens: Some(90),
                            output_tokens: Some(30),
                            ..ModelUsage::default()
                        },
                        AgentError::Transport {
                            retryable: true,
                            message: "stream dropped".into(),
                        },
                    ));
                }
                Err(AgentError::failed_with_usage(
                    ModelUsage {
                        input_tokens: Some(7),
                        output_tokens: Some(3),
                        ..ModelUsage::default()
                    },
                    AgentError::Cancelled,
                ))
            }
        }
        let calls = Arc::new(AtomicU32::new(0));
        let observer = Arc::new(RecordingObserver::default());
        let transport = RetryingTransport::new(
            UsageThenCancelMidStream { calls },
            3,
            Duration::from_millis(1),
        )
        .with_jitter(|delay, _| delay)
        .with_observer(observer.clone());
        let error = transport
            .complete_stream(request(), &RecordingSink::default())
            .await
            .unwrap_err();
        assert!(
            matches!(error.failure_source(), AgentError::Cancelled),
            "the cancellation must keep its classification: {error:?}"
        );
        let error_usage = error
            .reported_usage()
            .expect("W4: the merged counters must travel on the error");
        assert_eq!(error_usage.input_tokens, Some(97), "90 + 7");
        assert_eq!(error_usage.output_tokens, Some(33), "30 + 3");
        let stages = observer.stages.lock().unwrap();
        let stage = stages.last().unwrap();
        assert_eq!(stage.outcome, StageOutcome::Cancelled);
        let usage = stage.known_usage.as_ref().unwrap();
        assert_eq!(usage.input_tokens, Some(97), "90 + 7");
        assert_eq!(usage.output_tokens, Some(33), "30 + 3");
    }

    /// W4 (V7): a backoff cancel after an attempt already reported usage
    /// keeps the counters on the returned error through the shared usage
    /// envelope, while the failure semantics stay readable as a plain
    /// cancellation through `failure_source` — classification and evidence
    /// travel orthogonally, so no consumer has to lose one to keep the
    /// other. A usage-less cancel keeps the bare variant (compat).
    #[tokio::test]
    async fn a_backoff_cancel_carries_the_known_usage_on_the_error() {
        struct UsageThenBackoff {
            calls: Arc<AtomicU32>,
        }
        #[async_trait]
        impl ModelTransport for UsageThenBackoff {
            fn capabilities(&self) -> ModelCapabilities {
                ModelCapabilities::default()
            }
            async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
                unreachable!("streaming model should be driven through complete_stream")
            }
            async fn complete_stream(
                &self,
                _request: ModelRequest,
                _sink: &dyn ModelEventSink,
            ) -> AgentResult<ModelOutput> {
                assert_eq!(
                    self.calls.fetch_add(1, Ordering::SeqCst) + 1,
                    1,
                    "the unexecuted retry must never run"
                );
                Err(AgentError::failed_with_usage(
                    ModelUsage {
                        input_tokens: Some(90),
                        output_tokens: Some(30),
                        ..ModelUsage::default()
                    },
                    AgentError::Transport {
                        retryable: true,
                        message: "stream dropped".into(),
                    },
                ))
            }
        }
        let calls = Arc::new(AtomicU32::new(0));
        let observer = Arc::new(RecordingObserver::default());
        let transport = RetryingTransport::new(
            UsageThenBackoff {
                calls: calls.clone(),
            },
            3,
            Duration::from_secs(60),
        )
        .with_observer(observer.clone());
        let token = CancellationToken::new();
        let mut request = request();
        request.cancel = token.clone();
        let run = tokio::spawn(async move {
            transport
                .complete_stream(request, &RecordingSink::default())
                .await
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        token.cancel();
        let error = tokio::time::timeout(Duration::from_secs(1), run)
            .await
            .expect("cancellation must abort the wait")
            .expect("retry task panicked")
            .unwrap_err();
        // The classification stays a cancellation, read through the wrapper.
        assert!(
            matches!(error.failure_source(), AgentError::Cancelled),
            "the settled error must stay a cancellation: {error:?}"
        );
        // The known usage survives ON the error — the formal channel, not
        // only the optional observer artifact.
        let usage = error
            .reported_usage()
            .expect("the reported usage must travel with the cancellation");
        assert_eq!(usage.input_tokens, Some(90));
        assert_eq!(usage.output_tokens, Some(30));
        // The diagnostic copy still carries the same evidence.
        let stages = observer.stages.lock().unwrap();
        assert_eq!(stages.last().unwrap().outcome, StageOutcome::Cancelled);
        assert_eq!(
            stages
                .last()
                .unwrap()
                .known_usage
                .as_ref()
                .map(|usage| usage.input_tokens),
            Some(Some(90))
        );
        // The unexecuted retry never ran: no invented second attempt.
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    /// C4 (R6) stop condition — sink failure: the retry notification failing
    /// (live) and the successful replay failing (buffered) both keep the
    /// already-reported usage of every attempt on the terminal error.
    #[tokio::test]
    async fn a_sink_failure_keeps_the_reported_usage_of_every_attempt() {
        #[derive(Default)]
        struct RetryingFailsSink {
            chunks: std::sync::Mutex<Vec<ModelChunk>>,
        }
        #[async_trait]
        impl ModelEventSink for RetryingFailsSink {
            async fn on_chunk(&self, chunk: ModelChunk) -> AgentResult<()> {
                let is_retrying = matches!(chunk, ModelChunk::Retrying { .. });
                self.chunks.lock().unwrap().push(chunk);
                if is_retrying {
                    return Err(AgentError::Transport {
                        retryable: true,
                        message: "sink died at the retry notice".into(),
                    });
                }
                Ok(())
            }
        }

        // Live mode: the retry notification itself fails after attempt 1
        // already reported usage.
        let calls = Arc::new(AtomicU32::new(0));
        let observer = Arc::new(RecordingObserver::default());
        let transport = RetryingTransport::new(
            UsageStreamFailures {
                calls: calls.clone(),
                fail_with_usage: 1,
            },
            5,
            Duration::from_millis(1),
        )
        .with_jitter(|delay, _| delay)
        .with_observer(observer.clone());
        let error = transport
            .complete_stream(request(), &RetryingFailsSink::default())
            .await
            .unwrap_err();
        let usage = error
            .reported_usage()
            .expect("the known usage must survive");
        assert_eq!(usage.input_tokens, Some(90));
        assert_eq!(usage.output_tokens, Some(30));
        let stage = observer.stages.lock().unwrap().last().unwrap().clone();
        assert_eq!(stage.outcome, StageOutcome::GaveUp);
        assert_eq!(stage.known_usage.map(|u| u.input_tokens), Some(Some(90)));

        // Buffered mode: attempt 1 reported usage, attempt 2 succeeded but
        // the replay into the real sink failed — both attempts' counters are
        // kept (90 + 10 / 30 + 2), exactly once each. The sink tolerates the
        // Retrying notice and fails on the replayed content.
        #[derive(Default)]
        struct ReplayFailsSink;
        #[async_trait]
        impl ModelEventSink for ReplayFailsSink {
            async fn on_chunk(&self, chunk: ModelChunk) -> AgentResult<()> {
                if matches!(chunk, ModelChunk::Retrying { .. }) {
                    return Ok(());
                }
                Err(AgentError::Transport {
                    retryable: true,
                    message: "replay failed".into(),
                })
            }
        }
        let calls = Arc::new(AtomicU32::new(0));
        let observer = Arc::new(RecordingObserver::default());
        let transport = RetryingTransport::new_buffering(
            UsageThenSucceed { calls },
            5,
            Duration::from_millis(1),
        )
        .with_jitter(|delay, _| delay)
        .with_observer(observer.clone());
        let error = transport
            .complete_stream(request(), &ReplayFailsSink)
            .await
            .unwrap_err();
        let usage = error.reported_usage().expect("both attempts must survive");
        assert_eq!(usage.input_tokens, Some(100));
        assert_eq!(usage.output_tokens, Some(32));
        let stage = observer.stages.lock().unwrap().last().unwrap().clone();
        assert_eq!(stage.known_usage.map(|u| u.output_tokens), Some(Some(32)));
    }

    /// C4 (R6): a give-up where NO attempt reported anything stays a plain
    /// typed error with no usage envelope — unknown is never manufactured.
    #[tokio::test]
    async fn a_give_up_without_any_reported_usage_stays_unknown() {
        let calls = Arc::new(AtomicU32::new(0));
        let observer = Arc::new(RecordingObserver::default());
        let inner = Flaky {
            calls: calls.clone(),
            failures_before_success: 100,
            retryable: true,
        };
        let transport = RetryingTransport::new(inner, 2, Duration::from_millis(1))
            .with_observer(observer.clone());
        let error = transport.complete(request()).await.unwrap_err();
        assert!(
            error.reported_usage().is_none(),
            "no report means no envelope: {error:?}"
        );
        let stages = observer.stages.lock().unwrap();
        assert_eq!(stages.last().unwrap().outcome, StageOutcome::GaveUp);
        assert!(stages.last().unwrap().known_usage.is_none());
    }

    #[tokio::test]
    async fn retries_retryable_errors_with_backoff() {
        let calls = Arc::new(AtomicU32::new(0));
        let inner = Flaky {
            calls: calls.clone(),
            failures_before_success: 2,
            retryable: true,
        };
        let transport = RetryingTransport::new(inner, 5, Duration::from_millis(1));
        let output = transport.complete(request()).await.unwrap();
        assert_eq!(output.content, "ok");
        assert_eq!(calls.load(Ordering::SeqCst), 3, "2 failures then success");
        assert_eq!(output.usage.attempts, 3);
        assert_eq!(output.usage.retries, 2);
    }

    #[tokio::test]
    async fn gives_up_after_max_attempts() {
        let calls = Arc::new(AtomicU32::new(0));
        let inner = Flaky {
            calls: calls.clone(),
            failures_before_success: 100,
            retryable: true,
        };
        let transport = RetryingTransport::new(inner, 3, Duration::from_millis(1));
        let error = transport.complete(request()).await.unwrap_err();
        assert!(matches!(
            error,
            AgentError::Transport {
                retryable: true,
                ..
            }
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn does_not_retry_non_retryable_errors() {
        let calls = Arc::new(AtomicU32::new(0));
        let inner = Flaky {
            calls: calls.clone(),
            failures_before_success: 100,
            retryable: false,
        };
        let transport = RetryingTransport::new(inner, 5, Duration::from_millis(1));
        let error = transport.complete(request()).await.unwrap_err();
        assert!(matches!(
            error,
            AgentError::Transport {
                retryable: false,
                ..
            }
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    /// Fails with a transport error *after* emitting one delta on the first
    /// call; succeeds on the second.
    struct EmitsThenFails {
        calls: Arc<AtomicU32>,
        retryable: bool,
    }

    #[async_trait]
    impl ModelTransport for EmitsThenFails {
        fn capabilities(&self) -> ModelCapabilities {
            ModelCapabilities::default()
        }
        async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
            unreachable!("streaming model should be driven through complete_stream")
        }
        async fn complete_stream(
            &self,
            _request: ModelRequest,
            sink: &dyn ModelEventSink,
        ) -> AgentResult<ModelOutput> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if call == 1 {
                sink.on_chunk(ModelChunk::TextDelta {
                    delta: "partial".into(),
                })
                .await?;
                return Err(AgentError::Transport {
                    retryable: self.retryable,
                    message: "stream broke".into(),
                });
            }
            sink.on_chunk(ModelChunk::Done).await?;
            Ok(ModelOutput {
                content: "full".into(),
                tool_calls: Vec::new(),
                usage: ModelUsage::default(),
                response_state: None,
            })
        }
    }

    /// Always emits one delta, then fails with a retryable transport error.
    struct AlwaysFailingStream {
        calls: Arc<AtomicU32>,
    }

    #[async_trait]
    impl ModelTransport for AlwaysFailingStream {
        fn capabilities(&self) -> ModelCapabilities {
            ModelCapabilities::default()
        }
        async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
            unreachable!("streaming model should be driven through complete_stream")
        }
        async fn complete_stream(
            &self,
            _request: ModelRequest,
            sink: &dyn ModelEventSink,
        ) -> AgentResult<ModelOutput> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            sink.on_chunk(ModelChunk::TextDelta {
                delta: "partial".into(),
            })
            .await?;
            Err(AgentError::Transport {
                retryable: true,
                message: "connection reset".into(),
            })
        }
    }

    #[tokio::test]
    async fn stream_that_failed_after_emitting_is_not_retried() {
        let calls = Arc::new(AtomicU32::new(0));
        let inner = EmitsThenFails {
            calls: calls.clone(),
            retryable: true,
        };
        let transport = RetryingTransport::new(inner, 5, Duration::from_millis(1));
        let sink = RecordingSink::default();

        let error = transport
            .complete_stream(request(), &sink)
            .await
            .unwrap_err();
        assert!(
            matches!(
                &error,
                AgentError::Transport {
                    retryable: true,
                    ..
                }
            ),
            "the stream failure must surface, got: {error}"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "a stream that already emitted must not be replayed"
        );
        let chunks = sink.chunks.lock().unwrap();
        assert_eq!(
            &chunks[..],
            &[ModelChunk::TextDelta {
                delta: "partial".into()
            }],
            "the listener must see exactly the first attempt's output"
        );
    }

    /// Fails with a retryable error before emitting anything; succeeds on the
    /// second call — this is the retryable shape.
    struct FlakyStream {
        calls: Arc<AtomicU32>,
    }

    #[async_trait]
    impl ModelTransport for FlakyStream {
        fn capabilities(&self) -> ModelCapabilities {
            ModelCapabilities::default()
        }
        async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
            unreachable!("streaming model should be driven through complete_stream")
        }
        async fn complete_stream(
            &self,
            _request: ModelRequest,
            sink: &dyn ModelEventSink,
        ) -> AgentResult<ModelOutput> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if call == 1 {
                return Err(AgentError::Transport {
                    retryable: true,
                    message: "connection reset".into(),
                });
            }
            sink.on_chunk(ModelChunk::TextDelta {
                delta: "hello".into(),
            })
            .await?;
            sink.on_chunk(ModelChunk::Done).await?;
            Ok(ModelOutput {
                content: "hello".into(),
                tool_calls: Vec::new(),
                usage: ModelUsage::default(),
                response_state: None,
            })
        }
    }

    #[tokio::test]
    async fn stream_failure_before_any_delta_is_retried() {
        let calls = Arc::new(AtomicU32::new(0));
        let inner = FlakyStream {
            calls: calls.clone(),
        };
        let transport = RetryingTransport::new(inner, 5, Duration::from_millis(1))
            .with_jitter(|delay, _| delay);
        let sink = RecordingSink::default();

        let output = transport.complete_stream(request(), &sink).await.unwrap();
        assert_eq!(output.content, "hello");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(output.usage.attempts, 2);
        assert_eq!(output.usage.retries, 1);
        let chunks = sink.chunks.lock().unwrap();
        assert_eq!(
            &chunks[..],
            &[
                ModelChunk::Retrying {
                    attempt: 2,
                    delay_ms: 1,
                },
                ModelChunk::TextDelta {
                    delta: "hello".into()
                },
                ModelChunk::Done,
            ],
            "the listener sees retry progress and exactly one stream's output"
        );
    }

    /// Buffering mode exists for outcome-measuring harnesses: a mid-stream
    /// retryable failure replays from scratch and only the successful
    /// attempt reaches the real sink.
    #[tokio::test]
    async fn buffering_mode_replays_after_midstream_failure() {
        let calls = Arc::new(AtomicU32::new(0));
        let inner = EmitsThenFails {
            calls: calls.clone(),
            retryable: true,
        };
        let transport = RetryingTransport::new_buffering(inner, 5, Duration::from_millis(1))
            .with_jitter(|delay, _| delay);
        let sink = RecordingSink::default();

        let output = transport.complete_stream(request(), &sink).await.unwrap();
        assert_eq!(output.content, "full");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "one replay after the break"
        );
        assert_eq!(output.usage.attempts, 2);
        assert_eq!(output.usage.retries, 1);
        let chunks = sink.chunks.lock().unwrap();
        assert_eq!(
            &chunks[..],
            &[
                ModelChunk::Retrying {
                    attempt: 2,
                    delay_ms: 1,
                },
                ModelChunk::Done,
            ],
            "the listener sees retry progress and only the successful attempt"
        );
    }

    #[tokio::test]
    async fn buffering_mode_surfaces_non_retryable_immediately() {
        let calls = Arc::new(AtomicU32::new(0));
        let inner = EmitsThenFails {
            calls: calls.clone(),
            retryable: false,
        };
        let transport = RetryingTransport::new_buffering(inner, 5, Duration::from_millis(1));
        let sink = RecordingSink::default();

        let error = transport
            .complete_stream(request(), &sink)
            .await
            .unwrap_err();
        assert!(
            matches!(
                &error,
                AgentError::Transport {
                    retryable: false,
                    ..
                }
            ),
            "the non-retryable failure must surface, got: {error}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(
            sink.chunks.lock().unwrap().is_empty(),
            "buffered output must not leak to the listener on failure"
        );
    }

    /// Fails the first attempt with malformed tool-call argument JSON (model
    /// output noise) after emitting one delta; succeeds on the second.
    struct EmitsThenMalformedCall {
        calls: Arc<AtomicU32>,
    }

    #[async_trait]
    impl ModelTransport for EmitsThenMalformedCall {
        fn capabilities(&self) -> ModelCapabilities {
            ModelCapabilities::default()
        }
        async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
            unreachable!("streaming model should be driven through complete_stream")
        }
        async fn complete_stream(
            &self,
            _request: ModelRequest,
            sink: &dyn ModelEventSink,
        ) -> AgentResult<ModelOutput> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if call == 1 {
                sink.on_chunk(ModelChunk::ToolCallDelta {
                    call_id: "call-1".into(),
                    name: Some("fs_read".into()),
                    arguments_delta: "{\"path\": \"src".into(),
                })
                .await?;
                return Err(AgentError::ModelProtocol {
                    kind: ModelProtocolErrorKind::MalformedToolCall,
                    message: "EOF while parsing a list at line 1 column 10526".into(),
                });
            }
            sink.on_chunk(ModelChunk::Done).await?;
            Ok(ModelOutput {
                content: String::new(),
                tool_calls: vec![agent_contracts::ToolCall {
                    id: "call-1".into(),
                    name: "fs.read".into(),
                    arguments: json!({"path": "src/lib.rs"}),
                }],
                usage: ModelUsage::default(),
                response_state: None,
            })
        }
    }

    #[tokio::test]
    async fn buffering_mode_retries_malformed_tool_call_arguments_from_scratch() {
        let calls = Arc::new(AtomicU32::new(0));
        let inner = EmitsThenMalformedCall {
            calls: calls.clone(),
        };
        let transport = RetryingTransport::new_buffering(inner, 3, Duration::from_millis(1))
            .with_jitter(|delay, _| delay);
        let sink = RecordingSink::default();

        let output = transport.complete_stream(request(), &sink).await.unwrap();
        assert_eq!(output.tool_calls.len(), 1);
        assert_eq!(output.tool_calls[0].name, "fs.read");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "one replay after the malformed call"
        );
        assert_eq!(output.usage.attempts, 2);
        assert_eq!(output.usage.retries, 1);
        let chunks = sink.chunks.lock().unwrap();
        assert!(
            !chunks
                .iter()
                .any(|chunk| matches!(chunk, ModelChunk::ToolCallDelta { .. })),
            "the rejected attempt's deltas must not reach the sink"
        );
        assert!(chunks.contains(&ModelChunk::Done));
    }

    #[tokio::test]
    async fn live_mode_retries_malformed_internal_tool_deltas_before_publication() {
        let calls = Arc::new(AtomicU32::new(0));
        let inner = EmitsThenMalformedCall {
            calls: calls.clone(),
        };
        let transport = RetryingTransport::new(inner, 3, Duration::from_millis(1))
            .with_jitter(|delay, _| delay);
        let sink = InternalToolDeltaSink::default();

        let output = transport.complete_stream(request(), &sink).await.unwrap();

        assert_eq!(output.tool_calls.len(), 1);
        assert_eq!(output.usage.attempts, 2);
        assert_eq!(output.usage.retries, 1);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        let chunks = sink.chunks.lock().unwrap();
        assert!(chunks.iter().any(|chunk| matches!(
            chunk,
            ModelChunk::Retrying {
                attempt: 2,
                delay_ms: 0
            }
        )));
        assert!(chunks.contains(&ModelChunk::Done));
    }

    #[tokio::test]
    async fn live_mode_does_not_replay_after_malformed_tool_call_deltas() {
        // Interactive hosts stream deltas immediately; once the malformed
        // delta reached the sink it cannot be un-sent, and a retry would
        // duplicate output, so the error surfaces instead.
        let calls = Arc::new(AtomicU32::new(0));
        let inner = EmitsThenMalformedCall {
            calls: calls.clone(),
        };
        let transport = RetryingTransport::new(inner, 3, Duration::from_millis(1));
        let sink = RecordingSink::default();

        let error = transport
            .complete_stream(request(), &sink)
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            AgentError::ModelProtocol {
                kind: ModelProtocolErrorKind::MalformedToolCall,
                ..
            }
        ));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "a live stream that already emitted must not be replayed"
        );
        let chunks = sink.chunks.lock().unwrap();
        assert_eq!(
            chunks
                .iter()
                .filter(|chunk| matches!(chunk, ModelChunk::ToolCallDelta { .. }))
                .count(),
            1,
            "the listener sees exactly the first attempt's truncated delta"
        );
    }

    #[tokio::test]
    async fn sink_that_fails_after_publication_cannot_be_replayed() {
        let calls = Arc::new(AtomicU32::new(0));
        let inner = EmitsThenFails {
            calls: calls.clone(),
            retryable: true,
        };
        let transport = RetryingTransport::new(inner, 3, Duration::from_millis(1));
        let sink = PublishesThenFailsSink::default();

        let error = transport
            .complete_stream(request(), &sink)
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            AgentError::Transport {
                retryable: true,
                ..
            }
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(sink.chunks.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn buffering_mode_gives_up_after_max_attempts() {
        let calls = Arc::new(AtomicU32::new(0));
        let inner = AlwaysFailingStream {
            calls: calls.clone(),
        };
        let transport = RetryingTransport::new_buffering(inner, 3, Duration::from_millis(1))
            .with_jitter(|delay, _| delay);
        let sink = RecordingSink::default();

        let error = transport
            .complete_stream(request(), &sink)
            .await
            .unwrap_err();
        assert!(
            matches!(
                &error,
                AgentError::Transport {
                    retryable: true,
                    ..
                }
            ),
            "the last retryable failure must surface, got: {error}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert_eq!(
            &sink.chunks.lock().unwrap()[..],
            &[
                ModelChunk::Retrying {
                    attempt: 2,
                    delay_ms: 1,
                },
                ModelChunk::Retrying {
                    attempt: 3,
                    delay_ms: 2,
                },
            ],
            "retry progress stays observable even when all attempts fail"
        );
    }

    #[tokio::test]
    async fn cancelled_backoff_aborts_immediately() {
        let calls = Arc::new(AtomicU32::new(0));
        let inner = Flaky {
            calls: calls.clone(),
            failures_before_success: 100,
            retryable: true,
        };
        let transport = RetryingTransport::new(inner, 5, Duration::from_secs(60));
        let token = CancellationToken::new();
        let request = ModelRequest {
            messages: Vec::new(),
            tools: Vec::new(),
            metadata: json!({}),
            cancel: token.clone(),
            ..Default::default()
        };
        let run = tokio::spawn(async move { transport.complete(request).await });

        tokio::time::sleep(Duration::from_millis(50)).await;
        token.cancel();
        let result = tokio::time::timeout(Duration::from_secs(1), run)
            .await
            .expect("cancellation must abort the backoff")
            .expect("retry task panicked");
        assert!(
            matches!(result, Err(AgentError::Cancelled)),
            "a cancelled request must not sleep out the backoff, got: {result:?}"
        );
    }

    #[tokio::test]
    async fn cancelled_call_still_emits_a_terminal_stage() {
        let calls = Arc::new(AtomicU32::new(0));
        let inner = Flaky {
            calls: calls.clone(),
            failures_before_success: 100,
            retryable: true,
        };
        let observer = Arc::new(RecordingObserver::default());
        let transport = RetryingTransport::new(inner, 5, Duration::from_secs(60))
            .with_observer(observer.clone());
        let token = CancellationToken::new();
        let request = ModelRequest {
            messages: Vec::new(),
            tools: Vec::new(),
            metadata: json!({}),
            cancel: token.clone(),
            ..Default::default()
        };
        let run = tokio::spawn(async move { transport.complete(request).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        token.cancel();
        let result = tokio::time::timeout(Duration::from_secs(1), run)
            .await
            .expect("cancellation must abort the backoff")
            .expect("retry task panicked");
        assert!(matches!(result, Err(AgentError::Cancelled)));
        let stages = observer.stages.lock().unwrap();
        assert_eq!(
            stages.len(),
            1,
            "a cancelled call must still record one terminal stage"
        );
        assert_eq!(stages[0].outcome, StageOutcome::Cancelled);
        assert_eq!(
            stages[0].attempts,
            stages[0].transport_retries.saturating_add(1),
            "the burned failure attempts are counted"
        );
    }

    #[tokio::test]
    async fn call_seq_pairs_records_and_increments_across_calls() {
        let calls = Arc::new(AtomicU32::new(0));
        let inner = Flaky {
            calls: calls.clone(),
            failures_before_success: 2,
            retryable: true,
        };
        let observer = Arc::new(RecordingObserver::default());
        let transport = RetryingTransport::new(inner, 5, Duration::from_millis(1))
            .with_jitter(|delay, _| delay)
            .with_observer(observer.clone());
        transport.complete(request()).await.unwrap();
        transport.complete(request()).await.unwrap();

        let incidents = observer.incidents.lock().unwrap();
        assert_eq!(incidents.len(), 2);
        assert!(
            incidents.iter().all(|incident| incident.call_seq == 0),
            "both incidents belong to the first call"
        );
        drop(incidents);
        let stages = observer.stages.lock().unwrap();
        assert_eq!(stages.len(), 2);
        assert_eq!(stages[0].call_seq, 0);
        assert_eq!(stages[1].call_seq, 1);
        assert_eq!(stages[0].outcome, StageOutcome::Recovered);
        assert_eq!(stages[1].outcome, StageOutcome::Clean);
    }

    #[test]
    fn backoff_is_checked_capped_and_deterministically_jitterable() {
        let mut schedule = RetrySchedule::new(Duration::from_secs(2));
        schedule.max_delay = Duration::from_secs(7);
        schedule.jitter = Arc::new(|delay, _| delay / 2);
        let error = AgentError::Transport {
            retryable: true,
            message: "transient".into(),
        };

        assert_eq!(schedule.delay(2, &error), Duration::from_secs(2));
        assert_eq!(
            schedule.delay(u32::MAX, &error),
            Duration::from_millis(3_500),
            "a huge exponent saturates at the cap before jitter instead of overflowing"
        );
    }

    #[test]
    fn retry_after_is_a_bounded_floor_for_the_schedule() {
        let mut schedule = RetrySchedule::new(Duration::from_millis(10));
        schedule.max_delay = Duration::from_secs(5);
        schedule.jitter = Arc::new(|delay, _| delay);
        let error = AgentError::TransportRetryAfter {
            retry_after_ms: RetryAfterMillis::new_saturating(50_000),
            message: "rate limited".into(),
        };

        assert_eq!(schedule.delay(1, &error), Duration::from_secs(5));
        assert!(retryable(&error));
    }

    #[test]
    fn protocol_damage_is_never_retried() {
        let error = AgentError::ModelProtocol {
            kind: ModelProtocolErrorKind::MalformedEvent,
            message: "damaged SSE JSON".into(),
        };
        assert!(!retryable(&error));
    }

    #[test]
    fn malformed_model_tool_call_arguments_are_retryable() {
        let malformed_call = AgentError::ModelProtocol {
            kind: ModelProtocolErrorKind::MalformedToolCall,
            message: "EOF while parsing a list at line 1 column 10526".into(),
        };
        let wire_damage = AgentError::ModelProtocol {
            kind: ModelProtocolErrorKind::MalformedEvent,
            message: "damaged SSE JSON".into(),
        };
        assert!(
            retryable(&malformed_call),
            "model-emitted malformed tool arguments are transient output the model can fix"
        );
        assert!(
            !retryable(&wire_damage),
            "wire/protocol damage stays non-retryable"
        );
        let class = retry_class(&malformed_call).expect("format class");
        assert_eq!(class, RetryClass::ToolCallFormat);
        assert_eq!(retry_attempt_limit(class, 6), 2);
        assert_eq!(
            retry_delay(
                class,
                &RetrySchedule::new(Duration::from_secs(2)),
                1,
                &malformed_call,
            ),
            Duration::ZERO,
            "format regeneration does not use outage backoff"
        );
    }

    #[test]
    fn transport_and_format_retries_have_independent_bounded_credits() {
        let mut budget = RetryBudget::new(3);
        assert_eq!(
            budget.reserve_retry(RetryClass::ToolCallFormat),
            Some(RetryReservation {
                next_attempt: 2,
                total_attempt_limit: 4,
                class_retry_number: 1,
            })
        );
        assert_eq!(
            budget.reserve_retry(RetryClass::Transport),
            Some(RetryReservation {
                next_attempt: 3,
                total_attempt_limit: 4,
                class_retry_number: 1,
            })
        );
        assert_eq!(
            budget.reserve_retry(RetryClass::Transport),
            Some(RetryReservation {
                next_attempt: 4,
                total_attempt_limit: 4,
                class_retry_number: 2,
            })
        );
        assert_eq!(budget.reserve_retry(RetryClass::Transport), None);

        let mut reverse = RetryBudget::new(3);
        assert!(reverse.reserve_retry(RetryClass::Transport).is_some());
        assert!(reverse.reserve_retry(RetryClass::ToolCallFormat).is_some());
        assert_eq!(reverse.format_failures, 1);
        assert_eq!(reverse.transport_failures, 1);
    }

    #[tokio::test]
    async fn persistent_malformed_arguments_spend_only_one_regeneration() {
        let calls = Arc::new(AtomicU32::new(0));
        let schedule = RetrySchedule::new(Duration::from_secs(2));
        let cancel = CancellationToken::new();

        let error = retry(6, &schedule, &cancel, 0, &NullRetryObserver, || {
            calls.fetch_add(1, Ordering::SeqCst);
            async {
                Err::<(), _>(AgentError::ModelProtocol {
                    kind: ModelProtocolErrorKind::MalformedToolCall,
                    message: "EOF while parsing tool arguments".into(),
                })
            }
        })
        .await
        .unwrap_err();

        assert!(matches!(
            error,
            AgentError::ModelProtocol {
                kind: ModelProtocolErrorKind::MalformedToolCall,
                ..
            }
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn buffered_sink_enforces_a_sticky_chunk_limit() {
        let sink = BufferedSink::with_limits(1, usize::MAX);
        sink.on_chunk(ModelChunk::Done).await.unwrap();
        let error = sink.on_chunk(ModelChunk::Done).await.unwrap_err();
        assert!(matches!(
            error,
            AgentError::LocalResourceLimit {
                kind: LocalResourceLimitKind::BufferedModelStreamChunks,
                observed: 2,
                limit: 1,
            }
        ));
        assert!(
            sink.take().is_err(),
            "a transport that ignores the sink refusal cannot publish the bounded prefix"
        );
    }

    #[tokio::test]
    async fn buffered_sink_preserves_text_chunks_and_the_raw_chunk_limit() {
        const LIMIT: usize = 1_024;
        let sink = BufferedSink::with_limits(LIMIT, usize::MAX);
        for _ in 0..LIMIT {
            sink.on_chunk(ModelChunk::TextDelta { delta: "x".into() })
                .await
                .unwrap();
        }

        let error = sink
            .on_chunk(ModelChunk::TextDelta { delta: "x".into() })
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            AgentError::LocalResourceLimit {
                kind: LocalResourceLimitKind::BufferedModelStreamChunks,
                observed: 1_025,
                limit: 1_024,
            }
        ));
        assert!(
            sink.take().is_err(),
            "the raw ingress limit remains sticky after overflow"
        );

        let within_limit = BufferedSink::with_limits(LIMIT, usize::MAX);
        for _ in 0..LIMIT {
            within_limit
                .on_chunk(ModelChunk::TextDelta { delta: "x".into() })
                .await
                .unwrap();
        }
        let chunks = within_limit.take().unwrap();
        assert_eq!(chunks.len(), LIMIT);
        assert!(
            chunks
                .iter()
                .all(|chunk| chunk == &ModelChunk::TextDelta { delta: "x".into() })
        );
    }

    #[tokio::test]
    async fn buffered_sink_enforces_a_resident_byte_limit() {
        let sink = BufferedSink::with_limits(8, std::mem::size_of::<ModelChunk>() + 8);
        let error = sink
            .on_chunk(ModelChunk::TextDelta {
                delta: "x".repeat(64),
            })
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            AgentError::LocalResourceLimit {
                kind: LocalResourceLimitKind::BufferedModelStreamBytes,
                ..
            }
        ));
        assert!(error.to_string().contains("bytes"));
    }

    #[test]
    fn local_buffer_exhaustion_and_malformed_wire_events_stay_distinct() {
        let local = buffer_limit_error(BufferedLimitError {
            kind: LocalResourceLimitKind::BufferedModelStreamChunks,
            observed: 2,
            limit: 1,
        });
        let malformed = AgentError::ModelProtocol {
            kind: ModelProtocolErrorKind::MalformedEvent,
            message: "damaged SSE JSON".into(),
        };

        assert!(matches!(&local, AgentError::LocalResourceLimit { .. }));
        assert!(matches!(
            &malformed,
            AgentError::ModelProtocol {
                kind: ModelProtocolErrorKind::MalformedEvent,
                ..
            }
        ));
        assert!(!retryable(&local));
        assert!(!retryable(&malformed));
    }

    #[tokio::test]
    async fn cancellation_token_wakes_waiters() {
        let token = CancellationToken::new();
        let waiter = token.clone();
        let handle = tokio::spawn(async move {
            waiter.cancelled().await;
        });
        // Give the waiter a chance to register.
        tokio::task::yield_now().await;
        token.cancel();
        tokio::time::timeout(Duration::from_secs(1), handle)
            .await
            .expect("waiter did not wake")
            .expect("waiter panicked");
        assert!(token.is_cancelled());
    }

    #[tokio::test]
    async fn already_cancelled_resolves_immediately() {
        let token = CancellationToken::new();
        token.cancel();
        tokio::time::timeout(Duration::from_secs(1), token.cancelled())
            .await
            .expect("cancelled() on an already-cancelled token must resolve");
    }

    #[derive(Debug, Default)]
    struct RecordingObserver {
        incidents: std::sync::Mutex<Vec<RetryIncident>>,
        stages: std::sync::Mutex<Vec<CallStage>>,
    }

    impl RetryObserver for RecordingObserver {
        fn on_incident(&self, incident: &RetryIncident) {
            self.incidents.lock().unwrap().push(incident.clone());
        }
        fn on_stage(&self, stage: &CallStage) {
            self.stages.lock().unwrap().push(stage.clone());
        }
    }

    #[tokio::test]
    async fn observer_records_recovery_with_class_and_counts() {
        let calls = Arc::new(AtomicU32::new(0));
        let inner = Flaky {
            calls: calls.clone(),
            failures_before_success: 2,
            retryable: true,
        };
        let observer = Arc::new(RecordingObserver::default());
        let transport = RetryingTransport::new(inner, 5, Duration::from_millis(1))
            .with_jitter(|delay, _| delay)
            .with_observer(observer.clone());
        let output = transport.complete(request()).await.unwrap();
        assert_eq!(output.content, "ok");
        assert_eq!(output.usage.attempts, 3);

        let incidents = observer.incidents.lock().unwrap();
        assert_eq!(incidents.len(), 2);
        assert!(incidents.iter().all(|incident| {
            incident.class == RetryClass::Transport
                && incident.class_retry_number == incident.attempt.saturating_sub(1)
        }));
        assert_eq!(incidents[0].attempt, 2);
        assert_eq!(incidents[1].attempt, 3);
        drop(incidents);

        let stages = observer.stages.lock().unwrap();
        assert_eq!(stages.len(), 1);
        assert_eq!(stages[0].outcome, StageOutcome::Recovered);
        assert_eq!(stages[0].attempts, 3);
        assert_eq!(stages[0].transport_retries, 2);
        assert_eq!(stages[0].format_retries, 0);
    }

    #[tokio::test]
    async fn observer_records_tool_call_format_incidents_separately() {
        let calls = Arc::new(AtomicU32::new(0));
        let schedule = RetrySchedule::new(Duration::from_millis(1));
        let cancel = CancellationToken::new();
        let observer = Arc::new(RecordingObserver::default());
        let error = retry(6, &schedule, &cancel, 0, &*observer, || {
            calls.fetch_add(1, Ordering::SeqCst);
            async {
                Err::<(), _>(AgentError::ModelProtocol {
                    kind: ModelProtocolErrorKind::MalformedToolCall,
                    message: "EOF while parsing tool arguments".into(),
                })
            }
        })
        .await
        .unwrap_err();
        assert!(matches!(
            error,
            AgentError::ModelProtocol {
                kind: ModelProtocolErrorKind::MalformedToolCall,
                ..
            }
        ));
        let incidents = observer.incidents.lock().unwrap();
        assert_eq!(incidents.len(), 1, "one immediate regeneration credit");
        assert_eq!(incidents[0].class, RetryClass::ToolCallFormat);
        assert_eq!(incidents[0].delay_ms, 0);
        drop(incidents);
        let stages = observer.stages.lock().unwrap();
        assert_eq!(stages.len(), 1);
        assert_eq!(stages[0].outcome, StageOutcome::GaveUp);
        assert_eq!(stages[0].format_retries, 1);
        assert_eq!(stages[0].transport_retries, 0);
    }

    #[tokio::test]
    async fn observer_records_clean_success_and_non_retryable_give_up() {
        let calls = Arc::new(AtomicU32::new(0));
        let observer = Arc::new(RecordingObserver::default());
        let inner = Flaky {
            calls: calls.clone(),
            failures_before_success: 0,
            retryable: true,
        };
        let transport = RetryingTransport::new(inner, 5, Duration::from_millis(1))
            .with_observer(observer.clone());
        transport.complete(request()).await.unwrap();
        {
            let stages = observer.stages.lock().unwrap();
            assert_eq!(stages.len(), 1);
            assert_eq!(stages[0].outcome, StageOutcome::Clean);
            assert_eq!(stages[0].attempts, 1);
        }
        assert!(observer.incidents.lock().unwrap().is_empty());

        let calls = Arc::new(AtomicU32::new(0));
        let observer = Arc::new(RecordingObserver::default());
        let inner = Flaky {
            calls: calls.clone(),
            failures_before_success: 100,
            retryable: false,
        };
        let transport = RetryingTransport::new(inner, 5, Duration::from_millis(1))
            .with_observer(observer.clone());
        assert!(transport.complete(request()).await.is_err());
        {
            let stages = observer.stages.lock().unwrap();
            assert_eq!(stages.len(), 1);
            assert_eq!(stages[0].outcome, StageOutcome::GaveUp);
            assert_eq!(stages[0].attempts, 1);
        }
    }

    #[tokio::test]
    async fn buffered_stream_observer_records_stage_after_replay() {
        let calls = Arc::new(AtomicU32::new(0));
        let inner = EmitsThenFails {
            calls: calls.clone(),
            retryable: true,
        };
        let observer = Arc::new(RecordingObserver::default());
        let transport = RetryingTransport::new_buffering(inner, 5, Duration::from_millis(1))
            .with_jitter(|delay, _| delay)
            .with_observer(observer.clone());
        let sink = RecordingSink::default();
        let output = transport.complete_stream(request(), &sink).await.unwrap();
        assert_eq!(output.content, "full");
        let incidents = observer.incidents.lock().unwrap();
        assert_eq!(incidents.len(), 1);
        assert_eq!(incidents[0].class, RetryClass::Transport);
        drop(incidents);
        let stages = observer.stages.lock().unwrap();
        assert_eq!(stages.len(), 1);
        assert_eq!(stages[0].outcome, StageOutcome::Recovered);
        assert_eq!(stages[0].attempts, 2);
    }

    /// COST-7 (R2-11): two observers over one shared metrics file carry
    /// distinct transport tags, so the main lane and the maintenance lane
    /// never alias each other's `(transport, call_seq)` pairs.
    #[test]
    fn jsonl_observer_lines_carry_distinct_transport_tags() {
        let dir = std::env::temp_dir().join(format!(
            "retry-observer-tags-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("retry.jsonl");
        let first = JsonlRetryObserver::new(Some(path.clone()));
        let second = JsonlRetryObserver::new(Some(path.clone()));
        assert_ne!(first.instance, second.instance);
        let stage = CallStage {
            call_seq: 5,
            attempts: 1,
            transport_retries: 0,
            format_retries: 0,
            outcome: StageOutcome::Clean,
            known_usage: None,
        };
        first.on_stage(&stage);
        second.on_stage(&stage);
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<serde_json::Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["transport"], lines[0]["transport"]);
        assert_ne!(lines[0]["transport"], lines[1]["transport"]);
        assert_eq!(lines[0]["record"]["call_seq"], 5);
        assert_eq!(lines[1]["record"]["call_seq"], 5);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
