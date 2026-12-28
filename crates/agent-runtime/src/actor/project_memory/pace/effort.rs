//! A current decision about what still needs checking. Neither a
//! prediction nor a past correction can authorize another action.
use super::*;
use crate::actor::evidence_review::{admitted_file_window, unique_file_review_source};
use crate::execution::task_notes::guide_outcomes::{
    results::{Strategy, inputs},
    trials::State,
};
use agent_contracts::ToolCall;

pub(super) struct Choice {
    pub reason: &'static str,
    pub action: &'static str,
    pub guidance: &'static str,
}

fn decide(
    strategy: Strategy,
    trial: Option<State>,
    actions: usize,
    uncovered: bool,
    independent: bool,
) -> Option<Choice> {
    if actions == 0 {
        return None;
    }
    let (reason, disputed) = match strategy {
        Strategy::RecheckGuide | Strategy::RecheckDirect | Strategy::RecheckBoth => {
            ("reply_corrected", true)
        }
        Strategy::CompareChecks => ("mixed_checks", true),
        Strategy::InspectFailure | Strategy::RecheckTest => ("check_failed", true),
        Strategy::ReviewTrial => match trial? {
            State::Conflict => ("conflicting_trials", true),
            State::BasisCorrected | State::Counterexample => ("counterexample", true),
            _ => return None,
        },
        Strategy::TestDirect | Strategy::TestGuide => ("route_trial", false),
        Strategy::TryDirect | Strategy::TryGuide => ("earlier_reports", false),
    };
    let (action, guidance) = if uncovered {
        (
            "check_gap",
            "A quoted name is missing. Check whether it matters. Read only a decisive gap or answer with the supported facts and limits.",
        )
    } else if disputed && actions >= 3 && independent {
        (
            "independent_if_needed",
            "If a disputed inference matters, use research_scope with a neutral question, authorized paths and independent review. Otherwise check directly or answer if supported.",
        )
    } else if disputed && actions == 1 {
        (
            "last_check",
            "Only one tool round before the reply. Check the decisive uncertainty directly or answer with limits. Do not delegate.",
        )
    } else if disputed {
        (
            "compare_sources",
            "Compare the originals before relying on the disputed result. Only read further if a specific uncertainty could change the answer.",
        )
    } else {
        (
            "answer_if_supported",
            "Check each requested fact. If supported, answer now. A cheaper route or earlier report is not proof. Verify any decisive gap.",
        )
    };
    Some(Choice {
        reason,
        action,
        guidance,
    })
}

impl RuntimeActor {
    /// Only invoked for the first fully visible, current native batch of
    /// originals. Match the exact versions even when a guide was bypassed.
    pub(super) fn effort_choice(
        &self,
        input: &ModelInput,
        batch: &[ToolCall],
        actions: usize,
        research: Option<usize>,
        uncovered: bool,
    ) -> Option<Choice> {
        let turn = self.state.turn.as_ref()?;
        let (strategy, observed, trial) = turn.received_strategy(self.state.task_id?)?;
        let mut windows = Vec::new();
        for call in batch {
            let (output, facts) = unique_file_review_source(&turn.turn_frame, &call.id)?;
            windows.push(admitted_file_window(output, facts?)?);
        }
        if inputs(
            windows
                .iter()
                .map(|w| (w.path.as_str(), w.revision.as_deref().unwrap_or_default())),
        )? != observed
        {
            return None;
        }
        // The transport's bound must leave room for both a child read
        // and its report in addition to the parent's own reply/review.
        let independent = research.is_some_and(|n| n >= 2)
            && self
                .services
                .research()
                .is_some_and(|s| windows.iter().all(|w| s.contains_path(&w.path)))
            && input.tool_schemas.iter().any(|tool| {
                tool.name == agent_contracts::RESEARCH_REQUEST_TOOL
                    && tool.input_schema["properties"]["review"]["properties"]["intent"]["enum"]
                        .as_array()
                        .is_some_and(|options| options.iter().any(|v| v == "independent"))
            });
        decide(strategy, trial, actions, uncovered, independent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guide_effort_preserves_the_reply_and_never_invents_a_child_slot() {
        let strategy = Strategy::RecheckGuide;
        let choice =
            |rounds, gap, child| decide(strategy, None, rounds, gap, child).map(|c| c.action);
        assert_eq!(choice(0, false, true), None);
        assert_eq!(choice(1, false, true), Some("last_check"));
        assert_eq!(choice(2, false, true), Some("compare_sources"));
        assert_eq!(choice(3, false, true), Some("independent_if_needed"));
        assert_eq!(choice(5, false, false), Some("compare_sources"));
        assert_eq!(choice(8, true, true), Some("check_gap"));
        assert_eq!(
            decide(Strategy::TestGuide, None, 8, false, true)
                .unwrap()
                .action,
            "answer_if_supported"
        );
        assert!(decide(Strategy::ReviewTrial, Some(State::Proposed), 8, false, true).is_none());
        assert_eq!(
            decide(Strategy::ReviewTrial, Some(State::Conflict), 5, false, true)
                .unwrap()
                .reason,
            "conflicting_trials"
        );
    }
}
