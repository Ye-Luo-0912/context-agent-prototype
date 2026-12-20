//! Mutation footprint application and BeforeModel revalidation.
//!
//! Authority (`may_mutate_workspace`) and knowledge freshness
//! ([`MutationFootprint`]) are not the same question. An unknown process
//! write bumps `workspace_revision` (old PASS is omitted) but keeps
//! `path@revision` facts and marks them `NeedsRevalidation`.

use std::collections::{HashMap, HashSet};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use agent_contracts::{
    AgentError, AgentResult, FrontierDelta, MutationFootprint, ResourceFreshness,
    ResourceVersionOracle, ToolOutput,
};
use futures_util::StreamExt as _;
use tokio::time::Instant;

use super::state::{
    ExecutionState, FrontierProgress, MAX_REVALIDATE_PER_ROUND, ObservationEvidence,
    ResourceObservation, RuntimeExecutionAttribution, VerificationCause, VerificationCoverage,
    bound_item, is_command_tool, operation_identity, path_mentioned_in_query, same_operation,
};
use super::{ResourceFact, ResourceFactKind, ResourceProvenance};

pub(crate) type ResourceRevisionChecks = HashMap<String, AgentResult<Option<String>>>;

pub(crate) async fn check_resource_revisions(
    oracle: &dyn ResourceVersionOracle,
    paths: Vec<String>,
) -> ResourceRevisionChecks {
    revision_checks(oracle, paths, None)
        .map(|(path, result, _)| (path, result))
        .collect()
        .await
}

pub(crate) async fn check_resource_revisions_until(
    oracle: &dyn ResourceVersionOracle,
    paths: Vec<String>,
    deadline: Instant,
) -> ResourceRevisionChecks {
    let mut checks = std::pin::pin!(revision_checks(oracle, paths, Some(deadline)));
    let mut completed = HashMap::new();
    while let Ok(Some((path, result, _))) = tokio::time::timeout_at(deadline, checks.next()).await {
        completed.insert(path, result);
    }
    completed
}

pub(crate) fn revision_checks(
    oracle: &dyn ResourceVersionOracle,
    paths: Vec<String>,
    deadline: Option<Instant>,
) -> impl futures_util::Stream<Item = (String, AgentResult<Option<String>>, bool)> + '_ {
    const CONCURRENT_CHECKS: usize = 4;
    let mut seen = HashSet::new();
    let paths: Vec<_> = paths
        .into_iter()
        .filter(|path| seen.insert(path.clone()))
        .collect();
    let waves = paths.len().div_ceil(CONCURRENT_CHECKS);
    // Give queued paths a turn even if every initial lookup stalls. With a
    // single wave the caller's deadline is sufficient. The spare slice lets
    // the last wave settle before that deadline rather than racing it.
    let shared = deadline.filter(|_| waves > 1).map(|deadline| {
        let slice = deadline.saturating_duration_since(Instant::now()) / (waves as u32 + 1);
        (slice, Arc::new(AtomicUsize::new(paths.len())))
    });
    let checks = paths.into_iter().map(move |path| {
        let shared = shared.clone();
        async move {
            let (result, timed_out) = if let Some((slice, not_started)) = shared {
                not_started.fetch_sub(1, Ordering::Relaxed);
                let mut revision = std::pin::pin!(oracle.revision(&path));
                match tokio::time::timeout(slice, revision.as_mut()).await {
                    Ok(result) => (result, false),
                    // Waiting paths may already have started after a fast
                    // lookup finished. Keep the remaining round budget in
                    // that case instead of cancelling a useful slow lookup.
                    Err(_) if not_started.load(Ordering::Relaxed) == 0 => (revision.await, false),
                    Err(_) => (
                        Err(AgentError::Io("file version lookup timed out".into())),
                        true,
                    ),
                }
            } else {
                (oracle.revision(&path).await, false)
            };
            (path, result, timed_out)
        }
    });
    futures_util::stream::iter(checks).buffer_unordered(CONCURRENT_CHECKS)
}

/// The host oracle certifies file bytes. A listing digest names a directory
/// snapshot and cannot be revalidated by opening that path as a regular file.
fn pending_file_revalidation(fact: &ResourceFact) -> bool {
    fact.freshness == ResourceFreshness::NeedsRevalidation
        && fact.kind != ResourceFactKind::DirectoryListing
}

