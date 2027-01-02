use super::*;

fn latest_matching_tool_call<'a>(
    frame: &'a TurnFrame,
    output: &ToolOutput,
) -> Option<&'a ToolCall> {
    frame.steps.iter().rev().find_map(|step| match step {
        TurnFrameStep::AssistantToolCalls { calls, .. } => calls
            .iter()
            .find(|call| call.id == output.call_id && call.name == output.tool_name),
        _ => None,
    })
}

/// Runtime controls require the exact admitted tool result. Producer
/// labels and context-control permission cannot stand in for that identity.
pub(super) fn require_admitted_tool_result(
    expected_tool: &str,
    output: &ToolOutput,
    identity: Option<&ToolOperationIdentity>,
) -> AgentResult<()> {
    if identity.is_some_and(|identity| {
        identity.tool_name == expected_tool
            && output.tool_name == identity.tool_name
            && output.call_id == identity.call_id
    }) {
        return Ok(());
    }
    Err(AgentError::InvalidRequest(format!(
        "{expected_tool} result does not match its admitted call"
    )))
}

const MAX_SETTLEMENT_DETAIL_CHARS: usize = 1_200;

/// R2: the usage a completion's outcome can honestly report, whatever its
/// business classification was. The business result and the money are
/// orthogonal — a superseded operation's content is dropped, but the counters
/// the provider already reported still belong in the account. Keeping this
/// extraction separate from the business-result arms is what lets the stale
/// path settle `ModelOutput`, `Failed { usage }` and
/// `Cancelled { known_usage }` through ONE rule instead of only the last one,
/// which is how a cancellation's unknown placeholder came to swallow the late
/// evidence of a successful or failed round.
fn outcome_reported_usage(outcome: &OperationOutcome) -> Option<&agent_contracts::ModelUsage> {
    match outcome {
        OperationOutcome::ModelOutput { usage, .. } => Some(usage),
        OperationOutcome::Failed { usage, .. } => usage.as_ref(),
        OperationOutcome::Cancelled { known_usage } => known_usage.as_ref(),
        OperationOutcome::ToolOutput(_) | OperationOutcome::Completed => None,
    }
}

/// A prepared output describes proposed bytes, not observed world state.
/// Unless commit settles as fully durable, strip every proposed revision and
/// retain only a bounded set of attempted paths. Partial/unknown receipts do
/// not yet carry the exact committed subset, so preserving `files[]` there
/// would manufacture facts for files that might never have landed.
fn unsettled_effect_output(
    mut output: ToolOutput,
    commit_state: &'static str,
    summary_prefix: &str,
    model_prefix: &str,
    detail: &str,
    diagnose: bool,
) -> ToolOutput {
    let mut attempted_paths = Vec::new();
    if let Some(path) = output.metadata.get("path").and_then(|value| value.as_str()) {
        push_attempted_path(&mut attempted_paths, path);
    }
    if let Some(files) = output
        .metadata
        .get("files")
        .and_then(|value| value.as_array())
    {
        for file in files {
            if let Some(path) = file.get("path").and_then(|value| value.as_str()) {
                push_attempted_path(&mut attempted_paths, path);
            }
        }
    }
    let detail = bounded_preview(detail, MAX_SETTLEMENT_DETAIL_CHARS);
    output.ok = false;
    output.summary = bounded_preview(
        &format!("{summary_prefix}: {detail}"),
        agent_contracts::MAX_TOOL_SUMMARY_CHARS,
    );
    output.model_content = format!("{model_prefix}: {detail}");
    output.artifact_ref = None;
    output.metadata = serde_json::json!({
        "commit_state": commit_state,
        "attempted_paths": attempted_paths,
    });
    if diagnose {
        apply_runtime_diagnosis(&mut output, None);
    }
    bound_settlement_metadata(&mut output.metadata);
    output
}

fn push_attempted_path(paths: &mut Vec<String>, path: &str) {
    if paths.len() >= agent_contracts::MAX_RESOURCE_TOUCHES {
        return;
    }
    let path = bounded_preview(path, agent_contracts::MAX_RESOURCE_PATH_CHARS);
    if !path.is_empty() && !paths.iter().any(|candidate| candidate == &path) {
        paths.push(path);
    }
}

fn bound_settlement_metadata(metadata: &mut serde_json::Value) {
    // Path caps are expressed in Unicode characters while the envelope cap
    // is serialized UTF-8 bytes. Drop the least-prioritized tail paths until
    // the actual wire representation fits; four-byte paths must not bypass
    // the broker merely because settlement happens after it.
    while serde_json::to_vec(&*metadata)
        .map(|bytes| bytes.len() > agent_contracts::MAX_TOOL_METADATA_BYTES)
        .unwrap_or(true)
    {
        let removed = metadata
            .get_mut("attempted_paths")
            .and_then(|value| value.as_array_mut())
            .and_then(Vec::pop)
            .is_some();
        if !removed {
            *metadata = serde_json::json!({
                "commit_state": "unsettled",
                "attempted_paths": [],
            });
            break;
        }
    }
}

fn not_applied_effect_output(output: ToolOutput, error: &str) -> ToolOutput {
    unsettled_effect_output(
        output,
        "not_applied",
        "effect commit failed",
        "the change was prepared but could not be committed",
        error,
        true,
    )
}

impl OperationCompletion {
    fn failed_note_settlement(&self) -> bool {
        self.recovery_required.is_some()
            && self.kind == OpKind::Tool
            && self
                .tool_identity
                .as_ref()
                .is_some_and(|tool| tool.tool_name == "task.notes")
    }
}

/// The dispatcher or preparation path failed while cleaning staged state.
/// Core has already installed its recovery fence and deliberately keeps the
/// operation queryable, so this projection must not preserve proposed
/// revisions or imply that any target landed.
fn execution_cleanup_recovery_output(output: ToolOutput, error: &str) -> ToolOutput {
    unsettled_effect_output(
        output,
        "execution_cleanup_recovery_required",
        "tool execution cleanup requires recovery",
        "the tool reported no committed result, but preparation cleanup could not be confirmed; recovery is required before another mutation",
        error,
        true,
    )
}

type CommitResult = (Box<OperationCompletion>, EffectCommitDisposition);
pub(super) type CommitWorker = JoinHandle<CommitResult>;

pub(super) async fn wait_commit(
    pending: &mut Option<CommitWorker>,
) -> Result<CommitResult, tokio::task::JoinError> {
    match pending {
        Some(handle) => handle.await,
        None => std::future::pending().await,
    }
}

#[derive(PartialEq, Eq)]
pub(super) enum ToolDispatchNext {
    Model,
    NoContinuation,
}

// Returned directly to the same actor. No channel, yield or new dispatch
// authority sits between settlement and the requested continuation.
enum AfterSettlement {
    Done,
    Drain,
    Advance,
    AdvanceThenDrain,
    Review {
        content: String,
        response_state: Option<agent_contracts::ModelResponseState>,
    },
}

impl RuntimeActor {
    async fn conditional_verification_preflight(
        &mut self,
        call: &ToolCall,
    ) -> Result<Option<agent_core::VerificationPrelaunchCheck>, Box<ToolOutput>> {
        if call.name != "verify.run" {
            return Ok(None);
        }
        let Some(dependent) = call.arguments["recipe_id"].as_str() else {
            return Ok(None);
        };
        let Some(condition) = self
            .procedural_verification_conditions()
            .get(dependent)
            .copied()
        else {
            return Ok(None);
        };
        let condition = condition.map(|(prerequisite, on_pass)| (prerequisite.to_owned(), on_pass));
        let prior = condition.as_ref().and_then(|(recipe, on_pass)| {
            self.current_prerequisite_run(recipe).map(|run| {
                (
                    run.call_id.to_owned(),
                    run.code,
                    run.scope,
                    run.digest,
                    *on_pass,
                )
            })
        });
        let settled = if let Some((call_id, code, scope, expected, on_pass)) = prior {
            let deadline = tokio::time::Instant::now() + super::revalidation::REVALIDATION_TIMEOUT;
            let deadline = self
                .active_execution_deadline()
                .map_or(deadline, |cap| cap.min(deadline));
            let scans = super::revalidation::scan_recipe_sources(
                self.services.verification_source_root(),
                std::collections::HashSet::from([scope]),
                deadline,
                super::RecipeScanWait::ReturnPending,
            )
            .await;
            let current = scans.first().and_then(|(_, digest)| *digest);
            if let Some(turn) = self.state.turn.as_mut() {
                turn.execution.revalidate_recipe_sources(scope, current);
            }
            if current == Some(expected) && (code == 0) == on_pass {
                let root = self
                    .services
                    .verification_source_root()
                    .map(std::path::Path::to_owned);
                let execution_deadline = self.active_execution_deadline();
                // The first scan avoids prompting for an ineligible call.
                // Check the same captured source again after Core approval.
                return Ok(Some(Box::new(move || {
                    Box::pin(async move {
                        let now = tokio::time::Instant::now();
                        let deadline = now + super::revalidation::REVALIDATION_TIMEOUT;
                        let deadline = execution_deadline.map_or(deadline, |cap| cap.min(deadline));
                        let scanned = super::revalidation::scan_recipe_sources(
                            root.as_deref(),
                            std::collections::HashSet::from([scope]),
                            deadline,
                            super::RecipeScanWait::ReturnPending,
                        )
                        .await;
                        scanned.first().and_then(|(_, digest)| *digest) == Some(expected)
                    })
                })));
            }
            (current == Some(expected)).then_some((call_id, code))
        } else {
            None
        };
        let required = condition
            .as_ref()
            .map(|(_, on_pass)| if *on_pass { "pass" } else { "fail" });
        let (code, reason) = match (condition.as_ref(), settled.as_ref()) {
            (None, _) => (
                "runtime.verification_prerequisite_unconfirmed",
                format!(
                    "Did not run {dependent}. Clarify its conflicting or unresolved condition before trying this check."
                ),
            ),
            (Some((prerequisite, on_pass)), Some((_, exit))) => (
                "runtime.verification_condition_unmet",
                format!(
                    "Skipped {dependent}. {prerequisite} exited with code {exit}, and the user required it to {} before this check.",
                    if *on_pass { "pass" } else { "fail" },
                ),
            ),
            (Some((prerequisite, _)), None) => (
                "runtime.verification_prerequisite_unconfirmed",
                format!(
                    "Did not run {dependent}. First obtain a confirmed result from {prerequisite} for the current instruction and source."
                ),
            ),
        };
        Err(Box::new(ToolOutput {
            call_id: call.id.clone(),
            tool_name: call.name.clone(),
            ok: false,
            summary: "conditional verification was not dispatched".into(),
            model_content: reason,
            artifact_ref: None,
            metadata: serde_json::json!({
                "code": code,
                "executed": false,
                "recipe_id": dependent,
                "prerequisite_recipe_id": condition.as_ref().map(|(recipe, _)| recipe),
                "prerequisite_call_id": settled.as_ref().map(|(id, _)| id),
                "prerequisite_exit_code": settled.as_ref().map(|(_, exit)| exit),
                "required_outcome": required,
            }),
        }))
    }

    /// Combine trusted dispatcher attribution with task-owned authority at
    /// the last pre-dispatch safe point. Exact textual path mentions are
    /// allowed only from current/evolvable task fields; the historical task
    /// origin alone is not a perpetual precondition.
    pub(super) fn runtime_execution_attribution(
        &self,
        call: &ToolCall,
    ) -> RuntimeExecutionAttribution {
        let host = self.services.tool_execution_attribution(call);
        let active_task = self
            .state
            .task_id
            .and_then(|task_id| self.state.tasks.get(task_id));
        let execution = self.state.turn.as_ref().map(|turn| &turn.execution);
        let mut rooted_targets = Vec::new();
        for target in &host.targets {
            let mutation_precondition =
                host.purpose == agent_contracts::ToolExecutionPurpose::Mutate;
            let structured = execution.is_some_and(|state| state.path_is_execution_rooted(target));
            let textual = active_task.is_some_and(|task| {
                self.state.turn.as_ref().is_some_and(|turn| {
                    path_exactly_in_directive(&turn.turn_frame.user_message, target)
                }) || path_exactly_in_directive(&task.anchor.current_interpretation, target)
                    || task
                        .anchor
                        .constraints
                        .iter()
                        .map(String::as_str)
                        .chain(
                            task.anchor
                                .acceptance_criteria
                                .iter()
                                .map(|criterion| criterion.description.as_str()),
                        )
                        .chain(task.anchor.plan_progress.iter().map(String::as_str))
                        .chain(task.anchor.open_loops.iter().map(String::as_str))
                        .any(|item| path_exactly_in_directive(item, target))
            });
            if mutation_precondition || structured || textual {
                rooted_targets.push(target.clone());
            }
        }
        rooted_targets.sort();
        rooted_targets.dedup();
        let validation = matches!(
            call.name.as_str(),
            "process.run" | "process.session" | "verify.run"
        )
        .then(|| {
            let id = call.arguments["validation_check_id"].as_str();
            let check = active_task
                .and_then(|task| {
                    task.anchor
                        .validation_checks
                        .iter()
                        .find(|check| Some(check.id.as_str()) == id)
                })
                .filter(|check| {
                    self.state
                        .turn
                        .as_ref()
                        .and_then(|turn| turn.tool_surface.as_ref())
                        .and_then(|surface| surface.validation_definitions.get(&check.id))
                        == Some(&agent_contracts::validation_check_definition(check))
                })
                .cloned()
                .or_else(|| {
                    // Lifecycle calls inherit the exact native start's check,
                    // including a superseded definition as historical evidence.
                    // Capture its target before observing this poll's effects.
                    if call.name != "process.session"
                        || !matches!(call.arguments["action"].as_str(), Some("poll" | "stop"))
                    {
                        return None;
                    }
                    let id = call.arguments["session_id"]
                        .as_str()?
                        .parse::<agent_contracts::ContextItemId>()
                        .ok()?;
                    execution?
                        .runtime_instances
                        .iter()
                        .find(|instance| {
                            instance.session_id == id
                                && instance.invocation.identity.task_id == self.state.task_id
                        })
                        .and_then(|instance| instance.check.clone())
                });
            let sources = execution
                .map(|execution| match &check {
                    Some(check) => execution.validation_source_versions(&check.source_paths),
                    None => execution.sampled_launch_sources(),
                })
                .unwrap_or_default();
            let runtime_target = check.as_ref().and_then(|check| {
                execution.and_then(|execution| {
                    execution.runtime_basis(check, self.state.task_id, self.core.run_id())
                })
            });
            crate::execution::ValidationDispatchContext {
                requested: id.is_some(),
                check,
                sources,
                runtime_target,
            }
        });
        RuntimeExecutionAttribution {
            host,
            rooted_targets,
            validation,
        }
    }

    /// Exact verification identity is sampled on both sides of execution.
    /// A changed or unavailable post identity keeps the successful result as
    /// typed TaskScoped evidence but prevents no-dispatch PASS reuse.
    fn settled_execution_attribution(
        &self,
        preflight: Option<&RuntimeExecutionAttribution>,
        verification_call: Option<&ToolCall>,
        output: &mut ToolOutput,
    ) -> Option<RuntimeExecutionAttribution> {
        let mut settled = preflight?.clone();
        let Some(preflight_identity) = settled.exact_verification_identity().map(str::to_owned)
        else {
            return Some(settled);
        };
        let stable = verification_call
            .map(|call| self.runtime_execution_attribution(call))
            .and_then(|attribution| attribution.exact_verification_identity().map(str::to_owned))
            .is_some_and(|postflight_identity| postflight_identity == preflight_identity);
        if let Some(metadata) = output.metadata.as_object_mut() {
            metadata.insert("verification_identity_stable".into(), stable.into());
        }
        if stable {
            return Some(settled);
        }
        settled.host.verification_reuse = agent_contracts::VerificationReuse::TaskScoped;
        settled.host.verification_identity.clear();
        if let Some(metadata) = output.metadata.as_object_mut() {
            metadata.insert(
                "verification_reuse".into(),
                "task_scoped_identity_changed".into(),
            );
        }
        Some(settled)
    }

