//! Bounded regeneration of rejected model responses. This is operational
//! history inside ExecutionState, never effect replay or completion authority.
use super::ExecutionState;

const MAX_CONSECUTIVE: u8 = 3;
const MAX_CONSECUTIVE_MALFORMED: u8 = 2;
const MAX_WINDOW_ATTEMPTS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ModelOutputRejection {
    #[default]
    OutputLimit,
    MalformedToolCall,
}

impl ModelOutputRejection {
    fn is_output_limit(&self) -> bool {
        *self == Self::OutputLimit
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct VerifiedRecoveryWindow {
    workspace_revision: u64,
    attempts_at_start: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelOutputRecovery {
    attempts: usize,
    consecutive: u8,
    #[serde(default, skip_serializing_if = "ModelOutputRejection::is_output_limit")]
    last_rejection: ModelOutputRejection,
    /// High-water mark even when an older workspace is restored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    verified_window: Option<VerifiedRecoveryWindow>,
}

impl ExecutionState {
    fn verified_output_workspace(&self) -> Option<u64> {
        (self.workspace_revision > 0
            && self.verifications.iter().any(|fact| {
                fact.source_tool_name == "verify.run"
                    && fact.recipe_observation.as_ref().is_some_and(|observation| {
                        observation.exited && observation.source_read_only
                    })
                    && self.is_current_exact_evidence(fact)
            }))
        .then_some(self.workspace_revision)
    }

    pub(crate) fn record_verified_output_progress(&mut self) {
        let verified = self.verified_output_workspace();
        if let Some(state) = self.model_output_recovery.as_mut() {
            state.advance_verified_window(verified);
        }
    }

    pub(crate) fn reserve_model_output_recovery(
        &mut self,
        rejection: ModelOutputRejection,
    ) -> bool {
        let verified = self.verified_output_workspace();
        let state = self
            .model_output_recovery
            .get_or_insert_with(Default::default);
        if state.attempts >= crate::autonomy::MAX_AUTONOMOUS_DECISIONS
            || state.consecutive >= MAX_CONSECUTIVE
            || (rejection == ModelOutputRejection::MalformedToolCall
                && state.consecutive >= MAX_CONSECUTIVE_MALFORMED)
        {
            return false;
        }
        state.advance_verified_window(verified);
        let window_start = state.window_start(self.workspace_revision);
        if state.attempts.saturating_sub(window_start) >= MAX_WINDOW_ATTEMPTS {
            return false;
        }
        state.attempts += 1;
        state.consecutive += 1;
        state.last_rejection = rejection;
        true
    }

    pub(crate) fn settle_output_limit_recovery(&mut self) {
        if let Some(state) = self.model_output_recovery.as_mut() {
            state.consecutive = 0;
            state.last_rejection = ModelOutputRejection::OutputLimit;
        }
    }

    pub(crate) fn merge_live_output_recovery(&mut self, live: &Self) {
        if let Some(current) = &live.model_output_recovery {
            let state = self
                .model_output_recovery
                .get_or_insert_with(Default::default);
            if current.consecutive > state.consecutive
                || (current.consecutive > 0
                    && current.consecutive == state.consecutive
                    && current.attempts >= state.attempts)
            {
                state.last_rejection = current.last_rejection;
            }
            state.attempts = state.attempts.max(current.attempts);
            state.consecutive = state.consecutive.max(current.consecutive);
            if let Some(live_window) = &current.verified_window {
                match state.verified_window.as_mut() {
                    Some(saved) if saved.workspace_revision == live_window.workspace_revision => {
                        saved.attempts_at_start =
                            saved.attempts_at_start.min(live_window.attempts_at_start);
                    }
                    saved
                        if saved.as_ref().is_none_or(|saved| {
                            saved.workspace_revision < live_window.workspace_revision
                        }) =>
                    {
                        state.verified_window = Some(live_window.clone())
                    }
                    _ => {}
                }
            }
        }
    }

    pub(crate) fn output_limit_recovery_note(
        &self,
        report_chars: Option<usize>,
        text_only: bool,
    ) -> Option<String> {
        let state = self
            .model_output_recovery
            .as_ref()
            .filter(|state| state.consecutive > 0)?;
        if state.last_rejection == ModelOutputRejection::MalformedToolCall {
            let guidance = if text_only {
                "Only the accepted observations are available for this reply."
            } else if state.consecutive == 1 {
                "Choose a single next tool and send its complete, small JSON object. Send later tools in separate decisions."
            } else if report_chars.is_some() {
                "Use one small complete tool call for any remaining verification. If existing results already cover the directive, deliver the verified result in one standalone final answer."
            } else {
                "Choose one immediate step with small arguments. Use a single complete tool call with unique object keys and escaped JSON strings."
            };
            return Some(format!(
                "MODEL TOOL CALL RECOVERY: The previous response had malformed tool arguments. No tool calls from that response were executed. Continue from the accepted observations and original directive. {guidance}"
            ));
        }
        let next = if text_only {
            "Only the accepted observations are available for this reply.".to_owned()
        } else {
            report_chars.map_or(
            "Continue from the accepted observations. Choose one immediate tool step with a small, complete JSON object, or give a short reply. Split long edits into bounded parts.".into(),
            |chars| format!(
                "If the current recipe results cover the request, give a short final answer now. If the reporting tool is available, one standalone ready_for_review with final_answer is also accepted. Keep the reply around {chars} characters with the result and requested evidence. Use one small tool call if a required check is still missing.",
            ),
        )
        };
        let used = state
            .attempts
            .saturating_sub(state.window_start(self.workspace_revision));
        Some(format!(
            "MODEL OUTPUT LIMIT RECOVERY: attempt {}/{MAX_CONSECUTIVE}, recovery window {}/{MAX_WINDOW_ATTEMPTS}, task recoveries {}. The previous model response reached its output allowance and was rejected. No tool calls from that response were executed. {next} Keep the existing permissions and budgets.",
            state.consecutive, used, state.attempts
        ))
    }

    pub(crate) fn requests_serial_recovery_tools(&self) -> bool {
        self.model_output_recovery
            .as_ref()
            .is_some_and(|state| state.consecutive > 0)
    }

    pub(crate) fn validate_output_limit_recovery(&self) -> Result<(), String> {
        if self.model_output_recovery.as_ref().is_some_and(|state| {
            state.attempts == 0
                || state.attempts > crate::autonomy::MAX_AUTONOMOUS_DECISIONS
                || state.consecutive > MAX_CONSECUTIVE
                || usize::from(state.consecutive) > state.attempts
                || (state.last_rejection == ModelOutputRejection::MalformedToolCall
                    && !(1..=MAX_CONSECUTIVE_MALFORMED).contains(&state.consecutive))
                || state.verified_window.as_ref().map_or(
                    state.attempts > MAX_WINDOW_ATTEMPTS,
                    |window| {
                        window.workspace_revision == 0 || window.attempts_at_start > state.attempts
                    },
                )
        }) {
            return Err("invalid model output recovery budget".into());
        }
        Ok(())
    }
}

impl ModelOutputRecovery {
    fn advance_verified_window(&mut self, verified: Option<u64>) {
        if let Some(workspace_revision) = verified
            && self
                .verified_window
                .as_ref()
                .is_none_or(|window| workspace_revision > window.workspace_revision)
        {
            self.verified_window = Some(VerifiedRecoveryWindow {
                workspace_revision,
                attempts_at_start: self.attempts,
            });
        }
    }

    fn window_start(&self, workspace_revision: u64) -> usize {
        // Earned recovery headroom applies to work after that verification.
        // Later directives can invalidate the receipt as completion evidence,
        // while an older restored revision cannot use this headroom.
        self.verified_window
            .as_ref()
            .filter(|window| workspace_revision >= window.workspace_revision)
            .map_or(0, |window| window.attempts_at_start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::state::{VerificationFact, VerificationRecipeObservation};
    use ModelOutputRejection::{MalformedToolCall, OutputLimit};
    use agent_contracts::{ContentDigest, VerificationProbe};

    fn set_verified_workspace(state: &mut ExecutionState, workspace_revision: u64) {
        state.workspace_revision = workspace_revision;
        let digest = ContentDigest::sha256_bytes(b"fixture proof");
        state.verifications = vec![VerificationFact {
            summary: "fixture recipe passed".into(),
            ok: true,
            turn: 1,
            anchor_revision: state.verification.spec_revision,
            workspace_revision,
            source_tool_name: "verify.run".into(),
            argument_digest: digest.to_string(),
            verification_identity: digest.to_string(),
            directive_revision: state.directive_revision,
            evidence_ref: None,
            recipe_provenance: None,
            observation_window_ms: Some((1, 2)),
            recipe_observation: Some(Box::new(VerificationRecipeObservation {
                reported_counts: None,
                reported_selection: None,
                procedural_receipt: None,
                probe: VerificationProbe {
                    recipe_id: "billing".into(),
                    recipe_revision: "1".into(),
                    definition_digest: format!("sha256-{digest}"),
                },
                purpose: None,
                exited: true,
                source_read_only: true,
                source_digest: Some(digest),
                source_scope: Default::default(),
                source_changed: false,
                source_unconfirmed: false,
                read_only_failure_witness: None,
                failure_excerpt: None,
                comparable_failure_exit: None,
            })),
        }];
    }

    #[test]
    fn output_recovery_streak_and_total_survive_roundtrip_without_new_credit() {
        let mut state = ExecutionState::default();
        for _ in 0..3 {
            assert!(state.reserve_model_output_recovery(OutputLimit));
        }
        assert!(!state.reserve_model_output_recovery(OutputLimit));
        let mut state: ExecutionState =
            serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
        assert!(!state.reserve_model_output_recovery(OutputLimit));
        for _ in 3..8 {
            state.settle_output_limit_recovery();
            assert!(state.output_limit_recovery_note(None, false).is_none());
            assert!(state.reserve_model_output_recovery(OutputLimit));
        }
        state.settle_output_limit_recovery();
        assert!(!state.reserve_model_output_recovery(OutputLimit));
        state.validate_output_limit_recovery().unwrap();
    }

    #[test]
    fn output_recovery_checkpoint_rejects_invalid_budgets_and_loads_legacy_none() {
        let state = ExecutionState::default();
        let mut wire = serde_json::to_value(&state).unwrap();
        assert!(wire.get("model_output_recovery").is_none());
        let legacy: ExecutionState = serde_json::from_value(wire.clone()).unwrap();
        assert!(legacy.output_limit_recovery_note(None, false).is_none());
        for (attempts, consecutive) in [(0, 0), (9, 0), (2, 3), (4, 4)] {
            wire["model_output_recovery"] =
                serde_json::json!({"attempts":attempts,"consecutive":consecutive});
            let state: ExecutionState = serde_json::from_value(wire.clone()).unwrap();
            assert!(super::super::validate_resume(&state).is_err());
        }
    }

    #[test]
    fn text_only_recovery_keeps_non_execution_without_requesting_a_call() {
        for reason in [OutputLimit, MalformedToolCall] {
            let mut state = ExecutionState::default();
            assert!(state.reserve_model_output_recovery(reason));
            let note = state.output_limit_recovery_note(Some(512), true).unwrap();
            assert!(note.contains("No tool calls from that response were executed."));
            assert!(!note.contains("ready_for_review") && !note.contains("small tool call"));
        }
    }

    #[test]
    fn a_short_recipe_report_is_optional_after_a_rejected_response() {
        let mut state = ExecutionState::default();
        assert!(state.reserve_model_output_recovery(OutputLimit));
        let note = state.output_limit_recovery_note(Some(512), false).unwrap();
        assert!(note.contains("If the current recipe results cover the request"));
        assert!(note.contains("512 characters"));
        assert!(note.contains("No tool calls from that response were executed."));
        assert!(
            !state
                .output_limit_recovery_note(None, false)
                .unwrap()
                .contains("ready_for_review")
        );
        state.settle_output_limit_recovery();
        assert!(state.output_limit_recovery_note(Some(512), false).is_none());
    }

    #[test]
    fn malformed_tool_arguments_share_the_bounded_recovery_window_after_restore() {
        let mut state = ExecutionState::default();
        assert!(state.reserve_model_output_recovery(MalformedToolCall));
        let mut restored: ExecutionState =
            serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
        restored.validate_output_limit_recovery().unwrap();
        assert!(restored.reserve_model_output_recovery(MalformedToolCall));
        assert!(!restored.reserve_model_output_recovery(MalformedToolCall));
        assert!(
            restored
                .output_limit_recovery_note(Some(512), false)
                .unwrap()
                .contains("MODEL TOOL CALL RECOVERY")
        );
        restored.settle_output_limit_recovery();
        for _ in 2..MAX_WINDOW_ATTEMPTS {
            assert!(restored.reserve_model_output_recovery(OutputLimit));
            restored.settle_output_limit_recovery();
        }
        assert!(!restored.reserve_model_output_recovery(MalformedToolCall));
    }

    #[test]
    fn mixed_rejections_after_restore_share_one_streak_and_window() {
        let mut state = ExecutionState::default();
        assert!(state.reserve_model_output_recovery(OutputLimit));
        assert!(state.requests_serial_recovery_tools());
        let mut restored: ExecutionState =
            serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
        assert!(restored.reserve_model_output_recovery(MalformedToolCall));
        assert!(restored.requests_serial_recovery_tools());
        restored.validate_output_limit_recovery().unwrap();
        assert!(!restored.reserve_model_output_recovery(MalformedToolCall));
        assert!(restored.reserve_model_output_recovery(OutputLimit));
        assert!(!restored.reserve_model_output_recovery(OutputLimit));
        assert!(!restored.reserve_model_output_recovery(MalformedToolCall));
        restored.settle_output_limit_recovery();
        assert!(!restored.requests_serial_recovery_tools());
        for _ in 3..MAX_WINDOW_ATTEMPTS {
            assert!(restored.reserve_model_output_recovery(MalformedToolCall));
            restored.settle_output_limit_recovery();
        }
        assert!(!restored.reserve_model_output_recovery(OutputLimit));
        restored.validate_output_limit_recovery().unwrap();
    }

    #[test]
    fn earned_headroom_survives_the_next_directive_and_cold_restore() {
        let mut state = ExecutionState {
            workspace_revision: 1,
            ..Default::default()
        };
        for _ in 0..MAX_WINDOW_ATTEMPTS {
            assert!(state.reserve_model_output_recovery(OutputLimit));
            state.settle_output_limit_recovery();
        }

        set_verified_workspace(&mut state, 2);
        state.record_verified_output_progress();
        state.validate_output_limit_recovery().unwrap();
        let mut restored: ExecutionState =
            serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();

        restored.directive_revision += 1;
        restored.workspace_revision = 3;
        assert!(restored.verified_output_workspace().is_none());
        assert!(restored.reserve_model_output_recovery(MalformedToolCall));
        assert!(restored.reserve_model_output_recovery(MalformedToolCall));
        assert!(!restored.reserve_model_output_recovery(MalformedToolCall));
        restored.settle_output_limit_recovery();
        for _ in 2..MAX_WINDOW_ATTEMPTS {
            assert!(restored.reserve_model_output_recovery(OutputLimit));
            restored.settle_output_limit_recovery();
        }
        assert!(!restored.reserve_model_output_recovery(MalformedToolCall));
        assert_eq!(
            restored.model_output_recovery.unwrap().attempts,
            2 * MAX_WINDOW_ATTEMPTS,
        );
    }

    #[test]
    fn verified_workspace_advances_recovery_without_refunding_lifetime_spend() {
        let mut state = ExecutionState::default();
        set_verified_workspace(&mut state, 1);
        for _ in 0..MAX_WINDOW_ATTEMPTS {
            assert!(state.reserve_model_output_recovery(OutputLimit));
            state.settle_output_limit_recovery();
        }
        let mut older = state.clone();
        assert!(!state.reserve_model_output_recovery(OutputLimit));
        state.workspace_revision = 2;
        assert!(
            !state.reserve_model_output_recovery(OutputLimit),
            "an unverified write"
        );

        set_verified_workspace(&mut state, 2);
        assert!(state.reserve_model_output_recovery(OutputLimit));
        let state: ExecutionState =
            serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
        assert!(
            state
                .output_limit_recovery_note(None, false)
                .unwrap()
                .contains("task recoveries 9")
        );
        state.validate_output_limit_recovery().unwrap();

        older.merge_live_output_recovery(&state);
        assert!(
            !older.reserve_model_output_recovery(OutputLimit),
            "an older checkpoint"
        );
        older.settle_output_limit_recovery();
        set_verified_workspace(&mut older, 2);
        for _ in 1..MAX_WINDOW_ATTEMPTS {
            assert!(older.reserve_model_output_recovery(OutputLimit));
            older.settle_output_limit_recovery();
        }
        assert!(
            !older.reserve_model_output_recovery(OutputLimit),
            "rechecking the same workspace"
        );
    }
}
