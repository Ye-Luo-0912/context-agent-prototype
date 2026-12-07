//! Pure OpenAI Responses streaming-wire mapping.
//!
//! The runtime still owns the prompt and current-turn frame. This adapter only
//! converts that bounded frame to Responses input items and converts SSE events
//! back to the provider-neutral model contract.

use std::collections::BTreeMap;

use agent_contracts::{
    AgentError, AgentResult, ModelChunk, ModelProtocolErrorKind, ModelUsage, ToolCall,
};
use serde_json::Value;

#[derive(Debug, Default)]
struct AccFunctionCall {
    /// User-facing call id from the item's `call_id` field.
    call_id: Option<String>,
    /// Routing identity from `item.id` / arguments event `item_id`. This is a
    /// different namespace from `call_id` and is only compared against itself.
    item_id: Option<String>,
    name: Option<String>,
    arguments: String,
    /// A terminal full-arguments snapshot beyond what the deltas assembled;
    /// used as an authoritative repair source only when the assembled text
    /// does not parse at finalize time.
    terminal_arguments: Option<String>,
    /// `output_item.done` received: the slot is sealed and no further
    /// non-terminal event may touch it.
    sealed: bool,
    /// `function_call_arguments.done` received: deltas must not follow.
    arguments_done: bool,
}

#[derive(Debug)]
pub struct ResponseStreamError {
    pub message: String,
    pub retryable: bool,
    pub kind: ResponseStreamErrorKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseStreamErrorKind {
    Transport,
    OutputLimit,
    Model,
}

/// Accumulates the small subset of Responses events the coding runtime owns:
/// assistant text, function calls, usage, and terminal provider errors.
#[derive(Debug, Default)]
pub struct ResponsesAccumulator {
    content: String,
    calls: BTreeMap<usize, AccFunctionCall>,
    /// `call_id` namespace bound to its output index, global to the whole
    /// response so one identity cannot be split across two calls.
    call_id_indexes: BTreeMap<String, usize>,
    /// `item_id` namespace bound to its output index, global to the whole
    /// response so one identity cannot be split across two calls.
    item_id_indexes: BTreeMap<String, usize>,
    usage: Option<ModelUsage>,
    terminal_error: Option<ResponseStreamError>,
    completed: bool,
    replay_items: BTreeMap<usize, Value>,
    phase: Option<String>,
}

impl ResponsesAccumulator {
    pub fn apply(&mut self, event: &Value) -> AgentResult<Vec<ModelChunk>> {
        let mut chunks = Vec::new();
        let event_type = required_string(event, "type", "Responses event")?;
        match event_type {
            "response.output_text.delta" => {
                let _ = output_index(event)?;
                let delta = required_string(event, "delta", event_type)?;
                if !delta.is_empty() {
                    self.content.push_str(delta);
                    chunks.push(ModelChunk::TextDelta {
                        delta: delta.to_string(),
                    });
                }
            }
            "response.output_item.added" | "response.output_item.done" => {
                let index = output_index(event)?;
                let item = required_object(event, "item", event_type)?;
                let item_type = required_string(item, "type", "Responses output item")?;
                if event_type == "response.output_item.done" {
                    if item_type == "message" {
                        if item
                            .get("role")
                            .and_then(Value::as_str)
                            .is_some_and(|role| role != "assistant")
                        {
                            return Err(malformed_event(
                                "provider output message is not assistant-owned",
                            ));
                        }
                        if let Some(phase) = optional_string(item, "phase", event_type)? {
                            if !matches!(phase, "commentary" | "final_answer") {
                                return Err(malformed_event("unknown assistant output phase"));
                            }
                            self.phase = Some(phase.to_string());
                        }
                    }
                    if matches!(item_type, "reasoning" | "message" | "function_call") {
                        self.replay_items.insert(index, item.clone());
                    }
                }
                if item_type == "function_call" {
                    let call_id = required_call_id(item, event_type)?;
                    let name = required_string(item, "name", event_type)?;
                    let is_terminal = event_type == "response.output_item.done";
                    let slot = self.calls.entry(index).or_default();
                    if !is_terminal && slot.sealed {
                        return Err(malformed_event(format!(
                            "{event_type} for output index {index} arrived after the item was done; provider re-opened a sealed call"
                        )));
                    }
                    bind_identities(
                        slot,
                        index,
                        call_id,
                        name,
                        event_type,
                        &mut self.call_id_indexes,
                    )?;
                    if let Some(item_id) = optional_string(item, "id", event_type)? {
                        bind_item_id(slot, index, item_id, event_type, &mut self.item_id_indexes)?;
                    }
                    if is_terminal {
                        slot.sealed = true;
                        slot.arguments_done = true;
                        apply_terminal_arguments(
                            slot,
                            index,
                            item,
                            "arguments",
                            event_type,
                            &mut chunks,
                        )?;
                    }
                }
            }
            "response.function_call_arguments.delta" => {
                let index = output_index(event)?;
                let item_id = required_argument_item_id(event, event_type)?;
                let delta = required_string(event, "delta", event_type)?;
                let slot = self.calls.entry(index).or_default();
                bind_item_id(slot, index, item_id, event_type, &mut self.item_id_indexes)?;
                if event.get("item_id").is_some()
                    && let Some(call_id) = optional_string(event, "call_id", event_type)?
                {
                    bind_call_id(slot, index, call_id, event_type, &mut self.call_id_indexes)?;
                }
                if !delta.is_empty() {
                    if slot.sealed || slot.arguments_done {
                        return Err(malformed_event(format!(
                            "{event_type} for output index {index} arrived after the arguments/item was done; provider ordered or repeated the call stream"
                        )));
                    }
                    let first = slot.arguments.is_empty();
                    slot.arguments.push_str(delta);
                    chunks.push(tool_delta(slot, delta.to_string(), first, index));
                }
            }
            "response.function_call_arguments.done" => {
                let index = output_index(event)?;
                let item_id = required_argument_item_id(event, event_type)?;
                let slot = self.calls.entry(index).or_default();
                bind_item_id(slot, index, item_id, event_type, &mut self.item_id_indexes)?;
                if event.get("item_id").is_some()
                    && let Some(call_id) = optional_string(event, "call_id", event_type)?
                {
                    bind_call_id(slot, index, call_id, event_type, &mut self.call_id_indexes)?;
                }
                // A conflicting name is a broken stream even when the slot is
                // already sealed: a terminal event must agree with the bound
                // identity or fail closed, never silently drop the name.
                if let Some(name) = optional_string(event, "name", event_type)?
                    && slot.name.as_deref().is_some_and(|bound| bound != name)
                {
                    return Err(malformed_event(format!(
                        "{event_type} for output index {index} bound name `{name}` but the slot is already `{}`",
                        slot.name.as_deref().unwrap_or_default()
                    )));
                }
                if let Some(name) = optional_string(event, "name", event_type)?
                    && slot.name.is_none()
                {
                    slot.name = Some(name.to_owned());
                }
                if slot.sealed {
                    // The item terminal already landed; this arguments
                    // terminal must be an idempotent duplicate snapshot.
                    apply_terminal_arguments(
                        slot,
                        index,
                        event,
                        "arguments",
                        event_type,
                        &mut chunks,
                    )?;
                    return Ok(chunks);
                }
                slot.arguments_done = true;
                apply_terminal_arguments(slot, index, event, "arguments", event_type, &mut chunks)?;
            }
            "response.completed" => {
                let response = required_object(event, "response", event_type)?;
                self.capture_usage(response)?;
                // Some endpoints supply complete output only in the terminal
                // snapshot. Feed missing items through the SAME identity and
                // schema checks; never invent a parallel parser authority.
                if let Some(items) = response.get("output").and_then(Value::as_array) {
                    for (index, item) in items.iter().enumerate() {
                        if !self.replay_items.contains_key(&index) {
                            self.apply(&serde_json::json!({
                                "type":"response.output_item.done", "output_index":index, "item":item
                            }))?;
                        }
                    }
                }
                self.completed = true;
            }
            "response.failed" | "response.incomplete" => {
                let response = required_object(event, "response", event_type)?;
                self.capture_usage(response)?;
                let incomplete = event_type == "response.incomplete";
                let message = if incomplete {
                    let details = required_object(response, "incomplete_details", event_type)?;
                    required_string(details, "reason", event_type)?
                } else {
                    let error = required_object(response, "error", event_type)?;
                    required_string(error, "message", event_type)?
                };
                let output_limit = response
                    .pointer("/incomplete_details/reason")
                    .and_then(Value::as_str)
                    == Some("max_output_tokens");
                self.terminal_error = Some(ResponseStreamError {
                    retryable: retryable_stream_error(response),
                    message: message.to_string(),
                    kind: if output_limit {
                        ResponseStreamErrorKind::OutputLimit
                    } else if incomplete {
                        ResponseStreamErrorKind::Model
                    } else {
                        ResponseStreamErrorKind::Transport
                    },
                });
            }
            "error" => {
                let error = match event.get("error") {
                    Some(value) if value.is_object() => value,
                    Some(_) => {
                        return Err(malformed_event(
                            "Responses error event field `error` must be an object",
                        ));
                    }
                    None => event,
                };
                let message = required_string(error, "message", event_type)?;
                self.terminal_error = Some(ResponseStreamError {
                    retryable: retryable_stream_error(error),
                    message: message.to_string(),
                    kind: ResponseStreamErrorKind::Transport,
                });
            }
            _ => {}
        }
        Ok(chunks)
    }

