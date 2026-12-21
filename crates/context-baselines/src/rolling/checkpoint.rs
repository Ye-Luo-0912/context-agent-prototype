//! The checkpoint owns the references. A rolling task can be resident or
//! backed by one immutable, owner-bound transcript in the trusted store.

use agent_contracts::{AgentError, AgentResult, ContentDigest, ContextCheckpointBlobStore};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use super::{RollingState, RollingTranscript};
use crate::shared::active_diagnostics;

const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum TaskTranscript {
    Resident(Arc<RollingTranscript>),
    // This value has no records field. Older readers reject it instead of
    // silently reopening the task with empty history.
    Stored { archive: Archive },
}

impl Default for TaskTranscript {
    fn default() -> Self {
        Self::Resident(Arc::default())
    }
}

impl TaskTranscript {
    pub(super) fn resident(&self) -> Option<&RollingTranscript> {
        match self {
            Self::Resident(transcript) => Some(transcript),
            Self::Stored { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Archive {
    digest: ContentDigest,
    bytes: usize,
    pub(super) live: usize,
    pub(super) collapsed: usize,
    pub(super) approximate_tokens: usize,
}

impl Archive {
    pub(super) fn valid(&self) -> bool {
        (1..=MAX_BODY_BYTES).contains(&self.bytes)
    }

    fn for_body(bytes: &[u8], transcript: &RollingTranscript) -> Self {
        let counts = active_diagnostics(
            &transcript.records,
            transcript.summary.as_ref(),
            transcript.collapsed,
        );
        Self {
            digest: ContentDigest::sha256_bytes(bytes),
            bytes: bytes.len(),
            live: counts.active_items,
            collapsed: counts.tombstoned_items,
            approximate_tokens: counts.approx_active_tokens,
        }
    }

    pub(super) fn load(
        &self,
        owner: &str,
        store: &dyn ContextCheckpointBlobStore,
    ) -> AgentResult<RollingTranscript> {
        if !self.valid() {
            return Err(AgentError::Context(
                "invalid rolling transcript size".into(),
            ));
        }
        let bytes = store.get(self.digest, self.bytes)?;
        if bytes.len() != self.bytes || ContentDigest::sha256_bytes(&bytes) != self.digest {
            return Err(AgentError::Context(
                "rolling transcript digest mismatch".into(),
            ));
        }
        let (task, transcript): (String, RollingTranscript) = serde_json::from_slice(&bytes)
            .map_err(|error| AgentError::Context(format!("decode rolling transcript: {error}")))?;
        if task != owner || self != &Self::for_body(&bytes, &transcript) {
            return Err(AgentError::Context(
                "rolling transcript owner or receipt mismatch".into(),
            ));
        }
        Ok(transcript)
    }
}

pub(super) struct StoredTask {
    pub(super) key: String,
    pub(super) original: Arc<RollingTranscript>,
    pub(super) archive: Archive,
}

pub(super) fn snapshot(
    mut state: RollingState,
    store: &dyn ContextCheckpointBlobStore,
) -> AgentResult<(serde_json::Value, Vec<StoredTask>)> {
    let focused = state.focus_key();
    let mut stored = Vec::new();
    for (key, value) in &mut state.tasks {
        let TaskTranscript::Resident(transcript) = value else {
            continue;
        };
        if focused.as_ref() == Some(key) {
            continue;
        }
        let body = serde_json::to_vec(&(key, &**transcript))
            .map_err(|error| AgentError::Internal(format!("encode rolling transcript: {error}")))?;
        if body.len() > MAX_BODY_BYTES {
            // Preserve data created by older or unbounded engines inline.
            continue;
        }
        let archive = Archive::for_body(&body, transcript);
        store.put(archive.digest, &body)?;
        stored.push(StoredTask {
            key: key.clone(),
            original: Arc::clone(transcript),
            archive: archive.clone(),
        });
        *value = TaskTranscript::Stored { archive };
    }
    Ok((encode(&state)?, stored))
}

/// Restore and reclamation must agree on the owner and form of every reference.
pub(super) fn decode(data: serde_json::Value) -> AgentResult<RollingState> {
    // An untagged union must not treat an ambiguous archive as resident and
    // silently omit one of its possible references from the sweep.
    if data
        .get("tasks")
        .and_then(serde_json::Value::as_object)
        .is_some_and(|tasks| {
            tasks.values().any(|value| {
                value
                    .as_object()
                    .is_some_and(|row| row.contains_key("archive") && row.len() != 1)
            })
        })
    {
        return Err(AgentError::Context(
            "ambiguous retained Rolling archive reference".into(),
        ));
    }
    let state: RollingState = serde_json::from_value(data).map_err(|error| {
        AgentError::Context(format!("decode retained Rolling checkpoint: {error}"))
    })?;
    let focused = state.focus_key();
    for (key, history) in &state.tasks {
        if let TaskTranscript::Stored { archive } = history
            && (!archive.valid()
                || focused.as_ref() == Some(key)
                || key.parse::<agent_contracts::TaskId>().is_err())
        {
            return Err(AgentError::Context(
                "invalid retained Rolling archive reference".into(),
            ));
        }
    }
    Ok(state)
}

/// Parse the Rolling format before using its archive digests as deletion roots.
pub fn rolling_checkpoint_body_digests(data: serde_json::Value) -> AgentResult<Vec<ContentDigest>> {
    Ok(decode(data)?
        .tasks
        .into_values()
        .filter_map(|entry| match entry {
            TaskTranscript::Stored { archive } => Some(archive.digest),
            TaskTranscript::Resident(_) => None,
        })
        .collect())
}

pub(super) fn encode(state: &RollingState) -> AgentResult<serde_json::Value> {
    serde_json::to_value(state)
        .map_err(|error| AgentError::Internal(format!("rolling checkpoint: {error}")))
}

pub(super) fn stored_without_store() -> AgentError {
    AgentError::Context("rolling checkpoint references require the original context store".into())
}

#[cfg(test)]
mod tests {
    use super::super::RollingSummaryEngine;
    use super::*;
    use agent_contracts::{ContextEngine, ContextIngress, ContextQuery, FocusState, TaskId};
    use std::{collections::BTreeMap, sync::Mutex};

    #[derive(Default)]
    struct Bodies {
        files: Mutex<BTreeMap<ContentDigest, Vec<u8>>>,
    }

    impl ContextCheckpointBlobStore for Bodies {
        fn put(&self, digest: ContentDigest, body: &[u8]) -> AgentResult<()> {
            self.files
                .lock()
                .unwrap()
                .entry(digest)
                .or_insert_with(|| body.to_vec());
            Ok(())
        }

        fn get(&self, digest: ContentDigest, _size: usize) -> AgentResult<Vec<u8>> {
            self.files
                .lock()
                .unwrap()
                .get(&digest)
                .cloned()
                .ok_or_else(|| AgentError::Storage("missing body".into()))
        }
    }

    async fn focus(engine: &dyn ContextEngine, id: TaskId) -> AgentResult<()> {
        engine
            .ingest(ContextIngress::FocusChanged {
                focus: FocusState::for_task(id, "Review the current task"),
            })
            .await
    }

    async fn record(engine: &dyn ContextEngine, text: &str) {
        engine
            .ingest(ContextIngress::AssistantMessage {
                content: text.into(),
            })
            .await
            .unwrap();
    }

    async fn contains(engine: &dyn ContextEngine, marker: &str) -> bool {
        engine
            .materialize(ContextQuery {
                current_input: "Continue".into(),
                budget_tokens: 2048,
                hints: Default::default(),
            })
            .await
            .unwrap()
            .items
            .iter()
            .any(|item| item.content == marker)
    }

    #[tokio::test]
    async fn archives_only_inactive_bodies_and_restores_each_historical_version() {
        let a = TaskId::new();
        let b = TaskId::new();
        let standalone = RollingSummaryEngine::new();
        focus(&standalone, a).await.unwrap();
        record(&standalone, "first revision in task A").await;
        focus(&standalone, b).await.unwrap();
        record(&standalone, "task B observation").await;

        let store = Arc::new(Bodies::default());
        let engine = RollingSummaryEngine::new().with_checkpoint_store(store.clone());
        let old_inline = standalone.checkpoint().await.unwrap();
        engine.restore(old_inline).await.unwrap();
        let initial = engine.checkpoint().await.unwrap();
        let mut ambiguous = initial.clone();
        ambiguous["tasks"][a.to_string()]["records"] = serde_json::json!([]);
        ambiguous["tasks"][a.to_string()]["collapsed"] = serde_json::json!(0);
        assert!(rolling_checkpoint_body_digests(ambiguous.clone()).is_err());
        assert!(engine.restore(ambiguous).await.is_err());
        assert!(contains(&engine, "task B observation").await);
        assert!(initial["tasks"][a.to_string()]["archive"].is_object());
        assert!(initial["tasks"][b.to_string()]["records"].is_array());
        assert!(standalone.restore(initial.clone()).await.is_err());
        let checkpoint_count = store.files.lock().unwrap().len();
        engine.checkpoint().await.unwrap();
        assert_eq!(store.files.lock().unwrap().len(), checkpoint_count);

        focus(&engine, a).await.unwrap();
        assert!(contains(&engine, "first revision in task A").await);
        assert!(!contains(&engine, "task B observation").await);
        record(&engine, "second revision in task A").await;
        focus(&engine, b).await.unwrap();
        let updated = engine.checkpoint().await.unwrap();
        assert_ne!(
            initial["tasks"][a.to_string()],
            updated["tasks"][a.to_string()]
        );
        let restored = RollingSummaryEngine::new().with_checkpoint_store(store);
        restored.restore(initial).await.unwrap();
        focus(&restored, a).await.unwrap();
        assert!(contains(&restored, "first revision in task A").await);
        assert!(!contains(&restored, "second revision in task A").await);
        restored.restore(updated).await.unwrap();
        assert_eq!(restored.diagnostics().await.unwrap().cold_items, 2);
        focus(&restored, a).await.unwrap();
        assert!(contains(&restored, "second revision in task A").await);
    }

    #[tokio::test]
    async fn corrupt_or_cross_owned_body_cannot_change_focus() {
        let a = TaskId::new();
        let b = TaskId::new();
        let c = TaskId::new();
        let store = Arc::new(Bodies::default());
        let engine = RollingSummaryEngine::new().with_checkpoint_store(store.clone());
        for (task, marker) in [(a, "A evidence"), (b, "B evidence"), (c, "C evidence")] {
            focus(&engine, task).await.unwrap();
            record(&engine, marker).await;
        }
        let initial = engine.checkpoint().await.unwrap();
        let mut misdirected = initial.clone();
        misdirected["tasks"][a.to_string()] = initial["tasks"][b.to_string()].clone();
        engine.restore(misdirected).await.unwrap();
        assert!(focus(&engine, a).await.is_err());
        assert!(contains(&engine, "C evidence").await);

        let digest: ContentDigest =
            serde_json::from_value(initial["tasks"][a.to_string()]["archive"]["digest"].clone())
                .unwrap();
        let bytes = store.files.lock().unwrap().remove(&digest).unwrap();
        engine.restore(initial).await.unwrap();
        assert!(focus(&engine, a).await.is_err());
        assert!(engine.inspect(32).await.is_err());
        let mut corrupted = bytes.clone();
        corrupted[0] ^= 1;
        store.files.lock().unwrap().insert(digest, corrupted);
        assert!(focus(&engine, a).await.is_err());
        assert_eq!(engine.diagnostics().await.unwrap().focus_task_id, Some(c));
        assert!(contains(&engine, "C evidence").await);
        store.files.lock().unwrap().insert(digest, bytes);
        focus(&engine, a).await.unwrap();
        assert!(contains(&engine, "A evidence").await);
    }
}
