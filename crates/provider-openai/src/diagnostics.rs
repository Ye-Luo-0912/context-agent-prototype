//! Opt-in, per-call diagnostics. These describe our HTTP boundary, never the
//! upstream tokenizer, hidden rendering, routing, or a promise of cache reuse.
use agent_contracts::ContentDigest;
use serde::Serialize;
use serde_json::Value;

const PREFIX_BLOCK_BYTES: usize = 1024;
const MAX_PREFIX_BLOCKS: usize = 256;
const MAX_INPUT_ITEMS: usize = 128;

/// Synchronous callbacks must be short and must not panic. Each observed call
/// supplies its own observer; the provider retains no last-request state.
/// Callbacks contain no headers, endpoint, prompt, tool arguments, or output.
/// Auto negotiation may emit two request observations. A response observation
/// is a reported SSE snapshot, not proof that the call completed successfully.
pub trait OpenAiCallObserver: Send + Sync {
    fn on_request(&self, request: WireRequestObservation);
    fn on_response(&self, response: WireResponseObservation);
    /// Non-success HTTP response; separate from model/SSE snapshots.
    /// Default keeps existing observers source-compatible.
    fn on_http_error(&self, _error: WireHttpErrorObservation) {}
}

/// A narrow service-reported rejection, not an authenticated model identity
/// or a capability switch. Unknown error text is never guessed or copied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptCacheRejection {
    BreakpointUnsupportedByModel,
    OptionsUnsupportedByModel,
}

#[derive(Debug, Clone, Serialize)]
pub struct WireHttpErrorObservation {
    pub protocol: &'static str,
    pub status_code: u16,
    pub reported_cache_rejection: Option<PromptCacheRejection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relay_incomplete_reason: Option<ResponsesIncompleteReason>,
}

/// A protocol-reported reason, never a budget change or permission to retry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponsesIncompleteReason {
    MaxOutputTokens,
    MaxMessages,
    ContentFilter,
    Steered,
}

impl ResponsesIncompleteReason {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "max_output_tokens" => Some(Self::MaxOutputTokens),
            "max_messages" => Some(Self::MaxMessages),
            "content_filter" => Some(Self::ContentFilter),
            "steered" => Some(Self::Steered),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::MaxOutputTokens => "max_output_tokens",
            Self::MaxMessages => "max_messages",
            Self::ContentFilter => "content_filter",
            Self::Steered => "steered",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IncompleteReasonState {
    Recognized,
    Missing,
    Null,
    Invalid,
    Unrecognized,
    ConflictingStatus,
}

/// Safe metadata for any Responses endpoint. Unknown provider text stays out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct IncompleteResponseDiagnostic {
    pub reason: Option<ResponsesIncompleteReason>,
    pub reason_state: IncompleteReasonState,
    /// Presence is separate from final usage settlement or request success.
    pub usage_present: bool,
}

impl IncompleteResponseDiagnostic {
    fn from_response(response: &Value) -> Self {
        use IncompleteReasonState as State;
        let mut result = Self {
            reason: None,
            reason_state: State::Missing,
            usage_present: response.get("usage").is_some_and(Value::is_object),
        };
        if !response.is_object() {
            result.reason_state = State::Invalid;
        } else if response
            .get("status")
            .is_some_and(|v| !v.is_null() && v != "incomplete")
        {
            result.reason_state = State::ConflictingStatus;
        } else if let Some(details) = response.get("incomplete_details") {
            result.reason_state = if details.is_null() {
                State::Null
            } else if !details.is_object() {
                State::Invalid
            } else {
                match details.get("reason") {
                    None => State::Missing,
                    Some(Value::Null) => State::Null,
                    Some(Value::String(value)) => {
                        result.reason = ResponsesIncompleteReason::parse(value);
                        if result.reason.is_some() {
                            State::Recognized
                        } else {
                            State::Unrecognized
                        }
                    }
                    Some(_) => State::Invalid,
                }
            };
        }
        result
    }
}

pub(crate) fn observe_http_error(
    observer: Option<&dyn OpenAiCallObserver>,
    protocol: &'static str,
    status_code: u16,
    body: &str,
    relay_incomplete_reason: Option<ResponsesIncompleteReason>,
) {
    let Some(observer) = observer else { return };
    observer.on_http_error(WireHttpErrorObservation {
        protocol,
        status_code,
        reported_cache_rejection: cache_rejection(status_code, body),
        relay_incomplete_reason,
    });
}

