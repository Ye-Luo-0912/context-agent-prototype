//! Explicit operator edits of retained user sources. Models cannot invoke
//! these commands through task.manage or construct new user authority here.
use super::*;

impl RuntimeActor {
    /// Record an installed management revision without retaining the TaskId.
    /// This is only a process-local stale-view fence, never task authority.
    pub(super) fn observe_user_direction_management_revision(&mut self, revision: u64) {
        self.state.user_direction_management_high_water = Some(
            self.state
                .user_direction_management_high_water
                .map_or(revision, |seen| seen.max(revision)),
        );
    }

    pub(super) fn user_direction_view(&self) -> Option<crate::TaskUserDirections> {
        let task = self
            .state
            .tasks
            .active()
            .and_then(|id| self.state.tasks.get(id))?;
        Some(crate::TaskUserDirections {
            task_id: task.id,
            revision: task.directive_history.management_revision,
            complete: task.directive_history.complete,
            prior: task
                .directive_history
                .prior
                .iter()
                .map(|d| d.input.clone())
                .collect(),
            current: task.current_directive.as_ref().map(|d| d.input.clone()),
        })
    }
    pub(super) fn check_user_direction_basis(
        &self,
        task_id: TaskId,
        revision: u64,
    ) -> AgentResult<()> {
        self.ensure_idle()?;
        let task = self
            .state
            .tasks
            .get(task_id)
            .ok_or_else(|| AgentError::InvalidRequest("task not found".into()))?;
        if self.state.tasks.active() != Some(task_id)
            || task.status == crate::task::TaskStatus::Completed
            || task.directive_history.management_revision != revision
        {
            return Err(AgentError::InvalidRequest("user directions changed or task is no longer active; read the current sources before editing".into()));
        }
        Ok(())
    }
    pub(super) async fn forget_prior_user_directions(
        &mut self,
        task_id: TaskId,
        base_revision: u64,
        input_ids: Vec<RuntimeInputId>,
    ) -> AgentResult<u64> {
        self.check_user_direction_basis(task_id, base_revision)?;
        let ids: HashSet<_> = input_ids.iter().copied().collect();
        if ids.is_empty()
            || ids.len() != input_ids.len()
            || ids.len() > crate::directive_history::MAX_PRIOR_USER_DIRECTIVES
        {
            return Err(AgentError::InvalidRequest(
                "retire 1..32 distinct prior input identities".into(),
            ));
        }
        let task = self.state.tasks.get(task_id).expect("checked task");
        let selected: Vec<_> = task
            .directive_history
            .prior
            .iter()
            .filter(|d| d.input.input_id.is_some_and(|id| ids.contains(&id)))
            .map(|d| d.input.clone())
            .collect();
        if selected.len() != ids.len() {
            return Err(AgentError::InvalidRequest("retirement must name this task's prior sources; replace the current input explicitly instead".into()));
        }
        let revision = base_revision.checked_add(1).ok_or_else(|| {
            AgentError::InvalidRequest("user-direction management revision exhausted".into())
        })?;
        let execution_revision = task
            .resume
            .directive_revision
            .checked_add(1)
            .ok_or_else(|| AgentError::InvalidRequest("directive revision exhausted".into()))?;
        self.authorize_user_direction_edit(
            serde_json::json!({"operation":"retire","task_id":task_id,
            "base_revision":base_revision,"sources":selected}),
        )
        .await?;
        self.bump_generation()?;
        self.core
            .emit_event(RuntimeEvent::TaskUserDirectionsChanged {
                task_id,
                directive_revision: execution_revision,
                retired_input_ids: input_ids,
            })
            .await?;
        let task = self.state.tasks.get_mut(task_id).expect("checked task");
        task.directive_history
            .prior
            .retain(|d| !d.input.input_id.is_some_and(|id| ids.contains(&id)));
        task.directive_history.explicitly_edited = true;
        task.resume
            .investigations
            .retain(|v| !ids.contains(&v.input_id));
        task.directive_history.management_revision = revision;
        task.resume.on_user_directions_changed();
        self.observe_user_direction_management_revision(revision);
        self.state.completion_refusal_surfaced_for = None;
        if self.checkpoint_store().is_some() {
            self.accrue_checkpoint_debt(crate::checkpoint::CheckpointDebtReason::DirectiveApplied);
        }
        Ok(revision)
    }
}
