//! Explicit, temporary local capture of complete logical model requests.
//! Not an event journal, provider receipt, checkpoint or restore source.
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use agent_contracts::{
    AgentResult, ContentDigest, ModelCapabilities, ModelEventSink, ModelOutput, ModelRequest,
    ModelTransport, RunId,
};
use async_trait::async_trait;

const REQUEST_CAP: usize = 4 * 1024 * 1024;
const DIRECTORY_CAP: u64 = 256 * 1024 * 1024;

struct Capture {
    directory: PathBuf,
    instance: RunId,
    sequence: AtomicU64,
    reserved_bytes: AtomicU64,
    warned: AtomicBool,
    request_cap: usize,
    directory_cap: u64,
    active_writers: AtomicU64,
}

struct LimitedBuffer {
    bytes: Vec<u8>,
    cap: usize,
}
impl Write for LimitedBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.cap.saturating_sub(self.bytes.len()) {
            return Err(io::Error::other("model_request_log_request_cap"));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Capture {
    fn write_request(&self, request: ModelRequest) -> Result<(), String> {
        let mut buffer = LimitedBuffer {
            bytes: Vec::new(),
            cap: self.request_cap,
        };
        serde_json::to_writer(&mut buffer, &request).map_err(|_| "request_cap_or_serialization")?;
        let sequence = self.sequence.fetch_add(1, Ordering::Relaxed);
        let checksum = ContentDigest::sha256_bytes(&buffer.bytes).to_string();
        let at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let header = format!(
            "{{\"schema\":\"model_request_debug.v1\",\"boundary\":\"logical_request_before_transport_not_admission_proof\",\"captured_at_ms\":{at},\"instance\":\"{}\",\"sequence\":{sequence},\"request_sha256\":\"{checksum}\",\"request\":",
            self.instance
        );
        let size = header.len() as u64 + buffer.bytes.len() as u64 + 2;
        self.reserved_bytes
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                used.checked_add(size)
                    .filter(|total| *total <= self.directory_cap)
            })
            .map_err(|_| "directory_cap")?;
        std::fs::create_dir_all(&self.directory).map_err(|_| "directory_unavailable")?;
        // Check existing directory bytes too, without pruning or overwriting.
        // Reservations bound this instance even with concurrent calls; hosts
        // supply a run-scoped directory rather than a shared trace directory.
        let mut existing = 0u64;
        for (count, entry) in std::fs::read_dir(&self.directory)
            .map_err(|_| "directory_unreadable")?
            .enumerate()
        {
            if count >= 4096 {
                return Err("directory_entry_cap".into());
            }
            let entry = entry.map_err(|_| "directory_unreadable")?;
            let metadata = entry.metadata().map_err(|_| "directory_unreadable")?;
            existing = existing.saturating_add(metadata.len());
        }
        if existing.saturating_add(size) > self.directory_cap {
            return Err("directory_cap".into());
        }
        let path = self.directory.join(format!(
            "model-request-{}-{sequence:06}.json",
            self.instance
        ));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(path).map_err(|_| "file_unavailable")?;
        file.write_all(header.as_bytes())
            .and_then(|_| file.write_all(&buffer.bytes))
            .and_then(|_| file.write_all(b"}\n"))
            .and_then(|_| file.sync_data())
            .map_err(|_| "file_write_failed".to_owned())
    }

    fn warn_once(&self, reason: &str) {
        if !self.warned.swap(true, Ordering::Relaxed) {
            eprintln!(
                "model request debug capture incomplete: {reason}; model execution continues"
            );
        }
    }
}

/// Transparently delegates transport behavior. Capture is explicitly enabled
/// by the host, bounded, local, and disabled when its environment flag is absent.
pub struct DebugModelRequestTransport {
    inner: Arc<dyn ModelTransport>,
    capture: Arc<Capture>,
}

/// Trait-object delegation lets the retry wrapper retain its ordinary typed
/// transport contract while the optional recorder sits inside each attempt.
pub(crate) struct SharedModelTransport(pub Arc<dyn ModelTransport>);

