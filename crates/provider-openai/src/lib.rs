//! OpenAI-compatible streaming model provider.
//!
//! Speaks both the Responses and Chat Completions SSE protocols. Responses is
//! the default. `Auto` remains an explicit compatibility mode that probes
//! Responses once and falls back only when the endpoint explicitly reports it
//! unsupported; the negotiated result is cached for the life of the provider.
//!
//! The provider normalizes vendor wire chunks into `ModelChunk` events and
//! returns the final assembled `ModelOutput` (content, tool calls, usage). All
//! vendor-specific parsing lives here; the kernel only sees the contract.
//!
//! OpenAI 函数名不允许 `.` / `:`。出网时由 `wire_names` 换成 `_`，回包还原成
//! Core 工具 id，避免 `fs.list` 这类内建名被上游 400。

mod adaptive_cache;
mod budget_feedback;
mod cache_diagnostics;
#[cfg(test)]
mod cache_probe_tests;
mod chat_thinking;
mod diagnostics;
mod gateway_session;
mod prompt_cache;
mod quota;
mod reasoning;
mod responses;
mod retry;
mod service_tier;
mod sse;
mod wire_names;

pub use adaptive_cache::OpenAiAdaptiveCacheConfig;
pub use chat_thinking::ChatThinkingMode;
pub use diagnostics::{
    IncompleteReasonState, IncompleteResponseDiagnostic, OpenAiCallObserver, PromptCacheRejection,
    ResponsesIncompleteReason, WireHttpErrorObservation, WireInputObservation,
    WireRequestObservation, WireResponseObservation,
};
pub use gateway_session::GatewaySession;
pub use prompt_cache::OpenAiPromptCacheMode;
pub use reasoning::ResponsesReasoningEffort;
pub use retry::{
    CallStage, JsonlRetryObserver, NullRetryObserver, RetryClass, RetryIncident, RetryObserver,
    RetryingTransport, StageOutcome,
};
pub use service_tier::OpenAiServiceTier;

use std::{
    sync::atomic::{AtomicU8, Ordering},
    time::{Duration, SystemTime},
};

use agent_contracts::{
    AgentError, AgentResult, CacheWritePolicy, ModelAttemptProtocol, ModelCapabilities, ModelChunk,
    ModelEventSink, ModelOutput, ModelProtocolErrorKind, ModelRequest, ModelRole, ModelTransport,
    ModelTransportProblem, ModelUsage, RetryAfterMillis,
};
use async_trait::async_trait;
use futures_util::{StreamExt, TryStreamExt};
use reqwest::{Client, header::RETRY_AFTER};
use serde_json::{Value, json};
use tokio_util::codec::{FramedRead, LinesCodec, LinesCodecError};
use tokio_util::io::StreamReader;

use crate::responses::{ResponseStreamErrorKind, ResponsesAccumulator};
use crate::sse::{SseEventFramer, StreamAccumulator, parse_wire_chunk};
use crate::wire_names::ToolNameCodec;

const PROTOCOL_UNKNOWN: u8 = 0;
const PROTOCOL_CHAT: u8 = 1;
const PROTOCOL_RESPONSES: u8 = 2;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OpenAiProtocol {
    ChatCompletions,
    #[default]
    Responses,
    Auto,
}

impl OpenAiProtocol {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "responses" | "response" => Ok(Self::Responses),
            "chat" | "chat_completions" | "chat-completions" => Ok(Self::ChatCompletions),
            other => Err(format!(
                "unsupported OPENAI_API_PROTOCOL '{other}'; expected auto, responses, or chat"
            )),
        }
    }
}

#[derive(Debug, Clone)]
pub struct OpenAiConfig {
    pub api_key: String,
    /// e.g. `https://api.openai.com/v1`, `https://api.deepseek.com/v1`, ...
    pub base_url: String,
    /// e.g. `gpt-4o-mini`, `deepseek-chat`, `qwen-plus`, ...
    pub model: String,
    /// Wire endpoint selection. `Responses` is the product default. `Auto`
    /// prefers `/responses` and caches an explicit unsupported-endpoint
    /// fallback to `/chat/completions`.
    pub protocol: OpenAiProtocol,
    pub max_output_tokens: usize,
    pub timeout: Duration,
    /// Send `stream_options: { "include_usage": true }`. Some compatible
    /// providers reject the field; turn it off per provider.
    pub send_stream_options: bool,
    /// Send `max_tokens`. Some compatible providers reject it for certain
    /// models (reasoning models may want `max_completion_tokens` instead).
    pub send_max_tokens: bool,
    /// Total bytes accepted from one streaming response before the
    /// transport fails (`DEFAULT_MAX_STREAM_BYTES` unless overridden). A
    /// broken or malicious provider cannot make the runtime buffer an
    /// unbounded stream.
    pub max_stream_bytes: usize,
    /// Declared provider context window in tokens. `None` keeps the adapter
    /// silent; the runtime then falls back to the kernel pack budget for
    /// both send and pack. Live eval/TUI should set this so a tool-loop
    /// turn is sendable while C still packs to the kernel working-set cap.
    pub context_window: Option<usize>,
    /// Sampling operating point sent on every request. The default keeps
    /// the wire free of sampling fields (the historical behavior: the
    /// server-side default decided, unrecorded); a pinned temperature is
    /// declared in the profile identity and sent on every request.
    pub sampling: SamplingPolicy,
}

/// Explicit sampling operating point for the wire request.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum SamplingPolicy {
    /// Send no sampling fields; the provider-side default decides. This is
    /// a declared operating point, not an accident: profiles that choose it
    /// say so in their digest.
    #[default]
    ProviderDefault,
    /// Pin `temperature` on every request (the OpenAI-compatible 0.0..=2.0
    /// range). Endpoints that reject the field fail the request visibly
    /// instead of being silently misconfigured.
    Temperature(f32),
}

impl SamplingPolicy {
    /// Human-readable identity used in profile banners and digests.
    pub fn description(self) -> String {
        match self {
            Self::ProviderDefault => "provider-default".into(),
            Self::Temperature(temperature) => format!("temperature={temperature}"),
        }
    }
}

/// Cap on the provider error body carried in the error string, so a huge
/// HTML error page cannot blow up the failure message.
const MAX_ERROR_BODY_CHARS: usize = 512;

/// Total bytes accepted from one streaming response before the transport
/// fails: a broken or malicious provider must not make the runtime buffer
/// an unbounded model stream (the resource boundary).
pub const DEFAULT_MAX_STREAM_BYTES: usize = 32 * 1024 * 1024;

/// Conservative declared send window when the compatible API does not
/// advertise one through this adapter. Not a claim about any specific
/// model's real limit; override with `OPENAI_CONTEXT_WINDOW`.
pub const DEFAULT_DECLARED_CONTEXT_WINDOW: usize = 128_000;

/// 408, 5xx and temporary 429 are retryable. Explicit permanent quota/account
/// codes are not. A genuine 400 (bad schema, illegal tool
/// name, context overflow) is not. Some compatible gateways wrap a
/// transient upstream failure as HTTP 400 `invalid_request_error` with
/// message `Upstream request failed`; that body is retryable, because the
/// same payload later succeeds. Do not treat every 400 as retryable.
fn http_status_retryable(code: u16, body: &str) -> bool {
    if code == 429
        && let Ok(value) = serde_json::from_str::<Value>(body)
        && let Some(error) = value.get("error").filter(|value| value.is_object())
        && ["code", "type"].iter().any(|field| {
            matches!(
                error.get(*field).and_then(Value::as_str),
                Some("insufficient_quota" | "usage_limit_reached" | "account_deactivated")
            )
        })
    {
        return false;
    }
    if (500..600).contains(&code) || matches!(code, 408 | 429) {
        return true;
    }
    code == 400 && gateway_wrapped_upstream_failure(body)
}

fn gateway_wrapped_upstream_failure(body: &str) -> bool {
    body.to_ascii_lowercase()
        .contains("upstream request failed")
}

fn responses_endpoint_unsupported(code: u16, body: &str) -> bool {
    if matches!(code, 404 | 405 | 501) {
        return true;
    }
    let body = body.to_ascii_lowercase();
    body.contains("unsupported_protocol")
        || body.contains("responses endpoint is not supported")
        || body.contains("responses api is not supported")
}

/// Read at most `MAX_ERROR_BODY_BYTES` of a non-2xx body before any text
/// decoding, with a per-chunk deadline. An oversized or indefinitely
/// streaming error body is truncated and marked instead of exhausting
/// memory or hanging the turn (PROVIDER-01).
async fn bounded_error_body(
    response: reqwest::Response,
    read_timeout: Duration,
    cancel: &agent_contracts::CancellationToken,
) -> AgentResult<String> {
    use futures_util::StreamExt as _;
    const MAX_ERROR_BODY_BYTES: usize = 8 * 1024;
    let mut stream = response.bytes_stream();
    let mut body: Vec<u8> = Vec::new();
    loop {
        let next = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(AgentError::Cancelled),
            next = tokio::time::timeout(read_timeout, stream.next()) => next,
        };
        match next {
            Err(_) => {
                body.extend_from_slice(
                    b"
[... error body truncated: stalled]",
                );
                break;
            }
            Ok(None) => break,
            Ok(Some(Err(_))) => {
                body.extend_from_slice(
                    b"
[... error body truncated: read failed]",
                );
                break;
            }
            Ok(Some(Ok(chunk))) => {
                if body.len() + chunk.len() > MAX_ERROR_BODY_BYTES {
                    let remaining = MAX_ERROR_BODY_BYTES.saturating_sub(body.len());
                    body.extend_from_slice(&chunk[..remaining]);
                    body.extend_from_slice(
                        b"
[... error body truncated: oversized]",
                    );
                    break;
                }
                body.extend_from_slice(&chunk);
                if body.len() >= MAX_ERROR_BODY_BYTES {
                    body.truncate(MAX_ERROR_BODY_BYTES);
                    body.extend_from_slice(
                        b"
[... error body truncated: oversized]",
                    );
                    break;
                }
            }
        }
    }
    Ok(String::from_utf8_lossy(&body).into_owned())
}

fn truncate_error_body(body: &str) -> String {
    let trimmed = body.trim();
    let total = trimmed.chars().count();
    if total <= MAX_ERROR_BODY_CHARS {
        return trimmed.to_string();
    }
    let head: String = trimmed.chars().take(MAX_ERROR_BODY_CHARS).collect();
    format!("{head}... ({total} chars total)")
}

fn parse_retry_after(
    value: Option<&reqwest::header::HeaderValue>,
    now: SystemTime,
) -> Option<RetryAfterMillis> {
    let value = value?.to_str().ok()?.trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(RetryAfterMillis::new_saturating(
            seconds.saturating_mul(1_000),
        ));
    }
    let deadline = httpdate::parse_http_date(value).ok()?;
    let millis = deadline
        .duration_since(now)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64;
    Some(RetryAfterMillis::new_saturating(millis))
}

fn parse_responses_event(payload: &str) -> AgentResult<Value> {
    let event: Value =
        serde_json::from_str(payload).map_err(|error| AgentError::ModelProtocol {
            kind: ModelProtocolErrorKind::MalformedEvent,
            message: format!("malformed Responses SSE JSON: {error}"),
        })?;
    if !event.is_object() {
        return Err(AgentError::ModelProtocol {
            kind: ModelProtocolErrorKind::MalformedEvent,
            message: "Responses SSE data must be a JSON object".into(),
        });
    }
    Ok(event)
}

pub struct OpenAiProvider {
    config: OpenAiConfig,
    prompt_cache_mode: OpenAiPromptCacheMode,
    adaptive_cache: Option<OpenAiAdaptiveCacheConfig>,
    responses_reasoning_effort: ResponsesReasoningEffort,
    chat_thinking: ChatThinkingMode,
    gateway_session: GatewaySession,
    service_tier: OpenAiServiceTier,
    client: Client,
    negotiated_protocol: AtomicU8,
    require_relay_retry_authorization: bool,
    trust_relay_stop_reasons: bool,
    budget_feedback: Option<std::sync::Arc<budget_feedback::BudgetFeedbackTracker>>,
    cache_capabilities: Option<agent_contracts::ModelCacheCapabilities>,
}

impl OpenAiProvider {
    pub fn new(config: OpenAiConfig) -> Self {
        // Keep auto_sys_proxy (reqwest default). The workspace crate must
        // enable reqwest's `system-proxy` feature so Windows Internet
        // Settings are honored; HTTP_PROXY/HTTPS_PROXY are still read
        // from the process environment either way.
        let client = model_http_client_builder(config.timeout)
            .build()
            .expect("build reqwest client");
        Self {
            config,
            prompt_cache_mode: OpenAiPromptCacheMode::ProviderDefault,
            adaptive_cache: None,
            responses_reasoning_effort: ResponsesReasoningEffort::ProviderDefault,
            chat_thinking: ChatThinkingMode::ProviderDefault,
            gateway_session: GatewaySession::Disabled,
            service_tier: OpenAiServiceTier::ProviderDefault,
            client,
            negotiated_protocol: AtomicU8::new(PROTOCOL_UNKNOWN),
            require_relay_retry_authorization: false,
            trust_relay_stop_reasons: false,
            budget_feedback: None,
            cache_capabilities: None,
        }
    }

    /// Build with an injected HTTP client. The composition root owns
    /// transport policy (timeouts, proxies, connection pools); tests use
    /// this to pin a `no_proxy` client so a machine-wide proxy can never
    /// intercept loopback mock servers.
    pub fn with_client(config: OpenAiConfig, client: Client) -> Self {
        Self {
            config,
            prompt_cache_mode: OpenAiPromptCacheMode::ProviderDefault,
            adaptive_cache: None,
            responses_reasoning_effort: ResponsesReasoningEffort::ProviderDefault,
            chat_thinking: ChatThinkingMode::ProviderDefault,
            gateway_session: GatewaySession::Disabled,
            service_tier: OpenAiServiceTier::ProviderDefault,
            client,
            negotiated_protocol: AtomicU8::new(PROTOCOL_UNKNOWN),
            require_relay_retry_authorization: false,
            trust_relay_stop_reasons: false,
            budget_feedback: None,
            cache_capabilities: None,
        }
    }

    /// Opt in to a confirmed caching extension. Reject protocol mismatch
    /// before a request is sent; never negotiate or silently retry it away.
    pub fn with_prompt_cache_mode(mut self, mode: OpenAiPromptCacheMode) -> Result<Self, String> {
        Self::validate_cache_capabilities(self.cache_capabilities, mode)?;
        if self.adaptive_cache.is_some() && mode != OpenAiPromptCacheMode::ResponsesExplicit {
            return Err(
                "cannot disable confirmed explicit capability with adaptive caching configured"
                    .into(),
            );
        }
        mode.validate_protocol(self.config.protocol)?;
        self.prompt_cache_mode = mode;
        Ok(self)
    }

    pub fn with_responses_reasoning_effort(
        mut self,
        effort: ResponsesReasoningEffort,
    ) -> Result<Self, String> {
        effort.validate_protocol(self.config.protocol)?;
        self.responses_reasoning_effort = effort;
        Ok(self)
    }

    /// Pin the Chat thinking extension without changing protocols or silently
    /// removing the setting when an endpoint rejects it.
    pub fn with_chat_thinking(mut self, mode: ChatThinkingMode) -> Result<Self, String> {
        mode.validate_protocol(self.config.protocol)?;
        self.chat_thinking = mode;
        Ok(self)
    }

    /// Opt in only for a confirmed gateway protocol. This carries the
    /// existing opaque task-routing key; it cannot grant effects or prove hits.
    pub fn with_gateway_session(mut self, mode: GatewaySession) -> Self {
        self.gateway_session = mode;
        self
    }

    /// Pin a processing tier on both supported endpoints. An upstream rejection
    /// stays visible; the provider never silently removes it or changes models.
    pub fn with_service_tier(mut self, tier: OpenAiServiceTier) -> Self {
        self.service_tier = tier;
        self
    }

    /// The trusted host explicitly selects a relay that records an unfinished
    /// inference before authorizing a retry. Local timeouts and stream errors
    /// cannot authorize another request while that relay may still be working.
    /// The default preserves ordinary provider status/retry classification.
    pub fn with_relay_retry_authorization(mut self, enabled: bool) -> Self {
        self.require_relay_retry_authorization = enabled;
        self
    }

    /// Interpret budget refusals from a host-selected local relay. This
    /// does not enable the relay's separate retry authorization protocol.
    pub fn with_trusted_relay_stop_reasons(mut self, enabled: bool) -> Result<Self, String> {
        if enabled {
            let url = reqwest::Url::parse(&self.config.base_url)
                .map_err(|_| "invalid relay URL".to_owned())?;
            let loopback = url
                .host_str()
                .and_then(|host| {
                    host.trim_matches(['[', ']'])
                        .parse::<std::net::IpAddr>()
                        .ok()
                })
                .is_some_and(|ip| ip.is_loopback());
            if url.scheme() != "http"
                || !loopback
                || !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
            {
                return Err("relay stop reasons require a literal loopback HTTP endpoint".into());
            }
            self.client = model_http_client_builder(self.config.timeout)
                .no_proxy()
                .build()
                .map_err(|error| format!("build direct relay client: {error}"))?;
        }
        self.trust_relay_stop_reasons = enabled;
        Ok(self)
    }

    pub fn with_cumulative_budget_feedback(mut self, enabled: bool) -> Result<Self, String> {
        self.budget_feedback = if enabled {
            Some(budget_feedback::BudgetFeedbackTracker::shared(
                &self.config.base_url,
                &self.config.api_key,
            )?)
        } else {
            None
        };
        Ok(self)
    }

    fn validate_cache_capabilities(
        profile: Option<agent_contracts::ModelCacheCapabilities>,
        mode: OpenAiPromptCacheMode,
    ) -> Result<(), String> {
        if let Some(profile) = profile {
            let explicit =
                profile.mechanism == agent_contracts::CacheMechanism::ExplicitBreakpoints;
            if explicit != (mode == OpenAiPromptCacheMode::ResponsesExplicit) {
                return Err(
                    "declared cache mechanism conflicts with configured request mode".into(),
                );
            }
        }
        Ok(())
    }

    pub fn with_cache_capabilities(
        mut self,
        profile: Option<agent_contracts::ModelCacheCapabilities>,
    ) -> Result<Self, String> {
        Self::validate_cache_capabilities(profile, self.prompt_cache_mode)?;
        self.cache_capabilities = profile;
        Ok(self)
    }

    fn map_protocol_error(&self, error: ProtocolError) -> AgentError {
        if self.require_relay_retry_authorization && !error.relay_retry_authorized {
            deny_unqualified_transport_retry(error.error)
        } else {
            error.error
        }
    }
}

fn model_http_client_builder(timeout: Duration) -> reqwest::ClientBuilder {
    // The Runtime and RetryingTransport count and authorize attempts. HTTP
    // defaults must not move a prompt to a redirect or retry beneath them.
    Client::builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
}

#[async_trait]
impl ModelTransport for OpenAiProvider {
    fn model_tool_name(&self, canonical: &str) -> String {
        wire_names::to_wire_tool_name(canonical)
    }

    fn cache_capabilities(&self) -> Option<agent_contracts::ModelCacheCapabilities> {
        self.cache_capabilities.or(match self.prompt_cache_mode {
            OpenAiPromptCacheMode::ResponsesExplicit => {
                Some(agent_contracts::ModelCacheCapabilities {
                    mechanism: agent_contracts::CacheMechanism::ExplicitBreakpoints,
                    usage_reporting: agent_contracts::CacheUsageReporting::ReadWrite,
                })
            }
            OpenAiPromptCacheMode::ResponsesKeyed => {
                Some(agent_contracts::ModelCacheCapabilities {
                    mechanism: agent_contracts::CacheMechanism::AutomaticPrefix,
                    usage_reporting: agent_contracts::CacheUsageReporting::Read,
                })
            }
            _ => None,
        })
    }
    fn cumulative_budget_feedback(&self) -> Option<agent_contracts::CumulativeBudgetFeedback> {
        self.budget_feedback
            .as_ref()
            .map(|source| source.feedback())
    }
    async fn refresh_closeout_budget(
        &self,
        cancel: &agent_contracts::CancellationToken,
    ) -> Option<agent_contracts::CumulativeBudgetFeedback> {
        let tracker = self.budget_feedback.as_ref()?;
        tracker.refresh(cancel).await;
        Some(tracker.feedback())
    }
    fn prepare_request(&self, request: &mut ModelRequest) -> AgentResult<()> {
        self.prepare_adaptive_cache(request)
    }
    fn closeout_request_body_bytes(&self, request: &ModelRequest) -> Option<usize> {
        if self.config.protocol != OpenAiProtocol::ChatCompletions || self.adaptive_cache.is_some()
        {
            return None;
        }
        let codec = ToolNameCodec::from_request(request).ok()?;
        serde_json::to_vec(&self.chat_payload(request, &codec))
            .ok()
            .map(|bytes| bytes.len())
    }
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            streaming: true,
            tool_calls: true,
            max_output_tokens: self.config.max_output_tokens,
            context_window: self.config.context_window,
        }
    }

    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        self.complete_stream(request, &NoopSink).await
    }

    async fn complete_stream(
        &self,
        request: ModelRequest,
        sink: &dyn ModelEventSink,
    ) -> AgentResult<ModelOutput> {
        self.complete_stream_inner(request, sink, None).await
    }
}

