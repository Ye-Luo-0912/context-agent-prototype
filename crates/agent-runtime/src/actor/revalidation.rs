//! Hash-only revalidation shares the existing Actor operation lane. The
//! worker owns a clone, never live task state or effect authority.
use super::*;
use crate::execution::body_cache::{
    CARRIED_READ_OWNER, CarriedReadBody, MAX_CARRIED_READS, MAX_PROTOCOL_BODIES,
    MAX_PROTOCOL_BODY_BYTES, MAX_PROTOCOL_BODY_TOTAL_BYTES, covers_read_window,
};
use crate::execution::{MAX_REVALIDATE_PER_ROUND, ResourceRevisionChecks, revision_checks};
use agent_contracts::{ContentDigest, FileBodyWindow, ResourceVersionOracle, ToolExecutionFacts};
use futures_util::{FutureExt, Stream, StreamExt};
use std::collections::{BTreeMap, HashSet};
use std::panic::AssertUnwindSafe;
use tokio::time::Instant;

pub(crate) const REVALIDATION_TIMEOUT: Duration = Duration::from_secs(5);
const REVALIDATION_CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);
const CONCURRENT_CARRIED_ARTIFACT_READS: usize = 2;

struct CarriedReadDemand<'a> {
    workspace: &'a agent_workspace::Workspace,
    candidates: Vec<usize>,
    retrying: Vec<String>,
    /// At handoff, a cited small file can be compared directly with
    /// the prior interpretation. Explicit requests keep the normal cap.
    comparison_only: bool,
}

enum CarriedBodyRead {
    Ready(String),
    Retryable,
    Unusable,
}

async fn revalidate_round(
    mut execution: ExecutionState,
    oracle: &dyn ResourceVersionOracle,
    query: &str,
    priority: &[String],
    prior_review_paths: &[String],
    deadline: Instant,
    read_demand: Option<CarriedReadDemand<'_>>,
) -> AgentResult<RevalidatedResources> {
    let (pending, mut paths) = execution.plan_file_revalidation(query, priority);
    if !prior_review_paths.is_empty() {
        let mut seen = HashSet::new();
        paths = prior_review_paths
            .iter()
            .chain(&paths)
            .filter(|path| seen.insert(path.as_str()))
            .take(MAX_REVALIDATE_PER_ROUND)
            .cloned()
            .collect();
    }
    let candidates = read_demand
        .as_ref()
        .map_or(&[][..], |demand| demand.candidates.as_slice());
    // Each eligible descriptor is sent at most once. The whole bounded
    // index queue fits here, even if both artifact readers are waiting.
    let (ready_tx, ready_rx) = mpsc::channel(MAX_PROTOCOL_BODIES);
    let versions = observe_file_checks(&execution, oracle, paths, candidates, ready_tx, deadline);
    let reads = async {
        if let Some(demand) = read_demand.as_ref() {
            let stream = futures_util::stream::unfold(ready_rx, |mut receiver| async move {
                receiver.recv().await.map(|index| (index, receiver))
            });
            read_carried_candidates(&execution, stream, deadline, |read, max_bytes| {
                let cap = if demand.comparison_only {
                    max_bytes.min(1024)
                } else {
                    max_bytes
                };
                retained_read_body(demand.workspace, read, cap)
            })
            .await
        } else {
            Vec::new()
        }
    };
    let ((checks, file_queries_timed_out), ready) =
        AssertUnwindSafe(async { tokio::join!(versions, reads) })
            .catch_unwind()
            .await
            .map_err(|_| {
                AgentError::Internal(
                    "resource revalidation panicked; prior freshness retained".into(),
                )
            })?;
    execution.apply_file_revalidation(pending, &checks);
    let body_retries = read_demand.map_or_else(Vec::new, |demand| {
        demand
            .candidates
            .into_iter()
            .filter_map(|index| {
                let read = &execution.carried_reads[index];
                if demand.retrying.contains(&read.artifact_ref)
                    || !carried_window_is_fresh(&execution, &read.window)
                {
                    return None;
                }
                // The version may settle after the body readers have used their
                // deadline. Give a queued or temporarily unavailable body one
                // follow-up while it still belongs to this turn's demand.
                match ready.iter().find(|(candidate, _)| *candidate == index) {
                    None | Some((_, CarriedBodyRead::Retryable)) => Some(read.artifact_ref.clone()),
                    _ => None,
                }
            })
            .collect()
    });
    let bodies = admit_carried_bodies(&execution, ready);
    let prior_review_revisions = prior_review_paths
        .iter()
        .filter_map(|path| Some((path.clone(), checks.get(path)?.as_ref().ok()?.clone())))
        .collect();
    execution.task_notes.clear_checks();
    execution
        .task_notes
        .check_sources(
            oracle,
            checks,
            query,
            execution.directive_revision,
            deadline,
        )
        .await;
    Ok(RevalidatedResources {
        execution,
        bodies,
        body_retries,
        file_queries_timed_out,
        prior_review_revisions,
    })
}