impl ExecutionState {
    /// Account a no-dispatch exact PASS reuse without duplicating the
    /// underlying verification fact. The prior fact remains the sole result
    /// authority; this action is redundant evidence at the current frontier.
    pub fn observe_reused_verification(
        &mut self,
        output: &ToolOutput,
        anchor_revision: u64,
        turn: u64,
    ) -> super::state::FrontierObservation {
        self.anchor_revision = anchor_revision;
        self.last_turn = turn;
        let identity = operation_identity(output, "", None);
        let delta = FrontierDelta::RedundantEvidence;
        self.update_convergence(
            &identity,
            None,
            delta,
            ObservationEvidence::None,
            FrontierProgress::None,
        );
        self.refresh_validity();
        super::state::FrontierObservation {
            delta,
            actions_since_frontier_advance: self.convergence.actions_since_frontier_advance,
            actions_since_delivery_advance: self.convergence.actions_since_delivery_advance,
            evidence_revision: self.convergence.evidence_revision,
            invalidated: 0,
            obligation_events: Vec::new(),
            negative_fact_events: Vec::new(),
            verification_pass_events: Vec::new(),
        }
    }

    /// 无 Runtime 参数摘要时的便捷入口（测试/旧路径）：证据身份退化为
    /// 参数摘要。生产主路径走 [`Self::observe_tool_with_digest`]。
    pub fn observe_tool(
        &mut self,
        output: &ToolOutput,
        anchor_revision: u64,
        turn: u64,
    ) -> super::state::FrontierObservation {
        self.observe_tool_with_digest(output, anchor_revision, turn, "")
    }

    /// 证据的 argument_digest 用 Runtime 在
    /// OperationCompletion 计算的真值，消除同 argv 不同 cwd/env、
    /// 同 path 不同 limit/cursor 的身份碰撞。
    pub fn observe_tool_with_digest(
        &mut self,
        output: &ToolOutput,
        anchor_revision: u64,
        turn: u64,
        argument_digest: &str,
    ) -> super::state::FrontierObservation {
        self.observe_tool_inner(
            output,
            anchor_revision,
            turn,
            argument_digest,
            None,
            output.is_verification(),
        )
    }

    /// Observation without pre-dispatch attribution: verification authority
    /// comes from facts captured on the dispatcher lane. Frames without a
    /// stamped claim fall back to the legacy metadata read, which yields
    /// identical values for every producer class today.
    pub fn observe_tool_facts(
        &mut self,
        output: &ToolOutput,
        anchor_revision: u64,
        turn: u64,
        argument_digest: &str,
        facts: &agent_contracts::ToolExecutionFacts,
    ) -> super::state::FrontierObservation {
        let is_verification = facts
            .is_verification()
            .unwrap_or_else(|| output.is_verification());
        self.observe_tool_inner(
            output,
            anchor_revision,
            turn,
            argument_digest,
            None,
            is_verification,
        )
    }

    /// Production observation path. Verification authority comes only from
    /// trusted pre-dispatch attribution; producer metadata cannot
    /// retroactively turn shell/process or a dynamic capability into a
    /// reusable verifier.
    pub fn observe_tool_attributed(
        &mut self,
        output: &ToolOutput,
        anchor_revision: u64,
        turn: u64,
        argument_digest: &str,
        attribution: &RuntimeExecutionAttribution,
    ) -> super::state::FrontierObservation {
        let is_verification = attribution.reusable_verification();
        self.observe_tool_inner(
            output,
            anchor_revision,
            turn,
            argument_digest,
            Some(attribution),
            is_verification,
        )
    }