impl OpenAiProvider {
    /// Inspect the actual serialized HTTP request and optional service-reported
    /// metadata without recording bodies or changing the request. This is an
    /// opt-in detailed diagnostic path. Runtime also attaches its independent,
    /// bounded generic cache diagnostics through ModelRequest.
    pub async fn complete_stream_observed(
        &self,
        request: ModelRequest,
        sink: &dyn ModelEventSink,
        observer: &dyn OpenAiCallObserver,
    ) -> AgentResult<ModelOutput> {
        self.complete_stream_inner(request, sink, Some(observer))
            .await
    }

    async fn complete_stream_inner(
        &self,
        mut request: ModelRequest,
        sink: &dyn ModelEventSink,
        observer: Option<&dyn OpenAiCallObserver>,
    ) -> AgentResult<ModelOutput> {
        if request.cancel.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        let owns_preparation = request.prepared_cache.is_none();
        self.prepare_adaptive_cache(&mut request)?;
        let prepared = request.prepared_cache.clone();
        if let Some(cache) = &prepared
            && !cache.begin_attempt_at(adaptive_cache::now_ms())
        {
            return Err(AgentError::Model(
                "prepared cache request attempt limit exceeded".into(),
            ));
        }
        let budget_call = self.budget_feedback.as_ref().map(|source| source.begin());
        let (result, unforwarded_relay_wait) = self
            .complete_prepared_stream(&request, sink, observer)
            .await;
        drop(budget_call);
        if let Some(source) = &self.budget_feedback {
            source.refresh(&request.cancel).await;
        }
        if let Some(cache) = &prepared {
            if unforwarded_relay_wait {
                cache.rollback_unforwarded_attempt();
            } else {
                cache.observe_attempt(match &result {
                    Ok(output) => Some(&output.usage),
                    Err(error) => error.reported_usage(),
                });
            }
            if owns_preparation {
                request.finish_cache_request(result.is_ok());
            }
        }
        result
    }

    async fn complete_prepared_stream(
        &self,
        request: &ModelRequest,
        sink: &dyn ModelEventSink,
        observer: Option<&dyn OpenAiCallObserver>,
    ) -> (AgentResult<ModelOutput>, bool) {
        let codec = match ToolNameCodec::from_request(request) {
            Ok(codec) => codec,
            Err(error) => return (Err(error), false),
        };
        let selected = match self.config.protocol {
            OpenAiProtocol::ChatCompletions => PROTOCOL_CHAT,
            OpenAiProtocol::Responses => PROTOCOL_RESPONSES,
            OpenAiProtocol::Auto => self.negotiated_protocol.load(Ordering::Acquire),
        };

        if selected == PROTOCOL_CHAT {
            return match self
                .complete_protocol_stream(request, sink, &codec, observer, PROTOCOL_CHAT)
                .await
            {
                Ok(output) => (Ok(output), false),
                Err(error) => {
                    let unforwarded = error.unforwarded_relay_wait;
                    (Err(self.map_protocol_error(error)), unforwarded)
                }
            };
        }
        if selected == PROTOCOL_RESPONSES {
            return match self
                .complete_protocol_stream(request, sink, &codec, observer, PROTOCOL_RESPONSES)
                .await
            {
                Ok(output) => (Ok(output), false),
                Err(error) => {
                    let unforwarded = error.unforwarded_relay_wait;
                    (Err(self.map_protocol_error(error)), unforwarded)
                }
            };
        }

        match self
            .complete_protocol_stream(request, sink, &codec, observer, PROTOCOL_RESPONSES)
            .await
        {
            Ok(output) => {
                self.negotiated_protocol
                    .store(PROTOCOL_RESPONSES, Ordering::Release);
                (Ok(output), false)
            }
            Err(error) if error.endpoint_unsupported && !self.require_relay_retry_authorization => {
                match self
                    .complete_protocol_stream(request, sink, &codec, observer, PROTOCOL_CHAT)
                    .await
                {
                    Ok(output) => {
                        self.negotiated_protocol
                            .store(PROTOCOL_CHAT, Ordering::Release);
                        (Ok(output), false)
                    }
                    Err(error) => {
                        let unforwarded = error.unforwarded_relay_wait;
                        (Err(self.map_protocol_error(error)), unforwarded)
                    }
                }
            }
            Err(error) => {
                let unforwarded = error.unforwarded_relay_wait;
                (Err(self.map_protocol_error(error)), unforwarded)
            }
        }
    }
}

struct ProtocolError {
    error: AgentError,
    endpoint_unsupported: bool,
    relay_retry_authorized: bool,
    unforwarded_relay_wait: bool,
}

struct ProtocolAttempt {
    protocol: ModelAttemptProtocol,
    diagnostic: Option<agent_contracts::CacheDiagnosticAttempt>,
    admitted: Option<u32>,
    local_refusal_binding: Option<String>,
}

impl ProtocolAttempt {
    fn admission_error(
        &self,
        response: &reqwest::Response,
        url: &str,
        trusted: bool,
    ) -> Option<AgentError> {
        let error = relay_admission_refusal(response, url, trusted)?;
        let mut headers = response.headers().get_all("x-relay-unforwarded").iter();
        let binding = headers.next().and_then(|h| h.to_str().ok());
        if trusted
            && self
                .local_refusal_binding
                .as_deref()
                .is_some_and(|v| binding == Some(v))
            && headers.next().is_none()
        {
            // The private relay attests that this specific HTTP attempt never
            // left admission. Other attempts retain their own accounting.
            return Some(AgentError::failed_with_usage(
                ModelUsage {
                    input_tokens: Some(0),
                    output_tokens: Some(0),
                    ..Default::default()
                },
                error,
            ));
        }
        Some(error)
    }
}

fn relay_stop_reason(
    headers: &reqwest::header::HeaderMap,
    actual_url: &str,
    expected_url: &str,
    relay_protocol_enabled: bool,
) -> Option<&'static str> {
    if !relay_protocol_enabled || actual_url != expected_url {
        return None;
    }
    let mut values = headers.get_all("x-relay-stop-reason").iter();
    let value = values.next()?.to_str().ok()?;
    if values.next().is_some() {
        return None;
    }
    match value {
        "input_limit" => Some("input_limit"),
        "output_limit" => Some("output_limit"),
        "request_limit" => Some("request_limit"),
        "price_limit" => Some("price_limit"),
        "budget_exceeded" => Some("budget_exceeded"),
        "usage_unknown" => Some("usage_unknown"),
        "responses_tool_item_identity_conflict" => Some("responses_tool_item_identity_conflict"),
        "ledger_write_failed" => Some("ledger_write_failed"),
        "request_in_flight" => Some("request_in_flight"),
        "closed" => Some("closed"),
        "retry_request_limit" => Some("retry_request_limit"),
        "retry_run_limit" => Some("retry_run_limit"),
        "retry_unknown_streak_limit" => Some("retry_unknown_streak_limit"),
        "retry_attempt_headroom" => Some("retry_attempt_headroom"),
        "retry_input_headroom" => Some("retry_input_headroom"),
        "retry_output_headroom" => Some("retry_output_headroom"),
        "retry_price_headroom" => Some("retry_price_headroom"),
        "retry_record_write_failed" => Some("retry_record_write_failed"),
        _ => None,
    }
}

fn relay_admission_refusal(
    response: &reqwest::Response,
    expected_url: &str,
    enabled: bool,
) -> Option<AgentError> {
    use agent_contracts::ModelAdmissionLimit;
    if response.status().as_u16() != 429 {
        return None;
    }
    let limit = match relay_stop_reason(
        response.headers(),
        response.url().as_str(),
        expected_url,
        enabled,
    )? {
        "input_limit" => ModelAdmissionLimit::Input,
        "output_limit" => ModelAdmissionLimit::Output,
        "request_limit" => ModelAdmissionLimit::Requests,
        "price_limit" => ModelAdmissionLimit::Cost,
        "budget_exceeded" => ModelAdmissionLimit::Budget,
        _ => return None,
    };
    Some(AgentError::ModelAdmissionRefused { limit })
}

fn relay_incomplete_reason(
    headers: &reqwest::header::HeaderMap,
    actual_url: &str,
    expected_url: &str,
    relay_protocol_enabled: bool,
) -> Option<ResponsesIncompleteReason> {
    // This describes a strict relay's buffered outcome. It never authorizes
    // replaying the same request or changing usage settlement/budgets.
    if relay_stop_reason(headers, actual_url, expected_url, relay_protocol_enabled)
        != Some("usage_unknown")
    {
        return None;
    }
    let mut values = headers.get_all("x-relay-incomplete-reason").iter();
    let value = values.next()?.to_str().ok()?;
    if values.next().is_some() {
        return None;
    }
    ResponsesIncompleteReason::parse(value)
}

fn http_failure_message(code: u16, body: &str, relay_stop: Option<&str>) -> String {
    let mut message = format!("HTTP {code}: {}", truncate_error_body(body));
    if let Some(reason) = relay_stop {
        message.push_str(&format!(" [relay_stop_reason={reason}]"));
    }
    message
}

fn relay_output_regeneration_authorized(
    response: &reqwest::Response,
    expected_url: &str,
    enabled: bool,
) -> bool {
    if response.status().as_u16() != 502
        || relay_incomplete_reason(
            response.headers(),
            response.url().as_str(),
            expected_url,
            enabled,
        ) != Some(ResponsesIncompleteReason::MaxOutputTokens)
    {
        return false;
    }
    let mut values = response
        .headers()
        .get_all("x-relay-output-limit-recovery")
        .iter();
    matches!(values.next(),Some(value) if value.as_bytes()==b"buffered_new_decision_v1")
        && values.next().is_none()
}

/// A header on the actual configured request endpoint is a host protocol
/// signal. Provider text, stream output and a redirected endpoint cannot
/// manufacture it. The relay issues this only after durable accounting.
fn relay_retry_authorized(response: &reqwest::Response, expected_url: &str) -> bool {
    if response.url().as_str() != expected_url
        || !matches!(response.status().as_u16(), 408 | 500 | 502 | 503 | 504)
    {
        return false;
    }
    let mut values = response
        .headers()
        .get_all("x-relay-retry-authorized")
        .iter();
    matches!(values.next(), Some(value) if value.as_bytes() == b"buffered_function_inference_v1")
        && values.next().is_none()
}

fn deny_unqualified_transport_retry(error: AgentError) -> AgentError {
    match error {
        AgentError::FailedWithUsage { usage, source } => AgentError::FailedWithUsage {
            usage,
            source: Box::new(deny_unqualified_transport_retry(*source)),
        },
        AgentError::Transport { message, .. } | AgentError::TransportRetryAfter { message, .. } => {
            AgentError::Transport {
                retryable: false,
                message,
            }
        }
        AgentError::ModelTransport {
            problem, message, ..
        } => AgentError::ModelTransport {
            problem,
            message,
            retryable: false,
        },
        other => other,
    }
}

impl ProtocolError {
    fn transport(retryable: bool, message: String) -> Self {
        Self {
            error: AgentError::Transport { retryable, message },
            endpoint_unsupported: false,
            relay_retry_authorized: false,
            unforwarded_relay_wait: false,
        }
    }

    fn interruption(problem: ModelTransportProblem, message: String) -> Self {
        Self::from(AgentError::ModelTransport {
            problem,
            retryable: true,
            message,
        })
    }

    fn response_read(error: LinesCodecError) -> Self {
        let timeout = matches!(&error, LinesCodecError::Io(error)
            if error.kind() == std::io::ErrorKind::TimedOut
                || error.get_ref().and_then(|source| source.downcast_ref::<reqwest::Error>())
                    .is_some_and(reqwest::Error::is_timeout));
        let problem = if timeout {
            ModelTransportProblem::Timeout
        } else {
            ModelTransportProblem::IncompleteStream
        };
        Self::interruption(problem, format!("stream error: {error}"))
    }

    fn http_transport(
        retryable: bool,
        retry_after: Option<RetryAfterMillis>,
        message: String,
        relay_retry_authorized: bool,
    ) -> Self {
        let error = match (retryable, retry_after) {
            (true, Some(retry_after_ms)) => AgentError::TransportRetryAfter {
                retry_after_ms,
                message,
            },
            _ => AgentError::Transport { retryable, message },
        };
        Self {
            error,
            endpoint_unsupported: false,
            relay_retry_authorized,
            unforwarded_relay_wait: false,
        }
    }

    fn relay_quota_wait(retry_after: Option<RetryAfterMillis>, message: String) -> Self {
        let mut error = Self::http_transport(true, retry_after, message, true);
        error.unforwarded_relay_wait = true;
        error
    }

    fn unsupported(code: u16, body: &str) -> Self {
        Self {
            error: AgentError::Transport {
                retryable: false,
                message: format!("HTTP {code}: {}", truncate_error_body(body)),
            },
            endpoint_unsupported: true,
            relay_retry_authorized: false,
            unforwarded_relay_wait: false,
        }
    }
}

impl From<AgentError> for ProtocolError {
    fn from(error: AgentError) -> Self {
        Self {
            error,
            endpoint_unsupported: false,
            relay_retry_authorized: false,
            unforwarded_relay_wait: false,
        }
    }
}

/// QB (review Q3): the ONE usage-settlement exit per network attempt. An
/// error leaving a stream read is sealed with the attempt accumulator's
/// final snapshot — the provider already billed those bytes — unless the
/// error already carries this attempt's evidence (cancel branch, terminal
/// arms): an already-settled error is never added to again. A snapshot with
/// no reported counter leaves the plain typed error untouched, so a
/// usage-less failure keeps its Unknown semantics instead of an invented
/// empty envelope.
fn seal_attempt_usage(error: ProtocolError, usage: Option<ModelUsage>) -> ProtocolError {
    if error.error.reported_usage().is_some() {
        return error;
    }
    ProtocolError {
        error: AgentError::failed_with_usage(usage.unwrap_or_default(), error.error),
        endpoint_unsupported: error.endpoint_unsupported,
        relay_retry_authorized: error.relay_retry_authorized,
        unforwarded_relay_wait: error.unforwarded_relay_wait,
    }
}

impl OpenAiProvider {
    async fn complete_protocol_stream(
        &self,
        request: &ModelRequest,
        sink: &dyn ModelEventSink,
        codec: &ToolNameCodec,
        observer: Option<&dyn OpenAiCallObserver>,
        protocol: u8,
    ) -> Result<ModelOutput, ProtocolError> {
        let mut attempt = ProtocolAttempt {
            protocol: if protocol == PROTOCOL_CHAT {
                ModelAttemptProtocol::ChatCompletions
            } else {
                ModelAttemptProtocol::Responses
            },
            diagnostic: request
                .cache_diagnostics
                .as_ref()
                .map(|trace| trace.attempt()),
            admitted: None,
            local_refusal_binding: None,
        };
        let result = if protocol == PROTOCOL_CHAT {
            self.complete_chat_stream(request, sink, codec, observer, &mut attempt)
                .await
        } else {
            self.complete_responses_stream(request, sink, codec, observer, &mut attempt)
                .await
        };
        let usage = match &result {
            Ok(output) => Some(&output.usage),
            Err(error) => error.error.reported_usage(),
        };
        if let Some(diagnostic) = attempt.diagnostic {
            diagnostic.finish(usage, result.is_ok());
        }
        if let (Some(audit), Some(number)) = (&request.attempt_observer, attempt.admitted)
            && let Err(error) = audit.settle(number, usage).await
        {
            return Err(ProtocolError::from(AgentError::failed_with_usage(
                usage.cloned().unwrap_or_default(),
                error,
            )));
        }
        result
    }

