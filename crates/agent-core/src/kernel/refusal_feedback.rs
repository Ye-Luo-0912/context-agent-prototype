//! Bounded Core-owned refusal observations. No dispatch, retry or authorization.
use agent_contracts::{
    ApprovalDenialReason, ApprovalRefusalKind, ApprovalRefusalObservation,
    ApprovalRefusalWriteBatch, EffectIntent, HostToolPolicies, RuntimeDiagnosis, ToolCall,
    ToolExecutionFacts, ToolFailureClass, ToolOutput, ToolSpec, ToolSurfaceSnapshot,
};
use serde_json::json;

pub(super) struct RefusalScope {
    write_target: Option<String>,
    write_batch: Option<ApprovalRefusalWriteBatch>,
    policy_revision: Option<u64>,
    binding_epoch: Option<u64>,
}

pub(super) fn capture_refusal_scope(
    call: &ToolCall,
    spec: &ToolSpec,
    policies: Option<&dyn HostToolPolicies>,
) -> RefusalScope {
    let policy_revision = policies.and_then(HostToolPolicies::policy_revision);
    let binding_epoch = policies.and_then(|p| p.binding_epoch(&call.name));
    let mut write_batch = None;
    let write_target = policies
        .filter(|_| spec.risk == agent_contracts::ToolRisk::WorkspaceWrite)
        .and_then(|policies| {
            let raw = match policies.effect_intent(call, spec) {
                EffectIntent::WorkspaceWrite { path, .. } => path,
                EffectIntent::WorkspaceWriteSet { mut writes } if writes.len() == 1 => {
                    writes.pop().unwrap().path
                }
                EffectIntent::WorkspaceWriteSet { writes } if writes.len() >= 2 => {
                    let write_count = u32::try_from(writes.len()).ok()?;
                    let mut targets = Vec::new();
                    for write in writes
                        .iter()
                        .take(agent_contracts::MAX_APPROVAL_REFUSAL_BATCH_TARGETS)
                    {
                        if let Some(path) = bounded_target(&write.path)
                            && !targets.contains(&path)
                        {
                            targets.push(path);
                        }
                    }
                    write_batch = Some(ApprovalRefusalWriteBatch {
                        write_count,
                        targets,
                    });
                    return None;
                }
                _ => return None,
            };
            bounded_target(&raw)
        });
    RefusalScope {
        write_target,
        write_batch,
        policy_revision,
        binding_epoch,
    }
}

fn bounded_target(raw: &str) -> Option<String> {
    // Do not use the display helper that strips leading '/' here.
    let slashes = raw.replace('\\', "/");
    let path = slashes.strip_prefix("./").unwrap_or(&slashes).to_owned();
    let observation = ApprovalRefusalObservation {
        kind: ApprovalRefusalKind::PolicyDenied,
        write_target: Some(path),
        write_batch: None,
    };
    observation
        .is_bounded()
        .then_some(observation.write_target)
        .flatten()
}

fn refusal_projection(observation: &ApprovalRefusalObservation) -> serde_json::Value {
    let mut shown = observation.clone();
    loop {
        let value = json!({
            "schema":"core.approval_refusal.v2", "historical":true,
            "decision_scope":"entire_call", "per_target_authorization":"not_provided",
            "observation":shown,
            "write_entries_omitted":shown.write_batch.as_ref().map(ApprovalRefusalWriteBatch::omitted_entries),
        });
        if value.to_string().chars().count() <= 700 {
            return value;
        }
        // Omit complete identities, never truncate a path into a new target.
        // The original bounded Core fact remains intact in the receipt.
        if shown
            .write_batch
            .as_mut()
            .is_none_or(|batch| batch.targets.pop().is_none())
        {
            return value;
        }
    }
}

