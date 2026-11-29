//! Offline export of one explicitly selected, checkpoint-covered failure.
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};

use agent_contracts::{
    ArtifactLocator, ContentDigest, DirectiveSource, ModelAttempt, ModelAttemptAccounting,
    ModelAttemptState, ModelCallRole, ModelUsage, OperationId, RuntimeEvent, RuntimeEventEnvelope,
    RuntimeFailureClass, TurnId, UsageIdentity, VerificationProbe,
};
use anyhow::{Context, bail, ensure};
use serde::Serialize;
use serde_json::{Value, json};

use super::{
    FailedTurn, HistoryCoverage, NamedSession, Position, TaskWorkspaceScope, exact_reuse_of_source,
    invalidates_source, label, select_task, trace_lineage, verification_exit,
};

const SCHEMA: &str = "agent.session.failed_turn.v1";
const EVIDENCE: &str = "failure-turn.json";
const MAX_EXPORT_BYTES: usize = 1024 * 1024;

#[derive(Serialize)]
pub struct FailureExport {
    directory: PathBuf,
    terminal: FailedTurn,
    evidence_sha256: ContentDigest,
    learning_scope: &'static str,
}

#[derive(Serialize)]
struct Sample {
    schema: &'static str,
    terminal: FailedTurn,
    trace_coverage: HistoryCoverage,
    directive: Option<DirectiveSource>,
    source: Option<SourceBasis>,
    verification_receipts: Vec<VerificationReceipt>,
    unconfirmed_verification_receipts: usize,
    dispatches: Vec<Dispatch>,
    usage_coverage: UsageCoverage,
    learning: LearningFact,
}

#[derive(Serialize)]
struct SourceBasis {
    digest: ContentDigest,
    observed_at: Position,
}

#[derive(Serialize)]
struct VerificationReceipt {
    position: Position,
    recipe: VerificationProbe,
    directive: Option<DirectiveSource>,
    passed: bool,
    exit_code: i32,
    source_digest: Option<ContentDigest>,
    capture: Option<String>,
}

#[derive(Serialize)]
struct LearningFact {
    kind: String,
    scope: &'static str,
    case: String,
    instruction: String,
    observation: Value,
}

#[derive(Default, Serialize)]
struct UsageCoverage {
    complete: bool,
    dispatches_in_view: usize,
    dispatches_with_complete_usage: usize,
    unattributed_model_starts: usize,
    unattributed_usage_rows: usize,
    attempts_without_dispatch: usize,
    admitted_attempts_in_view: usize,
    settled_attempts_in_view: usize,
    attempts_with_token_reports: usize,
    admitted_attempts_without_token_reports: usize,
    attempts_with_valid_cache_read_reports: usize,
}

#[derive(Default, Serialize)]
struct Dispatch {
    operation_id: Option<OperationId>,
    position: Option<Position>,
    model_round: Option<usize>,
    directive: Option<DirectiveSource>,
    usage: Vec<DispatchUsage>,
    attempts: BTreeMap<u32, Attempt>,
}

#[derive(Serialize)]
struct DispatchUsage {
    position: Position,
    identity: UsageIdentity,
    accounting: ModelAttemptAccounting,
    tokens: ReportedTokens,
    covers_dispatch: bool,
}

#[derive(Serialize)]
struct Attempt {
    identity: ModelAttempt,
    admitted_at: Option<Position>,
    settled_at: Option<Position>,
    usage: Option<ReportedTokens>,
}

#[derive(Serialize)]
struct ReportedTokens {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cached_input_tokens: Option<u64>,
    cache_write_input_tokens: Option<u64>,
    cache_accounting_invalid: bool,
}

impl From<&ModelUsage> for ReportedTokens {
    fn from(usage: &ModelUsage) -> Self {
        Self {
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cached_input_tokens: usage.cached_input_tokens,
            cache_write_input_tokens: usage.cache_write_input_tokens,
            cache_accounting_invalid: usage.cache_accounting_invalid
                || usage.cache_read_conflict.is_some(),
        }
    }
}