    fn capture_usage(&mut self, response: &Value) -> AgentResult<()> {
        let Some(usage) = response.get("usage") else {
            return Ok(());
        };
        if !usage.is_object() {
            return Err(malformed_event("Responses usage must be an object"));
        }
        validate_optional_u64(usage, "input_tokens", "Responses usage")?;
        validate_optional_u64(usage, "output_tokens", "Responses usage")?;
        // COST-6 (R2-10): some Responses-protocol gateways report DeepSeek-
        // style top-level cache counters; their shapes are validated too so
        // a malformed counter fails typed instead of being dropped.
        validate_optional_u64(usage, "prompt_cache_hit_tokens", "Responses usage")?;
        validate_optional_u64(usage, "prompt_cache_miss_tokens", "Responses usage")?;
        if let Some(details) = usage
            .get("input_tokens_details")
            .filter(|details| !details.is_null())
        {
            if !details.is_object() {
                return Err(malformed_event(
                    "Responses input_tokens_details must be an object",
                ));
            }
            validate_optional_u64(details, "cached_tokens", "Responses input_tokens_details")?;
            validate_optional_u64(
                details,
                "cache_write_tokens",
                "Responses input_tokens_details",
            )?;
            if let Some(write_details) = details
                .get("cache_write_tokens_details")
                .filter(|value| !value.is_null())
            {
                if !write_details.is_object() {
                    return Err(malformed_event(
                        "Responses cache_write_tokens_details must be an object",
                    ));
                }
                validate_optional_u64(
                    write_details,
                    "ttl_30m_tokens",
                    "Responses cache_write_tokens_details",
                )?;
                validate_optional_u64(
                    write_details,
                    "ttl_12h_tokens",
                    "Responses cache_write_tokens_details",
                )?;
            }
        }
        // COST-6 (R2-10): the same normalization as the Chat transport. The
        // cache READ prefers the details spelling and falls back to the
        // top-level hit counter; the WRITE is filled only by the explicit
        // details write counter; the top-level miss counter stays a miss.
        // Unreported counters stay None — never an invented zero.
        let details_cached_tokens = usage
            .pointer("/input_tokens_details/cached_tokens")
            .and_then(Value::as_u64);
        let top_level_cached_tokens = usage.get("prompt_cache_hit_tokens").and_then(Value::as_u64);
        let input_tokens = usage.get("input_tokens").and_then(Value::as_u64);
        let cache_read = crate::sse::observe_cache_read_value(usage, input_tokens, true);
        let cache_read_conflict = self
            .usage
            .as_ref()
            .and_then(|usage| usage.cache_read_conflict.clone())
            .or_else(|| {
                agent_contracts::CacheReadConflict::from_aliases(
                    details_cached_tokens,
                    top_level_cached_tokens,
                )
            });
        let previous = self.usage.as_ref();
        let previous_invalid = previous.is_some_and(|usage| usage.cache_accounting_invalid);
        let input_tokens = input_tokens.or_else(|| previous.and_then(|u| u.input_tokens));
        let output_tokens = usage
            .get("output_tokens")
            .and_then(Value::as_u64)
            .or_else(|| previous.and_then(|u| u.output_tokens));
        let cached_input_tokens = cache_read
            .tokens
            .or_else(|| previous.and_then(|u| u.cached_input_tokens));
        let cache_write_input_tokens = usage
            .pointer("/input_tokens_details/cache_write_tokens")
            .and_then(Value::as_u64)
            .or_else(|| previous.and_then(|u| u.cache_write_input_tokens));
        let cache_write_tokens_by_ttl = usage
            .pointer("/input_tokens_details/cache_write_tokens_details")
            .filter(|details| details.is_object())
            .map(|details| {
                Box::new(agent_contracts::CacheWriteTokensByTtl {
                    ttl_30m_tokens: details.get("ttl_30m_tokens").and_then(Value::as_u64),
                    ttl_12h_tokens: details.get("ttl_12h_tokens").and_then(Value::as_u64),
                })
            })
            .or_else(|| previous.and_then(|u| u.cache_write_tokens_by_ttl.clone()));
        let cache_miss_input_tokens = usage
            .get("prompt_cache_miss_tokens")
            .and_then(Value::as_u64)
            .or_else(|| previous.and_then(|u| u.cache_miss_input_tokens));
        let cache_write_invalid = crate::sse::cache_write_accounting_invalid(
            input_tokens,
            cached_input_tokens,
            cache_write_input_tokens,
            cache_write_tokens_by_ttl.as_deref(),
        );
        self.usage = Some(ModelUsage {
            input_tokens,
            output_tokens,
            cached_input_tokens,
            cache_write_input_tokens,
            cache_write_tokens_by_ttl,
            cache_accounting_invalid: previous_invalid
                || cache_read_conflict.is_some()
                || cache_read.invalid
                || cache_write_invalid,
            cache_read_conflict,
            cache_miss_input_tokens,
            ..Default::default()
        });
        Ok(())
    }

    pub fn take_terminal_error(&mut self) -> Option<ResponseStreamError> {
        self.terminal_error.take()
    }

    /// COST-7 (R3-12): the usage the provider reported so far, readable
    /// before finalize — a failing stream must not lose its evidence.
    pub fn usage(&self) -> Option<ModelUsage> {
        self.usage.clone()
    }

    pub fn is_completed(&self) -> bool {
        self.completed
    }

