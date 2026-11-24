//! Task-owned original user directions. This preserves source text rather
//! than asking a model summary to decide which requirements can be forgotten.
use crate::{TaskDirective, task::TaskRecord};
use agent_contracts::{
    AgentError, AgentResult, ContentDigest, TaskId, USER_INPUT_MAX_BYTES, UserDirectiveView,
};
use agent_workspace::Workspace;
use serde::{Deserialize, Serialize};

pub const MAX_PRIOR_USER_DIRECTIVES: usize = 32;
pub const MAX_RETAINED_USER_DIRECTIVE_BYTES: u64 = (USER_INPUT_MAX_BYTES * 4) as u64;

#[derive(Debug, Clone, Serialize)]
pub struct TaskUserDirections {
    pub task_id: TaskId,
    pub revision: u64,
    pub complete: bool,
    pub prior: Vec<agent_contracts::RuntimeInputEnvelope>,
    pub current: Option<agent_contracts::RuntimeInputEnvelope>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskDirectiveHistory {
    /// Compare-and-swap basis for explicit source management. This is
    /// independent of execution's directive revision and its evidence.
    #[serde(default)]
    pub management_revision: u64,
    /// False on legacy checkpoints: absence is never proof of completeness.
    #[serde(default)]
    pub complete: bool,
    #[serde(default)]
    pub explicitly_edited: bool,
    #[serde(default)]
    pub prior: Vec<TaskDirective>,
}

pub(crate) struct DirectivePlan {
    pub(crate) history: TaskDirectiveHistory,
    pub(crate) control_dialogue: bool,
}

impl TaskRecord {
    /// Validate against the current source set without mutating the task.
    /// Both queued-input preflight and actual turn admission use this plan.
    pub(crate) fn plan_user_direction(
        &self,
        incoming: Option<&TaskDirective>,
        replace_history: bool,
    ) -> AgentResult<DirectivePlan> {
        let control_dialogue = !replace_history
            && self.current_directive.is_some()
            && incoming.is_some_and(continuation_only);
        let incoming = if control_dialogue { None } else { incoming };
        if incoming.is_some() && self.resume.directive_revision == u64::MAX {
            return Err(AgentError::InvalidRequest(
                "user directive revision exhausted".into(),
            ));
        }
        let history = self.directive_history.for_input(
            self.id,
            self.current_directive.as_ref(),
            incoming,
            replace_history,
        )?;
        Ok(DirectivePlan {
            history,
            control_dialogue,
        })
    }
}

impl TaskDirectiveHistory {
    pub(crate) fn new_task() -> Self {
        Self {
            management_revision: 0,
            complete: true,
            explicitly_edited: false,
            prior: Vec::new(),
        }
    }
    pub(crate) fn is_legacy_empty(&self) -> bool {
        self.management_revision == 0
            && !self.complete
            && !self.explicitly_edited
            && self.prior.is_empty()
    }
    pub(crate) fn validate(
        &self,
        task_id: TaskId,
        current: Option<&TaskDirective>,
    ) -> AgentResult<()> {
        if self.prior.len() > MAX_PRIOR_USER_DIRECTIVES {
            return Err(invalid("too many retained user directions"));
        }
        let mut ids = std::collections::HashSet::new();
        let mut bytes = 0u64;
        for source in self.prior.iter().chain(current) {
            source.validate(task_id)?;
            if !ids.insert(source.input.input_id) {
                return Err(invalid("duplicate input identity"));
            }
            bytes = bytes
                .checked_add(source.input.bytes)
                .ok_or_else(|| invalid("byte count overflow"))?;
        }
        if bytes > MAX_RETAINED_USER_DIRECTIVE_BYTES {
            return Err(invalid(
                "retained user directions exceed the byte bound; explicitly replace or retire old directions",
            ));
        }
        Ok(())
    }
    pub(crate) fn for_input(
        &self,
        task_id: TaskId,
        current: Option<&TaskDirective>,
        incoming: Option<&TaskDirective>,
        replace: bool,
    ) -> AgentResult<Self> {
        self.validate(task_id, current)?;
        let mut next = if replace {
            Self::new_task()
        } else {
            self.clone()
        };
        if replace {
            next.explicitly_edited = true;
        }
        if let Some(incoming) = incoming {
            next.management_revision = self
                .management_revision
                .checked_add(1)
                .ok_or_else(|| invalid("user-direction management revision exhausted"))?;
            if !replace
                && let Some(previous) = current
                && !continuation_only(previous)
            {
                next.prior.retain(|old| !same_body(old, previous));
                next.prior.push(previous.clone());
            }
            // Keep the newest occurrence of an identical instruction. Moving
            // it to the current slot preserves reassertion after an amendment.
            next.prior.retain(|old| !same_body(old, incoming));
            next.validate(task_id, Some(incoming))?;
        }
        Ok(next)
    }
    pub(crate) async fn resolve(
        &self,
        task_id: TaskId,
        workspace: Option<&Workspace>,
    ) -> AgentResult<Vec<UserDirectiveView>> {
        self.validate(task_id, None)?;
        let mut out = Vec::with_capacity(self.prior.len());
        for source in &self.prior {
            out.push(UserDirectiveView {
                input_id: source.input.input_id.expect("validated input"),
                content: source.resolve(task_id, workspace).await?,
            });
        }
        Ok(out)
    }
}

fn same_body(a: &TaskDirective, b: &TaskDirective) -> bool {
    a.input.bytes == b.input.bytes && a.input.digest.is_some() && a.input.digest == b.input.digest
}
pub(crate) fn continuation_only(source: &TaskDirective) -> bool {
    let text = &source.input.preview;
    if text.len() as u64 != source.input.bytes
        || Some(ContentDigest::sha256_bytes(text.as_bytes()).to_string()) != source.input.digest
    {
        return false;
    }
    matches!(
        text.trim()
            .trim_end_matches(['.', '!', '。', '！'])
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "continue" | "go on" | "继续" | "继续执行"
    )
}
fn invalid(detail: &str) -> AgentError {
    AgentError::InvalidRequest(format!("retained user directions: {detail}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::{InputLifecycle, RuntimeInputEnvelope, RuntimeInputId};

    fn source(task: TaskId, text: &str) -> TaskDirective {
        let input = RuntimeInputEnvelope::user_dialogue(
            text,
            Some(RuntimeInputId::new()),
            Some(task),
            None,
            None,
            None,
        )
        .with_lifecycle(InputLifecycle::Applied);
        TaskDirective::capture(task, text, input).unwrap()
    }

    #[test]
    fn continuation_rounds_are_bounded_and_reassertions_keep_order() {
        let task = TaskId::new();
        let first = source(task, "Keep API v1.");
        let amendment = source(task, "API v2 is allowed for the new module.");
        let mut history = TaskDirectiveHistory::new_task()
            .for_input(task, Some(&first), Some(&amendment), false)
            .unwrap();
        let reasserted = source(task, "Keep API v1.");
        history = history
            .for_input(task, Some(&amendment), Some(&reasserted), false)
            .unwrap();
        assert_eq!(history.prior.len(), 1);
        assert_eq!(history.prior[0].input.input_id, amendment.input.input_id);
        let mut current = reasserted;
        for text in ["continue", "继续", "继续执行！", " go on. "]
            .into_iter()
            .cycle()
            .take(1000)
        {
            let incoming = source(task, text);
            history = history
                .for_input(task, Some(&current), Some(&incoming), false)
                .unwrap();
            current = incoming;
        }
        assert_eq!(history.prior.len(), 2);
        assert_eq!(history.prior[1].input.preview, "Keep API v1.");
        assert!(!continuation_only(&source(
            task,
            "continue, but do not edit tests"
        )));
    }

    #[test]
    fn capacity_refuses_without_evicting_and_explicit_replace_recovers() {
        let task = TaskId::new();
        let history = TaskDirectiveHistory {
            management_revision: 0,
            complete: true,
            explicitly_edited: false,
            prior: (0..MAX_PRIOR_USER_DIRECTIVES)
                .map(|i| source(task, &format!("constraint {i}")))
                .collect(),
        };
        let current = source(task, "current constraint");
        let incoming = source(task, "new constraint");
        assert!(
            history
                .for_input(task, Some(&current), Some(&incoming), false)
                .is_err()
        );
        assert_eq!(history.prior.len(), MAX_PRIOR_USER_DIRECTIVES);
        let replaced = history
            .for_input(task, Some(&current), Some(&incoming), true)
            .unwrap();
        assert!(replaced.complete && replaced.explicitly_edited && replaced.prior.is_empty());
        let large = "x".repeat(USER_INPUT_MAX_BYTES);
        let mut history = TaskDirectiveHistory::new_task();
        history.prior = (0..4).map(|_| source(task, &large)).collect();
        assert!(history.validate(task, Some(&current)).is_err());
    }

    #[test]
    fn legacy_coverage_and_checkpoint_identities_fail_closed() {
        let task = TaskId::new();
        let current = source(task, "current");
        let incoming = source(task, "new");
        let legacy: TaskDirectiveHistory = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.management_revision, 0);
        assert!(
            !legacy
                .for_input(task, Some(&current), Some(&incoming), false)
                .unwrap()
                .complete
        );
        let mut history = TaskDirectiveHistory::new_task();
        history.prior.push(current.clone());
        assert!(history.validate(task, Some(&current)).is_err());
        assert!(history.validate(TaskId::new(), None).is_err());
        history.prior[0].input.authority = agent_contracts::InputAuthority::EvidenceOnly;
        assert!(history.validate(task, None).is_err());
    }

    #[test]
    fn management_revision_advances_only_for_new_input_and_survives_replacement() {
        let task = TaskId::new();
        let first = source(task, "Keep API v1.");
        let second = source(task, "Allow API v2 for export.");
        let history = TaskDirectiveHistory::new_task()
            .for_input(task, None, Some(&first), false)
            .unwrap();
        assert_eq!(history.management_revision, 1);
        let continued = history.for_input(task, Some(&first), None, false).unwrap();
        assert_eq!(continued.management_revision, 1);
        let replaced = continued
            .for_input(task, Some(&first), Some(&second), true)
            .unwrap();
        assert_eq!(replaced.management_revision, 2);
        assert!(replaced.prior.is_empty() && replaced.explicitly_edited);
        let restored: TaskDirectiveHistory =
            serde_json::from_value(serde_json::to_value(&replaced).unwrap()).unwrap();
        assert_eq!(restored.management_revision, 2);
        let exhausted = TaskDirectiveHistory {
            management_revision: u64::MAX,
            ..restored
        };
        assert!(
            exhausted
                .for_input(task, Some(&second), Some(&first), true)
                .is_err()
        );
        assert_eq!(exhausted.management_revision, u64::MAX);
    }
}
