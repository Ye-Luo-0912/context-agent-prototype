//! Actor-owned, ordered delivery of task-bound user instructions.
use super::*;
use crate::task::TaskRecord;
use agent_platform_protocol::{InputDelivery, WorkInputAction, WorkInputReceipt, WorkInputRequest};
mod store;
pub(in crate::actor) use store::Inbox;
use store::{HEAD_FILE, LEGACY_FILE, MAX_PENDING, Record, storage};

const MAX_DEFERRED_INPUT_EVENTS: usize = 8192;

impl Record {
    fn dialogue(&self, body: &str) -> RuntimeInputEnvelope {
        let mut input = RuntimeInputEnvelope::user_dialogue(
            body,
            Some(self.id),
            Some(self.task),
            None,
            None,
            None,
        );
        input.causal_parent = self.parent;
        input
    }

    fn can_apply(&self, task: &TaskRecord) -> bool {
        if self
            .expected_revision
            .is_some_and(|rev| rev != task.resume.directive_revision)
        {
            return false;
        }
        let body = self.body.as_deref().expect("queued input body");
        crate::TaskDirective::capture(task.id, body, self.dialogue(body))
            .and_then(|source| task.plan_user_direction(Some(&source), false))
            .is_ok()
    }
}

impl RuntimeActor {
    /// Retain mutation ownership while a blocking publisher runs. Reads are
    /// served from the actor's last installed receipts and ordered fields.
    async fn await_receipt_io<T>(
        &mut self,
        mut worker: JoinHandle<AgentResult<T>>,
    ) -> AgentResult<T> {
        let Some(mut observations) = self.state.observations.take() else {
            return worker.await.map_err(storage)?;
        };
        let result = loop {
            tokio::select! {
                biased;
                result = &mut worker => break result,
                request = observations.recv() => {
                    match request {
                        Some(observation) => self.observe(observation),
                        None => break worker.await,
                    }
                }
            }
        };
        self.state.observations = Some(observations);
        result.map_err(storage)?
    }

    async fn write_input_records(&mut self, changes: Vec<Record>) -> AgentResult<()> {
        if changes.is_empty() {
            return Ok(());
        }
        let disk = match self.state.inbox.prepare(&changes)? {
            Some(write) => {
                let worker = tokio::task::spawn_blocking(move || write.commit());
                match self.await_receipt_io(worker).await {
                    Ok(disk) => Some(disk),
                    Err(error) => {
                        let reason =
                            format!("could not confirm input receipt publication: {error}");
                        self.require_effect_recovery(reason.clone()).await;
                        return Err(AgentError::RecoveryRequired(reason));
                    }
                }
            }
            None => None,
        };
        self.state.inbox.install(changes, disk);
        Ok(())
    }

    async fn settle_input(
        &mut self,
        id: RuntimeInputId,
        state: InputDelivery,
        applied: Option<(TurnId, u64)>,
    ) -> AgentResult<()> {
        let mut next = self
            .state
            .inbox
            .get(id)
            .cloned()
            .ok_or_else(|| storage("missing input"))?;
        next.state = state;
        next.body = None;
        if let Some((turn, revision)) = applied {
            next.turn = Some(turn);
            next.revision = Some(revision);
        }
        self.write_input_records(vec![next]).await
    }

    pub(super) async fn open_steering_inbox(&mut self) -> AgentResult<()> {
        if self.state.inbox.disk.is_some() {
            return self.reconcile_input_checkpoint().await;
        }
        let Some(workspace) = self.services.artifact_workspace() else {
            return Ok(());
        };
        let dir = workspace.state_dir().to_path_buf();
        let Some((marker, publish)) = self
            .core
            .authority_checkpoint_marker()?
            .zip(self.services.state_file_publisher())
        else {
            if dir.join(LEGACY_FILE).exists() || dir.join(HEAD_FILE).exists() {
                return Err(AgentError::RecoveryRequired(
                    "input receipt store requires durable authority".into(),
                ));
            }
            return Ok(());
        };
        if !self.state.inbox.records().is_empty() {
            return Err(AgentError::InvalidRequest(
                "enable durable inputs before accepting steering".into(),
            ));
        }
        let journal = marker.journal_id;
        let worker = tokio::task::spawn_blocking(move || Inbox::open(dir, journal, publish));
        self.state.inbox = self.await_receipt_io(worker).await?;
        self.reconcile_input_checkpoint().await?;
        let disk = self.state.inbox.disk.clone().expect("durable inbox");
        self.await_receipt_io(tokio::task::spawn_blocking(move || {
            disk.reclaim_unselected();
            Ok(())
        }))
        .await
    }

