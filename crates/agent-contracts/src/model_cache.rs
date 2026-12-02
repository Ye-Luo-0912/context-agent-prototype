//! A request-local reuse hint, never an evidence, permission or cache-hit fact.
//! Only the final packed request may bind it. Adapters must revalidate it
//! against the actual messages and tools before mapping vendor parameters.

use std::io::{self, Write};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{ContentDigest, ModelRequest, ModelRole};

const METADATA_KEY: &str = "prompt_reuse_boundary";
const PROTOCOL_KEY: &str = "protocol_reuse_boundary";

/// Final logical layer proof. Roles, calls, opaque state and tools are bound;
/// legal provider blocks are checked again after actual wire rendering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtocolReuseBoundary {
    version: u8,
    static_end: usize,
    protocol_end: usize,
    stable_end: usize,
    prefix_digest: ContentDigest,
}

impl ProtocolReuseBoundary {
    pub fn static_end(&self) -> usize {
        self.static_end
    }
    pub fn protocol_end(&self) -> usize {
        self.protocol_end
    }
    pub fn stable_end(&self) -> usize {
        self.stable_end
    }

    fn derive(
        request: &ModelRequest,
        static_end: usize,
        protocol_end: usize,
        public_replay: impl Fn(usize) -> bool,
    ) -> Option<(Self, usize)> {
        if static_end > protocol_end || protocol_end > request.messages.len() {
            return None;
        }
        let prefix = &request.messages[..protocol_end];
        if prefix[..static_end].iter().any(|m| {
            !m.tool_calls.is_empty()
                || m.tool_call_id.is_some()
                || m.response_state.is_some()
                || !matches!(m.role, ModelRole::System | ModelRole::User)
        }) {
            return None;
        }
        let mut pending = std::collections::BTreeSet::new();
        let mut seen = std::collections::BTreeSet::new();
        let mut stable_end = protocol_end;
        let mut rendered_end = protocol_end;
        let mut group_start = static_end;
        for (index, message) in prefix.iter().enumerate().skip(static_end) {
            if pending.is_empty() {
                group_start = index;
            }
            if message
                .response_state
                .as_ref()
                .is_some_and(|s| !s.items.is_empty())
            {
                stable_end = stable_end.min(group_start);
                // An empty, retired carrier contributes only the renderer's
                // public omission notice and the original call. Its former
                // opaque bytes are no longer in the request.
                if !public_replay(index) {
                    rendered_end = rendered_end.min(group_start);
                }
            }
            match message.role {
                ModelRole::Assistant => {
                    if !pending.is_empty() || message.tool_call_id.is_some() {
                        return None;
                    }
                    for call in &message.tool_calls {
                        if call.id.is_empty()
                            || !seen.insert(call.id.as_str())
                            || !pending.insert(call.id.as_str())
                        {
                            return None;
                        }
                    }
                }
                ModelRole::Tool => {
                    if !message.tool_calls.is_empty()
                        || !pending.remove(message.tool_call_id.as_deref()?)
                    {
                        return None;
                    }
                }
                _ => {
                    if !pending.is_empty()
                        || !message.tool_calls.is_empty()
                        || message.tool_call_id.is_some()
                    {
                        return None;
                    }
                }
            }
        }
        if !pending.is_empty() {
            return None;
        }
        let prefix_digest =
            serialized_digest(&(static_end, protocol_end, stable_end, prefix, &request.tools))
                .ok()?;
        Some((
            Self {
                version: 1,
                static_end,
                protocol_end,
                stable_end,
                prefix_digest,
            },
            rendered_end,
        ))
    }
}

/// One complete-message boundary before the changing turn/current state.
/// The digest binds all preceding messages (including roles) and tool schemas.
/// It is not a provider token/cache key and says nothing about cache residency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromptReuseBoundary {
    version: u8,
    message_count: usize,
    prefix_digest: ContentDigest,
}

impl PromptReuseBoundary {
    pub fn message_count(&self) -> usize {
        self.message_count
    }

    pub fn prefix_digest(&self) -> ContentDigest {
        self.prefix_digest
    }

    fn derive(request: &ModelRequest, message_count: usize) -> Option<Self> {
        let prefix = request.messages.get(..message_count)?;
        if prefix.last()?.content.is_empty()
            || prefix.iter().any(|message| {
                !matches!(message.role, ModelRole::System | ModelRole::User)
                    || !message.tool_calls.is_empty()
                    || message.tool_call_id.is_some()
            })
        {
            return None;
        }
        // Stream into a constant-size digest; do not allocate another copy
        // of the complete prompt or retain previous requests.
        Some(Self {
            version: 1,
            message_count,
            prefix_digest: serialized_digest(&(prefix, &request.tools)).ok()?,
        })
    }
}

impl ModelRequest {
    pub fn protocol_reuse_boundary(&self) -> Option<ProtocolReuseBoundary> {
        self.protocol_reuse_boundary_for_rendered(|_| false)
            .map(|(proof, _)| proof)
    }

