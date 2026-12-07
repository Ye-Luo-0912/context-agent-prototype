//! Pure OpenAI-compatible streaming-wire parsing.
//!
//! Kept free of I/O so the mapping from wire chunks to `ModelChunk` events is
//! unit-testable without a network.

use std::collections::BTreeMap;

use agent_contracts::{
    AgentError, AgentResult, ModelChunk, ModelProtocolErrorKind, ModelUsage, ToolCall,
};
use serde::Deserialize;
use serde_json::Value;

/// One complete SSE event at a blank-line boundary. Multi-line `data:`
/// payloads are joined with `\n` per the SSE specification; `event` is
/// `None` when the stream declared no event name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub event: Option<String>,
    pub data: String,
}

/// Byte-bounded SSE event framer. Consumes raw stream lines and emits one
/// event when the blank-line boundary arrives, joining standard multi-`data:`
/// events exactly once. Comment, `id:` and unknown fields are ignored; the
/// joined payload of a single event cannot grow past `max_event_bytes` while
/// waiting for the boundary, so a hostile or broken provider cannot make the
/// accumulator unbounded.
#[derive(Debug)]
pub struct SseEventFramer {
    data_lines: Vec<String>,
    data_bytes: usize,
    event_type: Option<String>,
    max_event_bytes: usize,
}

impl SseEventFramer {
    /// A new framer. `max_event_bytes` bounds one joined event payload.
    pub fn new(max_event_bytes: usize) -> Self {
        Self {
            data_lines: Vec::new(),
            data_bytes: 0,
            event_type: None,
            max_event_bytes: max_event_bytes.max(1),
        }
    }

    /// Feed one raw stream line. Returns the completed event when the line is
    /// the blank boundary, otherwise `None`. An event whose joined payload
    /// exceeds the cap is an error: the stream is already consumed past a
    /// point a replay could not restore.
    pub fn push_line(&mut self, line: &str) -> Result<Option<SseEvent>, String> {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            return Ok(self.flush_event());
        }
        if let Some(payload) = line.strip_prefix("data:") {
            let payload = payload.trim();
            if !payload.is_empty() {
                self.data_bytes = self.data_bytes.saturating_add(payload.len());
                if self.data_bytes > self.max_event_bytes {
                    return Err(format!(
                        "SSE event exceeded the {} byte cap before the blank-line boundary",
                        self.max_event_bytes
                    ));
                }
                self.data_lines.push(payload.to_string());
            }
        } else if let Some(event) = line.strip_prefix("event:") {
            self.event_type = Some(event.trim().to_string());
        }
        // Comment/`id:`/`retry:` and unknown fields carry no event payload.
        Ok(None)
    }

    /// Flush a residual event when the stream ends without a blank line
    /// (most providers still terminate the final event with a blank line).
    pub fn finish(&mut self) -> Option<SseEvent> {
        self.flush_event()
    }

    fn flush_event(&mut self) -> Option<SseEvent> {
        if self.data_lines.is_empty() {
            self.event_type = None;
            return None;
        }
        let data = self.data_lines.join("\n");
        self.data_lines.clear();
        self.data_bytes = 0;
        Some(SseEvent {
            event: self.event_type.take(),
            data,
        })
    }
}

#[derive(Debug, Deserialize)]
pub struct WireChunk {
    #[serde(default, deserialize_with = "nullable_collection")]
    pub choices: Vec<WireChoice>,
    #[serde(default)]
    pub usage: Option<WireUsage>,
    #[serde(default)]
    pub error: Option<WireError>,
}

#[derive(Debug, Deserialize)]
pub struct WireChoice {
    #[serde(default)]
    pub delta: WireDelta,
    #[serde(default)]
    pub finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct WireError {
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub code: Option<serde_json::Value>,
}

#[derive(Debug, Default, Deserialize)]
pub struct WireDelta {
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default, deserialize_with = "nullable_collection")]
    pub tool_calls: Vec<WireToolCallDelta>,
}

// Compatible servers use null for an absent optional collection. This is
// equivalent to omission; wrong element/container types still fail closed.
fn nullable_collection<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<Vec<T>>::deserialize(deserializer).map(Option::unwrap_or_default)
}

#[derive(Debug, Deserialize)]
pub struct WireToolCallDelta {
    pub index: usize,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub function: Option<WireFunctionDelta>,
}