    pub(super) fn check_steering_restore(&self, checkpoint: &RuntimeCheckpoint) -> AgentResult<()> {
        if self.state.inbox.disk.is_none() {
            return Ok(());
        }
        let targets: HashMap<_, _> = checkpoint.tasks.tasks.iter().map(|t| (t.id, t)).collect();
        for row in self.state.inbox.records() {
            if matches!(
                row.state,
                InputDelivery::Queued | InputDelivery::Paused | InputDelivery::Applied
            ) && self
                .state
                .tasks
                .get(row.task)
                .is_some_and(|t| t.status != crate::task::TaskStatus::Completed)
                && !targets.contains_key(&row.task)
            {
                return Err(AgentError::InvalidRequest(
                    "restore would discard a task with input receipts".into(),
                ));
            }
            if row.state == InputDelivery::Applied
                && let Some(task) = targets.get(&row.task)
                && task.resume.steering_sequence.unwrap_or(0) < row.sequence
            {
                return Err(AgentError::InvalidRequest(
                    "restore would rewind an applied correction".into(),
                ));
            }
        }
        Ok(())
    }

    pub(super) async fn reconcile_input_checkpoint(&mut self) -> AgentResult<()> {
        let durable = self.state.inbox.disk.is_some();
        if durable {
            for task in self.state.tasks.list_records() {
                if let Some(sequence) = task.resume.steering_sequence
                    && self.state.inbox.at_sequence(sequence).is_none_or(|row| {
                        row.task != task.id
                            || !matches!(row.state, InputDelivery::Queued | InputDelivery::Applied)
                    })
                {
                    return Err(AgentError::RecoveryRequired(
                        "checkpoint refers to missing or inapplicable input receipts".into(),
                    ));
                }
            }
        }
        let mut changes = Vec::new();
        let mut targets = HashMap::new();
        for row in self.state.inbox.records() {
            let (task, completed) = *targets.entry(row.task).or_insert_with(|| {
                let task = self.state.tasks.get(row.task);
                let completed = task
                    .is_some_and(|t| t.status == crate::task::TaskStatus::Completed)
                    || self.state.tasks.completion_of(row.task).is_some();
                (task, completed)
            });
            // A snapshot can lack the original task after an interrupted first
            // admission. Keep the addressed input queryable until that task
            // can be restored or its owner explicitly withdraws it.
            if task.is_none() && !completed && !row.target_closed {
                continue;
            }
            if row.target_closed && task.is_some() && !completed {
                return Err(AgentError::RecoveryRequired(
                    "checkpoint would reopen a closed input target".into(),
                ));
            }
            let watermark = task.and_then(|t| t.resume.steering_sequence).unwrap_or(0);
            if durable
                && row.state == InputDelivery::Applied
                && task.is_some()
                && watermark < row.sequence
            {
                return Err(AgentError::RecoveryRequired(
                    "checkpoint predates applied steering".into(),
                ));
            }
            let target_closed = row.target_closed || completed;
            let state = match row.state {
                InputDelivery::Queued if watermark >= row.sequence => InputDelivery::Applied,
                InputDelivery::Queued | InputDelivery::Paused if target_closed => {
                    InputDelivery::TargetClosed
                }
                state => state,
            };
            if state == row.state && target_closed == row.target_closed {
                continue;
            }
            let mut next = row.clone();
            next.target_closed = target_closed;
            next.state = state;
            if state != InputDelivery::Queued {
                next.body = None;
            }
            if state == InputDelivery::Applied
                && row.state == InputDelivery::Queued
                && let Some(task) = task
            {
                next.turn = task.resume.steering_turn;
                next.revision = Some(task.resume.directive_revision);
            }
            changes.push(next);
        }
        self.write_input_records(changes).await
    }

