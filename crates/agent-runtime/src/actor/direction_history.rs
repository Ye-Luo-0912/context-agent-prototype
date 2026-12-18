//! Attribute work to the input it actually followed, without treating an
//! answer as acceptance or deciding which user requirements still apply.
use super::{ActiveTurn, RuntimeActor, evidence_review::admitted_file_window};
use crate::{execution::AnsweredReads, task::TaskRecord};
use agent_contracts::{
    ContentDigest, DirectiveSource, ModelMessage, TurnFrameStep, path_exactly_in_directive,
};

fn version_key(path: &str, revision: &str) -> ContentDigest {
    ContentDigest::sha256_bytes(format!("{path}\0{revision}").as_bytes())
}

pub(super) fn capture(turn: &ActiveTurn, task: &TaskRecord) -> Option<Box<AnsweredReads>> {
    let input = &task.current_directive.as_ref()?.input;
    let source = DirectiveSource {
        task_id: task.id,
        input_id: input.input_id?,
        digest: input.digest.as_deref()?.parse().ok()?,
        revision: turn.execution.directive_revision,
    };
    if source.revision == 0
        || input.turn_id != Some(turn.turn_id)
        || source.digest != ContentDigest::sha256_bytes(turn.turn_frame.user_message.as_bytes())
    {
        return None;
    }
    let mut versions = Vec::new();
    let mut incomplete_read = false;
    for step in &turn.turn_frame.steps {
        let TurnFrameStep::ToolResult { output, facts, .. } = step else {
            continue;
        };
        if output.tool_name != "fs.read" {
            continue;
        }
        let Some(w) = facts
            .as_ref()
            .and_then(|f| admitted_file_window(output, f))
            .filter(|w| w.covers_file && w.revision.is_some())
        else {
            incomplete_read = true;
            continue;
        };
        // Keep only bounded, recoverable references, never arbitrary paths,
        // assistant declarations or checkpointed copies of the file text.
        if let Some(rev) = &w.revision
            && turn
                .execution
                .carried_reads
                .iter()
                .any(|r| r.window == w && r.validate())
        {
            let key = version_key(&w.path, rev);
            if !versions.contains(&key) {
                versions.push(key);
            }
        }
    }
    (!versions.is_empty()).then(|| {
        Box::new(AnsweredReads {
            source,
            versions,
            incomplete_read,
        })
    })
}

pub(super) struct PriorActivity<'a> {
    record: &'a AnsweredReads,
    paths: Vec<(&'a str, &'a str)>,
    directive: &'a str,
    open_loops: usize,
    protected: bool,
}

impl PriorActivity<'_> {
    pub(super) fn message(&self) -> Option<ModelMessage> {
        let paths: Vec<_> = self.paths.iter().map(|(p, _)| *p).collect();
        let named: Vec<_> = paths
            .iter()
            .filter(|path| path_exactly_in_directive(self.directive, path))
            .collect();
        let mut data = serde_json::json!({
            "earlier_user_input":self.record.source.input_id,
            "response_delivered":true,
            "full_reads_in_that_turn":paths,
            "open_loops_recorded":self.open_loops,
        });
        if self.record.incomplete_read {
            data["partial_or_failed_read_in_that_turn"] = serde_json::json!(true);
        }
        if !named.is_empty() {
            data["named_again"] = serde_json::json!(named);
        }
        let content = data.to_string();
        if content.len() > 1024 {
            return None;
        }
        let mut msg = ModelMessage::user(content);
        msg.name = Some("earlier_activity".into());
        Some(msg)
    }

    pub(super) fn optional(&self, path: &str, revision: &str) -> bool {
        !self.protected
            && self.paths.contains(&(path, revision))
            && !path_exactly_in_directive(self.directive, path)
    }
}

