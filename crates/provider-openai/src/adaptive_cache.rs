//! Explicit opt-in cache preparation after all provider rendering decisions.
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::sync::Arc;

use agent_contracts::{
    AgentError, AgentResult, CacheFingerprintWriter, CachePrefix, CachePreparedView, ContentDigest,
    ModelRequest, PreparedPromptCache, PromptCachePolicy, PromptCacheSession,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    OpenAiPromptCacheMode, OpenAiProtocol, OpenAiProvider, ToolNameCodec,
    build_responses_wire_mapped, place_declared_breakpoint, responses_provider_key,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenAiAdaptiveCacheConfig {
    pub policy: PromptCachePolicy,
    /// Independent confirmed capability. False omits the routing extension.
    pub routing_key_confirmed: bool,
}

pub(super) struct RenderedMessage {
    pub end: usize,
    pub public_replay: bool,
}

/// Called only for items already accepted by the real replay renderer,
/// including its provider identity, call ID, name and argument checks.
/// Unknown extensions and non-text blocks stay behind the cache boundary.
pub(super) fn is_public_replay(items: &[Value], mut public_text: &str) -> bool {
    for item in items {
        let Some(fields) = item.as_object() else {
            return false;
        };
        if fields
            .get("status")
            .is_some_and(|status| status != "completed")
        {
            return false;
        }
        match item["type"].as_str() {
            Some("function_call")
                if fields.iter().all(|(k, v)| {
                    matches!(
                        k.as_str(),
                        "type" | "id" | "status" | "call_id" | "name" | "arguments"
                    ) && v.is_string()
                }) => {}
            Some("message")
                if item["role"] == "assistant"
                    && fields.get("phase").is_none_or(|phase| {
                        matches!(phase.as_str(), Some("commentary" | "final_answer"))
                    })
                    && fields.iter().all(|(k, v)| {
                        k == "content"
                            || matches!(k.as_str(), "type" | "id" | "status" | "role" | "phase")
                                && v.is_string()
                    }) =>
            {
                let Some(blocks) = item["content"].as_array() else {
                    return false;
                };
                for block in blocks {
                    if block["type"] != "output_text"
                        || !block.as_object().is_some_and(|fields| {
                            fields.iter().all(|(k, v)| match k.as_str() {
                                "type" | "text" => v.is_string(),
                                "annotations" | "logprobs" => {
                                    v.as_array().is_some_and(Vec::is_empty)
                                }
                                _ => false,
                            })
                        })
                    {
                        return false;
                    }
                    let Some(rest) = block["text"]
                        .as_str()
                        .and_then(|s| public_text.strip_prefix(s))
                    else {
                        return false;
                    };
                    public_text = rest;
                }
            }
            _ => return false,
        }
    }
    public_text.is_empty()
}

impl OpenAiProvider {
    pub fn with_adaptive_prompt_cache(
        mut self,
        config: OpenAiAdaptiveCacheConfig,
    ) -> Result<Self, String> {
        config.policy.validate()?;
        if self.config.protocol != OpenAiProtocol::Responses
            || self.prompt_cache_mode != OpenAiPromptCacheMode::ResponsesExplicit
        {
            return Err(
                "adaptive cache requires confirmed responses_explicit and Responses protocol"
                    .into(),
            );
        }
        if self
            .config
            .context_window
            .is_none_or(|window| config.policy.input_ceiling_tokens < window as u64)
        {
            return Err(
                "adaptive cache input ceiling must cover the declared provider context window"
                    .into(),
            );
        }
        self.adaptive_cache = Some(config);
        Ok(self)
    }

    pub(crate) fn prepare_adaptive_cache(&self, request: &mut ModelRequest) -> AgentResult<()> {
        if request
            .prepared_cache
            .as_ref()
            .is_some_and(|cache| !cache.matches_session(request))
        {
            return Err(AgentError::InvalidRequest(
                "prepared cache request belongs to a different cache session".into(),
            ));
        }
        let Some(config) = &self.adaptive_cache else {
            // A caller may hand a retry clone to a different transport. An
            // unconfigured provider must not send another profile's prepared
            // model/settings/cache fields, even though they are locally typed.
            if let Some(old) = request.prepared_cache.take() {
                old.finish(false, now_ms());
            }
            return Ok(());
        };
        let provider_seal = ContentDigest::sha256_bytes(
            &serde_json::to_vec(&(
                responses_provider_key(&self.config),
                self.gateway_session.as_str(),
                config,
                self.responses_reasoning_effort.as_str(),
                self.service_tier.as_str(),
                self.config.max_output_tokens,
                self.config.send_max_tokens,
                self.config.send_stream_options,
                format!("{:?}", self.config.sampling),
            ))
            .expect("provider cache configuration"),
        );
        if let Some(old) = &request.prepared_cache {
            if old.matches(request, provider_seal) {
                return Ok(());
            }
            old.finish(false, now_ms());
            request.prepared_cache = None;
        }
        if request.cancel.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        let codec = ToolNameCodec::from_request(request)?;
        let session = request.cache_session.clone();
        let mut rendered_messages = Vec::new();
        // Ignore legacy and caller-supplied naked breakpoints in this mode.
        let mut payload = build_responses_wire_mapped(
            request,
            &self.config,
            &codec,
            OpenAiPromptCacheMode::ProviderDefault,
            session.is_some().then_some(&mut rendered_messages),
        );
        self.responses_reasoning_effort.apply(&mut payload);
        self.service_tier.apply(&mut payload);
        normalize_text_blocks(&mut payload);
        let routing_key = request
            .prompt_cache_key
            .as_deref()
            .filter(|key| !key.is_empty());
        let gateway_key = self.gateway_session.routing_key(routing_key);
        if config.routing_key_confirmed
            && let Some(key) = routing_key
        {
            payload["prompt_cache_key"] = json!(key);
        }
        let proof = session.as_ref().and_then(|_| {
            request.protocol_reuse_boundary_for_rendered(|index| {
                rendered_messages
                    .get(index)
                    .is_some_and(|m| m.public_replay)
            })
        });
        let view = proof.and_then(|(proof, rendered_end)| {
            let end = |count: usize| {
                if count == 0 {
                    Some(0)
                } else {
                    rendered_messages.get(count - 1).map(|m| m.end)
                }
            };
            let settings: BTreeMap<_, _> = payload
                .as_object()?
                .iter()
                .filter(|(key, _)| key.as_str() != "input")
                .collect();
            let mut fingerprint = CacheFingerprintWriter::default();
            serde_json::to_writer(
                &mut fingerprint,
                &(
                    "responses-cache-renderer.v2",
                    provider_seal,
                    &settings,
                    gateway_key,
                    // Task/lane are host-owned scope metadata.
                    request.metadata.get("task_id"),
                    request.metadata.get("cache_lane"),
                ),
            )
            .ok()?;
            prepared_view(
                &payload,
                fingerprint.finish(),
                end(proof.static_end())?,
                end(proof.protocol_end())?,
                end(rendered_end)?,
                config.policy.max_prefix_bytes,
            )
        });
        // No Task session or invalid proof means zero writes, including
        // maintenance calls. The complete business payload is still sent.
        let dummy = PromptCacheSession::restored(Default::default());
        let empty_view = CachePreparedView {
            profile: provider_seal,
            eligible: vec![],
            static_end: 0,
            stable_end: 0,
            growth_allowed: false,
        };
        let decision = match (&session, &view) {
            (Some(session), Some(view)) => {
                session.plan(view, &config.policy, request.cache_attempt_limit, now_ms())
            }
            _ => dummy.plan(
                &empty_view,
                &config.policy,
                request.cache_attempt_limit,
                now_ms(),
            ),
        };
        for point in &decision.endpoints {
            let item = &mut payload["input"][point.end - 1];
            let field = if item["type"] == "function_call_output" {
                "output"
            } else {
                "content"
            };
            let placement = place_declared_breakpoint(&mut item[field]);
            debug_assert_eq!(
                placement,
                crate::DeclaredBreakpointPlacement::PlacedOnContentBlock
            );
        }
        payload["prompt_cache_options"] = json!({"mode":"explicit","ttl":"30m"});
        tracing::debug!(
            reason = decision.reason,
            breakpoints = decision.endpoints.len(),
            reserved_premium_microunits = decision.reserved_premium,
            "prepared bounded adaptive cache advice"
        );
        request.prepared_cache = Some(Arc::new(PreparedPromptCache::new(
            payload,
            request,
            provider_seal,
            config.policy.clone(),
            decision,
        )));
        Ok(())
    }
}

pub(super) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}