    pub(super) fn input_receipts(
        &self,
        task: TaskId,
    ) -> agent_platform_protocol::TaskInputsResponse {
        let inbox = &self.state.inbox;
        let mut pending: Vec<_> = inbox
            .queued()
            .filter(|r| r.task == task)
            .chain(inbox.pause(task))
            .collect();
        pending.sort_unstable_by_key(|r| std::cmp::Reverse(r.sequence));
        let terminal = inbox
            .for_task(task)
            .rev()
            .filter(|r| !matches!(r.state, InputDelivery::Queued | InputDelivery::Paused));
        let receipts = pending
            .into_iter()
            .chain(terminal)
            .take(32)
            .map(|r| self.project_input_receipt(self.state.inbox.receipt_for(task, r.id, Some(r))))
            .collect();
        agent_platform_protocol::TaskInputsResponse {
            task_id: task,
            total: inbox.task_count(task),
            receipts,
        }
    }

    fn input_receipt(&self, task: TaskId, id: RuntimeInputId) -> WorkInputReceipt {
        self.project_input_receipt(self.state.inbox.receipt(task, id))
    }

    pub(super) fn query_input(
        &self,
        task: TaskId,
        id: RuntimeInputId,
    ) -> AgentResult<WorkInputReceipt> {
        self.ensure_serving()?;
        Self::validate_input_identity(task, id)?;
        Ok(self.input_receipt(task, id))
    }

    fn validate_input_identity(task: TaskId, id: RuntimeInputId) -> AgentResult<()> {
        if id.0.is_nil() || task.0.is_nil() {
            return Err(AgentError::InvalidRequest("invalid input identity".into()));
        }
        Ok(())
    }

    fn project_input_receipt(&self, mut receipt: WorkInputReceipt) -> WorkInputReceipt {
        let task = receipt.task_id;
        if receipt.state == InputDelivery::Queued && self.state.tasks.get(task).is_none() {
            receipt.state = InputDelivery::TargetUnavailable;
        }
        if receipt.state == InputDelivery::Paused
            && self.state.tasks.active() == Some(task)
            && (self.state.turn.is_some()
                || self.state.pending_tool_cleanup.is_some()
                || self.proof_cleanup_pending()
                || self.state.recovery_required)
        {
            receipt.state = InputDelivery::Pausing;
        }
        receipt
    }

    pub(super) async fn control_input(
        &mut self,
        request: WorkInputRequest,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) -> AgentResult<WorkInputReceipt> {
        let WorkInputRequest {
            task_id,
            input_id,
            action,
        } = request;
        if matches!(action, WorkInputAction::Query) {
            return self.query_input(task_id, input_id);
        }
        self.ensure_serving()?;
        Self::validate_input_identity(task_id, input_id)?;
        self.services.validate_task_workspace()?;
        if self.state.stopping {
            return Err(AgentError::InvalidRequest("runtime is stopping".into()));
        }
        if self.state.recovery_required {
            return Err(AgentError::RecoveryRequired(
                "input delivery is fenced".into(),
            ));
        }
        let result = self
            .control_input_inner(task_id, input_id, action, op_tx)
            .await;
        if !self.state.recovery_required
            && let Err(AgentError::RecoveryRequired(reason)) = &result
        {
            self.require_effect_recovery(reason.clone()).await
        }
        result
    }

    async fn control_input_inner(
        &mut self,
        task: TaskId,
        id: RuntimeInputId,
        action: WorkInputAction,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) -> AgentResult<WorkInputReceipt> {
        let digest = ContentDigest::sha256_bytes(&serde_json::to_vec(&action).map_err(storage)?);
        let existing = self.state.inbox.receipt(task, id);
        let active = self.state.tasks.active() == Some(task);
        match action {
            WorkInputAction::Query => unreachable!(),
            WorkInputAction::Withdraw => {
                if existing.state == InputDelivery::Queued {
                    if self
                        .state
                        .turn
                        .as_ref()
                        .and_then(|t| t.applied_input.as_ref())
                        .and_then(|i| i.input_id)
                        == Some(id)
                    {
                        return Err(AgentError::InvalidRequest(
                            "input application in progress".into(),
                        ));
                    }
                    self.settle_input(id, InputDelivery::Withdrawn, None)
                        .await?;
                }
            }
            WorkInputAction::Resume => {
                if existing.state == InputDelivery::Paused {
                    if !active {
                        return Err(AgentError::InvalidRequest(
                            "resume requires the original active task".into(),
                        ));
                    }
                    self.ensure_idle()?;
                    self.ensure_autonomous_budget_recovered()?;
                    let queued = self.settle_rejected_steering().await?;
                    self.settle_input(id, InputDelivery::Resumed, None).await?;
                    if queued || self.state.pending_user_input.is_some() {
                        self.drain_queued_user_input(op_tx).await;
                    } else if !matches!(
                        self.continue_readiness().reason,
                        crate::work::ContinueReason::NoRetainedDirective
                            | crate::work::ContinueReason::DirectiveMayBeTruncated
                    ) {
                        Box::pin(self.continue_active_task_turn(op_tx)).await?;
                    }
                }
            }
            action => {
                if let Some(row) = self.state.inbox.get(id) {
                    if row.task != task || row.digest != digest {
                        return Err(AgentError::InvalidRequest(
                            "input ID already bound to another request".into(),
                        ));
                    }
                    return Ok(self.input_receipt(task, id));
                }
                let interrupt = self.admit_input(task, id, action, digest).await?;
                if interrupt {
                    self.request_input_interrupt().await.map_err(|e| {
                        AgentError::RecoveryRequired(format!(
                            "input accepted but interruption unconfirmed: {e}"
                        ))
                    })?;
                }
                if self.state.turn.is_none() {
                    self.drain_queued_user_input(op_tx).await
                }
            }
        }
        Ok(self.input_receipt(task, id))
    }

