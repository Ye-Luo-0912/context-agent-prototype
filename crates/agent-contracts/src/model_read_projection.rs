//! Request-local sharing of identical, complete native file-read payloads.
//! Original turn receipts are untouched. Each render rebuilds references
//! after tail selection, so a reference never depends on an evicted message.
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use crate::{MutationFootprint, ToolExecutionFacts, ToolOutput, TurnFrameStep};

const MIN_BODY_BYTES: usize = 1024;
const MAX_BODY_KEYS: usize = 64;
const MAX_CALL_IDS: usize = 512;

/// A conservative proof that no retained-tail boundary can change a message
/// into an exact-read reference. Even repeated keys in separate mutation
/// epochs fall back; false negatives affect speed only, never evidence.
pub(super) fn tail_independent(steps: &[TurnFrameStep]) -> bool {
    let mut seen = HashSet::new();
    for step in steps {
        if let TurnFrameStep::ToolResult { output, facts, .. } = step
            && let Some(key) = read_key(output, facts.as_deref())
        {
            if !seen.insert(key) {
                return false;
            }
            if seen.len() > MAX_CALL_IDS {
                return false;
            }
        }
    }
    true
}

#[derive(Hash, PartialEq, Eq)]
struct ReadKey<'a> {
    path: &'a str,
    revision: &'a str,
    start: u32,
    end: u32,
    covers_file: bool,
    body: &'a str,
}

pub(super) struct ReadBodyProjection<'a> {
    bodies: HashMap<ReadKey<'a>, &'a str>,
    duplicate_ids: HashSet<&'a str>,
    enabled: bool,
}

impl<'a> ReadBodyProjection<'a> {
    pub(super) fn new(steps: &'a [TurnFrameStep]) -> Self {
        let mut ids = HashSet::new();
        let mut duplicate_ids = HashSet::new();
        let mut enabled = true;
        for step in steps {
            if let TurnFrameStep::ToolResult { output, .. } = step {
                if !ids.insert(output.call_id.as_str()) {
                    duplicate_ids.insert(output.call_id.as_str());
                }
                if ids.len() > MAX_CALL_IDS {
                    enabled = false;
                    break;
                }
            }
        }
        Self {
            bodies: HashMap::new(),
            duplicate_ids,
            enabled,
        }
    }

    pub(super) fn content(
        &mut self,
        output: &'a ToolOutput,
        facts: Option<&ToolExecutionFacts>,
    ) -> Cow<'a, str> {
        let original = || Cow::Borrowed(output.model_content.as_str());
        // A trusted readonly failure is shown verbatim, but does not change
        // the bytes of an earlier successful observation. Unknown effects
        // and unconfirmed approval checks still start a new sharing epoch.
        if !facts.is_some_and(|f| {
            matches!(
                f.mutation_footprint(output.ok, true),
                MutationFootprint::None
            )
        }) {
            self.bodies.clear();
            return original();
        }
        if !output.ok {
            if !facts.is_some_and(|f| {
                f.may_mutate_workspace() == Some(false)
                    && f.approval_refusal()
                        .is_none_or(|r| r.kind != crate::ApprovalRefusalKind::CheckFailed)
            }) {
                self.bodies.clear();
            }
            return original();
        }
        if !self.enabled || self.duplicate_ids.contains(output.call_id.as_str()) {
            return original();
        }
        let Some(key) = read_key(output, facts) else {
            return original();
        };
        if let Some(source_call) = self.bodies.get(&key) {
            let reference = serde_json::json!({"fs_read_body_reference": {
                "body_source_call_id": source_call,
                "path": key.path,
                "revision": key.revision,
                "start_line": key.start,
                "end_line": key.end,
                "covers_file": key.covers_file,
                "same_exact_body_in_this_request": true
            }})
            .to_string();
            if reference.len().saturating_add(64) < output.model_content.len()
                && crate::tokens::approx_tokens(&reference).saturating_add(16)
                    < crate::tokens::approx_tokens(&output.model_content)
            {
                return Cow::Owned(reference);
            }
        } else if self.bodies.len() < MAX_BODY_KEYS {
            self.bodies.insert(key, &output.call_id);
        }
        original()
    }
}

fn read_key<'a>(output: &'a ToolOutput, facts: Option<&ToolExecutionFacts>) -> Option<ReadKey<'a>> {
    if output.tool_name != "fs.read"
        || output.model_content.len() < MIN_BODY_BYTES
        || output.artifact_ref.is_some()
        || output.call_id.is_empty()
        || output.call_id.len() > 128
    {
        return None;
    }
    let facts = facts?;
    if facts.may_mutate_workspace() != Some(false)
        || facts.failure_diagnosis().is_some()
        || facts.is_verification() == Some(true)
        || facts.resource_touches().len() != 1
    {
        return None;
    }
    for field in ["truncated", "window_truncated"] {
        if output
            .metadata
            .get(field)
            .is_some_and(|v| v.as_bool() != Some(false))
        {
            return None;
        }
    }
    let path = output.metadata.get("path")?.as_str()?;
    let revision = output.metadata.get("revision")?.as_str()?;
    if !crate::resource_path_has_exact_identity(path)
        || path.len() > 1024
        || revision.is_empty()
        || revision.len() > 128
        || revision.trim() != revision
    {
        return None;
    }
    let touch = &facts.resource_touches()[0];
    if touch.path != crate::normalize_resource_path(path)
        || touch.revision.as_deref() != Some(revision)
    {
        return None;
    }
    let (start, end) = output.file_line_range()?;
    let covers_file = match output.metadata.get("covers_file") {
        None => false,
        Some(v) => v.as_bool()?,
    };
    Some(ReadKey {
        path,
        revision,
        start,
        end,
        covers_file,
        body: &output.model_content,
    })
}