    /// Prepare + spawn one tool call. Core first appends the exact operation
    /// identity to its authority WAL; only then does Runtime publish
    /// `OperationAccepted` / `ToolStarted` and consume the one-shot dispatch
    /// permit. This makes the event stream a safe discovery surface without
    /// turning it into operation authority. A locally settled batch can
    /// return control to the model without keeping dispatch on its stack.
    pub(super) fn spawn_tool_operation<'a>(
        &'a mut self,
        call: ToolCall,
        op_tx: &'a mpsc::Sender<OperationCompletion>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ToolDispatchNext> + Send + 'a>> {
        Box::pin(self.spawn_tool_operation_inner(call, op_tx))
    }

    async fn spawn_tool_operation_inner(
        &mut self,
        call: ToolCall,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) -> ToolDispatchNext {
        if self.services.validate_task_workspace().is_err() {
            self.state.recovery_required = true;
            let _ = self.core.emit_event(RuntimeEvent::RecoveryRequired).await;
        }
        // An earlier effect in this turn may have landed without a durable
        // record or returned an unknown state. Keep the model informed by
        // completing the current turn, but never dispatch another tool while
        // recovery is required; that would build new effects on an
        // unprovable world state before arbitration can resume.
        if self.state.recovery_required {
            let mut refused = vec![call];
            if let Some(turn) = self.state.turn.as_mut() {
                refused.extend(turn.pending_tools.drain(..));
            }
            for call in refused {
                let output = ToolOutput {
                    call_id: call.id,
                    tool_name: call.name,
                    ok: false,
                    summary: "tool call refused: runtime recovery is required".into(),
                    model_content: "A prior effect in this turn is not durably reconciled. No further tool was executed; finish with the known state and recover before continuing.".into(),
                    artifact_ref: None,
                    metadata: serde_json::json!({
                        "code": "runtime.recovery_required",
                        "executed": false,
                    }),
                };
                let _ = self
                    .core
                    .emit_event(RuntimeEvent::ToolFinished {
                        output: output.clone(),
                        facts: output
                            .native_execution_facts()
                            .map(agent_contracts::ExecutionFactsEnvelope::new),
                    })
                    .await;
                self.record_action_result(
                    &output,
                    ToolResultDisposition::PersistObservation,
                    ActionDispatch::Refused,
                    None,
                );
                let facts = self.services.tools().execution_facts(&output);
                if let Some(turn) = self.state.turn.as_mut() {
                    turn.turn_frame
                        .push_tool_result(output.clone(), None, facts.clone());
                }
                let frontier = self.observe_persistable_tool(
                    &output,
                    ToolResultDisposition::PersistObservation,
                    "",
                    &facts,
                    None,
                );
                self.observe_completion_repair_action(&output);
                self.report_frontier(frontier).await;
            }
            return ToolDispatchNext::Model;
        }
        let mut call = call;
        let (attribution, verification_check) = 'preflight: loop {
            self.bind_project_revision(&mut call);
            let verification_check = match self.conditional_verification_preflight(&call).await {
                Ok(check) => check,
                Err(output) => {
                    let output = *output;
                    let _ = self
                        .core
                        .emit_event(RuntimeEvent::ToolFinished {
                            output: output.clone(),
                            facts: None,
                        })
                        .await;
                    self.record_action_result(
                        &output,
                        ToolResultDisposition::PersistObservation,
                        ActionDispatch::Refused,
                        None,
                    );
                    if let Some(turn) = self.state.turn.as_mut() {
                        turn.turn_frame.steps.push(TurnFrameStep::ToolResult {
                            output,
                            scope_id: None,
                            disposition: ToolResultDisposition::PersistObservation,
                            facts: None,
                        });
                        if let Some(next) = turn.pending_tools.pop_front() {
                            call = next;
                            continue 'preflight;
                        }
                    }
                    return ToolDispatchNext::Model;
                }
            };
            let attribution = self.runtime_execution_attribution(&call);
            if discovery_search_from_call(&call.name, &call.arguments).is_some() {
                self.state.discovery_budget.record_attempt();
            }
            // A trusted speculative path miss may suppress only an
            // equivalent read/search and only after the workspace confirms
            // that the path is still absent. This is deliberately a live
            // identity check rather than a time-to-live heuristic: external
            // file creation immediately makes the call dispatchable again.
            let negative_fact = self.state.turn.as_ref().and_then(|turn| {
                turn.execution
                    .current_negative_fact(&call.name, &attribution)
            });
            if let Some(fact) = negative_fact
                && let Some(workspace) = self.services.artifact_workspace()
            {
                match workspace.revision(&fact.target).await {
                    Ok(None) => {
                        // Reuse is observable or it does not happen. If the
                        // journal append fails, fail open and execute the
                        // tool rather than hiding a skipped operation.
                        let event = RuntimeEvent::ExecutionNegativeFact {
                            kind: agent_contracts::NegativeFactEventKind::Reused,
                            tool_name: fact.tool_name.clone(),
                            target: fact.target.clone(),
                            failure: fact.failure,
                            workspace_revision: fact.workspace_revision,
                        };
                        if self.core.emit_event(event).await.is_ok() {
                            self.refuse_known_absent_call(&call, &fact.target, &attribution)
                                .await;
                            if let Some(next) = self
                                .state
                                .turn
                                .as_mut()
                                .and_then(|turn| turn.pending_tools.pop_front())
                            {
                                call = next;
                                continue 'preflight;
                            }
                            return ToolDispatchNext::Model;
                        }
                    }
                    Ok(Some(_)) => {
                        // The world changed outside an admitted Runtime
                        // mutation. Remove the stale negative fact and let
                        // the original call observe the newly-existing path.
                        let transition = self.state.turn.as_mut().and_then(|turn| {
                            turn.execution
                                .invalidate_negative_fact(&call.name, &fact.target)
                        });
                        self.report_negative_fact(transition).await;
                    }
                    // A failed oracle check cannot prove equivalence. Run the
                    // tool normally and let its own typed result decide.
                    Err(_) => {}
                }
            }
            // Exact verification PASS reuse has a deliberately smaller
            // equivalence domain than verifier source affinity. It requires
            // the same task anchor, user directive, admitted workspace
            // revision, exact argument digest and host-owned recipe/
            // environment identity. A failed audit append fails open to the
            // real verifier so an unobservable skip is impossible.
            let verification_argument_digest =
                ArgumentDigest::from_json(&call.arguments).to_string();
            let current_anchor_revision = self
                .state
                .task_id
                .and_then(|task_id| self.state.tasks.get(task_id))
                .map(|task| task.anchor.verification_revision);
            let verified_pass = current_anchor_revision.and_then(|anchor_revision| {
                if let Some(context) = attribution.validation.as_ref()
                    && self.state.turn.as_ref().is_none_or(|turn| {
                        !turn
                            .execution
                            .validation_reuse_is_current(context, &verification_argument_digest)
                    })
                {
                    return None;
                }
                let tools = self.services.tools();
                self.state.turn.as_ref().and_then(|turn| {
                    if let Some(pass) = turn.execution.current_exact_verification_pass(
                        &call.name,
                        &verification_argument_digest,
                        anchor_revision,
                        &attribution,
                    ) {
                        return Some((pass, agent_contracts::VerificationPassEquivalence::Exact));
                    }
                    // Domain-equivalent fallback: a sibling recipe from one
                    // host-declared coverage class. The state predicate
                    // proves the shared execution/input identity and every
                    // exact-current world check; this side additionally asks
                    // the current composition whether the two recipe
                    // revisions are declared members of one class.
                    let requested = attribution.verification_recipe()?;
                    let domain_id = requested.coverage_domain.clone()?;
                    let pass = turn
                        .execution
                        .current_domain_verification_pass(anchor_revision, &attribution)?;
                    let recorded = pass.recipe_provenance.as_ref()?;
                    if !tools.verification_equivalent(
                        (&recorded.recipe_id, &recorded.recipe_revision),
                        (&requested.recipe_id, &requested.recipe_revision),
                    ) {
                        return None;
                    }
                    Some((
                        pass,
                        agent_contracts::VerificationPassEquivalence::DomainEquivalent {
                            domain_id,
                        },
                    ))
                })
            });
            if let Some((pass, equivalence)) = verified_pass {
                let event = RuntimeEvent::ExecutionVerificationPass {
                    kind: agent_contracts::VerificationPassEventKind::Reused,
                    equivalence,
                    tool_name: call.name.clone(),
                    argument_digest: verification_argument_digest.clone(),
                    verification_identity: pass.verification_identity.clone(),
                    anchor_revision: pass.anchor_revision,
                    directive_revision: pass.directive_revision,
                    workspace_revision: pass.workspace_revision,
                };
                if self.core.emit_event(event).await.is_ok() {
                    self.reuse_verification_pass(&call, &pass).await;
                    if let Some(next) = self
                        .state
                        .turn
                        .as_mut()
                        .and_then(|turn| turn.pending_tools.pop_front())
                    {
                        call = next;
                        continue 'preflight;
                    }
                    return ToolDispatchNext::Model;
                }
            }
            // an identical retry of a deterministic edit
            // refusal against unchanged file identities cannot produce a
            // different result — refuse it before admission so no operation
            // is spawned for a provably no-progress round.
            let duplicate_attempt = self
                .state
                .turn
                .as_ref()
                .and_then(|turn| turn.duplicate_edit_attempt(&call));
            if let Some(attempt) = duplicate_attempt {
                let target = call
                    .arguments
                    .get("path")
                    .and_then(|value| value.as_str())
                    .map(str::to_owned)
                    .or_else(|| {
                        call.arguments
                            .get("files")
                            .and_then(|value| value.as_array())
                            .and_then(|files| files.first())
                            .and_then(|file| file.get("path"))
                            .and_then(|value| value.as_str())
                            .map(str::to_owned)
                    })
                    .unwrap_or_default();
                self.refuse_duplicate_call(&call, &target, attempt.failure_class)
                    .await;
                if let Some(next) = self
                    .state
                    .turn
                    .as_mut()
                    .and_then(|turn| turn.pending_tools.pop_front())
                {
                    call = next;
                    continue 'preflight;
                }
                return ToolDispatchNext::Model;
            }
            // 可证等价的启动失败重试（同参数 + 世界版本未推进）
            // 同样无派发拒绝；超时/退出码等非确定失败永不走这里。
            let duplicate_launch = self
                .state
                .turn
                .as_ref()
                .and_then(|turn| turn.duplicate_launch_failure(&call));
            if let Some(attempt) = duplicate_launch {
                self.refuse_duplicate_call(&call, &attempt.argv0, attempt.failure_class)
                    .await;
                if let Some(next) = self
                    .state
                    .turn
                    .as_mut()
                    .and_then(|turn| turn.pending_tools.pop_front())
                {
                    call = next;
                    continue 'preflight;
                }
                return ToolDispatchNext::Model;
            }
            break (attribution, verification_check);
        };
        let Some(turn) = self.state.turn.as_mut() else {
            return ToolDispatchNext::NoContinuation;
        };
        let turn_id = turn.turn_id;
        let surface = turn.tool_surface.clone();
        let Some(mut surface) = surface else {
            // No round has run yet; nothing legitimately queues a tool call
            // before the first model round.
            return ToolDispatchNext::NoContinuation;
        };
        let validation_reference_repair = crate::surface::narrow_validation_reference(
            &mut surface,
            &call,
            self.state
                .task_id
                .and_then(|id| self.state.tasks.get(id))
                .map(|task| task.anchor.validation_checks.as_slice())
                .unwrap_or_default(),
        );
        let is_project_memory_write = call.name == agent_contracts::PROJECT_MEMORY_TOOL
            && matches!(
                agent_contracts::ProjectMemoryRequest::from_tool_arguments(&call.arguments),
                Ok(request) if !matches!(request, agent_contracts::ProjectMemoryRequest::Search(_))
            );
        // Project-memory writes hold a shared OS `writer.lock` from prepare
        // until effect commit. Take the autonomous pre-effect checkpoint
        // BEFORE acquiring that lock so sibling sessions are never blocked
        // across checkpoint I/O.
        let pre_effect_checkpoint_seq =
            if is_project_memory_write && self.state.autonomous_budget_journal.is_some() {
                match Box::pin(self.checkpoint_before_autonomous_effect()).await {
                    Ok(()) => self.state.durable_sequence,
                    Err(error) => {
                        let message = crate::output::bound_error_message(format!(
                            "checkpoint before effect commit failed: {error}"
                        ));
                        let _ = self
                            .core
                            .emit_event(RuntimeEvent::Error {
                                message: message.clone(),
                            })
                            .await;
                        self.settle_failed_turn(RuntimeFailureClass::Runtime, false)
                            .await;
                        return ToolDispatchNext::NoContinuation;
                    }
                }
            } else {
                None
            };

