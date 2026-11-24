//! Borrowed serialization views for local budget estimates. These views never
//! become provider requests; the original messages and opaque carriers stay intact.
use crate::{
    MAX_MODEL_RESPONSE_STATE_BYTES, ModelMessage, ModelResponseState, ModelRole, ToolCall,
};
use serde::{
    Serialize, Serializer,
    ser::{SerializeMap, SerializeSeq},
};
use serde_json::Value;

pub(super) fn response_state_prompt_tokens(state: &ModelResponseState) -> usize {
    let Some(estimate) = state.estimated_input_tokens else {
        return crate::tokens::approx_json_tokens(&state.items).unwrap_or(usize::MAX);
    };
    let public_floor =
        crate::tokens::approx_json_tokens(&PublicItems(&state.items)).unwrap_or(usize::MAX);
    public_floor.max(
        usize::try_from(estimate.min((MAX_MODEL_RESPONSE_STATE_BYTES as u64) * 4))
            .unwrap_or(MAX_MODEL_RESPONSE_STATE_BYTES * 4),
    )
}

struct PublicItems<'a>(&'a [Value]);
impl Serialize for PublicItems<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut sequence = serializer.serialize_seq(Some(self.0.len()))?;
        for item in self.0 {
            sequence.serialize_element(&PublicItem(item))?;
        }
        sequence.end()
    }
}
struct PublicItem<'a>(&'a Value);
impl Serialize for PublicItem<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let Some(object) = self.0.as_object()
            && object.get("type").and_then(Value::as_str) == Some("reasoning")
        {
            let mut map = serializer.serialize_map(Some(
                object.len() - usize::from(object.contains_key("encrypted_content")),
            ))?;
            for (key, value) in object {
                if key != "encrypted_content" {
                    map.serialize_entry(key, value)?;
                }
            }
            map.end()
        } else {
            self.0.serialize(serializer)
        }
    }
}

#[derive(Serialize)]
struct StateView<'a> {
    protocol: &'a str,
    provider_key: &'a str,
    items: &'a [Value],
    #[serde(skip_serializing_if = "Option::is_none")]
    estimated_input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    phase: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    omitted_reason: Option<&'a str>,
}
impl<'a> From<&'a ModelResponseState> for StateView<'a> {
    fn from(state: &'a ModelResponseState) -> Self {
        Self {
            protocol: &state.protocol,
            provider_key: &state.provider_key,
            items: if state.estimated_input_tokens.is_some() && !state.items.is_empty() {
                &[]
            } else {
                &state.items
            },
            estimated_input_tokens: state.estimated_input_tokens,
            phase: state.phase.as_deref(),
            omitted_reason: state.omitted_reason.as_deref(),
        }
    }
}
fn empty<T>(slice: &[T]) -> bool {
    slice.is_empty()
}
#[derive(Serialize)]
struct MessageView<'a> {
    role: &'a ModelRole,
    content: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<&'a str>,
    #[serde(skip_serializing_if = "empty")]
    tool_calls: &'a [ToolCall],
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    response_state: Option<StateView<'a>>,
}
impl<'a> From<&'a ModelMessage> for MessageView<'a> {
    fn from(message: &'a ModelMessage) -> Self {
        Self {
            role: &message.role,
            content: &message.content,
            name: message.name.as_deref(),
            tool_calls: &message.tool_calls,
            tool_call_id: message.tool_call_id.as_deref(),
            response_state: message.response_state.as_ref().map(StateView::from),
        }
    }
}
struct MessagesView<'a>(&'a [ModelMessage]);

pub(super) fn independent_message_units(
    message: &ModelMessage,
) -> Option<crate::tokens::TokenUnits> {
    if message.response_state.is_some() {
        return None;
    }
    crate::tokens::json_token_units(&MessageView::from(message)).ok()
}
impl Serialize for MessagesView<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut sequence = serializer.serialize_seq(Some(self.0.len()))?;
        for message in self.0 {
            sequence.serialize_element(&MessageView::from(message))?;
        }
        sequence.end()
    }
}

/// Preserve the existing public framing plus provider continuation estimate,
/// without cloning or serializing the discounted ciphertext. Unknown estimates
/// still price the full serialized carrier, and public arguments keep their floor.
pub fn model_messages_prompt_tokens(messages: &[ModelMessage]) -> usize {
    let continuation = messages
        .iter()
        .filter_map(|message| message.response_state.as_ref())
        .filter(|state| state.estimated_input_tokens.is_some() && !state.items.is_empty())
        .fold(0usize, |sum, state| {
            sum.saturating_add(response_state_prompt_tokens(state))
        });
    crate::tokens::approx_json_tokens(&MessagesView(messages))
        .unwrap_or(usize::MAX)
        .saturating_add(continuation)
}

#[cfg(test)]
#[path = "model_budget/tests.rs"]
mod tests;