fn normalize_text_blocks(payload: &mut Value) {
    if let Some(items) = payload["input"].as_array_mut() {
        for item in items {
            // Response-state replay may carry provider-authored control
            // fields. Only this planner selects cache controls. Remove them
            // from typed wire slots; strings and tool-schema data are intact.
            if let Some(object) = item.as_object_mut() {
                object.remove("prompt_cache_breakpoint");
            }
            for field in ["content", "output"] {
                if let Some(blocks) = item.get_mut(field).and_then(Value::as_array_mut) {
                    for block in blocks {
                        if matches!(
                            block["type"].as_str(),
                            Some("input_text" | "input_image" | "input_file" | "output_text")
                        ) && let Some(object) = block.as_object_mut()
                        {
                            object.remove("prompt_cache_breakpoint");
                        }
                    }
                }
            }
            let field = if item["type"] == "function_call_output" {
                Some("output")
            } else if matches!(item["role"].as_str(), Some("system" | "developer" | "user")) {
                Some("content")
            } else {
                None
            };
            if let Some(field) = field
                && let Some(text) = item[field].as_str()
            {
                item[field] = json!([{"type":"input_text","text":text}]);
            }
        }
    }
}

/// Reusable scratch for one wire item. The writer refuses a chunk before
/// allocating or copying bytes that cannot fit the candidate prefix.
#[derive(Default)]
struct PrefixBuffer {
    bytes: Vec<u8>,
    limit: usize,
}