    pub fn finalize(self) -> AgentResult<(String, Vec<ToolCall>, ModelUsage)> {
        let calls = self
            .calls
            .into_iter()
            .map(|(index, slot)| {
                let arguments =
                    assemble_arguments(&slot.arguments, slot.terminal_arguments.as_deref(), index)?;
                let id = slot
                    .call_id
                    .clone()
                    .or_else(|| slot.item_id.clone())
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| {
                        malformed_event(format!(
                            "Responses tool call at output index {index} has no call identity"
                        ))
                    })?;
                let name = slot
                    .name
                    .clone()
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| {
                        malformed_event(format!(
                            "Responses tool call at output index {index} has no function name"
                        ))
                    })?;
                Ok(ToolCall {
                    id,
                    name,
                    arguments,
                })
            })
            .collect::<AgentResult<Vec<_>>>()?;
        Ok((self.content, calls, self.usage.unwrap_or_default()))
    }

    pub fn finalize_with_state(
        self,
        provider_key: String,
    ) -> AgentResult<agent_contracts::ModelOutput> {
        let mut items: Vec<Value> = self.replay_items.values().cloned().collect();
        let phase = self.phase.clone();
        let has_reasoning = items.iter().any(|item| item["type"] == "reasoning");
        let (mut content, calls, usage) = self.finalize()?;
        if content.is_empty() {
            for part in items
                .iter()
                .filter(|item| item["type"] == "message")
                .filter_map(|item| item["content"].as_array())
                .flatten()
                .filter_map(public_text_part)
            {
                content.push_str(part);
            }
        }
        let text_mismatch =
            has_public_replay_message(&items) && !public_replay_text_matches(&items, &content);
        // The delivered, validated call is authoritative for what Core can
        // execute. A contradictory terminal snapshot cannot be replayed as if
        // that different invocation had executed.
        let mut mismatch = false;
        for item in &mut items {
            if item["type"] != "function_call" {
                continue;
            }
            let matching = calls.iter().find(|call| item["call_id"] == call.id);
            if let Some(call) = matching {
                let raw_args = item["arguments"]
                    .as_str()
                    .and_then(|s| agent_contracts::parse_arguments_strict(s).ok());
                mismatch |= raw_args.as_ref() != Some(&call.arguments) || item["name"] != call.name;
            } else {
                mismatch = true;
            }
        }
        for call in &calls {
            if !items
                .iter()
                .any(|item| item["type"] == "function_call" && item["call_id"] == call.id)
            {
                items.push(
                    serde_json::json!({"type":"function_call", "call_id":call.id,
                    "name":call.name, "arguments":call.arguments.to_string()}),
                );
            }
        }
        let response_state = (has_reasoning || phase.is_some())
            .then(|| {
                agent_contracts::ModelResponseState {
                    protocol: "openai.responses.v1".into(),
                    provider_key,
                    items,
                    estimated_input_tokens: usage.output_tokens,
                    phase,
                    omitted_reason: None,
                }
                .bounded()
            })
            .map(|state| {
                if mismatch {
                    state.omit("terminal_items_disagree_with_delivered_calls")
                } else if text_mismatch {
                    state.omit("terminal_items_disagree_with_public_text")
                } else {
                    state
                }
            });
        Ok(agent_contracts::ModelOutput {
            content,
            tool_calls: calls,
            usage,
            response_state,
        })
    }
}

fn public_text_part(part: &Value) -> Option<&str> {
    if part["type"] == "output_text" {
        part["text"].as_str()
    } else {
        None
    }
}

pub(crate) fn has_public_replay_message(items: &[Value]) -> bool {
    items.iter().any(|item| item["type"] == "message")
}

/// Keep the bytes streamed to the application and the assistant text in a
/// retained provider snapshot coherent. Ignore any non-text reasoning or
/// functions, and require complete, ordered public message content.
pub(crate) fn public_replay_text_matches(items: &[Value], mut remaining: &str) -> bool {
    for item in items.iter().filter(|item| item["type"] == "message") {
        let Some(parts) = item["content"].as_array() else {
            return false;
        };
        for part in parts {
            let Some(rest) = public_text_part(part).and_then(|text| remaining.strip_prefix(text))
            else {
                return false;
            };
            remaining = rest;
        }
    }
    remaining.is_empty()
}

fn malformed_event(message: impl Into<String>) -> AgentError {
    AgentError::ModelProtocol {
        kind: ModelProtocolErrorKind::MalformedEvent,
        message: message.into(),
    }
}

/// Reject an identity contradiction: every event that names a call already
/// bound to a different id for the same output index is a broken stream, and
/// one call id can never be bound to two different output indexes.
fn bind_call_id(
    slot: &mut AccFunctionCall,
    index: usize,
    call_id: &str,
    event_type: &str,
    owners: &mut BTreeMap<String, usize>,
) -> AgentResult<()> {
    if let Some(owner) = owners.get(call_id).copied()
        && owner != index
    {
        return Err(malformed_event(format!(
            "{event_type} bound call id `{call_id}` to output index {index}, but that id is already the call id of output index {owner}"
        )));
    }
    if slot
        .call_id
        .as_deref()
        .is_some_and(|bound| bound != call_id)
    {
        return Err(malformed_event(format!(
            "{event_type} for output index {index} bound call id `{call_id}` but the slot is already `{}`",
            slot.call_id.as_deref().unwrap_or_default()
        )));
    }
    if slot.call_id.is_none() {
        slot.call_id = Some(call_id.to_owned());
        owners.insert(call_id.to_owned(), index);
    }
    Ok(())
}

/// Bind the item/routing identity of a slot, rejecting a contradiction with
/// any item id already bound to that output index or to another index.
fn bind_item_id(
    slot: &mut AccFunctionCall,
    index: usize,
    item_id: &str,
    event_type: &str,
    owners: &mut BTreeMap<String, usize>,
) -> AgentResult<()> {
    if let Some(owner) = owners.get(item_id).copied()
        && owner != index
    {
        return Err(malformed_event(format!(
            "{event_type} bound item id `{item_id}` to output index {index}, but that id is already the item id of output index {owner}"
        )));
    }
    if slot
        .item_id
        .as_deref()
        .is_some_and(|bound| bound != item_id)
    {
        return Err(malformed_event(format!(
            "{event_type} for output index {index} bound item id `{item_id}` but the slot is already `{}`",
            slot.item_id.as_deref().unwrap_or_default()
        )));
    }
    if slot.item_id.is_none() {
        slot.item_id = Some(item_id.to_owned());
        owners.insert(item_id.to_owned(), index);
    }
    Ok(())
}

/// Bind an id/name pair for an output index, rejecting a contradiction with
/// anything already bound to that slot.
fn bind_identities(
    slot: &mut AccFunctionCall,
    index: usize,
    call_id: &str,
    name: &str,
    event_type: &str,
    owners: &mut BTreeMap<String, usize>,
) -> AgentResult<()> {
    bind_call_id(slot, index, call_id, event_type, owners)?;
    if slot.call_id.is_none() {
        slot.call_id = Some(call_id.to_owned());
    }
    if slot.name.as_deref().is_some_and(|bound| bound != name) {
        return Err(malformed_event(format!(
            "{event_type} for output index {index} bound name `{name}` but the slot is already `{}`",
            slot.name.as_deref().unwrap_or_default()
        )));
    }
    if slot.name.is_none() {
        slot.name = Some(name.to_owned());
    }
    Ok(())
}

/// Order a terminal full-arguments snapshot into the slot. Assembled deltas
/// stay authoritative while they parse; the snapshot is kept as a repair
/// candidate and only seeds directly when nothing was assembled, so a
/// provider that never streams deltas still yields the call. A repeated
/// terminal snapshot must be byte-identical (idempotent) or the stream is
/// broken: two different authoritative argument bodies cannot both be true.
fn apply_terminal_arguments(
    slot: &mut AccFunctionCall,
    index: usize,
    source: &Value,
    field: &str,
    event_type: &str,
    chunks: &mut Vec<ModelChunk>,
) -> AgentResult<()> {
    let arguments = required_string(source, field, event_type)?;
    if slot.terminal_arguments.as_deref() == Some(arguments) {
        return Ok(());
    }
    if slot.terminal_arguments.is_some() {
        return Err(malformed_event(format!(
            "{event_type} for output index {index} carries arguments that conflict with the earlier terminal snapshot"
        )));
    }
    slot.terminal_arguments = Some(arguments.to_string());
    if slot.arguments.is_empty() && !arguments.is_empty() {
        slot.arguments.push_str(arguments);
        chunks.push(tool_delta(slot, arguments.to_string(), true, index));
    }
    Ok(())
}