    async fn admit_input(
        &mut self,
        task: TaskId,
        id: RuntimeInputId,
        action: WorkInputAction,
        digest: ContentDigest,
    ) -> AgentResult<bool> {
        if self.state.tasks.active() != Some(task) {
            return Err(AgentError::InvalidRequest(
                "input target is not active".into(),
            ));
        }
        if self.state.pending_user_input.is_some()
            && matches!(action, WorkInputAction::Deliver { .. })
        {
            return Err(AgentError::InvalidRequest(
                "prior dialogue is queued".into(),
            ));
        }
        let sequence = self.state.inbox.next_sequence()?;
        let (body, state, interrupt, expected_revision) = match action {
            WorkInputAction::Deliver {
                instruction,
                interrupt,
                expected_revision,
                expected_turn,
            } => {
                if expected_turn.is_some_and(|expected| {
                    self.state.turn.as_ref().map(|t| t.turn_id) != Some(expected)
                }) {
                    return Err(AgentError::InvalidRequest("target turn changed".into()));
                }

                if instruction.trim().is_empty() || instruction.len() > USER_INPUT_MAX_BYTES {
                    return Err(AgentError::InvalidRequest(
                        "invalid instruction size".into(),
                    ));
                }
                let revision = self
                    .state
                    .tasks
                    .get(task)
                    .expect("active task")
                    .resume
                    .directive_revision;
                if expected_revision.is_some_and(|r| r != revision) {
                    return Err(AgentError::InvalidRequest(
                        "input directive revision changed".into(),
                    ));
                }
                if self.state.inbox.pending_count() >= MAX_PENDING {
                    return Err(AgentError::InvalidRequest("input queue full".into()));
                }
                (
                    Some(instruction),
                    InputDelivery::Queued,
                    interrupt,
                    expected_revision,
                )
            }
            WorkInputAction::Pause => {
                if self.state.inbox.paused(task) {
                    return Err(AgentError::InvalidRequest("task already paused".into()));
                }
                (None, InputDelivery::Paused, true, None)
            }
            _ => unreachable!(),
        };
        let parent = self
            .state
            .turn
            .as_ref()
            .and_then(|t| t.applied_input.as_ref())
            .and_then(|i| i.input_id);
        let row = Record {
            id,
            task,
            state,
            expected_revision,
            sequence,
            digest,
            body,
            revision: None,
            turn: None,
            prepared_operation: None,
            target_closed: false,
            parent,
        };
        let interrupt = interrupt
            && (state == InputDelivery::Paused
                || row.can_apply(self.state.tasks.get(task).expect("active task")));
        let queued_input = row
            .body
            .as_deref()
            .map(|body| row.dialogue(body).with_lifecycle(InputLifecycle::Queued));
        self.write_input_records(vec![row]).await?;
        if let Some(input) = queued_input {
            if self.state.effect_commit.is_some() || self.state.pending_task_note.is_some() {
                // These workers may hold Core's journal gate. Receipt
                // admission already settled in the inbox.
                if self.state.deferred_input_events.len() < MAX_DEFERRED_INPUT_EVENTS {
                    self.state.deferred_input_events.push(input);
                } else {
                    self.state.deferred_input_event_omissions =
                        self.state.deferred_input_event_omissions.saturating_add(1);
                }
            } else {
                self.emit_user_input(input)
                    .await
                    .map_err(|e| AgentError::RecoveryRequired(e.to_string()))?;
            }
        }
        Ok(interrupt)
    }