    fn observe_tool_inner(
        &mut self,
        output: &ToolOutput,
        anchor_revision: u64,
        turn: u64,
        argument_digest: &str,
        attribution: Option<&RuntimeExecutionAttribution>,
        is_verification: bool,
    ) -> super::state::FrontierObservation {
        self.anchor_revision = anchor_revision;
        self.last_turn = turn;
        // progress probe: capture the before-state so one
        // deterministic classification can answer "did this round move
        // the world or our knowledge of it?"
        if output.ok
            && output.tool_name == "search.grep"
            && let Some(facts) = output.native_execution_facts()
            && let Some(observation) = facts.search_observation()
            && (!observation.files.is_empty() || !observation.directories.is_empty())
        {
            let body_digest =
                agent_contracts::ContentDigest::sha256_bytes(output.model_content.as_bytes());
            let history = &mut self.retained_searches;
            history.retain(|row| row.observation.query != observation.query);
            history.insert(
                0,
                super::state::RetainedSearch {
                    body_digest,
                    observation: observation.clone(),
                },
            );
            history.truncate(super::state::MAX_RETAINED_SEARCHES);
        }
        let before_failures = self.unresolved_failed_command_count();
        let before_verifications = self.verifications.len();
        let before_last_evidence = self
            .verifications
            .last()
            .map(|row| (row.ok, row.summary.clone()));
        let mut resource_observation = ResourceObservation::None;
        let mut negative_fact_events = Vec::new();
        let mut verification_pass_events = Vec::new();
        let native_resources = output
            .native_execution_facts()
            .map(|facts| facts.resource_touches().to_vec())
            .unwrap_or_else(|| output.resource_touches());
        // This is a workspace observation before dispatch result invalidation,
        // never a receipt for the loaded code version of an opaque child.
        let source_versions = attribution
            .and_then(|attribution| attribution.validation.as_ref())
            .map(|context| context.sources.clone())
            .unwrap_or_else(|| {
                self.checked_files
                    .iter()
                    .filter(|row| {
                        row.freshness == ResourceFreshness::Fresh && !row.digest.is_empty()
                    })
                    .rev()
                    .take(agent_contracts::MAX_VALIDATION_SOURCES)
                    .map(|row| agent_contracts::ResourceKey {
                        path: row.path.clone(),
                        revision: Some(row.digest.clone()),
                    })
                    .collect::<Vec<_>>()
            });
        self.observe_native_instance(
            output,
            attribution.and_then(|attribution| attribution.validation.as_ref()),
        );
        // The native host's explicit bound wins over the legacy name-based
        // may-mutate fallback, just as it does for validation invalidation.
        let footprint = output
            .native_execution_facts()
            .map(|facts| facts.mutation_footprint(output.ok, output.may_mutate_workspace()))
            .unwrap_or_else(|| output.mutation_footprint());
        match &footprint {
            MutationFootprint::None => {}
            MutationFootprint::Known(_) | MutationFootprint::Unknown => {
                self.workspace_revision = self.workspace_revision.saturating_add(1);
                negative_fact_events.extend(self.invalidate_negative_facts_for_world_change());
            }
        }
        self.invalidate_validation_checks(output, &footprint);
        // Unknown mutation：无法知道改了什么，旧事实先全部降级为待复核；
        // 本输出自己盖的可信章随后照常入表。必须在 upsert 之前做。
        if matches!(footprint, MutationFootprint::Unknown) {
            self.mark_facts_needs_revalidation();
        }
        let identity = operation_identity(output, argument_digest, attribution);
        // Only the host-native substrate may declare an invocation interval.
        // Producer JSON, labels and opaque exit0 cannot mint coverage or PASS.
        if let Some(facts) = output.native_execution_facts()
            && let Some(interval) = facts.observation_window_ms()
        {
            let cap = agent_contracts::MAX_VALIDATION_OUTPUT_TAIL_CHARS;
            let partial = output.model_content.chars().count() > cap;
            let head = if partial {
                output
                    .model_content
                    .chars()
                    .take(cap / 2)
                    .collect::<String>()
            } else {
                String::new()
            };
            let tail = output
                .model_content
                .chars()
                .rev()
                .take(cap - head.chars().count())
                .collect::<String>()
                .chars()
                .rev()
                .collect::<String>();
            let snapshot = (output.model_content.len()
                <= agent_contracts::MAX_TOOL_MODEL_CONTENT_CHARS * 4)
                .then(|| agent_contracts::ValidationOutputSnapshot {
                    sha256: agent_contracts::ContentDigest::sha256_bytes(
                        output.model_content.as_bytes(),
                    ),
                    bytes: output.model_content.len(),
                    head_bytes: (0, head.len()),
                    tail_bytes: (
                        output.model_content.len() - tail.len(),
                        output.model_content.len(),
                    ),
                    head_sha256: agent_contracts::ContentDigest::sha256_bytes(head.as_bytes()),
                    tail_sha256: agent_contracts::ContentDigest::sha256_bytes(tail.as_bytes()),
                });
            let source_basis = self
                .checked_files
                .iter()
                .filter(|row| row.freshness == ResourceFreshness::Fresh)
                .take(2)
                .map(|row| bound_item(&format!("{}@{}", row.path, row.digest)))
                .collect();
            self.validation_observations
                .retain(|row| row.call_id != output.call_id);
            self.validation_observations
                .push(agent_contracts::ValidationObservationView {
                    invocation: facts.invocation().cloned(),
                    declared_scope: facts.validation_scope().cloned(),
                    process: facts.process_outcome().cloned(),
                    source_versions,
                    call_id: bound_item(&output.call_id),
                    tool_name: bound_item(&output.tool_name),
                    ok: output.ok,
                    observed_world_revision: self.workspace_revision,
                    observation_window_ms: interval,
                    source_basis,
                    host_verification: is_verification,
                    launch_context: facts.launch_context().cloned(),
                    reported: facts.reported_validation().cloned(),
                    output_ref: output
                        .artifact_ref
                        .as_ref()
                        .filter(|reference| reference.chars().count() <= 200)
                        .cloned(),
                    output_tail: tail,
                    output_head: head,
                    output_snapshot: snapshot,
                    output_tail_partial: partial
                        || output.metadata["artifact_truncated"] == true
                        || output.metadata["pipes_drained"] == false
                        || facts
                            .process_outcome()
                            .is_some_and(|process| process.output_pending),
                });
            if self.validation_observations.len() > 4 {
                self.validation_observations.remove(0);
            }
        }
        // Unknown mutation 的 PASS-stale 标记以观察前的验证史为准
        // （本输出若自带验证结果，不得把自己标成待复核）。
        let had_prior_verification_evidence = self.last_evidence().is_some();
        // A successful poll API is not a successful child. Keep the API
        // receipt above intact, but drive execution debt and convergence
        // from the native process outcome. Running/undrained success cannot
        // clear failures; a known failed child remains failure even while
        // output is pending. Re-observing a terminal execution cannot replay
        // its incident after a later equivalent execution repaired it.
        let execution_result = super::state::execution_result(output);
        let repeated_terminal = self.observe_session_terminal_once(output);
        let instruction_no_dispatch = matches!(
            output.failure_class(),
            Some(
                agent_contracts::ToolFailureClass::SchemaMismatch
                    | agent_contracts::ToolFailureClass::DuplicateNoProgress
                    | agent_contracts::ToolFailureClass::ApprovalDenied
            )
        ) && output.metadata["executed"] == false
            && output.native_execution_facts().is_some_and(|facts| {
                facts.may_mutate_workspace() == Some(false)
                    && (output.failure_class()
                        != Some(agent_contracts::ToolFailureClass::ApprovalDenied)
                        || facts.approval_refusal().is_some())
            });
        // Only a native no-mutation bound can establish that this refused
        // instruction never dispatched. Producer executed=false text alone
        // cannot suppress real execution debt. The incident/stall still stays.
        let apply_execution_result =
            execution_result.is_some() && !repeated_terminal && !instruction_no_dispatch;
        let mut execution_output = output.clone();
        execution_output.ok = execution_result == Some(true);
        let output = &execution_output;
        if output.ok && apply_execution_result {
            let touches = native_resources.clone();
            // Provenance is diagnostic only: which kind of trusted
            // observation last stamped this fact.
            let provenance = if is_verification {
                ResourceProvenance::Verification
            } else if output.may_mutate_workspace() {
                ResourceProvenance::MutationResult
            } else {
                ResourceProvenance::Read
            };
            let kind = if output.tool_name == "fs.read" {
                ResourceFactKind::FileBody
            } else if output.tool_name == "fs.list" {
                ResourceFactKind::DirectoryListing
            } else {
                ResourceFactKind::Metadata
            };
            for touch in &touches {
                resource_observation.merge(self.upsert_file(
                    &touch.path,
                    touch.revision.clone().unwrap_or_default(),
                    turn,
                    provenance,
                    kind,
                ));
            }
            // Exact operation identity is sufficient only for an untyped or
            // NonDeterministic blocker. Deterministic domains are resolved
            // below by the same domain/scope/precondition predicate as the
            // obligation ledger; clearing them here would let the two views
            // disagree when a resolver epoch changed.
            self.failed_commands.retain(|row| {
                row.domain != agent_contracts::ToolFailureDomain::NonDeterministic
                    || !same_operation(row, &identity)
            });
            if is_verification {
                if let Some(event) =
                    self.push_verification(output, argument_digest, attribution, turn)
                {
                    verification_pass_events.push(event);
                }
                // Keep the verification basis (spec_revision) as tracked by
                // TaskAnchor.verification_revision; a progress-only anchor
                // CAS must not move it. Authority changes already bump the
                // basis via TaskManager commit.
                self.verification.cause = VerificationCause::None;
                self.verification.source_changed = false;
                self.verification.unknown_pending = false;
                self.verification.failed_open = false;
                if matches!(
                    self.verification.coverage,
                    VerificationCoverage::Unspecified
                ) {
                    self.verification.coverage = VerificationCoverage::Workspace;
                }
            }
        } else if apply_execution_result {
            // a refused mutation still observed the world —
            // the tool read the target to refuse it, so its trusted
            // path+revision stamp is real world truth even though the
            // write did not apply. Consuming it here clears
            // NeedsRevalidation without a model-driven re-read. A
            // failed *read* saw nothing and stays out of the fact
            // table.
            if output.may_mutate_workspace() {
                for touch in native_resources.clone() {
                    if let Some(revision) = touch
                        .revision
                        .clone()
                        .filter(|revision| !revision.is_empty())
                    {
                        resource_observation.merge(self.upsert_file(
                            &touch.path,
                            revision,
                            turn,
                            ResourceProvenance::MutationRefusal,
                            ResourceFactKind::Metadata,
                        ));
                    }
                }
            }
            if let Some(touch) = native_resources.first() {
                // A typed precondition refusal on a mutating call (no exact
                // anchor, ambiguous anchor, stale revision, path boundary)
                // proves the trusted handler applied nothing and spawned
                // nothing. It stays visible in the result and the
                // negative-fact table but is an attempt incident, not
                // completion debt: retry churn must not compound the
                // completion-gate blocker set. A failed read keeps its row
                // when the target is task-rooted (or when legacy callers do
                // not provide attribution). An attributed exploratory miss
                // remains a negative fact, but it is not unfinished task
                // work: otherwise one speculative path can permanently
                // prevent an unrelated, completed task from closing.
                let proven_no_effect = output.may_mutate_workspace()
                    && output
                        .failure_class()
                        .is_some_and(|class| class.proves_no_effect());
                let unrooted_exploratory_read = !output.may_mutate_workspace()
                    && attribution.is_some_and(|attribution| {
                        attribution.speculative_negative_target(output).is_some()
                    });
                if !proven_no_effect && !unrooted_exploratory_read {
                    self.push_failure(
                        output,
                        &identity,
                        format!("failed observation {}", touch.path),
                        turn,
                    );
                }
            } else if is_command_tool(&output.tool_name) {
                self.push_failure(output, &identity, output.summary.clone(), turn);
            }
        }
        if is_verification && !output.ok && apply_execution_result {
            let _ = self.push_verification(output, argument_digest, attribution, turn);
            self.verification.cause = VerificationCause::FailureRepair;
            self.verification.failed_open = true;
        }
        if matches!(footprint, MutationFootprint::Unknown) && had_prior_verification_evidence {
            self.verification.unknown_pending = true;
        }
        if !matches!(footprint, MutationFootprint::None) {
            self.task_notes.clear_checks();
        }
        if apply_execution_result {
            self.record_verification_source(&output.tool_name, argument_digest, attribution);
        }
        let (speculative_negative, negative_transitions) =
            self.observe_negative_fact(output, argument_digest, turn, attribution);
        negative_fact_events.extend(negative_transitions);
        // 本轮可信事实已落表后再统一裁决证据现势性——
        // edit 的新 digest 必须当场杀死绑定旧 digest 的证据行，而不是
        // 等到下一轮。失效条数随事件上报。
        let invalidated = self.invalidate_stale_evidence();
        // 义务账本：先解析（本输出可能已解除旧义务或推进 epoch），再
        // 登记新失败；账目事件随 FrontierObservation 出账（ ）。
        let mut obligation_events = Vec::new();
        if apply_execution_result {
            self.resolve_failure_blockers(output, attribution, &mut obligation_events);
            self.record_obligation(
                output,
                &identity,
                speculative_negative,
                &mut obligation_events,
            );
        }
        self.cap(&mut obligation_events);
        self.update_repair_focus(
            &identity,
            &output.call_id,
            apply_execution_result && !output.ok,
        );
        self.refresh_validity();
        // Deterministic frontier classification: a verification
        // result is always typed evidence; otherwise footprint decides —
        // Known is provable world change, Unknown is only invalidation,
        // and read-only rounds split into evidence gain vs redundant
        // repeat vs obligation resolution vs nothing.
        let facts_gained = resource_observation == ResourceObservation::Advanced;
        let facts_reconfirmed = resource_observation == ResourceObservation::Reconfirmed;
        let evidence_gained = self.verifications.len() > before_verifications
            && self
                .verifications
                .last()
                .map(|row| (row.ok, row.summary.clone()))
                != before_last_evidence;
        let failure_resolved = self.unresolved_failed_command_count() < before_failures;
        let obs_evidence = if output.ok && !is_verification && !output.may_mutate_workspace() {
            // 证据身份用 Runtime 的真 ArgumentDigest，
            // 不在 ToolOutput 上反推；缺省时退化为参数摘要。
            self.record_observation_evidence(output, turn, argument_digest)
        } else {
            ObservationEvidence::None
        };
        let rooted_observation = output.ok
            && attribution.is_some_and(|attribution| !attribution.rooted_targets.is_empty());
        let read_only_evidence_gained =
            facts_gained || evidence_gained || obs_evidence == ObservationEvidence::Advanced;
        // A targeted directive must not appear to converge forever by
        // discovering unrelated, globally novel evidence. Keep every fact in
        // the bounded evidence tables, but advance the task frontier only for
        // rooted evidence once an exact current target is known. Directives
        // without a known target retain broad exploration semantics.
        let evidence_advances_task = read_only_evidence_gained
            && (!self.directive_has_rooted_evidence || rooted_observation);
        if rooted_observation {
            self.directive_has_rooted_evidence = true;
        }
        let delta = if is_verification && output.ok {
            if evidence_gained {
                FrontierDelta::EvidenceAdvanced
            } else {
                FrontierDelta::RedundantEvidence
            }
        } else {
            match &footprint {
                MutationFootprint::Known(_) => FrontierDelta::ObservedWorldChange,
                MutationFootprint::Unknown => {
                    // 每个未知足迹轮都推进世界时钟，"同版本重复"对
                    // 命令运行不成立；失效本身不是进展。
                    FrontierDelta::WorldInvalidatedUnknown
                }
                MutationFootprint::None => {
                    if evidence_advances_task {
                        FrontierDelta::EvidenceAdvanced
                    } else if failure_resolved {
                        FrontierDelta::ObligationResolved
                    } else if read_only_evidence_gained {
                        FrontierDelta::ExploratoryEvidence
                    } else if facts_reconfirmed
                        || matches!(obs_evidence, ObservationEvidence::Reconfirmed)
                    {
                        FrontierDelta::EvidenceReconfirmed
                    } else if matches!(obs_evidence, ObservationEvidence::Repeated) {
                        FrontierDelta::RedundantEvidence
                    } else {
                        FrontierDelta::NoProgress
                    }
                }
            }
        };
        // 推进类别：知识更新与交付推进分开记账。只读证据（包括被外部
        // 控制器反复改写的外部反馈文件）只推进知识前沿；产物变更、通过的
        // 验证与义务解除才算交付推进（审查 5.2/§7）。
        let progress = match delta {
            FrontierDelta::ObservedWorldChange | FrontierDelta::ObligationResolved => {
                FrontierProgress::Delivery
            }
            FrontierDelta::EvidenceAdvanced if is_verification => FrontierProgress::Delivery,
            FrontierDelta::EvidenceAdvanced | FrontierDelta::EvidenceReconfirmed => {
                FrontierProgress::Knowledge
            }
            FrontierDelta::WorldInvalidatedUnknown
            | FrontierDelta::ExploratoryEvidence
            | FrontierDelta::RedundantEvidence
            | FrontierDelta::NoProgress => FrontierProgress::None,
        };
        // BR3: the observation classification rides into convergence
        // accounting so an untracked window (local coverage summary full)
        // can never be counted as repeated behavior.
        self.update_convergence(
            &identity,
            output.failure_class(),
            delta,
            obs_evidence,
            progress,
        );
        let touches = native_resources;
        if output.ok && matches!(footprint, MutationFootprint::Known(_)) {
            // Reads/currentness repairs cannot assert the intended edit
            // landed. Only a successful mutation on the exact target retires
            // this advisory incident; it never changes completion debt.
            self.decision_state.unapplied_edits.retain(|row| {
                !row.targets
                    .iter()
                    .any(|path| touches.iter().any(|touch| &touch.path == path))
            });
        }
        let result = agent_contracts::DecisionResultView {
            call_id: bound_item(&output.call_id),
            tool: bound_item(&output.tool_name),
            ok: output.ok,
            failure: output.failure_class(),
            targets: touches
                .iter()
                .take(2)
                .map(|touch| bound_item(&touch.path))
                .collect(),
            observed_round: turn,
            observed_world: self.workspace_revision,
            evidence_ref: output
                .artifact_ref
                .as_deref()
                .filter(|value| {
                    value.chars().count() <= agent_contracts::MAX_TASK_ANCHOR_ITEM_CHARS
                })
                .map(str::to_owned),
        };
        if !output.ok
            && matches!(
                output.tool_name.as_str(),
                "edit.patch" | "edit.replace" | "fs.write"
            )
            && output
                .failure_class()
                .is_some_and(|class| class.proves_no_effect())
            && !result.targets.is_empty()
        {
            self.decision_state
                .unapplied_edits
                .retain(|row| row.targets != result.targets);
            self.decision_state.unapplied_edits.push(result.clone());
            if self.decision_state.unapplied_edits.len() > 4 {
                self.decision_state.unapplied_edits.remove(0);
            }
        }
        self.decision_state.last_result = Some(result);
        self.decision_state.observation_round = turn;
        super::state::FrontierObservation {
            delta,
            actions_since_frontier_advance: self.convergence.actions_since_frontier_advance,
            actions_since_delivery_advance: self.convergence.actions_since_delivery_advance,
            evidence_revision: self.convergence.evidence_revision,
            invalidated,
            obligation_events,
            negative_fact_events,
            verification_pass_events,
        }
    }