#[async_trait]
impl ModelTransport for SharedModelTransport {
    fn model_tool_name(&self, canonical: &str) -> String {
        self.0.model_tool_name(canonical)
    }

    fn cache_capabilities(&self) -> Option<agent_contracts::ModelCacheCapabilities> {
        self.0.cache_capabilities()
    }
    fn cumulative_budget_feedback(&self) -> Option<agent_contracts::CumulativeBudgetFeedback> {
        self.0.cumulative_budget_feedback()
    }
    async fn refresh_closeout_budget(
        &self,
        cancel: &agent_contracts::CancellationToken,
    ) -> Option<agent_contracts::CumulativeBudgetFeedback> {
        self.0.refresh_closeout_budget(cancel).await
    }
    fn prepare_request(&self, request: &mut ModelRequest) -> AgentResult<()> {
        self.0.prepare_request(request)
    }
    fn closeout_request_body_bytes(&self, request: &ModelRequest) -> Option<usize> {
        self.0.closeout_request_body_bytes(request)
    }
    fn capabilities(&self) -> ModelCapabilities {
        self.0.capabilities()
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        self.0.complete(request).await
    }
    async fn complete_stream(
        &self,
        request: ModelRequest,
        sink: &dyn ModelEventSink,
    ) -> AgentResult<ModelOutput> {
        self.0.complete_stream(request, sink).await
    }
}

impl DebugModelRequestTransport {
    pub fn new(inner: Arc<dyn ModelTransport>, directory: PathBuf) -> Self {
        Self::with_limits(inner, directory, REQUEST_CAP, DIRECTORY_CAP)
    }
    fn with_limits(
        inner: Arc<dyn ModelTransport>,
        directory: PathBuf,
        request_cap: usize,
        directory_cap: u64,
    ) -> Self {
        Self {
            inner,
            capture: Arc::new(Capture {
                directory,
                instance: RunId::new(),
                sequence: AtomicU64::new(1),
                reserved_bytes: AtomicU64::new(0),
                warned: AtomicBool::new(false),
                request_cap,
                directory_cap,
                active_writers: AtomicU64::new(0),
            }),
        }
    }
    async fn record(&self, request: &ModelRequest) {
        if self
            .capture
            .active_writers
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |active| {
                (active < 4).then_some(active + 1)
            })
            .is_err()
        {
            self.capture.warn_once("writer_busy");
            return;
        }
        let capture = self.capture.clone();
        let request = request.clone();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        // A diagnostic filesystem stall must not hold Tokio's model lane or
        // its shutdown. At most four private writers exist; never join them
        // as authoritative operation/cleanup work.
        if std::thread::Builder::new()
            .name("model-request-debug".into())
            .spawn(move || {
                let result = capture.write_request(request);
                capture.active_writers.fetch_sub(1, Ordering::AcqRel);
                let _ = sender.send(result);
            })
            .is_err()
        {
            self.capture.active_writers.fetch_sub(1, Ordering::AcqRel);
            self.capture.warn_once("writer_unavailable");
            return;
        }
        match tokio::time::timeout(Duration::from_millis(100), receiver).await {
            Ok(Ok(Ok(()))) => {}
            Ok(Ok(Err(reason))) => self.capture.warn_once(&reason),
            Ok(Err(_)) => self.capture.warn_once("writer_unavailable"),
            Err(_) => self.capture.warn_once("writer_timeout"),
        }
    }
}

pub fn with_debug_model_request_log(
    inner: Arc<dyn ModelTransport>,
    directory: Option<PathBuf>,
) -> Arc<dyn ModelTransport> {
    match directory {
        Some(path) => Arc::new(DebugModelRequestTransport::new(inner, path)),
        None => inner,
    }
}

#[async_trait]
impl ModelTransport for DebugModelRequestTransport {
    fn model_tool_name(&self, canonical: &str) -> String {
        self.inner.model_tool_name(canonical)
    }

