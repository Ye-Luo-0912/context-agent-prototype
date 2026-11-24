//! Bounded observations of ordinary work, independent of completion authority.
//! No new task state, inferred PASS, tool suppression or cancellation policy.
use std::collections::{HashMap, HashSet};

use agent_contracts::{
    ApprovalRefusalKind, ContentDigest, ToolExecutionFacts, ToolFailureClass, ToolOutput,
    TurnFrame, TurnFrameStep,
};
use serde_json::{Value, json};

const MAX_RECENT_RESULTS: usize = 24;
const REPEAT_THRESHOLD: usize = 3;

#[derive(PartialEq, Eq, Hash)]
struct ReadKey {
    path: String,
    revision: String,
    start_line: Option<u32>,
    end_line: Option<u32>,
}

#[derive(PartialEq, Eq, Hash)]
enum ObservationKey {
    Read(ReadKey, ContentDigest),
    GitUnavailable,
}

pub(super) fn project_for_request(retained: &TurnFrame, full: &TurnFrame) -> Option<Value> {
    let recent = recent_results(retained);
    if let Some(scope) = unresolved_batch_scope(&recent) {
        return Some(scope);
    }
    if let Some(refusals) = refusal_pressure(&recent) {
        return Some(refusals);
    }
    if let Some(commands) = repeated_command_result(&recent) {
        return Some(commands);
    }
    // Revalidated Git absence belongs to the retained tool protocol. Ordinary
    // file reads can use full-turn evidence even when a protocol page was
    // compacted. The common read path only needs its bounded full-turn scan.
    if recent
        .iter()
        .any(|(out, _)| matches!(out.tool_name.as_str(), "git.status" | "git.diff"))
        && let Some(observations) = repeated_observations(&recent)
    {
        return Some(observations);
    }
    project_read_revisits(full)
}

fn project_read_revisits(frame: &TurnFrame) -> Option<Value> {
    let recent = recent_results(frame);
    if recent.len() <= REPEAT_THRESHOLD {
        return None;
    }
    // Compare delivered bytes only after the path, revision and window match.
    // The frame owns the text. Unique windows need no body scan or copy, and
    // an expanded/reformatted observation starts a fresh streak.
    let mut seen = HashMap::<ReadKey, &str>::new();
    let mut versions = HashMap::<String, String>::new();
    let mut repeated_paths = Vec::new();
    let (mut rereads, mut consecutive) = (0, 0);
    let mut plan_updates = 0;
    let mut current = false;
    for (output, facts) in recent.iter().rev().copied() {
        if let Some(facts) = facts.filter(|facts| facts.may_mutate_workspace() == Some(false))
            && output.ok
        {
            if output.tool_name == "task.manage" {
                plan_updates += 1;
                continue;
            }
            if matches!(output.tool_name.as_str(), "fs.list" | "artifact.read") {
                // Keep earlier read identities for a possible later revisit.
                // This observation may itself distinguish a new explanation.
                current = false;
                continue;
            }
            if let Some(key) = read_key(output, facts) {
                if versions.get(&key.path).is_some_and(|v| v != &key.revision) {
                    versions.clear();
                    seen.clear();
                    rereads = 0;
                }
                versions
                    .entry(key.path.clone())
                    .or_insert_with(|| key.revision.clone());
                let body = output.model_content.as_str();
                current = seen.insert(key, body) == Some(body);
                if current {
                    rereads += 1;
                    consecutive += 1;
                    if let Some(path) = output
                        .file_path()
                        .filter(|path| path.len() <= 64 && !path.chars().any(char::is_control))
                        && repeated_paths.len() < 2
                        && !repeated_paths.contains(&path)
                    {
                        repeated_paths.push(path);
                    }
                } else {
                    consecutive = 0;
                    plan_updates = 0;
                    repeated_paths.clear();
                }
                continue;
            }
        }
        // Failure, validation, an uncomparable window or a possible effect
        // ends this interval. An old streak cannot diagnose its outcome.
        seen.clear();
        versions.clear();
        repeated_paths.clear();
        (rereads, consecutive, plan_updates, current) = (0, 0, 0, false);
    }
    // After a new window, allow a single deliberate recheck. An established
    // rotation can surface again on its second consecutive covered read.
    if !current
        || consecutive < 2
        || (consecutive < REPEAT_THRESHOLD && (rereads < REPEAT_THRESHOLD || rereads < seen.len()))
    {
        return None;
    }
    Some(json!({
        "schema":"runtime.recent_work.v1",
        "advisory_only":true,
        "retained_tool_results_examined":recent.len(),
        "same_evidence_repeats_in_window":rereads,
        "consecutive_same_evidence_repeats":consecutive,
        "plan_updates_since_new_evidence":plan_updates,
        "revisited_sources":repeated_paths,
        "latest_repeated_observation":"fs.read",
        "guidance":"Choose a check that distinguishes a competing explanation if needed. With enough evidence take the next authorized edit or verification, or answer. Rechecks are allowed."
    }))
}