    /// Runtime hash check at BeforeModel. Cap N=8; no file body enters the
    /// prompt. Same digest stays Fresh; a real change updates the fact and
    /// marks verification stale; a missing path is recorded as Missing.
    ///
    /// After an Unknown mutation, [`VerificationCoverage::Resources`] may
    /// return to Current when every covered path revalidates
    /// identity-unchanged. [`VerificationCoverage::Workspace`] and
    /// [`VerificationCoverage::Unspecified`] cannot: untracked files may
    /// have changed, so a new Verify is required.
    pub async fn revalidate(&mut self, oracle: &dyn ResourceVersionOracle, query: &str) {
        self.revalidate_with_priority(oracle, query, &[]).await;
    }

    /// Whether the next round has a fact the file-byte oracle can certify.
    /// Directory snapshots stay pending until a fresh listing; they neither
    /// occupy the hash quota nor spawn an otherwise empty Actor operation.
    pub(crate) fn has_pending_file_revalidation(&self) -> bool {
        self.checked_files.iter().any(pending_file_revalidation)
    }

    /// Same bounded hash-only revalidation, with exact body identities that
    /// the protocol checkpoint is about to spill ranked first. Verification
    /// coverage and current directive mentions follow; the cap remains 8.
    pub async fn revalidate_with_priority(
        &mut self,
        oracle: &dyn ResourceVersionOracle,
        query: &str,
        priority_body_identities: &[String],
    ) {
        self.revalidate_file_facts(oracle, query, priority_body_identities)
            .await;
    }

