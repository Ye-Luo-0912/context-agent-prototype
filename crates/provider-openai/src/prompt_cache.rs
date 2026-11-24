use crate::OpenAiProtocol;

/// Explicit endpoint capability/configuration, never inferred from its URL,
/// model alias or OpenAI-compatible protocol. Default sends no cache fields.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OpenAiPromptCacheMode {
    #[default]
    ProviderDefault,
    /// Send the caller's stable key on a confirmed Chat endpoint. This is
    /// routing metadata; it does not request breakpoints or guarantee hits.
    ChatKeyed,
    /// Route Responses automatic prefix caching without asking the endpoint
    /// to interpret or store explicit breakpoints.
    ResponsesKeyed,
    /// Map a valid common boundary to Responses content-block caching.
    /// Opt in only for an endpoint/model known to support this extension.
    ResponsesExplicit,
}

impl OpenAiPromptCacheMode {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "provider_default" => Ok(Self::ProviderDefault),
            "chat_keyed" => Ok(Self::ChatKeyed),
            "responses_keyed" => Ok(Self::ResponsesKeyed),
            "responses_explicit" => Ok(Self::ResponsesExplicit),
            _ => Err(
                "OPENAI_PROMPT_CACHE_MODE must be provider_default, chat_keyed, responses_keyed, or responses_explicit".into(),
            ),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ProviderDefault => "provider_default",
            Self::ChatKeyed => "chat_keyed",
            Self::ResponsesKeyed => "responses_keyed",
            Self::ResponsesExplicit => "responses_explicit",
        }
    }

    pub fn validate_protocol(self, protocol: OpenAiProtocol) -> Result<(), String> {
        if self == Self::ChatKeyed && protocol != OpenAiProtocol::ChatCompletions {
            return Err(
                "OPENAI_PROMPT_CACHE_MODE=chat_keyed requires OPENAI_API_PROTOCOL=chat; auto/responses cannot guarantee this capability".into(),
            );
        }
        if matches!(self, Self::ResponsesExplicit | Self::ResponsesKeyed)
            && protocol != OpenAiProtocol::Responses
        {
            return Err(format!(
                "OPENAI_PROMPT_CACHE_MODE={} requires OPENAI_API_PROTOCOL=responses; auto/chat cannot guarantee this capability",
                self.as_str()
            ));
        }
        Ok(())
    }

    pub(crate) fn apply_chat_key(self, wire: &mut serde_json::Value, key: Option<&str>) {
        if self == Self::ChatKeyed
            && let Some(key) = key.filter(|key| !key.is_empty())
        {
            wire["prompt_cache_key"] = key.into();
        }
    }

    pub(crate) fn apply_responses_key(self, wire: &mut serde_json::Value, key: Option<&str>) {
        let Some(key) = key.filter(|key| !key.is_empty()) else {
            return;
        };
        match self {
            Self::ResponsesExplicit => wire["prompt_cache_key"] = key.into(),
            Self::ResponsesKeyed => {
                // Compact the entire opaque identity into a provider-safe
                // 64-character key without truncating an isolation field.
                let digest = agent_contracts::ContentDigest::sha256_bytes(key.as_bytes());
                wire["prompt_cache_key"] = digest.to_string().into();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod endpoint_shape_tests;