    pub(super) async fn flush_deferred_input_events(&mut self) -> AgentResult<()> {
        for input in std::mem::take(&mut self.state.deferred_input_events) {
            if let Err(error) = self.emit_user_input(input).await {
                let reason = format!("could not publish queued input audit: {error}");
                self.require_effect_recovery(reason.clone()).await;
                return Err(AgentError::RecoveryRequired(reason));
            }
        }
        let omitted = std::mem::take(&mut self.state.deferred_input_event_omissions);
        if omitted > 0 {
            let _ = self.core.emit_warning(format!(
                "{omitted} queued input notifications exceeded the deferred audit buffer; query input receipts for settled delivery state"
            )).await;
        }
        Ok(())
    }

    /// Explicit continuation may release the task's persisted pause. A plain
    /// dialogue submission never clears it.
    pub(super) async fn resume_input_delivery(&mut self, task: TaskId) -> AgentResult<()> {
        if let Some(id) = self.state.inbox.pause(task).map(|r| r.id) {
            self.settle_input(id, InputDelivery::Resumed, None).await?;
        }
        Ok(())
    }

    async fn request_input_interrupt(&mut self) -> AgentResult<()> {
        let Some(turn) = self.state.turn.as_ref() else {
            return Ok(());
        };
        if turn.turn_state == TurnState::Committing {
            return Ok(());
        }
        // An incoming directive must not abort the original directive's
        // own ingest/checkpoint transaction. Its next dispatch checks the inbox.
        if self.preparing_user_input() {
            return Ok(());
        }
        // In-flight commits will check the inbox after settlement. Keep a
        // deferred steer tied to its receipt so a withdrawal is effective.
        if self.state.effect_commit.is_some()
            || self.input_commit_in_progress()
            || self.defer_task_note_interrupt(None)
        {
            return Ok(());
        }
        self.retain_steered_prefix();
        Box::pin(self.cancel_turn(TurnCancellationReason::Requested, None)).await?;
        Ok(())
    }

    pub(super) fn input_commit_in_progress(&self) -> bool {
        let Some(turn) = self.state.turn.as_ref() else {
            return false;
        };
        let seq =
            self.steering_sequence(turn.applied_input.as_ref().and_then(|input| input.input_id));
        seq.is_some() && seq == turn.execution.steering_sequence
    }

    pub(super) fn steering_pending(&self) -> bool {
        self.state
            .tasks
            .active()
            .is_some_and(|task| self.state.inbox.pending(task).is_some())
    }

    /// Scan only up to the next applicable input. It may change the basis
    /// for later entries, which are evaluated at their own decision point.
    fn steering_preflight(&self) -> (Vec<&Record>, bool) {
        let Some(task) = self
            .state
            .tasks
            .active()
            .and_then(|id| self.state.tasks.get(id))
        else {
            return (Vec::new(), false);
        };
        let mut rejected = Vec::new();
        for row in self.state.inbox.queued().filter(|row| row.task == task.id) {
            if row.can_apply(task) {
                return (rejected, true);
            }
            rejected.push(row);
        }
        (rejected, false)
    }

    /// Read-only form for decisions that still own a prepared effect.
    pub(super) fn steering_ready(&self) -> bool {
        self.steering_preflight().1
    }

    pub(super) async fn settle_rejected_steering(&mut self) -> AgentResult<bool> {
        let (rejected, ready) = self.steering_preflight();
        let changes = rejected
            .into_iter()
            .cloned()
            .map(|mut row| {
                row.state = InputDelivery::Rejected;
                row.body = None;
                row
            })
            .collect();
        self.write_input_records(changes).await?;
        Ok(ready)
    }

    pub(super) async fn begin_pending_steer(
        &mut self,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) -> AgentResult<bool> {
        let Some(task) = self.state.tasks.active() else {
            return Ok(false);
        };
        if self.state.inbox.paused(task) {
            return Ok(false);
        }
        if !self.settle_rejected_steering().await? {
            return Ok(false);
        }
        // Also covers a note cancelled before it acquired the journal gate.
        self.flush_deferred_input_events().await?;
        let row = self.state.inbox.pending(task).expect("eligible input");
        let body = row.body.clone().expect("pending input body");
        let input = row.dialogue(&body);
        Box::pin(self.begin_applied_turn(body, input, op_tx)).await?;
        Ok(true)
    }