async fn observe_file_checks(
    execution: &ExecutionState,
    oracle: &dyn ResourceVersionOracle,
    paths: Vec<String>,
    candidates: &[usize],
    ready: mpsc::Sender<usize>,
    deadline: Instant,
) -> (ResourceRevisionChecks, bool) {
    for &index in candidates {
        let window = &execution.carried_reads[index].window;
        if !paths.contains(&window.path) && carried_window_is_fresh(execution, window) {
            let _ = ready.try_send(index);
        }
    }
    let expected = paths.iter().collect::<std::collections::HashSet<_>>().len();
    let mut revisions = std::pin::pin!(revision_checks(oracle, paths, Some(deadline)));
    let mut checks = ResourceRevisionChecks::with_capacity(expected);
    let mut timed_out = false;
    while checks.len() < expected {
        if Instant::now() >= deadline {
            return (checks, true);
        }
        let (path, result, lookup_timed_out) =
            match tokio::time::timeout_at(deadline, revisions.next()).await {
                Ok(Some(pair)) => pair,
                Ok(None) => break,
                _ => return (checks, true),
            };
        timed_out |= lookup_timed_out;
        if let Ok(Some(revision)) = &result {
            for &index in candidates {
                let window = &execution.carried_reads[index].window;
                if window.path == path && window.revision.as_deref() == Some(revision.as_str()) {
                    let _ = ready.try_send(index);
                }
            }
        }
        checks.insert(path, result);
    }
    (checks, timed_out)
}

pub(super) struct PendingRevalidation {
    has_external_context: bool,
    task: JoinHandle<()>,
    result: Arc<tokio::sync::Mutex<Option<RevalidatedRound>>>,
}

struct RevalidatedResources {
    execution: ExecutionState,
    bodies: Vec<(FileBodyWindow, String)>,
    body_retries: Vec<String>,
    file_queries_timed_out: bool,
    prior_review_revisions: BTreeMap<String, Option<String>>,
}

struct RevalidatedRound {
    workspace_observation: Option<Box<crate::workspace_changes::Observation>>,
    resources: AgentResult<RevalidatedResources>,
    recipe_sources: Vec<(
        agent_contracts::VerificationSourceScope,
        Option<ContentDigest>,
    )>,
}

type RecipeScanKey = (std::path::PathBuf, agent_contracts::VerificationSourceScope);

#[derive(Clone, Copy)]
pub(crate) enum RecipeScanWait {
    ReturnPending,
    UntilDeadline,
}

static ACTIVE_RECIPE_SCANS: std::sync::LazyLock<
    std::sync::Mutex<
        std::collections::HashMap<RecipeScanKey, std::sync::Weak<tokio::sync::Semaphore>>,
    >,
> = std::sync::LazyLock::new(Default::default);

fn recipe_scan_gate(key: &RecipeScanKey) -> Option<Arc<tokio::sync::Semaphore>> {
    let mut active = ACTIVE_RECIPE_SCANS.lock().ok()?;
    if let Some(gate) = active.get(key).and_then(std::sync::Weak::upgrade) {
        return Some(gate);
    }
    if active.len() >= 64 {
        active.retain(|_, weak| weak.strong_count() > 0);
    }
    let gate = Arc::new(tokio::sync::Semaphore::new(1));
    active.insert(key.clone(), Arc::downgrade(&gate));
    Some(gate)
}

struct RecipeScanJob(tokio::task::JoinHandle<AgentResult<ContentDigest>>);

impl Drop for RecipeScanJob {
    fn drop(&mut self) {
        // A queued job can be cancelled. A running job owns its scope
        // permit until completion, even if this caller has timed out.
        self.0.abort();
    }
}

pub(crate) async fn scan_recipe_sources(
    source_root: Option<&std::path::Path>,
    scopes: std::collections::HashSet<agent_contracts::VerificationSourceScope>,
    deadline: Instant,
    wait: RecipeScanWait,
) -> Vec<(
    agent_contracts::VerificationSourceScope,
    Option<ContentDigest>,
)> {
    scan_recipe_sources_with(
        source_root,
        scopes,
        deadline,
        wait,
        agent_workspace::Workspace::verification_source_digest,
    )
    .await
}

async fn scan_recipe_sources_with(
    source_root: Option<&std::path::Path>,
    scopes: std::collections::HashSet<agent_contracts::VerificationSourceScope>,
    deadline: Instant,
    wait: RecipeScanWait,
    read: impl Fn(
        &std::path::Path,
        agent_contracts::VerificationSourceScope,
    ) -> AgentResult<ContentDigest>
    + Clone
    + Send
    + 'static,
) -> Vec<(
    agent_contracts::VerificationSourceScope,
    Option<ContentDigest>,
)> {
    futures_util::future::join_all(scopes.into_iter().map(|scope| {
        let read = read.clone();
        async move {
            let Some(root) = source_root.filter(|_| Instant::now() < deadline) else {
                return (scope, None);
            };
            // A running filesystem scan may outlive an earlier caller's async
            // deadline. Depending on `wait`, either return pending immediately
            // or wait up to this caller's deadline for the per-scope gate to
            // clear, then run a fresh scan instead of borrowing a stale digest.
            let key = (root.to_owned(), scope);
            let Some(gate) = recipe_scan_gate(&key) else {
                return (scope, None);
            };
            let permit = match wait {
                RecipeScanWait::ReturnPending => match gate.try_acquire_owned() {
                    Ok(permit) => permit,
                    Err(_) => return (scope, None),
                },
                RecipeScanWait::UntilDeadline => {
                    match tokio::time::timeout_at(deadline, gate.acquire_owned()).await {
                        Ok(Ok(permit)) => permit,
                        _ => return (scope, None),
                    }
                }
            };
            if Instant::now() >= deadline {
                return (scope, None);
            }
            let scan_root = key.0;
            let mut job = RecipeScanJob(tokio::task::spawn_blocking(move || {
                let _permit = permit;
                read(&scan_root, scope)
            }));
            let digest = tokio::time::timeout_at(deadline, &mut job.0)
                .await
                .ok()
                .and_then(Result::ok)
                .and_then(Result::ok);
            (scope, digest)
        }
    }))
    .await
}