/// The assembled deltas parse, or the authoritative terminal snapshot does,
/// or the call is a typed failure. The terminal snapshot only rescues an
/// assembly the provider itself cut short; it never overrides live deltas.
/// When both parse, they must describe the same arguments: a different
/// terminal body is a broken stream, not a silent winner. Parsing is strict:
/// duplicate object keys and unbounded documents fail.
fn assemble_arguments(
    assembled: &str,
    terminal: Option<&str>,
    index: usize,
) -> Result<Value, AgentError> {
    if let Ok(value) = agent_contracts::parse_arguments_strict(assembled) {
        return match terminal.filter(|snapshot| !snapshot.is_empty()) {
            Some(snapshot) => match agent_contracts::parse_arguments_strict(snapshot) {
                Ok(terminal_value) if terminal_value == value => Ok(value),
                Ok(_) => Err(malformed_event(format!(
                    "Responses tool call at output index {index} assembled from deltas differs from its terminal arguments snapshot"
                ))),
                Err(_) => Ok(value),
            },
            None => Ok(value),
        };
    }
    match terminal.filter(|snapshot| !snapshot.is_empty()) {
        Some(snapshot) => agent_contracts::parse_arguments_strict(snapshot).map_err(|error| {
            AgentError::ModelProtocol {
                kind: ModelProtocolErrorKind::MalformedToolCall,
                message: format!(
                    "Responses tool call at output index {index} has incomplete or invalid arguments: {error}"
                ),
            }
        }),
        None => Err(AgentError::ModelProtocol {
            kind: ModelProtocolErrorKind::MalformedToolCall,
            message: format!(
                "Responses tool call at output index {index} has incomplete or invalid arguments"
            ),
        }),
    }
}

fn required_object<'a>(value: &'a Value, field: &str, event_type: &str) -> AgentResult<&'a Value> {
    let field_value = value
        .get(field)
        .ok_or_else(|| malformed_event(format!("{event_type} requires object field `{field}`")))?;
    if !field_value.is_object() {
        return Err(malformed_event(format!(
            "{event_type} requires object field `{field}`"
        )));
    }
    Ok(field_value)
}

fn required_string<'a>(value: &'a Value, field: &str, event_type: &str) -> AgentResult<&'a str> {
    value
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| malformed_event(format!("{event_type} requires string field `{field}`")))
}

fn optional_string<'a>(
    value: &'a Value,
    field: &str,
    event_type: &str,
) -> AgentResult<Option<&'a str>> {
    match value.get(field) {
        None => Ok(None),
        Some(value) => value.as_str().map(Some).ok_or_else(|| {
            malformed_event(format!("{event_type} field `{field}` must be a string"))
        }),
    }
}

fn required_argument_item_id<'a>(value: &'a Value, event_type: &str) -> AgentResult<&'a str> {
    // Argument events route by item_id. A gateway may additionally include
    // call_id, but that is a separate identity, validated against its own slot.
    // Keep the existing identifier fallback for legacy events without item_id.
    if let Some(item_id) = optional_string(value, "item_id", event_type)? {
        return Ok(item_id);
    }
    required_call_id(value, event_type)
}

fn required_call_id<'a>(value: &'a Value, event_type: &str) -> AgentResult<&'a str> {
    if let Some(call_id) = optional_string(value, "call_id", event_type)? {
        return Ok(call_id);
    }
    if let Some(item_id) = optional_string(value, "item_id", event_type)? {
        return Ok(item_id);
    }
    if let Some(id) = optional_string(value, "id", event_type)? {
        return Ok(id);
    }
    Err(malformed_event(format!(
        "{event_type} requires a string call identifier"
    )))
}

fn validate_optional_u64(value: &Value, field: &str, owner: &str) -> AgentResult<()> {
    if value
        .get(field)
        .is_some_and(|value| !value.is_null() && value.as_u64().is_none())
    {
        return Err(malformed_event(format!(
            "{owner} field `{field}` must be an unsigned integer"
        )));
    }
    Ok(())
}

fn output_index(event: &Value) -> AgentResult<usize> {
    let index = event
        .get("output_index")
        .and_then(Value::as_u64)
        .ok_or_else(|| malformed_event("Responses event requires unsigned `output_index`"))?;
    usize::try_from(index)
        .map_err(|_| malformed_event("Responses event `output_index` exceeds platform bounds"))
}

fn tool_delta(
    slot: &AccFunctionCall,
    arguments_delta: String,
    include_name: bool,
    index: usize,
) -> ModelChunk {
    ModelChunk::ToolCallDelta {
        call_id: slot
            .call_id
            .clone()
            .or_else(|| slot.item_id.clone())
            .unwrap_or_else(|| format!("call-{index}")),
        name: include_name.then(|| slot.name.clone()).flatten(),
        arguments_delta,
    }
}

