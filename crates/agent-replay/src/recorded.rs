//! Read delivered-context evidence from the original journal IDs. Engine
//! simulation may assign different IDs and can answer separate policy questions.
use std::collections::{HashMap, HashSet};

use agent_contracts::{
    ContextConsumptionAck, ContextItemId, DirectiveSource, OperationId, RuntimeEvent,
    RuntimeEventEnvelope, TurnId,
};
use anyhow::{Context, ensure};

#[derive(Debug, Clone, Default)]
pub struct RecordedReplay {
    pub prepared: usize,
    pub rounds: Vec<RecordedRound>,
}

#[derive(Debug, Clone)]
pub struct RecordedRound {
    pub operation_id: OperationId,
    pub turn_id: TurnId,
    pub model_round: usize,
    pub started_seq: u64,
    pub directive: Option<DirectiveSource>,
    pub prepared: Option<Box<ContextConsumptionAck>>,
    pub confirmed: Option<Box<ContextConsumptionAck>>,
    selection: Option<HashSet<ContextItemId>>,
}

pub(crate) fn is_native_trace(events: &[RuntimeEventEnvelope]) -> bool {
    events.iter().any(|row| {
        matches!(
            row.event,
            RuntimeEvent::ModelStarted { .. }
                | RuntimeEvent::ModelDispatchRecordedV1 { .. }
                | RuntimeEvent::RuntimeCommitBarrier {
                    kind: agent_contracts::RuntimeCommitKind::RunStart,
                    ..
                }
        )
    })
}

pub(crate) fn read_recorded(events: &[RuntimeEventEnvelope]) -> anyhow::Result<RecordedReplay> {
    let mut record = RecordedReplay::default();
    let mut by_operation = HashMap::new();
    let mut selected = None;
    let mut dispatch = None;
    for row in events {
        match &row.event {
            RuntimeEvent::ContextPrepared {
                selected: items, ..
            } => {
                record.prepared += 1;
                selected = Some(items.iter().map(|item| item.item_id).collect());
                dispatch = None;
            }
            RuntimeEvent::ModelDispatchRecordedV1 { context, directive } => {
                context
                    .validate()
                    .with_context(|| format!("dispatch evidence at sequence {}", row.seq))?;
                ensure!(
                    selected.is_some() && dispatch.is_none(),
                    "unpaired dispatch evidence at sequence {}",
                    row.seq
                );
                dispatch = Some((context.clone(), directive.clone()));
            }
            RuntimeEvent::ModelStarted {
                turn_id,
                operation_id,
                model_round,
                ..
            } => {
                let (prepared, directive) = if let Some((context, directive)) = dispatch.take() {
                    ensure!(
                        context.operation_id == *operation_id
                            && context.turn_id == *turn_id
                            && context.model_round == *model_round,
                        "dispatch evidence does not identify model start at sequence {}",
                        row.seq
                    );
                    (Some(context), directive)
                } else {
                    (None, None)
                };
                ensure!(
                    by_operation
                        .insert(*operation_id, record.rounds.len())
                        .is_none(),
                    "duplicate model start for operation {operation_id}"
                );
                let selection = selected.take();
                if let Some(context) = prepared.as_deref() {
                    validate_selection(context, selection.as_ref())?;
                }
                record.rounds.push(RecordedRound {
                    operation_id: *operation_id,
                    turn_id: *turn_id,
                    model_round: *model_round,
                    started_seq: row.seq,
                    directive,
                    prepared,
                    confirmed: None,
                    selection,
                });
            }
            RuntimeEvent::ContextConsumed { ack } => {
                ack.validate()
                    .with_context(|| format!("context acknowledgement at sequence {}", row.seq))?;
                let index = *by_operation.get(&ack.operation_id).with_context(|| {
                    format!(
                        "context acknowledgement has no observed model start for {}",
                        ack.operation_id
                    )
                })?;
                let round = &mut record.rounds[index];
                ensure!(
                    round.confirmed.is_none()
                        && ack.turn_id == round.turn_id
                        && ack.model_round == round.model_round,
                    "context acknowledgement has an invalid model identity"
                );
                if let Some(prepared) = round.prepared.as_deref() {
                    ensure!(
                        prepared == ack,
                        "context acknowledgement differs from recorded dispatch for {}",
                        ack.operation_id
                    );
                }
                validate_selection(ack, round.selection.as_ref())?;
                round.confirmed = Some(Box::new(ack.clone()));
            }
            RuntimeEvent::TurnCompleted
            | RuntimeEvent::TurnFailed { .. }
            | RuntimeEvent::TurnCancelled { .. }
            | RuntimeEvent::RuntimeRestored { .. } => {
                selected = None;
                dispatch = None;
            }
            _ => {}
        }
    }
    Ok(record)
}