    /// The second boundary may include provider replay the adapter verified
    /// contains only public text and calls from that message. Both boundaries
    /// stop at complete exchanges and require the original request seal.
    pub fn protocol_reuse_boundary_for_rendered(
        &self,
        public_replay: impl Fn(usize) -> bool,
    ) -> Option<(ProtocolReuseBoundary, usize)> {
        let proof: ProtocolReuseBoundary =
            serde_json::from_value(self.metadata.get(PROTOCOL_KEY)?.clone()).ok()?;
        let (expected, rendered_end) = ProtocolReuseBoundary::derive(
            self,
            proof.static_end,
            proof.protocol_end,
            public_replay,
        )?;
        (expected == proof).then_some((proof, rendered_end))
    }

    pub(crate) fn bind_protocol_reuse_boundary(&mut self, static_end: usize, protocol_end: usize) {
        if self.metadata.is_null() {
            self.metadata = serde_json::json!({});
        }
        let Some(metadata) = self.metadata.as_object_mut() else {
            return;
        };
        metadata.remove(METADATA_KEY);
        metadata.remove(PROTOCOL_KEY);
        if let Some((proof, _)) =
            ProtocolReuseBoundary::derive(self, static_end, protocol_end, |_| false)
        {
            self.metadata[PROTOCOL_KEY] =
                serde_json::to_value(proof).expect("fixed protocol proof");
        }
    }

    /// Read a typed hint from the existing application metadata envelope.
    /// Legacy requests have none. Malformed, out-of-range or stale hints
    /// are ignored; the full request must still be sent unchanged.
    pub fn prompt_reuse_boundary(&self) -> Option<PromptReuseBoundary> {
        let value = self.metadata.get(METADATA_KEY)?;
        let boundary: PromptReuseBoundary = serde_json::from_value(value.clone()).ok()?;
        (boundary.version == 1
            && PromptReuseBoundary::derive(self, boundary.message_count).as_ref()
                == Some(&boundary))
        .then_some(boundary)
    }

    pub(crate) fn bind_prompt_reuse_boundary(&mut self, message_count: usize) {
        if self.metadata.is_null() {
            self.metadata = serde_json::json!({});
        }
        let Some(metadata) = self.metadata.as_object_mut() else {
            return;
        };
        metadata.remove(METADATA_KEY);
        if let Some(boundary) = PromptReuseBoundary::derive(self, message_count) {
            self.metadata[METADATA_KEY] =
                serde_json::to_value(boundary).expect("fixed reuse boundary is serializable");
        }
    }
}

/// N04: the composition root's STABLE cache-routing namespace — who owns
/// the endpoint/workspace pair a task runs in. The key derived from it is
/// an opaque routing string: stable across the rounds and restores of one
/// task, different across isolation domains, never derived from request
/// content (no per-round UUID, no prompt digest). Components come from the
/// composition root because it — not a model alias or a compatible URL —
/// knows which endpoint/workspace it actually configured.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromptCacheRouting {
    /// Deployment-level isolation namespace (opaque to the provider).
    pub isolation: String,
    /// The workspace this task runs against (canonical root or its digest).
    pub workspace: String,
    /// The serving endpoint identity (base URL or the profile digest).
    pub endpoint: String,
}

/// R6: the routing key is the versioned, length-prefixed serialization of
/// the five-field tuple (isolation, workspace, endpoint, task, lane),
/// digested through the existing SHA-256/ContentDigest facility into a
/// fixed-length opaque string. The per-field byte-length prefixes make the
/// encoding injective: no separator text — however hostile the configured
/// components — can alias two different identities, no component is
/// rewritten, trimmed or truncated, and the digest bounds the wire key
/// regardless of component sizes. The encoding version participates in the
/// digest, so a future encoding change is a fresh key space rather than a
/// silent aliasing of the old one (the `rc2-` wire prefix marks it).
const ROUTING_KEY_ENCODING_VERSION: u8 = 2;
/// Wire prefix of the v2 digest encoding: `rc2-` + 64 lowercase hex.
const ROUTING_KEY_ENCODING_PREFIX: &str = "rc2-";

impl PromptCacheRouting {
    /// The stable routing key for one task on one call lane.
    pub fn key_for(&self, task: &str, lane: &str) -> String {
        // Canonical tuple encoding: one version byte, then for each field
        // in fixed order (isolation, workspace, endpoint, task, lane) its
        // UTF-8 byte length as an 8-byte big-endian prefix followed by the
        // field bytes. Prefix-free and unambiguous; the exact byte stream
        // is hashed whole — never truncated, never rebuilt from pieces.
        let mut hasher = Sha256::new();
        hasher.update([ROUTING_KEY_ENCODING_VERSION]);
        for field in [
            self.isolation.as_bytes(),
            self.workspace.as_bytes(),
            self.endpoint.as_bytes(),
            task.as_bytes(),
            lane.as_bytes(),
        ] {
            hasher.update((field.len() as u64).to_be_bytes());
            hasher.update(field);
        }
        format!(
            "{ROUTING_KEY_ENCODING_PREFIX}{}",
            ContentDigest::from_bytes(hasher.finalize().into())
        )
    }
}

pub(super) fn serialized_digest(
    value: &impl Serialize,
) -> Result<ContentDigest, serde_json::Error> {
    let mut writer = DigestWriter(Sha256::new());
    serde_json::to_writer(&mut writer, value)?;
    Ok(ContentDigest::from_bytes(writer.0.finalize().into()))
}

struct DigestWriter(Sha256);

impl Write for DigestWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