fn retryable_stream_error(value: &Value) -> bool {
    let code = value
        .get("code")
        .and_then(Value::as_str)
        .or_else(|| value.pointer("/error/code").and_then(Value::as_str))
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(
        code.as_str(),
        "server_error"
            | "internal_server_error"
            | "server_is_overloaded"
            | "rate_limit_exceeded"
            | "upstream_network_error"
            | "timeout"
            | "request_timeout"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_reasoning_items_keep_complete_group_with_reported_planning_estimate() {
        let mut items=(0..51).map(|index| serde_json::json!({"type":"reasoning","id":format!("synthetic-{index}"),"summary":[],"encrypted_content":"x".repeat(8440)})).collect::<Vec<_>>();
        items.push(serde_json::json!({"type":"function_call","call_id":"call-many","name":"fs_read","arguments":"{\"path\":\"source.txt\"}"}));
        let mut stream = ResponsesAccumulator::default();
        stream.apply(&serde_json::json!({"type":"response.completed","response":{"output":items,"usage":{"input_tokens":23128,"output_tokens":26472}}})).unwrap();
        let output = stream.finalize_with_state("local-profile".into()).unwrap();
        let state = output.response_state.unwrap();
        assert_eq!(state.items.len(), 52);
        assert!(state.omitted_reason.is_none());
        assert_eq!(state.estimated_input_tokens, Some(26472));
        assert!(serde_json::to_vec(&state.items).unwrap().len() > 400000);
        assert_eq!(state.prompt_tokens(), 26472);
        assert_eq!(output.tool_calls[0].id, "call-many");
    }

    #[test]
    fn terminal_only_snapshot_keeps_public_phase_and_opaque_items_in_order() {
        let mut stream = ResponsesAccumulator::default();
        stream.apply(&serde_json::json!({"type":"response.completed","response":{"output":[
            {"type":"reasoning","summary":[],"encrypted_content":"local-opaque"},
            {"type":"message","role":"assistant","phase":"commentary","content":[{"type":"output_text","text":"public plan"}]},
            {"type":"function_call","call_id":"call-local","name":"fs_read","arguments":"{\"path\":\"source.txt\"}"}
        ],"usage":{"input_tokens":10,"output_tokens":20}}})).unwrap();
        let output = stream.finalize_with_state("local-profile".into()).unwrap();
        assert_eq!(output.content, "public plan");
        assert_eq!(output.tool_calls[0].id, "call-local");
        let state = output.response_state.unwrap();
        assert!(state.is_commentary());
        assert_eq!(state.items[0]["type"], "reasoning");
        assert_eq!(state.items[2]["call_id"], "call-local");
        assert_eq!(output.usage.output_tokens, Some(20));
    }

    #[test]
    fn streamed_public_text_controls_terminal_snapshot_replay() {
        for (terminal_parts, omitted) in [
            (vec!["Reading ", "blue"], false),
            (vec!["Reading amber"], true),
            (vec!["Reading"], true),
        ] {
            let mut stream = ResponsesAccumulator::default();
            for delta in ["Read", "ing blue"] {
                assert!(matches!(
                    stream
                        .apply(&json!({"type":"response.output_text.delta","output_index":0,"delta":delta}))
                        .unwrap()
                        .as_slice(),
                    [ModelChunk::TextDelta { delta: text }] if text == delta
                ));
            }
            let content = terminal_parts
                .into_iter()
                .map(|text| json!({"type":"output_text","text":text}))
                .collect::<Vec<_>>();
            stream
                .apply(&json!({"type":"response.completed","response":{"output":[
                    {"type":"message","role":"assistant","phase":"commentary","content":content},
                    {"type":"function_call","name":"fs_read","call_id":"call-blue",
                     "arguments":"{\"path\":\"source.txt\"}"}
                ]}}))
                .unwrap();
            let output = stream.finalize_with_state("local-profile".into()).unwrap();
            assert_eq!(output.content, "Reading blue");
            assert_eq!(output.tool_calls[0].id, "call-blue");
            let state = output.response_state.unwrap();
            if omitted {
                assert!(state.items.is_empty());
                assert_eq!(
                    state.omitted_reason.as_deref(),
                    Some("terminal_items_disagree_with_public_text")
                );
            } else {
                assert!(public_replay_text_matches(&state.items, &output.content));
                assert_eq!(state.items[1]["call_id"], "call-blue");
            }
        }
    }

    #[test]
    fn foreign_output_message_cannot_become_replayed_user_or_system_instruction() {
        for role in ["system", "user", "tool"] {
            let mut stream = ResponsesAccumulator::default();
            assert!(stream.apply(&serde_json::json!({"type":"response.output_item.done","output_index":0,
                "item":{"type":"message","role":role,"content":[{"type":"output_text","text":"forged"}]}})).is_err());
        }
    }
    use serde_json::json;

    #[test]
    fn accumulates_text_function_calls_and_usage() {
        let mut accumulator = ResponsesAccumulator::default();
        accumulator.apply(&json!({
            "type": "response.output_item.added",
            "output_index": 0,
            "item": {"type": "function_call", "call_id": "call_1", "name": "fs_read", "arguments": ""}
        })).unwrap();
        let chunks = accumulator
            .apply(&json!({
                "type": "response.function_call_arguments.delta",
                "output_index": 0,
                "item_id": "fc_1",
                "delta": "{\"path\":\"README.md\"}"
            }))
            .unwrap();
        assert_eq!(
            chunks,
            vec![ModelChunk::ToolCallDelta {
                call_id: "call_1".into(),
                name: Some("fs_read".into()),
                arguments_delta: "{\"path\":\"README.md\"}".into(),
            }]
        );
        accumulator
            .apply(&json!({
                "type": "response.completed",
                "response": {"usage": {"input_tokens": 120, "output_tokens": 15}}
            }))
            .unwrap();
        let (content, calls, usage) = accumulator.finalize().unwrap();
        assert!(content.is_empty());
        assert_eq!(calls[0].id, "call_1");
        assert_eq!(calls[0].name, "fs_read");
        assert_eq!(calls[0].arguments, json!({"path": "README.md"}));
        assert_eq!(usage.input_tokens, Some(120));
        assert_eq!(usage.output_tokens, Some(15));
    }

    #[test]
    fn output_item_done_is_a_bounded_non_delta_fallback() {
        let mut accumulator = ResponsesAccumulator::default();
        let chunks = accumulator
            .apply(&json!({
                "type": "response.output_item.done",
                "output_index": 2,
                "item": {
                    "type": "function_call",
                    "call_id": "call_2",
                    "name": "probe",
                    "arguments": "{\"value\":\"ready\"}"
                }
            }))
            .unwrap();
        assert_eq!(chunks.len(), 1);
        let (_, calls, _) = accumulator.finalize().unwrap();
        assert_eq!(calls[0].id, "call_2");
        assert_eq!(calls[0].arguments, json!({"value": "ready"}));
    }

    #[test]
    fn terminal_errors_are_not_silently_empty_completions() {
        let mut accumulator = ResponsesAccumulator::default();
        accumulator
            .apply(&json!({
                "type": "error",
                "error": {"code": "upstream_network_error", "message": "link dropped"}
            }))
            .unwrap();
        let error = accumulator.take_terminal_error().unwrap();
        assert!(error.retryable);
        assert_eq!(error.message, "link dropped");
        assert_eq!(error.kind, ResponseStreamErrorKind::Transport);
    }

    #[test]
    fn overloaded_server_error_is_retryable_without_reclassifying_quota() {
        for (code, retryable) in [
            ("server_is_overloaded", true),
            ("insufficient_quota", false),
            ("project_spend_limit_exceeded", false),
            ("invalid_api_key", false),
        ] {
            let mut accumulator = ResponsesAccumulator::default();
            accumulator
                .apply(&json!({"type":"error", "code":code,
                "message":"Our servers are currently overloaded. Please try again later."}))
                .unwrap();
            assert_eq!(
                accumulator.take_terminal_error().unwrap().retryable,
                retryable,
                "{code}"
            );
        }
    }

    #[test]
    fn request_timeout_is_retryable_without_reclassifying_auth_or_quota() {
        for (code, expected) in [
            ("request_timeout", true),
            ("invalid_api_key", false),
            ("context_length_exceeded", false),
            ("insufficient_quota", false),
        ] {
            let mut accumulator = ResponsesAccumulator::default();
            accumulator
                .apply(&json!({
                    "type": "error", "code": code,
                    "message": "stream disconnected before completion: stream closed before response.completed"
                }))
                .unwrap();
            assert_eq!(
                accumulator.take_terminal_error().unwrap().retryable,
                expected,
                "{code}"
            );
        }
    }

    #[test]
    fn max_output_tokens_is_a_model_limit_not_a_transport_outage() {
        let mut accumulator = ResponsesAccumulator::default();
        accumulator
            .apply(&json!({
                "type": "response.incomplete",
                "response": {
                    "incomplete_details": {"reason": "max_output_tokens"},
                    "usage": {"input_tokens": 120, "output_tokens": 4096}
                }
            }))
            .unwrap();
        let error = accumulator.take_terminal_error().unwrap();
        assert!(!error.retryable);
        assert_eq!(error.message, "max_output_tokens");
        assert_eq!(error.kind, ResponseStreamErrorKind::OutputLimit);
    }

    #[test]
    fn other_incomplete_reasons_are_model_outcomes() {
        let mut accumulator = ResponsesAccumulator::default();
        accumulator
            .apply(&json!({
                "type": "response.incomplete",
                "response": {"incomplete_details": {"reason": "content_filter"}}
            }))
            .unwrap();
        let error = accumulator.take_terminal_error().unwrap();
        assert!(!error.retryable);
        assert_eq!(error.kind, ResponseStreamErrorKind::Model);
    }

    #[test]
    fn incomplete_function_arguments_are_a_typed_protocol_error() {
        let mut accumulator = ResponsesAccumulator::default();
        accumulator
            .apply(&json!({
                "type": "response.output_item.added",
                "output_index": 4,
                "item": {
                    "type": "function_call",
                    "call_id": "call_4",
                    "name": "fs_read",
                    "arguments": "{\"path\":"
                }
            }))
            .unwrap();
        let error = accumulator.finalize().unwrap_err();
        assert!(matches!(
            error,
            AgentError::ModelProtocol {
                kind: ModelProtocolErrorKind::MalformedToolCall,
                ..
            }
        ));
    }

    #[test]
    fn unknown_well_formed_extension_event_is_ignored() {
        let mut accumulator = ResponsesAccumulator::default();
        assert!(
            accumulator
                .apply(&json!({"type": "response.vendor_extension", "value": 7}))
                .unwrap()
                .is_empty()
        );
        let (content, calls, usage) = accumulator.finalize().unwrap();
        assert!(content.is_empty());
        assert!(calls.is_empty());
        assert_eq!(usage.input_tokens, None);
        assert_eq!(usage.output_tokens, None);
        assert_eq!(usage.attempts, 0);
    }

    #[test]
    fn known_events_require_output_index_and_typed_fields() {
        let mut accumulator = ResponsesAccumulator::default();
        for event in [
            json!({
                "type": "response.output_text.delta",
                "delta": "missing index"
            }),
            json!({
                "type": "response.output_text.delta",
                "output_index": "zero",
                "delta": "wrong index type"
            }),
            json!({
                "type": "response.function_call_arguments.delta",
                "output_index": 0,
                "item_id": "fc_1",
                "delta": {"not": "a string"}
            }),
        ] {
            let error = accumulator.apply(&event).unwrap_err();
            assert!(matches!(
                error,
                AgentError::ModelProtocol {
                    kind: ModelProtocolErrorKind::MalformedEvent,
                    ..
                }
            ));
        }
    }

    #[test]
    fn known_terminal_events_require_their_response_shape() {
        let mut accumulator = ResponsesAccumulator::default();
        let error = accumulator
            .apply(&json!({"type": "response.completed"}))
            .unwrap_err();
        assert!(matches!(
            error,
            AgentError::ModelProtocol {
                kind: ModelProtocolErrorKind::MalformedEvent,
                ..
            }
        ));
        assert!(!accumulator.is_completed());

        accumulator
            .apply(&json!({
                "type": "response.completed",
                "response": {"usage": {"input_tokens": 1, "output_tokens": 2}}
            }))
            .unwrap();
        assert!(accumulator.is_completed());
    }

    #[test]
    fn missing_or_non_string_event_type_is_not_an_extension() {
        let mut accumulator = ResponsesAccumulator::default();
        for event in [json!({"value": 7}), json!({"type": 7})] {
            let error = accumulator.apply(&event).unwrap_err();
            assert!(matches!(
                error,
                AgentError::ModelProtocol {
                    kind: ModelProtocolErrorKind::MalformedEvent,
                    ..
                }
            ));
        }
    }

    /// COST-6 (R2-10): the normal Responses transport reads the explicitly
    /// reported cache-write counter — it is no longer visible only to the
    /// opt-in diagnostics.
    #[test]
    fn an_explicit_responses_write_counter_reaches_the_product_usage() {
        let mut accumulator = ResponsesAccumulator::default();
        accumulator
            .apply(&json!({
                "type": "response.completed",
                "response": {"usage": {
                    "input_tokens": 100,
                    "output_tokens": 5,
                    "input_tokens_details": {"cached_tokens": 30, "cache_write_tokens": 10}
                }}
            }))
            .unwrap();
        let (_, _, usage) = accumulator.finalize().unwrap();
        assert_eq!(usage.cached_input_tokens, Some(30));
        assert_eq!(usage.cache_write_input_tokens, Some(10));
        assert_eq!(usage.cache_miss_input_tokens, None);
    }

    /// COST-6 (R2-10): a Responses-protocol gateway reporting DeepSeek-style
    /// top-level counters gets the same normalization as Chat — hit feeds the
    /// read bucket as fallback, and the miss is never relabeled into a write.
    #[test]
    fn top_level_hit_and_miss_counters_are_read_and_miss_never_becomes_a_write() {
        let mut accumulator = ResponsesAccumulator::default();
        accumulator
            .apply(&json!({
                "type": "response.completed",
                "response": {"usage": {
                    "input_tokens": 100,
                    "output_tokens": 5,
                    "prompt_cache_hit_tokens": 80,
                    "prompt_cache_miss_tokens": 20
                }}
            }))
            .unwrap();
        let (_, _, usage) = accumulator.finalize().unwrap();
        assert_eq!(usage.cached_input_tokens, Some(80));
        assert_eq!(usage.cache_miss_input_tokens, Some(20));
        assert_eq!(usage.cache_write_input_tokens, None);
    }

    /// COST-6: partially reported counters keep the unreported halves None,
    /// and an illegal counter shape fails typed instead of being dropped.
    #[test]
    fn responses_cache_counter_shapes_fail_closed_or_stay_none() {
        let mut accumulator = ResponsesAccumulator::default();
        accumulator
            .apply(&json!({
                "type": "response.completed",
                "response": {"usage": {
                    "input_tokens": 100,
                    "output_tokens": 5,
                    "input_tokens_details": {"cache_write_tokens": 40}
                }}
            }))
            .unwrap();
        let (_, _, usage) = accumulator.finalize().unwrap();
        assert_eq!(usage.cache_write_input_tokens, Some(40));
        assert_eq!(usage.cached_input_tokens, None);
        assert_eq!(usage.cache_miss_input_tokens, None);

        let mut accumulator = ResponsesAccumulator::default();
        let error = accumulator
            .apply(&json!({
                "type": "response.completed",
                "response": {"usage": {"input_tokens": 100, "prompt_cache_miss_tokens": "many"}}
            }))
            .unwrap_err();
        assert!(matches!(
            error,
            AgentError::ModelProtocol {
                kind: ModelProtocolErrorKind::MalformedEvent,
                ..
            }
        ));
    }

    #[test]
    fn call_and_item_ids_are_distinct_namespaces_and_conflicts_are_rejected() {
        // The item carries `call_id` (call_1) while the arguments events
        // carry `item_id` (fc_1). Those namespaces never contradict each
        // other; a real contradiction inside one namespace is rejected.
        let mut accumulator = ResponsesAccumulator::default();
        accumulator
            .apply(&json!({
                "type": "response.output_item.added",
                "output_index": 0,
                "item": {
                    "id": "fc_1",
                    "type": "function_call",
                    "call_id": "call_1",
                    "name": "fs_read",
                    "arguments": ""
                }
            }))
            .unwrap();
        let error = accumulator
            .apply(&json!({
                "type": "response.output_item.added",
                "output_index": 0,
                "item": {
                    "id": "fc_1",
                    "type": "function_call",
                    "call_id": "call_2",
                    "name": "fs_read",
                    "arguments": ""
                }
            }))
            .unwrap_err();
        assert!(matches!(
            error,
            AgentError::ModelProtocol {
                kind: ModelProtocolErrorKind::MalformedEvent,
                ..
            }
        ));
        assert!(error.to_string().contains("call id `call_2`"));
    }

    #[test]
    fn deltas_after_the_item_is_done_are_rejected() {
        let mut accumulator = ResponsesAccumulator::default();
        accumulator
            .apply(&json!({
                "type": "response.output_item.added",
                "output_index": 0,
                "item": {"type": "function_call", "call_id": "call_1", "name": "fs_read", "arguments": ""}
            }))
            .unwrap();
        accumulator
            .apply(&json!({
                "type": "response.output_item.done",
                "output_index": 0,
                "item": {"type": "function_call", "call_id": "call_1", "name": "fs_read", "arguments": "{\"a\":1}"}
            }))
            .unwrap();
        let error = accumulator
            .apply(&json!({
                "type": "response.function_call_arguments.delta",
                "output_index": 0,
                "item_id": "fc_1",
                "delta": "{}"
            }))
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("after the arguments/item was done"),
            "{error}"
        );
    }

    #[test]
    fn terminal_snapshot_rescues_an_incomplete_delta_assembly() {
        // Deltas were cut mid-object; the terminal done event carries the
        // authoritative full arguments and finalize must use it.
        let mut accumulator = ResponsesAccumulator::default();
        accumulator
            .apply(&json!({
                "type": "response.output_item.added",
                "output_index": 0,
                "item": {"type": "function_call", "call_id": "call_1", "name": "fs_read", "arguments": ""}
            }))
            .unwrap();
        accumulator
            .apply(&json!({
                "type": "response.function_call_arguments.delta",
                "output_index": 0,
                "item_id": "fc_1",
                "delta": "{\"pa"
            }))
            .unwrap();
        accumulator
            .apply(&json!({
                "type": "response.function_call_arguments.done",
                "output_index": 0,
                "item_id": "fc_1",
                "arguments": "{\"path\":\"README.md\"}"
            }))
            .unwrap();
        accumulator
            .apply(&json!({
                "type": "response.completed",
                "response": {"usage": {"input_tokens": 1, "output_tokens": 2}}
            }))
            .unwrap();
        let (_, calls, _) = accumulator.finalize().unwrap();
        assert_eq!(calls[0].arguments, json!({"path": "README.md"}));
    }

    #[test]
    fn duplicate_terminal_events_are_idempotent_snapshots() {
        let mut accumulator = ResponsesAccumulator::default();
        for _ in 0..2 {
            accumulator
                .apply(&json!({
                    "type": "response.function_call_arguments.done",
                    "output_index": 0,
                    "item_id": "fc_1",
                    "name": "fs_read",
                    "arguments": "{}"
                }))
                .unwrap();
        }
        let (_, calls, _) = accumulator.finalize().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "fc_1");
        assert_eq!(calls[0].arguments, json!({}));
    }

    #[test]
    fn added_full_arguments_are_not_authoritative_until_a_terminal_event() {
        // `output_item.added` may hint at arguments but is not a terminal
        // snapshot; without deltas or a done event the call fails typed.
        let mut accumulator = ResponsesAccumulator::default();
        accumulator
            .apply(&json!({
                "type": "response.output_item.added",
                "output_index": 0,
                "item": {"type": "function_call", "call_id": "call_1", "name": "fs_read", "arguments": "{\"a\":1}"}
            }))
            .unwrap();
        let error = accumulator.finalize().unwrap_err();
        assert!(matches!(
            error,
            AgentError::ModelProtocol {
                kind: ModelProtocolErrorKind::MalformedToolCall,
                ..
            }
        ));
    }

    #[test]
    fn output_item_done_seals_the_slot_against_reopening() {
        // `output_item.done` seals the slot; a later `output_item.added` for
        // the same index is a reopened call and must fail closed.
        let mut accumulator = ResponsesAccumulator::default();
        accumulator
            .apply(&json!({
                "type": "response.output_item.done",
                "output_index": 0,
                "item": {"type": "function_call", "call_id": "call_1", "name": "fs_read", "arguments": "{\"a\":1}"}
            }))
            .unwrap();
        let error = accumulator
            .apply(&json!({
                "type": "response.output_item.added",
                "output_index": 0,
                "item": {"type": "function_call", "call_id": "call_2", "name": "fs_write", "arguments": ""}
            }))
            .unwrap_err();
        assert!(
            error.to_string().contains("re-opened a sealed call"),
            "{error}"
        );
    }

    #[test]
    fn arguments_done_name_conflict_is_rejected_not_ignored() {
        let mut accumulator = ResponsesAccumulator::default();
        accumulator
            .apply(&json!({
                "type": "response.output_item.added",
                "output_index": 0,
                "item": {"type": "function_call", "call_id": "call_1", "name": "fs_read", "arguments": ""}
            }))
            .unwrap();
        let error = accumulator
            .apply(&json!({
                "type": "response.function_call_arguments.done",
                "output_index": 0,
                "item_id": "fc_1",
                "name": "fs_write",
                "arguments": "{\"path\":\"README.md\"}"
            }))
            .unwrap_err();
        assert!(
            error.to_string().contains("bound name `fs_write`"),
            "{error}"
        );
    }

    #[test]
    fn replay_requires_a_strict_terminal_match_even_when_live_arguments_are_valid() {
        for (snapshot, keep_replay) in [
            (r#"{ "end":2, "path":"readme" }"#, true),
            (r#"{"path":"shadow","end":2,"path":"readme"}"#, false),
        ] {
            let mut accumulator = ResponsesAccumulator::default();
            let call_item = |args: &str| {
                json!({
                    "type":"function_call", "id":"fc1", "call_id":"call1",
                    "name":"fs_read", "arguments":args,
                })
            };
            accumulator
                .apply(&json!({
                    "type":"response.output_item.added", "output_index":1, "item":call_item("")
                }))
                .unwrap();
            accumulator.apply(&json!({
                "type":"response.function_call_arguments.delta", "output_index":1, "item_id":"fc1",
                "delta":r#"{"path":"readme","end":2}"#,
            })).unwrap();
            accumulator.apply(&json!({
                "type":"response.completed","response":{"output":[
                    {"type":"message","role":"assistant","phase":"commentary","content":[{"type":"output_text","text":"Reading"}]},
                    call_item(snapshot)
                ]}
            })).unwrap();
            let result = accumulator
                .finalize_with_state("fixture-provider".into())
                .unwrap();
            assert_eq!(result.tool_calls.len(), 1);
            assert_eq!(
                result.tool_calls[0].arguments,
                json!({"end":2,"path":"readme"})
            );
            let state = result.response_state.unwrap();
            if keep_replay {
                assert_eq!(state.items[1]["arguments"], snapshot);
                assert!(state.omitted_reason.is_none());
            } else {
                assert!(state.items.is_empty());
                assert_eq!(
                    state.omitted_reason.as_deref(),
                    Some("terminal_items_disagree_with_delivered_calls")
                );
            }
        }
    }

    #[test]
    fn assembled_deltas_that_contradict_the_terminal_snapshot_fail_closed() {
        let mut accumulator = ResponsesAccumulator::default();
        accumulator
            .apply(&json!({
                "type": "response.output_item.added",
                "output_index": 0,
                "item": {"type": "function_call", "call_id": "call_1", "name": "fs_read", "arguments": ""}
            }))
            .unwrap();
        accumulator
            .apply(&json!({
                "type": "response.function_call_arguments.delta",
                "output_index": 0,
                "item_id": "fc_1",
                "delta": "{\"a\":1}"
            }))
            .unwrap();
        accumulator
            .apply(&json!({
                "type": "response.function_call_arguments.done",
                "output_index": 0,
                "item_id": "fc_1",
                "arguments": "{\"b\":2}"
            }))
            .unwrap();
        let error = accumulator.finalize().unwrap_err();
        assert!(
            error
                .to_string()
                .contains("differs from its terminal arguments"),
            "{error}"
        );
    }

    #[test]
    fn conflicting_terminal_snapshots_are_rejected_not_silently_overridden() {
        let mut accumulator = ResponsesAccumulator::default();
        accumulator
            .apply(&json!({
                "type": "response.output_item.added",
                "output_index": 0,
                "item": {"type": "function_call", "call_id": "call_1", "name": "fs_read", "arguments": ""}
            }))
            .unwrap();
        accumulator
            .apply(&json!({
                "type": "response.function_call_arguments.done",
                "output_index": 0,
                "item_id": "fc_1",
                "name": "fs_read",
                "arguments": "{\"a\":1}"
            }))
            .unwrap();
        let error = accumulator
            .apply(&json!({
                "type": "response.output_item.done",
                "output_index": 0,
                "item": {"type": "function_call", "call_id": "call_1", "name": "fs_read", "arguments": "{\"b\":2}"}
            }))
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("conflict with the earlier terminal snapshot"),
            "{error}"
        );
    }

    #[test]
    fn identical_terminal_snapshots_are_idempotent_across_event_kinds() {
        // `arguments.done` then an `output_item.done` carrying the same full
        // arguments is a duplicate authoritative snapshot, not a conflict.
        let mut accumulator = ResponsesAccumulator::default();
        accumulator
            .apply(&json!({
                "type": "response.output_item.added",
                "output_index": 0,
                "item": {"type": "function_call", "call_id": "call_1", "name": "fs_read", "arguments": ""}
            }))
            .unwrap();
        accumulator
            .apply(&json!({
                "type": "response.function_call_arguments.done",
                "output_index": 0,
                "item_id": "fc_1",
                "name": "fs_read",
                "arguments": "{}"
            }))
            .unwrap();
        accumulator
            .apply(&json!({
                "type": "response.output_item.done",
                "output_index": 0,
                "item": {"type": "function_call", "call_id": "call_1", "name": "fs_read", "arguments": "{}"}
            }))
            .unwrap();
        let (_, calls, _) = accumulator.finalize().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].arguments, json!({}));
    }

    #[test]
    fn finalize_refuses_missing_name_without_synthesizing_one() {
        // Only an arguments delta arrived, so the slot has an item id but no
        // function name; finalize must not invent an empty name.
        let mut accumulator = ResponsesAccumulator::default();
        accumulator
            .apply(&json!({
                "type": "response.function_call_arguments.delta",
                "output_index": 0,
                "item_id": "fc_1",
                "delta": "{\"a\":1}"
            }))
            .unwrap();
        let error = accumulator.finalize().unwrap_err();
        assert!(error.to_string().contains("no function name"), "{error}");
    }

    #[test]
    fn one_call_id_bound_to_two_indexes_is_rejected() {
        let mut accumulator = ResponsesAccumulator::default();
        accumulator
            .apply(&json!({
                "type": "response.output_item.added",
                "output_index": 0,
                "item": {"type": "function_call", "call_id": "call_1", "name": "fs_read", "arguments": ""}
            }))
            .unwrap();
        let error = accumulator
            .apply(&json!({
                "type": "response.output_item.added",
                "output_index": 1,
                "item": {"type": "function_call", "call_id": "call_1", "name": "probe", "arguments": ""}
            }))
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("already the call id of output index 0"),
            "{error}"
        );
    }

    #[test]
    fn argument_events_keep_item_and_call_id_namespaces_separate() {
        let mut accumulator = ResponsesAccumulator::default();
        accumulator
            .apply(&json!({
                "type":"response.output_item.added", "output_index":1,
                "item":{"type":"function_call", "id":"fc_1", "call_id":"call_1",
                        "name":"fs_read", "arguments":""}
            }))
            .unwrap();
        for event in [
            json!({"type":"response.function_call_arguments.delta", "output_index":1,
                   "item_id":"fc_1", "call_id":"call_1", "delta":"{}"}),
            json!({"type":"response.function_call_arguments.done", "output_index":1,
                   "item_id":"fc_1", "call_id":"call_1", "arguments":"{}"}),
        ] {
            accumulator.apply(&event).unwrap();
        }
        let (_, calls, _) = accumulator.finalize().unwrap();
        assert_eq!(calls[0].id, "call_1");
        assert_eq!(calls[0].arguments, json!({}));
    }

    #[test]
    fn argument_events_reject_conflicting_call_id_even_with_correct_item_id() {
        for kind in [
            "response.function_call_arguments.delta",
            "response.function_call_arguments.done",
        ] {
            for call_id in [json!("other_call"), json!(12), Value::Null] {
                let mut accumulator = ResponsesAccumulator::default();
                accumulator
                    .apply(&json!({
                        "type":"response.output_item.added", "output_index":1,
                        "item":{"type":"function_call", "id":"fc_1", "call_id":"call_1",
                                "name":"fs_read", "arguments":""}
                    }))
                    .unwrap();
                let error = accumulator
                    .apply(&json!({
                        "type":kind, "output_index":1, "item_id":"fc_1", "call_id":call_id,
                        "delta":"{}", "arguments":"{}"
                    }))
                    .unwrap_err();
                assert!(
                    error.to_string().contains("call_id") || error.to_string().contains("call id"),
                    "{error}"
                );
            }
        }
    }

    #[test]
    fn argument_events_reject_conflicting_item_id_even_with_correct_call_id() {
        for kind in [
            "response.function_call_arguments.delta",
            "response.function_call_arguments.done",
        ] {
            let mut accumulator = ResponsesAccumulator::default();
            accumulator
                .apply(&json!({
                    "type":"response.output_item.added", "output_index":1,
                    "item":{"type":"function_call", "id":"fc_1", "call_id":"call_1",
                            "name":"fs_read", "arguments":""}
                }))
                .unwrap();
            let error = accumulator
                .apply(&json!({
                    "type":kind, "output_index":1, "item_id":"other_item", "call_id":"call_1",
                    "delta":"{}", "arguments":"{}"
                }))
                .unwrap_err();
            assert!(
                error.to_string().contains("bound item id `other_item`"),
                "{error}"
            );
        }
    }

    #[test]
    fn one_item_id_bound_to_two_indexes_is_rejected() {
        let mut accumulator = ResponsesAccumulator::default();
        accumulator
            .apply(&json!({
                "type": "response.function_call_arguments.delta",
                "output_index": 0,
                "item_id": "fc_1",
                "delta": "{\"a\":1}"
            }))
            .unwrap();
        let error = accumulator
            .apply(&json!({
                "type": "response.function_call_arguments.delta",
                "output_index": 1,
                "item_id": "fc_1",
                "delta": "{\"b\":2}"
            }))
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("already the item id of output index 0"),
            "{error}"
        );
    }

    #[test]
    fn cache_write_details_are_validated_and_conservation_mismatches_flag_invalid() {
        let mut bad_type = ResponsesAccumulator::default();
        let err = bad_type
            .apply(&json!({
                "type": "response.completed",
                "response": {
                    "status": "completed",
                    "usage": {
                        "input_tokens": 100,
                        "output_tokens": 5,
                        "input_tokens_details": {
                            "cache_write_tokens": 40,
                            "cache_write_tokens_details": "not-an-object"
                        }
                    }
                }
            }))
            .unwrap_err();
        assert!(
            err.to_string().contains("cache_write_tokens_details"),
            "{err}"
        );

        let mut bad_ttl = ResponsesAccumulator::default();
        let err = bad_ttl
            .apply(&json!({
                "type": "response.completed",
                "response": {
                    "status": "completed",
                    "usage": {
                        "input_tokens": 100,
                        "output_tokens": 5,
                        "input_tokens_details": {
                            "cache_write_tokens": 40,
                            "cache_write_tokens_details": { "ttl_30m_tokens": -1 }
                        }
                    }
                }
            }))
            .unwrap_err();
        assert!(err.to_string().contains("ttl_30m_tokens"), "{err}");

        // TTL buckets that do not sum to cache_write_tokens keep raw values and flag invalid.
        let mut mismatch = ResponsesAccumulator::default();
        mismatch
            .apply(&json!({
                "type": "response.completed",
                "response": {
                    "status": "completed",
                    "usage": {
                        "input_tokens": 100,
                        "output_tokens": 5,
                        "input_tokens_details": {
                            "cached_tokens": 20,
                            "cache_write_tokens": 40,
                            "cache_write_tokens_details": { "ttl_30m_tokens": 10, "ttl_12h_tokens": 10 }
                        }
                    }
                }
            }))
            .unwrap();
        let usage = mismatch.usage().unwrap();
        assert!(usage.cache_accounting_invalid);
        assert_eq!(usage.cache_write_input_tokens, Some(40));

        // read + write > input_tokens flags invalid.
        let mut overflow = ResponsesAccumulator::default();
        overflow
            .apply(&json!({
                "type": "response.completed",
                "response": {
                    "status": "completed",
                    "usage": {
                        "input_tokens": 100,
                        "output_tokens": 5,
                        "input_tokens_details": {
                            "cached_tokens": 70,
                            "cache_write_tokens": 50
                        }
                    }
                }
            }))
            .unwrap();
        assert!(overflow.usage().unwrap().cache_accounting_invalid);

        // Consistent read + write + TTL stays valid.
        let mut ok = ResponsesAccumulator::default();
        ok.apply(&json!({
            "type": "response.completed",
            "response": {
                "status": "completed",
                "usage": {
                    "input_tokens": 100,
                    "output_tokens": 5,
                    "input_tokens_details": {
                        "cached_tokens": 60,
                        "cache_write_tokens": 40,
                        "cache_write_tokens_details": { "ttl_30m_tokens": 30, "ttl_12h_tokens": 10 }
                    }
                }
            }
        }))
        .unwrap();
        assert!(!ok.usage().unwrap().cache_accounting_invalid);
    }
}