    async fn send_wire_request(
        &self,
        url: &str,
        payload: &Value,
        observer: Option<&dyn OpenAiCallObserver>,
        request: &ModelRequest,
        attempt: &mut ProtocolAttempt,
    ) -> Result<reqwest::Response, ProtocolError> {
        let cancel = &request.cancel;
        let protocol = match attempt.protocol {
            ModelAttemptProtocol::ChatCompletions => "chat_completions",
            ModelAttemptProtocol::Responses => "responses",
        };
        if cancel.is_cancelled() {
            return Err(ProtocolError::from(AgentError::Cancelled));
        }
        let builder = self
            .client
            .post(url)
            .bearer_auth(&self.config.api_key)
            .json(payload);
        let mut outgoing = self
            .gateway_session
            .apply(builder, request.prompt_cache_key.as_deref())
            .map_err(ProtocolError::from)?
            .build()
            .map_err(|error| ProtocolError::transport(true, format!("request failed: {error}")))?;
        if self.trust_relay_stop_reasons
            && let Some(body) = outgoing.body().and_then(reqwest::Body::as_bytes)
        {
            let nonce = agent_contracts::OperationId::new().to_string();
            attempt.local_refusal_binding = Some(format!(
                "v1/{nonce}/{}",
                agent_contracts::ContentDigest::sha256_bytes(body)
            ));
            outgoing.headers_mut().insert(
                "x-relay-admission-attempt",
                nonce.parse().expect("UUID is a header value"),
            );
            if let Some(op) = request
                .attempt_observer
                .as_ref()
                .and_then(|o| o.operation_id())
            {
                outgoing.headers_mut().insert(
                    "x-relay-operation",
                    op.to_string().parse().expect("UUID is a header value"),
                );
            }
        }
        if let Some(body) = outgoing.body().and_then(reqwest::Body::as_bytes) {
            diagnostics::observe_request(observer, protocol, body, payload);
        }
        let send = async {
            if let Some(audit) = &request.attempt_observer {
                attempt.admitted = Some(audit.admit(attempt.protocol).await?);
                if cancel.is_cancelled() {
                    return Err(ProtocolError::from(AgentError::Cancelled));
                }
            }
            if let Some(diagnostic) = &mut attempt.diagnostic
                && let Some(body) = outgoing.body().and_then(reqwest::Body::as_bytes)
            {
                let routing = cache_diagnostics::routing_digest(outgoing.headers());
                diagnostic.observe_wire(
                    cache_diagnostics::capture(protocol, body, payload)
                        .with_routing_digest(routing)
                        .with_input_kinds(cache_diagnostics::input_kinds(payload, request)),
                );
            }
            self.client.execute(outgoing).await.map_err(|error| {
                let message = format!("request failed: {error}");
                if error.is_timeout() {
                    ProtocolError::interruption(ModelTransportProblem::Timeout, message)
                } else {
                    ProtocolError::transport(true, message)
                }
            })
        };
        let response = tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(ProtocolError::from(AgentError::Cancelled)),
            result = send => result,
        }?;
        if let Some(wait) = quota::descriptor(
            response.status().as_u16(),
            response.headers(),
            response.url().as_str(),
            url,
            self.require_relay_retry_authorization && protocol == "responses",
            quota::now_ms(),
        ) {
            drop(response);
            let delay = quota::wait(wait, &self.config.api_key, cancel)
                .await
                .map_err(|error| {
                    let mut error = ProtocolError::from(error);
                    error.unforwarded_relay_wait = true;
                    error
                })?;
            // No model output was delivered and the trusted relay confirmed
            // this attempt was never forwarded upstream.
            return Err(ProtocolError::relay_quota_wait(
                delay,
                "trusted relay quota wait ended with an exact-body retry grant".into(),
            ));
        }
        Ok(response)
    }

    fn chat_payload(&self, request: &ModelRequest, codec: &ToolNameCodec) -> Value {
        let mut payload = build_chat_wire_request(request, &self.config, codec);
        self.prompt_cache_mode
            .apply_chat_key(&mut payload, request.prompt_cache_key.as_deref());
        self.chat_thinking.apply(&mut payload);
        self.service_tier.apply(&mut payload);
        payload
    }

    async fn complete_chat_stream(
        &self,
        request: &ModelRequest,
        sink: &dyn ModelEventSink,
        codec: &ToolNameCodec,
        observer: Option<&dyn OpenAiCallObserver>,
        attempt: &mut ProtocolAttempt,
    ) -> Result<ModelOutput, ProtocolError> {
        let payload = self.chat_payload(request, codec);
        let url = format!(
            "{}/chat/completions",
            self.config.base_url.trim_end_matches('/')
        );

        let response = self
            .send_wire_request(&url, &payload, observer, request, attempt)
            .await?;

        let status = response.status();
        if !status.is_success() {
            let code = status.as_u16();
            if let Some(error) =
                attempt.admission_error(&response, &url, self.trust_relay_stop_reasons)
            {
                diagnostics::observe_http_error(observer, "chat_completions", code, "", None);
                cache_diagnostics::rejected(&mut attempt.diagnostic, code, "");
                return Err(ProtocolError::from(error));
            }
            let relay_authorized = relay_retry_authorized(&response, &url);
            let relay_stop = relay_stop_reason(
                response.headers(),
                response.url().as_str(),
                &url,
                self.require_relay_retry_authorization,
            );
            let retry_after =
                parse_retry_after(response.headers().get(RETRY_AFTER), SystemTime::now());
            let body = bounded_error_body(response, self.config.timeout, &request.cancel)
                .await
                .map_err(ProtocolError::from)?;
            diagnostics::observe_http_error(observer, "chat_completions", code, &body, None);
            cache_diagnostics::rejected(&mut attempt.diagnostic, code, &body);
            return Err(ProtocolError::http_transport(
                relay_authorized || http_status_retryable(code, &body),
                retry_after,
                http_failure_message(code, &body, relay_stop),
                relay_authorized,
            ));
        }

        let byte_stream = response.bytes_stream().map_err(std::io::Error::other);
        let reader = StreamReader::new(byte_stream);
        let mut lines = FramedRead::new(
            reader,
            LinesCodec::new_with_max_length(self.config.max_stream_bytes.max(1)),
        );

        let max_stream_bytes = self.config.max_stream_bytes;
        // QB (review Q3): the attempt's read loop is separated from its
        // usage settlement. Every exit below funnels into this one
        // accumulator, and `seal_attempt_usage` closes it exactly once.
        let mut accumulator = StreamAccumulator::default();
        let read = async {
            let mut total_bytes = 0usize;
            let mut framer = SseEventFramer::new(max_stream_bytes);
            let mut saw_done = false;
            // A stream that stops delivering bytes without closing is a stalled
            // connection, not a slow model: bound the silent gap so the turn
            // fails retryable instead of hanging until the peer gives up.
            let mut idle_deadline = tokio::time::Instant::now() + self.config.timeout;
            loop {
                tokio::select! {
                    _ = request.cancel.cancelled() => {
                        // C4 (R6): counters this in-flight attempt already
                        // reported stay evidence. The retry wrapper unwraps the
                        // plain cancellation and settles the numbers on its
                        // terminal stage record.
                        let usage = accumulator.usage.clone().unwrap_or_default();
                        return Err(ProtocolError::from(AgentError::failed_with_usage(
                            usage,
                            AgentError::Cancelled,
                        )));
                    }
                    _ = tokio::time::sleep_until(idle_deadline) => {
                        return Err(ProtocolError::interruption(
                            ModelTransportProblem::Timeout,
                            format!(
                                "provider stream stalled: no bytes for {:?}",
                                self.config.timeout
                            ),
                        ));
                    }
                    line = lines.next() => {
                        idle_deadline = tokio::time::Instant::now() + self.config.timeout;
                        match line {
                            Some(Ok(line)) => {
                                // Every decoded line counts toward the stream
                                // cap (line content plus its newline): a
                                // provider that streams without end is refused
                                // instead of growing the accumulator forever.
                                total_bytes = total_bytes.saturating_add(line.len() + 1);
                                if total_bytes > max_stream_bytes {
                                    return Err(ProtocolError::transport(
                                        false,
                                        format!(
                                            "stream exceeded the {max_stream_bytes} byte cap; provider response is not bounded"
                                        ),
                                    ));
                                }
                                match framer.push_line(&line) {
                                    Ok(Some(event)) => {
                                        if event.data == "[DONE]" {
                                            saw_done = true;
                                            break;
                                        }
                                        match parse_wire_chunk(&event.data)
                                            .map_err(ProtocolError::from)?
                                        {
                                            Some(chunk) => {
                                                diagnostics::observe_chat_response(observer, &event.data);
                                                for event in accumulator.apply(&chunk)
                                                    .map_err(ProtocolError::from)?
                                                {
                                                    sink.on_chunk(codec.remap_chunk(event)).await.map_err(ProtocolError::from)?;
                                                }
                                            }
                                            None => tracing::debug!(%event.data, "ignoring unknown Chat Completions extension event"),
                                        }
                                    }
                                    Ok(None) => {}
                                    Err(message) => {
                                        return Err(ProtocolError::transport(false, message));
                                    }
                                }
                            }
                            Some(Err(LinesCodecError::MaxLineLengthExceeded)) => {
                                return Err(ProtocolError::transport(
                                    false,
                                    format!(
                                        "SSE line exceeded the {max_stream_bytes} byte cap before framing"
                                    ),
                                ));
                            }
                            Some(Err(error)) => {
                                return Err(ProtocolError::response_read(error));
                            }
                            None => {
                                // The stream closed without a trailing blank
                                // line; flush a residual event per the SSE spec.
                                if let Some(event) = framer.finish() {
                                    if event.data == "[DONE]" {
                                        saw_done = true;
                                    } else if let Some(chunk) =
                                        parse_wire_chunk(&event.data).map_err(ProtocolError::from)?
                                    {
                                        diagnostics::observe_chat_response(observer, &event.data);
                                        for event in accumulator.apply(&chunk)
                                            .map_err(ProtocolError::from)?
                                        {
                                            sink.on_chunk(codec.remap_chunk(event))
                                                .await
                                                .map_err(ProtocolError::from)?;
                                        }
                                    }
                                }
                                break;
                            }
                        }
                    }
                }
            }

            // COST-7 (R3-12): read the accumulated usage BEFORE any failure
            // return — a stream the provider already billed must not have its
            // known counters downgraded to unknown by the failure itself.
            let usage = accumulator.usage.clone().unwrap_or_default();

            // finish_reason = length means the model hit its output cap: the
            // accumulated text is a truncated prefix, not a complete answer
            // (PROVIDER-02).
            if accumulator.take_output_limit() {
                return Err(ProtocolError::from(AgentError::failed_with_usage(
                    usage,
                    AgentError::ModelOutputLimit {
                        reason: accumulator.take_terminal_error().unwrap_or_else(|| {
                            "Chat Completions stream ended with finish_reason=length".into()
                        }),
                    },
                )));
            }
            if let Some(message) = accumulator.take_terminal_error() {
                return Err(ProtocolError::from(AgentError::failed_with_usage(
                    usage,
                    AgentError::Transport {
                        retryable: true,
                        message,
                    },
                )));
            }
            if !saw_done {
                return Err(ProtocolError::from(AgentError::failed_with_usage(
                    usage,
                    AgentError::ModelTransport {
                        problem: ModelTransportProblem::IncompleteStream,
                        retryable: true,
                        message: "Chat Completions stream ended before the [DONE] marker".into(),
                    },
                )));
            }
            // Take the accumulated state out by value: the outer accumulator
            // stays a borrowed, drained shell, so the outer seal below can
            // still read (now empty) usage without a borrow conflict. Every
            // failure from here on already travels with this attempt's
            // snapshot, so nothing can be double-added.
            let (content, tool_calls) =
                std::mem::take(&mut accumulator)
                    .finalize()
                    .map_err(|error| {
                        ProtocolError::from(AgentError::failed_with_usage(usage.clone(), error))
                    })?;
            let tool_calls = codec.remap_calls(tool_calls);
            // C4 (R6): a Done-sink failure must not discard the usage this
            // (billed) attempt already reported.
            sink.on_chunk(ModelChunk::Done).await.map_err(|error| {
                ProtocolError::from(AgentError::failed_with_usage(usage.clone(), error))
            })?;

            Ok(ModelOutput {
                content,
                tool_calls,
                usage,
                response_state: None,
            })
        };
        match read.await {
            Ok(output) => Ok(output),
            Err(error) => Err(seal_attempt_usage(error, accumulator.usage.clone())),
        }
    }

    async fn complete_responses_stream(
        &self,
        request: &ModelRequest,
        sink: &dyn ModelEventSink,
        codec: &ToolNameCodec,
        observer: Option<&dyn OpenAiCallObserver>,
        attempt: &mut ProtocolAttempt,
    ) -> Result<ModelOutput, ProtocolError> {
        let rendered;
        let payload = if let Some(prepared) = &request.prepared_cache {
            prepared.payload()
        } else {
            let mut payload =
                build_responses_wire_request(request, &self.config, codec, self.prompt_cache_mode);
            self.responses_reasoning_effort.apply(&mut payload);
            self.service_tier.apply(&mut payload);
            rendered = payload;
            &rendered
        };
        let url = format!("{}/responses", self.config.base_url.trim_end_matches('/'));
        let response = self
            .send_wire_request(&url, payload, observer, request, attempt)
            .await?;

        let status = response.status();
        if !status.is_success() {
            let code = status.as_u16();
            if let Some(error) =
                attempt.admission_error(&response, &url, self.trust_relay_stop_reasons)
            {
                diagnostics::observe_http_error(observer, "responses", code, "", None);
                cache_diagnostics::rejected(&mut attempt.diagnostic, code, "");
                return Err(ProtocolError::from(error));
            }
            let relay_authorized = relay_retry_authorized(&response, &url);
            let relay_stop = relay_stop_reason(
                response.headers(),
                response.url().as_str(),
                &url,
                self.require_relay_retry_authorization,
            );
            let incomplete_reason = relay_incomplete_reason(
                response.headers(),
                response.url().as_str(),
                &url,
                self.require_relay_retry_authorization,
            );
            let output_regeneration = relay_output_regeneration_authorized(
                &response,
                &url,
                self.require_relay_retry_authorization,
            );
            let retry_after =
                parse_retry_after(response.headers().get(RETRY_AFTER), SystemTime::now());
            let body = bounded_error_body(response, self.config.timeout, &request.cancel)
                .await
                .map_err(ProtocolError::from)?;
            diagnostics::observe_http_error(observer, "responses", code, &body, incomplete_reason);
            cache_diagnostics::rejected(&mut attempt.diagnostic, code, &body);
            if responses_endpoint_unsupported(code, &body) {
                return Err(ProtocolError::unsupported(code, &body));
            }
            let mut message = http_failure_message(code, &body, relay_stop);
            if let Some(reason) = incomplete_reason {
                message.push_str(&format!(" [relay_incomplete_reason={}]", reason.as_str()));
            }
            if output_regeneration {
                // Keep transport retry disabled. Runtime may make a new,
                // smaller decision; the relay retains the old reservation.
                return Err(ProtocolError::from(AgentError::ModelOutputLimit {
                    reason: message,
                }));
            }
            return Err(ProtocolError::http_transport(
                relay_authorized || http_status_retryable(code, &body),
                retry_after,
                message,
                relay_authorized,
            ));
        }

        let byte_stream = response.bytes_stream().map_err(std::io::Error::other);
        let reader = StreamReader::new(byte_stream);
        let mut lines = FramedRead::new(
            reader,
            LinesCodec::new_with_max_length(self.config.max_stream_bytes.max(1)),
        );
        let max_stream_bytes = self.config.max_stream_bytes;
        // QB (review Q3): same settlement split as the Chat path — one
        // accumulator per attempt, one sealing exit for every failure.
        let mut accumulator = ResponsesAccumulator::default();
        let read = async {
            let mut total_bytes = 0usize;
            let mut framer = SseEventFramer::new(max_stream_bytes);
            // Same stalled-connection bound as the chat path: fail retryable
            // instead of hanging on a silent peer.
            let mut idle_deadline = tokio::time::Instant::now() + self.config.timeout;
            loop {
                tokio::select! {
                    _ = request.cancel.cancelled() => {
                        // C4 (R6): see the Chat path — keep the in-flight
                        // attempt's reported counters as evidence.
                        let usage = accumulator.usage().unwrap_or_default();
                        return Err(ProtocolError::from(AgentError::failed_with_usage(
                            usage,
                            AgentError::Cancelled,
                        )));
                    }
                    _ = tokio::time::sleep_until(idle_deadline) => {
                        return Err(ProtocolError::interruption(
                            ModelTransportProblem::Timeout,
                            format!(
                                "provider stream stalled: no bytes for {:?}",
                                self.config.timeout
                            ),
                        ));
                    }
                    line = lines.next() => {
                        idle_deadline = tokio::time::Instant::now() + self.config.timeout;
                        match line {
                            Some(Ok(line)) => {
                                total_bytes = total_bytes.saturating_add(line.len() + 1);
                                if total_bytes > max_stream_bytes {
                                    return Err(ProtocolError::transport(
                                        false,
                                        format!("stream exceeded the {max_stream_bytes} byte cap; provider response is not bounded"),
                                    ));
                                }
                                match framer.push_line(&line) {
                                    Ok(Some(frame)) => {
                                        if frame.data == "[DONE]" { break; }
                                        let event = parse_responses_event(&frame.data)
                                            .map_err(ProtocolError::from)?;
                                        crate::sse::validate_sse_event_routing(
                                            frame.event.as_deref(),
                                            &event,
                                        )
                                        .map_err(ProtocolError::from)?;
                                        diagnostics::observe_response(observer, "responses", &event);
                                        for chunk in accumulator.apply(&event).map_err(ProtocolError::from)? {
                                            sink.on_chunk(codec.remap_chunk(chunk)).await.map_err(ProtocolError::from)?;
                                        }
                                        if accumulator.is_completed() {
                                            break;
                                        }
                                    }
                                    Ok(None) => {}
                                    Err(message) => {
                                        return Err(ProtocolError::transport(false, message));
                                    }
                                }
                            }
                            Some(Err(LinesCodecError::MaxLineLengthExceeded)) => {
                                return Err(ProtocolError::transport(
                                    false,
                                    format!("SSE line exceeded the {max_stream_bytes} byte cap before framing"),
                                ));
                            }
                            Some(Err(error)) => {
                                return Err(ProtocolError::response_read(error));
                            }
                            None => {
                                // Stream closed without a trailing blank line;
                                // flush a residual event per the SSE spec.
                                if let Some(frame) = framer.finish()
                                    && frame.data != "[DONE]"
                                {
                                    let event = parse_responses_event(&frame.data)
                                        .map_err(ProtocolError::from)?;
                                    // The EOF-flushed residual frame goes
                                    // through the same event/data routing
                                    // consistency check as every blank-line
                                    // terminated frame (PROVIDER-03).
                                    crate::sse::validate_sse_event_routing(
                                        frame.event.as_deref(),
                                        &event,
                                    )
                                    .map_err(ProtocolError::from)?;
                                    diagnostics::observe_response(observer, "responses", &event);
                                    for chunk in accumulator.apply(&event).map_err(ProtocolError::from)? {
                                        sink.on_chunk(codec.remap_chunk(chunk)).await.map_err(ProtocolError::from)?;
                                    }
                                }
                                break;
                            }
                        }
                    }
                }
            }

            // COST-7 (R3-12): the usage evidence is read before any failure
            // return and travels with the typed failure when the provider
            // already reported counters.
            let usage = accumulator.usage().unwrap_or_default();

            if let Some(error) = accumulator.take_terminal_error() {
                let source = match error.kind {
                    ResponseStreamErrorKind::OutputLimit => AgentError::ModelOutputLimit {
                        reason: error.message,
                    },
                    ResponseStreamErrorKind::Model => AgentError::Model(error.message),
                    ResponseStreamErrorKind::Transport => AgentError::Transport {
                        retryable: error.retryable,
                        message: error.message,
                    },
                };
                return Err(ProtocolError::from(AgentError::failed_with_usage(
                    usage, source,
                )));
            }
            if !accumulator.is_completed() {
                return Err(ProtocolError::from(AgentError::failed_with_usage(
                    usage,
                    AgentError::ModelTransport {
                        problem: ModelTransportProblem::IncompleteStream,
                        retryable: true,
                        message: "Responses stream ended before the response.completed marker"
                            .into(),
                    },
                )));
            }
            // Same take-by-value as the Chat path: every failure from here
            // on already carries this attempt's snapshot.
            let mut output = std::mem::take(&mut accumulator)
                .finalize_with_state(responses_provider_key(&self.config))
                .map_err(|error| {
                    ProtocolError::from(AgentError::failed_with_usage(usage, error))
                })?;
            output.tool_calls = codec.remap_calls(output.tool_calls);
            // C4 (R6): a Done-sink failure must not discard the usage this
            // (billed) attempt already reported.
            sink.on_chunk(ModelChunk::Done).await.map_err(|error| {
                ProtocolError::from(AgentError::failed_with_usage(output.usage.clone(), error))
            })?;
            Ok(output)
        };
        match read.await {
            Ok(output) => Ok(output),
            Err(error) => Err(seal_attempt_usage(error, accumulator.usage())),
        }
    }
}

fn build_chat_wire_request(
    request: &ModelRequest,
    config: &OpenAiConfig,
    codec: &ToolNameCodec,
) -> Value {
    // Unconfirmed Chat endpoints retain their historical wire bytes. The
    // explicit ChatKeyed opt-in adds only routing metadata at the send site;
    // no Chat mode translates a write policy into unsupported breakpoints.
    let messages: Vec<Value> = request
        .messages
        .iter()
        .map(|message| {
            let mut wire = json!({
                "role": role_name(message.role),
                "content": message.content,
            });
            if message.role == ModelRole::Assistant && !message.tool_calls.is_empty() {
                // OpenAI serializes arguments as a JSON string inside tool_calls.
                wire["tool_calls"] = json!(
                    message
                        .tool_calls
                        .iter()
                        .map(|call| {
                            json!({
                                "id": call.id,
                                "type": "function",
                                "function": {
                                    "name": codec.to_wire(&call.name),
                                    "arguments": call.arguments.to_string(),
                                }
                            })
                        })
                        .collect::<Vec<_>>()
                );
            }
            if message.role == ModelRole::Tool {
                // Tool results pair via tool_call_id; name is not part of the
                // OpenAI tool-message shape.
                if let Some(call_id) = &message.tool_call_id {
                    wire["tool_call_id"] = json!(call_id);
                }
            } else if let Some(name) = &message.name {
                wire["name"] = json!(name);
            }
            wire
        })
        .collect();

    let tools: Vec<Value> = request
        .tools
        .iter()
        .map(|tool| {
            json!({
                "type": "function",
                "function": {
                    "name": codec.to_wire(&tool.name),
                    "description": tool.description,
                    "parameters": tool.input_schema,
                }
            })
        })
        .collect();

    let mut wire = json!({
        "model": config.model,
        "messages": messages,
        "tools": tools,
        "stream": true,
    });
    if !request.tools.is_empty() && request.metadata["runtime_serial_tool_recovery"] == true {
        wire["parallel_tool_calls"] = json!(false);
    }
    // Per-provider wire negotiation: not every OpenAI-compatible endpoint
    // accepts stream_options or max_tokens, so both are configurable.
    if config.send_stream_options {
        wire["stream_options"] = json!({ "include_usage": true });
    }
    if config.send_max_tokens {
        // COST-4 (D02): a request-level ceiling (the compactor's
        // bounded-output contract) overrides the transport's profile cap —
        // generation is limited, not merely truncated afterwards.
        wire["max_tokens"] = json!(
            request
                .max_output_tokens
                .unwrap_or(config.max_output_tokens as u32)
        );
    }
    if let SamplingPolicy::Temperature(temperature) = config.sampling {
        wire["temperature"] = json!(temperature);
    }
    wire
}

