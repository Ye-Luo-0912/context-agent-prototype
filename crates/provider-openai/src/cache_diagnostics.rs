//! Adapter extraction at the actual reqwest body boundary. Comparison and
//! counters live in contracts and do not depend on an OpenAI model or endpoint.
use agent_contracts::{
    CACHE_DIAGNOSTIC_MAX_ITEMS, CacheDiagnosticAttempt, CacheFingerprintWriter, CacheInputItemKind,
    CacheReportedRejection, CacheWireComponents, CacheWireFingerprint, ContentDigest,
};
use reqwest::header::HeaderMap;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{self, Write as _};

use crate::gateway_session::{MAGPIE_SESSION_HEADER, OPENCODE_SESSION_HEADER};

fn digest(value: &impl Serialize) -> ContentDigest {
    let mut writer = CacheFingerprintWriter::default();
    // Callers hash JSON components and selected routing field bytes.
    serde_json::to_writer(&mut writer, value).expect("hash JSON component");
    writer.finish()
}

pub(crate) fn input_kinds(
    payload: &Value,
    request: &agent_contracts::ModelRequest,
) -> Vec<CacheInputItemKind> {
    use CacheInputItemKind as Kind;
    let Some(items) = payload
        .get("input")
        .or_else(|| payload.get("messages"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let turn_end = request.turn_message_range.as_ref().and_then(|range| {
        if payload.get("messages").is_some() && items.len() == request.messages.len() {
            Some(range.end)
        } else if payload.get("input").is_some() && range.end <= request.messages.len() {
            // In Responses API, earlier assistant tool/reasoning turns can
            // expand into multiple wire items, whereas the dynamic suffix
            // after `turn_message_range.end` (context, current state, focus)
            // consists of plain non-tool, non-replay messages rendered 1-to-1
            // at the tail of `input` (skipping empty content messages).
            let suffix = &request.messages[range.end..];
            let plain_suffix = suffix.iter().all(|message| {
                message.tool_calls.is_empty()
                    && message.tool_call_id.is_none()
                    && message.response_state.is_none()
            });
            if plain_suffix {
                let suffix_items = suffix
                    .iter()
                    .filter(|message| !message.content.is_empty())
                    .count();
                items.len().checked_sub(suffix_items)
            } else {
                None
            }
        } else {
            None
        }
    });
    items
        .iter()
        .take(CACHE_DIAGNOSTIC_MAX_ITEMS)
        .enumerate()
        .map(|(index, item)| {
            if turn_end.is_some_and(|end| index >= end) {
                return Kind::ContextOrCurrentState;
            }
            match (item["type"].as_str(), item["role"].as_str()) {
                (Some("function_call"), _) => Kind::ToolCall,
                (Some("function_call_output"), _) | (_, Some("tool")) => Kind::ToolResult,
                (_, Some("system" | "developer")) => Kind::Instruction,
                (_, Some("user")) => Kind::User,
                (_, Some("assistant")) if item.get("tool_calls").is_some() => Kind::ToolCall,
                (_, Some("assistant")) | (Some("reasoning"), _) => Kind::Assistant,
                _ => Kind::Other,
            }
        })
        .collect()
}

pub(crate) fn routing_digest(headers: &HeaderMap) -> Option<ContentDigest> {
    let magpie = headers
        .get(MAGPIE_SESSION_HEADER)
        .map(|value| value.as_bytes());
    let opencode = headers
        .get(OPENCODE_SESSION_HEADER)
        .map(|value| value.as_bytes());
    if magpie.is_none() && opencode.is_none() {
        return None;
    }
    Some(digest(&("gateway-routing.v1", magpie, opencode)))
}

pub(crate) fn capture(protocol: &str, body: &[u8], payload: &Value) -> CacheWireFingerprint {
    let input = payload
        .get("input")
        .or_else(|| payload.get("messages"))
        .unwrap_or(&Value::Null);
    let (input_digest, input_items, item_digests) = fingerprint_input(input);
    // Borrow fields. Never clone or retain prompt text for diagnostics.
    let settings: BTreeMap<_, _> = payload
        .as_object()
        .into_iter()
        .flat_map(|object| object.iter())
        .filter(|(key, _)| !matches!(key.as_str(), "input" | "messages" | "tools"))
        .collect();
    CacheWireFingerprint::capture(
        body,
        CacheWireComponents {
            format: ContentDigest::sha256_bytes(
                format!("openai-compatible-json-v1/{protocol}").as_bytes(),
            ),
            input: input_digest,
            tools: digest(&payload["tools"]),
            settings: digest(&settings),
            input_items,
            item_digests,
        },
    )
}

/// Serialize each JSON item once, preserving the exact compact array digest
/// and the existing bounded prefix of per-item digests used for comparison.
fn fingerprint_input(input: &Value) -> (ContentDigest, usize, Vec<ContentDigest>) {
    let Some(items) = input.as_array() else {
        return (digest(input), 0, Vec::new());
    };
    let mut whole = CacheFingerprintWriter::default();
    let mut pieces = Vec::with_capacity(items.len().min(CACHE_DIAGNOSTIC_MAX_ITEMS));
    whole.write_all(b"[").expect("hash array start");
    for (index, item) in items.iter().enumerate() {
        if index != 0 {
            whole.write_all(b",").expect("hash array separator");
        }
        if index < CACHE_DIAGNOSTIC_MAX_ITEMS {
            let mut pair = ItemFingerprint {
                whole: &mut whole,
                item: CacheFingerprintWriter::default(),
            };
            serde_json::to_writer(&mut pair, item).expect("hash input item");
            pieces.push(pair.item.finish());
        } else {
            serde_json::to_writer(&mut whole, item).expect("hash input item");
        }
    }
    whole.write_all(b"]").expect("hash array end");
    (whole.finish(), items.len(), pieces)
}

struct ItemFingerprint<'a> {
    whole: &'a mut CacheFingerprintWriter,
    item: CacheFingerprintWriter,
}

impl io::Write for ItemFingerprint<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.whole.write_all(bytes)?;
        self.item.write_all(bytes)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn rejected(attempt: &mut Option<CacheDiagnosticAttempt>, status: u16, body: &str) {
    if let Some(attempt) = attempt
        && let Some(reason) = crate::diagnostics::cache_rejection(status, body)
    {
        attempt.reported_rejection(match reason {
            crate::PromptCacheRejection::BreakpointUnsupportedByModel => {
                CacheReportedRejection::BreakpointsUnsupported
            }
            crate::PromptCacheRejection::OptionsUnsupportedByModel => {
                CacheReportedRejection::OptionsUnsupported
            }
        });
    }
}

#[cfg(test)]
mod tests;
