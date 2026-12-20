//! Shared native grep predicate. Observation identity must use exactly the
//! same serialized filter and regex semantics as the original scan.
use crate::{AgentError, AgentResult, ContentDigest};
use regex::Regex;
use serde::{Deserialize, Serialize};

#[derive(Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchFilter {
    #[serde(default)]
    pub literal: bool,
    #[serde(default)]
    pub ignore_case: bool,
    #[serde(default)]
    pub path_pattern: Option<String>,
}

pub fn compile_search_pattern(
    pattern: &str,
    literal: bool,
    ignore_case: bool,
) -> AgentResult<Regex> {
    if pattern.is_empty() || pattern.len() > 4_096 {
        return Err(AgentError::InvalidRequest(
            "search pattern must be 1..=4096 bytes".into(),
        ));
    }
    let escaped;
    let expression = if literal {
        escaped = regex::escape(pattern);
        &escaped
    } else {
        pattern
    };
    regex::RegexBuilder::new(expression)
        .case_insensitive(ignore_case)
        .size_limit(2 * 1024 * 1024)
        .build()
        .map_err(|error| AgentError::InvalidRequest(format!("invalid search pattern: {error}")))
}

impl SearchFilter {
    pub fn query_digest(&self, scope: &str, pattern: &str) -> ContentDigest {
        ContentDigest::sha256_bytes(
            &serde_json::to_vec(&(scope, pattern, self)).expect("fixed search filter"),
        )
    }

    pub fn matches_path(&self, path: &str) -> AgentResult<bool> {
        match &self.path_pattern {
            Some(pattern) => Ok(compile_search_pattern(pattern, false, false)?.is_match(path)),
            None => Ok(true),
        }
    }
}