        // The tool scope opens when the tool starts — it is an execution
        // frame, not a batch artifact of turn-end persistence.
        let tool_scope = match self
            .services
            .context_open_scope(ScopeKind::Tool, None)
            .await
        {
            Ok(scope) => Some(scope),
            Err(error) => {
                let message = crate::output::bound_error_message(error.to_string());
                let _ = self
                    .core
                    .emit_event(RuntimeEvent::Error {
                        message: message.clone(),
                    })
                    .await;
                self.settle_failed_turn(RuntimeFailureClass::Runtime, false)
                    .await;
                return ToolDispatchNext::NoContinuation;
            }
        };
        let cancel = CancellationToken::new();
        let operation_id = OperationId::new();
        let generation = self.state.generation;
        self.state.active_tool = Some(call.name.clone());
        let core = self.core.clone();
        let op_tx = op_tx.clone();
        let run_id = core.run_id();
        let task_id = self.state.task_id;
        let argument_digest = ArgumentDigest::from_json(&call.arguments);
        let identity = ToolOperationIdentity {
            run_id,
            task_id,
            turn_id,
            scope_id: tool_scope,
            operation_id,
            generation,
            call_id: call.id.clone(),
            tool_name: call.name.clone(),
            argument_digest,
        };
        let admission = match self
            .core
            .admit_tool_operation(identity.clone(), &call, generation)
        {
            Ok(ToolOperationAdmission::Accepted { permit, .. }) => permit,
            Ok(ToolOperationAdmission::AlreadyKnown { snapshot }) => {
                self.state.active_tool = None;
                self.state.recovery_required = true;
                let _ = self.core.emit_event(RuntimeEvent::RecoveryRequired).await;
                let _ = self
                    .core
                    .emit_event(RuntimeEvent::Error {
                        message: crate::output::bound_error_message(format!(
                            "runtime generated an already-known operation id {}; Core state is {:?}",
                            identity.operation_id, snapshot.state
                        )),
                    })
                    .await;
                if let Some(scope_id) = tool_scope {
                    let _ = self.services.context_close_scope(scope_id).await;
                }
                self.settle_aborted_turn().await;
                return ToolDispatchNext::NoContinuation;
            }
            Err(error) => {
                self.state.active_tool = None;
                if matches!(error, AgentError::RecoveryRequired(_)) {
                    self.state.recovery_required = true;
                    let _ = self.core.emit_event(RuntimeEvent::RecoveryRequired).await;
                }
                let message = crate::output::bound_error_message(format!(
                    "tool operation admission failed before dispatch: {error}"
                ));
                let _ = self
                    .core
                    .emit_event(RuntimeEvent::Error {
                        message: message.clone(),
                    })
                    .await;
                if let Some(scope_id) = tool_scope {
                    let _ = self.services.context_close_scope(scope_id).await;
                }
                self.settle_failed_turn(RuntimeFailureClass::Runtime, false)
                    .await;
                return ToolDispatchNext::NoContinuation;
            }
        };
        let admitted_permit = admission;
        let Some(turn) = self.state.turn.as_mut() else {
            return ToolDispatchNext::NoContinuation;
        };
        turn.op = Some(InFlightOp {
            operation_id,
            turn_id,
            generation,
            kind: OpKind::Tool,
            scope_id: tool_scope,
            tool_identity: Some(identity.clone()),
            cancel: cancel.clone(),
            abort: None,
        });
        self.state.pre_effect_checkpoint = pre_effect_checkpoint_seq.map(|seq| (operation_id, seq));
        let permit = match self
            .core
            .publish_tool_operation(admitted_permit, &call)
            .await
        {
            Ok(permit) => permit,
            Err(error) => {
                self.abort_admitted_tool_before_dispatch(
                    &identity,
                    tool_scope,
                    format!(
                        "operation {} was durably admitted, but its lifecycle publication failed: {error}",
                        identity.operation_id
                    ),
                )
                .await;
                return ToolDispatchNext::NoContinuation;
            }
        };
        let completion_identity = identity.clone();
        let verification_call = attribution
            .exact_verification_identity()
            .is_some()
            .then(|| call.clone());
        let deadline = self.active_execution_deadline();
        let note_listing = self.capture_task_note_listing(&call);
        let memory_directive_revision = self
            .state
            .turn
            .as_ref()
            .map(|turn| turn.execution.directive_revision);
        let decision_checks = self.services.decision_checks;
        let goal_outcomes = self.services.goal_outcomes;
        let learning_review = self.services.learning_review();
        let memory_preparer = self.project_memory_preparer(&call, operation_id);
        let project_workspace = (call.name == agent_contracts::PROJECT_MEMORY_TOOL)
            .then(|| self.services.project_memory_workspace().cloned())
            .flatten();
        tokio::spawn(async move {
            let execution = async {
                if let Some(prepare) = memory_preparer {
                    core.execute_published_project_memory_write(
                        permit,
                        call,
                        cancel.clone(),
                        &surface,
                        prepare,
                    )
                    .await
                } else if let Some(check) = verification_check {
                    core.execute_published_checked_verification(
                        permit,
                        call,
                        cancel.clone(),
                        &surface,
                        check,
                    )
                    .await
                } else {
                    core.execute_published_tool(permit, call, cancel.clone(), &surface)
                        .await
                }
            };
            tokio::pin!(execution);
            let execution = tokio::select! {
                biased;
                _ = autonomy::wait_execution_deadline(deadline) => {
                    cancel.cancel();
                    execution.await
                }
                result = &mut execution => result,
            };
            let agent_core::CoreToolExecution {
                outcome,
                lease,
                effect_id,
                argument_digest,
                value_completion_pending,
                mut recovery_required,
            } = execution;
            let (operation, effect, directive, disposition) = match outcome {
                ToolOutcome::Value(mut output) => {
                    if let Some(repair) = validation_reference_repair {
                        repair.annotate(&mut output);
                    }
                    let disposition = tool_value_disposition(&output);
                    (
                        OperationResult {
                            run_id,
                            turn_id,
                            task_id,
                            scope_id: tool_scope,
                            operation_id,
                            generation,
                            outcome: OperationOutcome::ToolOutput(output),
                        },
                        None,
                        None,
                        disposition,
                    )
                }
                ToolOutcome::PreparedEffect { output, effect } => (
                    OperationResult {
                        run_id,
                        turn_id,
                        task_id,
                        scope_id: tool_scope,
                        operation_id,
                        generation,
                        outcome: OperationOutcome::ToolOutput(output),
                    },
                    Some(effect),
                    None,
                    ToolResultDisposition::PersistObservation,
                ),
                ToolOutcome::RuntimeDirective {
                    mut output,
                    directive,
                } => {
                    // Most directives are decision records and persist as
                    // observations. `admit` re-enters the *same* item id, so
                    // persisting the result would duplicate it under a new
                    // id — the admission event is the record.
                    // `derive` already persists a new derived item via the
                    // directive; the result text stays transient.
                    let disposition = match &directive {
                        RuntimeDirective::Context(agent_contracts::ContextAction::Admit {
                            ..
                        }) => ToolResultDisposition::AccessEventOnly,
                        RuntimeDirective::Context(agent_contracts::ContextAction::Derive {
                            ..
                        })
                        | RuntimeDirective::AdjustReadView
                        | RuntimeDirective::TaskNotes(agent_contracts::TaskNoteRequest::List {
                            revision: Some(_),
                            ..
                        }) => ToolResultDisposition::TransientNoPersist,
                        _ => ToolResultDisposition::PersistObservation,
                    };
                    let directive = match directive {
                        RuntimeDirective::TaskNotes(agent_contracts::TaskNoteRequest::List {
                            id,
                            revision,
                        }) if recovery_required.is_none() => {
                            task_notes::resolve_task_note_listing(
                                note_listing,
                                &mut output,
                                &completion_identity,
                                id.as_deref(),
                                revision,
                                &cancel,
                                deadline,
                            )
                            .await;
                            None
                        }
                        RuntimeDirective::ProjectMemory(
                            agent_contracts::ProjectMemoryRequest::Search(query),
                        ) if recovery_required.is_none() => {
                            project_memory::resolve_search(
                                project_memory::SearchContext {
                                    workspace: project_workspace.as_ref(),
                                    directive_revision: memory_directive_revision,
                                    decision_checks,
                                    goal_outcomes,
                                    learning_review,
                                },
                                &mut output,
                                &completion_identity,
                                query,
                                &cancel,
                                deadline,
                            )
                            .await;
                            None
                        }
                        other => Some(other),
                    };
                    (
                        OperationResult {
                            run_id,
                            turn_id,
                            task_id,
                            scope_id: tool_scope,
                            operation_id,
                            generation,
                            outcome: OperationOutcome::ToolOutput(output),
                        },
                        None,
                        directive,
                        disposition,
                    )
                }
                // The tool asked the runtime to resolve a read-only engine
                // query: the kernel (the ContextEngine owner) answers and
                // the placeholder output becomes the final one. No effect,
                // no directive — search/inspect/fetch are pure reads. The
                // result is transient: reading evidence must not duplicate
                // it as a new observation.
                ToolOutcome::EngineQuery { output, query } => {
                    let resolved = core.resolve_engine_query(output, query).await;
                    (
                        OperationResult {
                            run_id,
                            turn_id,
                            task_id,
                            scope_id: tool_scope,
                            operation_id,
                            generation,
                            outcome: OperationOutcome::ToolOutput(resolved),
                        },
                        None,
                        None,
                        ToolResultDisposition::TransientNoPersist,
                    )
                }
            };
            if let AuthorityRecoveryStatus::RecoveryRequired { .. } = core.recovery_status() {
                recovery_required.get_or_insert_with(|| {
                    "Core recovery fence was raised while resolving the tool result".into()
                });
            }
            let _ = op_tx
                .send(OperationCompletion {
                    operation,
                    kind: OpKind::Tool,
                    model_role: None,
                    malformed_model_tool_call: false,
                    effect,
                    lease,
                    effect_id,
                    argument_digest: Some(argument_digest),
                    attribution: Some(attribution),
                    verification_call,
                    tool_identity: Some(completion_identity),
                    value_completion_pending: value_completion_pending
                        && recovery_required.is_none(),
                    recovery_required,
                    directive,
                    disposition,
                    context_ack: None,
                    maintenance: None,
                    materialization: None,
                    gc: None,
                    task_note_write: None,
                })
                .await;
        });
        ToolDispatchNext::NoContinuation
    }

    /// Terminalize one WAL-admitted operation whose lifecycle event failed
    /// before dispatch, and close the execution frame that can no longer be
    /// reached from turn state. Every cleanup failure remains observable and
    /// recovery-fenced; dropping the one-shot permit guarantees no tool body
    /// starts afterward.
    pub(super) async fn abort_admitted_tool_before_dispatch(
        &mut self,
        identity: &ToolOperationIdentity,
        tool_scope: Option<ScopeId>,
        failure: String,
    ) {
        self.state.active_tool = None;
        self.state.recovery_required = true;
        let mut message = failure;
        let already_cancelled = matches!(
            self.core.query_operation(identity.operation_id),
            OperationQueryResult::Found { snapshot }
                if snapshot.identity == *identity
                    && matches!(
                        snapshot.state,
                        OperationState::Terminal {
                            terminal: OperationTerminal::CancelledBeforeCommit,
                            ..
                        }
                    )
        );
        if !already_cancelled && let Err(error) = self.core.cancel_operation(identity.clone()) {
            message.push_str(&format!(
                "; Core could not terminalize the admitted operation: {error}"
            ));
        }
        if let Some(scope_id) = tool_scope {
            match tokio::time::timeout(
                TOOL_SCOPE_CLOSE_TIMEOUT,
                self.services.context_close_scope(scope_id),
            )
            .await
            {
                Ok(Ok(transitions)) => {
                    if let Err(error) = self
                        .core
                        .emit_event(RuntimeEvent::ToolScopeClosed {
                            scope_id,
                            transitions,
                        })
                        .await
                    {
                        message.push_str(&format!(
                            "; closed tool scope {scope_id}, but its event failed: {error}"
                        ));
                    }
                }
                Ok(Err(error)) => message.push_str(&format!(
                    "; admitted tool scope {scope_id} could not be closed: {error}"
                )),
                Err(_) => message.push_str(&format!(
                    "; admitted tool scope {scope_id} did not close within {TOOL_SCOPE_CLOSE_TIMEOUT:?} and remains unresolved"
                )),
            }
        }
        let _ = self.core.emit_event(RuntimeEvent::RecoveryRequired).await;
        let _ = self
            .core
            .emit_event(RuntimeEvent::Error {
                message: crate::output::bound_error_message(message),
            })
            .await;
        self.settle_aborted_turn().await;
    }

    /// Verify a finished operation still belongs to the current turn and
    /// generation. Stale completions (cancelled or superseded) are dropped
    /// and surfaced as a warning; live ones are committed. A prepared side
    /// effect follows the same fence: roll back when stale, commit when
    /// live — the tool's computation already happened, but its side effect
    /// only lands here.
    /// Keep the actor loop's polling future bounded. Operation settlement
    /// includes effect authority, context observation, frontier accounting,
    /// and the full turn commit path; exposing that concrete future to
    /// `RuntimeActor::run` makes its stack grow with every added settlement
    /// branch. The boxed boundary is one cold allocation per completed
    /// model/tool operation and keeps the always-live actor loop compact.
    pub(super) fn on_operation_completed<'a>(
        &'a mut self,
        completion: OperationCompletion,
        op_tx: &'a mpsc::Sender<OperationCompletion>,
        proof_tx: &'a mpsc::Sender<turn::DeferredProofRefresh>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        if completion.task_note_write.is_none() {
            return Box::pin(
                self.on_operation_completed_inner(completion, None, None, op_tx, proof_tx),
            );
        }
        let completion = Box::new(completion);
        Box::pin(async move {
            if let Some((completion, interrupt)) = self.finish_task_note_write(completion).await {
                Box::pin(self.on_operation_completed_inner(
                    *completion,
                    interrupt,
                    None,
                    op_tx,
                    proof_tx,
                ))
                .await;
            }
        })
    }

    pub(super) fn on_task_note_checkpoint<'a>(
        &'a mut self,
        progress: super::safepoint::CheckpointProgress,
        op_tx: &'a mpsc::Sender<OperationCompletion>,
        proof_tx: &'a mpsc::Sender<turn::DeferredProofRefresh>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            let result = self.land_checkpoint_progress(progress).await;
            if let Some((completion, interrupt)) = self.continue_task_note_checkpoint(result).await
            {
                Box::pin(self.on_operation_completed_inner(
                    *completion,
                    interrupt,
                    None,
                    op_tx,
                    proof_tx,
                ))
                .await;
            }
        })
    }

    pub(super) fn finish_effect_commit<'a>(
        &'a mut self,
        result: Result<CommitResult, tokio::task::JoinError>,
        op_tx: &'a mpsc::Sender<OperationCompletion>,
        proof_tx: &'a mpsc::Sender<turn::DeferredProofRefresh>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        Box::pin(self.land_effect_commit(result, op_tx, proof_tx))
    }

    async fn land_effect_commit(
        &mut self,
        result: Result<CommitResult, tokio::task::JoinError>,
        op_tx: &mpsc::Sender<OperationCompletion>,
        proof_tx: &mpsc::Sender<turn::DeferredProofRefresh>,
    ) {
        self.state.effect_commit.take();
        match result {
            Ok((completion, disposition)) => {
                Box::pin(self.on_operation_completed_inner(
                    *completion,
                    None,
                    Some(disposition),
                    op_tx,
                    proof_tx,
                ))
                .await;
            }
            Err(error) => {
                let _ = self.flush_deferred_input_events().await;
                self.require_effect_recovery(format!(
                    "effect commit worker lost its receipt: {error}"
                ))
                .await;
                self.settle_aborted_turn().await;
            }
        }
    }

    async fn on_operation_completed_inner(
        &mut self,
        mut completion: OperationCompletion,
        note_interrupt: Option<TurnCancellationReason>,
        settled_effect: Option<EffectCommitDisposition>,
        op_tx: &mpsc::Sender<OperationCompletion>,
        proof_tx: &mpsc::Sender<turn::DeferredProofRefresh>,
    ) {
        let model_role = completion.model_role.unwrap_or_default();
        if self.state.effect_commit.is_none() && self.state.pending_task_note.is_none() {
            let _ = self.flush_deferred_input_events().await;
        }
        if matches!(completion.directive, Some(RuntimeDirective::TaskNotes(_)))
            && completion.effect.is_none()
            && completion.recovery_required.is_none()
            && !self.state.recovery_required
            && !self.is_stale(&completion)
        {
            let Some(completed) = self.park_task_note_write(completion, op_tx) else {
                return;
            };
            completion = completed;
        }
        if let Some(reason) = completion.recovery_required.clone() {
            let boundary = match completion.kind {
                OpKind::Model => "provider attempt accounting",
                OpKind::Tool if completion.failed_note_settlement() => "task note settlement",
                _ => "prepared-effect cleanup",
            };
            self.require_effect_recovery(format!(
                "operation {} could not settle {boundary}: {reason}",
                completion.operation.operation_id
            ))
            .await;
            let _ = self
                .core
                .emit_event(RuntimeEvent::Error {
                    message: crate::output::bound_error_message(reason),
                })
                .await;
        }
        if let Some(reason) = note_interrupt {
            if let Some(operation) = self.state.turn.as_mut().and_then(|turn| turn.op.as_mut()) {
                // The worker has already taken the exact value terminal
                // through Core. Cancel the turn without re-cancelling it.
                operation.tool_identity = None;
            }
            if let Err(error) = self.cancel_turn(reason, None).await {
                self.require_effect_recovery(format!("task note interruption failed: {error}"))
                    .await;
            }
        }
        // EXEC-7 (R2-08): boundary completions fence against the parked
        // `gc_work` slot, not the turn — idle boundary work has no turn,
        // and a cancelled turn-scoped pass already lost its slot (the drop
        // inside `continue_after_gc_work` IS the rollback).
        if completion.kind == OpKind::Gc {
            self.continue_after_gc_work(completion, op_tx).await;
            return;
        }
        if self.is_stale(&completion) {
            // COST-7 (R2-11) + R2: the business result dies here, but the
            // cost does not — and NOT only for one outcome shape. Usage
            // extraction is deliberately independent of the business-result
            // arms: a stale `ModelOutput { usage }`, a stale
            // `Failed { usage }` and a stale `Cancelled { known_usage }` all
            // settle their reported counters exactly once.
            //
            // "A placeholder was written" and "no further evidence may be
            // added" are DIFFERENT facts. The cancellation barrier writes an
            // unknown row and marks the operation accounted but NOT settled,
            // so exactly one late result can still supply the real counters;
            // any booking marks settled too, so a duplicate arrival cannot
            // add a second row.
            if completion.kind == OpKind::Model
                && let Some(usage) = outcome_reported_usage(&completion.operation.outcome)
                    .filter(|usage| usage.has_any_reported() || usage.attempt_accounting.is_some())
            {
                let operation_id = completion.operation.operation_id;
                if let Err(error) = self
                    .record_model_usage(operation_id, model_role, usage, true)
                    .await
                {
                    self.require_effect_recovery(format!(
                        "late operation {operation_id} usage audit failed: {error}"
                    ))
                    .await;
                }
            }
            if completion.kind == OpKind::Maintenance
                && !self.usage_settled(completion.operation.operation_id)
                && !self
                    .state
                    .usage_audit_failures
                    .contains(&completion.operation.operation_id)
                && !self.state.usage_audit_overflow
                && let Some(Ok(report)) = completion.maintenance.as_ref()
            {
                let mut audit_failure = None;
                for compaction in &report.compactions {
                    if let Err(error) = self
                        .core
                        .emit_event(RuntimeEvent::ContextCompacted {
                            reason: compaction.reason,
                            input_tokens: compaction.input_tokens,
                            output_tokens: compaction.output_tokens,
                            source_items: compaction.source_items,
                            usage_identity: compaction.usage_identity,
                            cached_input_tokens: compaction.cached_input_tokens,
                            cache_write_input_tokens: compaction.cache_write_input_tokens,
                            cache_miss_input_tokens: compaction.cache_miss_input_tokens,
                            attempts: compaction.attempts,
                            retries: compaction.retries,
                        })
                        .await
                    {
                        audit_failure = Some(error);
                        break;
                    }
                }
                if let Some(error) = audit_failure {
                    // A prefix may have been accepted. Fence and retain the
                    // unresolved operation; never replay the report as new rows.
                    self.note_usage_audit_failure(completion.operation.operation_id);
                    self.require_effect_recovery(format!(
                        "stale maintenance usage audit failed for {}: {error}",
                        completion.operation.operation_id
                    ))
                    .await;
                } else {
                    self.mark_usage_accounted(completion.operation.operation_id);
                    // A maintenance completion reports its compaction rows in
                    // one report; nothing can be added later.
                    self.mark_usage_settled(completion.operation.operation_id);
                }
            }
            // A stale materialization's parked round plan goes with it: the
            // preview is non-consuming, so dropping it is the whole rollback.
            if completion.kind == OpKind::Materialize {
                self.state.materialization = None;
            }
            // The operation turned stale before its side effect was
            // committed: roll the staged effect back so a cancelled or
            // superseded tool never mutates the workspace.
            if let Some(effect) = completion.effect {
                let reason = format!(
                    "stale {} result dropped (turn {}, generation {})",
                    match completion.kind {
                        OpKind::Model => "model",
                        OpKind::Tool => "tool",
                        OpKind::Maintenance => "maintenance",
                        OpKind::Materialize => "materialize",
                        OpKind::Revalidate => "resource_revalidation",
                        OpKind::Gc => "boundary",
                    },
                    completion.operation.turn_id,
                    completion.operation.generation
                );
                if let Err(error) = self
                    .core
                    .rollback_effect(EffectRollbackRequest {
                        run_id: completion.operation.run_id,
                        turn_id: completion.operation.turn_id,
                        operation_id: completion.operation.operation_id,
                        effect_id: completion.effect_id,
                        argument_digest: completion
                            .argument_digest
                            .unwrap_or_else(|| ArgumentDigest::sha256_bytes(&[])),
                        generation: completion.operation.generation,
                        lease: completion.lease,
                        effect,
                        reason,
                    })
                    .await
                {
                    tracing::warn!(%error, "Core could not confirm stale-effect rollback settlement");
                    self.state.recovery_required = true;
                    let _ = self
                        .core
                        .emit_event(RuntimeEvent::Error {
                            message: crate::output::bound_error_message(format!(
                                "stale tool operation {} prepared-effect cleanup could not be confirmed: {error}",
                                completion.operation.operation_id
                            )),
                        })
                        .await;
                    let _ = self.core.emit_event(RuntimeEvent::RecoveryRequired).await;
                } else if self.state.pending_tool_cleanup == Some(completion.operation.operation_id)
                {
                    self.state.pending_tool_cleanup = None;
                    self.state.tool_cleanup_deadline = None;
                }
            } else {
                if completion.value_completion_pending
                    && let Some(identity) = completion.tool_identity.clone()
                    && let Err(error) = self.core.cancel_operation(identity)
                {
                    tracing::warn!(%error, "Core could not terminalize stale value operation");
                    self.state.recovery_required = true;
                    let _ = self.core.emit_event(RuntimeEvent::RecoveryRequired).await;
                }
                if self.state.pending_tool_cleanup == Some(completion.operation.operation_id) {
                    self.state.pending_tool_cleanup = None;
                    self.state.tool_cleanup_deadline = None;
                }
            }
            let message = format!(
                "stale {} result dropped (turn {}, generation {})",
                match completion.kind {
                    OpKind::Model => "model",
                    OpKind::Tool => "tool",
                    OpKind::Maintenance => "maintenance",
                    OpKind::Materialize => "materialize",
                    OpKind::Revalidate => "resource_revalidation",
                    OpKind::Gc => "boundary",
                },
                completion.operation.turn_id,
                completion.operation.generation
            );
            if let Err(error) = self.core.emit_warning(message).await {
                tracing::warn!(%error, "failed to emit stale-result warning");
            }
            if self.state.turn.is_none() && self.steering_pending() {
                self.drain_queued_user_input(op_tx).await;
            }
            return;
        }

        let pre_effect_checkpoint = self
            .state
            .pre_effect_checkpoint
            .take_if(|(op_id, _)| *op_id == completion.operation.operation_id);
        if let Some(effect) = completion.effect.take() {
            let request = EffectCommitRequest {
                run_id: completion.operation.run_id,
                turn_id: completion.operation.turn_id,
                operation_id: completion.operation.operation_id,
                effect_id: completion.effect_id.expect("prepared effect identity"),
                argument_digest: completion.argument_digest.expect("admitted arguments"),
                generation: completion.operation.generation,
                lease: completion.lease.take(),
                effect,
            };
            let superseded = self.steering_ready()
                || self
                    .state
                    .tasks
                    .active()
                    .is_some_and(|t| self.state.inbox.paused(t));
            let checkpoint_already_covered = pre_effect_checkpoint.is_some_and(|(_, seq)| {
                self.state.durable_sequence == Some(seq)
                    && self.state.checkpoint_debt.is_empty()
                    && self.state.checkpoint_prepare.is_none()
                    && self.state.checkpoint_write.is_none()
            });
            let rollback_reason = if superseded {
                Some("superseded by a task input before effect commit".to_owned())
            } else if self.state.autonomous_budget_journal.is_some()
                && !checkpoint_already_covered
                && let Err(error) = Box::pin(self.checkpoint_before_autonomous_effect()).await
            {
                Some(format!("checkpoint before effect commit failed: {error}"))
            } else if self
                .active_execution_deadline()
                .is_some_and(|deadline| deadline <= tokio::time::Instant::now())
            {
                Some("execution deadline elapsed before effect commit".to_owned())
            } else {
                None
            };
            let core = self.core.clone();
            let completion = Box::new(completion);
            self.state.effect_commit = Some(tokio::spawn(async move {
                let result = if let Some(reason) = rollback_reason {
                    let rollback = core
                        .rollback_effect(EffectRollbackRequest {
                            run_id: request.run_id,
                            turn_id: request.turn_id,
                            operation_id: request.operation_id,
                            effect_id: Some(request.effect_id),
                            argument_digest: request.argument_digest,
                            generation: request.generation,
                            lease: request.lease,
                            effect: request.effect,
                            reason: reason.clone(),
                        })
                        .await;
                    let receipt = EffectReceipt::NotApplied { error: reason };
                    match rollback {
                        Ok(_) => EffectCommitDisposition::Receipt {
                            receipt,
                            ack_debt: None,
                        },
                        Err(error) => EffectCommitDisposition::AuthorityRecordFailed {
                            receipt,
                            error: error.to_string(),
                        },
                    }
                } else {
                    core.commit_effect(request).await
                };
                (completion, result)
            }));
            return;
        }
        if let Some(turn) = self.state.turn.as_mut() {
            turn.op = None;
        }
        // A maintenance completion resumes its parked actor phase. Stale
        // completions (cancelled/superseded turn)
        // already returned above; the actor stays single-orchestrator.
        if completion.kind == OpKind::Maintenance {
            let report = completion
                .maintenance
                .expect("a maintenance completion carries its engine report");
            self.continue_after_maintenance(report, op_tx).await;
            return;
        }
        if completion.kind == OpKind::Revalidate {
            self.continue_after_resource_revalidation(op_tx).await;
            return;
        }
        if completion.kind == OpKind::Materialize {
            let result = completion
                .materialization
                .expect("a materialize completion carries its preview result");
            let pending = self.state.materialization.take();
            match pending {
                Some(pending) => {
                    self.continue_model_operation_after_materialize(
                        pending.plan,
                        pending.foreground_budget,
                        result,
                        op_tx,
                    )
                    .await;
                }
                None => {
                    // The parked plan is gone (cancelled or superseded
                    // between the engine return and this completion):
                    // materialize is non-consuming, so dropping the preview
                    // is the whole rollback.
                }
            }
            return;
        }
        // GC and maintenance can resume a turn immediately on this stack.
        // Keep the much larger model/tool settlement frame off those paths.
        // Release the settlement future before polling another tool, model
        // decision or queued input. Boxing the future by itself still leaves
        // its poll frame on the worker stack during a nested await.
        let next = self
            .boxed_operation_outcome(completion, settled_effect, op_tx, proof_tx)
            .await;
        match next {
            AfterSettlement::Done => return,
            AfterSettlement::Advance => return self.advance_turn(op_tx).await,
            AfterSettlement::AdvanceThenDrain => self.advance_turn(op_tx).await,
            AfterSettlement::Drain => {}
            AfterSettlement::Review {
                content,
                response_state,
            } => {
                // A review can itself request another model decision.
                let handled = if self.autonomous_enabled() {
                    self.review_autonomous_final(&content, response_state.as_ref(), op_tx)
                        .await
                } else {
                    self.review_non_autonomous_reply_evidence(op_tx).await
                };
                if !handled {
                    self.finalize_turn(content, op_tx).await;
                }
            }
        }
        self.drain_queued_user_input(op_tx).await;
    }

    fn boxed_operation_outcome<'a>(
        &'a mut self,
        completion: OperationCompletion,
        settled_effect: Option<EffectCommitDisposition>,
        op_tx: &'a mpsc::Sender<OperationCompletion>,
        proof_tx: &'a mpsc::Sender<turn::DeferredProofRefresh>,
    ) -> std::pin::Pin<Box<impl std::future::Future<Output = AfterSettlement> + Send + 'a>> {
        Box::pin(self.settle_operation_outcome(completion, settled_effect, op_tx, proof_tx))
    }

    async fn settle_operation_outcome(
        &mut self,
        completion: OperationCompletion,
        settled_effect: Option<EffectCommitDisposition>,
        op_tx: &mpsc::Sender<OperationCompletion>,
        proof_tx: &mpsc::Sender<turn::DeferredProofRefresh>,
    ) -> AfterSettlement {
        let note_settlement_failed = completion.failed_note_settlement();
        let op_scope_id = completion.operation.scope_id;
        let context_ack = completion.context_ack;
        let model_role = completion.model_role.unwrap_or_default();
        match completion.operation.outcome {
            OperationOutcome::ModelOutput {
                content,
                tool_calls,
                usage,
                response_state,
            } => {
                let persistable_delta = self
                    .state
                    .turn
                    .as_ref()
                    .is_some_and(|turn| turn.turn_frame.has_persistable_tool_delta());
                let structurally_empty =
                    agent_contracts::completion_validity(&content, &tool_calls, &usage)
                        == ModelCompletionValidity::StructurallyEmpty
                        && !persistable_delta
                        && !response_state
                            .as_ref()
                            .is_some_and(|state| state.needs_continuation(&content));
                // QB (review Q2): the round's known cost settles BEFORE the
                // business-acceptance branch. A consumption-ACK failure (any
                // internal/consistency fault) still refuses the tool dispatch
                // and the unreliable result below, but the provider already
                // billed this call — the account keeps the reported counters
                // exactly once through the shared settlement channel.
                if !self
                    .settle_model_round_usage(completion.operation.operation_id, model_role, &usage)
                    .await
                {
                    return AfterSettlement::Done;
                }
                if self.is_research_operation(completion.operation.operation_id) {
                    if !self.yield_to_steering(0, op_tx).await {
                        Box::pin(self.accept_research_decision(
                            content,
                            tool_calls,
                            response_state,
                            completion.operation.operation_id,
                            &usage,
                        ))
                        .await;
                        return AfterSettlement::AdvanceThenDrain;
                    }
                    return AfterSettlement::Done;
                }
                if self
                    .settle_evidence_review(
                        completion.operation.operation_id,
                        &content,
                        &tool_calls,
                    )
                    .await
                {
                    if !self.yield_to_steering(0, op_tx).await {
                        return AfterSettlement::AdvanceThenDrain;
                    }
                    return AfterSettlement::Done;
                }
                let acknowledge_restored =
                    self.services.verified_file_context && context_ack.is_some();
                let acknowledge_search = self.services.search_scope && context_ack.is_some();
                let acknowledge_view = self.services.view_evidence() && context_ack.is_some();
                let read_windows = context_ack
                    .as_ref()
                    .filter(|_| {
                        self.services.read_together()
                            || self.services.view_evidence()
                            || self.services.read_balance()
                            || self.services.decision_notes()
                            || self.services.answer_review
                            || self.services.batch_gaps
                    })
                    .map(|ack| ack.file_body_windows.clone());
                if let Some(ack) = context_ack
                    && let Err(error) = self.core.acknowledge_context_consumption(ack).await
                {
                    let error = self.context_transition_failed(error);
                    let message = format!("failed to commit model context consumption: {error}");
                    let _ = self
                        .core
                        .emit_event(RuntimeEvent::Error {
                            message: message.clone(),
                        })
                        .await;
                    self.settle_failed_turn(RuntimeFailureClass::Runtime, false)
                        .await;
                    return AfterSettlement::Done;
                }
                if !structurally_empty {
                    if let Some(windows) = read_windows
                        && let Some(turn) = self.state.turn.as_mut()
                    {
                        if turn.view_usage.pressure.refill_operation.take()
                            == Some((
                                completion.operation.operation_id,
                                turn.execution.directive_revision,
                            ))
                        {
                            super::read_view::ReadCheck::remember_refill(turn, &windows);
                        }
                        if self.services.deliberate_guides() && self.services.range_views() {
                            turn.observe_reopened_page(&windows);
                        }
                        super::read_view::observe_plan(turn, &windows);
                        turn.view_usage
                            .pressure
                            .consumed(windows, turn.turn_frame.steps.len());
                        turn.acknowledge_background(completion.operation.operation_id);
                        turn.consume_review_focus(completion.operation.operation_id);
                        turn.consume_learning(completion.operation.operation_id);
                        if self.services.effort_profile().is_some() {
                            turn.project_recall.prior_parent_cache = super::research::parent_cache(
                                completion.operation.operation_id,
                                &usage,
                            )
                            .map(|(input, cached)| {
                                (turn.execution.directive_revision, input, cached)
                            });
                        }
                        if turn.project_recall.lesson_pending.take()
                            == Some(completion.operation.operation_id)
                        {
                            turn.project_recall.lesson_seen = true;
                        }
                    }
                    if acknowledge_view && let Some(turn) = self.state.turn.as_mut() {
                        turn.view_usage.acknowledged = true;
                    }
                    if acknowledge_search && let Some(turn) = self.state.turn.as_mut() {
                        turn.reply_evidence.acknowledge_write_search();
                    }
                    if acknowledge_restored && let Some(turn) = self.state.turn.as_mut() {
                        turn.reply_evidence
                            .acknowledge_restored(turn.execution.directive_revision);
                    }
                    if let Some(turn) = self.state.turn.as_mut()
                        && let Some(offer) = &mut turn.project_recall.verification_offer
                    {
                        offer.consumed(
                            completion.operation.operation_id,
                            turn.turn_frame.steps.len(),
                        );
                    }
                    self.settle_packed_evidence_review(completion.operation.operation_id);
                }
                if self.yield_to_steering(tool_calls.len(), op_tx).await {
                    return AfterSettlement::Done;
                }
                if structurally_empty {
                    let retries = self
                        .state
                        .turn
                        .as_ref()
                        .map(|turn| turn.structurally_empty_retries)
                        .unwrap_or(MAX_STRUCTURALLY_EMPTY_RETRIES);
                    if retries < MAX_STRUCTURALLY_EMPTY_RETRIES {
                        if let Some(turn) = self.state.turn.as_mut() {
                            turn.structurally_empty_retries =
                                turn.structurally_empty_retries.saturating_add(1);
                        }
                        return AfterSettlement::Advance;
                    }
                    let message = "provider returned a structurally empty completion (empty content, no tool calls, 0/0 usage); refusing to complete the turn".to_string();
                    let _ = self
                        .core
                        .emit_event(RuntimeEvent::Error {
                            message: message.clone(),
                        })
                        .await;
                    self.settle_failed_turn(RuntimeFailureClass::Model, false)
                        .await;
                    return AfterSettlement::Drain;
                }
                if let Some(turn) = self.state.turn.as_mut() {
                    turn.execution.settle_output_limit_recovery();
                }
                self.sync_model_output_recovery();
                let suite_reply = self
                    .state
                    .turn
                    .as_ref()
                    .is_some_and(|turn| turn.suite_reply_basis.is_some());
                let tool_calls = if suite_reply && !tool_calls.is_empty() {
                    if content.trim().is_empty() {
                        self.emit_input_consumed().await;
                        let _ = self
                            .core
                            .emit_warning(
                                "The test observation reply contained tool calls and no answer."
                                    .into(),
                            )
                            .await;
                        self.settle_failed_turn(RuntimeFailureClass::Model, false)
                            .await;
                        return AfterSettlement::Drain;
                    }
                    Vec::new()
                } else {
                    tool_calls
                };
                let completion_finalization = {
                    let readiness =
                        self.completion_readiness(CompletionIntent::ModelProposal, None);
                    self.state
                        .turn
                        .as_ref()
                        .and_then(|turn| turn.execution.completion_repair.as_ref())
                        .is_some_and(|record| record.finalizes_turn(&readiness))
                };
                if completion_finalization && !tool_calls.is_empty() {
                    // A terminal repair decision is an actual text-only
                    // protocol phase, not another advisory prompt. Never
                    // execute a provider-emitted action against the empty
                    // captured surface, and never turn that violation into
                    // another model/tool retry cycle.
                    let message = format!(
                        "completion repair finalization returned {} tool call(s); actions were refused and the repair turn was ended",
                        tool_calls.len()
                    );
                    let _ = self
                        .core
                        .emit_event(RuntimeEvent::Error {
                            message: message.clone(),
                        })
                        .await;
                    self.emit_input_consumed().await;
                    if let Err(error) = self.reconcile_model_decision_leases(&[]).await {
                        self.fail_round_preparation("tool_leases_reconciled_event", error)
                            .await;
                    } else if content.trim().is_empty() {
                        self.settle_failed_turn(RuntimeFailureClass::Model, false)
                            .await;
                    } else {
                        self.finalize_turn(content, op_tx).await;
                    }
                    return AfterSettlement::Drain;
                }
                if tool_calls.len() > MAX_MODEL_TOOL_CALLS_PER_ROUND {
                    if let Some(turn) = self.state.turn.as_mut() {
                        turn.action_batch = Some(TurnActionBatch::refused_before_dispatch(
                            turn.model_round,
                            tool_calls.len(),
                        ));
                    }
                    let message = format!(
                        "provider returned {} tool calls in one model round; hard safety limit is {}",
                        tool_calls.len(),
                        MAX_MODEL_TOOL_CALLS_PER_ROUND
                    );
                    let _ = self
                        .core
                        .emit_event(RuntimeEvent::Error {
                            message: message.clone(),
                        })
                        .await;
                    self.settle_failed_turn(RuntimeFailureClass::Model, false)
                        .await;
                    return AfterSettlement::Drain;
                }
                self.emit_input_consumed().await;
                // The successful decision consumed the previous batch's
                // result-delivery leases. Tools selected by this decision
                // renew those leases. Explicitly loaded tools that have not
                // yet been called remain a directive-local cohort; using the
                // exact tool consumes that pending-load root.
                if let Err(error) = self.reconcile_model_decision_leases(&tool_calls).await {
                    self.fail_round_preparation("tool_leases_reconciled_event", error)
                        .await;
                    return AfterSettlement::Drain;
                }
                let commentary_continuation = tool_calls.is_empty()
                    && response_state
                        .as_ref()
                        .is_some_and(|state| state.needs_continuation(&content))
                    && self
                        .state
                        .turn
                        .as_ref()
                        .is_some_and(|turn| turn.model_round < self.decision_round_limit());
                if commentary_continuation {
                    if let Some(turn) = self.state.turn.as_mut() {
                        turn.turn_frame
                            .push_model_response(content, tool_calls, response_state);
                    }
                    AfterSettlement::AdvanceThenDrain
                } else if tool_calls.is_empty() {
                    AfterSettlement::Review {
                        content,
                        response_state,
                    }
                } else {
                    if let Some(turn) = self.state.turn.as_mut() {
                        turn.action_batch =
                            Some(TurnActionBatch::new(turn.model_round, tool_calls.len()));
                        turn.turn_frame.push_model_response(
                            content,
                            tool_calls.clone(),
                            response_state,
                        );
                        turn.pending_tools.extend(tool_calls);
                    }
                    AfterSettlement::AdvanceThenDrain
                }
            }
            OperationOutcome::ToolOutput(output) => {
                // A dispatcher/preparation cleanup failure reaches Runtime as
                // a value so the current turn can report the truth. Replace
                // that generic error with the same conservative settlement
                // envelope used by commit failures before it enters the turn
                // frame or ToolFinished event.
                let output = match completion.recovery_required.as_deref() {
                    Some(reason) => execution_cleanup_recovery_output(output, reason),
                    None => output,
                };
                // The actor's current-turn/generation fence passed. Core now
                // validates the run identity and Core-issued lease itself
                // before committing; Runtime cannot bypass that check by
                // obtaining an EffectAuthority object.
                let staged_note = self
                    .state
                    .turn
                    .as_mut()
                    .and_then(|turn| turn.staged_project_revision.take())
                    .filter(|(id, _)| *id == completion.operation.operation_id);
                let output = match settled_effect {
                    Some(result) => match result {
                        EffectCommitDisposition::Receipt {
                            receipt,
                            ack_debt: Some(debt),
                        } => {
                            // The receipt already happened (an applied effect
                            // is never rolled back), but its typed settlement
                            // was not durably acknowledged. Surface the debt
                            // and fence later mutation until the broker
                            // journal is reconciled.
                            self.require_effect_recovery(format!(
                                "effect {} acknowledged as {} but the broker acknowledgement is unresolved: {}",
                                debt.effect_id,
                                debt.settlement.label(),
                                debt.error
                            ))
                            .await;
                            let _ = self
                                .core
                                .emit_event(RuntimeEvent::EffectAckDebt { debt: debt.clone() })
                                .await;
                            self.record_ack_debt(debt.clone());
                            match &receipt {
                                EffectReceipt::NotApplied { error } => unsettled_effect_output(
                                    output,
                                    "not_applied_ack_debt_recovery_required",
                                    "effect was not applied, but its acknowledgement is unresolved",
                                    "the change was not applied, but the effect settlement could not be durably acknowledged; recovery is required before another mutation",
                                    &format!("{error}; ack debt: {}", debt.error),
                                    true,
                                ),
                                EffectReceipt::Applied { .. } => unsettled_effect_output(
                                    output,
                                    "applied_ack_debt_recovery_required",
                                    "effect applied but its acknowledgement is unresolved",
                                    "the change WAS applied, but the effect settlement could not be durably acknowledged; recovery is required before another mutation",
                                    &format!("ack debt: {}", debt.error),
                                    false,
                                ),
                                EffectReceipt::Unknown { error } => unsettled_effect_output(
                                    output,
                                    "unknown_ack_debt_recovery_required",
                                    "effect state unknown and its acknowledgement is unresolved",
                                    "the change may or may not have been applied, and the effect settlement could not be durably acknowledged; do not retry blindly, and recover before another mutation",
                                    &format!("{error}; ack debt: {}", debt.error),
                                    false,
                                ),
                            }
                        }
                        EffectCommitDisposition::Receipt {
                            receipt:
                                EffectReceipt::Applied {
                                    durability: EffectDurability::Durable,
                                    ..
                                },
                            ack_debt: None,
                        } => {
                            self.refresh_runtime_fact_markers();
                            self.accrue_checkpoint_debt(
                                crate::checkpoint::CheckpointDebtReason::DurableWorkspaceMutation,
                            );
                            if let Some((_, note)) = staged_note {
                                self.install_task_note(&note);
                                self.accrue_checkpoint_debt(
                                    crate::checkpoint::CheckpointDebtReason::TaskNotesChanged,
                                );
                            }
                            let mut output = output;
                            if let Some(mut facts) = output.native_execution_facts() {
                                facts.confirm_file_bodies_committed();
                                output.set_native_execution_facts(facts);
                            }
                            output
                        }
                        EffectCommitDisposition::Receipt {
                            receipt: EffectReceipt::NotApplied { error },
                            ack_debt: None,
                        } => not_applied_effect_output(output, &error),
                        EffectCommitDisposition::Receipt {
                            receipt:
                                EffectReceipt::Applied {
                                    durability: EffectDurability::DurabilityFailed(error),
                                    ..
                                },
                            ack_debt: None,
                        } => {
                            // At least one side effect landed, but the
                            // operation is not durably complete (a journal
                            // failure or a partial sequential composite).
                            // Keep this turn alive long enough to tell the
                            // model the truth, while fencing every later
                            // ordinary mutation behind a known-good restore.
                            self.require_effect_recovery(format!(
                                "effect applied but recovery is required: {error}"
                            ))
                            .await;
                            unsettled_effect_output(
                                output,
                                "applied_recovery_required",
                                "effect applied but recovery is required",
                                "at least one change WAS applied, but the effect operation did not complete durably; recovery is required before another mutation",
                                &error,
                                false,
                            )
                        }
                        EffectCommitDisposition::Receipt {
                            receipt: EffectReceipt::Unknown { error },
                            ack_debt: None,
                        } => {
                            // Retrying or accepting another mutation would
                            // build on a world whose state is unknowable.
                            // The current turn still receives this honest
                            // result and may explain it to the user.
                            self.require_effect_recovery(format!(
                                "effect applied state unknown; recovery is required: {error}"
                            ))
                            .await;
                            unsettled_effect_output(
                                output,
                                "unknown_recovery_required",
                                "effect applied state unknown",
                                "the change may or may not have been applied; do not retry blindly, and recover before another mutation",
                                &error,
                                false,
                            )
                        }
                        EffectCommitDisposition::AuthorityRecordFailed { receipt, error } => {
                            self.require_effect_recovery(format!(
                                "effect authority record failed after receipt {receipt:?}: {error}"
                            ))
                            .await;
                            match receipt {
                                EffectReceipt::NotApplied {
                                    error: effect_error,
                                } => unsettled_effect_output(
                                    output,
                                    "not_applied_cleanup_recovery_required",
                                    "effect was not applied, but recovery is required",
                                    "the change was not applied, but prepared-effect cleanup or its authority terminal could not be confirmed; recovery is required before another mutation",
                                    &format!("{effect_error}; settlement error: {error}"),
                                    true,
                                ),
                                EffectReceipt::Applied { .. } => unsettled_effect_output(
                                    output,
                                    "applied_authority_recovery_required",
                                    "effect applied but authority recovery is required",
                                    "the change WAS applied, but Core could not record the terminal operation state; recovery is required before another mutation",
                                    &error,
                                    false,
                                ),
                                EffectReceipt::Unknown {
                                    error: effect_error,
                                } => unsettled_effect_output(
                                    output,
                                    "unknown_authority_recovery_required",
                                    "effect state unknown",
                                    "the change may or may not have been applied, and Core could not record the terminal operation state; do not retry blindly, and recover before another mutation",
                                    &format!("{effect_error}; authority record error: {error}"),
                                    false,
                                ),
                            }
                        }
                        EffectCommitDisposition::Rejected(rejection) => {
                            let detail = match rejection {
                                EffectCommitRejection::ForeignRun => {
                                    "the staged effect belonged to a different runtime run"
                                }
                                EffectCommitRejection::StaleEpoch => {
                                    "the operation authority epoch was stale when Core checked the commit"
                                }
                                EffectCommitRejection::MissingLease => {
                                    "the staged effect had no authorization lease"
                                }
                                EffectCommitRejection::InvalidLease => {
                                    "the authorization lease expired or did not match this operation generation"
                                }
                                EffectCommitRejection::InvalidOperation => {
                                    "Core rejected the operation or prepared-effect identity"
                                }
                                EffectCommitRejection::ActualExceedsApproved => {
                                    "the prepared effect reported a workspace write to a path the approved intent never named"
                                }
                                EffectCommitRejection::BrokerUnavailable => {
                                    "the effect broker could not reserve the approved effect before dispatch; nothing was applied"
                                }
                                EffectCommitRejection::BindingRevoked => {
                                    "the tool's admitted authority binding was revoked or replaced after this lease was issued; nothing was applied"
                                }
                            };
                            unsettled_effect_output(
                                output,
                                "rejected",
                                "effect authorization rejected before commit",
                                "the change was not applied because Core rejected its commit authority",
                                detail,
                                true,
                            )
                        }
                    },
                    None => output,
                };
                // Last-line invariant guard: untrusted capability/process
                // outputs and context fetches must never enter the turn
                // frame, context engine or event stream unbounded. Normal
                // tools spill before this point; this guard makes a
                // producer contract violation safe and visible.
                let mut output = output;
                if let Some(turn) = &self.state.turn
                    && let Some(call) = latest_matching_tool_call(&turn.turn_frame, &output)
                {
                    if let Some(feedback) = super::note_outcomes::length_feedback(
                        turn,
                        call,
                        &output,
                        self.services.decision_checks,
                    ) {
                        output.model_content = feedback;
                    } else if let Some(hint) = turn.execution.patch_argument_example(&output, call)
                    {
                        output.model_content.push_str(&hint);
                    }
                }
                let mut output = bound_tool_output(output);
                if self
                    .state
                    .turn
                    .as_ref()
                    .is_some_and(|turn| turn.reply_evidence.is_source_refresh_call(&output.call_id))
                    && output.tool_name == "fs.read"
                    && let Some(metadata) = output.metadata.as_object_mut()
                {
                    metadata.insert("runtime_source_refresh".into(), serde_json::json!(true));
                }
                if output.tool_name == "search.grep"
                    && self.state.turn.as_ref().is_some_and(|turn| {
                        turn.reply_evidence.is_search_refresh_call(&output.call_id)
                    })
                    && let Some(metadata) = output.metadata.as_object_mut()
                {
                    metadata.insert("runtime_search_refresh".into(), serde_json::json!(true));
                }
                let settled_attribution = self.settled_execution_attribution(
                    completion.attribution.as_ref(),
                    completion.verification_call.as_ref(),
                    &mut output,
                );
                self.stamp_fs_read_motive(&mut output).await;
                // Terminalize the accepted value while the operation's
                // admission generation is still current: an applied runtime
                // directive below may advance the authority epoch (an
                // accepted `task.manage` anchor CAS does), and recording
                // afterwards would make this very operation stale and
                // raise a false recovery fence.
                if completion.value_completion_pending
                    && let Some(argument_digest) = completion.argument_digest
                    && let Err(error) = self.core.finish_value_operation(
                        completion.operation.operation_id,
                        argument_digest,
                        completion.operation.generation,
                    )
                {
                    self.require_effect_recovery(format!(
                        "Core could not record accepted tool value completion: {error}"
                    ))
                    .await;
                }
                // Execute the tool's runtime directive now, as part of the
                // operation commit — not at turn end — so a context control
                // request takes effect before the next model round. A task
                // progress proposal additionally writes its CAS outcome back
                // into the model-visible result.
                let mut answer_submitted = false;
                let mut final_audit_failed = false;
                if let Some(directive) = completion.directive {
                    if self.state.recovery_required {
                        output = execution_cleanup_recovery_output(
                            output,
                            "runtime directive was not applied while recovery is required",
                        );
                    } else {
                        match directive {
                            RuntimeDirective::AdjustReadView => {
                                self.accept_read_view(
                                    &mut output,
                                    completion.tool_identity.as_ref(),
                                );
                            }
                            RuntimeDirective::TaskNotes(_) => {
                                task_notes::refuse_note_request(
                                    &mut output,
                                    AgentError::InvalidRequest(
                                        "task note operation did not use its admitted route".into(),
                                    ),
                                );
                            }
                            RuntimeDirective::ProjectMemory(_) => project_memory::refuse(
                                &mut output,
                                AgentError::InvalidRequest(
                                    "project memory operation did not use its authorized route"
                                        .into(),
                                ),
                            ),
                            RuntimeDirective::RequestResearch(request) => {
                                self.accept_research_request(
                                    &mut output,
                                    completion.tool_identity.as_ref(),
                                    request,
                                );
                            }
                            RuntimeDirective::CounterexampleReview(observation) => {
                                self.accept_counterexample_review(
                                    &mut output,
                                    completion.tool_identity.as_ref(),
                                    observation,
                                );
                            }
                            RuntimeDirective::ReviewFile(request) => {
                                self.accept_file_review_request(
                                    &mut output,
                                    completion.tool_identity.as_ref(),
                                    request,
                                );
                            }
                            RuntimeDirective::UpdateTaskProgress(proposal) => {
                                self.apply_task_progress_proposal(
                                    &mut output,
                                    proposal,
                                    false,
                                    completion.tool_identity.as_ref(),
                                )
                                .await;
                            }
                            RuntimeDirective::ReportExecutionDisposition {
                                base_anchor_revision,
                                report,
                            } => {
                                answer_submitted = self
                                    .apply_execution_disposition(
                                        &mut output,
                                        base_anchor_revision,
                                        *report,
                                        completion.tool_identity.as_ref(),
                                    )
                                    .await;
                                final_audit_failed = self.state.recovery_required;
                            }
                            RuntimeDirective::CompleteTask(proposal) => {
                                self.apply_completion_proposal(&mut output, proposal, proof_tx)
                                    .await;
                            }
                            other => self.execute_directive(other).await,
                        }
                    }
                }
                let disposition = settled_tool_disposition(&output, completion.disposition);
                if self.services.follow_fields {
                    self.observe_focus_read(
                        &output,
                        completion.tool_identity.as_ref(),
                        disposition == ToolResultDisposition::PersistObservation,
                    );
                }
                if output.tool_name == "fs.read" {
                    // Only this runtime may attach a selection receipt. A
                    // producer's fields cannot install a view or a status.
                    if let Some(meta) = output.metadata.as_object_mut() {
                        meta.remove("read_view");
                        meta.remove("read_range_view");
                        meta.remove("keep_lines_status");
                    }
                    if output.ok
                        && !self.state.recovery_required
                        && disposition == ToolResultDisposition::PersistObservation
                        && self.services.read_together()
                    {
                        self.accept_read_lines(&mut output, completion.tool_identity.as_ref());
                    }
                }
                if output.ok
                    && matches!(
                        output.tool_name.as_str(),
                        "shell.exec" | "process.run" | "verify.run"
                    )
                {
                    self.refresh_runtime_fact_markers();
                    if output.tool_name == "verify.run" {
                        self.accrue_checkpoint_debt(
                            crate::checkpoint::CheckpointDebtReason::VerificationChanged,
                        );
                    }
                }
                // Successful semantic observations heat related context
                // before the next model round. Failed execution results
                // stay on the TurnFrame only.
                if output.heats_working_set() {
                    // CTX-8 接线 (R3-08): under store backpressure the
                    // working-set heat signal is skipped (best-effort by
                    // contract) — the result still enters the frame, so
                    // delivery never depends on the failing store.
                    if !self.store_backpressure_active() {
                        let _ = self
                            .services
                            .context_ingest(ContextIngress::WorkingSetSignal {
                                resources: output.resource_touches(),
                                content: String::new(),
                            })
                            .await;
                    }
                }
                if let Some(turn) = self.state.turn.as_mut() {
                    let facts = self.services.tools().execution_facts(&output);
                    turn.turn_frame.push_tool_result_with(
                        output.clone(),
                        op_scope_id,
                        disposition,
                        facts,
                    );
                    // Exactly-once close scheduling: this result's frame is
                    // consumed by the next model request, so its context
                    // scope closes at that boundary — never scanned again.
                    if let Some(scope_id) = op_scope_id {
                        turn.pending_scope_closes.push_back(scope_id);
                    }
                }
                self.record_action_result(
                    &output,
                    disposition,
                    if output.metadata["code"] == agent_core::VERIFICATION_PRELAUNCH_UNCONFIRMED {
                        ActionDispatch::Refused
                    } else {
                        ActionDispatch::Spawned
                    },
                    settled_attribution
                        .as_ref()
                        .map(RuntimeExecutionAttribution::reusable_verification),
                );
                self.update_result_delivery_from_catalog_control(&output);
                let facts = self.services.tools().execution_facts(&output);
                let frontier = self.observe_persistable_tool(
                    &output,
                    disposition,
                    completion
                        .argument_digest
                        .as_ref()
                        .map(|digest| digest.to_string())
                        .unwrap_or_default()
                        .as_str(),
                    &facts,
                    settled_attribution.as_ref(),
                );
                self.observe_completion_repair_action(&output);
                if output.failure_class() == Some(agent_contracts::ToolFailureClass::ApprovalDenied)
                    && let Some(reason) = output.metadata.get("approval_denial")
                    && let Ok(agent_contracts::ApprovalDenialReason::GrantExhausted {
                        grant_id,
                        ..
                    }) = serde_json::from_value(reason.clone())
                    && let Some(turn) = self.state.turn.as_mut()
                {
                    let count = turn.exhausted_grant_denials.entry(grant_id).or_default();
                    *count = count.saturating_add(1);
                }
                // remember deterministic edit refusals so an
                // identical retry can be refused without dispatch.
                if let Some(digest) = completion.argument_digest
                    && let Some(turn) = self.state.turn.as_mut()
                {
                    turn.record_edit_attempt(&output, &digest);
                    // 程序解析失败同样入账（可证等价域才收）。
                    turn.record_launch_failure(&output, &digest);
                }
                // 正文入当轮缓存（含失效规则）。
                if let Some(turn) = self.state.turn.as_mut() {
                    turn.record_protocol_body(&output);
                }
                if disposition == ToolResultDisposition::PersistObservation
                    && output.tool_name == "fs.read"
                    && output.ok
                {
                    self.retain_read_window(&output, &facts).await;
                }
                // A typed `parent_path_not_found` with an exact next
                // directory proves the recovery contract requires topology
                // mutation. Surface the host-owned `fs.mkdir` for exactly
                // the next decision; unrelated missing reads (no
                // `next_directory`) and non-mutating producers never
                // qualify. The host switch gates the whole candidate: off
                // (the shipped baseline) means no derived request ever
                // enters turn state, so the surface never changes.
                if self.services.recovery_surface()
                    && let Some(request) = derive_recovery_surface_request(&output)
                    && let Some(turn) = self.state.turn.as_mut()
                {
                    turn.recovery_surface_request = Some(request);
                }
                let facts = output
                    .native_execution_facts()
                    .map(agent_contracts::ExecutionFactsEnvelope::new);
                let finished = self
                    .core
                    .emit_event(RuntimeEvent::ToolFinished { output, facts })
                    .await;
                if let Err(error) = finished
                    && answer_submitted
                {
                    self.require_effect_recovery(format!(
                        "final answer tool receipt could not be recorded: {error}"
                    ))
                    .await;
                    final_audit_failed = true;
                }
                // Publish the failed tool receipt, then settle the input and
                // batch. RecoveryRequired alone does not stop advance_turn.
                // An ordinary revision conflict can still return to the model.
                if final_audit_failed || note_settlement_failed {
                    if let Err(error) = self.close_tool_frames().await {
                        let _ = self
                            .core
                            .emit_warning(crate::output::bound_error_message(error.to_string()))
                            .await;
                    }
                    self.settle_failed_turn(RuntimeFailureClass::Runtime, false)
                        .await;
                    return AfterSettlement::Done;
                }
                self.report_frontier(frontier).await;
                if let Some(reason) = self.state.commit_interrupt.take() {
                    self.retain_steered_prefix();
                    self.safe_point_resume_commit().await;
                    if let Err(error) = self.cancel_turn(reason, None).await {
                        self.require_effect_recovery(error.to_string()).await;
                    }
                    return AfterSettlement::Drain;
                }
                if self.yield_to_steering(0, op_tx).await {
                    return AfterSettlement::Done;
                }
                // LONG-TASK SAFE POINT: the batch is terminally settled and
                // nothing is in flight; accrued debt now installs the
                // bounded resume and schedules one atomic write before the
                // next model decision.
                self.safe_point_resume_commit().await;
                // Advisory consult on the freshly observed batch (default
                // off): spends a spent lease, may offer a fresh one.
                self.settle_completion_opportunity().await;
                if let Some(summary) = self.terminal_completion_summary() {
                    self.finalize_terminal_completion(summary, op_tx).await;
                    return AfterSettlement::Drain;
                }
                if let Some(reason) = self.completion_gate_refusal() {
                    // The proposal exists but the acceptance gate refuses:
                    // surface it once per turn and return the decision to
                    // the model instead of committing.
                    let turn_id = self.state.turn.as_ref().map(|turn| turn.turn_id);
                    if self.state.completion_refusal_surfaced_for != turn_id {
                        let _ = self
                            .core
                            .emit_warning(format!("completion gate refused: {reason}"))
                            .await;
                        self.state.completion_refusal_surfaced_for = turn_id;
                        self.refuse_completion_opportunity(reason).await;
                    }
                }
                AfterSettlement::AdvanceThenDrain
            }
            OperationOutcome::Failed {
                class,
                retryable,
                message,
                usage,
                ..
            } => {
                let failed_research = self.is_research_operation(completion.operation.operation_id);
                if failed_research {
                    let operation_id = completion.operation.operation_id;
                    let covered_usage = usage.as_ref().filter(|usage| usage.covers_dispatch());
                    if let Some(usage) = covered_usage {
                        if !self
                            .settle_model_round_usage(operation_id, model_role, usage)
                            .await
                        {
                            Box::pin(self.finish_failed_research(operation_id, class, None)).await;
                            return AfterSettlement::Done;
                        }
                        Box::pin(self.finish_failed_research(operation_id, class, Some(usage)))
                            .await;
                        let _ = self
                            .core
                            .emit_warning(
                                "Read-only research could not produce an advisory report.".into(),
                            )
                            .await;
                        return AfterSettlement::AdvanceThenDrain;
                    }
                    Box::pin(self.finish_failed_research(operation_id, class, None)).await;
                }
                if self.is_evidence_review_operation(completion.operation.operation_id) {
                    self.settle_failed_evidence_review(
                        completion.operation.operation_id,
                        model_role,
                        message,
                        usage,
                        op_tx,
                    )
                    .await;
                    return AfterSettlement::Done;
                }
                use crate::execution::ModelOutputRejection;
                let rejected_output = if failed_research {
                    None
                } else if completion.kind == OpKind::Model
                    && class == RuntimeFailureClass::ModelOutputLimit
                {
                    Some(ModelOutputRejection::OutputLimit)
                } else if completion.malformed_model_tool_call
                    && usage.as_ref().is_some_and(|usage| {
                        usage.covers_dispatch()
                            && usage.attempt_accounting.as_ref().is_none_or(|trace| {
                                trace.operation_id == completion.operation.operation_id
                            })
                    })
                {
                    Some(ModelOutputRejection::MalformedToolCall)
                } else {
                    None
                };
                if rejected_output.is_none() {
                    let _ = self
                        .core
                        .emit_event(RuntimeEvent::Failure {
                            class,
                            retryable,
                            message: message.clone(),
                        })
                        .await;
                }
                // COST-1 (E05.1)/COST-7 (R3-12): a failed MODEL round is
                // still a real cost. When the typed failure carries usage
                // the provider already reported, the account keeps the REAL
                // counters under their honest identity; only a failure with
                // no usable evidence carries the explicit unknown row. A
                // usage-less failure is never read as a zero.
                if completion.kind == OpKind::Model {
                    let usage = usage
                        .filter(|usage| {
                            usage.has_any_reported() || usage.attempt_accounting.is_some()
                        })
                        .unwrap_or_default();
                    let settled = usage.has_any_reported() || usage.attempt_accounting.is_some();
                    if let Err(error) = self
                        .record_model_usage(
                            completion.operation.operation_id,
                            model_role,
                            &usage,
                            settled,
                        )
                        .await
                    {
                        self.fail_round_preparation("model_usage_settled_event", error)
                            .await;
                        return AfterSettlement::Done;
                    }
                }
                let retry_transport = if !failed_research
                    && completion.kind == OpKind::Model
                    && class.is_provider_transport()
                    && retryable
                {
                    match self.reserve_autonomous_transport_recovery().await {
                        Ok(reserved) => reserved,
                        Err(error) => {
                            self.fail_round_preparation("autonomous_transport_budget", error)
                                .await;
                            return AfterSettlement::Done;
                        }
                    }
                } else {
                    false
                };
                if retry_transport {
                    if let Err(error)=self.core.emit_event(RuntimeEvent::Warning {
                        message:"Runtime reserved a bounded fresh decision after a rejected model transport response. The same Task and original directive continue; prior unknown usage remains charged and rejected partial tool calls are not dispatched.".into(),
                    }).await {
                        self.fail_round_preparation("model_transport_recovery",error).await;
                    } else {
                        return AfterSettlement::AdvanceThenDrain;
                    }
                    return AfterSettlement::Drain;
                }
                if let Some(rejection) = rejected_output {
                    let limit = self.decision_round_limit();
                    let allowed = !self.state.recovery_required
                        && self.state.pending_tool_cleanup.is_none()
                        && self.state.unresolved_ack_debts.is_empty()
                        && matches!(
                            self.core.recovery_status(),
                            agent_contracts::AuthorityRecoveryStatus::Ready
                        );
                    let recovered =
                        allowed
                            && self.state.turn.as_mut().is_some_and(|turn| {
                                turn.model_round < limit
                                    && turn.pending_tools.is_empty()
                                    && turn.execution.autonomous_budget.as_ref().is_none_or(
                                        |budget| {
                                            now_ms() < budget.deadline_ms
                                                && budget.decisions_used < budget.decision_limit
                                        },
                                    )
                                    && turn.execution.reserve_model_output_recovery(rejection)
                            });
                    if recovered {
                        self.sync_model_output_recovery();
                        // The failed response was not accepted as a decision;
                        // its tool deltas never enter the dispatch queue. Make
                        // a fresh, budgeted model decision with host feedback.
                        let warning = match rejection {
                            ModelOutputRejection::OutputLimit => {
                                "Model output allowance exhausted; Runtime continues with bounded smaller-output guidance in the same task. Prior usage and unknown reservations remain charged."
                            }
                            ModelOutputRejection::MalformedToolCall => {
                                "Malformed model tool arguments were rejected before dispatch. Usage is settled. Runtime reserved a fresh decision within the same task budget."
                            }
                        };
                        if let Err(error) = self.core.emit_warning(warning.into()).await {
                            self.fail_round_preparation("model_output_recovery", error)
                                .await;
                        } else {
                            return AfterSettlement::AdvanceThenDrain;
                        }
                        return AfterSettlement::Drain;
                    }
                    let _ = self
                        .core
                        .emit_event(RuntimeEvent::Failure {
                            class,
                            retryable,
                            message,
                        })
                        .await;
                }
                // Provider failure, not runtime corruption: settle the
                // applied input and drop the turn without fencing. Model
                // failures additionally publish a durable lifecycle terminal
                // so headless/TUI consumers do not wait for a timeout.
                if completion.kind == OpKind::Model {
                    self.settle_failed_turn(class, retryable).await;
                } else {
                    self.settle_aborted_turn().await;
                }
                AfterSettlement::Drain
            }
            OperationOutcome::Cancelled { known_usage } => {
                // W4 (V7): the cancellation classification, safety barrier
                // and generational fencing all still run below — known cost
                // is settled BEFORE the barrier so the real counters land
                // under their honest identity instead of the barrier's
                // unknown row. `cancel_turn` respects the usage fence, so
                // no second row appears for the same operation.
                if completion.kind == OpKind::Model
                    && let Some(usage) = known_usage.filter(|usage| {
                        usage.has_any_reported() || usage.attempt_accounting.is_some()
                    })
                    && let Err(error) = self
                        .record_model_usage(
                            completion.operation.operation_id,
                            model_role,
                            &usage,
                            true,
                        )
                        .await
                {
                    self.require_effect_recovery(format!(
                        "cancelled reported usage audit failed: {error}"
                    ))
                    .await;
                }
                if let Err(error) = self
                    .cancel_turn(
                        TurnCancellationReason::OperationCancelled,
                        Some(completion.operation.operation_id),
                    )
                    .await
                {
                    self.state.recovery_required = true;
                    let _ = self
                        .core
                        .emit_event(RuntimeEvent::Error {
                            message: crate::output::bound_error_message(format!(
                                "operation cancellation could not reach its durable barrier: {error}"
                            )),
                        })
                        .await;
                    let _ = self.core.emit_event(RuntimeEvent::RecoveryRequired).await;
                }
                AfterSettlement::Drain
            }
            OperationOutcome::Completed => {
                self.state.turn = None;
                AfterSettlement::Drain
            }
        }
    }

    /// Classify this `fs.read` against engine residency + resource facts
    /// and stamp the E2E motive onto the output before it is journaled.
    async fn stamp_fs_read_motive(&self, output: &mut ToolOutput) {
        if output.tool_name != "fs.read" || !output.ok {
            return;
        }
        let Some(raw_path) = output
            .metadata
            .get("path")
            .and_then(serde_json::Value::as_str)
        else {
            return;
        };
        if !agent_contracts::resource_path_has_exact_identity(raw_path) {
            return;
        }
        let Some(touch) = output.resource_touches().into_iter().next() else {
            return;
        };
        if touch.path.is_empty() {
            return;
        }
        let residency = self
            .services
            .context_fs_read_residency_for(
                raw_path,
                touch.revision.as_deref(),
                output.file_line_range(),
            )
            .await
            .unwrap_or(FsRereadClass::FirstRead);
        let prior = self.projected_resource_fact(&touch.path);
        let prior_protocol_exposure = self.state.turn.as_ref().is_some_and(|turn| {
            crate::execution::prior_protocol_exposure_covers(&turn.turn_frame, output)
        });
        let motive = if prior_protocol_exposure {
            crate::execution::classify_fs_read_motive_with_protocol_exposure(
                residency,
                prior.as_ref(),
                touch.revision.as_deref(),
                true,
            )
        } else {
            crate::execution::classify_fs_read_motive(
                residency,
                prior.as_ref(),
                touch.revision.as_deref(),
            )
        };
        crate::execution::stamp_fs_read_motive(output, motive);
    }

    fn projected_resource_fact(&self, path: &str) -> Option<crate::execution::ResourceFact> {
        if let Some(turn) = self.state.turn.as_ref() {
            return turn.execution.fact_for(path).cloned();
        }
        let task_id = self.state.task_id?;
        let task = self.state.tasks.get(task_id)?;
        task.resume.fact_for(path).cloned()
    }

    fn settle_failed_evidence_review<'a>(
        &'a mut self,
        operation_id: OperationId,
        model_role: agent_contracts::ModelCallRole,
        message: String,
        usage: Option<agent_contracts::ModelUsage>,
        op_tx: &'a mpsc::Sender<OperationCompletion>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            if let Some(usage) = usage.as_ref().filter(|usage| usage.covers_dispatch()) {
                if !self
                    .settle_model_round_usage(operation_id, model_role, usage)
                    .await
                {
                    return;
                }
            } else {
                let filtered_usage = usage
                    .filter(|usage| usage.has_any_reported() || usage.attempt_accounting.is_some())
                    .unwrap_or_default();
                let settled = filtered_usage.has_any_reported()
                    || filtered_usage.attempt_accounting.is_some();
                if let Err(error) = self
                    .record_model_usage(operation_id, model_role, &filtered_usage, settled)
                    .await
                {
                    self.fail_round_preparation("model_usage_settled_event", error)
                        .await;
                    return;
                }
            }
            let _ = self
                .core
                .emit_warning(format!(
                    "Independent evidence review could not produce a report ({message}). The parent still has the original verification receipt."
                ))
                .await;
            if !self.yield_to_steering(0, op_tx).await {
                self.advance_turn(op_tx).await;
                self.drain_queued_user_input(op_tx).await;
            }
        })
    }

    pub(super) fn observe_persistable_tool(
        &mut self,
        output: &ToolOutput,
        disposition: ToolResultDisposition,
        argument_digest: &str,
        facts: &agent_contracts::ToolExecutionFacts,
        attribution: Option<&RuntimeExecutionAttribution>,
    ) -> Option<crate::execution::FrontierObservation> {
        if disposition != ToolResultDisposition::PersistObservation {
            return None;
        }
        let task_id = self.state.task_id?;
        let task = self.state.tasks.get(task_id)?;
        if task.status == crate::task::TaskStatus::Completed {
            return None;
        }
        let anchor_revision = self
            .state
            .tasks
            .get(task_id)
            .map(|task| task.anchor.revision)
            .unwrap_or(0);
        let context = attribution.and_then(|attribution| attribution.validation.as_ref());
        let pinned_instance = (output.tool_name == "process.session")
            .then(|| {
                let id = facts.process_session_id()?;
                self.state
                    .turn
                    .as_ref()?
                    .execution
                    .runtime_instances
                    .iter()
                    .find(|instance| {
                        instance.session_id == *id
                            && Some(&instance.invocation) == facts.invocation()
                    })
                    .and_then(|instance| instance.check.clone())
            })
            .flatten();
        let check = context
            .and_then(|context| context.check.clone())
            .filter(|check| facts.validation_check_id() == Some(check.id.as_str()))
            .or(pinned_instance);
        let active_check = check.as_ref().is_some_and(|check| {
            task.anchor.validation_checks.iter().any(|active| {
                agent_contracts::validation_check_definition(active)
                    == agent_contracts::validation_check_definition(check)
            })
        });
        let turn = self.state.turn.as_mut()?;
        let check_sources = context
            .map(|context| context.sources.clone())
            .unwrap_or_default();
        let turn_number = turn.model_round as u64;
        // Record only a settled model tool call. Restoring a read, a
        // dispatcher error, or deserializing a note is never a write receipt.
        if self.services.handoff_reserve {
            turn.execution
                .observe_document_sources(&turn.turn_frame, output, argument_digest);
        }
        if self.services.handoff_reserve
            || self.services.delivery_state
            || self.services.search_scope
        {
            turn.execution.remember_task_write(output);
        }
        if self.services.view_evidence() {
            super::view_evidence::observe_write(turn, output, argument_digest);
        }
        if self.services.search_scope {
            turn.reply_evidence.bind_write_search(
                output,
                &turn.turn_frame.user_message,
                turn.execution.directive_revision,
            );
        }
        let observation = match attribution {
            Some(attribution) => turn.execution.observe_tool_attributed(
                output,
                anchor_revision,
                turn_number,
                argument_digest,
                attribution,
            ),
            // Without pre-dispatch attribution the dispatcher-lane facts
            // are the trusted verification source, with the legacy
            // metadata read as per-value fallback.
            None => turn.execution.observe_tool_facts(
                output,
                anchor_revision,
                turn_number,
                argument_digest,
                facts,
            ),
        };
        if let Some(check) = check {
            turn.execution.associate_validation_check_pinned(
                &check,
                output,
                check_sources,
                context.and_then(|context| context.runtime_target.clone()),
            );
            if active_check {
                turn.execution
                    .select_repair_check(&check, output, argument_digest);
            }
        }
        if !observation.verification_pass_events.is_empty() {
            turn.execution.record_verified_output_progress();
            self.sync_model_output_recovery();
        }
        Some(observation)
    }

    /// A successful catalog load happens after the model decision that
    /// requested it, so the target was not yet present in that decision's
    /// exact call roots. Keep it pending until the model calls that exact
    /// tool, explicitly unloads it, or ends the directive. The separate
    /// directive cohort keeps an explicitly loaded tool available across
    /// intervening read/edit decisions, while the pending set preserves the
    /// existing sibling-load behavior. Both are turn-local roots; neither is
    /// authority. The unified control tool is runtime-owned and cannot be
    /// shadowed, making this metadata a trusted lifecycle receipt.
    fn update_result_delivery_from_catalog_control(&mut self, output: &ToolOutput) {
        if !output.ok || output.tool_name != CAPABILITY_MANAGE {
            return;
        }
        let Some(op) = output.metadata.get("op").and_then(|value| value.as_str()) else {
            return;
        };
        let Some(tool_name) = output
            .metadata
            .get("tool")
            .and_then(|value| value.as_str())
            .filter(|name| !name.is_empty())
        else {
            return;
        };
        let Some(turn) = self.state.turn.as_mut() else {
            return;
        };
        match op {
            "load" => {
                if !turn
                    .pending_loaded_tools
                    .iter()
                    .any(|name| name == tool_name)
                {
                    turn.pending_loaded_tools.push(tool_name.to_string());
                    turn.pending_loaded_tools.sort();
                }
                if !turn
                    .directive_loaded_tools
                    .iter()
                    .any(|name| name == tool_name)
                    && turn.directive_loaded_tools.len() < MAX_DIRECTIVE_LOADED_TOOLS
                {
                    turn.directive_loaded_tools.push(tool_name.to_string());
                    turn.directive_loaded_tools.sort();
                }
            }
            "unload" => {
                turn.pending_loaded_tools.retain(|name| name != tool_name);
                turn.directive_loaded_tools.retain(|name| name != tool_name);
                turn.result_delivery_tools.retain(|name| name != tool_name);
            }
            _ => {}
        }
    }

    fn record_action_result(
        &mut self,
        output: &ToolOutput,
        disposition: ToolResultDisposition,
        dispatch: ActionDispatch,
        trusted_verification: Option<bool>,
    ) {
        // Pure control/schema refusals may be transient protocol results,
        // so their correction advice has a separate bounded actor lane.
        // It never joins the business failure/acceptance ledger.
        if let Some(turn) = self.state.turn.as_mut() {
            turn.execution.observe_progress_role_diagnostic(output);
            let call = latest_matching_tool_call(&turn.turn_frame, output);
            turn.execution.observe_argument_repair(output, call);
        }
        let facts = self.services.tools().execution_facts(output);
        if let Some(batch) = self
            .state
            .turn
            .as_mut()
            .and_then(|turn| turn.action_batch.as_mut())
        {
            batch.record(output, disposition, dispatch, trusted_verification, &facts);
        }
    }

    /// Settle the current body-free action ledger before the next model
    /// request or a terminal interruption. It intentionally runs even when
    /// accounting has a gap, so cancellation/error paths remain visible
    /// instead of silently dropping the incomplete batch.
    pub(super) async fn settle_action_batch(&mut self) -> AgentResult<()> {
        let Some((turn_id, batch)) = self
            .state
            .turn
            .as_mut()
            .and_then(|turn| turn.action_batch.take().map(|batch| (turn.turn_id, batch)))
        else {
            return Ok(());
        };
        let missing_terminal = batch.requested.saturating_sub(batch.terminal);
        let unexpected_terminal = batch.terminal.saturating_sub(batch.requested);
        self.core
            .emit_event(RuntimeEvent::ExecutionBatchSettled {
                turn_id,
                model_round: batch.model_round,
                requested: batch.requested,
                terminal: batch.terminal,
                spawned: batch.spawned,
                refused: batch.refused,
                reused: batch.reused,
                persist_observation: batch.persist_observation,
                transient_no_persist: batch.transient_no_persist,
                access_event_only: batch.access_event_only,
                succeeded: batch.succeeded,
                failed: batch.failed,
                known_mutation_results: batch.known_mutation_results,
                typed_verification_results: batch.typed_verification_results,
                unknown_invalidations: batch.unknown_invalidations,
                completion_proposals: batch.completion_proposals,
                outcome_advances: batch.outcome_advances,
                no_outcome_results: batch.no_outcome_results,
                missing_terminal,
                unexpected_terminal,
            })
            .await
    }

    /// 把一轮前沿分类作为 `ExecutionFrontier` 事件上报。事件是有界
    /// 计数，不含任何工具正文；收敛指标从这里聚合。同批的义务账目
    /// 事件（ ）逐条出账，报告可从事件流独立验证
    /// max_attempts_per_epoch / max_total_attempts_per_lineage。
    pub(super) async fn report_frontier(
        &mut self,
        observation: Option<crate::execution::FrontierObservation>,
    ) {
        let Some(observation) = observation else {
            return;
        };
        let acceptance_passes = observation.verification_pass_events.clone();
        for event in observation.obligation_events {
            let _ = self
                .core
                .emit_event(RuntimeEvent::ExecutionObligation {
                    kind: event.kind,
                    domain: event.domain,
                    scope_digest: event.scope_digest,
                    epoch: event.epoch,
                    attempts_in_epoch: event.attempts_in_epoch,
                    total_attempts: event.total_attempts,
                })
                .await;
        }
        for event in observation.negative_fact_events {
            self.report_negative_fact(Some(event)).await;
        }
        let mut verification_events_durable = true;
        for event in observation.verification_pass_events {
            if let Err(error) = self
                .core
                .emit_event(RuntimeEvent::ExecutionVerificationPass {
                    kind: event.kind,
                    equivalence: agent_contracts::VerificationPassEquivalence::Exact,
                    tool_name: event.tool_name,
                    argument_digest: event.argument_digest,
                    verification_identity: event.verification_identity,
                    anchor_revision: event.anchor_revision,
                    directive_revision: event.directive_revision,
                    workspace_revision: event.workspace_revision,
                })
                .await
            {
                verification_events_durable = false;
                self.require_effect_recovery(format!(
                    "trusted verification PASS could not be durably recorded: {error}"
                ))
                .await;
            }
        }
        if verification_events_durable
            && let Err(error) = self.record_acceptance_receipts(&acceptance_passes).await
        {
            self.require_effect_recovery(format!(
                "acceptance receipt transaction could not be recorded: {error}"
            ))
            .await;
        }
        let settlement = {
            let current = self
                .state
                .turn
                .as_ref()
                .map(|turn| self.task_settlement_label(&turn.execution));
            if current != self.state.last_reported_settlement {
                self.state.last_reported_settlement = current;
                current
            } else {
                None
            }
        };
        let _ = self
            .core
            .emit_event(RuntimeEvent::ExecutionFrontier {
                delta: observation.delta,
                actions_since_frontier_advance: observation.actions_since_frontier_advance,
                actions_since_delivery_advance: observation.actions_since_delivery_advance,
                evidence_revision: observation.evidence_revision,
                invalidated: observation.invalidated,
                settlement,
            })
            .await;
    }

    async fn report_negative_fact(
        &self,
        transition: Option<crate::execution::NegativeFactTransition>,
    ) {
        let Some(transition) = transition else {
            return;
        };
        let _ = self
            .core
            .emit_event(RuntimeEvent::ExecutionNegativeFact {
                kind: transition.kind,
                tool_name: transition.tool_name,
                target: transition.target,
                failure: transition.failure,
                workspace_revision: transition.workspace_revision,
            })
            .await;
    }

    /// Mint criterion-addressed receipts only after a trusted PASS has been
    /// observed into ExecutionState. Criteria explicitly opt into a host
    /// coverage domain; one PASS may cover only criteria naming that exact
    /// domain and declaration revision. The event is appended before the
    /// infallible TaskManager commit, so an append failure exposes no ready
    /// anchor and the caller can recovery-fence the decision.
    async fn record_acceptance_receipts(
        &mut self,
        passes: &[crate::execution::VerificationPassTransition],
    ) -> AgentResult<()> {
        for pass in passes {
            let Some(task_id) = self.state.task_id else {
                continue;
            };
            let Some(task) = self.state.tasks.get(task_id).cloned() else {
                continue;
            };
            if task.status != crate::task::TaskStatus::Active
                || task.anchor.completion_policy
                    != crate::task::TaskCompletionPolicy::EvidenceRequired
            {
                continue;
            }
            let Some(execution) = self.state.turn.as_ref().map(|turn| turn.execution.clone())
            else {
                continue;
            };
            if execution.anchor_revision != task.anchor.revision
                || execution.verification.spec_revision != task.anchor.verification_revision
            {
                continue;
            }
            let Some(fact) = execution.verifications.iter().rev().find(|fact| {
                fact.anchor_revision == pass.anchor_revision
                    && fact.directive_revision == pass.directive_revision
                    && fact.workspace_revision == pass.workspace_revision
                    && fact.source_tool_name == pass.tool_name
                    && fact.argument_digest == pass.argument_digest
                    && fact.verification_identity == pass.verification_identity
                    && execution.is_current_exact_evidence(fact)
            }) else {
                continue;
            };
            let Some(provenance) = fact.recipe_provenance.as_ref() else {
                continue;
            };
            let (Some(domain), Some(domain_declaration_revision)) = (
                provenance.coverage_domain.as_deref(),
                provenance.domain_declaration_revision,
            ) else {
                continue;
            };
            let domain_source_digest = provenance.domain_source_digest.as_str();
            if domain_declaration_revision == 0
                || domain_source_digest
                    .parse::<agent_contracts::ContentDigest>()
                    .is_err()
            {
                continue;
            }
            let Some(current_declaration) = self
                .services
                .verification_coverage_declarations()
                .binary_search_by(|declaration| declaration.domain_id.as_str().cmp(domain))
                .ok()
                .map(|index| &self.services.verification_coverage_declarations()[index])
            else {
                continue;
            };
            if current_declaration.declaration_revision != domain_declaration_revision
                || current_declaration.source_digest != domain_source_digest
            {
                continue;
            }
            let criterion_indices: Vec<u32> = task
                .anchor
                .acceptance_criteria
                .iter()
                .enumerate()
                .filter_map(|(index, criterion)| {
                    (criterion.coverage_domain == domain
                        && criterion.domain_declaration_revision == domain_declaration_revision
                        && criterion.domain_source_digest == domain_source_digest)
                        .then_some(index as u32)
                })
                .collect();
            if criterion_indices.is_empty() {
                continue;
            }

            let basis = crate::task::VerificationBasis {
                task_id,
                verification_revision: task.anchor.verification_revision,
                directive_revision: execution.directive_revision,
                workspace_revision: execution.workspace_revision,
            };
            let mut receipts: Vec<crate::task::AcceptanceCoverage> = task
                .anchor
                .acceptance_coverage
                .iter()
                .filter(|receipt| {
                    crate::task::acceptance_receipt_fact(&execution, &task, &basis, receipt)
                        .is_some()
                        && !criterion_indices.contains(&receipt.criterion_index)
                })
                .cloned()
                .collect();
            receipts.extend(criterion_indices.iter().map(|criterion_index| {
                crate::task::AcceptanceCoverage {
                    task_id: Some(task_id),
                    verification_revision: task.anchor.verification_revision,
                    criterion_index: *criterion_index,
                    coverage_domain: domain.to_string(),
                    domain_declaration_revision,
                    domain_source_digest: domain_source_digest.to_string(),
                    directive_revision: fact.directive_revision,
                    workspace_revision: fact.workspace_revision,
                    verification_identity: fact.verification_identity.clone(),
                }
            }));
            receipts.sort_by_key(|receipt| receipt.criterion_index);
            let (txn, revision, changed_fields) = self
                .state
                .tasks
                .prepare_record_acceptance_receipts(task_id, task.anchor.revision, receipts)?;
            if changed_fields.is_empty() {
                self.state.tasks.commit(txn);
                continue;
            }
            self.bump_generation()?;
            self.core
                .emit_event(RuntimeEvent::AcceptanceReceiptsRecorded {
                    task_id,
                    anchor_revision: revision,
                    verification_revision: task.anchor.verification_revision,
                    criterion_indices,
                    coverage_domain: domain.to_string(),
                    domain_declaration_revision,
                    domain_source_digest: domain_source_digest.to_string(),
                    directive_revision: fact.directive_revision,
                    workspace_revision: fact.workspace_revision,
                    verification_identity: fact.verification_identity.clone(),
                })
                .await?;
            self.state.tasks.commit(txn);
            if let Some(turn) = self.state.turn.as_mut() {
                // Receipt CAS advances only the full task-state revision.
                // Keep the current execution projection synchronized without
                // touching its verification basis.
                turn.execution.anchor_revision = revision;
            }
            self.accrue_checkpoint_debt(crate::checkpoint::CheckpointDebtReason::TaskAnchorChanged);
        }
        Ok(())
    }

    /// 无派发拒绝一次可证等价的重试：类型化 ToolFinished 入账、推进
    /// turn frame、观察与前沿上报，然后结束本轮。
    async fn refuse_duplicate_call(
        &mut self,
        call: &ToolCall,
        target: &str,
        failure_class: agent_contracts::ToolFailureClass,
    ) {
        let output = duplicate_no_progress_output(&call.id, &call.name, target, failure_class);
        self.finish_reused_call(output, "", None).await;
    }

    async fn refuse_known_absent_call(
        &mut self,
        call: &ToolCall,
        target: &str,
        attribution: &RuntimeExecutionAttribution,
    ) {
        let output = known_absent_reuse_output(call, target);
        let argument_digest = ArgumentDigest::from_json(&call.arguments).to_string();
        self.finish_reused_call(output, &argument_digest, Some(attribution))
            .await;
    }

    async fn reuse_verification_pass(
        &mut self,
        call: &ToolCall,
        pass: &crate::execution::VerificationFact,
    ) {
        let output = exact_verification_reuse_output(call, pass);
        let _ = self
            .core
            .emit_event(RuntimeEvent::ToolFinished {
                output: output.clone(),
                facts: output
                    .native_execution_facts()
                    .map(agent_contracts::ExecutionFactsEnvelope::new),
            })
            .await;
        self.record_action_result(
            &output,
            ToolResultDisposition::PersistObservation,
            ActionDispatch::Reused,
            Some(true),
        );
        if let Some(turn) = self.state.turn.as_mut() {
            let facts = self.services.tools().execution_facts(&output);
            turn.turn_frame
                .push_tool_result(output.clone(), None, facts);
        }
        let frontier = self
            .state
            .task_id
            .and_then(|task_id| self.state.tasks.get(task_id))
            .map(|task| task.anchor.revision)
            .and_then(|anchor_revision| {
                self.state.turn.as_mut().map(|turn| {
                    turn.execution.observe_reused_verification(
                        &output,
                        anchor_revision,
                        turn.model_round as u64,
                    )
                })
            });
        self.observe_completion_repair_action(&output);
        self.report_frontier(frontier).await;
    }

    async fn finish_reused_call(
        &mut self,
        output: ToolOutput,
        argument_digest: &str,
        attribution: Option<&RuntimeExecutionAttribution>,
    ) {
        let _ = self
            .core
            .emit_event(RuntimeEvent::ToolFinished {
                output: output.clone(),
                facts: output
                    .native_execution_facts()
                    .map(agent_contracts::ExecutionFactsEnvelope::new),
            })
            .await;
        self.record_action_result(
            &output,
            ToolResultDisposition::PersistObservation,
            ActionDispatch::Reused,
            attribution.map(RuntimeExecutionAttribution::reusable_verification),
        );
        let facts = self.services.tools().execution_facts(&output);
        if let Some(turn) = self.state.turn.as_mut() {
            turn.turn_frame
                .push_tool_result(output.clone(), None, facts.clone());
        }
        let frontier = self.observe_persistable_tool(
            &output,
            ToolResultDisposition::PersistObservation,
            argument_digest,
            &facts,
            attribution,
        );
        self.observe_completion_repair_action(&output);
        self.report_frontier(frontier).await;
    }

    /// Poison the normal-mutation lane after an effect result proves that
    /// the world cannot safely be used as the base for more work. The flag
    /// is set before best-effort observability writes, so a failed warning
    /// or event append cannot accidentally leave mutation enabled. The
    /// active turn is deliberately not aborted: it must carry the truthful
    /// receipt back to the model/user and durably record that outcome.
    /// Retain a live effect-ack debt so the next checkpoint capture
    /// persists it. Bounded newest-window: the fence makes later mutation
    /// impossible while any debt is unresolved, so overflow drops the
    /// oldest instead of growing without bound.
    pub(super) fn record_ack_debt(&mut self, debt: EffectAckDebt) {
        const MAX_LIVE_ACK_DEBTS: usize = crate::checkpoint::MAX_CHECKPOINT_ACK_DEBTS;
        if self.state.unresolved_ack_debts.len() >= MAX_LIVE_ACK_DEBTS {
            self.state.unresolved_ack_debts.remove(0);
        }
        self.state.unresolved_ack_debts.push(debt);
    }

    pub(super) async fn require_effect_recovery(&mut self, warning: String) {
        let warning = crate::output::bound_error_message(warning);
        let newly_required = !self.state.recovery_required;
        self.state.recovery_required = true;
        let _ = self.core.emit_warning(warning).await;
        if newly_required {
            let _ = self.core.emit_event(RuntimeEvent::RecoveryRequired).await;
        }
    }

    /// An operation is stale when the turn it belongs to is gone or the
    /// in-flight identity no longer matches (a cancel or a newer turn).
    pub(super) fn is_stale(&self, completion: &OperationCompletion) -> bool {
        let Some(turn) = &self.state.turn else {
            return true;
        };
        turn.op.as_ref().is_none_or(|op| {
            op.operation_id != completion.operation.operation_id
                || op.turn_id != completion.operation.turn_id
                || op.generation != completion.operation.generation
        })
    }
}