fn validate_selection(
    context: &ContextConsumptionAck,
    selection: Option<&HashSet<ContextItemId>>,
) -> anyhow::Result<()> {
    ensure!(
        selection.is_some_and(|selected| context.item_ids.iter().all(|id| selected.contains(id))),
        "context evidence has no matching prepared selection for {}",
        context.operation_id
    );
    Ok(())
}

pub(crate) fn render_recorded(record: &RecordedReplay) -> String {
    use std::fmt::Write as _;
    let confirmed = record
        .rounds
        .iter()
        .filter(|round| round.confirmed.is_some())
        .count();
    let verified = record
        .rounds
        .iter()
        .filter(|round| round.prepared.is_some() && round.confirmed.is_some())
        .count();
    let mut out = format!(
        "recorded context: {} preparations | {} starts | {confirmed} acknowledgements | {verified} verified against packed dispatches\n",
        record.prepared,
        record.rounds.len()
    );
    for round in &record.rounds {
        if let Some(ack) = &round.confirmed {
            let _ = writeln!(
                out,
                "  start seq {} op {} round {}: {} items, {} foreground, {} references, {} file windows",
                round.started_seq,
                round.operation_id,
                round.model_round,
                ack.item_ids.len(),
                ack.foreground_item_ids.len(),
                ack.external_item_ids.len(),
                ack.file_body_windows.len()
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reported_exposure_requires_the_original_model_acknowledgement() {
        let run_id = agent_contracts::RunId::new();
        let context = ContextConsumptionAck {
            turn_id: TurnId::new(),
            operation_id: OperationId::new(),
            model_round: 1,
            materialization_id: 5,
            item_ids: Vec::new(),
            external_item_ids: Vec::new(),
            foreground_item_ids: Vec::new(),
            file_body_windows: Vec::new(),
        };
        let row = |seq, event| RuntimeEventEnvelope {
            run_id,
            seq,
            timestamp_ms: 0,
            event,
        };
        let mut rows = vec![
            row(
                1,
                RuntimeEvent::ContextPrepared {
                    diagnostics: Default::default(),
                    selected: Vec::new(),
                    materialize_ms: 0,
                },
            ),
            row(
                2,
                RuntimeEvent::ModelDispatchRecordedV1 {
                    context: Box::new(context.clone()),
                    directive: None,
                },
            ),
            row(
                3,
                RuntimeEvent::ModelStarted {
                    turn_id: context.turn_id,
                    operation_id: context.operation_id,
                    generation: 1,
                    surface_revision: 0,
                    model_round: context.model_round,
                    prompt_layers: Default::default(),
                    turn_checkpoint: Default::default(),
                },
            ),
        ];
        assert!(read_recorded(&rows).unwrap().rounds[0].confirmed.is_none());
        rows.push(row(
            4,
            RuntimeEvent::ContextConsumed {
                ack: context.clone(),
            },
        ));
        assert_eq!(
            read_recorded(&rows).unwrap().rounds[0].confirmed.as_deref(),
            Some(&context)
        );
        let mut wrong = context;
        wrong.materialization_id += 1;
        rows[3].event = RuntimeEvent::ContextConsumed { ack: wrong };
        assert!(
            read_recorded(&rows)
                .unwrap_err()
                .to_string()
                .contains("differs from recorded dispatch")
        );
    }
}