#[derive(Debug, Default, Deserialize)]
pub struct WireFunctionDelta {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub arguments: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct WireUsage {
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    #[serde(default)]
    pub prompt_tokens_details: Option<WirePromptTokensDetails>,
    /// COST-2 (E05.4): DeepSeek reports the cache split as TOP-LEVEL
    /// counters next to the totals (not inside `prompt_tokens_details`).
    /// `prompt_cache_hit_tokens` is the cache-read part.
    /// COST-6 (R2-10): `prompt_cache_miss_tokens` is the UNCACHED part of
    /// the input — it is recorded as a miss and never relabeled into a
    /// cache write. Both are optional: OpenAI-compatible endpoints omit
    /// them.
    #[serde(default)]
    pub prompt_cache_hit_tokens: Option<u64>,
    #[serde(default)]
    pub prompt_cache_miss_tokens: Option<u64>,
    /// Extra compatibility counters. Keep the ordinary response parse
    /// tolerant and use disagreement only to qualify cache telemetry.
    #[serde(default)]
    pub cache_read_input_tokens: Option<Value>,
    #[serde(default)]
    pub cached_tokens: Option<Value>,
    #[serde(default)]
    pub cached_input_tokens: Option<Value>,
    #[serde(default)]
    pub input_tokens_details: Option<Value>,
    #[serde(default)]
    pub opencode: Option<Value>,
}

pub(crate) struct CacheReadObservation {
    pub tokens: Option<u64>,
    pub invalid: bool,
}

/// Cache-read aliases are supplemental telemetry. Preserve the preferred
/// provider count for the raw receipt, but only consistent, in-range counts
/// can contribute to pricing, adaptive cache feedback or reported hit ratios.
fn interpret_cache_read(
    input: Option<u64>,
    details: Option<u64>,
    hit: Option<u64>,
    extra: [Option<&Value>; 3],
    other_details: Option<&Value>,
    opencode: Option<&Value>,
) -> CacheReadObservation {
    let mut tokens = details.or(hit);
    let mut invalid = matches!((details, hit), (Some(a), Some(b)) if a != b)
        || tokens.is_some_and(|value| input.is_none_or(|input| value > input))
        || hit.is_some_and(|value| input.is_none_or(|input| value > input))
        || other_details.is_some_and(|details| !details.is_null() && !details.is_object());
    for alias in extra
        .into_iter()
        .chain([
            other_details.and_then(|details| details.get("cached_tokens")),
            opencode.and_then(|gateway| gateway.pointer("/tokens/cache_read")),
        ])
        .flatten()
        .filter(|alias| !alias.is_null())
    {
        match alias.as_u64() {
            Some(value) => {
                let known = *tokens.get_or_insert(value);
                invalid |= known != value || input.is_none_or(|input| value > input);
            }
            None => invalid = true,
        }
    }
    CacheReadObservation { tokens, invalid }
}

pub(crate) fn observe_cache_read_value(
    usage: &Value,
    input: Option<u64>,
    responses: bool,
) -> CacheReadObservation {
    let (details, alternate) = if responses {
        ("input_tokens_details", "prompt_tokens_details")
    } else {
        ("prompt_tokens_details", "input_tokens_details")
    };
    let details_container = usage.get(details).filter(|value| !value.is_null());
    let details_count = details_container
        .and_then(|value| value.get("cached_tokens"))
        .filter(|value| !value.is_null());
    let hit_count = usage
        .get("prompt_cache_hit_tokens")
        .filter(|value| !value.is_null());
    let mut observed = interpret_cache_read(
        input,
        details_count.and_then(Value::as_u64),
        hit_count.and_then(Value::as_u64),
        [
            usage.get("cache_read_input_tokens"),
            usage.get("cached_input_tokens"),
            usage.get("cached_tokens"),
        ],
        usage.get(alternate),
        usage.get("opencode"),
    );
    observed.invalid |= details_container.is_some_and(|value| !value.is_object())
        || [details_count, hit_count]
            .into_iter()
            .flatten()
            .any(|value| !value.is_u64());
    observed
}

/// Validate cache-write counter conservation against `input_tokens`,
/// `cached_input_tokens`, and optional TTL write breakdown buckets.
/// Raw counters are preserved verbatim; violations flag `cache_accounting_invalid`.
pub(crate) fn cache_write_accounting_invalid(
    input_tokens: Option<u64>,
    cached_input_tokens: Option<u64>,
    cache_write_input_tokens: Option<u64>,
    by_ttl: Option<&agent_contracts::CacheWriteTokensByTtl>,
) -> bool {
    if let (Some(input), Some(write)) = (input_tokens, cache_write_input_tokens) {
        if write > input {
            return true;
        }
        if let Some(read) = cached_input_tokens
            && read.checked_add(write).is_none_or(|sum| sum > input)
        {
            return true;
        }
    }
    if let Some(ttl) = by_ttl {
        match (ttl.ttl_30m_tokens, ttl.ttl_12h_tokens) {
            (Some(t30), Some(t12)) => {
                let Some(sum) = t30.checked_add(t12) else {
                    return true;
                };
                if cache_write_input_tokens.is_some_and(|write| sum != write)
                    || input_tokens.is_some_and(|input| sum > input)
                {
                    return true;
                }
            }
            (Some(part), None) | (None, Some(part)) => {
                if cache_write_input_tokens.is_some_and(|write| part > write)
                    || input_tokens.is_some_and(|input| part > input)
                {
                    return true;
                }
            }
            (None, None) => {}
        }
    }
    false
}

#[derive(Debug, Default, Deserialize)]
pub struct WireCacheWriteTokensDetails {
    #[serde(default)]
    pub ttl_30m_tokens: Option<u64>,
    #[serde(default)]
    pub ttl_12h_tokens: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct WirePromptTokensDetails {
    #[serde(default)]
    pub cached_tokens: Option<u64>,
    /// COST-6 (R2-10): an EXPLICIT provider cache-write counter. Only this
    /// field fills `cache_write_input_tokens`; a cache miss never becomes a
    /// write.
    #[serde(default)]
    pub cache_write_tokens: Option<u64>,
    #[serde(default)]
    pub cache_write_tokens_details: Option<WireCacheWriteTokensDetails>,
}

fn protocol_event_error(message: impl Into<String>) -> AgentError {
    AgentError::ModelProtocol {
        kind: ModelProtocolErrorKind::MalformedEvent,
        message: message.into(),
    }
}

/// Validate that the SSE `event:` name agrees with the JSON payload's own
/// `type` field when both are present. Some relays name the stream frame
/// differently from the payload's routing identity; the payload `type` is
/// the authority for the state machines, so a contradicting `event:` name
/// must fail closed instead of being silently ignored.
///
/// Payloads without a `type` field (Chat Completions shapes carry only
/// `choices`/`usage`/`error`) have no second routing identity to compare;
/// the payload remains the sole authority there.
pub fn validate_sse_event_routing(event_name: Option<&str>, payload: &Value) -> AgentResult<()> {
    let Some(name) = event_name else {
        return Ok(());
    };
    let Some(declared_type) = payload.get("type").and_then(Value::as_str) else {
        return Ok(());
    };
    if name == declared_type {
        return Ok(());
    }
    Err(AgentError::ModelProtocol {
        kind: ModelProtocolErrorKind::MalformedEvent,
        message: format!("SSE event `{name}` contradicts the payload type `{declared_type}`"),
    })
}

/// Parse one Chat Completions SSE payload.
///
/// A syntactically valid object that does not carry any Chat Completions
/// fields is an extension event and may be ignored. Once an event claims a
/// known field, however, it must satisfy that field's wire shape. This keeps
/// forward compatibility without turning damaged response bytes into a
/// partial success.
pub fn parse_wire_chunk(payload: &str) -> AgentResult<Option<WireChunk>> {
    let value: Value =
        serde_json::from_str(payload).map_err(|error| AgentError::ModelProtocol {
            kind: ModelProtocolErrorKind::MalformedEvent,
            message: format!("malformed Chat Completions SSE JSON: {error}"),
        })?;
    let Some(object) = value.as_object() else {
        return Err(AgentError::ModelProtocol {
            kind: ModelProtocolErrorKind::MalformedEvent,
            message: "Chat Completions SSE data must be a JSON object".into(),
        });
    };
    if !["choices", "usage", "error"]
        .iter()
        .any(|field| object.contains_key(*field))
    {
        return Ok(None);
    }
    serde_json::from_value(value)
        .map(Some)
        .map_err(|error| AgentError::ModelProtocol {
            kind: ModelProtocolErrorKind::MalformedEvent,
            message: format!("invalid Chat Completions SSE event shape: {error}"),
        })
}

#[derive(Debug, Default)]
struct AccToolCall {
    index: usize,
    id: Option<String>,
    name: Option<String>,
    arguments: String,
}

/// Accumulates streamed deltas into the final response shape.
#[derive(Debug, Default)]
pub struct StreamAccumulator {
    content: String,
    tool_calls: Vec<AccToolCall>,
    /// Tool-call id bound to its index, global to the whole stream so one
    /// identity cannot be split across two calls.
    id_indexes: BTreeMap<String, usize>,
    pub usage: Option<ModelUsage>,
    terminal_error: Option<String>,
    sealed: bool,
    /// The stream terminated with `finish_reason = length`: the model hit
    /// its output cap. The accumulated text is a truncated prefix, not a
    /// complete answer, and must surface as an output-limit failure
    /// instead of parsing as a normal completion (PROCESS-02).
    output_limit: bool,
}

impl StreamAccumulator {
    /// Apply one wire chunk, returning the normalized `ModelChunk` events that
    /// should be forwarded to the sink (text deltas and tool-call deltas).
    /// Identity contradictions and deltas after the terminal chunk are typed
    /// protocol errors; the accumulator never silently rewrites a bound call.
    pub fn apply(&mut self, chunk: &WireChunk) -> AgentResult<Vec<ModelChunk>> {
        let mut events = Vec::new();

        if let Some(error) = &chunk.error {
            if error.code.as_ref().and_then(serde_json::Value::as_str) == Some("max_output_tokens")
            {
                self.output_limit = true;
            }
            self.terminal_error = Some(
                error
                    .message
                    .clone()
                    .unwrap_or_else(|| "provider stream error".to_string()),
            );
        }

        if let Some(usage) = &chunk.usage {
            // COST-6 (R2-10): the cache counters keep the provider's own
            // semantics. READ prefers the OpenAI details spelling and falls
            // back to DeepSeek's top-level hit counter. WRITE is filled only
            // by an explicit write field
            // (`prompt_tokens_details.cache_write_tokens`); DeepSeek's
            // `prompt_cache_miss_tokens` is the uncached part of the input
            // and is recorded as a miss. A counter the provider did not send
            // stays `None` — zeros are never invented, no bucket is derived
            // from the others, and inconsistent counters are kept verbatim.
            let details_cached_tokens = usage
                .prompt_tokens_details
                .as_ref()
                .and_then(|details| details.cached_tokens);
            let cache_read = interpret_cache_read(
                usage.prompt_tokens,
                details_cached_tokens,
                usage.prompt_cache_hit_tokens,
                [
                    usage.cache_read_input_tokens.as_ref(),
                    usage.cached_input_tokens.as_ref(),
                    usage.cached_tokens.as_ref(),
                ],
                usage.input_tokens_details.as_ref(),
                usage.opencode.as_ref(),
            );
            let cache_read_conflict = self
                .usage
                .as_ref()
                .and_then(|usage| usage.cache_read_conflict.clone())
                .or_else(|| {
                    agent_contracts::CacheReadConflict::from_aliases(
                        details_cached_tokens,
                        usage.prompt_cache_hit_tokens,
                    )
                });
            let previous = self.usage.as_ref();
            let previous_invalid = previous.is_some_and(|usage| usage.cache_accounting_invalid);
            let input_tokens = usage
                .prompt_tokens
                .or_else(|| previous.and_then(|u| u.input_tokens));
            let output_tokens = usage
                .completion_tokens
                .or_else(|| previous.and_then(|u| u.output_tokens));
            let cached_input_tokens = cache_read
                .tokens
                .or_else(|| previous.and_then(|u| u.cached_input_tokens));
            let cache_write_input_tokens = usage
                .prompt_tokens_details
                .as_ref()
                .and_then(|details| details.cache_write_tokens)
                .or_else(|| previous.and_then(|u| u.cache_write_input_tokens));
            let cache_write_tokens_by_ttl = usage
                .prompt_tokens_details
                .as_ref()
                .and_then(|details| details.cache_write_tokens_details.as_ref())
                .map(|details| {
                    Box::new(agent_contracts::CacheWriteTokensByTtl {
                        ttl_30m_tokens: details.ttl_30m_tokens,
                        ttl_12h_tokens: details.ttl_12h_tokens,
                    })
                })
                .or_else(|| previous.and_then(|u| u.cache_write_tokens_by_ttl.clone()));
            let cache_miss_input_tokens = usage
                .prompt_cache_miss_tokens
                .or_else(|| previous.and_then(|u| u.cache_miss_input_tokens));
            let cache_write_invalid = cache_write_accounting_invalid(
                input_tokens,
                cached_input_tokens,
                cache_write_input_tokens,
                cache_write_tokens_by_ttl.as_deref(),
            );
            self.usage = Some(ModelUsage {
                input_tokens,
                output_tokens,
                cached_input_tokens,
                cache_accounting_invalid: previous_invalid
                    || cache_read_conflict.is_some()
                    || cache_read.invalid
                    || cache_write_invalid,
                cache_read_conflict,
                cache_write_input_tokens,
                cache_write_tokens_by_ttl,
                cache_miss_input_tokens,
                ..Default::default()
            });
        }

        for choice in &chunk.choices {
            if choice.finish_reason.as_deref() == Some("network_error") {
                self.terminal_error = Some("provider reported finish_reason=network_error".into());
            }
            if let Some(content) = &choice.delta.content
                && !content.is_empty()
            {
                if self.sealed {
                    return Err(protocol_event_error(
                        "Chat Completions text delta arrived after the terminal chunk",
                    ));
                }
                self.content.push_str(content);
                events.push(ModelChunk::TextDelta {
                    delta: content.clone(),
                });
            }

            for delta in &choice.delta.tool_calls {
                if self.sealed {
                    return Err(protocol_event_error(format!(
                        "Chat Completions tool-call delta for index {} arrived after the terminal chunk",
                        delta.index
                    )));
                }
                if !self.tool_calls.iter().any(|slot| slot.index == delta.index) {
                    self.tool_calls.push(AccToolCall {
                        index: delta.index,
                        id: None,
                        name: None,
                        arguments: String::new(),
                    });
                }
                let slot = self
                    .tool_calls
                    .iter_mut()
                    .find(|slot| slot.index == delta.index)
                    .expect("slot was just ensured");

                if let Some(id) = &delta.id {
                    if let Some(owner) = self.id_indexes.get(id).copied()
                        && owner != delta.index
                    {
                        return Err(protocol_event_error(format!(
                            "Chat Completions tool call id `{id}` is bound to index {owner} and index {}",
                            delta.index
                        )));
                    }
                    if slot.id.as_deref().is_some_and(|bound| bound != id) {
                        return Err(protocol_event_error(format!(
                            "Chat Completions tool call at index {} bound id `{id}` but is already `{}`",
                            delta.index,
                            slot.id.as_deref().unwrap_or_default()
                        )));
                    }
                    if slot.id.is_none() {
                        slot.id = Some(id.clone());
                        self.id_indexes.insert(id.clone(), delta.index);
                    }
                }
                if let Some(name) = delta.function.as_ref().and_then(|f| f.name.clone()) {
                    if slot
                        .name
                        .as_deref()
                        .is_some_and(|bound| bound != name.as_str())
                    {
                        return Err(protocol_event_error(format!(
                            "Chat Completions tool call at index {} bound name `{name}` but is already `{}`",
                            delta.index,
                            slot.name.as_deref().unwrap_or_default()
                        )));
                    }
                    if slot.name.is_none() {
                        slot.name = Some(name);
                    }
                }
                if let Some(arguments) = delta.function.as_ref().and_then(|f| f.arguments.clone()) {
                    let first_args = slot.arguments.is_empty();
                    slot.arguments.push_str(&arguments);
                    events.push(ModelChunk::ToolCallDelta {
                        call_id: slot
                            .id
                            .clone()
                            .unwrap_or_else(|| format!("call-{}", slot.index)),
                        name: if first_args { slot.name.clone() } else { None },
                        arguments_delta: arguments,
                    });
                }
            }
        }

        // Any terminal chunk seals the stream so a deltas-after-done stream
        // fails closed instead of appending onto a finished tool call.
        if !self.sealed
            && chunk
                .choices
                .iter()
                .any(|choice| choice.finish_reason.is_some())
        {
            self.sealed = true;
            if chunk
                .choices
                .iter()
                .any(|choice| choice.finish_reason.as_deref() == Some("length"))
            {
                self.output_limit = true;
            }
        }

        Ok(events)
    }