/// the deterministic duplicate-refusal result. Nothing was
/// executed, so this is `NotApplied` by construction; the message names
/// the original failure so the model can change strategy instead of
/// resubmitting the same arguments.
fn duplicate_no_progress_output(
    call_id: &str,
    tool_name: &str,
    target: &str,
    original_failure: agent_contracts::ToolFailureClass,
) -> ToolOutput {
    let target_line = if target.is_empty() {
        String::new()
    } else {
        format!("\ntarget={target}")
    };
    ToolOutput {
        call_id: call_id.into(),
        tool_name: tool_name.into(),
        ok: false,
        summary: "duplicate_no_progress: identical edit retry refused without dispatch".into(),
        model_content: format!(
            "duplicate_no_progress: this exact call already failed with {} and the target files are unchanged, so the result would be identical. Change the arguments, re-read the target, or finish with the current state.{target_line}",
            original_failure.as_str(),
        ),
        artifact_ref: None,
        metadata: serde_json::json!({
            "path": target,
            "failure_class": agent_contracts::ToolFailureClass::DuplicateNoProgress.as_str(),
            "original_failure_class": original_failure.as_str(),
            "executed": false,
        }),
    }.with_native_execution_facts(agent_contracts::ToolExecutionFacts::empty()
        .with_mutation_bound(false).with_verification(false))
}

