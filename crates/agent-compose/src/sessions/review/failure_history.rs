//! Explicit, bounded traversal of failures covered by a verified checkpoint.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use agent_contracts::{RuntimeEvent, RuntimeEventEnvelope, TaskId, TurnId};
use anyhow::{Context, bail, ensure};
use serde::Serialize;

use super::{
    ConfinedDir, FailedTurn, HistoryCoverage, MAX_EVENTS, MAX_RUNS, NamedSession, Position,
    TaskWorkspaceScope, open_traces, read_trace_window, select_task,
};

const WINDOWS_PER_PAGE: usize = MAX_RUNS;
const MAX_PAGES: usize = 32;
const PAGE_WINDOW_EVENTS: usize = 64;

#[derive(Serialize)]
pub struct FailureHistoryPage {
    task_id: TaskId,
    checkpoint: Position,
    checkpoint_sequence: u64,
    history: HistoryCoverage,
    failed_turns: Vec<FailedTurn>,
    next_after: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    selected: Option<TurnSelection>,
}

impl FailureHistoryPage {
    pub fn text(&self) -> String {
        let mut output = format!(
            "Failed turns for Task {}\nHistory coverage  {}\n",
            self.task_id,
            super::label(self.history)
        );
        if let Some(selected) = self.selected {
            let _ = writeln!(output, "Selected turn  {}", super::label(selected));
        }
        for failure in &self.failed_turns {
            let _ = writeln!(
                output,
                "{}  {}  retryable={}  run={} sequence={}",
                failure.turn_id,
                super::label(failure.class),
                failure.retryable,
                failure.position.run_id,
                failure.position.sequence,
            );
        }
        if let Some(after) = &self.next_after {
            let _ = writeln!(output, "Next page  --failures-after={after}");
        }
        output
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum TurnSelection {
    Found,
    Absent,
    Unconfirmed,
}

pub(super) struct FailureReviewBasis {
    pub(super) task_id: TaskId,
    pub(super) state: PathBuf,
    pub(super) workspace: PathBuf,
    checkpoint: Position,
    checkpoint_sequence: u64,
}

impl FailureReviewBasis {
    pub(super) async fn open(
        session: &NamedSession,
        scope: TaskWorkspaceScope,
    ) -> anyhow::Result<Self> {
        let plan = session.plan_with_scope(false, scope).await?;
        let checkpoint = plan
            .checkpoint
            .as_ref()
            .context("session has no verified checkpoint")?;
        let task_id = select_task(checkpoint)
            .context("verified checkpoint contains no task")?
            .id;
        let (workspace, state) = plan
            .binding()
            .map_or((&session.project, &session.state_dir), |binding| {
                (&binding.workspace_root, &binding.state_root)
            });
        Ok(Self {
            task_id,
            state: state.clone(),
            workspace: workspace.clone(),
            checkpoint: Position {
                run_id: checkpoint.run_metadata.run_id,
                sequence: checkpoint.event_cover_seq,
            },
            checkpoint_sequence: checkpoint.snapshot_sequence,
        })
    }

    fn cursor_identity(&self) -> String {
        format!(
            "v1.{}.{}.{}.{}",
            self.task_id,
            self.checkpoint.run_id,
            self.checkpoint.sequence,
            self.checkpoint_sequence
        )
    }

    fn page_number(&self, after: Option<&str>) -> anyhow::Result<usize> {
        let Some(token) = after else {
            return Ok(0);
        };
        ensure!(token.len() <= 160, "invalid failed-turn history cursor");
        let (identity, page) = token
            .rsplit_once('.')
            .context("invalid failed-turn history cursor")?;
        let page = page
            .parse::<usize>()
            .ok()
            .filter(|page| (1..MAX_PAGES).contains(page))
            .context("invalid failed-turn history page")?;
        ensure!(
            identity == self.cursor_identity(),
            "failed-turn cursor belongs to a different checkpoint; restart the history query"
        );
        Ok(page)
    }
}

pub(super) struct LocatedFailure {
    pub(super) terminal: FailedTurn,
    pub(super) events: Vec<RuntimeEventEnvelope>,
    pub(super) history: HistoryCoverage,
}

pub(super) fn locate_failure(
    basis: &FailureReviewBasis,
    turn: TurnId,
) -> anyhow::Result<(Option<LocatedFailure>, HistoryCoverage)> {
    let mut walk = FailureWalk::new(&basis.state, basis.checkpoint);
    let mut selected = None;
    for _ in 0..WINDOWS_PER_PAGE * MAX_PAGES {
        let Some(rows) = walk.step() else {
            break;
        };
        for failure in rows
            .iter()
            .filter_map(|row| FailedTurn::from_event(row, basis.task_id))
            .filter(|failure| failure.turn_id == turn)
        {
            ensure!(selected.is_none(), "failed turn identity is ambiguous");
            selected = Some(failure);
        }
    }

    let Some(terminal) = selected else {
        return Ok((None, walk.history));
    };
    let traces = walk.traces.as_ref().context("verified trace disappeared")?;
    let (mut events, complete) = read_trace_window(traces, terminal.position, MAX_EVENTS)
        .map_err(|gap| anyhow::anyhow!("failed turn evidence is {}", super::label(gap)))?;
    let last = events.pop().context("failed turn terminal is missing")?;
    ensure!(
        FailedTurn::from_event(&last, basis.task_id).is_some_and(|row| row.turn_id == turn
            && row.class == terminal.class
            && row.retryable == terminal.retryable),
        "failed turn terminal changed during review"
    );
    let history = if let Some(edge) = last_restore(&events) {
        events = events.split_off(edge + 1);
        HistoryCoverage::Complete
    } else if complete && events.first().is_none_or(|row| row.seq == 1) {
        HistoryCoverage::Complete
    } else {
        HistoryCoverage::Bounded
    };
    let history = if walk.history == HistoryCoverage::Complete {
        history
    } else {
        walk.history
    };
    Ok((
        Some(LocatedFailure {
            terminal,
            events,
            history,
        }),
        walk.history,
    ))
}

/// Page through checkpoint-covered failures, or resolve an exact failed turn.
/// The client cursor can select a reachable page of the same checkpoint. It
/// never supplies a filename or a trusted restore edge.
pub async fn read_failure_history(
    session: &NamedSession,
    scope: TaskWorkspaceScope,
    after: Option<&str>,
    turn: Option<TurnId>,
) -> anyhow::Result<FailureHistoryPage> {
    ensure!(
        after.is_none() || turn.is_none(),
        "choose a cursor or a failed turn"
    );
    let basis = FailureReviewBasis::open(session, scope).await?;
    let page = basis.page_number(after)?;
    tokio::task::spawn_blocking(move || project_page(&basis, page, turn))
        .await
        .context("read failed-turn history worker")?
}

fn project_page(
    basis: &FailureReviewBasis,
    page: usize,
    turn: Option<TurnId>,
) -> anyhow::Result<FailureHistoryPage> {
    let (failed_turns, history, next_after, selected) = if let Some(turn) = turn {
        let (found, history) = locate_failure(basis, turn)?;
        let selected = if found.is_some() {
            TurnSelection::Found
        } else if history == HistoryCoverage::Complete {
            TurnSelection::Absent
        } else {
            TurnSelection::Unconfirmed
        };
        (
            found.map(|failure| failure.terminal).into_iter().collect(),
            history,
            None,
            Some(selected),
        )
    } else {
        let mut walk = FailureWalk::new(&basis.state, basis.checkpoint);
        let mut failed = Vec::new();
        let skip = page * WINDOWS_PER_PAGE;
        for offset in 0..skip + WINDOWS_PER_PAGE {
            let Some(rows) = walk.step() else {
                if offset < skip && walk.history == HistoryCoverage::Complete {
                    bail!("failed-turn history cursor is past the end of the checkpoint");
                }
                break;
            };
            if offset >= skip {
                failed.extend(
                    rows.iter()
                        .rev()
                        .filter_map(|row| FailedTurn::from_event(row, basis.task_id)),
                );
            }
        }
        let next = (walk.next.is_some() && page + 1 < MAX_PAGES)
            .then(|| format!("{}.{}", basis.cursor_identity(), page + 1));
        (failed, walk.history, next, None)
    };
    Ok(FailureHistoryPage {
        task_id: basis.task_id,
        checkpoint: basis.checkpoint,
        checkpoint_sequence: basis.checkpoint_sequence,
        history,
        failed_turns,
        next_after,
        selected,
    })
}

struct FailureWalk {
    traces: Option<ConfinedDir>,
    next: Option<Position>,
    seen: HashSet<Position>,
    history: HistoryCoverage,
}

impl FailureWalk {
    fn new(state: &Path, checkpoint: Position) -> Self {
        let (traces, history) = match open_traces(state) {
            Ok(traces) => (Some(traces), HistoryCoverage::Bounded),
            Err(gap) => (None, gap),
        };
        let next = traces.is_some().then_some(checkpoint);
        Self {
            traces,
            next,
            seen: HashSet::new(),
            history,
        }
    }

    fn step(&mut self) -> Option<Vec<RuntimeEventEnvelope>> {
        let at = self.next.take()?;
        let traces = self.traces.as_ref()?;
        if at.sequence == 0 || !self.seen.insert(at) {
            self.history = HistoryCoverage::UnknownBoundary;
            return None;
        }
        let (mut rows, complete) = match read_trace_window(traces, at, PAGE_WINDOW_EVENTS) {
            Ok(window) => window,
            Err(gap) => {
                self.history = gap;
                return None;
            }
        };
        if let Some(edge) = last_restore(&rows) {
            let row = &rows[edge];
            let RuntimeEvent::RuntimeRestored {
                restored_run_id,
                current_run_id,
                source_event_cover_seq,
                ..
            } = row.event
            else {
                unreachable!()
            };
            if current_run_id != at.run_id {
                self.history = HistoryCoverage::UnknownBoundary;
                return None;
            }
            let parent = source_event_cover_seq
                .filter(|&seq| seq > 0 && (restored_run_id != current_run_id || seq < row.seq));
            self.next = parent.map(|sequence| Position {
                run_id: restored_run_id,
                sequence,
            });
            if self.next.is_none() {
                self.history = HistoryCoverage::UnknownBoundary;
            }
            rows = rows.split_off(edge + 1);
        } else if let Some(first) = rows.first() {
            self.history = if first.seq == 1 {
                HistoryCoverage::Complete
            } else if complete {
                HistoryCoverage::Unreadable
            } else {
                self.next = Some(Position {
                    sequence: first.seq - 1,
                    ..at
                });
                HistoryCoverage::Bounded
            };
        }
        Some(rows)
    }
}

fn last_restore(rows: &[RuntimeEventEnvelope]) -> Option<usize> {
    rows.iter()
        .rposition(|row| matches!(row.event, RuntimeEvent::RuntimeRestored { .. }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::{RestoreRevision, RunId, RuntimeFailureClass};

    fn write_run(directory: &Path, run: RunId, events: impl IntoIterator<Item = RuntimeEvent>) {
        use std::io::Write as _;
        let mut file = std::fs::File::create(directory.join(format!("{run}.jsonl"))).unwrap();
        for (index, event) in events.into_iter().enumerate() {
            let row = RuntimeEventEnvelope {
                run_id: run,
                seq: index as u64 + 1,
                timestamp_ms: 0,
                event,
            };
            serde_json::to_writer(&mut file, &row).unwrap();
            file.write_all(b"\n").unwrap();
        }
    }

    fn failure(task: TaskId, turn: TurnId) -> RuntimeEvent {
        RuntimeEvent::TurnFailed {
            task_id: Some(task),
            turn_id: turn,
            class: RuntimeFailureClass::ModelOutputLimit,
            retryable: true,
        }
    }

    fn restored(current: RunId, previous: RunId, sequence: Option<u64>) -> RuntimeEvent {
        let revisions = RestoreRevision {
            old: 0,
            restored: 0,
            effective: 0,
        };
        RuntimeEvent::RuntimeRestored {
            checkpoint_version: 1,
            restored_run_id: previous,
            source_event_cover_seq: sequence,
            current_run_id: current,
            focus_revision: revisions.clone(),
            surface_revision: revisions,
            rebased_tasks: 0,
            rebased_task_sample: Vec::new(),
            capabilities_applied: false,
        }
    }

    fn basis(state: &Path, task_id: TaskId, run_id: RunId, sequence: u64) -> FailureReviewBasis {
        FailureReviewBasis {
            task_id,
            state: state.to_owned(),
            workspace: state.to_owned(),
            checkpoint: Position { run_id, sequence },
            checkpoint_sequence: 17,
        }
    }

    #[test]
    fn pages_and_exact_lookup_reach_old_failure_without_crossing_watermarks() {
        let state = tempfile::tempdir().unwrap();
        let traces = state.path().join("traces");
        std::fs::create_dir(&traces).unwrap();
        let task = TaskId::new();
        let first = RunId::new();
        let wanted = TurnId::new();
        let from_future = TurnId::new();
        let from_other_task = TurnId::new();
        let abandoned = TurnId::new();
        write_run(
            &traces,
            first,
            [
                failure(TaskId::new(), from_other_task),
                failure(task, wanted),
                failure(task, abandoned),
            ],
        );
        let mut active = first;
        let mut previous_through = 2;
        for _ in 0..10 {
            let run = RunId::new();
            write_run(
                &traces,
                run,
                [
                    restored(run, active, Some(previous_through)),
                    RuntimeEvent::RunCompleted,
                    failure(task, from_future),
                ],
            );
            active = run;
            previous_through = 2;
        }
        let mut basis = basis(state.path(), task, active, 2);
        let first_page = project_page(&basis, 0, None).unwrap();
        assert_eq!(first_page.history, HistoryCoverage::Bounded);
        assert!(first_page.failed_turns.is_empty());
        let cursor = first_page.next_after.unwrap();
        let next_page =
            project_page(&basis, basis.page_number(Some(&cursor)).unwrap(), None).unwrap();
        assert_eq!(next_page.history, HistoryCoverage::Complete);
        assert!(next_page.next_after.is_none());
        assert_eq!(next_page.failed_turns.len(), 1);
        assert_eq!(next_page.failed_turns[0].turn_id, wanted);

        let (selected, history) = locate_failure(&basis, wanted).unwrap();
        assert_eq!(history, HistoryCoverage::Complete);
        let selected = selected.unwrap();
        assert_eq!(selected.terminal.position.run_id, first);
        assert_eq!(selected.terminal.position.sequence, 2);
        assert_eq!(selected.events.len(), 1);
        assert!(locate_failure(&basis, from_future).unwrap().0.is_none());
        assert!(locate_failure(&basis, from_other_task).unwrap().0.is_none());
        assert!(locate_failure(&basis, abandoned).unwrap().0.is_none());

        basis.checkpoint_sequence += 1;
        assert!(basis.page_number(Some(&cursor)).is_err());
    }

    #[test]
    fn same_run_event_windows_continue_and_missing_parent_is_incomplete() {
        let state = tempfile::tempdir().unwrap();
        let traces = state.path().join("traces");
        std::fs::create_dir(&traces).unwrap();
        let task = TaskId::new();
        let run = RunId::new();
        let wanted = TurnId::new();
        let longer_than_review = 800;
        write_run(
            &traces,
            run,
            std::iter::once(failure(task, wanted))
                .chain((1..longer_than_review).map(|_| RuntimeEvent::RunCompleted)),
        );
        let root = basis(state.path(), task, run, longer_than_review);
        let page = project_page(&root, 0, None).unwrap();
        assert!(page.failed_turns.is_empty());
        assert!(page.next_after.is_some());
        let page = project_page(&root, 1, None).unwrap();
        assert_eq!(page.failed_turns[0].turn_id, wanted);
        assert!(page.next_after.is_none());

        let disconnected = RunId::new();
        write_run(
            &traces,
            disconnected,
            [
                restored(disconnected, RunId::new(), Some(longer_than_review)),
                RuntimeEvent::RunCompleted,
            ],
        );
        let page =
            project_page(&basis(state.path(), task, disconnected, 2), 0, Some(wanted)).unwrap();
        assert!(matches!(page.selected, Some(TurnSelection::Unconfirmed)));
        assert_eq!(page.history, HistoryCoverage::Missing);
        assert!(page.failed_turns.is_empty());
    }
}