fn carried_read_candidates(execution: &ExecutionState, relevant: &[String]) -> Vec<usize> {
    // Sealing makes a window recoverable. Only current demand warrants
    // opening its artifact and spending model input on the body.
    execution
        .carried_reads
        .iter()
        .enumerate()
        .filter(|(_, read)| relevant.contains(&read.window.path) && read.validate())
        .map(|(index, _)| index)
        .take(MAX_PROTOCOL_BODIES)
        .collect()
}

fn handoff_sources(execution: &ExecutionState, directive: &str) -> Vec<usize> {
    let query = crate::execution::task_notes::TaskNoteQuery::new(directive);
    let mut indices = Vec::new();
    let mut paths = HashSet::new();
    for note in execution.task_notes.entries.iter().rev() {
        if note.directive_revision >= execution.directive_revision
            || !(query.names(note) || query.concerns_claim(note, true))
        {
            continue;
        }
        for window in note
            .evidence
            .iter()
            .filter_map(|e| e.observed_body.as_ref())
        {
            let Some(revision) = window.revision.as_deref() else {
                continue;
            };
            if window.complete
                && window.covers_file
                && !execution.task_wrote(&window.path, revision)
                && let Some(index) = execution
                    .carried_reads
                    .iter()
                    .position(|r| r.window == *window && r.validate())
                && paths.insert(&window.path)
            {
                indices.push(index);
                if indices.len() == 3 {
                    return indices;
                }
            }
        }
    }
    indices
}

fn carried_window_is_fresh(execution: &ExecutionState, window: &FileBodyWindow) -> bool {
    execution.checked_files.iter().any(|fact| {
        fact.path == window.path
            && Some(fact.digest.as_str()) == window.revision.as_deref()
            && fact.freshness == ResourceFreshness::Fresh
    })
}