/// Truthful no-dispatch projection for a revision-bound negative fact. The
/// original `path_not_found` remains the failure identity; `executed=false`
/// distinguishes reuse from a second filesystem call.
fn known_absent_reuse_output(call: &ToolCall, target: &str) -> ToolOutput {
    ToolOutput {
        call_id: call.id.clone(),
        tool_name: call.name.clone(),
        ok: false,
        summary: "known_absent: current workspace still has no such path".into(),
        model_content: format!(
            "known_absent: {target} was already observed missing and a live workspace check confirms it is still absent. No tool was executed; use a rooted task path, inspect its parent, change strategy, or finish with the current evidence."
        ),
        artifact_ref: None,
        metadata: serde_json::json!({
            "path": target,
            "failure_class": agent_contracts::ToolFailureClass::PathNotFound.as_str(),
            "executed": false,
            "negative_fact_reused": true,
        }),
    }
}

/// Truthful no-dispatch projection of an exact, current verification PASS.
/// The original bounded summary/artifact remain the evidence; Runtime adds
/// only the fact that the complete equivalence tuple was unchanged.
fn exact_verification_reuse_output(
    call: &ToolCall,
    pass: &crate::execution::VerificationFact,
) -> ToolOutput {
    ToolOutput {
        call_id: call.id.clone(),
        tool_name: call.name.clone(),
        ok: true,
        summary: pass.summary.clone(),
        model_content: format!(
            "verification_pass_reused: the trusted verifier already passed under the same task directive, arguments, workspace revision, recipe and environment identity. No process was executed. Prior result: {}",
            pass.summary
        ),
        artifact_ref: pass.evidence_ref.clone(),
        metadata: serde_json::json!({
            "verification": true,
            "verification_pass_reused": true,
            "executed": false,
            "anchor_revision": pass.anchor_revision,
            "directive_revision": pass.directive_revision,
            "workspace_revision": pass.workspace_revision,
        }),
    }
}