pub(crate) fn cache_rejection(status_code: u16, body: &str) -> Option<PromptCacheRejection> {
    if matches!(status_code, 400 | 422) && body.len() <= 8192 {
        serde_json::from_str::<Value>(body).ok().and_then(|value| {
            let message = value.pointer("/error/message")?.as_str()?;
            match message
                .trim()
                .trim_end_matches('.')
                .to_ascii_lowercase()
                .as_str()
            {
                "prompt_cache_breakpoint is not supported on this model" => {
                    Some(PromptCacheRejection::BreakpointUnsupportedByModel)
                }
                "prompt_cache_options is not supported on this model" => {
                    Some(PromptCacheRejection::OptionsUnsupportedByModel)
                }
                _ => None,
            }
        })
    } else {
        None
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct WireRequestObservation {
    pub protocol: &'static str,
    pub body_bytes: usize,
    pub body_sha256: String,
    /// Consecutive equal blocks give a byte-prefix lower bound, not tokens.
    pub prefix_block_bytes: usize,
    pub prefix_block_sha256: Vec<String>,
    pub prefix_complete: bool,
    pub input_items_total: usize,
    pub input_items: Vec<WireInputObservation>,
    pub input_items_complete: bool,
    pub tools_sha256: String,
    /// All top-level fields other than input/messages/tools (including model).
    pub settings_sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requested_service_tier: Option<&'static str>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WireInputObservation {
    pub kind: &'static str,
    pub bytes: usize,
    pub sha256: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct WireResponseObservation {
    pub protocol: &'static str,
    pub event: &'static str,
    /// The endpoint's claim; it need not identify the underlying model.
    pub reported_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub incomplete: Option<IncompleteResponseDiagnostic>,
    /// Endpoint-reported processing tier, never inferred from the request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reported_service_tier: Option<&'static str>,
    pub system_fingerprint: Option<String>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_input_tokens: Option<u64>,
    pub cache_write_input_tokens: Option<u64>,
    pub cache_write_30m_input_tokens: Option<u64>,
    pub cache_write_12h_input_tokens: Option<u64>,
    pub cache_miss_input_tokens: Option<u64>,
    /// Optional extension fields with invalid shapes or conflicting aliases.
    /// Diagnostic failures never change the normal provider parse behavior.
    pub invalid_fields: Vec<&'static str>,
}

fn digest(bytes: &[u8]) -> String {
    ContentDigest::sha256_bytes(bytes).to_string()
}

fn encoded(value: &Value) -> Vec<u8> {
    // A JSON Value has no fallible custom serializer.
    serde_json::to_vec(value).expect("serialize JSON value")
}

pub(crate) fn observe_request(
    observer: Option<&dyn OpenAiCallObserver>,
    protocol: &'static str,
    body: &[u8],
    payload: &Value,
) {
    let Some(observer) = observer else { return };
    let items = payload
        .get("input")
        .or_else(|| payload.get("messages"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let input_items = items
        .iter()
        .take(MAX_INPUT_ITEMS)
        .map(|item| {
            let bytes = encoded(item);
            let kind = match item.get("type").and_then(Value::as_str) {
                Some("function_call") => "function_call",
                Some("function_call_output") => "function_call_output",
                _ => match item.get("role").and_then(Value::as_str) {
                    Some("system") => "system",
                    Some("developer") => "developer",
                    Some("user") => "user",
                    Some("assistant") => "assistant",
                    Some("tool") => "tool",
                    _ => "other",
                },
            };
            WireInputObservation {
                kind,
                bytes: bytes.len(),
                sha256: digest(&bytes),
            }
        })
        .collect();
    let settings: serde_json::Map<String, Value> = payload
        .as_object()
        .into_iter()
        .flat_map(|object| object.iter())
        .filter(|(key, _)| !matches!(key.as_str(), "input" | "messages" | "tools"))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    observer.on_request(WireRequestObservation {
        protocol,
        body_bytes: body.len(),
        body_sha256: digest(body),
        prefix_block_bytes: PREFIX_BLOCK_BYTES,
        prefix_block_sha256: body
            .chunks(PREFIX_BLOCK_BYTES)
            .take(MAX_PREFIX_BLOCKS)
            .map(digest)
            .collect(),
        prefix_complete: body.len() <= PREFIX_BLOCK_BYTES * MAX_PREFIX_BLOCKS,
        input_items_total: items.len(),
        input_items,
        input_items_complete: items.len() <= MAX_INPUT_ITEMS,
        tools_sha256: digest(&encoded(&payload["tools"])),
        settings_sha256: digest(&encoded(&Value::Object(settings))),
        requested_service_tier: crate::OpenAiServiceTier::reported(payload.get("service_tier")),
    });
}

fn identifier(
    value: Option<&Value>,
    field: &'static str,
    invalid: &mut Vec<&'static str>,
) -> Option<String> {
    let value = value.filter(|v| !v.is_null())?;
    if let Some(text) = value.as_str()
        && !text.is_empty()
        && text.len() <= 128
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:/".contains(&b))
    {
        return Some(text.to_owned());
    }
    invalid.push(field);
    None
}

fn count(
    value: Option<&Value>,
    field: &'static str,
    invalid: &mut Vec<&'static str>,
) -> Option<u64> {
    let value = value.filter(|v| !v.is_null())?;
    match value.as_u64() {
        Some(value) => Some(value),
        None => {
            invalid.push(field);
            None
        }
    }
}

pub(crate) fn observe_response(
    observer: Option<&dyn OpenAiCallObserver>,
    protocol: &'static str,
    value: &Value,
) {
    let Some(observer) = observer else { return };
    let (event, response) = if protocol == "responses" {
        match value.get("type").and_then(Value::as_str) {
            Some("response.created") => ("created", &value["response"]),
            Some("response.completed") => ("completed", &value["response"]),
            Some("response.failed") => ("failed", &value["response"]),
            Some("response.incomplete") => ("incomplete", &value["response"]),
            _ => return,
        }
    } else {
        ("chunk", value)
    };
    if response.get("model").is_none()
        && response.get("system_fingerprint").is_none()
        && response.get("usage").is_none()
        && event != "incomplete"
    {
        return;
    }
    let mut invalid = Vec::new();
    let usage = &response["usage"];
    if !usage.is_null() && !usage.is_object() {
        invalid.push("usage");
    }
    let (input, output, details) = if protocol == "responses" {
        ("input_tokens", "output_tokens", "input_tokens_details")
    } else {
        (
            "prompt_tokens",
            "completion_tokens",
            "prompt_tokens_details",
        )
    };
    if !usage[details].is_null() && !usage[details].is_object() {
        invalid.push(details);
    }
    let standard_hit = count(
        usage[details].get("cached_tokens"),
        "cached_tokens",
        &mut invalid,
    );
    let compatible_hit = count(
        usage.get("prompt_cache_hit_tokens"),
        "prompt_cache_hit_tokens",
        &mut invalid,
    );
    let cache_read_input_tokens = match (standard_hit, compatible_hit) {
        (Some(a), Some(b)) if a != b => {
            invalid.push("conflicting_cache_read_tokens");
            None
        }
        (a, b) => a.or(b),
    };
    let cache_read_input_tokens = if protocol != "responses"
        && crate::sse::ambiguous_chat_cache_read(
            cache_read_input_tokens,
            [
                usage.get("cache_read_input_tokens"),
                usage.get("cached_tokens"),
            ],
        ) {
        invalid.push("ambiguous_chat_cache_read_aliases");
        None
    } else {
        cache_read_input_tokens
    };
    observer.on_response(WireResponseObservation {
        protocol,
        event,
        incomplete: (event == "incomplete")
            .then(|| IncompleteResponseDiagnostic::from_response(response)),
        reported_model: identifier(response.get("model"), "model", &mut invalid),
        reported_service_tier: crate::OpenAiServiceTier::reported(response.get("service_tier")),
        system_fingerprint: identifier(
            response.get("system_fingerprint"),
            "system_fingerprint",
            &mut invalid,
        ),
        input_tokens: count(usage.get(input), input, &mut invalid),
        output_tokens: count(usage.get(output), output, &mut invalid),
        cache_read_input_tokens,
        cache_write_input_tokens: count(
            usage[details].get("cache_write_tokens"),
            "cache_write_tokens",
            &mut invalid,
        ),
        cache_write_30m_input_tokens: count(
            usage[details].pointer("/cache_write_tokens_details/ttl_30m_tokens"),
            "ttl_30m_tokens",
            &mut invalid,
        ),
        cache_write_12h_input_tokens: count(
            usage[details].pointer("/cache_write_tokens_details/ttl_12h_tokens"),
            "ttl_12h_tokens",
            &mut invalid,
        ),
        // A cache miss is not a charged cache write. Preserve both separately.
        cache_miss_input_tokens: count(
            usage.get("prompt_cache_miss_tokens"),
            "prompt_cache_miss_tokens",
            &mut invalid,
        ),
        invalid_fields: invalid,
    });
}

pub(crate) fn observe_chat_response(observer: Option<&dyn OpenAiCallObserver>, data: &str) {
    if observer.is_some()
        && let Ok(value) = serde_json::from_str(data)
    {
        observe_response(observer, "chat_completions", &value);
    }
}

#[cfg(test)]
mod tests;
