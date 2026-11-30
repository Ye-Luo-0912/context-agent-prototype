//! Startup policy chosen by the operator. Workspace content is a separate input.
use std::{
    fs::File,
    io::{ErrorKind, Read},
    path::{Component, Path},
};

use agent_contracts::{ContentDigest, DEFAULT_AGENT_SYSTEM_PROMPT};
use agent_runtime::WorkflowStrategy;
use anyhow::{Context, bail, ensure};

const MAX_OPERATOR_POLICY_BYTES: u64 = 8 * 1024;
const STRATEGY_HEADER: &str = "#!focus-agent-strategy-v1";

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct StrategyDocument {
    change: WorkflowStrategy,
}

pub struct SystemPolicy {
    text: String,
    checkpoint_pin: Option<ContentDigest>,
    strategy: Option<WorkflowStrategy>,
}

impl Default for SystemPolicy {
    fn default() -> Self {
        Self {
            text: DEFAULT_AGENT_SYSTEM_PROMPT.into(),
            checkpoint_pin: None,
            strategy: None,
        }
    }
}

impl SystemPolicy {
    /// Read an explicit file once, outside locations writable by the agent.
    /// An absent configuration uses the packaged policy. A configured file
    /// that cannot be validated fails startup.
    pub fn load(file: Option<&Path>, agent_roots: &[&Path]) -> anyhow::Result<Self> {
        let Some(file) = file else {
            return Ok(Self::default());
        };
        ensure!(
            file.is_absolute() && !file.components().any(|c| c == Component::ParentDir),
            "system policy file must be an absolute path without parent traversal"
        );
        let source = file.canonicalize().context("resolve system policy file")?;
        for root in agent_roots {
            match root.canonicalize() {
                Ok(root) if source.starts_with(&root) => {
                    bail!("system policy file must be outside the agent workspace and state");
                }
                Ok(_) => {}
                // An existing regular file cannot be under a missing root.
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(err) => return Err(err).context("resolve an agent-controlled root"),
            }
        }
        ensure!(
            source
                .metadata()
                .context("inspect system policy file")?
                .is_file(),
            "system policy source must be a regular file"
        );
        let file = File::open(&source).context("open system policy file")?;
        let mut bytes = Vec::new();
        file.take(MAX_OPERATOR_POLICY_BYTES + 1)
            .read_to_end(&mut bytes)
            .context("read system policy file")?;
        ensure!(
            bytes.len() as u64 <= MAX_OPERATOR_POLICY_BYTES,
            "system policy file exceeds 8 KiB"
        );
        let text = std::str::from_utf8(&bytes).context("system policy must be UTF-8")?;
        let text = text.trim_start_matches('\u{feff}').trim();
        ensure!(
            !text.is_empty()
                && text
                    .chars()
                    .all(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t')),
            "system policy file must contain nonempty text without control characters"
        );
        if let Some(json) = text.strip_prefix(STRATEGY_HEADER)
            && (json.starts_with('\n') || json.starts_with("\r\n") || json.is_empty())
        {
            let document: StrategyDocument =
                serde_json::from_str(json.trim()).context("parse versioned workflow strategy")?;
            document.change.validate().map_err(anyhow::Error::msg)?;
            let mut policy = Self::default();
            if let WorkflowStrategy::SystemPrompt { guidance } = &document.change {
                policy.text = format!(
                    "{}\n\nOPERATOR WORKFLOW GUIDANCE\n{guidance}",
                    DEFAULT_AGENT_SYSTEM_PROMPT.trim_end(),
                );
            }
            policy.strategy = Some(document.change);
            return Ok(policy.pin_to_checkpoints());
        }
        Ok(Self {
            text: format!(
                "{}\n\nOPERATOR WORKFLOW GUIDANCE\n{text}",
                DEFAULT_AGENT_SYSTEM_PROMPT.trim_end()
            ),
            checkpoint_pin: None,
            strategy: None,
        })
    }

    pub fn digest(&self) -> ContentDigest {
        if let Some(strategy) = &self.strategy {
            let effective = serde_json::to_vec(&(STRATEGY_HEADER, &self.text, strategy))
                .expect("serializable workflow strategy");
            ContentDigest::sha256_bytes(&effective)
        } else {
            ContentDigest::sha256_bytes(self.text.as_bytes())
        }
    }

    pub(crate) fn strategy(&self) -> Option<WorkflowStrategy> {
        self.strategy.clone()
    }

    pub fn pin_to_checkpoints(mut self) -> Self {
        self.checkpoint_pin = Some(self.digest());
        self
    }

    pub(crate) fn checkpoint_pin(&self) -> Option<ContentDigest> {
        self.checkpoint_pin
    }

    pub(crate) fn into_prompt(self) -> String {
        self.text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_is_stable_until_a_new_startup_loads_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("policy.md");
        std::fs::write(&file, "Review pending work.\n").unwrap();
        let first = SystemPolicy::load(Some(&file), &[]).unwrap();
        let digest = first.digest();
        std::fs::write(&file, "Verify pending work.\n").unwrap();
        let second = SystemPolicy::load(Some(&file), &[]).unwrap();
        assert_ne!(digest, second.digest());
        assert_eq!(first.digest(), digest);
        assert_eq!(
            first.into_prompt(),
            format!(
                "{}\n\nOPERATOR WORKFLOW GUIDANCE\nReview pending work.",
                DEFAULT_AGENT_SYSTEM_PROMPT.trim_end()
            )
        );
        assert_eq!(
            SystemPolicy::load(None, &[]).unwrap().into_prompt(),
            DEFAULT_AGENT_SYSTEM_PROMPT
        );
    }

    #[test]
    fn versioned_strategies_pin_exactly_one_model_surface() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("strategy.md");
        let put = |change: serde_json::Value| {
            std::fs::write(
                &file,
                format!(
                    "{STRATEGY_HEADER}\n{}",
                    serde_json::json!({ "change": change })
                ),
            )
            .unwrap();
            SystemPolicy::load(Some(&file), &[])
        };
        let guide = "Use current evidence.";
        let prompt =
            put(serde_json::json!({"surface": "system_prompt", "guidance": guide})).unwrap();
        let tool = put(serde_json::json!({"surface": "tool_description", "tool": "fs.read", "guidance": guide})).unwrap();
        let close = put(serde_json::json!({"surface": "closeout", "guidance": guide})).unwrap();
        assert_eq!(close.checkpoint_pin(), Some(close.digest()));
        assert_ne!(tool.digest(), close.digest());
        assert_ne!(prompt.digest(), close.digest());
        assert!(prompt.into_prompt().ends_with(guide));
        assert_eq!(tool.into_prompt(), DEFAULT_AGENT_SYSTEM_PROMPT);
        assert_eq!(close.into_prompt(), DEFAULT_AGENT_SYSTEM_PROMPT);

        for change in [
            serde_json::json!({"surface": "tool_description", "tool": "process.run", "guidance": guide}),
            serde_json::json!({"surface": "closeout", "tool": "fs.read", "guidance": guide}),
            serde_json::json!({"surface": "system_prompt", "guidance": guide, "grants": ["fs.write"]}),
            serde_json::json!({"surface": "system_prompt", "guidance": "x".repeat(1025)}),
        ] {
            assert!(put(change).is_err());
        }
    }

    #[test]
    fn invalid_and_agent_controlled_sources_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("policy.md");
        std::fs::write(&file, "Text.").unwrap();
        assert!(SystemPolicy::load(Some(&file), &[dir.path()]).is_err());
        assert!(SystemPolicy::load(Some(Path::new("policy.md")), &[]).is_err());
        for bytes in [
            vec![],
            vec![0xff],
            vec![0],
            vec![b'x'; MAX_OPERATOR_POLICY_BYTES as usize + 1],
        ] {
            std::fs::write(&file, bytes).unwrap();
            assert!(SystemPolicy::load(Some(&file), &[]).is_err());
        }
        assert!(SystemPolicy::load(Some(dir.path()), &[]).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_cannot_load_agent_controlled_text_as_policy() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        std::fs::create_dir(&state).unwrap();
        let file = state.join("policy.md");
        std::fs::write(&file, "Agent-generated content.").unwrap();
        let link = dir.path().join("policy.md");
        std::os::unix::fs::symlink(file, &link).unwrap();
        assert!(SystemPolicy::load(Some(&link), &[&state]).is_err());
    }
}