    fn cache_capabilities(&self) -> Option<agent_contracts::ModelCacheCapabilities> {
        self.inner.cache_capabilities()
    }
    fn cumulative_budget_feedback(&self) -> Option<agent_contracts::CumulativeBudgetFeedback> {
        self.inner.cumulative_budget_feedback()
    }
    async fn refresh_closeout_budget(
        &self,
        cancel: &agent_contracts::CancellationToken,
    ) -> Option<agent_contracts::CumulativeBudgetFeedback> {
        self.inner.refresh_closeout_budget(cancel).await
    }
    fn prepare_request(&self, request: &mut ModelRequest) -> AgentResult<()> {
        self.inner.prepare_request(request)
    }
    fn closeout_request_body_bytes(&self, request: &ModelRequest) -> Option<usize> {
        self.inner.closeout_request_body_bytes(request)
    }
    fn capabilities(&self) -> ModelCapabilities {
        self.inner.capabilities()
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        self.record(&request).await;
        self.inner.complete(request).await
    }
    async fn complete_stream(
        &self,
        request: ModelRequest,
        sink: &dyn ModelEventSink,
    ) -> AgentResult<ModelOutput> {
        self.record(&request).await;
        self.inner.complete_stream(request, sink).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::{ModelMessage, ToolSpec};
    use std::sync::Mutex;

    #[derive(Default)]
    struct Recorder(Mutex<Vec<ModelRequest>>);
    #[async_trait]
    impl ModelTransport for Recorder {
        fn model_tool_name(&self, canonical: &str) -> String {
            format!("api_{}", canonical.replace('.', "_"))
        }

        fn capabilities(&self) -> ModelCapabilities {
            ModelCapabilities::default()
        }
        async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
            self.0.lock().unwrap().push(request);
            Ok(ModelOutput {
                content: "unchanged result".into(),
                tool_calls: Vec::new(),
                usage: Default::default(),
                response_state: None,
            })
        }
    }
    fn request() -> ModelRequest {
        ModelRequest {
            messages: vec![
                ModelMessage::system("policy"),
                ModelMessage::user("完整上下文\nuser data"),
            ],
            tools: vec![ToolSpec {
                name: "test.read".into(),
                input_schema: serde_json::json!({"type":"object","properties":{}}),
                ..ToolSpec::default()
            }],
            metadata: serde_json::json!({"task_id":"task", "model_round":7}),
            ..ModelRequest::default()
        }
    }
    #[tokio::test]
    async fn debug_capture_records_complete_logical_request_without_changing_dispatch() {
        let directory = tempfile::tempdir().unwrap();
        let recorder = Arc::new(Recorder::default());
        let transport =
            DebugModelRequestTransport::new(recorder.clone(), directory.path().to_owned());
        let transport = SharedModelTransport(Arc::new(transport));
        assert_eq!(transport.model_tool_name("test.read"), "api_test_read");
        let input = request();
        let expected = serde_json::to_value(&input).unwrap();
        assert_eq!(
            transport.complete(input).await.unwrap().content,
            "unchanged result"
        );
        let files: Vec<_> = std::fs::read_dir(directory.path()).unwrap().collect();
        assert_eq!(files.len(), 1);
        let row: serde_json::Value =
            serde_json::from_slice(&std::fs::read(files[0].as_ref().unwrap().path()).unwrap())
                .unwrap();
        assert_eq!(row["request"], expected);
        assert_eq!(
            row["request_sha256"],
            ContentDigest::sha256_bytes(&serde_json::to_vec(&request()).unwrap()).to_string()
        );
        assert!(row["request"].get("cancel").is_none());
        assert_eq!(
            serde_json::to_value(&recorder.0.lock().unwrap()[0]).unwrap(),
            expected
        );
    }
    #[tokio::test]
    async fn disabled_logging_returns_the_original_transport() {
        let original: Arc<dyn ModelTransport> = Arc::new(Recorder::default());
        let wrapped = with_debug_model_request_log(original.clone(), None);
        assert!(Arc::ptr_eq(&original, &wrapped));
        wrapped.complete(request()).await.unwrap();
    }
    #[tokio::test]
    async fn unavailable_directory_and_caps_never_retry_or_fail_the_model() {
        let directory = tempfile::tempdir().unwrap();
        let blocked = directory.path().join("file");
        std::fs::write(&blocked, b"preserve").unwrap();
        let recorder = Arc::new(Recorder::default());
        DebugModelRequestTransport::new(recorder.clone(), blocked.clone())
            .complete(request())
            .await
            .unwrap();
        let capped = DebugModelRequestTransport::with_limits(
            recorder.clone(),
            directory.path().join("capped"),
            32,
            64,
        );
        capped.complete(request()).await.unwrap();
        assert_eq!(recorder.0.lock().unwrap().len(), 2);
        assert_eq!(std::fs::read(blocked).unwrap(), b"preserve");
        assert!(!directory.path().join("capped").exists());
    }