    /// Return the attempted lookups so advisory task notes can reuse them
    /// within this round. Only the original file-fact candidates below can
    /// update the execution ledger.
    pub(crate) async fn revalidate_file_facts(
        &mut self,
        oracle: &dyn ResourceVersionOracle,
        query: &str,
        priority_body_identities: &[String],
    ) -> ResourceRevisionChecks {
        let (pending, paths) = self.plan_file_revalidation(query, priority_body_identities);
        let checks = check_resource_revisions(oracle, paths).await;
        self.apply_file_revalidation(pending, &checks);
        checks
    }

    pub(crate) fn plan_file_revalidation(
        &self,
        query: &str,
        priority_body_identities: &[String],
    ) -> (Vec<usize>, Vec<String>) {
        let mut pending: Vec<usize> = self
            .checked_files
            .iter()
            .enumerate()
            .filter(|(_, fact)| pending_file_revalidation(fact))
            .map(|(index, _)| index)
            .collect();
        pending.sort_by_key(|&index| {
            let fact = &self.checked_files[index];
            let body_rank = agent_contracts::file_body_identity(&fact.path, &fact.digest)
                .and_then(|identity| {
                    priority_body_identities
                        .iter()
                        .take(agent_contracts::MAX_VISIBLE_BODY_HINTS)
                        .position(|candidate| candidate == &identity)
                })
                .unwrap_or(usize::MAX);
            let verification_covered = matches!(
                &self.verification.coverage,
                VerificationCoverage::Resources(paths)
                    if paths.iter().any(|path| path == &fact.path)
            );
            (
                body_rank,
                std::cmp::Reverse(verification_covered),
                std::cmp::Reverse(path_mentioned_in_query(query, &fact.path)),
                std::cmp::Reverse(fact.turn),
                index,
            )
        });
        if pending.len() > MAX_REVALIDATE_PER_ROUND
            && let Some(previous) = self.file_revalidation_cursor.as_deref()
            && let Some(index) = pending
                .iter()
                .position(|&index| self.checked_files[index].path == previous)
        {
            let next = (index + 1) % pending.len();
            pending.rotate_left(next);
        }
        pending.truncate(MAX_REVALIDATE_PER_ROUND);
        let paths = pending
            .iter()
            .map(|&index| self.checked_files[index].path.clone())
            .collect();
        (pending, paths)
    }

