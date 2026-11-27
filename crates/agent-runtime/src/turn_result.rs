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
        if !seen.insert((run, through)) {
            break;
        }
        let window = match through {
            Some(seq) => journal.read_tail_through(run, seq, 256).await,
            None => journal.read_tail(run, 256).await,
        };
        let Ok(Some((rows, _))) = window else {
            break;
        };
        if rows.iter().any(|row| row.run_id != run)
            || rows
                .windows(2)
                .any(|p| p[0].seq.checked_add(1) != Some(p[1].seq))
        {
            break;
        }
        if through.is_some_and(|watermark| rows.last().map(|r| r.seq) != Some(watermark)) {
            break;
        }
        match project_tail(&rows, task) {
            Tail::Result(result) => return result,
            Tail::Restore(source, watermark) => {
                run = source;
                through = Some(watermark);
            }
        }
    }
    WorkTurnResult::Unknown
}

enum Tail {
    Result(WorkTurnResult),
    Restore(RunId, u64),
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
                source_event_cover_seq,
                current_run_id,
                ..
            } if *current_run_id == row.run_id => {
                if let Some(watermark) = source_event_cover_seq
                    .filter(|&seq| seq > 0 && (restored_run_id != current_run_id || seq < row.seq))
                {
                    return Tail::Restore(*restored_run_id, watermark);
                }
                break;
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

    #[tokio::test]
    async fn restore_lineage_uses_each_saved_boundary_and_requires_a_proven_edge() {
        struct Journal(std::collections::HashMap<RunId, Vec<RuntimeEventEnvelope>>);
        #[async_trait::async_trait]
        impl EventJournal for Journal {
            async fn append(&self, _: &RuntimeEventEnvelope) -> agent_contracts::AgentResult<()> {
                unreachable!()
            }

            async fn read_tail(
                &self,
                run: RunId,
                _: usize,
            ) -> agent_contracts::AgentResult<Option<(Vec<RuntimeEventEnvelope>, bool)>>
            {
                Ok(self.0.get(&run).cloned().map(|rows| (rows, true)))
            }
        }

        let task = TaskId::new();
        let first = RunId::new();
        let second = RunId::new();
        let third = RunId::new();
        let failed = || RuntimeEvent::TurnFailed {
            task_id: Some(task),
            turn_id: TurnId::new(),
            class: RuntimeFailureClass::RunInputBudget,
            retryable: false,
        };
        let edge = |restored_run_id, current_run_id, source_event_cover_seq| {
            RuntimeEvent::RuntimeRestored {
                checkpoint_version: 1,
                restored_run_id,
                current_run_id,
                source_event_cover_seq,
                focus_revision: agent_contracts::RestoreRevision {
                    old: 0,
                    restored: 0,
                    effective: 0,
                },
                surface_revision: agent_contracts::RestoreRevision {
                    old: 0,
                    restored: 0,
                    effective: 0,
                },
                rebased_tasks: 0,
                rebased_task_sample: Vec::new(),
                capabilities_applied: false,
            }
        };
        let rows = |run_id, events: Vec<RuntimeEvent>| {
            events
                .into_iter()
                .enumerate()
                .map(|(i, event)| RuntimeEventEnvelope {
                    run_id,
                    seq: i as u64 + 1,
                    timestamp_ms: 0,
                    event,
                })
                .collect::<Vec<_>>()
        };
        let mut journal = Journal(std::collections::HashMap::from([
            (first, rows(first, vec![failed(), failed()])),
            (
                second,
                rows(second, vec![edge(first, second, Some(1)), failed()]),
            ),
            (
                third,
                rows(
                    third,
                    vec![
                        edge(second, third, Some(1)),
                        failed(),
                        edge(third, third, Some(1)),
                    ],
                ),
            ),
        ]));
        assert!(matches!(
            last_turn_result(&journal, task, third, Some(3)).await,
            WorkTurnResult::Known { run_id, sequence: 1, .. } if run_id == first
        ));
        journal.0.get_mut(&second).unwrap()[0].event = edge(first, second, None);
        assert!(matches!(
            last_turn_result(&journal, task, third, Some(3)).await,
            WorkTurnResult::Unknown
        ));
    }
}