impl Attempt {
    fn has_token_report(&self) -> bool {
        self.usage
            .as_ref()
            .is_some_and(|row| row.input_tokens.is_some() && row.output_tokens.is_some())
    }
}

impl Dispatch {
    fn has_complete_usage(&self) -> bool {
        let Some(usage) = self.usage.last() else {
            return false;
        };
        self.position.is_some()
            && usage.covers_dispatch
            && usage.accounting.admitted as usize == self.attempts.len()
            && self.attempts.values().all(|row| {
                row.admitted_at.is_some() && row.settled_at.is_some() && row.has_token_report()
            })
    }
}

impl UsageCoverage {
    fn summarize(
        dispatches: &[Dispatch],
        history: HistoryCoverage,
        unknown_starts: usize,
        unknown_usage: usize,
    ) -> Self {
        let mut coverage = Self {
            unattributed_model_starts: unknown_starts,
            unattributed_usage_rows: unknown_usage,
            ..Default::default()
        };
        for row in dispatches {
            if row.position.is_some() {
                coverage.dispatches_in_view += 1;
                coverage.dispatches_with_complete_usage += usize::from(row.has_complete_usage());
            } else {
                coverage.attempts_without_dispatch += row.attempts.len();
            }
            for attempt in row.attempts.values() {
                coverage.admitted_attempts_in_view += usize::from(attempt.admitted_at.is_some());
                coverage.settled_attempts_in_view += usize::from(attempt.settled_at.is_some());
                coverage.attempts_with_token_reports += usize::from(attempt.has_token_report());
                coverage.admitted_attempts_without_token_reports +=
                    usize::from(attempt.admitted_at.is_some() && !attempt.has_token_report());
                coverage.attempts_with_valid_cache_read_reports +=
                    usize::from(attempt.usage.as_ref().is_some_and(|row| {
                        row.cached_input_tokens.is_some() && !row.cache_accounting_invalid
                    }));
            }
        }
        coverage.complete = matches!(history, HistoryCoverage::Complete)
            && coverage.dispatches_in_view > 0
            && coverage.dispatches_with_complete_usage == coverage.dispatches_in_view
            && coverage.unattributed_model_starts == 0
            && coverage.unattributed_usage_rows == 0
            && coverage.attempts_without_dispatch == 0;
        coverage
    }
}

/// Export through the same verified checkpoint and history bounds as review.
pub async fn export_failure(
    session: &NamedSession,
    scope: TaskWorkspaceScope,
    turn_id: TurnId,
    destination: &Path,
) -> anyhow::Result<FailureExport> {
    let plan = session.plan_with_scope(false, scope).await?;
    let checkpoint = plan
        .checkpoint
        .as_ref()
        .context("session has no verified checkpoint")?;
    let task_id = select_task(checkpoint)
        .context("verified checkpoint contains no task")?
        .id;
    let position = Position {
        run_id: checkpoint.run_metadata.run_id,
        sequence: checkpoint.event_cover_seq,
    };
    let state = plan
        .binding()
        .map_or(&session.state_dir, |binding| &binding.state_root)
        .clone();
    let workspace = plan
        .binding()
        .map_or(&session.project, |binding| &binding.workspace_root)
        .clone();
    let protected = [
        session.project.clone(),
        session.state_dir.clone(),
        workspace,
        state.clone(),
    ];
    let destination = destination.to_owned();
    tokio::task::spawn_blocking(move || {
        let (segments, history) = trace_lineage(&state, position);
        let mut selected = segments.iter().flat_map(|rows| {
            rows.iter().enumerate().filter_map(|(index, row)| {
                FailedTurn::from_event(row, task_id)
                    .filter(|failure| failure.turn_id == turn_id)
                    .map(|failure| (failure, &rows[..index]))
            })
        });
        let (terminal, events) = selected.next().context(
            "turn is not a verified failure of the reviewed Task in retained review history",
        )?;
        ensure!(
            selected.next().is_none(),
            "failed turn identity is ambiguous"
        );
        let sample = project_failure(terminal, events, history)?;
        publish_sample(&sample, &destination, &protected)
    })
    .await
    .context("export failed turn worker")?
}