async fn read_carried_candidates<'a, F, ReadBody>(
    execution: &'a ExecutionState,
    candidates: impl Stream<Item = usize>,
    deadline: Instant,
    mut read_body: F,
) -> Vec<(usize, CarriedBodyRead)>
where
    F: FnMut(&'a CarriedReadBody, usize) -> ReadBody,
    ReadBody: Future<Output = CarriedBodyRead>,
{
    // Stage at most the bounded carried set, once per artifact. Unordered
    // polling lets a completed read free its slot even while an earlier
    // one stalls. Only admission below uses newest-first order.
    candidates
        .take_while(|_| std::future::ready(Instant::now() < deadline))
        .map(|index| {
            let pending = read_body(&execution.carried_reads[index], MAX_PROTOCOL_BODY_BYTES);
            async move {
                let body = tokio::time::timeout_at(deadline, pending)
                    .await
                    .unwrap_or(CarriedBodyRead::Retryable);
                (index, body)
            }
        })
        .buffer_unordered(CONCURRENT_CARRIED_ARTIFACT_READS)
        .collect()
        .await
}

fn admit_carried_bodies(
    execution: &ExecutionState,
    mut ready: Vec<(usize, CarriedBodyRead)>,
) -> Vec<(FileBodyWindow, String)> {
    ready.sort_unstable_by_key(|(index, _)| *index);

    let mut remaining_bytes = MAX_PROTOCOL_BODY_TOTAL_BYTES;
    let mut bodies = Vec::new();
    for (index, result) in ready {
        let CarriedBodyRead::Ready(body) = result else {
            continue;
        };
        let window = &execution.carried_reads[index].window;
        // Only release bytes whose exact revision is Fresh in the final
        // execution projection. Ignore stale bodies before spending room.
        if carried_window_is_fresh(execution, window)
            && let Some(remaining) = remaining_bytes.checked_sub(body.len())
        {
            remaining_bytes = remaining;
            bodies.push((window.clone(), body));
        }
    }
    bodies
}

#[cfg(test)]
async fn load_read_windows<'a, F, ReadBody>(
    execution: &'a ExecutionState,
    relevant: &[String],
    deadline: Instant,
    read_body: F,
) -> Vec<(FileBodyWindow, String)>
where
    F: FnMut(&'a CarriedReadBody, usize) -> ReadBody,
    ReadBody: Future<Output = CarriedBodyRead>,
{
    let candidates = carried_read_candidates(execution, relevant)
        .into_iter()
        .filter(|&index| carried_window_is_fresh(execution, &execution.carried_reads[index].window))
        .collect::<Vec<_>>();
    let ready = read_carried_candidates(
        execution,
        futures_util::stream::iter(candidates),
        deadline,
        read_body,
    )
    .await;
    admit_carried_bodies(execution, ready)
}

async fn retained_read_body(
    workspace: &agent_workspace::Workspace,
    read: &CarriedReadBody,
    max_bytes: usize,
) -> CarriedBodyRead {
    let Ok(locator) = ArtifactLocator::parse_sealed(&read.artifact_ref) else {
        return CarriedBodyRead::Unusable;
    };
    match workspace
        .read_sealed_artifact_prefix_for_run(&read.artifact_ref, locator.run_id(), max_bytes)
        .await
    {
        Ok((bytes, total)) if !bytes.is_empty() && total == bytes.len() as u64 => {
            String::from_utf8(bytes).map_or(CarriedBodyRead::Unusable, CarriedBodyRead::Ready)
        }
        Err(AgentError::Io(_)) => CarriedBodyRead::Retryable,
        _ => CarriedBodyRead::Unusable,
    }
}

impl RuntimeActor {
    pub(super) async fn retain_read_window(
        &mut self,
        output: &ToolOutput,
        facts: &ToolExecutionFacts,
    ) {
        let [touch] = facts.resource_touches() else {
            return;
        };
        let Some(window) = crate::prompt::file_read_window_from_output(output, touch) else {
            return;
        };
        let Some(revision) = window.revision.as_deref() else {
            return;
        };
        let Some(turn) = self.state.turn.as_mut() else {
            return;
        };
        if facts.may_mutate_workspace() != Some(false)
            || !window.complete
            || output.model_content.is_empty()
            || output.model_content.len() > MAX_PROTOCOL_BODY_BYTES
            || !turn.execution.checked_files.iter().any(|fact| {
                fact.path == window.path
                    && fact.digest == revision
                    && fact.freshness == ResourceFreshness::Fresh
            })
        {
            return;
        }
        let Some(workspace) = self.services.artifact_workspace() else {
            return;
        };
        // Keep the sealed references, not their text, when a readback of
        // the new deliverable competes with the older source at the cap.
        let citations: Vec<_> = if self.services.view_evidence() {
            super::view_evidence::selection(turn, true)
                .into_iter()
                .flat_map(|v| v.citations.iter().filter_map(|c| v.view.focus.get(c.slot)))
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        let deadline = Instant::now() + Duration::from_millis(250);
        if self.services.view_evidence()
            && let Some(old) = super::view_evidence::prior_for_update(turn, &window).cloned()
            && let Some(read) = turn
                .execution
                .carried_reads
                .iter()
                .find(|r| r.window == old && r.validate())
            && let Ok(CarriedBodyRead::Ready(body)) = tokio::time::timeout_at(
                deadline,
                retained_read_body(workspace, read, MAX_PROTOCOL_BODY_BYTES),
            )
            .await
        {
            super::view_evidence::compare_read(turn, &old, &body, &window, output);
        }
        let existing = &mut turn.execution.carried_reads;
        if let Some(index) = existing
            .iter()
            .position(|read| covers_read_window(&read.window, &window))
        {
            match tokio::time::timeout_at(
                deadline,
                retained_read_body(workspace, &existing[index], MAX_PROTOCOL_BODY_BYTES),
            )
            .await
            {
                Ok(CarriedBodyRead::Ready(_)) => {
                    let previous = existing.remove(index);
                    if self.services.compact_background_reads {
                        turn.protocol_bodies.remember_background_read(&previous);
                    }
                    existing.insert(0, previous);
                    return;
                }
                Ok(CarriedBodyRead::Retryable | CarriedBodyRead::Unusable) => {
                    existing.remove(index);
                }
                Err(_) => return,
            }
        }
        // Optional observational evidence. Publish a reference only after
        // its body has actually sealed, and bound disk delay on the actor.
        let Ok(Ok(artifact_ref)) = tokio::time::timeout_at(
            deadline,
            workspace.write_artifact(
                self.core.run_id(),
                CARRIED_READ_OWNER,
                "txt",
                output.model_content.as_bytes(),
            ),
        )
        .await
        else {
            return;
        };
        let read = CarriedReadBody {
            window,
            artifact_ref,
        };
        if read.validate() {
            existing.retain(|old| {
                (old.window.path != read.window.path || old.window.revision == read.window.revision)
                    && !covers_read_window(&read.window, &old.window)
            });
            if self.services.compact_background_reads {
                turn.protocol_bodies.remember_background_read(&read);
            }
            existing.insert(0, read);
            // Keep at most two named task-output *references* when unrelated
            // observations roll through. Never pin the body or grow the cap.
            let mut keep = Vec::new();
            if existing.len() > MAX_CARRIED_READS
                && self.services.verified_file_context
                && self.services.handoff_reserve
                && self.services.independent_handoff
                && turn.execution.directive_revision > 1
            {
                for (index, row) in existing.iter().enumerate().skip(1) {
                    let w = &row.window;
                    if w.covers_file
                        && row.validate()
                        && crate::execution::references_document(
                            &turn.turn_frame.user_message,
                            &w.path,
                        )
                        && turn
                            .execution
                            .task_written_versions
                            .iter()
                            .any(|d| d.path == w.path && d.revision == w.revision)
                        && turn.execution.checked_files.iter().any(|f| {
                            f.path == w.path
                                && f.freshness == ResourceFreshness::Fresh
                                && Some(f.digest.as_str()) == w.revision.as_deref()
                        })
                    {
                        keep.push(index);
                        if keep.len() == 2 {
                            break;
                        }
                    }
                }
            }
            if existing.len() > MAX_CARRIED_READS {
                let candidates = || (1..existing.len()).rev().filter(|i| !keep.contains(i));
                if let Some(index) = candidates()
                    .find(|&i| !citations.contains(&existing[i].window))
                    .or_else(|| candidates().next())
                {
                    existing.remove(index);
                }
            }
            existing.truncate(MAX_CARRIED_READS);
        }
    }

    pub(super) async fn begin_resource_revalidation(
        &mut self,
        has_external_context: bool,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) {
        let linked = self.state.turn.as_ref().and_then(|turn| {
            let (index, _) = self.handoff_reference(turn)?;
            let read = &turn.execution.carried_reads[index];
            (!turn.revalidate_entry
                && !turn.protocol_bodies.eligible_rows(&[]).iter().any(|r| {
                    r.window
                        .as_ref()
                        .is_some_and(|w| covers_read_window(w, &read.window))
                }))
            .then_some(index)
        });
        let prior_review_paths = self
            .state
            .turn
            .as_ref()
            .filter(|turn| turn.revalidate_entry)
            .map(|turn| {
                self.retained_file_review_windows(&turn.turn_frame.user_message)
                    .into_iter()
                    .map(|window| window.path.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let mut related_paths = self
            .state
            .task_id
            .and_then(|id| self.state.tasks.get(id))
            .map(|task| {
                let (execution, round) = self
                    .state
                    .turn
                    .as_ref()
                    .map(|turn| (&turn.execution, turn.model_round))
                    .unwrap_or((&task.resume, 0));
                let mut paths =
                    execution.validation_source_paths(&task.anchor.validation_checks, round);
                if !execution.next_action_needs_review() {
                    paths.extend(
                        execution
                            .carried_reads
                            .iter()
                            .map(|read| &read.window.path)
                            .filter(|path| {
                                agent_contracts::path_exactly_in_directive(
                                    &task.anchor.next_action,
                                    path,
                                )
                            })
                            .cloned(),
                    );
                }
                paths
            })
            .unwrap_or_default();
        // Before the last write + review + correction + answer opportunity,
        // recover a dropped, explicitly requested pre-edit snapshot once.
        // Use the ordinary version worker and sealed reader, not a tool call.
        let late_handoff = self.services.verified_file_context
            && self.services.handoff_reserve
            && self.services.independent_handoff
            && self.autonomous_enabled()
            && self.offer_pair_choice()
            && self.state.turn.as_ref().is_some_and(|t| {
                t.execution.directive_revision > 1
                    && self
                        .decision_round_limit()
                        .saturating_sub(self.handoff_decisions_used(t))
                        == 3
            });
        // Pairing is a projection of an actual current-question association,
        // not a feature flag. The workspace note may accompany a revalidation
        // round only when the task has one unique committed reply that the
        // current follow-up can address.
        let pairable_committed_reply = self
            .state
            .task_id
            .and_then(|id| {
                let task = self.state.tasks.get(id)?;
                let turn = self.state.turn.as_ref()?;
                crate::execution::task_notes::hypotheses::reply_locator(
                    &task.directive_history,
                    &turn.prior_user_directives,
                    &turn.turn_frame.user_message,
                )
            })
            .is_some();
        let order = self.resume_note_order();
        let Some(turn) = self.state.turn.as_mut() else {
            return;
        };
        turn.execution.task_notes.resume_order = order;
        let carried_paths = turn
            .execution
            .carried_reads
            .iter()
            .map(|read| read.window.path.as_str());
        let directive = &turn.turn_frame.user_message;
        turn.execution.task_notes.attention_enabled = self.services.memory_autonomy;
        turn.execution
            .task_notes
            .prepare_hypotheses(directive, self.services.hypothesis_context);
        let entering = std::mem::take(&mut turn.revalidate_entry);
        // Names are not read permissions. Reuse only an exact, already
        // sealed window. The normal worker rechecks it within its existing
        // deadline and hash budget. Never substitute a different interval.
        let selected =
            if self.services.named_views() && self.services.resource_version_oracle().is_some() {
                super::view_evidence::selection(turn, self.services.view_evidence())
                    .map(|v| v.view.focus.clone())
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
        for w in &selected {
            if let Some(fact) = turn.execution.checked_files.iter_mut().find(|f| {
                f.path == w.path
                    && Some(&f.digest) == w.revision.as_ref()
                    && f.freshness == ResourceFreshness::Fresh
            }) {
                fact.freshness = ResourceFreshness::NeedsRevalidation;
            }
        }
        // A resident, sealed body can stay visible for several decisions.
        // Recheck the workspace identity of named files in the existing
        // bounded worker, without reopening their artifacts or granting a read.
        if self.services.verified_file_context
            && !entering
            && self.services.resource_version_oracle().is_some()
        {
            for read in &turn.execution.carried_reads {
                let window = &read.window;
                if window.covers_file
                    && read.validate()
                    && crate::execution::references_document(directive, &window.path)
                    && (turn.protocol_bodies.has_carried_window(window)
                        || late_handoff
                            && window
                                .revision
                                .as_deref()
                                .is_some_and(|rev| turn.execution.task_wrote(&window.path, rev)))
                    && let Some(fact) = turn.execution.checked_files.iter_mut().find(|f| {
                        f.path == window.path
                            && Some(f.digest.as_str()) == window.revision.as_deref()
                            && f.freshness == ResourceFreshness::Fresh
                    })
                {
                    fact.freshness = ResourceFreshness::NeedsRevalidation;
                }
            }
        }
        let retrying = &turn.protocol_bodies.carried_read_retries;
        let revisit_reads = !turn.execution.carried_reads.is_empty()
            && (entering || turn.execution.has_pending_file_revalidation() || !retrying.is_empty());
        if revisit_reads {
            related_paths
                .extend(super::model::continuation_file_paths(&turn.execution, directive).paths);
        }
        let groups = if revisit_reads {
            agent_contracts::mentioned_file_group_paths(directive, carried_paths.clone())
        } else {
            Default::default()
        };
        related_paths.extend(
            carried_paths
                .filter(|path| {
                    agent_contracts::path_exactly_in_directive(directive, path)
                        || groups.contains(path)
                })
                .map(str::to_owned),
        );
        let mut unique = std::collections::HashSet::new();
        let original_demand = related_paths.len();
        turn.investigation_only.retain(|w| {
            !related_paths.contains(&w.path)
                && turn.execution.carried_reads.iter().any(|r| r.window == *w)
        });
        related_paths.extend(selected.iter().map(|w| w.path.clone()));
        let exclusive: HashSet<_> = selected
            .iter()
            .filter(|w| !related_paths[..original_demand].contains(&w.path))
            .map(|w| w.path.as_str())
            .collect();
        related_paths.retain(|path| unique.insert(path.clone()));
        let mut comparison_only = self.services.handoff_reserve
            && revisit_reads
            && related_paths.is_empty()
            && prior_review_paths.is_empty()
            && (entering || !retrying.is_empty());
        turn.execution.task_notes.clear_checks();
        if entering && revisit_reads {
            for fact in &mut turn.execution.checked_files {
                if turn.execution.carried_reads.iter().any(|read| {
                    read.window.path == fact.path
                        && read.window.revision.as_deref() == Some(fact.digest.as_str())
                }) {
                    fact.freshness = ResourceFreshness::NeedsRevalidation;
                }
            }
        }
        let has_oracle = self.services.resource_version_oracle().is_some();
        let mut candidates = if has_oracle && comparison_only {
            // Match the cited window itself, never another range or version
            // retained for the same path.
            let indices = handoff_sources(&turn.execution, directive);
            related_paths.extend(
                indices
                    .iter()
                    .map(|&i| turn.execution.carried_reads[i].window.path.clone()),
            );
            indices
        } else if has_oracle && revisit_reads {
            carried_read_candidates(&turn.execution, &related_paths)
        } else {
            Vec::new()
        };
        if !selected.is_empty() {
            candidates.retain(|&i| {
                let w = &turn.execution.carried_reads[i].window;
                !exclusive.contains(w.path.as_str()) || selected.contains(w)
            });
        }
        if !entering {
            candidates.retain(|&index| {
                let read = &turn.execution.carried_reads[index];
                let window = &read.window;
                turn.execution.checked_files.iter().any(|fact| {
                    fact.path == window.path
                        && Some(fact.digest.as_str()) == window.revision.as_deref()
                        && (fact.freshness == ResourceFreshness::NeedsRevalidation
                            || fact.freshness == ResourceFreshness::Fresh
                                && retrying.contains(&read.artifact_ref))
                }) && !turn.protocol_bodies.has_carried_window(window)
            });
        }
        // Keep separate only the windows this selection introduced.
        for &i in &candidates {
            let window = &turn.execution.carried_reads[i].window;
            if exclusive.contains(window.path.as_str()) && !turn.investigation_only.contains(window)
            {
                turn.investigation_only.push(window.clone());
            }
        }
        // A changed source naming an old document can bring back one
        // small, already sealed window. Recheck
        // that exact version even if it matched at turn entry.
        let follow_link = linked.filter(|_| has_oracle && candidates.is_empty());
        if let Some(index) = follow_link {
            candidates.push(index);
            related_paths.push(turn.execution.carried_reads[index].window.path.clone());
            comparison_only = true;
        }
        // A range preference only schedules version checks. It must not
        // introduce an artifact candidate or an additional read authority.
        if has_oracle && self.services.range_views() {
            super::read_view::recheck_ranges(turn, &mut related_paths);
        }
        if has_oracle && self.services.hold_reads {
            super::read_view::ReadCheck::recheck_held(turn, &mut related_paths);
        }
        if has_oracle
            && let Some(reads) = super::read_view::ReadCheck::collect(
                turn,
                self.services.batch_gaps,
                self.services.answer_review,
            )
            .or_else(|| {
                self.services
                    .read_balance()
                    .then(|| super::read_view::ReadCheck::refill(turn))
                    .flatten()
            })
        {
            reads.recheck(turn, &mut related_paths);
        }
        let check_resources = has_oracle
            && (turn.execution.has_pending_file_revalidation()
                || turn
                    .execution
                    .task_notes
                    .has_resources_for_query(&turn.turn_frame.user_message)
                || !candidates.is_empty()
                || !prior_review_paths.is_empty());
        let scopes = turn.execution.recipe_source_scopes(entering);
        let observe =
            entering && self.services.workspace_watch.is_some() && self.state.task_id.is_some();
        if !check_resources && scopes.is_empty() && !observe {
            turn.protocol_bodies.carried_read_retries.clear();
            self.continue_model_operation_after_revalidation(op_tx, has_external_context)
                .await;
            return;
        }
        debug_assert!(turn.op.is_none() && self.state.revalidation.is_none());
        let mut execution = turn.execution.clone();
        let retrying = &turn.protocol_bodies.carried_read_retries;
        let observation = observe.then(|| {
            (
                execution.workspace_baseline.clone(),
                turn.model_round,
                turn.turn_frame.user_message.clone(),
            )
        });
        for &index in &candidates {
            let read = &execution.carried_reads[index];
            // A file can change between the initial failed body open and
            // the follow-up. Confirm the exact revision again before use.
            if (retrying.contains(&read.artifact_ref) || follow_link == Some(index))
                && let Some(fact) = execution.checked_files.iter_mut().find(|fact| {
                    fact.path == read.window.path
                        && Some(fact.digest.as_str()) == read.window.revision.as_deref()
                })
            {
                fact.freshness = ResourceFreshness::NeedsRevalidation;
            }
        }
        let retrying = retrying.clone();
        let query = turn.turn_frame.user_message.clone();
        // Only previously observed identities, under the same eight-hash
        // round cap. A check proposal cannot create a resource fact or PASS.
        let mut priority = related_paths
            .iter()
            .filter_map(|path| {
                execution
                    .checked_files
                    .iter()
                    .find(|fact| fact.path == *path)
                    .and_then(|fact| agent_contracts::file_body_identity(&fact.path, &fact.digest))
            })
            .collect::<Vec<_>>();
        for identity in crate::prompt::checkpoint_spilled_body_identities(&turn.turn_frame) {
            if !priority.contains(&identity) {
                priority.push(identity);
            }
        }
        if self.services.handoff_reserve && entering {
            // The read cache may have rolled past the handoff document.
            // Check the latest written identities once, behind explicit
            // demand and without opening their bodies or adding lookups.
            for key in execution.task_written_versions.iter().take(3) {
                if let Some(identity) = key
                    .revision
                    .as_deref()
                    .and_then(|revision| agent_contracts::file_body_identity(&key.path, revision))
                    && !priority.contains(&identity)
                {
                    priority.push(identity);
                }
            }
            // A retelling can survive after its original complete read left
            // the body cache. Rank existing facts only; links grant no read.
            if self.services.independent_handoff {
                for root in execution
                    .document_origins
                    .iter()
                    .flat_map(|row| &row.sources)
                {
                    if let Some(fact) = execution.fact_for(&root.path)
                        && let Some(id) =
                            agent_contracts::file_body_identity(&fact.path, &fact.digest)
                        && !priority.contains(&id)
                    {
                        priority.push(id);
                    }
                    if priority.len() >= agent_contracts::MAX_VISIBLE_BODY_HINTS {
                        break;
                    }
                }
            }
        }
        priority.truncate(agent_contracts::MAX_VISIBLE_BODY_HINTS);
        let turn_id = turn.turn_id;
        let operation_id = OperationId::new();
        let generation = self.state.generation;
        let run_id = self.core.run_id();
        let task_id = self.state.task_id;
        let scope_id = self.state.scope_id;
        let cancel = CancellationToken::new();
        turn.op = Some(InFlightOp {
            operation_id,
            turn_id,
            generation,
            kind: OpKind::Revalidate,
            scope_id: None,
            tool_identity: None,
            cancel: cancel.clone(),
            abort: None,
        });
        let result = Arc::new(tokio::sync::Mutex::new(None));
        let task_result = result.clone();
        let services = self.services.clone();
        let op_tx = op_tx.clone();
        let task = tokio::spawn(async move {
            let deadline = Instant::now() + REVALIDATION_TIMEOUT;
            let resources = async {
                if let Some(oracle) = services
                    .resource_version_oracle()
                    .filter(|_| check_resources)
                {
                    let read_demand = services
                        .artifact_workspace()
                        .filter(|_| !candidates.is_empty())
                        .map(|workspace| CarriedReadDemand {
                            workspace,
                            candidates,
                            retrying,
                            comparison_only,
                        });
                    revalidate_round(
                        execution,
                        oracle,
                        &query,
                        &priority,
                        &prior_review_paths,
                        deadline,
                        read_demand,
                    )
                    .await
                } else {
                    Ok(RevalidatedResources {
                        execution,
                        bodies: Vec::new(),
                        body_retries: Vec::new(),
                        file_queries_timed_out: false,
                        prior_review_revisions: BTreeMap::new(),
                    })
                }
            };
            let sources = scan_recipe_sources(
                services.verification_source_root(),
                scopes,
                deadline,
                RecipeScanWait::ReturnPending,
            );
            let watch = async {
                if let (Some((prior, round, directive)), Some(owner)) = (observation, task_id) {
                    let paired_reply = pairable_committed_reply
                        && services.committed_reply_history
                        && services.pair_workspace_reply
                        && services.workspace_watch.is_some()
                        && services.hypothesis_context
                        && services.prior_reply_mode
                            == Some(agent_contracts::PriorReplyMode::OnDemand);
                    Some(Box::new(
                        crate::workspace_changes::observe_with_pair(
                            &services,
                            owner,
                            round,
                            prior.as_deref(),
                            &directive,
                            paired_reply,
                            &cancel,
                        )
                        .await,
                    ))
                } else {
                    None
                }
            };
            let (resources, recipe_sources, workspace_observation) =
                tokio::join!(resources, sources, watch);
            *task_result.lock().await = Some(RevalidatedRound {
                workspace_observation,
                resources,
                recipe_sources,
            });
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {}
                _ = op_tx.send(OperationCompletion {
                    operation: OperationResult {run_id,turn_id,task_id,scope_id,operation_id,generation,outcome:OperationOutcome::Completed},
                    kind: OpKind::Revalidate, model_role: None, malformed_model_tool_call: false,
                    effect:None, lease:None, effect_id:None,
                    argument_digest:None, attribution:None, verification_call:None,
                    tool_identity:None, value_completion_pending:false, recovery_required:None,
                    directive:None, disposition:ToolResultDisposition::TransientNoPersist,
                    context_ack:None, maintenance:None, materialization:None, gc:None,
                    task_note_write:None,
                }) => {}
            }
        });
        turn.op.as_mut().unwrap().abort = Some(task.abort_handle());
        self.state.revalidation = Some(PendingRevalidation {
            has_external_context,
            task,
            result,
        });
    }

    /// Called only after the common operation ID / turn / generation fence.
    pub(super) async fn continue_after_resource_revalidation(
        &mut self,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) {
        let Some(pending) = self.state.revalidation.take() else {
            return;
        };
        let RevalidatedRound {
            workspace_observation,
            resources,
            recipe_sources,
        } = pending
            .result
            .lock()
            .await
            .take()
            .expect("revalidation completion carries result");
        match resources {
            Ok(RevalidatedResources {
                execution,
                bodies,
                body_retries,
                file_queries_timed_out,
                prior_review_revisions,
            }) => {
                if file_queries_timed_out
                    && let Err(error) = self
                        .core
                        .emit_warning(
                            "resource revalidation exceeded its deadline; unfinished file lookups still pending"
                                .into(),
                        )
                        .await
                {
                    self.fail_round_preparation("resource_revalidation_audit", error)
                        .await;
                    return;
                }
                if let Some(turn) = self.state.turn.as_mut() {
                    turn.execution = execution;
                    turn.protocol_bodies.carried_read_retries = body_retries;
                    turn.evidence_review
                        .set_prior_source_revisions(prior_review_revisions);
                    for (window, body) in bodies.into_iter().rev() {
                        turn.protocol_bodies.record_carried(window, &body);
                    }
                }
            }
            Err(error) => {
                // A failed read is neither Fresh nor Missing. Keeping the
                // prior state also keeps verification and completion gated.
                if let Err(error) = self.core.emit_warning(error.to_string()).await {
                    self.fail_round_preparation("resource_revalidation_audit", error)
                        .await;
                    return;
                }
            }
        }
        if let Some(turn) = self.state.turn.as_mut() {
            if workspace_observation.is_some() {
                turn.workspace_observation = workspace_observation;
            }
            for (scope, current) in recipe_sources {
                turn.execution.revalidate_recipe_sources(scope, current);
            }
        }
        self.continue_model_operation_after_revalidation(op_tx, pending.has_external_context)
            .await;
    }

    pub(super) async fn cancel_pending_revalidation(&mut self) -> AgentResult<()> {
        let Some(mut pending) = self.state.revalidation.take() else {
            return Ok(());
        };
        let stopped =
            match tokio::time::timeout(REVALIDATION_CLEANUP_TIMEOUT, &mut pending.task).await {
                Ok(Ok(())) => true,
                Ok(Err(error)) => error.is_cancelled(),
                Err(_) => false,
            };
        if !stopped {
            let reason = "resource revalidation cleanup was not confirmed";
            self.state.recovery_required = true;
            self.state.turn = None;
            let audit = self
                .core
                .emit_events_durable(vec![
                    RuntimeEvent::TurnCommitFailed {
                        phase: "resource_revalidation_cancel_cleanup".into(),
                        message: reason.into(),
                    },
                    RuntimeEvent::RecoveryRequired,
                ])
                .await;
            return Err(AgentError::RecoveryRequired(match audit {
                Ok(()) => reason.into(),
                Err(error) => format!("{reason}; recovery audit barrier failed: {error}"),
            }));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
