use serde_json::{Value, json};

/// Explicit per-request processing tier. ProviderDefault omits the field;
/// selecting a tier does not change the model, tokens, or retry policy.
/// Compatible endpoints may reject it or report a different actual tier.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OpenAiServiceTier {
    #[default]
    ProviderDefault,
    Auto,
    Default,
    Flex,
    Fast,
    Priority,
    Ultrafast,
}

impl OpenAiServiceTier {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "provider_default" => Ok(Self::ProviderDefault),
            "auto" => Ok(Self::Auto),
            "default" => Ok(Self::Default),
            "flex" => Ok(Self::Flex),
            "fast" => Ok(Self::Fast),
            "priority" => Ok(Self::Priority),
            "ultrafast" => Ok(Self::Ultrafast),
            _ => Err("OPENAI_SERVICE_TIER must be provider_default, auto, default, flex, fast, priority, or ultrafast".into()),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ProviderDefault => "provider_default",
            Self::Auto => "auto",
            Self::Default => "default",
            Self::Flex => "flex",
            Self::Fast => "fast",
            Self::Priority => "priority",
            Self::Ultrafast => "ultrafast",
        }
    }

    pub(crate) fn apply(self, payload: &mut Value) {
        if self != Self::ProviderDefault {
            payload["service_tier"] = json!(self.as_str());
        }
    }

    /// A fixed vocabulary for diagnostics; arbitrary response text is omitted.
    pub(crate) fn reported(value: Option<&Value>) -> Option<&'static str> {
        match value?.as_str()? {
            "auto" => Some("auto"),
            "default" => Some("default"),
            "flex" => Some("flex"),
            "fast" => Some("fast"),
            "priority" => Some("priority"),
            "ultrafast" => Some("ultrafast"),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_tier_changes_only_one_wire_field_and_default_is_unchanged() {
        let original = json!({"model":"fixture","input":[{"role":"user","content":"keep"}],"max_output_tokens":64});
        let mut wire = original.clone();
        OpenAiServiceTier::default().apply(&mut wire);
        assert_eq!(wire, original);
        for value in ["auto", "default", "flex", "fast", "priority", "ultrafast"] {
            let mut wire = original.clone();
            OpenAiServiceTier::parse(value).unwrap().apply(&mut wire);
            assert_eq!(
                wire.as_object_mut().unwrap().remove("service_tier"),
                Some(json!(value))
            );
            assert_eq!(wire, original);
        }
        assert_eq!(
            OpenAiServiceTier::parse(" Priority ").unwrap(),
            OpenAiServiceTier::Priority
        );
        for bad in ["", "1.5", "15x", "fats"] {
            assert!(OpenAiServiceTier::parse(bad).is_err());
        }
    }
}