/// V6 (4f6eb7ff review): the content-block types the official
/// prompt-caching guide documents as hosts for an explicit
/// `prompt_cache_breakpoint` — the breakpoint rides ON such a block inside
/// `content` (role items) or inside `output` (`function_call_output`
/// items; the guide's multi-turn agent example wraps tool results as
/// `output: [{"type": "input_text", ...}]`, because a tool result is the
/// NEXT request's input). There is no documented input-item-level (sibling)
/// breakpoint field, and `function_call` items cannot host one at all.
pub(crate) const BREAKPOINT_BLOCK_TYPES: [&str; 3] = ["input_text", "input_image", "input_file"];

/// The recorded outcome of placing one declared breakpoint on its wire
/// item's block-bearing field (`content`/`output`). Dropped hints are a
/// testable record, not a silent reshape into an undocumented form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeclaredBreakpointPlacement {
    /// Attached to a supported content block; a bare string was rewritten
    /// into a single `input_text` block carrying the breakpoint.
    PlacedOnContentBlock,
    /// The payload has no officially supported block to host the
    /// breakpoint (no block array at all, or no block of a supported
    /// type): the hint is dropped and the caller records why.
    DroppedNoSupportedBlock,
}

/// ONE typed placement rule for every declared-breakpoint host shape:
/// - string payload → rewritten into a single supported `input_text` block
///   carrying the breakpoint (the documented form for both plain message
///   content and `function_call_output.output`);
/// - block array → the LAST supported block hosts the breakpoint;
/// - anything else → the hint is dropped (never the undocumented
///   input-item sibling field).
pub(crate) fn place_declared_breakpoint(payload: &mut Value) -> DeclaredBreakpointPlacement {
    match payload {
        Value::String(text) => {
            let text = std::mem::take(text);
            *payload = json!([{
                "type": "input_text",
                "text": text,
                "prompt_cache_breakpoint": {"mode": "explicit"},
            }]);
            DeclaredBreakpointPlacement::PlacedOnContentBlock
        }
        Value::Array(blocks) => {
            for block in blocks.iter_mut().rev() {
                let supported = block
                    .get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|kind| BREAKPOINT_BLOCK_TYPES.contains(&kind));
                if supported {
                    block["prompt_cache_breakpoint"] = json!({"mode": "explicit"});
                    return DeclaredBreakpointPlacement::PlacedOnContentBlock;
                }
            }
            DeclaredBreakpointPlacement::DroppedNoSupportedBlock
        }
        _ => DeclaredBreakpointPlacement::DroppedNoSupportedBlock,
    }
}

fn responses_provider_key(config: &OpenAiConfig) -> String {
    // Account/endpoint/model identity is private and one-way, never a key,
    // task authority or a server-side conversation reference.
    agent_contracts::ContentDigest::sha256_bytes(
        format!(
            "responses\n{}\n{}\n{}",
            config.base_url, config.model, config.api_key
        )
        .as_bytes(),
    )
    .to_string()
}

fn build_responses_wire_request(
    request: &ModelRequest,
    config: &OpenAiConfig,
    codec: &ToolNameCodec,
    cache_mode: OpenAiPromptCacheMode,
) -> Value {
    build_responses_wire_mapped(request, config, codec, cache_mode, None)
}

fn build_responses_wire_mapped(
    request: &ModelRequest,
    config: &OpenAiConfig,
    codec: &ToolNameCodec,
    cache_mode: OpenAiPromptCacheMode,
    mut rendered_messages: Option<&mut Vec<adaptive_cache::RenderedMessage>>,
) -> Value {
    let confirmed_explicit = cache_mode == OpenAiPromptCacheMode::ResponsesExplicit;
    let boundary_index = confirmed_explicit
        .then(|| request.prompt_reuse_boundary())
        .flatten()
        .map(|boundary| boundary.message_count() - 1);
    // N04: the declared multi-breakpoint list (B0 = end of the stable
    // policy, B1 = end of the declared epoch evidence) is mapped per item.
    // The indexes name FLAT request messages under the last-non-empty rule;
    // the wire input skips empty messages and expands assistant tool calls,
    // so each breakpoint attaches to the LAST wire item its message
    // produced — never to a shifted position. When the declared list is
    // absent, the legacy single-boundary hint keeps its historical shape.
    let mut declared_breakpoints: std::collections::HashSet<usize> = if confirmed_explicit {
        request.cache_breakpoints.iter().copied().collect()
    } else {
        std::collections::HashSet::new()
    };
    // Default `ProtocolBeforeContext` binds `protocol_reuse_boundary` rather
    // than the legacy `prompt_reuse_boundary`. When `ResponsesExplicit` is
    // enabled without adaptive cache planning, map the verified static and
    // stable protocol boundaries instead of emitting explicit mode with zero
    // breakpoints.
    let mut protocol_explicit_breakpoints = false;
    if confirmed_explicit
        && boundary_index.is_none()
        && declared_breakpoints.is_empty()
        && let Some(proof) = request.protocol_reuse_boundary()
    {
        if proof.static_end() > 0 {
            declared_breakpoints.insert(proof.static_end() - 1);
        }
        if proof.stable_end() > proof.static_end() {
            declared_breakpoints.insert(proof.stable_end() - 1);
        }
        protocol_explicit_breakpoints = !declared_breakpoints.is_empty();
    }
    let mut placed_protocol_breakpoint = false;
    let mut input = Vec::with_capacity(request.messages.len());
    let provider_key = responses_provider_key(config);
    for (message_index, message) in request.messages.iter().enumerate() {
        let first_new_item = input.len();
        let replay = message.response_state.as_ref().filter(|state| {
            message.role == ModelRole::Assistant
                && state.protocol == "openai.responses.v1"
                && state.provider_key == provider_key
                && state
                    .omitted_reason
                    .as_deref()
                    .is_none_or(|reason| reason == "input_budget_partial_reasoning")
                && !state.items.is_empty()
                && state.items.len() <= agent_contracts::MAX_MODEL_RESPONSE_STATE_ITEMS
                && serde_json::to_vec(&state.items)
                    .is_ok_and(|v| v.len() <= agent_contracts::MAX_MODEL_RESPONSE_STATE_BYTES)
                && (!responses::has_public_replay_message(&state.items)
                    || responses::public_replay_text_matches(&state.items, &message.content))
                && state.items.iter().all(|item| match item["type"].as_str() {
                    Some("reasoning") => {
                        item["encrypted_content"].is_string() || item["summary"].is_array()
                    }
                    Some("message") => item["role"].as_str().is_none_or(|role| role == "assistant"),
                    Some("function_call") => message.tool_calls.iter().any(|call| {
                        item["call_id"] == call.id
                            && item["name"].as_str().is_some_and(|name| {
                                codec.decode_wire_name(name) == codec.decode_wire_name(&call.name)
                            })
                            && item["arguments"]
                                .as_str()
                                .and_then(|v| agent_contracts::parse_arguments_strict(v).ok())
                                .as_ref()
                                == Some(&call.arguments)
                    }),
                    _ => false,
                })
                && message.tool_calls.iter().all(|call| {
                    state
                        .items
                        .iter()
                        .filter(|item| {
                            item["type"] == "function_call" && item["call_id"] == call.id
                        })
                        .count()
                        == 1
                })
        });
        if let Some(state) = replay {
            if !message.content.is_empty() && !responses::has_public_replay_message(&state.items) {
                // Some endpoints stream text and give only reasoning or
                // calls in the terminal snapshot. Keep the captured tools
                // and include the missing public text before the first call.
                let first_call = state
                    .items
                    .iter()
                    .position(|item| item["type"] == "function_call")
                    .unwrap_or(state.items.len());
                input.extend(state.items[..first_call].iter().cloned());
                let mut public = json!({"role":"assistant", "content":message.content});
                if let Some(phase @ ("commentary" | "final_answer")) = state.phase.as_deref() {
                    public["phase"] = json!(phase);
                }
                input.push(public);
                input.extend(state.items[first_call..].iter().cloned());
            } else {
                input.extend(state.items.iter().cloned());
            }
        } else {
            if message.response_state.is_some() {
                input.push(json!({"role":"user", "content":"PROVIDER CONTINUATION: unavailable or omitted for this exchange (bounded state/profile validation). Public commentary and executed call receipts remain; this is not task completion or retry authority."}));
            }
            match message.role {
                ModelRole::System | ModelRole::User | ModelRole::Assistant => {
                    if !message.content.is_empty() {
                        let content = if boundary_index == Some(message_index)
                            && !declared_breakpoints.contains(&message_index)
                        {
                            json!([{
                                "type": "input_text",
                                "text": message.content,
                                "prompt_cache_breakpoint": {"mode": "explicit"},
                            }])
                        } else {
                            json!(message.content)
                        };
                        input.push(json!({
                            "role": role_name(message.role),
                            "content": content,
                        }));
                        if message.role == ModelRole::Assistant
                            && let Some(phase) = message
                                .response_state
                                .as_ref()
                                .and_then(|state| state.phase.as_deref())
                            && matches!(phase, "commentary" | "final_answer")
                        {
                            input.last_mut().unwrap()["phase"] = json!(phase);
                        }
                    }
                    if message.role == ModelRole::Assistant {
                        input.extend(message.tool_calls.iter().map(|call| {
                            json!({
                                "type": "function_call",
                                "call_id": call.id,
                                "name": codec.to_wire(&call.name),
                                "arguments": call.arguments.to_string(),
                            })
                        }));
                    }
                }
                ModelRole::Tool => {
                    if let Some(call_id) = &message.tool_call_id {
                        input.push(json!({
                            "type": "function_call_output",
                            "call_id": call_id,
                            "output": message.content,
                        }));
                    }
                }
            }
        }
        // Attach this message's breakpoint to the LAST wire item its
        // message produced. A message that produced no items (filtered
        // empty content) cannot host a breakpoint: the declared index was
        // last-non-empty, so this only fires on hostile inputs, which fail
        // the boundary validation instead.
        if declared_breakpoints.remove(&message_index) && input.len() > first_new_item {
            let last = input.len() - 1;
            // V6: ONE typed placement rule (see `place_declared_breakpoint`).
            // The breakpoint rides on a supported content block of the
            // item's block-bearing field — `output` for
            // `function_call_output` (the official guide's multi-turn agent
            // example wraps tool results as `input_text` blocks inside
            // `output`, because the tool result is the NEXT request's
            // input), `content` for role items. Items that cannot legally
            // host one (`function_call` expansion items carry neither
            // field; block arrays without a supported block have no
            // documented form) DROP the hint with a recorded reason —
            // never a silent fallback to the undocumented input-item
            // sibling field.
            let payload = if input[last].get("type").and_then(Value::as_str)
                == Some("function_call_output")
            {
                input[last].get_mut("output")
            } else {
                input[last].get_mut("content")
            };
            if !matches!(
                payload.map(place_declared_breakpoint),
                Some(DeclaredBreakpointPlacement::PlacedOnContentBlock)
            ) {
                tracing::debug!(
                    reason = "declared_breakpoint_dropped_no_supported_content_block",
                    message_index,
                    "dropping the declared cache breakpoint: its wire item has no officially supported content block to host it (no undocumented sibling fallback)"
                );
            } else if protocol_explicit_breakpoints {
                placed_protocol_breakpoint = true;
            }
        }
        if let Some(messages) = rendered_messages.as_deref_mut() {
            messages.push(adaptive_cache::RenderedMessage {
                end: input.len(),
                public_replay: replay.is_some_and(|state| {
                    state.omitted_reason.is_none()
                        && adaptive_cache::is_public_replay(&state.items, &message.content)
                }),
            });
        }
    }

    let tools: Vec<Value> = request
        .tools
        .iter()
        .map(|tool| {
            json!({
                "type": "function",
                "name": codec.to_wire(&tool.name),
                "description": tool.description,
                "parameters": tool.input_schema,
                // ToolSpec schemas retain optional fields and general JSON
                // Schema semantics. Do not let Responses silently normalize
                // them into a different strict schema than Chat Completions.
                "strict": false,
            })
        })
        .collect();
    let mut wire = json!({
        "model": config.model,
        "input": input,
        "tools": tools,
        "stream": true,
        "store": false,
        "include": ["reasoning.encrypted_content"],
    });
    if !request.tools.is_empty() && request.metadata["runtime_serial_tool_recovery"] == true {
        wire["parallel_tool_calls"] = json!(false);
    }
    if confirmed_explicit
        && (boundary_index.is_some()
            || !request.cache_breakpoints.is_empty()
            || placed_protocol_breakpoint)
    {
        // N04: declared breakpoints alone (with the confirmed capability)
        // also request the explicit shape; an unconfirmed endpoint keeps
        // the exact historical payload.
        // No implicit write of the changing suffix. If the common hint is
        // absent/stale, leave normal provider behavior entirely untouched.
        wire["prompt_cache_options"] = json!({"mode": "explicit"});
    } else if confirmed_explicit
        && request.cache_write_policy == Some(CacheWritePolicy::ExplicitOnly)
    {
        // C2 (R3): the caller declared this call explicit-only on an endpoint
        // whose capability is confirmed. With no valid reuse boundary the
        // supported no-cache-write shape is explicit mode with ZERO
        // breakpoints — writes happen only at declared breakpoints, so
        // nothing is cached — instead of the provider-default request that
        // would let the endpoint implicitly cache the one-shot suffix.
        // ProviderDefault/unknown-capability endpoints keep their historical
        // payload byte-for-byte (checked below by construction).
        tracing::debug!(
            reason = "explicit_only_write_policy_without_valid_reuse_boundary",
            "sending the zero-breakpoint explicit shape: no provider cache write this call"
        );
        wire["prompt_cache_options"] = json!({"mode": "explicit"});
    }
    // C1 (R2): the caller-owned stable routing key rides only on the
    // confirmed-capability profile. It is a routing namespace the caller
    // guarantees to keep stable per task/isolation domain; the transport
    // never derives one. Unknown endpoints and keyless requests keep the
    // exact historical payload.
    cache_mode.apply_responses_key(&mut wire, request.prompt_cache_key.as_deref());
    if config.send_stream_options {
        wire["stream_options"] = json!({ "include_obfuscation": false });
    }
    if config.send_max_tokens {
        // COST-4 (D02): a request-level ceiling overrides the profile cap
        // (see the Chat builder note).
        wire["max_output_tokens"] = json!(
            request
                .max_output_tokens
                .unwrap_or(config.max_output_tokens as u32)
        );
    }
    if let SamplingPolicy::Temperature(temperature) = config.sampling {
        wire["temperature"] = json!(temperature);
    }
    wire
}

fn role_name(role: ModelRole) -> &'static str {
    match role {
        ModelRole::System => "system",
        ModelRole::User => "user",
        ModelRole::Assistant => "assistant",
        ModelRole::Tool => "tool",
    }
}

struct NoopSink;

#[async_trait]
impl ModelEventSink for NoopSink {
    async fn on_chunk(&self, _chunk: ModelChunk) -> AgentResult<()> {
        Ok(())
    }
}