    pub(crate) fn apply_file_revalidation(
        &mut self,
        pending: Vec<usize>,
        checks: &ResourceRevisionChecks,
    ) {
        // Move past dispatched items, including timeouts. If an item was
        // never polled, leave it eligible to lead the following batch.
        self.file_revalidation_cursor = None;
        if self
            .checked_files
            .iter()
            .filter(|fact| pending_file_revalidation(fact))
            .count()
            > MAX_REVALIDATE_PER_ROUND
        {
            self.file_revalidation_cursor = pending
                .iter()
                .rev()
                .map(|&index| &self.checked_files[index].path)
                .find(|path| checks.contains_key(*path))
                .cloned();
        }
        // Apply completed lookups in the selected order. A lookup
        // missing from the batch, or returning an error, stays pending.
        for index in pending {
            let fact = &self.checked_files[index];
            match checks.get(&fact.path) {
                Some(Ok(Some(revision))) => {
                    if !fact.digest.is_empty() && *revision != fact.digest {
                        let path = fact.path.clone();
                        self.mark_source_changed(&path);
                        self.verification.unknown_pending = false;
                    }
                    self.checked_files[index].digest = bound_item(revision);
                    self.checked_files[index].freshness = ResourceFreshness::Fresh;
                    self.checked_files[index].provenance = ResourceProvenance::Read;
                }
                Some(Ok(None)) => {
                    if !fact.digest.is_empty() {
                        let path = fact.path.clone();
                        self.mark_source_changed(&path);
                    }
                    self.checked_files[index].freshness = ResourceFreshness::Missing;
                }
                _ => {}
            }
        }
        if self.verification.unknown_pending
            && !self.verification.source_changed
            && let VerificationCoverage::Resources(paths) = &self.verification.coverage
            && !paths.is_empty()
            && self.covered_resources_identity_confirmed(paths)
        {
            self.verification.unknown_pending = false;
        }
        self.refresh_validity();
    }
}