fn recent_results(frame: &TurnFrame) -> Vec<(&ToolOutput, Option<&ToolExecutionFacts>)> {
    frame
        .steps
        .iter()
        .rev()
        .filter_map(|step| match step {
            TurnFrameStep::ToolResult { output, facts, .. } => Some((output, facts.as_deref())),
            _ => None,
        })
        .take(MAX_RECENT_RESULTS)
        .collect()
}

fn read_key(output: &ToolOutput, facts: &ToolExecutionFacts) -> Option<ReadKey> {
    if output.tool_name != "fs.read"
        || !output.ok
        || facts.failure_diagnosis().is_some()
        || output.model_content.is_empty()
    {
        return None;
    }
    let [touch] = facts.resource_touches() else {
        return None;
    };
    let window = super::file_read_window_from_output(output, touch)?;
    let revision = window.revision.as_deref()?;
    if !window.complete
        || output.file_line_range().is_none()
        || revision.is_empty()
        || Some(revision) != output.file_revision()
    {
        return None;
    }
    Some(ReadKey {
        path: window.path,
        revision: revision.to_owned(),
        start_line: window.start_line,
        end_line: window.end_line,
    })
}

fn repeated_observations(recent: &[(&ToolOutput, Option<&ToolExecutionFacts>)]) -> Option<Value> {
    let mut seen = HashSet::new();
    let mut repeats = 0usize;
    let mut plan_updates = 0usize;
    let mut revisited_git = false;
    let mut latest = "";
    for (output, facts) in recent.iter().rev().copied() {
        let Some(facts) = facts.filter(|f| f.may_mutate_workspace() == Some(false)) else {
            seen.clear();
            repeats = 0;
            plan_updates = 0;
            revisited_git = false;
            continue;
        };
        if output.tool_name == "task.manage" && output.ok {
            plan_updates += 1;
            continue;
        }
        let key = if let Some(read) = read_key(output, facts) {
            Some((
                ObservationKey::Read(
                    read,
                    ContentDigest::sha256_bytes(output.model_content.as_bytes()),
                ),
                "fs.read",
            ))
        } else if matches!(output.tool_name.as_str(), "git.status" | "git.diff")
            && !output.ok
            && facts
                .failure_diagnosis()
                .is_some_and(|d| d.class == ToolFailureClass::ProcessExit)
            && output.metadata["negative_precondition_reused"] == true
            && output.metadata["live_absence_checked"] == true
            && output.metadata["git_precondition"]["kind"] == "repository_unavailable"
        {
            Some((ObservationKey::GitUnavailable, "git.repository_unavailable"))
        } else {
            None
        };
        let Some((key, tool)) = key else {
            // Process polls, fresh artifacts, checks and unknown failures can
            // carry useful progress. They never become a stagnation verdict.
            seen.clear();
            repeats = 0;
            plan_updates = 0;
            revisited_git = false;
            continue;
        };
        latest = tool;
        if seen.insert(key) {
            repeats = 0;
            plan_updates = 0;
            revisited_git = false;
        } else {
            repeats += 1;
            revisited_git |= tool == "git.repository_unavailable";
        }
    }
    (revisited_git && repeats >= REPEAT_THRESHOLD).then(|| json!({
        "schema":"runtime.recent_work.v1",
        "advisory_only":true,
        "retained_tool_results_examined":recent.len(),
        "consecutive_same_evidence_repeats":repeats,
        "plan_updates_since_new_evidence":plan_updates,
        "latest_repeated_observation":latest,
        "guidance":"Repeated checks returned the same evidence. Reconcile the current blocker before another identical check; an explicit recheck remains allowed."
    }))
}