#[cfg(test)]
mod settlement_output_tests {
    use super::*;
    use agent_contracts::ToolFailureClass;

    #[test]
    fn commit_conflict_drops_proposed_revisions_and_is_typed() {
        let output = ToolOutput {
            call_id: "c".into(),
            tool_name: "edit.patch".into(),
            ok: true,
            summary: "prepared".into(),
            model_content: "proposed revision deadbeef".into(),
            artifact_ref: None,
            metadata: serde_json::json!({
                "changed": true,
                "files": [{"path": "src/lib.rs", "revision": "deadbeef"}],
            }),
        };
        let failed = not_applied_effect_output(
            output,
            "stale_revision: target changed after mutation preflight",
        );
        assert!(!failed.ok);
        assert_eq!(
            failed.failure_class(),
            Some(ToolFailureClass::StaleRevision)
        );
        assert_eq!(failed.metadata["commit_state"], "not_applied");
        assert_eq!(failed.metadata["attempted_paths"][0], "src/lib.rs");
        assert!(failed.metadata.get("files").is_none());
        assert!(failed.resource_touches().is_empty());
        assert!(!failed.model_content.contains("deadbeef"));
    }

    #[test]
    fn execution_cleanup_failure_is_typed_and_drops_proposed_revisions() {
        let output = ToolOutput {
            call_id: "c".into(),
            tool_name: "edit.patch".into(),
            ok: false,
            summary: "generic recovery error with proposed revision deadbeef".into(),
            model_content: "generic recovery error with proposed revision deadbeef".into(),
            artifact_ref: Some("artifact://proposed".into()),
            metadata: serde_json::json!({
                "path": "src/lib.rs",
                "revision": "deadbeef",
                "files": [{"path": "src/other.rs", "revision": "cafebabe"}],
            }),
        };

        let failed =
            execution_cleanup_recovery_output(output, &format!("START{}END", "x".repeat(10_000)));

        assert!(!failed.ok);
        assert_eq!(
            failed.metadata["commit_state"],
            "execution_cleanup_recovery_required"
        );
        assert_eq!(
            failed.metadata["attempted_paths"],
            serde_json::json!(["src/lib.rs", "src/other.rs"])
        );
        assert!(failed.metadata.get("files").is_none());
        assert!(failed.metadata.get("revision").is_none());
        assert!(failed.resource_touches().is_empty());
        assert!(failed.artifact_ref.is_none());
        assert!(!failed.summary.contains("deadbeef"));
        assert!(!failed.model_content.contains("deadbeef"));
        assert!(failed.summary.chars().count() <= agent_contracts::MAX_TOOL_SUMMARY_CHARS);
        assert!(
            serde_json::to_vec(&failed.metadata).unwrap().len()
                <= agent_contracts::MAX_TOOL_METADATA_BYTES
        );
    }