#[cfg(test)]
#[path = "task_sequence_tests.rs"]
mod task_sequence_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::{
        CancellationToken, ModelMessage, ModelTransport, ToolSemanticRole, ToolSpec,
    };
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn relay_incomplete_diagnostics_are_endpoint_bound_and_not_retry_authority() {
        let url = "http://127.0.0.1:1234/v1/responses";
        for reason in [
            "max_output_tokens",
            "max_messages",
            "content_filter",
            "steered",
        ] {
            let mut headers = reqwest::header::HeaderMap::new();
            headers.insert("x-relay-stop-reason", "usage_unknown".parse().unwrap());
            headers.insert("x-relay-incomplete-reason", reason.parse().unwrap());
            assert_eq!(
                relay_incomplete_reason(&headers, url, url, true)
                    .unwrap()
                    .as_str(),
                reason
            );
            assert_eq!(relay_incomplete_reason(&headers, url, url, false), None);
            assert_eq!(
                relay_incomplete_reason(&headers, "http://other/v1/responses", url, true),
                None
            );
            headers.append("x-relay-incomplete-reason", reason.parse().unwrap());
            assert_eq!(relay_incomplete_reason(&headers, url, url, true), None);
            headers.insert(
                "x-relay-incomplete-reason",
                "untrusted-secret".parse().unwrap(),
            );
            assert_eq!(relay_incomplete_reason(&headers, url, url, true), None);
            headers.insert("x-relay-incomplete-reason", reason.parse().unwrap());
            headers.insert(
                "x-relay-stop-reason",
                "retryable_upstream_inference".parse().unwrap(),
            );
            assert_eq!(relay_incomplete_reason(&headers, url, url, true), None);
        }
    }

    #[test]
    fn relay_retry_policy_stops_remain_diagnostic_and_never_authorize_retry() {
        let url = "http://127.0.0.1:1234/v1/responses";
        for reason in [
            "responses_tool_item_identity_conflict",
            "retry_request_limit",
            "retry_run_limit",
            "retry_unknown_streak_limit",
            "retry_attempt_headroom",
            "retry_input_headroom",
            "retry_output_headroom",
            "retry_price_headroom",
            "retry_record_write_failed",
        ] {
            let mut headers = reqwest::header::HeaderMap::new();
            headers.insert("x-relay-stop-reason", reason.parse().unwrap());
            assert_eq!(relay_stop_reason(&headers, url, url, true), Some(reason));
            assert_eq!(relay_stop_reason(&headers, url, url, false), None);
            let error = deny_unqualified_transport_retry(AgentError::Transport {
                retryable: true,
                message: http_failure_message(423, "", relay_stop_reason(&headers, url, url, true)),
            });
            assert!(matches!(
                error,
                AgentError::Transport {
                    retryable: false,
                    ..
                }
            ));
            assert!(error.to_string().contains(reason));
        }
    }

    #[test]
    fn relay_stop_reason_is_opt_in_endpoint_bound_and_never_retry_authority() {
        let url = "http://127.0.0.1:1234/v1/responses";
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("x-relay-stop-reason", "input_limit".parse().unwrap());
        assert_eq!(
            relay_stop_reason(&headers, url, url, true),
            Some("input_limit")
        );
        assert_eq!(relay_stop_reason(&headers, url, url, false), None);
        assert_eq!(
            relay_stop_reason(&headers, "http://other/v1/responses", url, true),
            None
        );
        let message = http_failure_message(429, "", Some("input_limit"));
        let error = deny_unqualified_transport_retry(AgentError::Transport {
            retryable: true,
            message,
        });
        assert!(
            matches!(error,AgentError::Transport { retryable:false, message } if message.contains("relay_stop_reason=input_limit"))
        );
        headers.append("x-relay-stop-reason", "input_limit".parse().unwrap());
        assert_eq!(relay_stop_reason(&headers, url, url, true), None);
        headers.insert("x-relay-stop-reason", "untrusted text".parse().unwrap());
        assert_eq!(relay_stop_reason(&headers, url, url, true), None);
    }

    #[tokio::test]
    async fn review_pre_cancelled_requests_never_reach_http() {
        for protocol in [
            OpenAiProtocol::ChatCompletions,
            OpenAiProtocol::Responses,
            OpenAiProtocol::Auto,
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                if let Ok(Ok((mut socket, _))) =
                    tokio::time::timeout(Duration::from_millis(200), listener.accept()).await
                {
                    read_complete_http_request(&mut socket).await;
                    socket.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
                    true
                } else {
                    false
                }
            });
            let mut config = dummy_config(format!("http://{address}/v1"));
            config.protocol = protocol;
            let provider =
                OpenAiProvider::with_client(config, Client::builder().no_proxy().build().unwrap());
            let request = fs_list_request();
            request.cancel.cancel();
            let result = provider.complete(request).await;
            let reached_http = server.await.unwrap();
            assert!(
                !reached_http,
                "pre-cancelled {protocol:?} request reached HTTP"
            );
            assert!(
                matches!(result, Err(error) if matches!(error.failure_source(), AgentError::Cancelled))
            );
        }
    }

    #[tokio::test]
    async fn review_cancellation_interrupts_waiting_for_http_headers() {
        for protocol in [OpenAiProtocol::ChatCompletions, OpenAiProtocol::Responses] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let (sent, received) = tokio::sync::oneshot::channel();
            let release = std::sync::Arc::new(tokio::sync::Notify::new());
            let server_release = release.clone();
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                read_complete_http_request(&mut socket).await;
                sent.send(()).unwrap();
                server_release.notified().await;
                let _ = socket.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
            });
            let mut config = dummy_config(format!("http://{address}/v1"));
            config.protocol = protocol;
            let provider =
                OpenAiProvider::with_client(config, Client::builder().no_proxy().build().unwrap());
            let request = fs_list_request();
            let cancel = request.cancel.clone();
            let mut call = tokio::spawn(async move { provider.complete(request).await });
            received.await.unwrap();
            cancel.cancel();
            let cancelled = tokio::time::timeout(Duration::from_millis(250), &mut call).await;
            release.notify_one();
            server.await.unwrap();
            let result = match cancelled {
                Ok(result) => result.unwrap(),
                Err(_) => {
                    let _ = call.await;
                    panic!("{protocol:?} ignored cancellation while waiting for headers");
                }
            };
            assert!(
                matches!(result, Err(error) if matches!(error.failure_source(), AgentError::Cancelled))
            );
        }
    }

    /// COST-4 (D02): a request-level output ceiling overrides the
    /// transport's profile cap in BOTH wire dialects — the compactor's
    /// bounded-output contract limits generation instead of post-hoc
    /// truncation. Only where the transport negotiates the field.
    #[test]
    fn chat_thinking_is_explicit_for_both_provider_constructors() {
        let config = dummy_config("http://127.0.0.1:9/v1".into());
        let default = OpenAiProvider::new(config.clone());
        assert_eq!(default.chat_thinking, ChatThinkingMode::ProviderDefault);
        let injected = OpenAiProvider::with_client(
            config.clone(),
            Client::builder().no_proxy().build().unwrap(),
        );
        assert_eq!(injected.chat_thinking, ChatThinkingMode::ProviderDefault);
        assert_eq!(
            injected
                .with_chat_thinking(ChatThinkingMode::Disabled)
                .unwrap()
                .chat_thinking,
            ChatThinkingMode::Disabled
        );
        for protocol in [OpenAiProtocol::Auto, OpenAiProtocol::Responses] {
            let mut config = config.clone();
            config.protocol = protocol;
            assert!(
                OpenAiProvider::new(config)
                    .with_chat_thinking(ChatThinkingMode::Disabled)
                    .is_err()
            );
        }
    }

    #[tokio::test]
    async fn a_rejected_chat_thinking_setting_stays_an_explicit_failure() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            read_complete_http_request(&mut socket).await;
            let body = r#"{"error":{"message":"thinking extension is unsupported"}}"#;
            socket.write_all(format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()
            ).as_bytes()).await.unwrap();
        });
        let provider = OpenAiProvider::with_client(
            dummy_config(format!("http://{address}/v1")),
            Client::builder().no_proxy().build().unwrap(),
        )
        .with_chat_thinking(ChatThinkingMode::Disabled)
        .unwrap();
        let error = provider.complete(fs_list_request()).await.unwrap_err();
        assert!(
            matches!(error, AgentError::Transport { retryable: false, ref message }
            if message.contains("HTTP 400") && message.contains("thinking extension is unsupported"))
        );
        server.await.unwrap();
        assert_eq!(provider.chat_thinking, ChatThinkingMode::Disabled);
    }

    #[test]
    fn request_level_output_cap_overrides_the_profile_cap() {
        let request = ModelRequest {
            messages: vec![ModelMessage::user("compact this")],
            tools: Vec::new(),
            metadata: serde_json::json!({"role": "bounded-compactor"}),
            max_output_tokens: Some(512),
            cancel: CancellationToken::new(),
            ..Default::default()
        };
        let mut config = dummy_config("https://example.com/v1".into());
        config.max_output_tokens = 2048;
        config.send_max_tokens = true;
        let chat = build_chat_wire_request(&request, &config, &ToolNameCodec::default());
        assert_eq!(chat["max_tokens"], 512, "the request cap wins on Chat");

        config.protocol = OpenAiProtocol::Responses;
        let responses = build_responses_wire_request(
            &request,
            &config,
            &ToolNameCodec::default(),
            OpenAiPromptCacheMode::ProviderDefault,
        );
        assert_eq!(
            responses["max_output_tokens"], 512,
            "the request cap wins on Responses"
        );

        // Endpoints that negotiate no max-output field never receive one,
        // regardless of the request (their rejection risk is known).
        config.send_max_tokens = false;
        let negotiated_away = build_chat_wire_request(&request, &config, &ToolNameCodec::default());
        assert!(negotiated_away.get("max_tokens").is_none());
    }

    #[test]
    fn builds_wire_request() {
        let request = ModelRequest {
            messages: vec![
                ModelMessage::system("be focused"),
                ModelMessage::user("list files"),
                ModelMessage::assistant_tool_calls(vec![agent_contracts::ToolCall {
                    id: "call-1".into(),
                    name: "fs.list".into(),
                    arguments: json!({"path": ""}),
                }]),
                ModelMessage::tool_result("call-1", "fs.list", "a, b, c"),
            ],
            tools: vec![ToolSpec {
                name: "fs.list".into(),
                description: "list files".into(),
                input_schema: json!({"type": "object"}),
                risk: agent_contracts::ToolRisk::ReadOnly,
                output_budget: None,
                roles: vec![ToolSemanticRole::Search],
            }],
            metadata: json!({}),
            cancel: CancellationToken::new(),
            ..Default::default()
        };
        let config = OpenAiConfig {
            api_key: "secret".into(),
            base_url: "https://example.com/v1".into(),
            model: "deepseek-chat".into(),
            protocol: OpenAiProtocol::ChatCompletions,
            max_output_tokens: 2048,
            timeout: Duration::from_secs(30),
            send_stream_options: true,
            send_max_tokens: true,
            max_stream_bytes: DEFAULT_MAX_STREAM_BYTES,
            context_window: None,
            sampling: SamplingPolicy::default(),
        };
        let codec = ToolNameCodec::from_request(&request).expect("no name collision");
        let wire = build_chat_wire_request(&request, &config, &codec);
        assert_eq!(wire["model"], "deepseek-chat");
        assert!(wire.get("parallel_tool_calls").is_none());
        let mut recovery = request.clone();
        recovery.metadata["runtime_serial_tool_recovery"] = json!(true);
        let serial = build_chat_wire_request(&recovery, &config, &codec);
        assert_eq!(serial["parallel_tool_calls"], false);
        assert_eq!(serial["tools"], wire["tools"]);
        // ProviderDefault keeps the wire free of sampling fields.
        assert!(wire.get("temperature").is_none());
        let pinned = OpenAiConfig {
            sampling: SamplingPolicy::Temperature(0.3),
            ..config
        };
        let wire = build_chat_wire_request(&request, &pinned, &codec);
        assert!((wire["temperature"].as_f64().unwrap() - 0.3).abs() < 1e-6);
        let responses_wire = build_responses_wire_request(
            &request,
            &pinned,
            &codec,
            OpenAiPromptCacheMode::ProviderDefault,
        );
        assert!((responses_wire["temperature"].as_f64().unwrap() - 0.3).abs() < 1e-6);
        assert_eq!(wire["stream"], true);
        assert_eq!(wire["stream_options"]["include_usage"], true);
        assert_eq!(wire["messages"][0]["role"], "system");
        assert_eq!(wire["messages"][1]["role"], "user");
        assert_eq!(wire["tools"][0]["function"]["name"], "fs_list");
        assert_eq!(wire["max_tokens"], 2048);

        // Assistant tool calls serialize as function calls with string args.
        let assistant = &wire["messages"][2];
        assert_eq!(assistant["role"], "assistant");
        assert_eq!(assistant["tool_calls"][0]["id"], "call-1");
        assert_eq!(assistant["tool_calls"][0]["type"], "function");
        assert_eq!(assistant["tool_calls"][0]["function"]["name"], "fs_list");
        assert_eq!(
            assistant["tool_calls"][0]["function"]["arguments"],
            "{\"path\":\"\"}"
        );

        // Tool results pair via tool_call_id, not name.
        let tool = &wire["messages"][3];
        assert_eq!(tool["role"], "tool");
        assert_eq!(tool["tool_call_id"], "call-1");
        assert!(tool.get("name").is_none());

        // The common current-state-last layout is preserved by both wire
        // adapters. Moving state never drops the completed tool pair or
        // promotes a tool result; metadata is not provider cache control.
        let mut current = request.clone();
        current
            .messages
            .push(ModelMessage::system("current focus: verify cancellation"));
        current.metadata = json!({"prompt_layout":"current_state_last"});
        let current_chat = build_chat_wire_request(&current, &pinned, &codec);
        let current_responses = build_responses_wire_request(
            &current,
            &pinned,
            &codec,
            OpenAiPromptCacheMode::ProviderDefault,
        );
        assert_eq!(
            &current_chat["messages"].as_array().unwrap()[..4],
            wire["messages"].as_array().unwrap()
        );
        assert_eq!(
            &current_responses["input"].as_array().unwrap()[..4],
            responses_wire["input"].as_array().unwrap()
        );
        assert_eq!(current_chat["messages"][4]["role"], "system");
        assert_eq!(current_responses["input"][4]["role"], "system");
        assert_eq!(current_chat["tools"], wire["tools"]);
        assert_eq!(current_responses["tools"], responses_wire["tools"]);
        assert!(current_chat.get("prompt_layout").is_none());
        assert!(current_responses.get("prompt_layout").is_none());
    }

    #[test]
    fn builds_stateless_responses_tool_continuation() {
        let request = ModelRequest {
            messages: vec![
                ModelMessage::system("be focused"),
                ModelMessage::user("list files"),
                ModelMessage::assistant_tool_calls(vec![agent_contracts::ToolCall {
                    id: "call-1".into(),
                    name: "fs.list".into(),
                    arguments: json!({"path": ""}),
                }]),
                ModelMessage::tool_result("call-1", "fs.list", "a, b, c"),
            ],
            tools: vec![ToolSpec {
                name: "fs.list".into(),
                description: "list files".into(),
                input_schema: json!({"type": "object"}),
                risk: agent_contracts::ToolRisk::ReadOnly,
                output_budget: None,
                roles: vec![ToolSemanticRole::Search],
            }],
            metadata: json!({}),
            cancel: CancellationToken::new(),
            ..Default::default()
        };
        let mut config = dummy_config("https://example.com/v1".into());
        config.protocol = OpenAiProtocol::Responses;
        config.send_stream_options = true;
        config.send_max_tokens = true;
        let codec = ToolNameCodec::from_request(&request).unwrap();
        let wire = build_responses_wire_request(
            &request,
            &config,
            &codec,
            OpenAiPromptCacheMode::ProviderDefault,
        );

        assert_eq!(wire["stream"], true);
        assert_eq!(wire["store"], false);
        assert_eq!(wire["max_output_tokens"], 64);
        assert_eq!(wire["stream_options"]["include_obfuscation"], false);
        assert_eq!(wire["input"][0]["role"], "system");
        assert_eq!(wire["input"][2]["type"], "function_call");
        assert_eq!(wire["input"][2]["call_id"], "call-1");
        assert_eq!(wire["input"][2]["name"], "fs_list");
        assert_eq!(wire["input"][3]["type"], "function_call_output");
        assert_eq!(wire["input"][3]["call_id"], "call-1");
        assert_eq!(wire["tools"][0]["type"], "function");
        assert_eq!(wire["tools"][0]["strict"], false);
        assert_eq!(
            wire["tools"][0]["parameters"],
            request.tools[0].input_schema
        );
        assert_eq!(wire["tools"][0]["name"], "fs_list");
        assert!(wire["tools"][0].get("function").is_none());
    }

    #[test]
    fn invalid_continuation_falls_back_to_public_receipts() {
        let config = dummy_config("https://local.invalid/v1".into());
        let call = agent_contracts::ToolCall {
            id: "call-1".into(),
            name: "fs.read".into(),
            arguments: json!({"path":"source.txt"}),
        };
        let mut message = ModelMessage::assistant_tool_calls(vec![call]);
        message.content = "public plan".into();
        let state = agent_contracts::ModelResponseState {
            protocol: "openai.responses.v1".into(),
            provider_key: responses_provider_key(&config),
            estimated_input_tokens: None,
            items: vec![
                json!({"type":"reasoning","encrypted_content":"local-opaque","summary":[]}),
                json!({"type":"function_call","call_id":"call-1","name":"fs_read","arguments":"{\"path\":\"source.txt\"}"}),
            ],
            phase: Some("commentary".into()),
            omitted_reason: None,
        };
        for variant in 0..6 {
            let mut changed = state.clone();
            match variant {
                1 => changed.provider_key = "foreign-profile".into(),
                2 => changed.items[1]["name"] = json!("fs_write"),
                3 => changed.items.push(changed.items[1].clone()),
                4 => {
                    changed.items[0]["encrypted_content"] =
                        json!("x".repeat(agent_contracts::MAX_MODEL_RESPONSE_STATE_BYTES + 1))
                }
                5 => changed.items.insert(
                    1,
                    json!({"type":"message","role":"assistant",
                           "content":[{"type":"output_text","text":"different public text"}]}),
                ),
                _ => {}
            }
            message.response_state = Some(changed);
            let request = ModelRequest {
                messages: vec![
                    message.clone(),
                    ModelMessage::tool_result("call-1", "fs.read", "observed"),
                ],
                ..Default::default()
            };
            let codec = ToolNameCodec::from_request(&request).unwrap();
            let wire = build_responses_wire_request(
                &request,
                &config,
                &codec,
                OpenAiPromptCacheMode::ProviderDefault,
            );
            let input = wire["input"].as_array().unwrap();
            assert_eq!(
                input
                    .iter()
                    .filter(|item| item["type"] == "function_call")
                    .count(),
                1
            );
            assert_eq!(
                input
                    .iter()
                    .filter(|item| item["type"] == "function_call_output")
                    .count(),
                1
            );
            assert_eq!(
                input.iter().any(|item| item["type"] == "reasoning"),
                variant == 0
            );
            assert_eq!(
                input
                    .iter()
                    .filter(|item| item["role"] == "assistant")
                    .count(),
                1
            );
            assert!(
                input
                    .iter()
                    .any(|item| item["role"] == "assistant" && item["content"] == "public plan")
            );
            assert!(!wire.to_string().contains("different public text"));
        }
    }

    #[test]
    fn responses_patch_wire_matches_relay_contract_fixture() {
        // The Python relay HTTP test consumes these same tools/input fields.
        // Build them with the real Native codec and Responses serializer so a
        // relay fixture cannot silently bypass the edit.patch -> edit_patch hop.
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../scripts/tests/fixtures/native_edit_patch_responses_wire.json"
        ))
        .unwrap();
        let request = ModelRequest {
            messages: vec![
                ModelMessage::assistant_tool_calls(vec![agent_contracts::ToolCall {
                    id: "call-old".into(),
                    name: "edit.patch".into(),
                    arguments: json!({}),
                }]),
                ModelMessage::tool_result("call-old", "edit.patch", "ok"),
            ],
            tools: ["edit.patch", "fs.read"]
                .iter()
                .zip(fixture["tools"].as_array().unwrap())
                .map(|(name, tool)| ToolSpec {
                    name: (*name).into(),
                    description: tool["description"].as_str().unwrap().into(),
                    input_schema: tool["parameters"].clone(),
                    risk: if *name == "edit.patch" {
                        agent_contracts::ToolRisk::WorkspaceWrite
                    } else {
                        agent_contracts::ToolRisk::ReadOnly
                    },
                    output_budget: None,
                    roles: vec![],
                })
                .collect(),
            ..Default::default()
        };
        let mut config = dummy_config("http://127.0.0.1:9/v1".into());
        config.protocol = OpenAiProtocol::Responses;
        let codec = ToolNameCodec::from_request(&request).unwrap();
        let wire = build_responses_wire_request(
            &request,
            &config,
            &codec,
            OpenAiPromptCacheMode::ProviderDefault,
        );
        assert_eq!(wire["tools"], fixture["tools"]);
        assert_eq!(wire["input"], fixture["input"]);
        assert_eq!(wire["tools"][0]["name"], "edit_patch");
        assert_eq!(wire["tools"][0]["strict"], false);
        assert_eq!(codec.decode_wire_name("edit_patch"), "edit.patch");
        assert_eq!(request.tools[0].name, "edit.patch");
        assert_eq!(
            request.tools[0].input_schema["properties"]["files"]["maxItems"],
            16
        );
    }

    #[test]
    fn wire_negotiation_drops_provider_rejected_fields() {
        let request = ModelRequest {
            messages: vec![ModelMessage::user("hi")],
            tools: Vec::new(),
            metadata: json!({}),
            cancel: CancellationToken::new(),
            ..Default::default()
        };
        let config = OpenAiConfig {
            api_key: "secret".into(),
            base_url: "https://example.com/v1".into(),
            model: "strict-model".into(),
            protocol: OpenAiProtocol::ChatCompletions,
            max_output_tokens: 2048,
            timeout: Duration::from_secs(30),
            send_stream_options: false,
            send_max_tokens: false,
            max_stream_bytes: DEFAULT_MAX_STREAM_BYTES,
            context_window: None,
            sampling: SamplingPolicy::default(),
        };
        let codec = ToolNameCodec::from_request(&request).expect("no name collision");
        let wire = build_chat_wire_request(&request, &config, &codec);
        assert!(
            wire.get("stream_options").is_none(),
            "a provider that rejects stream_options must not receive it"
        );
        assert!(
            wire.get("max_tokens").is_none(),
            "a provider that rejects max_tokens must not receive it"
        );
        assert_eq!(wire["stream"], true);
    }

    fn dummy_config(base_url: String) -> OpenAiConfig {
        OpenAiConfig {
            api_key: "secret".into(),
            base_url,
            model: "mock".into(),
            protocol: OpenAiProtocol::ChatCompletions,
            max_output_tokens: 64,
            timeout: Duration::from_secs(5),
            send_stream_options: false,
            send_max_tokens: false,
            max_stream_bytes: DEFAULT_MAX_STREAM_BYTES,
            context_window: None,
            sampling: SamplingPolicy::default(),
        }
    }

    #[test]
    fn cache_capability_declaration_is_explicit_and_survives_retry_wrapping() {
        let automatic = agent_contracts::ModelCacheCapabilities {
            mechanism: agent_contracts::CacheMechanism::AutomaticPrefix,
            usage_reporting: agent_contracts::CacheUsageReporting::Read,
        };
        let explicit = agent_contracts::ModelCacheCapabilities {
            mechanism: agent_contracts::CacheMechanism::ExplicitBreakpoints,
            usage_reporting: agent_contracts::CacheUsageReporting::ReadWrite,
        };
        let config = dummy_config("https://unconfirmed.invalid/v1".into());
        assert_eq!(
            OpenAiProvider::new(config.clone()).cache_capabilities(),
            None
        );
        assert!(
            OpenAiProvider::new(config.clone())
                .with_cache_capabilities(Some(explicit))
                .is_err()
        );
        let provider = OpenAiProvider::new(config.clone())
            .with_cache_capabilities(Some(automatic))
            .unwrap();
        assert_eq!(
            RetryingTransport::new(provider, 2, Duration::ZERO).cache_capabilities(),
            Some(automatic)
        );
        let config = OpenAiConfig {
            protocol: OpenAiProtocol::Responses,
            ..config
        };
        assert!(
            OpenAiProvider::new(config.clone())
                .with_cache_capabilities(Some(automatic))
                .unwrap()
                .with_prompt_cache_mode(OpenAiPromptCacheMode::ResponsesExplicit)
                .is_err()
        );
        let provider = OpenAiProvider::new(config)
            .with_prompt_cache_mode(OpenAiPromptCacheMode::ResponsesExplicit)
            .unwrap();
        assert_eq!(provider.cache_capabilities(), Some(explicit));
        assert!(provider.with_cache_capabilities(Some(automatic)).is_err());
    }

    fn fs_list_request() -> ModelRequest {
        ModelRequest {
            messages: vec![ModelMessage::user("list files")],
            tools: vec![ToolSpec {
                name: "fs.list".into(),
                description: "list files".into(),
                input_schema: json!({"type": "object"}),
                risk: agent_contracts::ToolRisk::ReadOnly,
                output_budget: None,
                roles: vec![ToolSemanticRole::Search],
            }],
            metadata: json!({}),
            cancel: CancellationToken::new(),
            ..Default::default()
        }
    }

    #[derive(Default)]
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

    pub(super) async fn read_complete_http_request(socket: &mut tokio::net::TcpStream) -> Vec<u8> {
        const MAX_TEST_REQUEST_BYTES: usize = 64 * 1024;
        let mut request = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let read = socket.read(&mut buf).await.unwrap();
            assert!(read > 0, "client closed before sending the request");
            request.extend_from_slice(&buf[..read]);
            assert!(
                request.len() <= MAX_TEST_REQUEST_BYTES,
                "mock request exceeded its test bound"
            );

            let Some(header_end) = request
                .windows(4)
                .position(|window| window == b"\r\n\r\n")
                .map(|offset| offset + 4)
            else {
                continue;
            };
            let headers = std::str::from_utf8(&request[..header_end]).unwrap();
            let content_length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .unwrap_or_default();
            if request.len() >= header_end.saturating_add(content_length) {
                return request;
            }
        }
    }

    #[derive(Debug, PartialEq, Eq)]
    enum AttemptRow {
        Admitted(ModelAttemptProtocol, u32),
        Settled(u32, Option<(u64, u64)>),
    }

    #[derive(Default)]
    struct AttemptAudit {
        refuse: bool,
        rows: std::sync::Mutex<Vec<AttemptRow>>,
    }

    #[async_trait::async_trait]
    impl agent_contracts::ModelAttemptObserver for AttemptAudit {
        async fn admit(&self, protocol: ModelAttemptProtocol) -> AgentResult<u32> {
            if self.refuse {
                return Err(AgentError::RecoveryRequired(
                    "attempt journal unavailable".into(),
                ));
            }
            let mut rows = self.rows.lock().unwrap();
            let number = rows
                .iter()
                .filter(|row| matches!(row, AttemptRow::Admitted(..)))
                .count() as u32
                + 1;
            rows.push(AttemptRow::Admitted(protocol, number));
            Ok(number)
        }

        async fn settle(&self, number: u32, usage: Option<&ModelUsage>) -> AgentResult<()> {
            self.rows.lock().unwrap().push(AttemptRow::Settled(
                number,
                usage.and_then(|usage| usage.input_tokens.zip(usage.output_tokens)),
            ));
            Ok(())
        }
    }

    #[tokio::test]
    async fn auto_fallback_accounts_for_both_protocol_requests() {
        use agent_contracts::ModelAttemptProtocol::{ChatCompletions, Responses};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let audit = Arc::new(AttemptAudit::default());
        let server = tokio::spawn({
            let audit = audit.clone();
            async move {
                let (mut first, _) = listener.accept().await.unwrap();
                assert!(
                    read_complete_http_request(&mut first)
                        .await
                        .starts_with(b"POST /v1/responses ")
                );
                assert_eq!(
                    *audit.rows.lock().unwrap(),
                    [AttemptRow::Admitted(Responses, 1)]
                );
                first
                    .write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await
                    .unwrap();
                drop(first);
                let (mut second, _) = listener.accept().await.unwrap();
                assert!(
                    read_complete_http_request(&mut second)
                        .await
                        .starts_with(b"POST /v1/chat/completions ")
                );
                assert_eq!(
                    *audit.rows.lock().unwrap(),
                    [
                        AttemptRow::Admitted(Responses, 1),
                        AttemptRow::Settled(1, None),
                        AttemptRow::Admitted(ChatCompletions, 2)
                    ]
                );
                let sse = concat!(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"fallback\"}}]}\n\n",
                    "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":3}}\n\n",
                    "data: [DONE]\n\n",
                );
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                    sse.len()
                );
                second.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let mut config = dummy_config(format!("http://{address}/v1"));
        config.protocol = OpenAiProtocol::Auto;
        let client = model_http_client_builder(config.timeout)
            .no_proxy()
            .build()
            .unwrap();
        let provider = OpenAiProvider::with_client(config, client);
        let mut request = fs_list_request();
        request.attempt_observer = Some(audit.clone());
        let output = provider.complete(request).await.unwrap();
        server.await.unwrap();
        assert_eq!(output.content, "fallback");
        assert_eq!(
            audit.rows.lock().unwrap().last(),
            Some(&AttemptRow::Settled(2, Some((12, 3))))
        );
    }

    #[tokio::test]
    async fn refused_attempt_admission_sends_no_http_request() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = dummy_config(format!("http://{}/v1", listener.local_addr().unwrap()));
        let client = model_http_client_builder(config.timeout)
            .no_proxy()
            .build()
            .unwrap();
        let provider = OpenAiProvider::with_client(config, client);
        let mut request = fs_list_request();
        request.attempt_observer = Some(Arc::new(AttemptAudit {
            refuse: true,
            ..Default::default()
        }));
        let error = provider.complete(request).await.unwrap_err();
        assert!(matches!(error, AgentError::RecoveryRequired(_)), "{error}");
        assert!(
            tokio::time::timeout(Duration::from_millis(150), listener.accept())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn model_transport_returns_redirect_without_resending_the_post() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let request = read_complete_http_request(&mut socket).await;
            assert!(request.starts_with(b"POST /v1/chat/completions "));
            socket.write_all(b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /alternate\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await.unwrap();
            drop(socket);
            assert!(
                tokio::time::timeout(Duration::from_millis(150), listener.accept())
                    .await
                    .is_err()
            );
        });
        let config = dummy_config(format!("http://{address}/v1"));
        let client = model_http_client_builder(config.timeout)
            .no_proxy()
            .build()
            .unwrap();
        let provider = OpenAiProvider::with_client(config, client);
        let error = provider.complete(fs_list_request()).await.unwrap_err();
        assert!(error.to_string().contains("307"), "{error}");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn cumulative_budget_metadata_failure_preserves_output_and_never_replays_model_call() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut model, _) = listener.accept().await.unwrap();
            let request = read_complete_http_request(&mut model).await;
            assert!(request.starts_with(b"POST /v1/chat/completions "));
            let payload = "data: {\"choices\":[{\"delta\":{\"content\":\"done\"}}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":3}}\n\ndata: [DONE]\n\n";
            model.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",payload.len()).as_bytes()).await.unwrap();
            let (mut metadata, _) = listener.accept().await.unwrap();
            let request = read_complete_http_request(&mut metadata).await;
            assert!(request.starts_with(b"GET /v1/budget-status "));
            metadata
                .write_all(
                    b"HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
        });
        let provider = OpenAiProvider::with_client(
            dummy_config(format!("http://{address}/v1")),
            reqwest::Client::builder().no_proxy().build().unwrap(),
        )
        .with_cumulative_budget_feedback(true)
        .unwrap();
        let transport = RetryingTransport::new(provider, 3, Duration::from_millis(1));
        let output = transport.complete(fs_list_request()).await.unwrap();
        assert_eq!(output.content, "done");
        assert_eq!(output.usage.input_tokens, Some(12));
        assert_eq!(output.usage.output_tokens, Some(3));
        assert_eq!(
            transport.cumulative_budget_feedback().unwrap().state,
            agent_contracts::CumulativeBudgetState::Unavailable
        );
        server.await.unwrap();
    }

    async fn serve_sse_once(sse: &'static str) -> std::net::SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 16 * 1024];
            let _ = socket.read(&mut buf).await;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                sse.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });
        addr
    }

    /// PROVIDER-01: a non-2xx error body larger than the read cap (or one
    /// that stalls forever) must be truncated and marked, not read
    /// unbounded. The regression would previously hang until the peer
    /// closed (or exhaust memory), so the whole test is watchdogged.
    #[tokio::test]
    async fn non_2xx_error_bodies_are_read_with_a_bound() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 16 * 1024];
            let _ = socket.read(&mut buf).await;
            // Declare a huge body, write past the 8 KiB cap, then hold the
            // connection open: the client must return truncated instead of
            // reading everything.
            let head = "HTTP/1.1 500 Internal Server Error