/// Describe identical observed output, including across edits, without
/// pretending that identical output means no effects or no useful work.
fn repeated_command_result(recent: &[(&ToolOutput, Option<&ToolExecutionFacts>)]) -> Option<Value> {
    struct Seen<'a> {
        reference: &'a str,
        count: usize,
        last: usize,
        output: &'a ToolOutput,
    }
    let mut commands = HashMap::new();
    for (index, (output, facts)) in recent.iter().rev().copied().enumerate() {
        if !matches!(output.tool_name.as_str(), "process.run" | "shell.exec") {
            continue;
        }
        let Some(facts) = facts else {
            commands.clear();
            continue;
        };
        let key = facts.process_launch_key().cloned().or_else(|| {
            let invocation = facts
                .invocation()
                .filter(|invocation| !invocation.paths_partial)?;
            // A fresh approval scope/operation belongs to each call. Only
            // owning run/task and observed invocation form are correlated;
            // this never reuses or combines their authorization.
            let bytes = serde_json::to_vec(&(
                invocation.identity.run_id,
                invocation.identity.task_id,
                &invocation.identity.tool_name,
                invocation.identity.argument_digest,
                &invocation.resolved_program,
                &invocation.cwd,
            ))
            .ok()?;
            Some(ContentDigest::sha256_bytes(&bytes))
        });
        let Some(key) = key else {
            commands.clear();
            continue;
        };
        let exited = facts.process_outcome().is_some_and(|outcome| {
            outcome.state == agent_contracts::ExecutionProcessState::Exited
                && outcome.success == Some(true)
                && outcome.exit_code == Some(0)
                && !outcome.output_pending
        });
        if !output.ok
            || !exited
            || facts.failure_diagnosis().is_some()
            || facts.is_verification() != Some(false)
            || facts.validation_check_id().is_some()
        {
            commands.remove(&key);
            continue;
        }
        let Some(reference) = output
            .artifact_ref
            .as_deref()
            .filter(|value| !value.is_empty())
        else {
            commands.remove(&key);
            continue;
        };
        let row = commands.entry(key).or_insert(Seen {
            reference,
            count: 0,
            last: index,
            output,
        });
        if row.reference != reference {
            row.reference = reference;
            row.count = 0;
        }
        row.count += 1;
        row.last = index;
        row.output = output;
    }
    let row = commands
        .values()
        .filter(|row| row.count >= 3)
        .max_by_key(|row| row.last)?;
    if row.output.call_id.is_empty()
        || row.output.call_id.len() > 128
        || row.output.call_id.chars().any(char::is_control)
    {
        return None;
    }
    let value = json!({"schema":"runtime.recent_work.v1","kind":"repeated_command_result",
        "advisory_only":true,"is_completion_blocker":false,"source_call_id":row.output.call_id,
        "identical_completed_observations":row.count,"retained_tool_results_examined":recent.len(),
        "guidance":"Same output artifact from repeated completed commands. If requested results remain unmet, reconsider inputs, environment or approach; edits and plan changes alone do not prove repair. This is not failure or acceptance. No retry permission is inferred; Core still checks each call."});
    (value.to_string().chars().count() <= 700).then_some(value)
}

/// Retain a call-scope observation across unrelated reporting/planning work.
/// This is neither a task requirement nor a per-target permission decision.
/// The original receipts remain the evidence; nothing is retried or blocked.
fn unresolved_batch_scope(recent: &[(&ToolOutput, Option<&ToolExecutionFacts>)]) -> Option<Value> {
    let mut pending: Option<(&str, Vec<String>)> = None;
    for (output, facts) in recent.iter().rev().copied() {
        let Some(facts) = facts else {
            pending = None;
            continue;
        };
        if !output.ok
            && facts.may_mutate_workspace() == Some(false)
            && facts
                .failure_diagnosis()
                .is_some_and(|failure| failure.class == ToolFailureClass::ApprovalDenied)
            && let Some(refusal) = facts.approval_refusal()
        {
            if refusal.kind == ApprovalRefusalKind::CheckFailed {
                pending = None;
            } else if let Some(batch) = &refusal.write_batch {
                // A clipped/unknown target set cannot support a complete
                // list of unresolved scopes. Never recover identities from
                // raw arguments or rendered text to fill that gap.
                pending = (batch.write_count as usize == batch.targets.len()
                    && !output.call_id.is_empty()
                    && output.call_id.len() <= 128)
                    .then(|| (output.call_id.as_str(), batch.targets.clone()));
            } else if let Some(path) = &refusal.write_target
                && let Some((_, targets)) = pending.as_mut()
            {
                // A later single-target denial resolves only that call's
                // scope question; it does not satisfy the requested work.
                targets.retain(|target| target != path);
            }
            continue;
        }
        if matches!(
            facts.mutation_footprint(output.ok, true),
            agent_contracts::MutationFootprint::Unknown
        ) || (!output.ok
            && facts.may_mutate_workspace() != Some(false)
            && !facts
                .failure_diagnosis()
                .is_some_and(|failure| failure.class.nothing_executed()))
        {
            pending = None;
            continue;
        }
        if facts.may_mutate_workspace() == Some(true)
            && let Some((_, targets)) = pending.as_mut()
        {
            // Successful native writes or known pre-effect write failures
            // establish a later scoped result, never task completion.
            targets.retain(|target| {
                !facts
                    .resource_touches()
                    .iter()
                    .any(|touch| &touch.path == target)
            });
        }
    }
    let (call_id, targets) = pending.filter(|(_, targets)| !targets.is_empty())?;
    let value = json!({
        "schema":"runtime.recent_work.v1", "kind":"unresolved_batch_scope",
        "historical":true, "advisory_only":true, "is_completion_blocker":false,
        "source_call_id":call_id, "per_target_authorization":"unknown",
        "targets_without_later_scoped_result":targets,
        "guidance":"This refused batch has targets without later scoped write results. If still requested and independent, submit narrower calls; Core checks current grants. Preserve required atomicity and limits. Report only observed blockers."
    });
    (value.to_string().chars().count() <= 700).then_some(value)
}

