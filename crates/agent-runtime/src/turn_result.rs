//! Bounded read-only projection of the durable events of the focused task.
use agent_contracts::{
    EventJournal, RunId, RuntimeCommitKind, RuntimeEvent, RuntimeEventEnvelope, TaskId,
};
use agent_platform_protocol::{WorkTurnOutcome, WorkTurnResult};

pub(crate) async fn last_turn_result(
    journal: &dyn EventJournal,
    task: TaskId,
    mut run: RunId,
    mut through: Option<u64>,
) -> WorkTurnResult {
    let mut seen = std::collections::HashSet::new();
    for _ in 0..8 {
        if !seen.insert(run) {
            break;
        }
        let Ok(Some((mut rows, _))) = journal.read_tail(run, 256).await else {
            break;
        };
        if rows.iter().any(|row| row.run_id != run)
            || rows
                .windows(2)
                .any(|p| p[0].seq.checked_add(1) != Some(p[1].seq))
        {
            break;
        }
        if let Some(watermark) = through.take() {
            rows.truncate(rows.partition_point(|r| r.seq <= watermark));
            if rows.last().map(|r| r.seq) != Some(watermark) {
                break;
            }
        }
        match project_tail(&rows, task) {
            Tail::Result(result) => return result,
            Tail::Restore(source) => run = source,
        }
    }
    WorkTurnResult::Unknown
}

enum Tail {
    Result(WorkTurnResult),
    Restore(RunId),
}

fn project_tail(rows: &[RuntimeEventEnvelope], task: TaskId) -> Tail {
    for (index, row) in rows.iter().enumerate().rev() {
        let (turn_id, outcome) = match &row.event {
            RuntimeEvent::TurnFailed {
                task_id,
                turn_id,
                class,
                retryable,
            } if *task_id == Some(task) => (
                *turn_id,
                WorkTurnOutcome::Failed {
                    class: *class,
                    retryable: *retryable,
                },
            ),
            RuntimeEvent::TurnCancelled {
                task_id,
                turn_id,
                reason,
                ..
            } if *task_id == Some(task) => {
                (*turn_id, WorkTurnOutcome::Cancelled { reason: *reason })
            }
            RuntimeEvent::RuntimeCommitBarrier {
                kind: RuntimeCommitKind::Turn,
                turn: Some(identity),
                ..
            } if identity.task_id == task => {
                if !index
                    .checked_sub(1)
                    .and_then(|i| rows.get(i))
                    .is_some_and(|previous| matches!(previous.event, RuntimeEvent::TurnCompleted))
                {
                    break;
                }
                (identity.turn_id, WorkTurnOutcome::Completed)
            }
            RuntimeEvent::RuntimeRestored {
                restored_run_id,
                current_run_id,
                ..
            } if *current_run_id == row.run_id => {
                return Tail::Restore(*restored_run_id);
            }
            RuntimeEvent::TurnCompleted => {
                // An unpaired or legacy success can have superseded the
                // task's last known terminal. Its task identity is unknown.
                if !rows.get(index + 1).is_some_and(|next| {
                    matches!(
                        next.event,
                        RuntimeEvent::RuntimeCommitBarrier {
                            kind: RuntimeCommitKind::Turn,
                            turn: Some(_),
                            ..
                        }
                    )
                }) {
                    break;
                }
                continue;
            }
            RuntimeEvent::TurnCommitFailed { .. }
            | RuntimeEvent::TurnFailed { task_id: None, .. }
            | RuntimeEvent::TurnCancelled { task_id: None, .. } => break,
            _ => continue,
        };
        return Tail::Result(WorkTurnResult::Known {
            task_id: task,
            run_id: row.run_id,
            turn_id,
            sequence: row.seq,
            outcome,
        });
    }
    Tail::Result(WorkTurnResult::Unknown)
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::{RuntimeFailureClass, TurnCommitIdentity, TurnId};

    #[test]
    fn segment_projection_requires_committed_and_attributed_success() {
        let task = TaskId::new();
        let run = RunId::new();
        let turn = TurnId::new();
        let envelope = |seq, event| RuntimeEventEnvelope {
            run_id: run,
            seq,
            timestamp_ms: 0,
            event,
        };
        let mut rows = vec![envelope(1, RuntimeEvent::TurnCompleted)];
        assert!(matches!(
            project_tail(&rows, task),
            Tail::Result(WorkTurnResult::Unknown)
        ));
        rows.push(envelope(
            2,
            RuntimeEvent::RuntimeCommitBarrier {
                kind: RuntimeCommitKind::Turn,
                checkpoint_sequence: None,
                turn: Some(TurnCommitIdentity {
                    task_id: task,
                    turn_id: turn,
                }),
            },
        ));
        assert!(
            matches!(project_tail(&rows, task), Tail::Result(WorkTurnResult::Known {
            outcome: WorkTurnOutcome::Completed, sequence: 2, turn_id, ..
        }) if turn_id == turn)
        );
        assert!(matches!(
            project_tail(&rows, TaskId::new()),
            Tail::Result(WorkTurnResult::Unknown)
        ));
        rows.push(envelope(
            3,
            RuntimeEvent::TurnFailed {
                task_id: Some(task),
                turn_id: TurnId::new(),
                class: RuntimeFailureClass::RunInputBudget,
                retryable: false,
            },
        ));
        assert!(matches!(
            project_tail(&rows, task),
            Tail::Result(WorkTurnResult::Known {
                outcome: WorkTurnOutcome::Failed {
                    class: RuntimeFailureClass::RunInputBudget,
                    retryable: false
                },
                sequence: 3,
                ..
            })
        ));
    }
}
