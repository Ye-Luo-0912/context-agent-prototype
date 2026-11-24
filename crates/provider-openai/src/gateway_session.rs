//! Explicit gateway conversation identity, never permission or cache residency.
use agent_contracts::{AgentError, AgentResult};
use reqwest::{RequestBuilder, header::HeaderValue};

pub(crate) const MAGPIE_SESSION_HEADER: &str = "x-magpie-session";
pub(crate) const OPENCODE_SESSION_HEADER: &str = "x-opencode-session";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GatewaySession {
    #[default]
    Disabled,
    Magpie,
    /// Magpie's native OpenCode forwarding route: keep its local ledger
    /// identity and the documented upstream routing identity together.
    MagpieOpenCode,
}

impl GatewaySession {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "disabled" => Ok(Self::Disabled),
            "magpie" => Ok(Self::Magpie),
            "magpie_opencode" => Ok(Self::MagpieOpenCode),
            _ => Err("gateway session must be disabled, magpie, or magpie_opencode".into()),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Magpie => "magpie",
            Self::MagpieOpenCode => "magpie_opencode",
        }
    }

    pub(crate) fn routing_key(self, key: Option<&str>) -> Option<&str> {
        key.filter(|key| self != Self::Disabled && !key.is_empty())
    }

    pub(crate) fn apply(
        self,
        request: RequestBuilder,
        key: Option<&str>,
    ) -> AgentResult<RequestBuilder> {
        // The Runtime's existing isolation/workspace/endpoint/task key is
        // the only identity. Never infer one from prompt text or a round ID.
        let Some(key) = self.routing_key(key) else {
            return Ok(request);
        };
        // Magpie trims and clips this field at 128 bytes. Refuse aliases
        // instead of silently merging two caller conversations there.
        if key.len() > 128
            || !key.is_ascii()
            || key.trim() != key
            || key.chars().any(char::is_control)
        {
            return Err(AgentError::InvalidRequest(
                "gateway session key must be untrimmed ASCII of at most 128 bytes".into(),
            ));
        }
        let value = HeaderValue::from_str(key).map_err(|_| {
            AgentError::InvalidRequest("gateway session key is not a valid HTTP field value".into())
        })?;
        let request = if self == Self::MagpieOpenCode {
            request.header(OPENCODE_SESSION_HEADER, value.clone())
        } else {
            request
        };
        Ok(request.header(MAGPIE_SESSION_HEADER, value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn session_mapping_is_explicit_bounded_and_keyless_requests_stay_keyless() {
        let client = reqwest::Client::new();
        let make = || client.post("http://127.0.0.1:1/v1/chat/completions");
        assert!(GatewaySession::parse("authorization").is_err());
        assert_eq!(
            GatewaySession::parse("magpie").unwrap(),
            GatewaySession::Magpie
        );
        for mode in [
            GatewaySession::Disabled,
            GatewaySession::Magpie,
            GatewaySession::MagpieOpenCode,
        ] {
            for key in [None, Some("")] {
                assert!(
                    !mode
                        .apply(make(), key)
                        .unwrap()
                        .build()
                        .unwrap()
                        .headers()
                        .contains_key("x-magpie-session")
                );
                assert!(
                    !mode
                        .apply(make(), key)
                        .unwrap()
                        .build()
                        .unwrap()
                        .headers()
                        .contains_key("x-opencode-session")
                );
            }
        }
        assert!(
            !GatewaySession::Disabled
                .apply(make(), Some("task-key"))
                .unwrap()
                .build()
                .unwrap()
                .headers()
                .contains_key("x-magpie-session")
        );
        let request = GatewaySession::Magpie
            .apply(make(), Some("task-key"))
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(request.headers()["x-magpie-session"], "task-key");
        assert!(!request.headers().contains_key("x-opencode-session"));
        let native = GatewaySession::parse("magpie_opencode")
            .unwrap()
            .apply(make(), Some("task-key"))
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(native.headers()["x-magpie-session"], "task-key");
        assert_eq!(native.headers()["x-opencode-session"], "task-key");
        for invalid in [
            "x".repeat(129),
            " leading".into(),
            "trailing ".into(),
            "a\r\nb".into(),
            "任务".into(),
        ] {
            assert!(
                GatewaySession::Magpie
                    .apply(make(), Some(&invalid))
                    .is_err()
            );
            assert!(
                GatewaySession::MagpieOpenCode
                    .apply(make(), Some(&invalid))
                    .is_err()
            );
        }
    }
}