fn refusal_pressure(recent: &[(&ToolOutput, Option<&ToolExecutionFacts>)]) -> Option<Value> {
    let mut target = None;
    let mut refusals = 0usize;
    let mut tools = HashSet::new();
    for (output, facts) in recent.iter().rev().copied() {
        let refusal = facts
            .filter(|facts| {
                facts.may_mutate_workspace() == Some(false)
                    && facts
                        .failure_diagnosis()
                        .is_some_and(|d| d.class == ToolFailureClass::ApprovalDenied)
            })
            .and_then(ToolExecutionFacts::approval_refusal)
            .filter(|r| {
                !output.ok
                    && r.kind == ApprovalRefusalKind::PolicyDenied
                    && output.tool_name.chars().count() <= 64
            });
        if let Some(path) = refusal.and_then(|r| r.write_target.as_deref()) {
            if target != Some(path) {
                target = Some(path);
                refusals = 0;
                tools.clear();
            }
            refusals += 1;
            tools.insert(output.tool_name.as_str());
        } else if output.ok
            && matches!(
                output.tool_name.as_str(),
                "task.manage" | "capability.manage"
            )
            && facts.is_some_and(|facts| {
                facts.may_mutate_workspace() == Some(false) && facts.failure_diagnosis().is_none()
            })
        {
            // Planning and tool discovery do not grant an effect. The hint
            // remains an account of prior refusals, never a current deny.
        } else {
            target = None;
            refusals = 0;
            tools.clear();
        }
    }
    if refusals < 2 || tools.len() < 2 {
        return None;
    }
    let mut names: Vec<_> = tools.into_iter().collect();
    names.sort_unstable();
    let value = json!({"schema":"runtime.recent_work.v1","advisory_only":true,
        "kind":"repeated_policy_refusal","historical":true,"write_target":target,
        "refusal_count":refusals,"tools":names,
        "guidance":"Earlier calls for this write target were refused. Switching tools does not grant permission. Review scope/limits or request authorization; Core checks each new call."});
    // Never truncate an identity to fit the shared optional feedback slot.
    (value.to_string().chars().count() <= 700).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::{RuntimeDiagnosis, ToolExecutionFacts, ToolOutput};

    fn project(frame: &TurnFrame) -> Option<Value> {
        project_for_request(frame, frame)
    }

    fn completed_command(frame: &mut TurnFrame, key: &str, artifact: &str) {
        let id = format!("command-{}", frame.steps.len());
        frame.push_tool_calls(vec![agent_contracts::ToolCall {
            id: id.clone(),
            name: "process.run".into(),
            arguments: json!({"argv":["fixture",key]}),
        }]);
        frame.push_tool_result(
            ToolOutput {
                call_id: id,
                tool_name: "process.run".into(),
                ok: true,
                summary: "child exited".into(),
                model_content: "observation, not acceptance".into(),
                artifact_ref: Some(artifact.into()),
                metadata: json!({}),
            },
            None,
            ToolExecutionFacts::empty()
                .with_mutation_bound(true)
                .with_verification(false)
                .with_process_launch_key(ContentDigest::sha256_bytes(key.as_bytes()))
                .with_process_outcome(agent_contracts::ExecutionProcessOutcome {
                    state: agent_contracts::ExecutionProcessState::Exited,
                    exit_code: Some(0),
                    success: Some(true),
                    output_pending: false,
                }),
        );
    }

    #[test]
    fn same_completed_output_survives_edits_but_does_not_mint_a_failure_or_acceptance() {
        let mut frame = TurnFrame::default();
        for _ in 0..3 {
            completed_command(&mut frame, "inventory", "artifact://same-output");
            successful_write(&mut frame, "parser.py");
        }
        let before = serde_json::to_value(&frame).unwrap();
        let view = project(&frame).unwrap();
        assert_eq!(view["kind"], "repeated_command_result");
        assert_eq!(view["identical_completed_observations"], 3);
        assert_eq!(view["is_completion_blocker"], false);
        assert_eq!(view["advisory_only"], true);
        assert!(view.to_string().chars().count() <= 700);
        assert_eq!(serde_json::to_value(&frame).unwrap(), before);
        completed_command(&mut frame, "inventory", "artifact://new-output");
        assert!(project(&frame).is_none());
    }

    #[test]
    fn ordinary_process_invocations_match_without_a_managed_session_key() {
        let mut frame = TurnFrame::default();
        let run = agent_contracts::RunId::new();
        let task = agent_contracts::TaskId::new();
        for _ in 0..3 {
            completed_command(&mut frame, "inventory", "artifact://same-output");
            if let Some(TurnFrameStep::ToolResult { output, facts, .. }) = frame.steps.last_mut() {
                let outcome = facts.as_deref().unwrap().process_outcome().unwrap().clone();
                let invocation = agent_contracts::NativeInvocation {
                    identity: agent_contracts::ToolOperationIdentity {
                        run_id: run,
                        task_id: Some(task),
                        turn_id: agent_contracts::TurnId::new(),
                        scope_id: Some(agent_contracts::ScopeId::new()),
                        operation_id: agent_contracts::OperationId::new(),
                        generation: 1,
                        call_id: output.call_id.clone(),
                        tool_name: "process.run".into(),
                        argument_digest: agent_contracts::ArgumentDigest::from_json(
                            &json!({"argv":["python","inventory.py"]}),
                        ),
                    },
                    resolved_program: "python".into(),
                    cwd: "project".into(),
                    paths_partial: false,
                };
                *facts = Some(Box::new(
                    ToolExecutionFacts::empty()
                        .with_mutation_bound(true)
                        .with_verification(false)
                        .with_process_outcome(outcome)
                        .with_invocation(Some(invocation)),
                ));
            }
        }
        assert_eq!(
            project(&frame).unwrap()["identical_completed_observations"],
            3
        );
        if let Some(TurnFrameStep::ToolResult { facts, .. }) = frame.steps.last_mut() {
            let mut native = facts.as_deref().unwrap().clone();
            let mut invocation = native.invocation().unwrap().clone();
            invocation.paths_partial = true;
            native = native.with_invocation(Some(invocation));
            *facts = Some(Box::new(native));
        }
        assert!(project(&frame).is_none());
    }

    #[test]
    fn pending_unknown_failed_or_validation_commands_cannot_get_repeat_success_advice() {
        for mode in 0..7 {
            let mut frame = TurnFrame::default();
            for _ in 0..3 {
                completed_command(&mut frame, "inventory", "artifact://same-output");
            }
            if let Some(TurnFrameStep::ToolResult { output, facts, .. }) = frame.steps.last_mut() {
                let mut native = facts.as_deref().unwrap().clone();
                match mode {
                    0 => {
                        native =
                            native.with_process_outcome(agent_contracts::ExecutionProcessOutcome {
                                state: agent_contracts::ExecutionProcessState::Running,
                                exit_code: None,
                                success: None,
                                output_pending: true,
                            })
                    }
                    1 => {
                        native =
                            native.with_process_outcome(agent_contracts::ExecutionProcessOutcome {
                                state: agent_contracts::ExecutionProcessState::TimedOut,
                                exit_code: Some(0),
                                success: Some(true),
                                output_pending: false,
                            })
                    }
                    2 => native = native.with_validation_check_id(Some("actual_check")),
                    3 => native = native.with_verification(true),
                    4 => output.ok = false,
                    5 => output.artifact_ref = None,
                    _ => native = ToolExecutionFacts::empty(),
                }
                *facts = Some(Box::new(native));
            }
            assert!(project(&frame).is_none(), "mode={mode}");
        }
    }

    #[test]
    fn repeat_command_advice_is_retained_window_data_and_reaches_only_the_user_layer() {
        let mut frame = TurnFrame::new("perform the original requested work");
        for _ in 0..3 {
            completed_command(&mut frame, "inventory", "artifact://same-output");
        }
        let input = super::super::PromptAssembler::new("policy").assemble(
            None,
            None,
            None,
            &Default::default(),
            &frame,
            Vec::new(),
        );
        let projected = input
            .context_frame
            .iter()
            .find(|message| message.content.contains("repeated_command_result"))
            .unwrap();
        assert_eq!(projected.role, agent_contracts::ModelRole::User);
        for index in 0..24 {
            completed_command(
                &mut frame,
                &format!("different-{index}"),
                "artifact://different",
            );
        }
        assert!(project(&frame).is_none());
    }

    fn refuse_batch(frame: &mut TurnFrame, targets: &[&str]) {
        refuse_batch_count(frame, targets, targets.len() as u32);
    }

    fn refuse_batch_count(frame: &mut TurnFrame, targets: &[&str], write_count: u32) {
        let output = agent_contracts::tool_failure_output(
            "batch",
            "edit.patch",
            ToolFailureClass::ApprovalDenied,
            "batch refused",
            "batch refused",
            json!({"executed":false}),
        );
        let facts = ToolExecutionFacts::empty()
            .with_mutation_bound(false)
            .with_failure(RuntimeDiagnosis {
                class: ToolFailureClass::ApprovalDenied,
                hint: "fixture".into(),
            })
            .with_approval_refusal(agent_contracts::ApprovalRefusalObservation {
                kind: ApprovalRefusalKind::PolicyDenied,
                write_target: None,
                write_batch: Some(agent_contracts::ApprovalRefusalWriteBatch {
                    write_count,
                    targets: targets.iter().map(|p| (*p).into()).collect(),
                }),
            });
        frame.push_tool_result(output, None, facts);
    }

    fn successful_write(frame: &mut TurnFrame, path: &str) {
        let mut output = read(frame.steps.len(), "updated", 1);
        output.tool_name = "fs.write".into();
        output.metadata = json!({"path":path,"revision":"updated","changed":true});
        let facts = ToolExecutionFacts::from_resource_touches([(path, Some("updated".into()))])
            .with_mutation_bound(true)
            .with_verification(false);
        frame.push_tool_result(output, None, facts);
    }

    #[test]
    fn unrelated_report_write_does_not_settle_a_refused_batchs_individual_scope() {
        let mut frame = TurnFrame::default();
        refuse_batch(&mut frame, &["allowed.txt", "README.md"]);
        successful_write(&mut frame, "result.json");
        let before = serde_json::to_value(&frame).unwrap();
        let value =
            project(&frame).expect("report creation did not resolve the attempted file scopes");
        assert_eq!(value["kind"], "unresolved_batch_scope");
        assert_eq!(
            value["targets_without_later_scoped_result"],
            json!(["allowed.txt", "README.md"])
        );
        assert_eq!(value["is_completion_blocker"], false);
        assert_eq!(value["per_target_authorization"], "unknown");
        assert_eq!(serde_json::to_value(&frame).unwrap(), before);
        successful_write(&mut frame, "allowed.txt");
        assert_eq!(
            project(&frame).unwrap()["targets_without_later_scoped_result"],
            json!(["README.md"])
        );
        refuse(
            &mut frame,
            "edit.patch",
            "README.md",
            ApprovalRefusalKind::PolicyDenied,
        );
        assert!(project(&frame).is_none());
    }

    #[test]
    fn batch_scope_survives_reads_and_restore_but_never_outlives_the_retained_window() {
        let mut frame = TurnFrame::default();
        refuse_batch(&mut frame, &["allowed.txt", "README.md"]);
        let mut output = read(1, "v1", 1);
        output.metadata["path"] = json!("allowed.txt");
        frame.push_tool_result(
            output,
            None,
            ToolExecutionFacts::from_resource_touches([("allowed.txt", Some("v1".into()))])
                .with_mutation_bound(false),
        );
        let value = project(&frame).unwrap();
        assert_eq!(
            value["targets_without_later_scoped_result"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        let restored: TurnFrame =
            serde_json::from_value(serde_json::to_value(&frame).unwrap()).unwrap();
        assert_eq!(project(&restored), Some(value));
        for id in 0..24 {
            let mut output = read(id + 2, "v1", 1);
            output.tool_name = "capability.manage".into();
            frame.push_tool_result(
                output,
                None,
                ToolExecutionFacts::empty().with_mutation_bound(false),
            );
        }
        assert!(project(&frame).is_none());
    }

    #[test]
    fn unknown_effects_and_failed_approval_checks_withhold_batch_followup_advice() {
        for mode in 0..3 {
            let mut frame = TurnFrame::default();
            refuse_batch(&mut frame, &["a.txt", "b.txt"]);
            if mode == 2 {
                refuse(
                    &mut frame,
                    "edit.patch",
                    "a.txt",
                    ApprovalRefusalKind::CheckFailed,
                );
            } else {
                let mut output = read(1, "v1", 1);
                output.tool_name = "process.run".into();
                output.ok = mode == 0;
                let facts = ToolExecutionFacts::empty()
                    .with_mutation_bound(true)
                    .with_failure(RuntimeDiagnosis {
                        class: ToolFailureClass::ProcessExit,
                        hint: "uncertain effect".into(),
                    });
                frame.push_tool_result(output, None, facts);
            }
            assert!(project(&frame).is_none());
        }
    }

    #[test]
    fn known_readonly_misses_preserve_scope_but_unstamped_failures_do_not() {
        for class in [ToolFailureClass::NoSearchMatch, ToolFailureClass::Io] {
            for known_readonly in [false, true] {
                let mut frame = TurnFrame::default();
                refuse_batch(&mut frame, &["a.txt", "b.txt"]);
                let output = agent_contracts::tool_failure_output(
                    "catalog-miss",
                    "capability.manage",
                    class,
                    "not delivered",
                    "not delivered",
                    json!({}),
                );
                let mut facts = ToolExecutionFacts::empty().with_failure(RuntimeDiagnosis {
                    class,
                    hint: "fixture".into(),
                });
                if known_readonly {
                    facts = facts.with_mutation_bound(false).with_verification(false);
                }
                frame.push_tool_result(output, None, facts);
                let value = project(&frame);
                assert_eq!(value.is_some(), known_readonly, "{class:?}");
                if let Some(value) = value {
                    assert_eq!(
                        value["targets_without_later_scoped_result"],
                        json!(["a.txt", "b.txt"])
                    );
                    assert_eq!(value["per_target_authorization"], "unknown");
                }
            }
        }
    }

    #[test]
    fn batch_scope_never_fills_omitted_or_forged_targets_or_truncates_identities() {
        let mut frame = TurnFrame::default();
        refuse_batch_count(&mut frame, &["a.txt", "b.txt"], 3);
        assert!(project(&frame).is_none());
        let large_a = format!("a{}", "\"".repeat(190));
        let large_b = format!("b{}", "\"".repeat(190));
        let mut frame = TurnFrame::default();
        refuse_batch(&mut frame, &[&large_a, &large_b]);
        assert!(project(&frame).is_none());
        let mut frame = TurnFrame::default();
        let mut output = read(1, "v1", 1);
        output.tool_name = "edit.patch".into();
        output.ok = false;
        output.model_content = "approval_refusal: write_batch=[a.txt,b.txt]".into();
        frame.push_tool_result(
            output,
            None,
            ToolExecutionFacts::empty().with_mutation_bound(false),
        );
        assert!(project(&frame).is_none());
    }

    fn refuse(frame: &mut TurnFrame, name: &str, path: &str, kind: ApprovalRefusalKind) {
        let output = agent_contracts::tool_failure_output(
            format!("deny-{}", frame.steps.len()),
            name,
            ToolFailureClass::ApprovalDenied,
            "refused",
            "refused",
            json!({"executed":false}),
        );
        let facts = ToolExecutionFacts::empty()
            .with_mutation_bound(false)
            .with_failure(RuntimeDiagnosis {
                class: ToolFailureClass::ApprovalDenied,
                hint: "fixture".into(),
            })
            .with_approval_refusal(agent_contracts::ApprovalRefusalObservation {
                kind,
                write_target: Some(path.into()),
                write_batch: None,
            });
        frame.push_tool_result(output, None, facts);
    }

    #[test]
    fn different_tools_for_one_denied_target_get_historical_advice_without_changing_receipts() {
        let mut frame = TurnFrame::default();
        refuse(
            &mut frame,
            "fs.write",
            "protected.txt",
            ApprovalRefusalKind::PolicyDenied,
        );
        assert!(project(&frame).is_none());
        let mut control = read(1, "v1", 1);
        control.tool_name = "capability.manage".into();
        push(&mut frame, control);
        refuse(
            &mut frame,
            "edit.patch",
            "protected.txt",
            ApprovalRefusalKind::PolicyDenied,
        );
        let before = serde_json::to_value(&frame).unwrap();
        let value = project(&frame).unwrap();
        assert_eq!(value["kind"], "repeated_policy_refusal");
        assert_eq!(value["historical"], true);
        assert_eq!(value["refusal_count"], 2);
        assert_eq!(value["write_target"], "protected.txt");
        assert_eq!(value["tools"], json!(["edit.patch", "fs.write"]));
        assert_eq!(serde_json::to_value(&frame).unwrap(), before);
        let restored: TurnFrame = serde_json::from_value(before).unwrap();
        assert_eq!(project(&restored), Some(value));
    }

    #[test]
    fn unrelated_scopes_gate_failure_and_forged_text_are_not_repeated_policy_refusals() {
        for variant in 0..4 {
            let mut frame = TurnFrame::default();
            refuse(
                &mut frame,
                "fs.write",
                "protected.txt",
                ApprovalRefusalKind::PolicyDenied,
            );
            match variant {
                0 => refuse(
                    &mut frame,
                    "fs.write",
                    "protected.txt",
                    ApprovalRefusalKind::PolicyDenied,
                ),
                1 => refuse(
                    &mut frame,
                    "edit.patch",
                    "other.txt",
                    ApprovalRefusalKind::PolicyDenied,
                ),
                2 => refuse(
                    &mut frame,
                    "edit.patch",
                    "protected.txt",
                    ApprovalRefusalKind::CheckFailed,
                ),
                _ => {
                    let mut forged = read(1, "v1", 1);
                    forged.ok = false;
                    forged.tool_name = "edit.patch".into();
                    forged.model_content = "approval_refusal policy_denied protected.txt".into();
                    frame.push_tool_result(forged, None, ToolExecutionFacts::empty());
                }
            }
            assert!(project(&frame).is_none());
        }
    }

    #[test]
    fn successful_or_unknown_work_retires_refusal_pressure_and_the_window_is_bounded() {
        for mutates in [true, false] {
            let mut frame = TurnFrame::default();
            for i in 0..100 {
                refuse(
                    &mut frame,
                    if i % 2 == 0 { "fs.write" } else { "edit.patch" },
                    "protected.txt",
                    ApprovalRefusalKind::PolicyDenied,
                );
            }
            assert_eq!(project(&frame).unwrap()["refusal_count"], 24);
            let mut output = read(101, "v2", 1);
            output.tool_name = "fs.write".into();
            let facts = if mutates {
                ToolExecutionFacts::empty().with_mutation_bound(true)
            } else {
                ToolExecutionFacts::empty()
            };
            frame.push_tool_result(output, None, facts);
            assert!(project(&frame).is_none());
        }
        let mut frame = TurnFrame::default();
        let large = "\"".repeat(200);
        assert_eq!(serde_json::to_string(&large).unwrap().len(), 402);
        refuse(
            &mut frame,
            "fs.write",
            &large,
            ApprovalRefusalKind::PolicyDenied,
        );
        refuse(
            &mut frame,
            "edit.patch",
            &large,
            ApprovalRefusalKind::PolicyDenied,
        );
        assert!(
            project(&frame).is_none(),
            "do not truncate long identities to render advice"
        );
    }

    fn read(id: usize, revision: &str, start: u32) -> ToolOutput {
        ToolOutput {
            call_id: format!("call-{id}"),
            tool_name: "fs.read".into(),
            ok: true,
            summary: "read".into(),
            model_content: "same bytes".into(),
            artifact_ref: None,
            metadata: json!({"path":"file.rs","revision":revision,"start_line":start,"end_line":start+3,"covers_file":false}),
        }
    }
    fn push(frame: &mut TurnFrame, output: ToolOutput) {
        let facts = ToolExecutionFacts::from_resource_touches([(
            "file.rs",
            output.file_revision().map(str::to_owned),
        )])
        .with_mutation_bound(false);
        frame.push_tool_result(output, None, facts);
    }
    #[test]
    fn ordinary_repeats_are_visible_without_a_completion_proposal() {
        let mut frame = TurnFrame::default();
        for id in 0..4 {
            push(&mut frame, read(id, "v1", 1));
        }
        assert_eq!(
            project(&frame).unwrap()["consecutive_same_evidence_repeats"],
            3
        );
        let mut plan = read(4, "v1", 1);
        plan.tool_name = "task.manage".into();
        push(&mut frame, plan);
        let value = project(&frame).unwrap();
        assert_eq!(value["plan_updates_since_new_evidence"], 1);
        assert_eq!(value["advisory_only"], true);
        assert!(value.to_string().len() < 500);
    }

    #[test]
    fn rotating_revisits_survive_artifact_reads_until_the_file_revision_changes() {
        let mut frame = TurnFrame::default();
        for (id, start) in [1, 2, 1, 3, 2, 1, 4, 3, 4].into_iter().enumerate() {
            push(&mut frame, read(id, "v1", start));
            let mut artifact = read(100 + id, "v1", 1);
            artifact.tool_name = "artifact.read".into();
            artifact.metadata = json!({});
            frame.push_tool_result(
                artifact,
                None,
                ToolExecutionFacts::empty().with_mutation_bound(false),
            );
        }
        assert!(project(&frame).is_none());
        push(&mut frame, read(200, "v1", 2));
        let view = project_read_revisits(&frame).unwrap();
        assert_eq!(view["same_evidence_repeats_in_window"], 6);
        assert_eq!(view["consecutive_same_evidence_repeats"], 3);
        push(&mut frame, read(300, "v2", 4));
        assert!(project_read_revisits(&frame).is_none());
    }
    #[test]
    fn new_range_version_or_body_retires_repeat_pressure() {
        for variation in 0..3 {
            let mut frame = TurnFrame::default();
            for id in 0..5 {
                push(&mut frame, read(id, "v1", 1));
            }
            let mut next = read(
                5,
                if variation == 0 { "v2" } else { "v1" },
                if variation == 1 { 9 } else { 1 },
            );
            if variation == 2 {
                next.model_content = "new evidence".into();
            }
            push(&mut frame, next);
            assert!(project(&frame).is_none());
            assert!(project_for_request(&TurnFrame::default(), &frame).is_none());
        }
    }

    #[test]
    fn a_new_discriminating_read_retires_advice_including_after_protocol_compaction() {
        let mut full = TurnFrame::default();
        for (id, start) in [1, 5, 9, 1, 5, 9, 1, 5, 9].into_iter().enumerate() {
            push(&mut full, read(id, "v1", start));
        }
        let compact = TurnFrame::default();
        let warning = project_for_request(&compact, &full).unwrap();
        assert_eq!(warning["revisited_sources"], json!(["file.rs"]));
        assert!(
            warning["guidance"]
                .as_str()
                .unwrap()
                .contains("competing explanation")
        );
        push(&mut full, read(10, "v1", 25));
        assert!(project_for_request(&compact, &full).is_none());
        push(&mut full, read(11, "v1", 25));
        assert!(project_for_request(&compact, &full).is_none());
    }
    #[test]
    fn mutations_polls_and_unknown_effects_do_not_create_an_outage_or_replay_hint() {
        for name in [
            "fs.write",
            "process.run",
            "process.session",
            "artifact.read",
        ] {
            let mut frame = TurnFrame::default();
            for id in 0..5 {
                push(&mut frame, read(id, "v1", 1));
            }
            let mut next = read(5, "v1", 1);
            next.tool_name = name.into();
            frame.push_tool_result(next, None, ToolExecutionFacts::default());
            assert!(project(&frame).is_none());
            push(&mut frame, read(6, "v1", 1));
            assert!(project(&frame).is_none());
        }
    }
    #[test]
    fn known_git_absence_is_counted_only_from_native_revalidated_facts_and_is_bounded() {
        let mut frame = TurnFrame::default();
        for id in 0..100 {
            let mut output = read(id, "v1", 1);
            output.tool_name = "git.status".into();
            output.ok = false;
            output.metadata = json!({"negative_precondition_reused":true,"live_absence_checked":true,"git_precondition":{"kind":"repository_unavailable"}});
            let facts = ToolExecutionFacts::default()
                .with_mutation_bound(false)
                .with_failure(RuntimeDiagnosis {
                    class: ToolFailureClass::ProcessExit,
                    hint: "fixture".into(),
                });
            frame.push_tool_result(output, None, facts);
        }
        let value = project(&frame).unwrap();
        assert_eq!(value["retained_tool_results_examined"], 24);
        assert_eq!(value["consecutive_same_evidence_repeats"], 23);
        let mut unknown = read(100, "v1", 1);
        unknown.tool_name = "git.status".into();
        unknown.ok = false;
        unknown.model_content = "repository_unavailable".into();
        frame.push_tool_result(unknown, None, ToolExecutionFacts::default());
        assert!(project(&frame).is_none());
    }
}