    #[test]
    fn every_unsettled_projection_is_bounded_and_drops_proposed_facts() {
        let files: Vec<_> = (0..agent_contracts::MAX_RESOURCE_TOUCHES + 4)
            .map(|index| {
                serde_json::json!({
                    "path": format!("src/{index}/{}.rs", "😀".repeat(400)),
                    "revision": "deadbeef",
                })
            })
            .collect();
        let output = ToolOutput {
            call_id: "c".into(),
            tool_name: "edit.patch".into(),
            ok: true,
            summary: "prepared deadbeef".into(),
            model_content: "proposed revision deadbeef".into(),
            artifact_ref: Some("artifact://proposed".into()),
            metadata: serde_json::json!({"files": files}),
        };

        for (state, diagnose) in [
            ("applied_recovery_required", false),
            ("unknown_recovery_required", false),
            ("not_applied_cleanup_recovery_required", true),
            ("applied_authority_recovery_required", false),
            ("unknown_authority_recovery_required", false),
            ("execution_cleanup_recovery_required", true),
            ("rejected", true),
        ] {
            let failed = unsettled_effect_output(
                output.clone(),
                state,
                "settlement",
                "world state",
                &format!("START{}END", "x".repeat(10_000)),
                diagnose,
            );
            assert!(!failed.ok);
            assert_eq!(failed.metadata["commit_state"], state);
            assert!(failed.metadata.get("files").is_none());
            assert!(failed.resource_touches().is_empty());
            assert!(failed.artifact_ref.is_none());
            assert!(!failed.summary.contains("deadbeef"));
            assert!(!failed.model_content.contains("deadbeef"));
            assert!(failed.summary.chars().count() <= agent_contracts::MAX_TOOL_SUMMARY_CHARS);
            let attempted = failed.metadata["attempted_paths"].as_array().unwrap();
            assert!(attempted.len() <= agent_contracts::MAX_RESOURCE_TOUCHES);
            assert!(
                attempted.len() < agent_contracts::MAX_RESOURCE_TOUCHES,
                "four-byte paths must be dropped until serialized metadata fits"
            );
            assert!(attempted.iter().all(|path| {
                path.as_str().unwrap().chars().count() <= agent_contracts::MAX_RESOURCE_PATH_CHARS
            }));
            assert!(
                serde_json::to_vec(&failed.metadata).unwrap().len()
                    <= agent_contracts::MAX_TOOL_METADATA_BYTES
            );
        }
    }
}