impl RuntimeActor {
    pub(super) fn prior_read_activity(&self) -> Option<PriorActivity<'_>> {
        if !self.services.direction_history {
            return None;
        }
        let turn = self.state.turn.as_ref()?;
        let task = self.state.tasks.get(self.state.task_id?)?;
        let state = &turn.execution;
        let record = state.answered_reads.as_deref()?;
        let (directive, prior) = turn.verification_directives(task);
        let last = prior.last()?;
        let src = &record.source;
        if !task.directive_history.complete
            || task.directive_history.explicitly_edited
            || task.id != src.task_id
            || src.revision.checked_add(1) != Some(state.directive_revision)
            || last.input_id != src.input_id
            || ContentDigest::sha256_bytes(last.content.as_bytes()) != src.digest
            || directive == last.content
        {
            return None;
        }
        let mut paths = Vec::new();
        // A new read can rotate the small sealed-body cache. A matching
        // historical identity remains useful, but never counts as coverage.
        for fact in &state.checked_files {
            if record
                .versions
                .contains(&version_key(&fact.path, &fact.digest))
            {
                paths.push((fact.path.as_str(), fact.digest.as_str()));
            }
        }
        if paths.is_empty() {
            return None;
        }
        paths.sort_unstable();
        let open_loops = task.anchor.open_loops.len();
        let protected = record.incomplete_read
            || open_loops > 0
            || !task.anchor.next_action.is_empty()
            || !task.anchor.validation_checks.is_empty()
            || !task.anchor.acceptance_criteria.is_empty()
            || !task.anchor.constraints.is_empty()
            || state.has_unmet_obligation()
            || state.has_failures()
            || state.open_obligation_count() > 0;
        Some(PriorActivity {
            record,
            paths,
            directive,
            open_loops,
            protected,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::{ExecutionState, validate_resume};
    use agent_contracts::{RuntimeInputId, TaskId};

    fn reads() -> AnsweredReads {
        AnsweredReads {
            source: DirectiveSource {
                task_id: TaskId::new(),
                input_id: RuntimeInputId::new(),
                digest: ContentDigest::sha256_bytes(b"Inspect prior logs."),
                revision: 1,
            },
            versions: vec![version_key("old.log", "r1")],
            incomplete_read: false,
        }
    }

    #[test]
    fn historical_attribution_is_optional_bounded_and_version_specific() {
        let mut state = ExecutionState {
            directive_revision: 2,
            ..Default::default()
        };
        let absent = serde_json::to_value(&state).unwrap();
        assert!(absent.get("answered_reads").is_none());
        assert!(
            serde_json::from_value::<ExecutionState>(absent)
                .unwrap()
                .answered_reads
                .is_none()
        );
        let stamp = reads();
        assert_ne!(stamp.versions[0], version_key("old.log", "r2"));
        assert_ne!(stamp.versions[0], version_key("other.log", "r1"));
        state.answered_reads = Some(Box::new(stamp.clone()));
        assert!(validate_resume(&state).is_ok());
        for versions in [
            vec![],
            vec![stamp.versions[0]; 2],
            (0..=crate::execution::body_cache::MAX_CARRIED_READS)
                .map(|i| version_key("a", &i.to_string()))
                .collect(),
        ] {
            state.answered_reads = Some(Box::new(AnsweredReads {
                versions,
                ..stamp.clone()
            }));
            assert!(validate_resume(&state).is_err());
        }
        state.directive_revision = 0;
        assert!(
            validate_resume(&ExecutionState {
                answered_reads: Some(Box::new(stamp)),
                ..state
            })
            .is_err()
        );
    }

    #[test]
    fn earlier_response_cannot_mark_a_task_done_or_displace_named_work() {
        let stamp = reads();
        let mut projection = PriorActivity {
            record: &stamp,
            paths: vec![("old.log", "r1")],
            directive: "Review next file.",
            open_loops: 0,
            protected: false,
        };
        assert!(projection.optional("old.log", "r1"));
        assert!(!projection.optional("old.log", "r2"));
        projection.directive = "Recheck old.log before the release.";
        assert!(!projection.optional("old.log", "r1"));
        let message = projection.message().unwrap();
        assert_eq!(message.role, agent_contracts::ModelRole::User);
        let labels: serde_json::Value = serde_json::from_str(&message.content).unwrap();
        assert_eq!(labels["named_again"][0], "old.log");
        assert!(labels.get("task_completed").is_none());
        projection.directive = "Review next file.";
        projection.protected = true;
        assert!(!projection.optional("old.log", "r1"));
    }
}