#[cfg(test)]
mod revalidation_eligibility_tests {
    use super::*;

    #[tokio::test]
    async fn exact_reads_overlap_and_apply_to_their_own_paths() {
        struct Oracle(tokio::sync::Barrier);
        #[async_trait::async_trait]
        impl ResourceVersionOracle for Oracle {
            async fn revision(&self, path: &str) -> agent_contracts::AgentResult<Option<String>> {
                self.0.wait().await;
                Ok(Some(format!("digest-{path}")))
            }
        }
        let mut state = ExecutionState {
            checked_files: (0..4)
                .map(|index| ResourceFact {
                    path: format!("path-{index}.rs"),
                    digest: "old".into(),
                    freshness: ResourceFreshness::NeedsRevalidation,
                    turn: index,
                    provenance: ResourceProvenance::Read,
                    kind: ResourceFactKind::FileBody,
                })
                .collect(),
            ..Default::default()
        };
        let oracle = Oracle(tokio::sync::Barrier::new(4));
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            state.revalidate_with_priority(&oracle, "path-2.rs", &[]),
        )
        .await
        .unwrap();
        for fact in &state.checked_files {
            assert_eq!(fact.freshness, ResourceFreshness::Fresh);
            assert_eq!(fact.digest, format!("digest-{}", fact.path));
        }
    }

    #[test]
    fn blocked_batches_rotate_past_their_last_attempt_across_checkpoint() {
        let mut state = ExecutionState {
            checked_files: (0..MAX_REVALIDATE_PER_ROUND * 2 + 2)
                .map(|index| ResourceFact {
                    path: format!("file-{index}.txt"),
                    digest: "same".into(),
                    freshness: ResourceFreshness::NeedsRevalidation,
                    turn: 1,
                    provenance: ResourceProvenance::Read,
                    kind: ResourceFactKind::FileBody,
                })
                .collect(),
            ..Default::default()
        };
        for start in [0, MAX_REVALIDATE_PER_ROUND] {
            let (pending, paths) = state.plan_file_revalidation("inspect files", &[]);
            assert_eq!(
                pending,
                (start..start + MAX_REVALIDATE_PER_ROUND).collect::<Vec<_>>()
            );
            let results = paths
                .into_iter()
                .map(|path| (path, Err(AgentError::Io("lookup timed out".into()))))
                .collect();
            state.apply_file_revalidation(pending, &results);
            state = serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
        }
        let (pending, paths) = state.plan_file_revalidation("inspect files", &[]);
        assert_eq!(
            pending[..2],
            [
                MAX_REVALIDATE_PER_ROUND * 2,
                MAX_REVALIDATE_PER_ROUND * 2 + 1
            ]
        );
        state.apply_file_revalidation(
            pending,
            &HashMap::from([(paths[0].clone(), Ok(Some("same".into())))]),
        );
        assert_eq!(
            state.fact_for(&paths[0]).unwrap().freshness,
            ResourceFreshness::Fresh
        );
        assert!(
            state
                .checked_files
                .iter()
                .take(MAX_REVALIDATE_PER_ROUND)
                .all(|fact| fact.freshness == ResourceFreshness::NeedsRevalidation)
        );
    }

    #[test]
    fn directory_only_pending_facts_do_not_require_an_actor_revalidation_operation() {
        let state = ExecutionState {
            checked_files: vec![ResourceFact {
                path: "src".into(),
                digest: "listing-digest".into(),
                freshness: ResourceFreshness::NeedsRevalidation,
                turn: 1,
                provenance: ResourceProvenance::Read,
                kind: ResourceFactKind::DirectoryListing,
            }],
            ..Default::default()
        };
        assert!(!state.has_pending_file_revalidation());
        assert_eq!(
            state.fact_for("src").unwrap().freshness,
            ResourceFreshness::NeedsRevalidation
        );
    }

    #[test]
    fn file_and_metadata_pending_facts_keep_the_existing_actor_gate() {
        for kind in [ResourceFactKind::FileBody, ResourceFactKind::Metadata] {
            for (freshness, expected) in [
                (ResourceFreshness::Fresh, false),
                (ResourceFreshness::Missing, false),
                (ResourceFreshness::NeedsRevalidation, true),
            ] {
                let state = ExecutionState {
                    checked_files: vec![ResourceFact {
                        path: "source.txt".into(),
                        digest: "file-digest".into(),
                        freshness,
                        turn: 1,
                        provenance: ResourceProvenance::Read,
                        kind,
                    }],
                    ..Default::default()
                };
                assert_eq!(state.has_pending_file_revalidation(), expected);
            }
        }
    }
}