pub(super) fn approval_refusal_output(
    call: &ToolCall,
    policies: Option<&dyn HostToolPolicies>,
    scope: &RefusalScope,
    message: String,
    kind: ApprovalRefusalKind,
    reason: Option<ApprovalDenialReason>,
) -> ToolOutput {
    // A host rebind during interactive approval makes the old target basis
    // uncertain. Never attribute the verdict to a newly derived target.
    let unchanged = scope.policy_revision == policies.and_then(HostToolPolicies::policy_revision)
        && scope.binding_epoch == policies.and_then(|p| p.binding_epoch(&call.name));
    let write_target = unchanged.then(|| scope.write_target.clone()).flatten();
    let write_batch = unchanged.then(|| scope.write_batch.clone()).flatten();
    let observation = ApprovalRefusalObservation {
        kind,
        write_target,
        write_batch,
    };
    let hint = match kind {
        ApprovalRefusalKind::PolicyDenied if observation.write_batch.is_some() => {
            "Batch refused; nothing ran. This is not a per-target denial. Preserve required atomicity and limits. For independent work, submit a narrower call; Core rechecks current grants. Changing tools does not grant permission."
        }
        ApprovalRefusalKind::PolicyDenied => {
            "This call was refused before dispatch, not every possible operation on its targets. Review its scope and limits, or request authorization. Changing tools does not grant permission for the intended effect; every new call is checked again."
        }
        ApprovalRefusalKind::CheckFailed => {
            "Approval could not be established. Resolve the approval-check failure or ask the operator before repeating this effect; no tool ran."
        }
    };
    let mut metadata = json!({"executed":false});
    if let Some(reason) = reason {
        metadata["approval_denial"] = json!(reason);
    }
    let mut output = agent_contracts::tool_failure_output(
        call.id.clone(),
        call.name.clone(),
        ToolFailureClass::ApprovalDenied,
        message.clone(),
        format!(
            "tool error: {message}\napproval_refusal: {}",
            refusal_projection(&observation)
        ),
        metadata,
    );
    let diagnosis = RuntimeDiagnosis {
        class: ToolFailureClass::ApprovalDenied,
        hint: hint.into(),
    };
    agent_contracts::apply_runtime_diagnosis(&mut output, Some(diagnosis.clone()));
    output.with_native_execution_facts(
        ToolExecutionFacts::empty()
            .with_mutation_bound(false)
            .with_verification(false)
            .with_failure(diagnosis)
            .with_approval_refusal(observation),
    )
}