impl PrefixBuffer {
    fn encode(&mut self, value: &Value, limit: usize) -> bool {
        self.bytes.clear();
        self.limit = limit;
        serde_json::to_writer(self, value).is_ok()
    }
}

impl Write for PrefixBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.limit - self.bytes.len() {
            return Err(io::ErrorKind::WriteZero.into());
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn prepared_view(
    payload: &Value,
    profile: ContentDigest,
    static_end: usize,
    protocol_end: usize,
    stable_end: usize,
    max_prefix_bytes: usize,
) -> Option<CachePreparedView> {
    let input = payload["input"].as_array()?;
    if static_end > stable_end || stable_end > protocol_end || protocol_end > input.len() {
        return None;
    }
    let mut pending = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut seal = profile;
    let mut buffer = PrefixBuffer::default();
    let mut can_extend = stable_end > 0 && buffer.encode(&payload["tools"], max_prefix_bytes);
    let mut bytes = buffer.bytes.len();
    let mut eligible = Vec::new();
    for (index, item) in input.iter().enumerate().take(protocol_end) {
        // Validate the complete protocol even when an item can no longer
        // contribute to a candidate prefix.
        match item["type"].as_str() {
            Some("function_call") => {
                let id = item["call_id"].as_str()?;
                if !seen.insert(id) || !pending.insert(id) {
                    return None;
                }
            }
            Some("function_call_output") if !pending.remove(item["call_id"].as_str()?) => {
                return None;
            }
            _ => {}
        }
        if !can_extend || index >= stable_end {
            continue;
        }
        if !buffer.encode(item, max_prefix_bytes - bytes) {
            can_extend = false;
            continue;
        }
        let mut fingerprint = CacheFingerprintWriter::default();
        fingerprint.write_all(seal.to_string().as_bytes()).ok()?;
        fingerprint
            .write_all(&(buffer.bytes.len() as u64).to_be_bytes())
            .ok()?;
        fingerprint.write_all(&buffer.bytes).ok()?;
        seal = fingerprint.finish();
        bytes += buffer.bytes.len();
        let block = if item["type"] == "function_call_output" {
            &item["output"]
        } else if matches!(item["role"].as_str(), Some("system" | "developer" | "user")) {
            &item["content"]
        } else {
            &Value::Null
        };
        // Only the final block can host this exact endpoint; never silently
        // move a marker back inside a mixed-media item.
        if pending.is_empty()
            && block.as_array().and_then(|a| a.last()).is_some_and(|v| {
                matches!(
                    v["type"].as_str(),
                    Some("input_text" | "input_image" | "input_file")
                )
            })
        {
            eligible.push(CachePrefix {
                end: index + 1,
                bytes,
                seal,
            });
        }
    }
    if !pending.is_empty() {
        return None;
    }
    Some(CachePreparedView {
        profile,
        eligible,
        static_end,
        stable_end,
        growth_allowed: true,
    })
}

#[cfg(test)]
mod tests;