    pub(super) fn steering_sequence(&self, id: Option<RuntimeInputId>) -> Option<u64> {
        let id = id?;
        self.state
            .inbox
            .get(id)
            .filter(|r| r.state == InputDelivery::Queued)
            .map(|r| r.sequence)
    }

    pub(super) async fn record_prepared_input(
        &mut self,
        operation: OperationId,
    ) -> AgentResult<()> {
        let Some(turn) = self.state.turn.as_ref() else {
            return Ok(());
        };
        let Some(seq) = turn.execution.steering_sequence else {
            return Ok(());
        };
        let Some(input) = turn.applied_input.as_ref() else {
            return Ok(());
        };
        let id = if input.kind == agent_contracts::InputKind::TaskContinuation {
            input.causal_parent
        } else {
            input.input_id
        };
        let Some(row) = self.state.inbox.at_sequence(seq).filter(|r| {
            Some(r.id) == id
                && Some(r.task) == input.task_id
                && r.state == InputDelivery::Applied
                && r.prepared_operation.is_none()
        }) else {
            return Ok(());
        };
        let mut next = row.clone();
        next.prepared_operation = Some(operation);
        self.write_input_records(vec![next]).await
    }

    pub(super) async fn settle_applied_steer(&mut self) -> AgentResult<()> {
        let Some(turn) = self.state.turn.as_ref() else {
            return Ok(());
        };
        let Some(id) = turn.applied_input.as_ref().and_then(|input| input.input_id) else {
            return Ok(());
        };
        if self.steering_sequence(Some(id)).is_some() {
            let applied = turn.applied_input.clone().expect("admitted steering");
            if self.state.inbox.disk.is_some() {
                crate::crash::failpoint("steering-after-checkpoint");
            }
            self.settle_input(
                id,
                InputDelivery::Applied,
                Some((turn.turn_id, turn.execution.directive_revision)),
            )
            .await?;
            self.emit_user_input(applied).await?;
        }
        Ok(())
    }

    pub(super) fn retain_steered_prefix(&mut self) {
        if let Some(turn) = self.state.turn.as_mut() {
            if let Some(batch) = turn.action_batch.as_mut() {
                let count = turn.pending_tools.len();
                batch.refused += count;
                batch.terminal += count;
                batch.failed += count;
                batch.transient_no_persist += count;
                batch.no_outcome_results += count;
            }
            turn.pending_tools.clear();
        }
        if let (Some(task), Some(turn)) = (self.state.tasks.active(), self.state.turn.as_ref()) {
            self.state
                .tasks
                .install_resume(task, turn.execution.clone());
        }
    }

    pub(super) fn yield_to_steering<'a>(
        &'a mut self,
        undispatched_calls: usize,
        op_tx: &'a mpsc::Sender<OperationCompletion>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send + 'a>> {
        Box::pin(self.yield_to_steering_inner(undispatched_calls, op_tx))
    }

    async fn yield_to_steering_inner(
        &mut self,
        undispatched_calls: usize,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) -> bool {
        let paused = self
            .state
            .tasks
            .active()
            .is_some_and(|task| self.state.inbox.paused(task));
        if self.state.recovery_required {
            return false;
        }
        if !paused {
            match self.settle_rejected_steering().await {
                Ok(true) => {}
                Ok(false) => return false,
                Err(_) => {
                    self.settle_aborted_turn().await;
                    return true;
                }
            }
        }
        if undispatched_calls > 0
            && let Some(turn) = self.state.turn.as_mut()
        {
            turn.action_batch = Some(TurnActionBatch::refused_before_dispatch(
                turn.model_round,
                undispatched_calls,
            ));
        }
        self.retain_steered_prefix();
        if self.state.turn.as_ref().is_some_and(|t| t.op.is_none()) {
            self.safe_point_resume_commit().await;
        }
        if let Err(error) =
            Box::pin(self.cancel_turn(TurnCancellationReason::Requested, None)).await
        {
            self.require_effect_recovery(error.to_string()).await;
        } else {
            self.drain_queued_user_input(op_tx).await;
        }
        true
    }
}
