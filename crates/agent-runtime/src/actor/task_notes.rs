use super::*;
use crate::checkpoint::CheckpointDebtReason;
use crate::execution::task_notes::TaskNotes;
use agent_contracts::{TaskNote, TaskNoteBasis, TaskNoteRequest};
use std::sync::atomic::{AtomicU8, Ordering};
use tokio::time::Instant;

pub(super) struct TaskNoteListing {
    task_id: TaskId,
    directive_revision: u64,
    id: Option<String>,
    revision: Option<u64>,
    available_revisions: Vec<u64>,
    notes: TaskNotes,
    services: Arc<RuntimeServices>,
}

const CHECKING: u8 = 0;
const CANCELLED: u8 = 1;
const WRITING: u8 = 2;

#[derive(Default)]
struct NoteWriteGate(AtomicU8);

impl NoteWriteGate {
    fn begin_write(&self) -> bool {
        self.0
            .compare_exchange(CHECKING, WRITING, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    fn cancel_before_write(&self) -> bool {
        self.0
            .compare_exchange(CHECKING, CANCELLED, Ordering::AcqRel, Ordering::Acquire)
            != Err(WRITING)
    }

    fn writing(&self) -> bool {
        self.0.load(Ordering::Acquire) == WRITING
    }
}

pub(super) struct PendingTaskNote {
    operation_id: OperationId,
    gate: Arc<NoteWriteGate>,
    interrupt: Option<TurnCancellationReason>,
    checkpoint: Option<Box<TaskNoteCheckpoint>>,
}

struct TaskNoteCheckpoint {
    completion: Box<OperationCompletion>,
    note: TaskNote,
    sequence: Option<u64>,
}

impl PendingTaskNote {
    pub(super) fn writing(&self) -> bool {
        self.gate.writing()
    }
}

impl RuntimeActor {
    pub(super) fn capture_task_note_listing(&self, call: &ToolCall) -> Option<TaskNoteListing> {
        if call.name != "task.notes" || call.arguments["op"] != "list" {
            return None;
        }
        let task_id = self.state.tasks.active()?;
        let execution = &self.state.turn.as_ref()?.execution;
        let id = call.arguments["id"].as_str();
        let revision = call.arguments["expected_revision"].as_u64();
        let available_revisions = id.map_or_else(Vec::new, |id| {
            execution
                .task_notes
                .get(id)
                .into_iter()
                .chain(execution.task_notes.earlier_revisions(id))
                .map(|row| row.revision)
                .collect()
        });
        Some(TaskNoteListing {
            task_id,
            directive_revision: execution.directive_revision,
            id: id.map(str::to_owned),
            revision,
            available_revisions,
            notes: execution.task_notes.listing_snapshot(id, revision),
            services: self.services.clone(),
        })
    }

    fn prepare_task_note(&self, request: TaskNoteRequest) -> AgentResult<(TaskNote, bool)> {
        request.validate().map_err(AgentError::InvalidRequest)?;
        let task_id = self
            .state
            .tasks
            .active()
            .ok_or_else(|| AgentError::InvalidRequest("no active task".into()))?;
        let turn = self.state.turn.as_ref().ok_or_else(|| {
            AgentError::InvalidRequest("task notes require an active turn".into())
        })?;
        match request {
            TaskNoteRequest::List { .. } => Err(AgentError::InvalidRequest(
                "task note listings require a captured query".into(),
            )),
            TaskNoteRequest::Put {
                id,
                expected_revision,
                kind,
                scope,
                text,
                evidence_call_ids,
                evidence_paths,
                citation,
            } => {
                let directive = self
                    .state
                    .tasks
                    .get(task_id)
                    .and_then(|task| task.current_directive.as_ref())
                    .map(|directive| &directive.input);
                let evidence_call_ids = if evidence_paths.is_empty() {
                    evidence_call_ids
                } else {
                    crate::execution::task_notes::resolve_source_paths(
                        &turn.turn_frame,
                        &evidence_paths,
                    )
                    .map_err(AgentError::InvalidRequest)?
                };
                let notes = &turn.execution.task_notes;
                let observed = crate::execution::task_notes::bind_evidence(
                    &turn.turn_frame,
                    self.core.run_id(),
                    turn.turn_id,
                    &evidence_call_ids,
                    notes.get(&id),
                )
                .map_err(AgentError::InvalidRequest)?;
                let (evidence, cited_source_count) = if let Some(cited) = &citation {
                    let mut sources = notes
                        .bind_citation(task_id, &id, cited)
                        .map_err(AgentError::InvalidRequest)?;
                    let count = sources.len() as u8;
                    for observation in observed {
                        if !sources.contains(&observation) {
                            sources.push(observation);
                        }
                    }
                    (sources, count)
                } else {
                    (observed, 0)
                };
                let note = turn
                    .execution
                    .task_notes
                    .prepare(
                        TaskNote {
                            task_id,
                            id,
                            revision: 0,
                            kind,
                            text,
                            directive_revision: turn.execution.directive_revision,
                            evidence,
                            basis: Some(TaskNoteBasis {
                                scope,
                                citation,
                                cited_source_count,
                                directive_id: directive.and_then(|input| input.input_id),
                                directive_digest: directive
                                    .and_then(|input| input.digest.as_deref())
                                    .and_then(|digest| digest.parse().ok()),
                            }),
                        },
                        expected_revision,
                    )
                    .map_err(AgentError::InvalidRequest)?;
                let changed = note.revision != expected_revision;
                Ok((note, changed))
            }
        }
    }

    /// Park an admitted tool while it checks the note's evidence and waits
    /// for the Core journal. The Actor alone applies a confirmed note.
    pub(super) fn park_task_note_write(
        &mut self,
        mut completion: OperationCompletion,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) -> Option<OperationCompletion> {
        let Some(RuntimeDirective::TaskNotes(request)) = completion.directive.take() else {
            unreachable!("only task notes reach the note write path")
        };
        let OperationOutcome::ToolOutput(output) = &mut completion.operation.outcome else {
            return Some(completion);
        };
        let prepared = tools::require_admitted_tool_result(
            "task.notes",
            output,
            completion.tool_identity.as_ref(),
        )
        .and_then(|()| self.prepare_task_note(request));
        let note = match prepared {
            Ok((note, true)) => note,
            Ok((note, false)) => {
                format_note_response(
                    output,
                    &note,
                    false,
                    self.checkpoint_store().is_some(),
                    None,
                    self.services.project_memory_workspace().is_some(),
                );
                return Some(completion);
            }
            Err(error) => {
                refuse_note_request(output, error);
                return Some(completion);
            }
        };
        let operation = self
            .state
            .turn
            .as_ref()
            .and_then(|turn| turn.op.as_ref())
            .expect("current admitted tool");
        let gate = Arc::new(NoteWriteGate::default());
        self.state.pending_task_note = Some(PendingTaskNote {
            operation_id: operation.operation_id,
            gate: gate.clone(),
            interrupt: None,
            checkpoint: None,
        });
        let cancel = operation.cancel.clone();
        let core = self.core.clone();
        let workspace = self.services.artifact_workspace().cloned();
        let op_tx = op_tx.clone();
        tokio::spawn(async move {
            let verify = async {
                let references = note
                    .evidence
                    .iter()
                    .filter_map(|source| source.artifact_ref.as_deref())
                    .collect::<Vec<_>>();
                verify_note_artifacts(workspace.as_ref(), core.run_id(), &references).await
            };
            let verified = tokio::select! {
                biased;
                _ = cancel.cancelled() => Err(AgentError::Cancelled),
                result = verify => result,
            };
            let result = match verified {
                Err(error) => Err(error),
                Ok(()) if !gate.begin_write() => Err(AgentError::Cancelled),
                Ok(()) => {
                    let written = persist_task_note(core, &mut completion, &note).await;
                    if let Err(error) = &written {
                        completion.recovery_required = Some(crate::output::bound_error_message(
                            format!("task note audit failed: {error}"),
                        ));
                    }
                    written.map(|()| note)
                }
            };
            completion.task_note_write = Some(Box::new(result));
            let _ = op_tx.send(completion).await;
        });
        None
    }

    pub(super) async fn finish_task_note_write(
        &mut self,
        mut completion: Box<OperationCompletion>,
    ) -> Option<(Box<OperationCompletion>, Option<TurnCancellationReason>)> {
        let result = completion
            .task_note_write
            .take()
            .expect("task note write receipt");
        if !self
            .state
            .pending_task_note
            .as_ref()
            .is_some_and(|pending| pending.operation_id == completion.operation.operation_id)
        {
            if matches!(&*result, Err(AgentError::Cancelled)) && self.is_stale(&completion) {
                return Some((completion, None));
            }
            completion.recovery_required =
                Some("task note receipt did not match its pending operation".into());
            return Some((completion, None));
        }
        let mut pending = self
            .state
            .pending_task_note
            .take()
            .expect("matched note receipt");
        if self.is_stale(&completion) {
            if pending.writing() {
                completion.recovery_required =
                    Some("a task note audit settled after the operation lost ownership".into());
            }
            return Some((completion, None));
        }
        let OperationOutcome::ToolOutput(output) = &mut completion.operation.outcome else {
            return Some((completion, pending.interrupt));
        };
        match *result {
            Ok(note) => {
                self.install_task_note(&note);
                if self.checkpoint_store().is_some() {
                    self.accrue_checkpoint_debt(CheckpointDebtReason::TaskNotesChanged);
                    pending.checkpoint = Some(Box::new(TaskNoteCheckpoint {
                        completion,
                        note,
                        sequence: None,
                    }));
                    self.state.pending_task_note = Some(pending);
                    return self.continue_task_note_checkpoint(Ok(())).await;
                }
                format_note_response(
                    output,
                    &note,
                    true,
                    false,
                    None,
                    self.services.project_memory_workspace().is_some(),
                );
            }
            Err(error) => refuse_note_request(output, error),
        }
        Some((completion, pending.interrupt))
    }

    fn install_task_note(&mut self, note: &TaskNote) {
        use crate::execution::task_notes::{EarlierTaskNote, TaskNoteQuery};

        let turn = self.state.turn.as_mut().expect("current note turn");
        let directive_revision = turn.execution.directive_revision;
        turn.earlier_named_task_notes
            .retain(|previous| previous.directive_revision == directive_revision);
        if let Some(previous) = turn.execution.task_notes.get(&note.id)
            && previous.revision < note.revision
            && !turn
                .earlier_named_task_notes
                .iter()
                .any(|earlier| earlier.id == note.id)
            && TaskNoteQuery::new(&turn.turn_frame.user_message).names(previous)
        {
            turn.earlier_named_task_notes.push(EarlierTaskNote {
                id: previous.id.clone(),
                revision: previous.revision,
                directive_revision,
                claim: previous.text.clone(),
            });
        }
        let samples = crate::execution::task_notes::short_observed_files(
            note,
            &turn.turn_frame,
            self.core.run_id(),
            turn.turn_id,
        );
        turn.execution
            .task_notes
            .install_with_samples(note.clone(), &samples);
        self.state
            .tasks
            .get_mut(note.task_id)
            .expect("current note task")
            .resume
            .task_notes
            .install_with_samples(note.clone(), &samples);
    }

    pub(super) fn task_note_checkpoint_pending(&self) -> bool {
        self.state
            .pending_task_note
            .as_ref()
            .is_some_and(|note| note.checkpoint.is_some())
    }

    /// Keep the tool operation and its cancellation gate until the exact
    /// snapshot that contains its note is published. An older safe point
    /// can retire its own debt first, but cannot acknowledge this write.
    pub(super) async fn continue_task_note_checkpoint(
        &mut self,
        progress: AgentResult<()>,
    ) -> Option<(Box<OperationCompletion>, Option<TurnCancellationReason>)> {
        use super::safepoint::SafepointCapture;

        let mut pending = self.state.pending_task_note.take().expect("parked note");
        let mut checkpoint = pending.checkpoint.take().expect("note checkpoint");
        if progress.is_ok()
            && !self.checkpoint_work_pending()
            && checkpoint.sequence.is_none()
            && let SafepointCapture::Captured {
                sequence,
                debt_basis,
            } = self.safe_point_resume_commit().await
            && debt_basis.contains(&CheckpointDebtReason::TaskNotesChanged)
        {
            checkpoint.sequence = Some(sequence);
        }
        if progress.is_ok() && self.checkpoint_work_pending() {
            pending.checkpoint = Some(checkpoint);
            self.state.pending_task_note = Some(pending);
            return None;
        }
        let disposition = progress.and_then(|()| {
            checkpoint
                .sequence
                .filter(|sequence| {
                    !self.state.checkpoint_write_failed
                        && self.state.durable_sequence == Some(*sequence)
                })
                .ok_or_else(|| AgentError::Storage("task note checkpoint did not land".into()))
        });
        let TaskNoteCheckpoint {
            mut completion,
            note,
            ..
        } = *checkpoint;
        let OperationOutcome::ToolOutput(output) = &mut completion.operation.outcome else {
            unreachable!("parked note has a tool response")
        };
        match disposition {
            Ok(sequence) => format_note_response(
                output,
                &note,
                true,
                true,
                Some(sequence),
                self.services.project_memory_workspace().is_some(),
            ),
            Err(error) => {
                completion.recovery_required = Some(crate::output::bound_error_message(format!(
                    "task note checkpoint failed: {error}"
                )));
                refuse_note_request(output, error);
            }
        }
        Some((completion, pending.interrupt))
    }

    /// Once writing starts, preserve the operation generation until Core's
    /// durable result arrives. Inbox steering is decided from live receipts
    /// after settlement, while explicit cancellations retain their reason.
    pub(super) fn defer_task_note_interrupt(
        &mut self,
        reason: Option<TurnCancellationReason>,
    ) -> bool {
        let Some(pending) = self.state.pending_task_note.as_mut() else {
            return false;
        };
        if !self
            .state
            .turn
            .as_ref()
            .and_then(|turn| turn.op.as_ref())
            .is_some_and(|operation| operation.operation_id == pending.operation_id)
        {
            return false;
        }
        if pending.gate.cancel_before_write() {
            return false;
        }
        if let Some(reason) = reason {
            pending.interrupt.get_or_insert(reason);
        }
        true
    }

    pub(super) fn task_note_writing(&self) -> bool {
        self.state
            .pending_task_note
            .as_ref()
            .is_some_and(PendingTaskNote::writing)
    }
}

async fn persist_task_note(
    core: Arc<dyn CorePort>,
    completion: &mut OperationCompletion,
    note: &TaskNote,
) -> AgentResult<()> {
    if completion.value_completion_pending {
        completion.value_completion_pending = false;
        let digest = completion.argument_digest.ok_or_else(|| {
            AgentError::Internal("task note operation lost its argument identity".into())
        })?;
        core.finish_value_operation(
            completion.operation.operation_id,
            digest,
            completion.operation.generation,
        )?;
    }
    core.emit_event_durable(RuntimeEvent::TaskNoteRecorded {
        task_id: note.task_id,
        note_id: note.id.clone(),
        revision: note.revision,
    })
    .await
}

fn format_note_response(
    output: &mut ToolOutput,
    note: &TaskNote,
    changed: bool,
    durable: bool,
    checkpoint_sequence: Option<u64>,
    project_memory_available: bool,
) {
    let persistence = if durable { "checkpoint" } else { "memory_only" };
    output.summary = format!("task note {} at revision {}", note.id, note.revision);
    let mut body = serde_json::json!({
        "note":note,"changed":changed,"note_text_is_model_claim":true,
        "persistence":persistence,"checkpoint_sequence":checkpoint_sequence,
        "storage_scope":"task_local",
    });
    if project_memory_available {
        body["project_publication"] = serde_json::json!({
            "performed_by_this_call": false,
            "guidance": "If this finding should be visible to another task, publish this exact note revision and wait for its publication receipt.",
            "tool": agent_contracts::PROJECT_MEMORY_TOOL,
            "arguments": {"op":"publish","id":note.id,"expected_revision":note.revision},
            "requires_project_authorization": true,
        });
    }
    output.model_content = body.to_string();
    output.metadata = serde_json::json!({
        "note_id":note.id,"revision":note.revision,"changed":changed,
        "persistence":persistence,"checkpoint_sequence":checkpoint_sequence,
        "storage_scope":"task_local",
    });
    if note.kind == agent_contracts::TaskNoteKind::Condition || note.citation().is_some() {
        output.set_native_execution_facts(
            agent_contracts::ToolExecutionFacts::empty()
                .with_mutation_bound(false)
                .with_note_dependencies(vec![crate::execution::task_notes::reply_dependency(note)]),
        );
    }
}

/// Read-only query on the admitted tool operation. The actor still fences
/// its result by operation, turn and generation before giving it to the model.
pub(super) async fn resolve_task_note_listing(
    listing: Option<TaskNoteListing>,
    output: &mut ToolOutput,
    identity: &ToolOperationIdentity,
    id: Option<&str>,
    revision: Option<u64>,
    cancel: &CancellationToken,
    execution_deadline: Option<Instant>,
) {
    let result = match tools::require_admitted_tool_result("task.notes", output, Some(identity)) {
        Err(error) => Err(error),
        Ok(()) => tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(AgentError::Cancelled),
            result = render_task_note_listing(listing, output, id, revision, execution_deadline) => result,
        },
    };
    if let Err(error) = result {
        refuse_note_request(output, error);
    }
}

async fn render_task_note_listing(
    listing: Option<TaskNoteListing>,
    output: &mut ToolOutput,
    id: Option<&str>,
    revision: Option<u64>,
    execution_deadline: Option<Instant>,
) -> AgentResult<()> {
    let mut listing = listing
        .filter(|listing| listing.id.as_deref() == id && listing.revision == revision)
        .ok_or_else(|| AgentError::InvalidRequest("no matching active task note query".into()))?;
    if let Some(id) = id {
        agent_contracts::validate_note_id(id).map_err(AgentError::InvalidRequest)?;
        if let Some(oracle) = listing.services.resource_version_oracle() {
            let deadline = Instant::now() + super::revalidation::REVALIDATION_TIMEOUT;
            let deadline = execution_deadline.map_or(deadline, |end| end.min(deadline));
            listing
                .notes
                .check_sources(
                    oracle,
                    Default::default(),
                    "",
                    listing.directive_revision,
                    deadline,
                )
                .await;
        }
    }
    let views = listing.notes.views(listing.directive_revision);
    let rows = if id.is_some() {
        let mut rows = serde_json::json!(views);
        for (row, detail) in views
            .iter()
            .zip(rows.as_array_mut().expect("note view list"))
        {
            if let Some((path, text)) = listing.notes.recorded_file(&row.note) {
                detail["native_read_at_recording"] =
                    serde_json::json!({"path": path, "text": text});
            }
        }
        rows
    } else {
        serde_json::json!(
            views
                .iter()
                .map(|row| serde_json::json!({
                    "id":row.note.id,"revision":row.note.revision,"kind":row.note.kind,
                    "text":bounded_text_chars(&row.note.text.replace(char::is_control, " "),160),
                    "validity":row.validity,
                    "evidence_count":row.note.evidence.len(),
                    "coverage":row.coverage,"applicability":row.applicability,
                }))
                .collect::<Vec<_>>()
        )
    };
    output.summary = format!("{} task note(s)", views.len());
    let mut response = serde_json::json!({
        "task_id":listing.task_id,"notes":rows,"note_text_is_model_claim":true,
    });
    let active_revision = listing.available_revisions.first().copied();
    if revision.is_some() {
        response["revision_status"] = serde_json::json!(if views.is_empty() {
            "unavailable"
        } else if revision == active_revision {
            "current"
        } else {
            "superseded"
        });
    }
    if revision.is_some() || active_revision.is_some_and(|head| head > 1) {
        response["available_revisions"] = serde_json::json!(listing.available_revisions);
        response["earlier_revisions_not_retained"] = serde_json::json!(
            active_revision
                .unwrap_or(0)
                .saturating_sub(listing.available_revisions.len() as u64)
        );
    }
    output.model_content = response.to_string();
    output.metadata = serde_json::json!({"task_id":listing.task_id,"count":views.len()});
    if !views.is_empty() {
        let dependencies = views
            .iter()
            .map(|row| crate::execution::task_notes::reply_dependency(&row.note))
            .collect();
        output.set_native_execution_facts(
            agent_contracts::ToolExecutionFacts::empty()
                .with_mutation_bound(false)
                .with_note_dependencies(dependencies),
        );
    }
    Ok(())
}

pub(super) fn refuse_note_request(output: &mut ToolOutput, error: AgentError) {
    output.ok = false;
    let diagnostic = format!("task.notes refused: {error}");
    output.summary = bounded_text_chars(&diagnostic, 400);
    output.model_content = bounded_text_chars(&diagnostic, 1600);
    output.metadata = serde_json::json!({"refused":"task_note_binding"});
}

// A producer's locator becomes a retained lineage reference only after
// the current run can read its sealed bytes. The whole check is bounded.
pub(super) async fn verify_note_artifacts(
    workspace: Option<&agent_workspace::Workspace>,
    run_id: RunId,
    references: &[&str],
) -> AgentResult<()> {
    if references.is_empty() {
        return Ok(());
    }
    let workspace = workspace.ok_or_else(|| {
        AgentError::InvalidRequest("task note artifact requires a configured workspace".into())
    })?;
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut verified = HashSet::new();
        for reference in references {
            if verified.insert(reference) {
                workspace.open_artifact_for_run(reference, run_id).await?;
            }
        }
        Ok(())
    })
    .await
    .map_err(|_| AgentError::InvalidRequest("task note artifact verification timed out".into()))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interruption_and_task_note_write_have_an_exclusive_boundary() {
        let checking = NoteWriteGate::default();
        assert!(checking.cancel_before_write());
        assert!(!checking.begin_write());

        let writing = NoteWriteGate::default();
        assert!(writing.begin_write());
        assert!(!writing.cancel_before_write());
        assert!(writing.writing());
    }

    #[tokio::test]
    async fn task_note_artifacts_require_existing_run_access_and_intact_bytes() {
        let directory = tempfile::tempdir().unwrap();
        let workspace = agent_workspace::Workspace::open(directory.path())
            .await
            .unwrap();
        let source_run = RunId::new();
        let current_run = RunId::new();
        let reference = workspace
            .write_artifact(source_run, "verify", "txt", b"failure reason")
            .await
            .unwrap();
        verify_note_artifacts(None, current_run, &[]).await.unwrap();
        assert!(
            verify_note_artifacts(None, current_run, &[&reference])
                .await
                .is_err()
        );
        assert!(
            verify_note_artifacts(Some(&workspace), current_run, &[&reference])
                .await
                .is_err()
        );
        workspace
            .admit_artifact_run_lineage(current_run, source_run, &[])
            .await
            .unwrap();
        verify_note_artifacts(Some(&workspace), current_run, &[&reference, &reference])
            .await
            .unwrap();
        let path = workspace
            .artifact_relative_path_for_run(&reference, source_run)
            .unwrap();
        std::fs::write(workspace.root().join(path), b"replaced content").unwrap();
        assert!(
            verify_note_artifacts(Some(&workspace), current_run, &[&reference])
                .await
                .is_err()
        );
    }
}