    pub fn take_terminal_error(&mut self) -> Option<String> {
        self.terminal_error.take()
    }

    /// True when the stream terminated with `finish_reason = length`; the
    /// caller must map this to an output-limit failure rather than
    /// replaying the truncated accumulation as a normal completion.
    pub fn take_output_limit(&mut self) -> bool {
        std::mem::take(&mut self.output_limit)
    }

    /// Finalize into `(content, tool_calls)` and fail closed when a streamed
    /// function-call argument never became complete JSON or the provider
    /// never supplied the call id/name (a synthesized identity would make a
    /// later artifact reference or retry unreachable).
    pub fn finalize(self) -> AgentResult<(String, Vec<ToolCall>)> {
        let mut tool_calls = Vec::new();
        for slot in self.tool_calls {
            let id = slot
                .id
                .clone()
                .filter(|value| !value.is_empty())
                .ok_or_else(|| {
                    protocol_event_error(format!(
                        "Chat Completions tool call at index {} has no call id",
                        slot.index
                    ))
                })?;
            let name = slot
                .name
                .clone()
                .filter(|value| !value.is_empty())
                .ok_or_else(|| {
                    protocol_event_error(format!(
                        "Chat Completions tool call at index {} has no function name",
                        slot.index
                    ))
                })?;
            let arguments: Value =
                agent_contracts::parse_arguments_strict(&slot.arguments).map_err(|error| {
                    AgentError::ModelProtocol {
                        kind: ModelProtocolErrorKind::MalformedToolCall,
                        message: format!(
                            "Chat Completions tool call at index {} has incomplete or invalid arguments: {error}",
                            slot.index
                        ),
                    }
                })?;
            tool_calls.push(ToolCall {
                id,
                name,
                arguments,
            });
        }
        Ok((self.content, tool_calls))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_optional_chat_collections_preserve_content_and_cache_usage() {
        let mut accumulator = StreamAccumulator::default();
        let chunks = [
            r#"{"choices":[{"delta":{"role":"assistant","content":"","tool_calls":null},"finish_reason":null}],"usage":null}"#,
            r#"{"choices":[{"delta":{"content":"correct","tool_calls":null},"finish_reason":"stop"}]}"#,
            r#"{"choices":null,"usage":{"prompt_tokens":7082,"completion_tokens":10,"prompt_tokens_details":{"cached_tokens":7040}}}"#,
        ];
        for data in chunks {
            accumulator
                .apply(&parse_wire_chunk(data).unwrap().unwrap())
                .unwrap();
        }
        assert_eq!(
            accumulator.usage.as_ref().unwrap().cached_input_tokens,
            Some(7040)
        );
        assert_eq!(accumulator.usage.as_ref().unwrap().input_tokens, Some(7082));
        let (content, calls) = accumulator.finalize().unwrap();
        assert_eq!(content, "correct");
        assert!(calls.is_empty());
        for invalid in [
            r#"{"choices":"bad"}"#,
            r#"{"choices":[null]}"#,
            r#"{"choices":[{"delta":{"tool_calls":{}}}]}"#,
        ] {
            assert!(parse_wire_chunk(invalid).is_err());
        }
    }
    use agent_contracts::ModelChunk;

    #[test]
    fn framer_joins_multi_data_events_at_the_blank_line() {
        let mut framer = SseEventFramer::new(4096);
        assert_eq!(framer.push_line("data: {\"a\":1}"), Ok(None));
        assert_eq!(framer.push_line("data: {\"b\":2}\r"), Ok(None));
        let event = framer.push_line("").unwrap().expect("blank boundary");
        assert_eq!(event.event, None);
        assert_eq!(event.data, "{\"a\":1}\n{\"b\":2}");
    }

    #[test]
    fn framer_keeps_declared_event_names_and_ignores_comments_and_ids() {
        let mut framer = SseEventFramer::new(4096);
        assert_eq!(framer.push_line(": keep-alive"), Ok(None));
        assert_eq!(framer.push_line("event: response.custom"), Ok(None));
        assert_eq!(framer.push_line("id: 7"), Ok(None));
        assert_eq!(framer.push_line("data: payload"), Ok(None));
        let event = framer.push_line("").unwrap().expect("blank boundary");
        assert_eq!(event.event.as_deref(), Some("response.custom"));
        assert_eq!(event.data, "payload");
    }

    #[test]
    fn routing_validation_accepts_matching_event_and_payload_type() {
        let payload = serde_json::json!({"type": "response.output_text.delta", "delta": "x"});
        assert!(
            validate_sse_event_routing(Some("response.output_text.delta"), &payload).is_ok(),
            "a matching event name and payload type stay routable"
        );
        assert!(
            validate_sse_event_routing(None, &payload).is_ok(),
            "a missing event name leaves the payload type authoritative"
        );
    }

    #[test]
    fn routing_validation_ignores_payloads_without_a_type_field() {
        let chat_payload = serde_json::json!({"choices": [{"delta": {}}]});
        assert!(
            validate_sse_event_routing(Some("chat.completion.chunk"), &chat_payload).is_ok(),
            "a payload without its own type field has no second routing identity to compare"
        );
    }

    #[test]
    fn routing_validation_rejects_a_contradicting_event_name() {
        let payload = serde_json::json!({"type": "response.output_text.delta", "delta": "x"});
        let error = validate_sse_event_routing(Some("response.output_item.added"), &payload)
            .expect_err("a contradicting event name must fail closed");
        assert!(
            matches!(
                error,
                AgentError::ModelProtocol {
                    kind: ModelProtocolErrorKind::MalformedEvent,
                    ..
                }
            ),
            "routing contradiction is a typed malformed-event protocol error: {error:?}"
        );
    }

    #[test]
    fn framer_emits_nothing_for_empty_events_and_flushes_at_eof() {
        let mut framer = SseEventFramer::new(4096);
        assert_eq!(framer.push_line("event: ping"), Ok(None));
        assert_eq!(framer.push_line(""), Ok(None), "no data line, no event");
        assert_eq!(framer.push_line("data: [DONE]"), Ok(None));
        let done = framer.finish().expect("eof flushes the residual event");
        assert_eq!(done.data, "[DONE]");
        assert_eq!(framer.finish(), None, "a second flush has nothing left");
    }

    #[test]
    fn framer_bounds_one_event_before_the_blank_line() {
        let mut framer = SseEventFramer::new(16);
        assert_eq!(framer.push_line("data: 0123456789abcde"), Ok(None));
        let error = framer
            .push_line("data: FF")
            .expect_err("joining past the cap must fail closed");
        assert!(error.contains("byte cap"), "{error}");
    }

    #[test]
    fn accumulates_text_and_tool_calls() {
        let mut acc = StreamAccumulator::default();

        let chunk: WireChunk = serde_json::from_str(
            r#"{"choices":[{"index":0,"delta":{"content":"Hel"},"finish_reason":null}]}"#,
        )
        .unwrap();
        let events = acc.apply(&chunk).unwrap();
        assert_eq!(
            events,
            vec![ModelChunk::TextDelta {
                delta: "Hel".into()
            }]
        );

        let chunk: WireChunk = serde_json::from_str(
            r#"{"choices":[{"index":0,"delta":{"content":"lo"},"finish_reason":null}]}"#,
        )
        .unwrap();
        let events = acc.apply(&chunk).unwrap();
        assert_eq!(events, vec![ModelChunk::TextDelta { delta: "lo".into() }]);

        let chunk: WireChunk = serde_json::from_str(
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"fs.read","arguments":"{\"path\":"}}]},"finish_reason":null}]}"#,
        )
        .unwrap();
        let events = acc.apply(&chunk).unwrap();
        assert_eq!(
            events,
            vec![ModelChunk::ToolCallDelta {
                call_id: "call_1".into(),
                name: Some("fs.read".into()),
                arguments_delta: "{\"path\":".into(),
            }]
        );

        let chunk: WireChunk = serde_json::from_str(
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"AuthService.rs\"}"}}]},"finish_reason":null}]}"#,
        )
        .unwrap();
        let events = acc.apply(&chunk).unwrap();
        assert_eq!(
            events,
            vec![ModelChunk::ToolCallDelta {
                call_id: "call_1".into(),
                name: None,
                arguments_delta: "\"AuthService.rs\"}".into(),
            }]
        );

        let (content, calls) = acc.finalize().unwrap();
        assert_eq!(content, "Hello");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call_1");
        assert_eq!(calls[0].name, "fs.read");
        assert_eq!(
            calls[0].arguments,
            serde_json::json!({"path": "AuthService.rs"})
        );
    }

    #[test]
    fn captures_usage_from_stream() {
        let mut acc = StreamAccumulator::default();
        let chunk: WireChunk = serde_json::from_str(
            r#"{"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":120,"completion_tokens":45,"total_tokens":165,"prompt_tokens_details":{"cached_tokens":30}}}"#,
        )
        .unwrap();
        acc.apply(&chunk).unwrap();
        let usage = acc.usage.expect("usage should be captured");
        assert_eq!(usage.input_tokens, Some(120));
        assert_eq!(usage.output_tokens, Some(45));
        assert_eq!(usage.cached_input_tokens, Some(30));
    }

    /// COST-6 (R2-10): DeepSeek reports the cache split as TOP-LEVEL
    /// counters. The hit half feeds `cached_input_tokens` when the OpenAI
    /// details spelling is absent; the miss half is the UNCACHED part of the
    /// input — recorded as miss, never relabeled into a cache write. Neither
    /// may be silently dropped.
    #[test]
    fn deepseek_top_level_cache_hit_and_miss_are_mapped() {
        let mut acc = StreamAccumulator::default();
        let chunk: WireChunk = serde_json::from_str(
            r#"{"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":120,"completion_tokens":45,"prompt_cache_hit_tokens":96,"prompt_cache_miss_tokens":24}}"#,
        )
        .unwrap();
        acc.apply(&chunk).unwrap();
        let usage = acc.usage.expect("usage should be captured");
        assert_eq!(usage.cached_input_tokens, Some(96), "hit = cache read");
        assert_eq!(
            usage.cache_miss_input_tokens,
            Some(24),
            "miss stays the provider's own uncached-input counter"
        );
        assert_eq!(
            usage.cache_write_input_tokens, None,
            "a miss is not a charged cache write: without an explicit write field, write stays None"
        );
    }

    /// COST-6 fixture: 100 input / 80 hit / 20 miss with no write field —
    /// write stays None, and the read/miss counters are never re-derived
    /// from each other or from the total.
    #[test]
    fn hit_miss_without_an_explicit_write_field_reports_write_none() {
        let mut acc = StreamAccumulator::default();
        let chunk: WireChunk = serde_json::from_str(
            r#"{"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":100,"completion_tokens":5,"prompt_cache_hit_tokens":80,"prompt_cache_miss_tokens":20}}"#,
        )
        .unwrap();
        acc.apply(&chunk).unwrap();
        let usage = acc.usage.expect("usage should be captured");
        assert_eq!(usage.input_tokens, Some(100));
        assert_eq!(usage.cached_input_tokens, Some(80));
        assert_eq!(usage.cache_miss_input_tokens, Some(20));
        assert_eq!(usage.cache_write_input_tokens, None);
    }

    /// COST-6: an explicit provider write counter is the only source of
    /// `cache_write_input_tokens`; the miss counter stays independent so a
    /// gateway reporting both is not collapsed into one bucket.
    #[test]
    fn an_explicit_write_field_is_the_only_write_source() {
        let mut acc = StreamAccumulator::default();
        let chunk: WireChunk = serde_json::from_str(
            r#"{"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":100,"completion_tokens":5,"prompt_tokens_details":{"cached_tokens":30,"cache_write_tokens":10},"prompt_cache_miss_tokens":60}}"#,
        )
        .unwrap();
        acc.apply(&chunk).unwrap();
        let usage = acc.usage.expect("usage should be captured");
        assert_eq!(usage.cached_input_tokens, Some(30));
        assert_eq!(usage.cache_write_input_tokens, Some(10));
        assert_eq!(usage.cache_miss_input_tokens, Some(60));
    }

    /// COST-6: only partial counters reported — the unreported halves stay
    /// None (never an invented zero), and nothing is derived from the total.
    #[test]
    fn partially_reported_cache_counters_stay_none_where_absent() {
        let mut acc = StreamAccumulator::default();
        let chunk: WireChunk = serde_json::from_str(
            r#"{"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":100,"completion_tokens":5,"prompt_cache_miss_tokens":100}}"#,
        )
        .unwrap();
        acc.apply(&chunk).unwrap();
        let usage = acc.usage.expect("usage should be captured");
        assert_eq!(usage.cached_input_tokens, None);
        assert_eq!(usage.cache_miss_input_tokens, Some(100));
        assert_eq!(usage.cache_write_input_tokens, None);

        let mut acc = StreamAccumulator::default();
        let chunk: WireChunk = serde_json::from_str(
            r#"{"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":100,"completion_tokens":5,"prompt_tokens_details":{"cache_write_tokens":40}}}"#,
        )
        .unwrap();
        acc.apply(&chunk).unwrap();
        let usage = acc.usage.expect("usage should be captured");
        assert_eq!(usage.cached_input_tokens, None);
        assert_eq!(usage.cache_write_input_tokens, Some(40));
        assert_eq!(usage.cache_miss_input_tokens, None);
    }

    /// COST-6: the buckets are the provider's own observations and are kept
    /// verbatim even when they do not sum to the reported input — no
    /// client-side repair, no silent drop, no re-derivation.
    #[test]
    fn inconsistent_cache_counters_are_kept_as_reported_not_repaired() {
        let mut acc = StreamAccumulator::default();
        let chunk: WireChunk = serde_json::from_str(
            r#"{"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":100,"completion_tokens":5,"prompt_cache_hit_tokens":80,"prompt_cache_miss_tokens":30}}"#,
        )
        .unwrap();
        acc.apply(&chunk).unwrap();
        let usage = acc.usage.expect("usage should be captured");
        assert_eq!(usage.input_tokens, Some(100));
        assert_eq!(usage.cached_input_tokens, Some(80));
        assert_eq!(usage.cache_miss_input_tokens, Some(30));
    }

    /// COST-6: an illegal (non-integer) or overflowing cache counter fails
    /// the chunk with a typed protocol error instead of clamping, wrapping,
    /// or being silently dropped.
    #[test]
    fn illegal_or_overflowing_cache_counters_fail_typed() {
        let illegal = parse_wire_chunk(
            r#"{"choices":[],"usage":{"prompt_tokens":100,"prompt_cache_miss_tokens":"many"}}"#,
        )
        .expect_err("a string counter is a malformed usage shape");
        assert!(matches!(
            illegal,
            AgentError::ModelProtocol {
                kind: ModelProtocolErrorKind::MalformedEvent,
                ..
            }
        ));
        let overflow = parse_wire_chunk(
            r#"{"choices":[],"usage":{"prompt_tokens":100,"prompt_cache_hit_tokens":18446744073709551616}}"#,
        )
        .expect_err("a counter past u64::MAX cannot be represented honestly");
        assert!(matches!(
            overflow,
            AgentError::ModelProtocol {
                kind: ModelProtocolErrorKind::MalformedEvent,
                ..
            }
        ));
    }

    /// COST-2 (E05.4): when both spellings are present the OpenAI details
    /// counter wins; a provider that reports neither keeps `None` (never an
    /// invented zero).
    #[test]
    fn details_cache_tokens_take_precedence_over_deepseek_hit() {
        let mut acc = StreamAccumulator::default();
        let chunk: WireChunk = serde_json::from_str(
            r#"{"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":120,"completion_tokens":45,"prompt_tokens_details":{"cached_tokens":30},"prompt_cache_hit_tokens":96}}"#,
        )
        .unwrap();
        acc.apply(&chunk).unwrap();
        let usage = acc.usage.expect("usage should be captured");
        assert_eq!(usage.cached_input_tokens, Some(30));
        assert_eq!(usage.cache_write_input_tokens, None);
        assert!(usage.cache_accounting_invalid);
        assert_eq!(
            usage
                .cache_read_conflict
                .as_ref()
                .unwrap()
                .details_cached_tokens,
            30
        );
        assert_eq!(
            usage
                .cache_read_conflict
                .as_ref()
                .unwrap()
                .prompt_cache_hit_tokens,
            96
        );
    }

    #[test]
    fn chat_compatibility_counters_cannot_turn_ambiguous_reads_into_cache_totals() {
        use agent_contracts::{CacheUsageSummary, UsageIdentity};
        for (extra, invalid) in [
            (serde_json::json!(0), true),
            (serde_json::json!(80), false),
            (serde_json::json!("unknown"), true),
            (Value::Null, false),
        ] {
            let chunk: WireChunk = serde_json::from_value(serde_json::json!({
                "choices":[],
                "usage":{"prompt_tokens":100,"completion_tokens":6,
                    "prompt_tokens_details":{"cached_tokens":80},"prompt_cache_hit_tokens":80,
                    "cache_read_input_tokens":extra,"cached_tokens":extra}
            }))
            .unwrap();
            let mut acc = StreamAccumulator::default();
            acc.apply(&chunk).unwrap();
            let usage = acc.usage.unwrap();
            assert_eq!(usage.output_tokens, Some(6));
            assert_eq!(usage.cached_input_tokens, Some(80));
            assert_eq!(usage.cache_accounting_invalid, invalid);
            let mut summary = CacheUsageSummary::default();
            summary.observe(UsageIdentity::Observed, Some(&usage));
            assert_eq!(summary.reported_input_tokens, Some(100));
            assert_eq!(
                summary.reported_cached_input_tokens,
                if invalid { None } else { Some(80) }
            );
        }
    }

    #[test]
    fn conflicting_chat_cache_aliases_are_retained_and_excluded_from_statistics() {
        for (details, top) in [
            (Some(0), Some(80)),
            (Some(80), Some(0)),
            (Some(30), Some(30)),
            (None, Some(0)),
            (Some(0), None),
            (None, None),
        ] {
            let mut usage = serde_json::json!({"prompt_tokens":100,"completion_tokens":5});
            if let Some(count) = details {
                usage["prompt_tokens_details"] = serde_json::json!({"cached_tokens":count});
            }
            if let Some(count) = top {
                usage["prompt_cache_hit_tokens"] = serde_json::json!(count);
            }
            let chunk: WireChunk =
                serde_json::from_value(serde_json::json!({"choices":[],"usage":usage})).unwrap();
            let mut acc = StreamAccumulator::default();
            acc.apply(&chunk).unwrap();
            let result = acc.usage.clone().unwrap();
            let conflict = matches!((details,top),(Some(a),Some(b)) if a!=b);
            assert_eq!(result.cache_accounting_invalid, conflict);
            assert_eq!(result.cached_input_tokens, details.or(top));
            let mut summary = agent_contracts::CacheUsageSummary::default();
            summary.observe(agent_contracts::UsageIdentity::Observed, Some(&result));
            assert_eq!(summary.invalid_cache_observations, u64::from(conflict));
            if conflict {
                assert!(summary.hit_ratio_on_covered_input().is_none());
                let decoded: ModelUsage =
                    serde_json::from_value(serde_json::to_value(&result).unwrap()).unwrap();
                assert_eq!(decoded.cache_read_conflict, result.cache_read_conflict);
                let later: WireChunk = serde_json::from_value(serde_json::json!({"choices":[],"usage":{"prompt_tokens":100,"prompt_tokens_details":{"cached_tokens":10},"prompt_cache_hit_tokens":10}})).unwrap();
                acc.apply(&later).unwrap();
                assert!(acc.usage.as_ref().unwrap().cache_accounting_invalid);
                assert_eq!(
                    acc.usage.as_ref().unwrap().cache_read_conflict,
                    result.cache_read_conflict
                );
            }
        }
    }

    #[test]
    fn malformed_tool_arguments_fail_closed() {
        let mut acc = StreamAccumulator::default();
        let chunk: WireChunk = serde_json::from_str(
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"c","function":{"name":"fs.read","arguments":"not json"}}]}}]}"#,
        )
        .unwrap();
        acc.apply(&chunk).unwrap();
        let error = acc.finalize().unwrap_err();
        assert!(matches!(
            error,
            AgentError::ModelProtocol {
                kind: ModelProtocolErrorKind::MalformedToolCall,
                ..
            }
        ));
    }

    #[test]
    fn malformed_data_and_known_shapes_fail_but_extensions_are_ignored() {
        let error = parse_wire_chunk(r#"{"choices": [}"#).unwrap_err();
        assert!(matches!(
            error,
            AgentError::ModelProtocol {
                kind: ModelProtocolErrorKind::MalformedEvent,
                ..
            }
        ));

        let error = parse_wire_chunk(r#"{"choices":"not-an-array"}"#).unwrap_err();
        assert!(matches!(
            error,
            AgentError::ModelProtocol {
                kind: ModelProtocolErrorKind::MalformedEvent,
                ..
            }
        ));

        assert!(
            parse_wire_chunk(r#"{"type":"provider.keepalive","sequence":7}"#)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn provider_network_error_is_not_an_empty_success() {
        let mut acc = StreamAccumulator::default();
        let chunk: WireChunk = serde_json::from_str(
            r#"{"choices":[{"index":0,"delta":{},"finish_reason":"network_error"}]}"#,
        )
        .unwrap();
        assert!(acc.apply(&chunk).unwrap().is_empty());
        assert_eq!(
            acc.take_terminal_error().as_deref(),
            Some("provider reported finish_reason=network_error")
        );
    }

    #[test]
    fn deltas_after_the_terminal_chunk_are_rejected() {
        let mut acc = StreamAccumulator::default();
        let terminal: WireChunk = serde_json::from_str(
            r#"{"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}"#,
        )
        .unwrap();
        acc.apply(&terminal).unwrap();
        let late: WireChunk = serde_json::from_str(
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"fs.read","arguments":"{}"}}]}}]}"#,
        )
        .unwrap();
        let error = acc.apply(&late).unwrap_err();
        assert!(matches!(
            error,
            AgentError::ModelProtocol {
                kind: ModelProtocolErrorKind::MalformedEvent,
                ..
            }
        ));
        assert!(
            error.to_string().contains("after the terminal chunk"),
            "{error}"
        );
    }

    #[test]
    fn identity_contradictions_in_tool_call_deltas_are_rejected() {
        let mut acc = StreamAccumulator::default();
        let first: WireChunk = serde_json::from_str(
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"fs.read","arguments":""}}]}}]}"#,
        )
        .unwrap();
        acc.apply(&first).unwrap();
        let conflicting_id: WireChunk = serde_json::from_str(
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"c2","function":{"arguments":"{}"}}]}}]}"#,
        )
        .unwrap();
        let error = acc.apply(&conflicting_id).unwrap_err();
        assert!(error.to_string().contains("bound id `c2`"), "{error}");

        let mut acc = StreamAccumulator::default();
        acc.apply(&first).unwrap();
        let conflicting_name: WireChunk = serde_json::from_str(
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"name":"fs_write","arguments":"{}"}}]}}]}"#,
        )
        .unwrap();
        let error = acc.apply(&conflicting_name).unwrap_err();
        assert!(
            error.to_string().contains("bound name `fs_write`"),
            "{error}"
        );
    }

    #[test]
    fn chat_finalize_refuses_missing_id_or_name_without_synthesizing() {
        let mut acc = StreamAccumulator::default();
        let chunk: WireChunk = serde_json::from_str(
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"a\":1}"}}]}}]}"#,
        )
        .unwrap();
        acc.apply(&chunk).unwrap();
        let error = acc.finalize().unwrap_err();
        assert!(error.to_string().contains("no call id"), "{error}");

        let mut acc = StreamAccumulator::default();
        let chunk: WireChunk = serde_json::from_str(
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"arguments":"{\"a\":1}"}}]}}]}"#,
        )
        .unwrap();
        acc.apply(&chunk).unwrap();
        let error = acc.finalize().unwrap_err();
        assert!(error.to_string().contains("no function name"), "{error}");
    }

    #[test]
    fn chat_sse_preserves_write_ttl_details_and_merges_partial_usage_chunks() {
        let mut acc = StreamAccumulator::default();
        let first: WireChunk = serde_json::from_value(serde_json::json!({
            "choices": [],
            "usage": {
                "prompt_tokens": 2000,
                "prompt_tokens_details": {
                    "cached_tokens": 1200,
                    "cache_write_tokens": 500,
                    "cache_write_tokens_details": {
                        "ttl_30m_tokens": 500,
                        "ttl_12h_tokens": 0
                    }
                }
            }
        }))
        .unwrap();
        acc.apply(&first).unwrap();
        let second: WireChunk = serde_json::from_value(serde_json::json!({
            "choices": [],
            "usage": {
                "completion_tokens": 42
            }
        }))
        .unwrap();
        acc.apply(&second).unwrap();
        let usage = acc.usage.as_ref().unwrap();
        assert_eq!(usage.input_tokens, Some(2000));
        assert_eq!(usage.output_tokens, Some(42));
        assert_eq!(usage.cached_input_tokens, Some(1200));
        assert_eq!(usage.cache_write_input_tokens, Some(500));
        assert_eq!(
            usage.cache_write_tokens_by_ttl.as_deref(),
            Some(&agent_contracts::CacheWriteTokensByTtl {
                ttl_30m_tokens: Some(500),
                ttl_12h_tokens: Some(0),
            })
        );
        assert!(!usage.cache_accounting_invalid);

        // Mismatched TTL bucket sum flags cache_accounting_invalid.
        let mut bad = StreamAccumulator::default();
        let bad_chunk: WireChunk = serde_json::from_value(serde_json::json!({
            "choices": [],
            "usage": {
                "prompt_tokens": 2000,
                "completion_tokens": 10,
                "prompt_tokens_details": {
                    "cached_tokens": 0,
                    "cache_write_tokens": 500,
                    "cache_write_tokens_details": {
                        "ttl_30m_tokens": 400,
                        "ttl_12h_tokens": 0
                    }
                }
            }
        }))
        .unwrap();
        bad.apply(&bad_chunk).unwrap();
        assert!(bad.usage.as_ref().unwrap().cache_accounting_invalid);
    }

    #[test]
    fn chat_one_id_bound_to_two_indexes_is_rejected() {
        let mut acc = StreamAccumulator::default();
        let first: WireChunk = serde_json::from_str(
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"fs.read","arguments":""}}]}}]}"#,
        )
        .unwrap();
        acc.apply(&first).unwrap();
        let second: WireChunk = serde_json::from_str(
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":1,"id":"c1","function":{"name":"fs.write","arguments":"{}"}}]}}]}"#,
        )
        .unwrap();
        let error = acc.apply(&second).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("is bound to index 0 and index 1"),
            "{error}"
        );
    }

    #[test]
    fn chat_length_finish_reason_arms_the_output_limit_flag() {
        let mut acc = StreamAccumulator::default();
        let chunk =
            parse_wire_chunk(r#"{"choices":[{"index":0,"delta":{},"finish_reason":"length"}]}"#)
                .unwrap()
                .unwrap();
        acc.apply(&chunk).unwrap();
        assert!(acc.take_output_limit());
        assert!(!acc.take_output_limit(), "the flag is take-once");
    }
}