fn project_failure(
    terminal: FailedTurn,
    events: &[RuntimeEventEnvelope],
    history: HistoryCoverage,
) -> anyhow::Result<Sample> {
    let mut dispatches = HashMap::<OperationId, Dispatch>::new();
    let mut directive = None;
    let mut source: Option<SourceBasis> = None;
    let mut receipts = Vec::new();
    let mut unconfirmed_verification_receipts = 0;
    let mut active = false;
    let mut unknown_starts = 0;
    let mut unknown_usage = 0;
    for (index, row) in events.iter().enumerate() {
        let position = Position {
            run_id: row.run_id,
            sequence: row.seq,
        };
        match &row.event {
            RuntimeEvent::ModelDispatchRecordedV1 {
                context,
                directive: origin,
            } if context.turn_id == terminal.turn_id => {
                ensure!(
                    origin
                        .as_ref()
                        .is_none_or(|origin| origin.task_id == terminal.task_id),
                    "model dispatch directive belongs to another Task"
                );
                if directive.as_ref() != origin.as_ref() {
                    source = None;
                    directive = origin.clone();
                }
                let operation = dispatches.entry(context.operation_id).or_default();
                ensure!(
                    operation.position.replace(position).is_none(),
                    "duplicate model dispatch identity"
                );
                operation.operation_id = Some(context.operation_id);
                operation.model_round = Some(context.model_round);
                operation.directive = origin.clone();
            }
            RuntimeEvent::ModelStarted {
                turn_id,
                operation_id,
                ..
            } => {
                active = *turn_id == terminal.turn_id;
                if active
                    && !dispatches
                        .get(operation_id)
                        .is_some_and(|row| row.position.is_some())
                {
                    unknown_starts += 1;
                }
            }
            RuntimeEvent::ModelAttempt { attempt, state }
                if attempt.turn_id == terminal.turn_id
                    && attempt.task_id == Some(terminal.task_id) =>
            {
                let operation = dispatches.entry(attempt.operation_id).or_default();
                operation.operation_id = Some(attempt.operation_id);
                let observed =
                    operation
                        .attempts
                        .entry(attempt.number)
                        .or_insert_with(|| Attempt {
                            identity: attempt.clone(),
                            admitted_at: None,
                            settled_at: None,
                            usage: None,
                        });
                ensure!(
                    observed.identity == *attempt,
                    "conflicting model attempt identity"
                );
                match state {
                    ModelAttemptState::Admitted => {
                        ensure!(
                            observed.settled_at.is_none()
                                && observed.admitted_at.replace(position).is_none(),
                            "duplicate or out-of-order model admission"
                        );
                    }
                    ModelAttemptState::Settled { usage } => {
                        ensure!(
                            observed.settled_at.replace(position).is_none(),
                            "duplicate model attempt settlement"
                        );
                        observed.usage = usage.as_deref().map(ReportedTokens::from);
                    }
                }
            }
            RuntimeEvent::ModelUsed {
                role: ModelCallRole::Main,
                usage,
                usage_identity,
                ..
            } => {
                let attached = usage.as_ref().and_then(|usage| {
                    let accounting = usage.attempt_accounting.as_deref()?;
                    let operation = dispatches.get_mut(&accounting.operation_id)?;
                    Some((usage, accounting, operation))
                });
                if let Some((usage, accounting, operation)) = attached {
                    operation.usage.push(DispatchUsage {
                        position,
                        identity: *usage_identity,
                        accounting: accounting.clone(),
                        tokens: ReportedTokens::from(usage),
                        covers_dispatch: *usage_identity == UsageIdentity::Observed
                            && usage.covers_dispatch(),
                    });
                } else if active {
                    unknown_usage += 1;
                }
            }
            RuntimeEvent::ToolFinished { output, facts } if active => {
                if source
                    .as_ref()
                    .zip(directive.as_ref())
                    .is_some_and(|(evidence, directive)| {
                        exact_reuse_of_source(
                            events,
                            index,
                            evidence.observed_at,
                            terminal.turn_id,
                            directive,
                        )
                        .is_some()
                    })
                {
                    continue;
                }
                let valid = facts
                    .as_ref()
                    .filter(|row| row.validate().is_ok())
                    .map(|row| &row.facts);
                if valid.is_some_and(|facts| {
                    facts.invocation().is_some_and(|invocation| {
                        invocation.identity.turn_id != terminal.turn_id
                            || invocation.identity.task_id != Some(terminal.task_id)
                            || invocation.identity.run_id != position.run_id
                    })
                }) {
                    continue;
                }
                if invalidates_source(output, valid) {
                    source = None;
                }
                if output.tool_name == "verify.run" {
                    let checked = valid.and_then(|facts| {
                        let (recipe, exit_code) = verification_exit(
                            output,
                            facts,
                            position,
                            terminal.turn_id,
                            Some(terminal.task_id),
                        )?;
                        Some((recipe, exit_code, facts.verification_source_digest()))
                    });
                    if let Some((recipe, exit_code, digest)) = checked {
                        source = digest.map(|digest| SourceBasis {
                            digest,
                            observed_at: position,
                        });
                        let capture = output.artifact_ref.as_deref().and_then(|value| {
                            let locator = ArtifactLocator::parse_sealed(value).ok()?;
                            (locator.owner() == "process" && locator.run_id() == position.run_id)
                                .then(|| locator.to_string())
                        });
                        receipts.push(VerificationReceipt {
                            position,
                            recipe: recipe.clone(),
                            directive: directive.clone(),
                            passed: output.ok,
                            exit_code,
                            source_digest: digest,
                            capture,
                        });
                    } else {
                        unconfirmed_verification_receipts += 1;
                    }
                }
            }
            RuntimeEvent::TurnCompleted
            | RuntimeEvent::TurnFailed { .. }
            | RuntimeEvent::TurnCancelled { .. }
            | RuntimeEvent::FocusChanged { .. }
            | RuntimeEvent::FocusCleared
            | RuntimeEvent::TurnCommitFailed { .. } => active = false,
            _ => {}
        }
    }
    let mut dispatches: Vec<_> = dispatches.into_values().collect();
    dispatches.sort_by_key(|row| {
        (
            row.position.map_or(u64::MAX, |position| position.sequence),
            row.operation_id.map(|id| id.0),
        )
    });
    let usage_coverage =
        UsageCoverage::summarize(&dispatches, history, unknown_starts, unknown_usage);
    let scope = if matches!(history, HistoryCoverage::Complete)
        && directive.is_some()
        && matches!(
            terminal.class,
            RuntimeFailureClass::ModelOutputLimit | RuntimeFailureClass::ModelOutputFormat
        ) {
        "workflow"
    } else {
        "operator"
    };
    let learning = LearningFact {
        kind: format!("ordinary_{}", label(terminal.class)),
        scope,
        case: format!("task-{}-turn-{}", terminal.task_id, terminal.turn_id),
        instruction: directive.as_ref().map_or_else(
            || "Directive identity unavailable in retained history".into(),
            |value| {
                format!(
                    "Directive revision {} sha256:{}",
                    value.revision, value.digest
                )
            },
        ),
        observation: json!({
            "schema": SCHEMA,
            "terminal": &terminal,
            "trace_coverage": history,
            "directive_revision": directive.as_ref().map(|value| value.revision),
            "directive_sha256": directive.as_ref().map(|value| value.digest),
            "observed_source": &source,
            "verification_receipts": receipts.len(),
            "passed_verification_receipts": receipts.iter().filter(|row| row.passed).count(),
            "unconfirmed_verification_receipts": unconfirmed_verification_receipts,
            "usage_coverage": &usage_coverage,
            "supplier_debits": "not_recorded_in_runtime_journal"
        }),
    };
    Ok(Sample {
        schema: SCHEMA,
        terminal,
        trace_coverage: history,
        directive,
        source,
        verification_receipts: receipts,
        unconfirmed_verification_receipts,
        dispatches,
        usage_coverage,
        learning,
    })
}