    #[tokio::test]
    async fn stream_capture_preserves_chunks_and_uses_the_streaming_lane_once() {
        struct Stream;
        #[async_trait]
        impl ModelTransport for Stream {
            fn capabilities(&self) -> ModelCapabilities {
                ModelCapabilities::default()
            }
            async fn complete(&self, _: ModelRequest) -> AgentResult<ModelOutput> {
                panic!("stream must not become complete")
            }
            async fn complete_stream(
                &self,
                _: ModelRequest,
                sink: &dyn ModelEventSink,
            ) -> AgentResult<ModelOutput> {
                for delta in ["one", "two"] {
                    sink.on_chunk(agent_contracts::ModelChunk::TextDelta {
                        delta: delta.into(),
                    })
                    .await?;
                }
                Ok(ModelOutput {
                    content: "onetwo".into(),
                    tool_calls: vec![],
                    usage: Default::default(),
                    response_state: None,
                })
            }
        }
        #[derive(Default)]
        struct Sink(Mutex<Vec<String>>);
        #[async_trait]
        impl ModelEventSink for Sink {
            async fn on_chunk(&self, chunk: agent_contracts::ModelChunk) -> AgentResult<()> {
                if let agent_contracts::ModelChunk::TextDelta { delta } = chunk {
                    self.0.lock().unwrap().push(delta);
                }
                Ok(())
            }
        }
        let directory = tempfile::tempdir().unwrap();
        let transport =
            DebugModelRequestTransport::new(Arc::new(Stream), directory.path().to_owned());
        let sink = Sink::default();
        assert_eq!(
            transport
                .complete_stream(request(), &sink)
                .await
                .unwrap()
                .content,
            "onetwo"
        );
        assert_eq!(*sink.0.lock().unwrap(), vec!["one", "two"]);
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn recording_inside_retry_keeps_each_provider_input_without_rewriting_it() {
        #[derive(Default)]
        struct FormatThenSuccess(AtomicU64);
        #[async_trait]
        impl ModelTransport for FormatThenSuccess {
            fn capabilities(&self) -> ModelCapabilities {
                ModelCapabilities::default()
            }
            async fn complete(&self, _: ModelRequest) -> AgentResult<ModelOutput> {
                if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Err(agent_contracts::AgentError::ModelProtocol {
                        kind: agent_contracts::ModelProtocolErrorKind::MalformedToolCall,
                        message: "fixture malformed tool arguments".into(),
                    });
                }
                Ok(ModelOutput {
                    content: "fixed".into(),
                    tool_calls: vec![],
                    usage: Default::default(),
                    response_state: None,
                })
            }
        }
        let directory = tempfile::tempdir().unwrap();
        let inner = DebugModelRequestTransport::new(
            Arc::new(FormatThenSuccess::default()),
            directory.path().to_owned(),
        );
        let retry = provider_openai::RetryingTransport::new(inner, 3, Duration::from_millis(1));
        let expected = serde_json::to_value(request()).unwrap();
        assert_eq!(retry.complete(request()).await.unwrap().content, "fixed");
        let files: Vec<_> = std::fs::read_dir(directory.path()).unwrap().collect();
        assert_eq!(files.len(), 2);
        for file in files {
            let row: serde_json::Value =
                serde_json::from_slice(&std::fs::read(file.unwrap().path()).unwrap()).unwrap();
            assert_eq!(row["request"], expected);
        }
    }
}