Content-Length: 1048576
Connection: close

"
            .to_string();
            socket.write_all(head.as_bytes()).await.unwrap();
            let chunk = vec![b'x'; 4096];
            for _ in 0..4 {
                let _ = socket.write_all(&chunk).await;
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            loop {
                tokio::time::sleep(Duration::from_secs(3600)).await;
            }
        });

        let provider = OpenAiProvider::with_client(
            dummy_config(format!("http://{addr}/v1")),
            Client::builder().no_proxy().build().unwrap(),
        );
        let sink = RecordingSink::default();
        let started = std::time::Instant::now();
        let result = tokio::time::timeout(
            Duration::from_secs(4),
            provider.complete_stream(fs_list_request(), &sink),
        )
        .await
        .expect("the bounded error-body read must return (watchdog tripped)");
        let elapsed = started.elapsed();
        let error = result.unwrap_err();
        let text = error.to_string();
        // The body was read to its 8 KiB cap and stopped: the display
        // truncation must name the unbounded total, and the whole call
        // must have returned long before a full 1 MiB read would finish.
        assert!(
            text.contains("8230 chars total"),
            "the truncation must be explicit about the unbounded total: {text}"
        );
        assert!(
            elapsed < Duration::from_secs(4),
            "the error body read must be bounded: {elapsed:?}"
        );
    }

    /// PROVIDER-02: `finish_reason = length` means the model hit its
    /// output cap; the accumulated text is a truncated prefix and must
    /// surface as an output-limit failure instead of a normal completion.
    #[tokio::test]
    async fn chat_length_finish_reason_maps_to_output_limit() {
        let addr = serve_sse_once(concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"trun\"},\"finish_reason\":\"length\"}]}

",
            "data: [DONE]

",
        ))
        .await;
        let provider = OpenAiProvider::with_client(
            dummy_config(format!("http://{addr}/v1")),
            Client::builder().no_proxy().build().unwrap(),
        );
        let sink = RecordingSink::default();
        let error = provider
            .complete_stream(fs_list_request(), &sink)
            .await
            .unwrap_err();
        assert!(
            matches!(&error, AgentError::ModelOutputLimit { .. }),
            "length must map to an output-limit failure: {error}"
        );
    }

    #[tokio::test]
    async fn chat_output_limit_depends_on_structured_evidence_and_keeps_usage() {
        for (sse, structured) in [
            (
                concat!(
                    "data: {\"error\":{\"code\":\"max_output_tokens\",\"message\":\"stopped\"},\"usage\":{\"prompt_tokens\":31,\"completion_tokens\":8}}\n\n",
                    "data: [DONE]\n\n",
                ),
                true,
            ),
            (
                concat!(
                    "data: {\"error\":{\"message\":\"empty reply: the whole output spent on reasoning (8192 tokens)\"},\"usage\":{\"prompt_tokens\":31,\"completion_tokens\":8}}\n\n",
                    "data: [DONE]\n\n",
                ),
                false,
            ),
        ] {
            let addr = serve_sse_once(sse).await;
            let provider = OpenAiProvider::with_client(
                dummy_config(format!("http://{addr}/v1")),
                Client::builder().no_proxy().build().unwrap(),
            );
            let error = provider.complete(fs_list_request()).await.unwrap_err();
            assert_eq!(error.reported_usage().unwrap().input_tokens, Some(31));
            if structured {
                assert!(matches!(
                    error.failure_source(),
                    AgentError::ModelOutputLimit { .. }
                ));
            } else {
                assert!(matches!(
                    error.failure_source(),
                    AgentError::Transport {
                        retryable: true,
                        ..
                    }
                ));
            }
        }
    }

    /// COST-7 (R3-12): a length-truncated stream the provider already
    /// billed keeps its reported counters on the typed failure — the
    /// known usage is not downgraded to unknown by the failure itself.
    #[tokio::test]
    async fn chat_length_with_usage_keeps_the_reported_counters() {
        let addr = serve_sse_once(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"trun\"},\"finish_reason\":\"length\"}],\"usage\":{\"prompt_tokens\":90,\"completion_tokens\":30}}

",
        )
        .await;
        let provider = OpenAiProvider::with_client(
            dummy_config(format!("http://{addr}/v1")),
            Client::builder().no_proxy().build().unwrap(),
        );
        let sink = RecordingSink::default();
        let error = provider
            .complete_stream(fs_list_request(), &sink)
            .await
            .unwrap_err();
        let usage = error
            .reported_usage()
            .expect("the billed truncation keeps its usage");
        assert_eq!(usage.input_tokens, Some(90));
        assert_eq!(usage.output_tokens, Some(30));
        assert!(
            matches!(error.failure_source(), AgentError::ModelOutputLimit { .. }),
            "the output-limit class stays readable through the wrapper"
        );
    }

    /// COST-7 (R3-12): a stream ending before [DONE] with a usage frame
    /// keeps the evidence; a failure without any report stays the plain
    /// error (an empty envelope never becomes evidence).
    #[tokio::test]
    async fn chat_missing_done_with_usage_keeps_evidence_and_without_stays_plain() {
        let addr = serve_sse_once(
            "data: {\"choices\":[{\"index\":0,\"delta\":{}}],\"usage\":{\"prompt_tokens\":40}}

",
        )
        .await;
        let provider = OpenAiProvider::with_client(
            dummy_config(format!("http://{addr}/v1")),
            Client::builder().no_proxy().build().unwrap(),
        );
        let sink = RecordingSink::default();
        let error = provider
            .complete_stream(fs_list_request(), &sink)
            .await
            .unwrap_err();
        let usage = error
            .reported_usage()
            .expect("the partial usage frame is real evidence");
        assert_eq!(usage.input_tokens, Some(40));
        assert_eq!(usage.output_tokens, None, "absent counters stay absent");
        assert!(matches!(
            error.failure_source(),
            AgentError::ModelTransport {
                problem: ModelTransportProblem::IncompleteStream,
                retryable: true,
                ..
            }
        ));

        let addr = serve_sse_once(concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"length\"}]}

",
            "data: [DONE]

",
        ))
        .await;
        let provider = OpenAiProvider::with_client(
            dummy_config(format!("http://{addr}/v1")),
            Client::builder().no_proxy().build().unwrap(),
        );
        let sink = RecordingSink::default();
        let error = provider
            .complete_stream(fs_list_request(), &sink)
            .await
            .unwrap_err();
        assert!(
            error.reported_usage().is_none(),
            "a usage-less failure keeps its plain typed error: {error}"
        );
    }

    /// COST-7 (R3-12): a Responses terminal failure carrying usage keeps
    /// the counters and the original failure kind.
    #[tokio::test]
    async fn responses_failed_with_usage_keeps_the_reported_counters() {
        let sse = concat!(
            "event: response.failed
",
            "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"message\":\"upstream exploded\"},\"usage\":{\"input_tokens\":55,\"output_tokens\":7}}}

",
        );
        let addr = serve_sse_once(sse).await;
        let mut config = dummy_config(format!("http://{addr}/v1"));
        config.protocol = OpenAiProtocol::Responses;
        let provider =
            OpenAiProvider::with_client(config, Client::builder().no_proxy().build().unwrap());
        let sink = RecordingSink::default();
        let error = provider
            .complete_stream(fs_list_request(), &sink)
            .await
            .unwrap_err();
        let usage = error
            .reported_usage()
            .expect("the failed response keeps its reported usage");
        assert_eq!(usage.input_tokens, Some(55));
        assert_eq!(usage.output_tokens, Some(7));
        assert!(
            matches!(
                error.failure_source(),
                AgentError::Transport {
                    retryable: false,
                    ..
                }
            ) || matches!(error.failure_source(), AgentError::Model(_)),
            "the terminal kind stays readable: {error:?}"
        );
    }

    /// C4 (R6): usage frames inside ONE attempt are cumulative snapshots of
    /// the same bill — the accumulator keeps the latest snapshot and the
    /// failure carries it once, never a sum of the intermediate snapshots.
    /// (Different attempts are added by the retry wrapper, not here.)
    #[tokio::test]
    async fn chat_usage_snapshots_within_one_attempt_settle_once() {
        let addr = serve_sse_once(concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"a\"}}],\"usage\":{\"prompt_tokens\":60}}\n\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"b\"}}],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":4}}\n\n",
        ))
        .await;
        let provider = OpenAiProvider::with_client(
            dummy_config(format!("http://{addr}/v1")),
            Client::builder().no_proxy().build().unwrap(),
        );
        let sink = RecordingSink::default();
        let error = provider
            .complete_stream(fs_list_request(), &sink)
            .await
            .unwrap_err();
        let usage = error
            .reported_usage()
            .expect("the accumulated snapshot is real evidence");
        assert_eq!(
            usage.input_tokens,
            Some(100),
            "the latest cumulative snapshot settles once: {usage:?}"
        );
        assert_eq!(usage.output_tokens, Some(4));
    }

    /// PROVIDER-03: an EOF-flushed residual frame goes through the same
    /// event/data routing consistency check as a blank-line terminated
    /// frame — a contradicting `event:` name must fail closed.
    #[tokio::test]
    async fn responses_residual_eof_frame_passes_the_routing_check() {
        // No trailing blank line: the delta frame is flushed by
        // framer.finish() when the stream closes.
        let sse = concat!(
            "event: response.completed\r\n",
            "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"delta\":\"x\"}",
        );
        let addr = serve_sse_once(sse).await;
        let mut config = dummy_config(format!("http://{addr}/v1"));
        config.protocol = OpenAiProtocol::Responses;
        let provider =
            OpenAiProvider::with_client(config, Client::builder().no_proxy().build().unwrap());
        let sink = RecordingSink::default();
        let error = provider
            .complete_stream(fs_list_request(), &sink)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("contradicts the payload type"),
            "the residual frame must fail the routing check: {error}"
        );
    }

    #[tokio::test]
    async fn colliding_wire_names_fail_before_the_http_call() {
        let provider = OpenAiProvider::new(dummy_config("http://127.0.0.1:1/v1".into()));
        let mut request = fs_list_request();
        request.tools.push(ToolSpec {
            name: "fs_list".into(),
            description: "already underscored".into(),
            input_schema: json!({"type": "object"}),
            risk: agent_contracts::ToolRisk::ReadOnly,
            output_budget: None,
            roles: Vec::new(),
        });
        let error = provider.complete(request).await.unwrap_err().to_string();
        assert!(
            error.contains("both serialize"),
            "collision must be named: {error}"
        );
    }

    #[tokio::test]
    async fn dotted_core_tool_ids_round_trip_on_the_wire() {
        // 上游看到 fs_list；内核仍收到 fs.list。
        // A machine-wide proxy (Clash/V2Ray WinINET settings — the reason
        // this workspace enables reqwest's `system-proxy` feature) must
        // not intercept the loopback mock server: a proxied request never
        // carries the wire body this test asserts on and comes back as a
        // gateway 502. The injected client pins `no_proxy`.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 16 * 1024];
            let n = socket.read(&mut buf).await.unwrap();
            let request = String::from_utf8_lossy(&buf[..n]);
            assert!(
                request.contains("\"fs_list\""),
                "wire function name must be OpenAI-legal: {request}"
            );
            assert!(
                !request.contains("\"fs.list\""),
                "Core id must not appear as the function name: {request}"
            );
            let sse = concat!(
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"type\":\"function\",\"function\":{\"name\":\"fs_list\",\"arguments\":\"{}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
                "data: [DONE]\n\n",
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                sse.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });

        let provider = OpenAiProvider::with_client(
            dummy_config(format!("http://{addr}/v1")),
            Client::builder().no_proxy().build().unwrap(),
        );
        let output = provider.complete(fs_list_request()).await.unwrap();
        assert_eq!(output.tool_calls.len(), 1);
        assert_eq!(output.tool_calls[0].id, "c1");
        assert_eq!(output.tool_calls[0].name, "fs.list");
    }

    #[tokio::test]
    async fn stalled_stream_fails_retryable_after_the_idle_bound() {
        // The mock server sends valid response headers and then goes silent
        // with an open body. The provider must fail retryable on the idle
        // bound instead of hanging until the peer or the client deadline
        // gives up — that hang is what turned relay hiccups into
        // multi-minute dead cells.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 16 * 1024];
            let n = socket.read(&mut buf).await.unwrap();
            assert!(n > 0);
            let headers =
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
            socket.write_all(headers.as_bytes()).await.unwrap();
            // No body, no close: the stream stalls by construction.
            tokio::time::sleep(Duration::from_secs(30)).await;
        });

        let mut config = dummy_config(format!("http://{addr}/v1"));
        config.timeout = Duration::from_millis(150);
        let provider = OpenAiProvider::with_client(
            config,
            // Keep the injected client's total timeout far above the idle
            // bound so this test exercises the idle path, not the client
            // deadline.
            Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(10))
                .build()
                .unwrap(),
        );

        let started = std::time::Instant::now();
        let error = provider.complete(fs_list_request()).await.unwrap_err();
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the idle bound must fire long before the client deadline"
        );
        assert!(
            matches!(
                &error,
                AgentError::ModelTransport {
                    problem: ModelTransportProblem::Timeout,
                    retryable: true,
                    ..
                }
            ) && error.to_string().contains("stalled"),
            "a silent stream must surface as a retryable stall: {error}"
        );
    }

    #[tokio::test]
    async fn responses_endpoint_round_trips_function_calls() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 16 * 1024];
            let n = socket.read(&mut buf).await.unwrap();
            let request = String::from_utf8_lossy(&buf[..n]);
            assert!(request.starts_with("POST /v1/responses HTTP/1.1"));
            assert!(request.contains("\"input\""));
            assert!(request.contains("\"name\":\"fs_list\""));
            assert!(!request.contains("\"function\":{\"name\":\"fs_list\""));
            let sse = concat!(
                "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"call_id\":\"call_1\",\"name\":\"fs_list\",\"arguments\":\"\"}}\n\n",
                "data: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":0,\"item_id\":\"fc_1\",\"delta\":\"{}\"}\n\n",
                "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":10,\"output_tokens\":2,\"input_tokens_details\":{\"cached_tokens\":6}}}}\n\n",
                "data: [DONE]\n\n",
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                sse.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });

        let mut config = dummy_config(format!("http://{addr}/v1"));
        config.protocol = OpenAiProtocol::Responses;
        let provider =
            OpenAiProvider::with_client(config, Client::builder().no_proxy().build().unwrap());
        let output = provider.complete(fs_list_request()).await.unwrap();
        assert_eq!(output.tool_calls.len(), 1);
        assert_eq!(output.tool_calls[0].id, "call_1");
        assert_eq!(output.tool_calls[0].name, "fs.list");
        assert_eq!(output.tool_calls[0].arguments, json!({}));
        assert_eq!(output.usage.input_tokens, Some(10));
        assert_eq!(output.usage.output_tokens, Some(2));
        assert_eq!(output.usage.cached_input_tokens, Some(6));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn responses_stream_with_declared_event_names_must_agree_with_payload_types() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 16 * 1024];
            let n = socket.read(&mut buf).await.unwrap();
            let request = String::from_utf8_lossy(&buf[..n]);
            assert!(request.starts_with("POST /v1/responses HTTP/1.1"));
            // The event name and the payload type say different things; the
            // second routing identity must fail closed instead of winning
            // silently over the payload.
            let sse = concat!(
                "event: response.output_item.done\n",
                "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"call_id\":\"call_1\",\"name\":\"fs_list\",\"arguments\":\"{}\"}}\n\n",
                "data: [DONE]\n\n",
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                sse.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });

        let mut config = dummy_config(format!("http://{addr}/v1"));
        config.protocol = OpenAiProtocol::Responses;
        let provider =
            OpenAiProvider::with_client(config, Client::builder().no_proxy().build().unwrap());
        let error = provider.complete(fs_list_request()).await.unwrap_err();
        assert!(
            error.to_string().contains("contradicts the payload type"),
            "a contradicting SSE event name must surface as a typed protocol error: {error}"
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn responses_stream_with_matching_event_names_round_trips() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 16 * 1024];
            let n = socket.read(&mut buf).await.unwrap();
            let request = String::from_utf8_lossy(&buf[..n]);
            assert!(request.starts_with("POST /v1/responses HTTP/1.1"));
            let sse = concat!(
                "event: response.output_item.added\n",
                "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"call_id\":\"call_1\",\"name\":\"fs_list\",\"arguments\":\"\"}}\n\n",
                "event: response.function_call_arguments.delta\n",
                "data: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":0,\"item_id\":\"fc_1\",\"delta\":\"{}\"}\n\n",
                "event: response.completed\n",
                "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":10,\"output_tokens\":2,\"input_tokens_details\":{\"cached_tokens\":6}}}}\n\n",
                "data: [DONE]\n\n",
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                sse.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });

        let mut config = dummy_config(format!("http://{addr}/v1"));
        config.protocol = OpenAiProtocol::Responses;
        let provider =
            OpenAiProvider::with_client(config, Client::builder().no_proxy().build().unwrap());
        let output = provider.complete(fs_list_request()).await.unwrap();
        assert_eq!(output.tool_calls.len(), 1);
        assert_eq!(output.tool_calls[0].name, "fs.list");
        assert_eq!(output.tool_calls[0].arguments, json!({}));
        assert_eq!(output.usage.cached_input_tokens, Some(6));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn chat_joins_multiline_data_events_before_the_blank_boundary() {
        // A compliant provider may split one event's JSON across several
        // `data:` lines; the payload joins with `\n` and only a blank line
        // closes the event. Per-line JSON parsing would reject the
        // unterminated first line and fail the turn.
        let addr = serve_sse_once(concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hello\"}\n",
            "data: }]}\n\n",
            "data: [DONE]\n\n",
        ))
        .await;
        let provider = OpenAiProvider::with_client(
            dummy_config(format!("http://{addr}/v1")),
            Client::builder().no_proxy().build().unwrap(),
        );
        let sink = RecordingSink::default();
        let output = provider
            .complete_stream(fs_list_request(), &sink)
            .await
            .unwrap();
        assert_eq!(output.content, "Hello");
        assert_eq!(
            &sink.chunks.lock().unwrap()[..],
            &[
                ModelChunk::TextDelta {
                    delta: "Hello".into()
                },
                ModelChunk::Done,
            ]
        );
    }

    #[tokio::test]
    async fn responses_joins_multiline_data_events_before_the_blank_boundary() {
        let addr = serve_sse_once(concat!(
            "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\n",
            "data: \"type\":\"function_call\",\"call_id\":\"call_1\",\"name\":\"fs_list\",\"arguments\":\"\"}}\n\n",
            "data: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":0,\"item_id\":\"fc_1\",\"delta\":\"{}\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":10,\"output_tokens\":2,\"input_tokens_details\":{\"cached_tokens\":6}}}}\n\n",
            "data: [DONE]\n\n",
        ))
        .await;
        let mut config = dummy_config(format!("http://{addr}/v1"));
        config.protocol = OpenAiProtocol::Responses;
        let provider =
            OpenAiProvider::with_client(config, Client::builder().no_proxy().build().unwrap());
        let sink = RecordingSink::default();
        let output = provider
            .complete_stream(fs_list_request(), &sink)
            .await
            .unwrap();
        assert_eq!(output.tool_calls.len(), 1);
        assert_eq!(output.tool_calls[0].id, "call_1");
        assert_eq!(output.tool_calls[0].name, "fs.list");
        assert_eq!(output.tool_calls[0].arguments, json!({}));
    }

    #[tokio::test]
    async fn chat_flushes_trailing_done_when_the_stream_closes_without_a_blank_line() {
        let addr = serve_sse_once(concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\n",
            "data: [DONE]",
        ))
        .await;
        let provider = OpenAiProvider::with_client(
            dummy_config(format!("http://{addr}/v1")),
            Client::builder().no_proxy().build().unwrap(),
        );
        let sink = RecordingSink::default();
        let output = provider
            .complete_stream(fs_list_request(), &sink)
            .await
            .unwrap();
        assert_eq!(output.content, "hi");
        assert_eq!(
            &sink.chunks.lock().unwrap()[..],
            &[
                ModelChunk::TextDelta { delta: "hi".into() },
                ModelChunk::Done,
            ]
        );
    }

    #[test]
    fn gateway_wrapped_upstream_400_is_retryable_real_400_is_not() {
        let wrapped =
            r#"{"error":{"message":"Upstream request failed","type":"invalid_request_error"}}"#;
        assert!(http_status_retryable(400, wrapped));
        assert!(http_status_retryable(502, "bad gateway"));
        assert!(http_status_retryable(429, "rate limited"));
        assert!(!http_status_retryable(
            400,
            r#"{"error":{"message":"Invalid 'tools[0].name': string does not match pattern. Expected '^[a-zA-Z0-9_-]+$'."}}"#
        ));
        assert!(!http_status_retryable(
            400,
            r#"{"error":{"message":"context_length_exceeded"}}"#
        ));
        assert!(!http_status_retryable(401, wrapped));
    }

    #[test]
    fn retry_after_accepts_delta_and_http_date_and_clamps_both() {
        let seconds = reqwest::header::HeaderValue::from_static("2");
        assert_eq!(
            parse_retry_after(Some(&seconds), SystemTime::UNIX_EPOCH)
                .unwrap()
                .get(),
            2_000
        );

        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let future = httpdate::fmt_http_date(now + Duration::from_secs(3));
        let date: reqwest::header::HeaderValue = future.parse().unwrap();
        assert_eq!(parse_retry_after(Some(&date), now).unwrap().get(), 3_000);

        let excessive = reqwest::header::HeaderValue::from_static("999999999");
        assert_eq!(
            parse_retry_after(Some(&excessive), now).unwrap().get(),
            RetryAfterMillis::MAX_MILLIS
        );
        let invalid = reqwest::header::HeaderValue::from_static("later");
        assert!(parse_retry_after(Some(&invalid), now).is_none());
    }

    #[tokio::test]
    async fn retry_after_is_exposed_as_bounded_typed_transport_metadata() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let body = r#"{"error":{"message":"rate limited"}}"#;
            let response = format!(
                "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 120\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });

        let provider = OpenAiProvider::with_client(
            dummy_config(format!("http://{addr}/v1")),
            Client::builder().no_proxy().build().unwrap(),
        );
        let error = provider.complete(fs_list_request()).await.unwrap_err();
        assert!(matches!(
            error,
            AgentError::TransportRetryAfter {
                retry_after_ms,
                ..
            } if retry_after_ms.get() == RetryAfterMillis::MAX_MILLIS
        ));
    }

    #[tokio::test]
    async fn malformed_chat_sse_data_fails_with_a_typed_protocol_error() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let sse = "data: {\"choices\":[}\n\n";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                sse.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });

        let provider = OpenAiProvider::with_client(
            dummy_config(format!("http://{addr}/v1")),
            Client::builder().no_proxy().build().unwrap(),
        );
        let error = provider.complete(fs_list_request()).await.unwrap_err();
        assert!(matches!(
            error,
            AgentError::ModelProtocol {
                kind: ModelProtocolErrorKind::MalformedEvent,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn chat_eof_without_done_refuses_the_partial_stream() {
        let addr =
            serve_sse_once("data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n").await;
        let provider = OpenAiProvider::with_client(
            dummy_config(format!("http://{addr}/v1")),
            Client::builder().no_proxy().build().unwrap(),
        );
        let sink = RecordingSink::default();
        let error = provider
            .complete_stream(fs_list_request(), &sink)
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            AgentError::ModelTransport {
                problem: ModelTransportProblem::IncompleteStream,
                retryable: true,
                ..
            }
        ));
        assert_eq!(
            &sink.chunks.lock().unwrap()[..],
            &[ModelChunk::TextDelta {
                delta: "partial".into()
            }],
            "a partial live delta may be observed, but Done must never be published"
        );
    }

    #[tokio::test]
    async fn valid_partial_arguments_do_not_replace_response_completed() {
        let addr = serve_sse_once(concat!(
            "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"call_id\":\"call_1\",\"name\":\"fs_list\",\"arguments\":\"\"}}\n\n",
            "data: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":0,\"item_id\":\"fc_1\",\"delta\":\"{}\"}\n\n",
            "data: [DONE]\n\n",
        ))
        .await;
        let mut config = dummy_config(format!("http://{addr}/v1"));
        config.protocol = OpenAiProtocol::Responses;
        let provider =
            OpenAiProvider::with_client(config, Client::builder().no_proxy().build().unwrap());
        let sink = RecordingSink::default();
        let error = provider
            .complete_stream(fs_list_request(), &sink)
            .await
            .unwrap_err();
        assert!(matches!(
            &error,
            AgentError::ModelTransport {
                problem: ModelTransportProblem::IncompleteStream,
                retryable: true,
                ..
            }
        ));
        assert!(error.to_string().contains("response.completed"));
        assert!(matches!(
            &sink.chunks.lock().unwrap()[..],
            [ModelChunk::ToolCallDelta { .. }]
        ));
    }

    #[test]
    fn malformed_responses_sse_data_is_not_an_ignorable_extension() {
        let error = parse_responses_event(r#"{"type":"response.completed"#).unwrap_err();
        assert!(matches!(
            error,
            AgentError::ModelProtocol {
                kind: ModelProtocolErrorKind::MalformedEvent,
                ..
            }
        ));
        assert!(parse_responses_event(r#"{"type":"response.vendor_extension","value":7}"#).is_ok());
    }

    #[test]
    fn error_body_is_bounded() {
        let huge = "x".repeat(10_000);
        let bounded = truncate_error_body(&huge);
        assert!(
            bounded.chars().count() < 600,
            "must truncate, got {}",
            bounded.len()
        );
        assert!(bounded.contains("(10000 chars total)"));
        let small = "boom";
        assert_eq!(truncate_error_body(small), "boom");
    }

    #[tokio::test]
    async fn stream_over_cap_fails_bounded() {
        // A provider that streams SSE without end must be refused at the
        // byte cap instead of growing the accumulator forever: a broken or
        // malicious upstream cannot exhaust the runtime's memory.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n";
            let _ = socket.write_all(headers.as_bytes()).await;
            // Stream deltas forever; the client must stop at its cap.
            let mut n = 0u64;
            loop {
                let body = format!(
                    "data: {{\"choices\":[{{\"delta\":{{\"content\":\"chunk{n}\"}}}}]}}\n\n"
                );
                let frame = format!("{:x}\r\n{}\r\n", body.len(), body);
                if socket.write_all(frame.as_bytes()).await.is_err() {
                    break;
                }
                n += 1;
            }
        });

        let config = OpenAiConfig {
            api_key: "secret".into(),
            base_url: format!("http://{addr}/v1"),
            model: "mock".into(),
            protocol: OpenAiProtocol::ChatCompletions,
            max_output_tokens: 2048,
            timeout: Duration::from_secs(10),
            send_stream_options: true,
            send_max_tokens: true,
            max_stream_bytes: 512, // deliberately tiny cap
            context_window: None,
            sampling: SamplingPolicy::default(),
        };
        let provider = OpenAiProvider::new(config);
        let request = ModelRequest {
            messages: vec![ModelMessage::user("hi")],
            tools: Vec::new(),
            metadata: json!({}),
            cancel: CancellationToken::new(),
            ..Default::default()
        };
        let error = provider.complete(request).await.unwrap_err().to_string();
        assert!(
            error.contains("stream exceeded"),
            "the cap refusal must name the bound: {error}"
        );
        assert!(
            error.contains("512"),
            "the cap value must be surfaced: {error}"
        );
    }

    #[tokio::test]
    async fn unterminated_sse_line_is_bounded_before_decode() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            read_complete_http_request(&mut socket).await;
            let body = format!("data: {}", "x".repeat(1_024));
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
            socket.shutdown().await.unwrap();
        });

        let config = OpenAiConfig {
            api_key: "secret".into(),
            base_url: format!("http://{addr}/v1"),
            model: "mock".into(),
            protocol: OpenAiProtocol::ChatCompletions,
            max_output_tokens: 2_048,
            timeout: Duration::from_secs(10),
            send_stream_options: true,
            send_max_tokens: true,
            max_stream_bytes: 512,
            context_window: None,
            sampling: SamplingPolicy::default(),
        };
        let provider = OpenAiProvider::new(config);
        let request = ModelRequest {
            messages: vec![ModelMessage::user("hi")],
            tools: Vec::new(),
            metadata: json!({}),
            cancel: CancellationToken::new(),
            ..Default::default()
        };

        let error = provider.complete(request).await.unwrap_err().to_string();
        assert!(
            error.contains("SSE line exceeded the 512 byte cap before framing"),
            "the decoder must fail at the line bound: {error}"
        );
    }

    #[test]
    fn capabilities_surface_the_declared_window() {
        let mut config = dummy_config("http://127.0.0.1:1/v1".into());
        config.context_window = Some(DEFAULT_DECLARED_CONTEXT_WINDOW);
        let provider = OpenAiProvider::new(config);
        assert_eq!(
            provider.capabilities().context_window,
            Some(DEFAULT_DECLARED_CONTEXT_WINDOW)
        );
    }

    // ------------------------------------------------------------------
    // QB (review Q3): every early exit of one network attempt settles the
    // accumulator's snapshot exactly once. The fixture is the review's
    // counterexample: a legal usage-only chunk (`choices: []` plus explicit
    // input/output/cache counters) arrives first, then the failure mode is
    // injected before [DONE].
    // ------------------------------------------------------------------

    /// The review's usage-only frame: no choices, explicit counters only.
    const USAGE_ONLY_CHUNK: &str = "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":90,\"completion_tokens\":30,\"prompt_tokens_details\":{\"cached_tokens\":60}}}\n\n";

    fn assert_usage_sealed(error: &AgentError) {
        let usage = error
            .reported_usage()
            .expect("the counters the provider already reported must be sealed into the error");
        assert_eq!(usage.input_tokens, Some(90));
        assert_eq!(usage.output_tokens, Some(30));
        assert_eq!(usage.cached_input_tokens, Some(60));
    }

    /// Writes response headers plus `prefix`, then holds the connection open
    /// without sending another byte: the stream stalls by construction.
    async fn serve_prefix_then_stall(prefix: &'static str) -> std::net::SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 16 * 1024];
            let n = socket.read(&mut buf).await.unwrap();
            assert!(n > 0);
            let head =
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
            socket.write_all(head.as_bytes()).await.unwrap();
            if !prefix.is_empty() {
                socket.write_all(prefix.as_bytes()).await.unwrap();
            }
            // No body, no close: the stream stalls by construction.
            tokio::time::sleep(Duration::from_secs(30)).await;
        });
        addr
    }

    /// Writes headers promising more body bytes than it sends, delivers
    /// `prefix`, then closes the write side: the client drains the usage
    /// frame and its next stream read fails with a real I/O error (truncated
    /// body), not a clean end-of-stream.
    async fn serve_prefix_then_truncate(prefix: &'static str) -> std::net::SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 16 * 1024];
            let n = socket.read(&mut buf).await.unwrap();
            assert!(n > 0);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                prefix.len() + 4096
            );
            socket.write_all(head.as_bytes()).await.unwrap();
            socket.write_all(prefix.as_bytes()).await.unwrap();
            socket.flush().await.unwrap();
            // Let the client drain the usage frame before the truncation
            // becomes observable, then close the write side. The declared
            // Content-Length stays undelivered, so the body read errors.
            tokio::time::sleep(Duration::from_millis(200)).await;
            socket.shutdown().await.unwrap();
            tokio::time::sleep(Duration::from_secs(30)).await;
        });
        addr
    }

    /// QB: usage frame, then the stream stalls into the idle bound.
    #[tokio::test]
    async fn chat_usage_then_idle_timeout_keeps_the_reported_counters() {
        let addr = serve_prefix_then_stall(USAGE_ONLY_CHUNK).await;
        let mut config = dummy_config(format!("http://{addr}/v1"));
        config.timeout = Duration::from_millis(150);
        let provider = OpenAiProvider::with_client(
            config,
            Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(10))
                .build()
                .unwrap(),
        );
        let sink = RecordingSink::default();
        let error = provider
            .complete_stream(fs_list_request(), &sink)
            .await
            .unwrap_err();
        assert_usage_sealed(&error);
        let source = error.failure_source();
        assert!(
            matches!(
                source,
                AgentError::ModelTransport {
                    problem: ModelTransportProblem::Timeout,
                    retryable: true,
                    ..
                }
            ) && source.to_string().contains("stalled"),
            "the stall classification must survive the settlement: {source}"
        );
    }

    /// QB: usage frame, then a malformed wire frame before [DONE].
    #[tokio::test]
    async fn chat_usage_then_malformed_frame_keeps_the_reported_counters() {
        let addr = serve_sse_once(concat!(
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":90,\"completion_tokens\":30,\"prompt_tokens_details\":{\"cached_tokens\":60}}}\n\n",
            "data: {\"choices\": [}\n\n",
        ))
        .await;
        let provider = OpenAiProvider::with_client(
            dummy_config(format!("http://{addr}/v1")),
            Client::builder().no_proxy().build().unwrap(),
        );
        let sink = RecordingSink::default();
        let error = provider
            .complete_stream(fs_list_request(), &sink)
            .await
            .unwrap_err();
        assert_usage_sealed(&error);
        assert!(
            matches!(
                error.failure_source(),
                AgentError::ModelProtocol {
                    kind: ModelProtocolErrorKind::MalformedEvent,
                    ..
                }
            ),
            "the malformed-event class must survive the settlement: {error:?}"
        );
    }

    /// QB: usage frame, then the stream dies with a real read error.
    #[tokio::test]
    async fn chat_usage_then_stream_io_error_keeps_the_reported_counters() {
        let addr = serve_prefix_then_truncate(USAGE_ONLY_CHUNK).await;
        let mut config = dummy_config(format!("http://{addr}/v1"));
        // Keep the idle bound far above the reset so this exercises the
        // stream-error exit, not the stall exit.
        config.timeout = Duration::from_secs(2);
        let provider = OpenAiProvider::with_client(
            config,
            Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(10))
                .build()
                .unwrap(),
        );
        let sink = RecordingSink::default();
        let error = provider
            .complete_stream(fs_list_request(), &sink)
            .await
            .unwrap_err();
        assert_usage_sealed(&error);
        let source = error.failure_source();
        assert!(
            matches!(
                source,
                AgentError::ModelTransport {
                    problem: ModelTransportProblem::IncompleteStream,
                    retryable: true,
                    ..
                }
            ) && source.to_string().contains("stream error"),
            "the stream-error classification must survive: {source}"
        );
    }

    /// QB: usage frame, then the stream crosses its total byte cap.
    #[tokio::test]
    async fn chat_usage_then_stream_cap_keeps_the_reported_counters() {
        let filler = "x".repeat(340);
        let addr = serve_sse_once(Box::leak(
            format!("{USAGE_ONLY_CHUNK}data: {filler}\n\n",).into_boxed_str(),
        ))
        .await;
        let mut config = dummy_config(format!("http://{addr}/v1"));
        config.max_stream_bytes = 400;
        let provider =
            OpenAiProvider::with_client(config, Client::builder().no_proxy().build().unwrap());
        let sink = RecordingSink::default();
        let error = provider
            .complete_stream(fs_list_request(), &sink)
            .await
            .unwrap_err();
        assert_usage_sealed(&error);
        let source = error.failure_source();
        assert!(
            matches!(
                source,
                AgentError::Transport {
                    retryable: false,
                    ..
                }
            ) && source.to_string().contains("byte cap"),
            "the non-retryable cap classification must survive: {source}"
        );
    }

    /// QB: usage frame, then the sink refuses the next delta.
    #[derive(Debug, Default)]
    struct RefusingSink;

    #[async_trait]
    impl ModelEventSink for RefusingSink {
        async fn on_chunk(&self, _chunk: ModelChunk) -> AgentResult<()> {
            Err(AgentError::Transport {
                retryable: true,
                message: "sink failed after the usage frame".into(),
            })
        }
    }

    #[tokio::test]
    async fn chat_usage_then_sink_error_keeps_the_reported_counters() {
        let addr = serve_sse_once(concat!(
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":90,\"completion_tokens\":30,\"prompt_tokens_details\":{\"cached_tokens\":60}}}\n\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\n",
        ))
        .await;
        let provider = OpenAiProvider::with_client(
            dummy_config(format!("http://{addr}/v1")),
            Client::builder().no_proxy().build().unwrap(),
        );
        let sink = RefusingSink;
        let error = provider
            .complete_stream(fs_list_request(), &sink)
            .await
            .unwrap_err();
        assert_usage_sealed(&error);
        assert!(
            matches!(
                error.failure_source(),
                AgentError::Transport {
                    retryable: true,
                    ..
                }
            ),
            "the sink failure must stay the source error: {error:?}"
        );
    }

    /// QB: the same failure shapes WITHOUT any reported usage keep the plain
    /// typed error — an empty envelope never becomes fake evidence.
    #[tokio::test]
    async fn chat_usageless_failures_stay_plain() {
        let addr = serve_sse_once("data: {\"choices\": [}\n\n").await;
        let provider = OpenAiProvider::with_client(
            dummy_config(format!("http://{addr}/v1")),
            Client::builder().no_proxy().build().unwrap(),
        );
        let sink = RecordingSink::default();
        let error = provider
            .complete_stream(fs_list_request(), &sink)
            .await
            .unwrap_err();
        assert!(
            error.reported_usage().is_none(),
            "a usage-less malformed frame stays plain: {error:?}"
        );

        let addr = serve_prefix_then_stall("").await;
        let mut config = dummy_config(format!("http://{addr}/v1"));
        config.timeout = Duration::from_millis(150);
        let provider = OpenAiProvider::with_client(
            config,
            Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(10))
                .build()
                .unwrap(),
        );
        let sink = RecordingSink::default();
        let error = provider
            .complete_stream(fs_list_request(), &sink)
            .await
            .unwrap_err();
        assert!(
            error.reported_usage().is_none(),
            "a usage-less stall stays plain: {error:?}"
        );
    }

    /// QB: the Responses loop gets the same settlement — a `response.failed`
    /// frame the accumulator already billed, then a stall before [DONE].
    #[tokio::test]
    async fn responses_usage_then_idle_timeout_keeps_the_reported_counters() {
        let failed_frame = concat!(
            "event: response.failed\n",
            "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"message\":\"upstream exploded\"},\"usage\":{\"input_tokens\":55,\"output_tokens\":7}}}\n\n",
        );
        let addr =
            serve_prefix_then_stall(Box::leak(failed_frame.to_string().into_boxed_str())).await;
        let mut config = dummy_config(format!("http://{addr}/v1"));
        config.protocol = OpenAiProtocol::Responses;
        config.timeout = Duration::from_millis(150);
        let provider = OpenAiProvider::with_client(
            config,
            Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(10))
                .build()
                .unwrap(),
        );
        let sink = RecordingSink::default();
        let error = provider
            .complete_stream(fs_list_request(), &sink)
            .await
            .unwrap_err();
        let usage = error
            .reported_usage()
            .expect("the billed failed response keeps its usage through the stall");
        assert_eq!(usage.input_tokens, Some(55));
        assert_eq!(usage.output_tokens, Some(7));
        let source = error.failure_source();
        assert!(
            matches!(
                source,
                AgentError::ModelTransport {
                    problem: ModelTransportProblem::Timeout,
                    retryable: true,
                    ..
                }
            ) && source.to_string().contains("stalled"),
            "the stall classification must survive the settlement: {source}"
        );
    }

    /// QB, acceptance row: through a real RetryingTransport, the first
    /// attempt's cost (usage then stall) and the final success's cost settle
    /// exactly once each — the retry total is the sum, never a re-add.
    #[tokio::test]
    async fn retrying_transport_sums_first_failure_and_final_success_exactly_once() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let head =
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
            // Attempt 1: usage frame, then stall into the idle bound. The
            // stalled connection is parked in its own task so the listener
            // can already serve the retry.
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 16 * 1024];
            let n = socket.read(&mut buf).await.unwrap();
            assert!(n > 0);
            socket.write_all(head.as_bytes()).await.unwrap();
            socket
                .write_all(
                    b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":90,\"completion_tokens\":30}}\n\n",
                )
                .await
                .unwrap();
            // Hold the connection open (no close, no bytes) inside the park
            // task so this attempt stalls into the idle bound while the
            // listener can already serve the retry.
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(30)).await;
                drop(socket);
            });

            // Attempt 2: a complete, billed stream.
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 16 * 1024];
            let n = socket.read(&mut buf).await.unwrap();
            assert!(n > 0);
            let sse = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":2}}\n\ndata: [DONE]\n\n";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                sse.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });

        let mut config = dummy_config(format!("http://{addr}/v1"));
        config.timeout = Duration::from_millis(150);
        let provider = OpenAiProvider::with_client(
            config,
            Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(10))
                .build()
                .unwrap(),
        );
        let transport = RetryingTransport::new(provider, 2, Duration::from_millis(1))
            .with_jitter(|delay, _| delay);
        let sink = RecordingSink::default();
        let output = transport
            .complete_stream(fs_list_request(), &sink)
            .await
            .unwrap();
        // 90 (failed attempt, settled once) + 10 (success), never re-added.
        assert_eq!(output.usage.input_tokens, Some(100));
        assert_eq!(output.usage.output_tokens, Some(32));
        assert_eq!(output.usage.attempts, 2);
    }

    const RELAY_COMPLETED_FIXTURE: &str = "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":3,\"output_tokens\":2}}}\n\n";
    const RELAY_RETRY_HEADER_FIXTURE: &str =
        "X-Relay-Retry-Authorized: buffered_function_inference_v1\r\n";

    fn relay_test_provider(addr: std::net::SocketAddr, timeout: Duration) -> OpenAiProvider {
        let mut config = dummy_config(format!("http://{addr}/v1"));
        config.protocol = OpenAiProtocol::Responses;
        config.timeout = timeout;
        OpenAiProvider::with_client(
            config,
            Client::builder()
                .no_proxy()
                .timeout(timeout)
                .build()
                .unwrap(),
        )
    }

    async fn serve_relay_reply_sequence(
        replies: Vec<(u16, &'static str, String)>,
    ) -> (std::net::SocketAddr, tokio::task::JoinHandle<Vec<Vec<u8>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut requests = Vec::new();
            for (status, headers, body) in replies {
                let (mut socket, _) =
                    tokio::time::timeout(Duration::from_secs(3), listener.accept())
                        .await
                        .unwrap()
                        .unwrap();
                requests.push(read_complete_http_request(&mut socket).await);
                let response = format!(
                    "HTTP/1.1 {status} Fixture\r\n{headers}Content-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            }
            requests
        });
        (addr, server)
    }

    #[tokio::test]
    async fn trusted_chat_budget_refusal_stops_retry_without_changing_provider_429() {
        for recognized in [true, false] {
            let headers = if recognized {
                "X-Relay-Stop-Reason: input_limit\r\n"
            } else {
                ""
            };
            let expected = if recognized { 1 } else { 2 };
            let reply = (429, headers, String::new());
            let (addr, server) = serve_relay_reply_sequence(vec![reply; expected]).await;
            let mut provider = relay_test_provider(addr, Duration::from_secs(2))
                .with_trusted_relay_stop_reasons(true)
                .unwrap();
            provider.config.protocol = OpenAiProtocol::ChatCompletions;
            let transport = RetryingTransport::new_buffering(provider, 2, Duration::from_millis(1))
                .with_jitter(|delay, _| delay);
            let error = transport.complete(fs_list_request()).await.unwrap_err();
            if recognized {
                assert!(matches!(
                    error.failure_source(),
                    AgentError::ModelAdmissionRefused {
                        limit: agent_contracts::ModelAdmissionLimit::Input,
                    }
                ));
            } else {
                assert!(matches!(
                    error.failure_source(),
                    AgentError::Transport {
                        retryable: true,
                        ..
                    }
                ));
            }
            assert_eq!(server.await.unwrap().len(), expected);
        }
    }

    #[tokio::test]
    async fn relay_authority_blocks_total_timeout_reissue_while_sse_is_still_active() {
        // Real HTTP and continuing SSE distinguish a total deadline from an
        // idle timeout. The default provider remains a three-attempt control;
        // the trusted-relay mode must stop after its first unknown attempt.
        for strict in [false, true] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let stop = CancellationToken::new();
            let server_stop = stop.clone();
            let server = tokio::spawn(async move {
                let mut requests = 0;
                let mut frames = 0;
                for _ in 0..3 {
                    let accepted = tokio::select! {
                        _ = server_stop.cancelled() => break,
                        accepted = listener.accept() => accepted.unwrap(),
                    };
                    let mut socket = accepted.0;
                    read_complete_http_request(&mut socket).await;
                    requests += 1;
                    socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n").await.unwrap();
                    loop {
                        if socket
                            .write_all(b": active-inference-fixture\n\n")
                            .await
                            .is_err()
                        {
                            break;
                        }
                        frames += 1;
                        tokio::select! {
                            _ = server_stop.cancelled() => return (requests, frames),
                            _ = tokio::time::sleep(Duration::from_millis(20)) => {}
                        }
                    }
                }
                (requests, frames)
            });
            let provider = relay_test_provider(addr, Duration::from_millis(200))
                .with_relay_retry_authorization(strict);
            let transport = RetryingTransport::new_buffering(provider, 3, Duration::from_millis(1))
                .with_jitter(|delay, _| delay);
            let sink = RecordingSink::default();
            let result = tokio::time::timeout(
                Duration::from_secs(3),
                transport.complete_stream(fs_list_request(), &sink),
            )
            .await;
            stop.cancel();
            let (requests, frames) = server.await.unwrap();
            let error = result.unwrap().unwrap_err();
            assert_eq!(requests, if strict { 1 } else { 3 });
            assert!(
                frames >= 2,
                "the peer must continue SSE during the deadline"
            );
            assert!(error.to_string().contains("stream error"), "{error}");
            assert!(error.reported_usage().is_none());
            if strict {
                assert!(matches!(
                    error.failure_source(),
                    AgentError::ModelTransport {
                        problem: ModelTransportProblem::Timeout,
                        retryable: false,
                        ..
                    }
                ));
                assert!(sink.chunks.lock().unwrap().is_empty());
            }
        }
    }

    #[tokio::test]
    async fn relay_authority_accepts_recorded_header_and_preserves_identical_bounded_retry() {
        let (addr, server) = serve_relay_reply_sequence(vec![
            (503, RELAY_RETRY_HEADER_FIXTURE, String::new()),
            (200, "", RELAY_COMPLETED_FIXTURE.into()),
        ])
        .await;
        let provider =
            relay_test_provider(addr, Duration::from_secs(2)).with_relay_retry_authorization(true);
        let transport = RetryingTransport::new_buffering(provider, 3, Duration::from_millis(1))
            .with_require_reported_usage_for_format_retry(true)
            .with_jitter(|delay, _| delay);
        let output = transport.complete(fs_list_request()).await.unwrap();
        let requests = server.await.unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0], requests[1]);
        assert_eq!(output.usage.attempts, 2);
        assert_eq!(output.usage.input_tokens, Some(3));
        assert_eq!(output.usage.output_tokens, Some(2));
    }

    #[tokio::test]
    async fn relay_authority_rejects_body_markers_wrong_headers_and_unsafe_statuses() {
        for (status, headers) in [
            (503, ""),
            (503, "X-Relay-Retry-Authorized: unrecognized_v1\r\n"),
            (
                503,
                "X-Relay-Retry-Authorized: buffered_function_inference_v1\r\nX-Relay-Retry-Authorized: buffered_function_inference_v1\r\n",
            ),
            (401, RELAY_RETRY_HEADER_FIXTURE),
            (429, RELAY_RETRY_HEADER_FIXTURE),
            (423, RELAY_RETRY_HEADER_FIXTURE),
        ] {
            let (addr, server) = serve_relay_reply_sequence(vec![(
                status,
                headers,
                "buffered_function_inference_v1 request_timeout".into(),
            )])
            .await;
            let provider = relay_test_provider(addr, Duration::from_secs(2))
                .with_relay_retry_authorization(true);
            let transport = RetryingTransport::new_buffering(provider, 3, Duration::from_millis(1));
            let error = transport.complete(fs_list_request()).await.unwrap_err();
            assert_eq!(server.await.unwrap().len(), 1);
            assert!(matches!(
                error.failure_source(),
                AgentError::Transport {
                    retryable: false,
                    ..
                }
            ));
            assert!(error.reported_usage().is_none());
        }
    }

    #[tokio::test]
    async fn relay_authority_does_not_negotiate_a_second_wire_request_from_provider_text() {
        let (addr, server) = serve_relay_reply_sequence(vec![(
            404,
            "",
            "Responses endpoint is not supported".into(),
        )])
        .await;
        let mut provider =
            relay_test_provider(addr, Duration::from_secs(2)).with_relay_retry_authorization(true);
        provider.config.protocol = OpenAiProtocol::Auto;
        let error = provider.complete(fs_list_request()).await.unwrap_err();
        assert_eq!(server.await.unwrap().len(), 1);
        assert!(error.to_string().contains("HTTP 404"), "{error}");
        assert!(matches!(
            error.failure_source(),
            AgentError::Transport {
                retryable: false,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn relay_authority_keeps_format_retry_only_when_this_attempt_has_usage() {
        for (known, streamed) in [(false, false), (false, true), (true, false), (true, true)] {
            let usage = if known {
                "\"usage\":{\"input_tokens\":4,\"output_tokens\":1}"
            } else {
                ""
            };
            let malformed = format!(
                "data: {{\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{{\"type\":\"function_call\",\"call_id\":\"fc_1\",\"name\":\"fs_list\",\"arguments\":\"{{\"}}}}\n\ndata: {{\"type\":\"response.completed\",\"response\":{{{usage}}}}}\n\n"
            );
            let mut replies = vec![(200, "", malformed)];
            if known {
                replies.push((200, "", RELAY_COMPLETED_FIXTURE.into()));
            }
            let (addr, server) = serve_relay_reply_sequence(replies).await;
            let provider = relay_test_provider(addr, Duration::from_secs(2))
                .with_relay_retry_authorization(true);
            let transport = RetryingTransport::new_buffering(provider, 3, Duration::from_millis(1))
                .with_require_reported_usage_for_format_retry(true);
            let result = if streamed {
                transport
                    .complete_stream(fs_list_request(), &RecordingSink::default())
                    .await
            } else {
                transport.complete(fs_list_request()).await
            };
            assert_eq!(server.await.unwrap().len(), if known { 2 } else { 1 });
            if known {
                let output = result.unwrap();
                assert_eq!(output.usage.input_tokens, Some(7));
                assert_eq!(output.usage.output_tokens, Some(3));
            } else {
                let error = result.unwrap_err();
                assert!(matches!(
                    error.failure_source(),
                    AgentError::ModelProtocol {
                        kind: ModelProtocolErrorKind::MalformedToolCall,
                        ..
                    }
                ));
                assert!(error.reported_usage().is_none());
            }
        }
    }

    #[tokio::test]
    async fn permanent_structured_429_does_not_retry_but_normal_statuses_remain_bounded() {
        for code in [
            "insufficient_quota",
            "usage_limit_reached",
            "account_deactivated",
        ] {
            let body = json!({"error":{"code":code,"type":"rate_limit_exceeded"}}).to_string();
            let (addr, server) = serve_relay_reply_sequence(vec![(429, "", body)]).await;
            let transport = RetryingTransport::new_buffering(
                relay_test_provider(addr, Duration::from_secs(2)),
                3,
                Duration::from_millis(1),
            );
            let error = transport.complete(fs_list_request()).await.unwrap_err();
            assert_eq!(server.await.unwrap().len(), 1);
            assert!(matches!(
                error.failure_source(),
                AgentError::Transport {
                    retryable: false,
                    ..
                }
            ));
        }
        for status in [408, 429, 503] {
            let (addr, server) = serve_relay_reply_sequence(vec![
                (
                    status,
                    "",
                    json!({"error":{"code":"rate_limit_exceeded"}}).to_string(),
                ),
                (200, "", RELAY_COMPLETED_FIXTURE.into()),
            ])
            .await;
            let transport = RetryingTransport::new_buffering(
                relay_test_provider(addr, Duration::from_secs(2)),
                3,
                Duration::from_millis(1),
            );
            let output = transport.complete(fs_list_request()).await.unwrap();
            assert_eq!(server.await.unwrap().len(), 2);
            assert_eq!(output.usage.attempts, 2);
        }
        assert!(!http_status_retryable(
            429,
            r#"{"error":{"type":"insufficient_quota"}}"#
        ));
        assert!(http_status_retryable(
            429,
            r#"{"error":{"code":"rate_limit_exceeded","message":"insufficient_quota"}}"#
        ));
    }
}