fn publish_sample(
    sample: &Sample,
    destination: &Path,
    protected: &[PathBuf],
) -> anyhow::Result<FailureExport> {
    ensure!(
        destination.is_absolute(),
        "failure export needs an absolute new directory"
    );
    let parent = destination
        .parent()
        .context("failure export needs an existing parent")?
        .canonicalize()?;
    let path = parent.join(
        destination
            .file_name()
            .context("failure export needs a directory name")?,
    );
    for root in protected {
        let root = root.canonicalize()?;
        if path.starts_with(&root) || root.starts_with(&path) {
            bail!("failure export must be outside the project and session state");
        }
    }
    let evidence = serde_json::to_vec_pretty(sample)?;
    ensure!(
        evidence.len() <= MAX_EXPORT_BYTES,
        "failed turn evidence exceeds the export bound"
    );
    let evidence_sha256 = ContentDigest::sha256_bytes(&evidence);
    let mut incident = serde_json::to_value(&sample.learning)?;
    incident["evidence"] = json!({ (EVIDENCE): evidence_sha256 });
    let manifest = serde_json::to_vec_pretty(&json!({
        "schema": "agent.learning.input.v1", "incidents": [incident],
    }))?;

    std::fs::create_dir(&path).context("create new failure export directory")?;
    for (name, bytes) in [(EVIDENCE, evidence), ("learning-input.json", manifest)] {
        // Publish the manifest last. The importer only sees a complete pair.
        let mut temporary = tempfile::NamedTempFile::new_in(&path)?;
        temporary.write_all(&bytes)?;
        temporary.as_file().sync_all()?;
        temporary.persist_noclobber(path.join(name))?;
    }
    #[cfg(unix)]
    {
        std::fs::File::open(&path)?.sync_all()?;
        std::fs::File::open(parent)?.sync_all()?;
    }
    Ok(FailureExport {
        directory: path,
        terminal: sample.terminal.clone(),
        evidence_sha256,
        learning_scope: sample.learning.scope,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::{ModelAttemptProtocol, RunId};

    #[test]
    fn aggregate_usage_cannot_fill_a_missing_physical_report() {
        let id = OperationId::new();
        let position = Position {
            run_id: RunId::new(),
            sequence: 1,
        };
        let empty = ModelUsage::default();
        let mut dispatch = Dispatch {
            operation_id: Some(id),
            position: Some(position),
            usage: vec![DispatchUsage {
                position,
                identity: UsageIdentity::Observed,
                accounting: ModelAttemptAccounting {
                    operation_id: id,
                    admitted: 1,
                    settled: 1,
                    fully_reported: 1,
                    audit_incomplete: false,
                },
                tokens: ReportedTokens::from(&empty),
                covers_dispatch: true,
            }],
            attempts: BTreeMap::from([(
                1,
                Attempt {
                    identity: ModelAttempt {
                        operation_id: id,
                        task_id: None,
                        turn_id: TurnId::new(),
                        generation: 1,
                        number: 1,
                        protocol: ModelAttemptProtocol::ChatCompletions,
                    },
                    admitted_at: Some(position),
                    settled_at: Some(position),
                    usage: None,
                },
            )]),
            ..Default::default()
        };
        let view = |dispatch: &Dispatch, history| {
            UsageCoverage::summarize(std::slice::from_ref(dispatch), history, 0, 0)
        };
        let incomplete = view(&dispatch, HistoryCoverage::Complete);
        assert_eq!(incomplete.admitted_attempts_in_view, 1);
        assert_eq!(incomplete.admitted_attempts_without_token_reports, 1);
        assert!(!incomplete.complete);
        dispatch.attempts.get_mut(&1).unwrap().usage = Some(ReportedTokens::from(&ModelUsage {
            input_tokens: Some(0),
            output_tokens: Some(4),
            cached_input_tokens: Some(0),
            ..Default::default()
        }));
        let complete = view(&dispatch, HistoryCoverage::Complete);
        assert_eq!(complete.attempts_with_valid_cache_read_reports, 1);
        assert!(complete.complete);
        assert!(!view(&dispatch, HistoryCoverage::Bounded).complete);
    }
}