/// Recommend a different role only for an exclusive progress payload that
/// already satisfies the task.manage schema on this exact captured surface.
/// Mixed file/context payloads and hidden/unavailable tools get normal schema
/// repair. Nothing is renamed, resubmitted, approved or applied here.
pub(super) fn progress_role_misroute(call: &ToolCall, surface: &ToolSurfaceSnapshot) -> bool {
    if !matches!(
        call.name.as_str(),
        "context.manage" | "fs.write" | "edit.patch" | "edit.replace"
    ) {
        return false;
    }
    let Some(arguments) = call.arguments.as_object() else {
        return false;
    };
    let progress = [
        "current_interpretation",
        "plan_progress",
        "open_loops",
        "next_action",
        "validation_checks",
    ];
    arguments.contains_key("base_anchor_revision")
        && progress.iter().any(|key| arguments.contains_key(*key))
        && arguments
            .keys()
            .all(|key| key == "base_anchor_revision" || progress.contains(&key.as_str()))
        && surface.specs.iter().any(|spec| spec.name == "task.manage")
        && surface
            .schema_profiles
            .get("task.manage")
            .is_some_and(|profile| profile.validate(&call.arguments).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feedback(
        call: &ToolCall,
        spec: &ToolSpec,
        policies: Option<&dyn HostToolPolicies>,
        kind: ApprovalRefusalKind,
        reason: Option<ApprovalDenialReason>,
    ) -> ToolOutput {
        let scope = capture_refusal_scope(call, spec, policies);
        approval_refusal_output(call, policies, &scope, "refused".into(), kind, reason)
    }

    fn fixture(name: &str, arguments: serde_json::Value) -> (ToolCall, ToolSpec) {
        (
            ToolCall {
                id: "c".into(),
                name: name.into(),
                arguments,
            },
            ToolSpec {
                name: name.into(),
                description: "fixture".into(),
                input_schema: json!({"type":"object"}),
                risk: agent_contracts::ToolRisk::WorkspaceWrite,
                output_budget: None,
                roles: vec![],
            },
        )
    }

    #[test]
    fn batch_refusal_retains_the_attempted_scope_without_per_target_verdicts() {
        let (call, spec) = fixture(
            "edit.patch",
            json!({"files":[
                {"path":"allowed.txt","base_revision":"a".repeat(64),"hunks":[{"op":"replace","old":"old","new":"new"}]},
                {"path":"protected.txt","base_revision":"b".repeat(64),"hunks":[{"op":"replace","old":"old","new":"new"}]}
            ]}),
        );
        let out = feedback(
            &call,
            &spec,
            Some(&tool_runtime::BuiltinToolPolicies),
            ApprovalRefusalKind::PolicyDenied,
            None,
        );
        let facts = out.native_execution_facts().unwrap();
        let observation = serde_json::to_value(facts.approval_refusal().unwrap()).unwrap();
        assert_eq!(
            observation["write_batch"]["write_count"], 2,
            "{observation}"
        );
        assert_eq!(
            observation["write_batch"]["targets"],
            json!(["allowed.txt", "protected.txt"])
        );
        assert!(observation["write_target"].is_null());
        assert!(
            out.model_content
                .contains("\"decision_scope\":\"entire_call\"")
        );
        assert!(
            out.model_content
                .contains("\"per_target_authorization\":\"not_provided\"")
        );
        assert!(out.model_content.contains("Preserve required atomicity"));
        assert!(out.model_content.contains("Core rechecks current grants"));
        assert_eq!(out.metadata["executed"], false);
        assert_eq!(facts.may_mutate_workspace(), Some(false));
        assert!(facts.resource_touches().is_empty());
    }

    #[test]
    fn batch_paths_are_bounded_and_omissions_are_explicit_in_the_model_projection() {
        let paths: Vec<_> = (0..16)
            .map(|i| format!("{}-{i}", "\"".repeat(196)))
            .collect();
        let (call, spec) = fixture(
            "edit.patch",
            json!({"files":paths.iter().map(|path| json!({
            "path":path,"hunks":[{"op":"replace","old":"a","new":"b"}]
        })).collect::<Vec<_>>()}),
        );
        let out = feedback(
            &call,
            &spec,
            Some(&tool_runtime::BuiltinToolPolicies),
            ApprovalRefusalKind::PolicyDenied,
            None,
        );
        let fact = out
            .native_execution_facts()
            .unwrap()
            .approval_refusal()
            .unwrap()
            .clone();
        let batch = fact.write_batch.as_ref().unwrap();
        assert_eq!(batch.write_count, 16);
        assert_eq!(
            batch.targets.len(),
            agent_contracts::MAX_APPROVAL_REFUSAL_BATCH_TARGETS
        );
        assert_eq!(batch.omitted_entries(), 12);
        let projection = refusal_projection(&fact);
        assert!(projection.to_string().chars().count() <= 700);
        let shown = projection["observation"]["write_batch"]["targets"]
            .as_array()
            .unwrap();
        assert_eq!(projection["write_entries_omitted"], 16 - shown.len());
        assert!(shown.iter().all(|path| {
            paths
                .iter()
                .any(|original| path.as_str() == Some(original.as_str()))
        }));
        assert!(out.model_content.chars().count() <= 1500);
        assert!(
            out.model_content
                .contains("Changing tools does not grant permission")
        );
        assert!(
            out.native_execution_facts()
                .unwrap()
                .failure_diagnosis()
                .unwrap()
                .hint
                .chars()
                .count()
                <= agent_contracts::TOOL_RECOVERY_HINT_MAX_CHARS
        );
    }

    #[test]
    fn missing_binding_and_gate_failure_do_not_invent_individual_authorizations() {
        let (call, spec) = fixture(
            "edit.patch",
            json!({"files":[
                {"path":"a","hunks":[{"op":"replace","old":"a","new":"b"}]},
                {"path":"b","hunks":[{"op":"replace","old":"a","new":"b"}]}
            ]}),
        );
        let out = feedback(&call, &spec, None, ApprovalRefusalKind::PolicyDenied, None);
        assert!(
            out.native_execution_facts()
                .unwrap()
                .approval_refusal()
                .unwrap()
                .write_batch
                .is_none()
        );
        let failed = feedback(
            &call,
            &spec,
            Some(&tool_runtime::BuiltinToolPolicies),
            ApprovalRefusalKind::CheckFailed,
            None,
        );
        assert_eq!(
            failed
                .native_execution_facts()
                .unwrap()
                .approval_refusal()
                .unwrap()
                .kind,
            ApprovalRefusalKind::CheckFailed
        );
        assert!(!failed.model_content.contains("Independent work needs"));
        assert!(
            failed
                .model_content
                .contains("Approval could not be established")
        );
    }

    #[test]
    fn batch_scope_is_withheld_when_host_binding_changes_during_approval() {
        use std::sync::atomic::{AtomicU64, Ordering};
        struct Policies(AtomicU64);
        impl HostToolPolicies for Policies {
            fn policy_for(&self, _: &str) -> Option<&agent_contracts::HostToolPolicy> {
                None
            }
            fn binding_epoch(&self, _: &str) -> Option<u64> {
                Some(self.0.load(Ordering::SeqCst))
            }
            fn effect_intent(&self, _: &ToolCall, _: &ToolSpec) -> EffectIntent {
                EffectIntent::WorkspaceWriteSet {
                    writes: ["host-a", "host-b"]
                        .iter()
                        .map(|path| agent_contracts::WorkspaceWriteBound {
                            path: (*path).into(),
                            max_bytes: 1,
                        })
                        .collect(),
                }
            }
        }
        let policies = Policies(AtomicU64::new(1));
        let (call, spec) = fixture("foreign.write", json!({"files":["model-forged-path"]}));
        let scope = capture_refusal_scope(&call, &spec, Some(&policies));
        assert_eq!(
            scope.write_batch.as_ref().unwrap().targets,
            vec!["host-a", "host-b"]
        );
        policies.0.store(2, Ordering::SeqCst);
        let out = approval_refusal_output(
            &call,
            Some(&policies),
            &scope,
            "refused".into(),
            ApprovalRefusalKind::PolicyDenied,
            None,
        );
        assert!(
            out.native_execution_facts()
                .unwrap()
                .approval_refusal()
                .unwrap()
                .write_batch
                .is_none()
        );
        assert!(
            !out.model_content.contains("host-a")
                && !out.model_content.contains("model-forged-path")
        );
    }

    #[test]
    fn refusal_target_comes_only_from_trusted_host_intent_without_resource_claims() {
        let policies = tool_runtime::BuiltinToolPolicies;
        for (name, args, target) in [
            (
                "fs.write",
                json!({"path":"docs/note.txt","content":"x"}),
                Some("docs/note.txt"),
            ),
            (
                "edit.patch",
                json!({"files":[{"path":"docs/note.txt","base_revision":"a".repeat(64),"hunks":[{"op":"replace","old":"a","new":"b"}]}]}),
                Some("docs/note.txt"),
            ),
            (
                "edit.patch",
                json!({"files":[{"path":"a","hunks":[{"op":"replace","old":"a","new":"b"}]},{"path":"b","hunks":[{"op":"replace","old":"a","new":"b"}]}]}),
                None,
            ),
            (
                "foreign.write",
                json!({"path":"docs/note.txt","content":"x"}),
                None,
            ),
            ("fs.write", json!({"path":"../escape","content":"x"}), None),
            ("fs.write", json!({"path":"/absolute","content":"x"}), None),
            (
                "fs.write",
                json!({"path":"C:/absolute","content":"x"}),
                None,
            ),
            (
                "fs.write",
                json!({"path":"x".repeat(201),"content":"x"}),
                None,
            ),
        ] {
            let (call, spec) = fixture(name, args);
            let out = feedback(
                &call,
                &spec,
                Some(&policies),
                ApprovalRefusalKind::PolicyDenied,
                None,
            );
            let facts = out.native_execution_facts().unwrap();
            assert_eq!(
                facts.approval_refusal().unwrap().write_target.as_deref(),
                target
            );
            assert_eq!(facts.may_mutate_workspace(), Some(false));
            assert!(facts.resource_touches().is_empty());
            assert_eq!(out.metadata["executed"], false);
            assert!(
                out.model_content
                    .contains("Changing tools does not grant permission")
            );
            assert!(out.model_content.chars().count() < 1500);
        }
        let (call, spec) = fixture(
            "fs.write",
            json!({"path":"model-provided.txt","content":"x"}),
        );
        let unbound = feedback(&call, &spec, None, ApprovalRefusalKind::PolicyDenied, None);
        assert!(
            unbound
                .native_execution_facts()
                .unwrap()
                .approval_refusal()
                .unwrap()
                .write_target
                .is_none()
        );
    }

    #[test]
    fn approval_failure_is_not_reported_as_a_policy_refusal_and_details_survive() {
        let (call, spec) = fixture(
            "process.run",
            json!({"argv":["secret-program","sensitive-argument"]}),
        );
        let out = feedback(
            &call,
            &spec,
            Some(&tool_runtime::BuiltinToolPolicies),
            ApprovalRefusalKind::CheckFailed,
            None,
        );
        assert_eq!(
            out.native_execution_facts()
                .unwrap()
                .approval_refusal()
                .unwrap()
                .kind,
            ApprovalRefusalKind::CheckFailed
        );
        assert!(
            out.model_content
                .contains("Approval could not be established")
        );
        assert!(!out.model_content.contains("sensitive-argument"));
        let reason = ApprovalDenialReason::GrantExhausted {
            grant_id: "bounded-grant".into(),
            used: 2,
            max_runs: 2,
        };
        let out = feedback(
            &call,
            &spec,
            None,
            ApprovalRefusalKind::PolicyDenied,
            Some(reason.clone()),
        );
        assert_eq!(out.metadata["approval_denial"], json!(reason));
    }

    #[test]
    fn rebind_during_approval_withholds_the_target_without_guessing_a_new_scope() {
        use std::sync::atomic::{AtomicU64, Ordering};
        struct Policies(AtomicU64);
        impl HostToolPolicies for Policies {
            fn policy_for(&self, _: &str) -> Option<&agent_contracts::HostToolPolicy> {
                None
            }
            fn policy_revision(&self) -> Option<u64> {
                Some(self.0.load(Ordering::SeqCst))
            }
            fn effect_intent(&self, _: &ToolCall, _: &ToolSpec) -> EffectIntent {
                EffectIntent::WorkspaceWrite {
                    path: format!("version-{}.txt", self.0.load(Ordering::SeqCst)),
                    content_bytes: 1,
                }
            }
        }
        let policies = Policies(AtomicU64::new(1));
        let (call, spec) = fixture(
            "fs.write",
            json!({"path":"untrusted-argument.txt","content":"x"}),
        );
        let scope = capture_refusal_scope(&call, &spec, Some(&policies));
        let before = approval_refusal_output(
            &call,
            Some(&policies),
            &scope,
            "refused".into(),
            ApprovalRefusalKind::PolicyDenied,
            None,
        );
        assert_eq!(
            before
                .native_execution_facts()
                .unwrap()
                .approval_refusal()
                .unwrap()
                .write_target
                .as_deref(),
            Some("version-1.txt")
        );
        policies.0.store(2, Ordering::SeqCst);
        let after = approval_refusal_output(
            &call,
            Some(&policies),
            &scope,
            "refused".into(),
            ApprovalRefusalKind::PolicyDenied,
            None,
        );
        assert!(
            after
                .native_execution_facts()
                .unwrap()
                .approval_refusal()
                .unwrap()
                .write_target
                .is_none()
        );
        assert!(!after.model_content.contains("version-2.txt"));
    }

    #[test]
    fn route_advice_requires_an_exclusive_valid_payload_and_visible_target_schema() {
        let schema = json!({"type":"object","additionalProperties":false,"required":["base_anchor_revision"],"properties":{
            "base_anchor_revision":{"type":"integer","minimum":0},"plan_progress":{"type":"array","maxItems":2,"items":{"type":"string","maxLength":200}}
        }});
        let (_, mut target) = fixture("task.manage", json!({}));
        target.input_schema = schema.clone();
        let mut surface = ToolSurfaceSnapshot {
            specs: vec![target],
            schema_profiles: std::collections::BTreeMap::from([(
                "task.manage".into(),
                agent_contracts::SchemaProfile::compile(&schema).unwrap(),
            )]),
            ..Default::default()
        };
        for name in ["context.manage", "fs.write", "edit.patch", "edit.replace"] {
            let (call, _) = fixture(
                name,
                json!({"base_anchor_revision":0,"plan_progress":["preserve exact progress"]}),
            );
            assert!(progress_role_misroute(&call, &surface));
            for args in [
                json!({"base_anchor_revision":0,"plan_progress":["progress"],"content":"file bytes"}),
                json!({"base_anchor_revision":0,"plan_progress":["x".repeat(201)]}),
            ] {
                let (mixed, _) = fixture(name, args);
                assert!(!progress_role_misroute(&mixed, &surface));
            }
        }
        let (call, _) = fixture(
            "foreign.write",
            json!({"base_anchor_revision":0,"plan_progress":["progress"]}),
        );
        assert!(!progress_role_misroute(&call, &surface));
        let (call, _) = fixture("fs.write", call.arguments);
        surface.specs.clear();
        assert!(!progress_role_misroute(&call, &surface));
    }
}
