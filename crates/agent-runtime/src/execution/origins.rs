//! Compact, advisory version links. These have no effect on read coverage,
//! file permissions, or the validity of verification receipts.
use super::{ExecutionState, state::valid_written_version};
use agent_contracts::{
    ArgumentDigest, ContentDigest, ResourceFreshness, ResourceKey, ToolOutput, TurnFrame,
    TurnFrameStep,
};

const MAX_DOCUMENTS: usize = 8;
const MAX_SOURCES: usize = 4;
const MAX_LINK_BYTES: usize = 16 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentOrigin {
    pub(crate) document: ResourceKey,
    pub(crate) sources: Vec<ResourceKey>,
}

impl ExecutionState {
    pub(crate) fn document_sources(&self, key: &ResourceKey) -> Option<&[ResourceKey]> {
        self.document_origins
            .iter()
            .find(|r| r.document == *key)
            .map(|r| r.sources.as_slice())
    }

    pub(crate) fn observe_document_sources(
        &mut self,
        frame: &TurnFrame,
        output: &ToolOutput,
        argument_digest: &str,
    ) {
        if output.tool_name != "fs.write" || !output.ok {
            return;
        }
        let Some(facts) = output.native_execution_facts() else {
            return;
        };
        let [touch] = facts.resource_touches() else {
            return;
        };
        let Some(revision) = touch.revision.as_deref() else {
            return;
        };
        if facts.may_mutate_workspace() != Some(true) || self.task_wrote(&touch.path, revision) {
            return;
        }
        let Some(call) = frame.steps.iter().rev().find_map(|step| match step {
            TurnFrameStep::AssistantToolCalls { calls, .. } => calls
                .iter()
                .find(|c| c.id == output.call_id && c.name == "fs.write"),
            _ => None,
        }) else {
            return;
        };
        let Some(body) = call.arguments["content"].as_str() else {
            return;
        };
        if call.arguments["path"].as_str() != Some(touch.path.as_str())
            || ArgumentDigest::from_json(&call.arguments).to_string() != argument_digest
            || ContentDigest::sha256_bytes(body.as_bytes()).to_string() != revision
        {
            return;
        }
        let document = ResourceKey {
            path: touch.path.clone(),
            revision: touch.revision.clone(),
        };
        if !valid_written_version(&document) {
            return;
        }
        let mut sources = Vec::new();
        for read in &self.carried_reads {
            let w = &read.window;
            let Some(digest) = w.revision.as_deref() else {
                continue;
            };
            if w.path == document.path
                || !read.validate()
                || !w.covers_file
                || !self
                    .fact_for(&w.path)
                    .is_some_and(|f| f.freshness == ResourceFreshness::Fresh && f.digest == digest)
                || !references(body, &w.path)
            {
                continue;
            }
            let key = ResourceKey {
                path: w.path.clone(),
                revision: w.revision.clone(),
            };
            if !valid_written_version(&key) {
                continue;
            }
            // Flatten at write time. A subsequent edit to an intermediary
            // cannot rebase a prior document onto new evidence.
            let roots = if let Some(roots) = self.document_sources(&key) {
                roots
            } else if self.task_wrote(&key.path, digest) {
                continue;
            } else {
                std::slice::from_ref(&key)
            };
            for source in roots {
                if source.path != document.path && !sources.contains(source) {
                    if sources.len() == MAX_SOURCES {
                        return;
                    }
                    sources.push(source.clone());
                }
            }
        }
        if !sources.is_empty() {
            self.document_origins
                .insert(0, DocumentOrigin { document, sources });
            self.document_origins.truncate(MAX_DOCUMENTS);
            while self.links_too_large() {
                self.document_origins.pop();
            }
        }
    }

    fn links_too_large(&self) -> bool {
        self.document_origins
            .iter()
            .flat_map(|r| std::iter::once(&r.document).chain(&r.sources))
            .map(|k| k.path.len() + k.revision.as_ref().map_or(0, String::len))
            .sum::<usize>()
            > MAX_LINK_BYTES
    }

    pub(super) fn validate_document_origins(&self) -> Result<(), String> {
        if self.document_origins.len() > MAX_DOCUMENTS
            || self.links_too_large()
            || self.document_origins.iter().enumerate().any(|(i, r)| {
                !self.task_written_versions.contains(&r.document)
                    || self.document_origins[..i]
                        .iter()
                        .any(|a| a.document == r.document)
                    || r.sources.is_empty()
                    || r.sources.len() > MAX_SOURCES
                    || r.sources.iter().enumerate().any(|(j, k)| {
                        !valid_written_version(k)
                            || k.path == r.document.path
                            || r.sources[..j].contains(k)
                    })
            })
        {
            return Err("invalid written document reference".into());
        }
        Ok(())
    }
}

/// General search treats '/' as a token boundary and accepts basenames.
/// A version link needs the whole relative path, including both edges.
pub(crate) fn references(body: &str, path: &str) -> bool {
    let body = body.replace('\\', "/");
    let tokens = body.replace("**", "  ");
    agent_contracts::path_mentions_in_directive(&tokens, path)
        .iter()
        .any(|span| {
            let before = body[..span.start].trim_end_matches("**");
            let after = body[span.end..].trim_start_matches("**");
            &body[span.clone()] == path
                && (!before.ends_with('/')
                    || before.strip_suffix("./").is_some_and(|s| {
                        s.chars()
                            .next_back()
                            .is_none_or(|c| c.is_whitespace() || matches!(c, '`' | '"' | '('))
                    }))
                && !after.starts_with('/')
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_paths_only_and_version_links_survive_restore() {
        assert!(references("See **data/a.txt**.", "data/a.txt"));
        assert!(!references("See a.txt or other/a.txt.", "data/a.txt"));
        assert!(references("见 `data\\a.txt`。", "data/a.txt"));
        assert!(!references("other/a.txt", "a.txt"));
        assert!(!references("other/**a.txt**", "a.txt"));
        assert!(references("see ./a.txt", "a.txt"));
        assert!(!references("../a.txt", "a.txt"));
        assert!(!references("a**.txt", "a.txt"));
        assert!(!references("other/data/a.txt", "data/a.txt"));
        assert!(!references("data/a.txt/more", "data/a.txt"));
        let key = |path: &str, bytes: &[u8]| ResourceKey {
            path: path.into(),
            revision: Some(ContentDigest::sha256_bytes(bytes).to_string()),
        };
        let doc = key("note.md", b"a");
        let mut state = ExecutionState {
            task_written_versions: vec![doc.clone()],
            document_origins: vec![DocumentOrigin {
                document: doc.clone(),
                sources: vec![key("data/a.txt", b"v1")],
            }],
            ..Default::default()
        };
        state.validate_document_origins().unwrap();
        let raw = serde_json::to_vec(&state).unwrap();
        let restored: ExecutionState = serde_json::from_slice(&raw).unwrap();
        assert_eq!(
            restored.document_sources(&doc).unwrap(),
            &[key("data/a.txt", b"v1")]
        );
        assert!(restored.document_sources(&key("note.md", b"b")).is_none());
        state.document_origins[0].sources.push(doc);
        assert!(state.validate_document_origins().is_err());
    }
}
