//! A local operator may report what happened *after* an answer was
//! delivered. These are observations about a route, not task authority.
use super::*;
use crate::execution::task_notes::guide_learning::Holds;
use agent_contracts::{AgentError, AgentResult, GuideResultView, ReplyResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Check {
    pub recipe: ContentDigest,
    pub source: ContentDigest,
    pub passed: bool,
}

impl Check {
    pub(crate) fn identity(probe: &agent_contracts::VerificationProbe) -> Option<ContentDigest> {
        Some(ContentDigest::sha256_bytes(
            &serde_json::to_vec(probe).ok()?,
        ))
    }
}

pub(crate) fn inputs<'a>(files: impl Iterator<Item = (&'a str, &'a str)>) -> Option<ContentDigest> {
    let mut versions = BTreeMap::new();
    for (path, rev) in files {
        if path.is_empty()
            || rev.is_empty()
            || versions.insert(path, rev).is_some_and(|old| old != rev)
        {
            return None;
        }
    }
    if versions.is_empty() || versions.len() > MAX_TASK_NOTE_SOURCES {
        return None;
    }
    Some(ContentDigest::sha256_bytes(
        &serde_json::to_vec(&versions).ok()?,
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Feedback {
    pub revision: u64,
    pub result: ReplyResult,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<agent_contracts::GuideFeedbackReason>,
}

impl Feedback {
    /// A report never overwrites a later operator decision, including
    /// withdrawal. All classes of retained answers share these rules.
    pub(crate) fn revised(
        current: Option<Self>,
        expected: u64,
        result: ReplyResult,
        reason: Option<agent_contracts::GuideFeedbackReason>,
        observed: Option<agent_contracts::GuideInvestigation>,
        paused: bool,
    ) -> Option<Self> {
        if current.map_or(0, |f| f.revision) != expected
            || current.is_some_and(|f| f.result == result)
            || (current.is_none() && result == ReplyResult::Withdrawn)
            || (result != ReplyResult::Withdrawn && paused)
        {
            return None;
        }
        let next = Self {
            revision: expected.checked_add(1)?,
            result,
            reason,
        };
        next.valid_for(observed).then_some(next)
    }

    pub(super) fn valid_for(self, observed: Option<agent_contracts::GuideInvestigation>) -> bool {
        self.revision > 0
            && (self.result != ReplyResult::Withdrawn || self.revision > 1)
            && self
                .reason
                .is_none_or(|reason| reason.valid_for(self.result, observed))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Strategy {
    TestDirect,
    TestGuide,
    ReviewTrial,
    RecheckTest,
    InspectFailure,
    CompareChecks,
    RecheckGuide,
    RecheckDirect,
    RecheckBoth,
    TryDirect,
    TryGuide,
}

impl Strategy {
    pub(crate) fn about_test(self) -> bool {
        matches!(
            self,
            Self::RecheckTest | Self::InspectFailure | Self::CompareChecks
        )
    }

    pub(crate) fn guidance(self) -> &'static str {
        match self {
            Self::TestDirect => {
                "A model proposed direct inspection. Test it only if relevant. Keep the same evidence and check current sources."
            }
            Self::TestGuide => {
                "A model proposed a guide lookup. Test it only if relevant. Verify the original sources."
            }
            Self::ReviewTrial => {
                "Choose independently using the current evidence. An earlier proposal needs review."
            }
            Self::RecheckTest => {
                "A prior check on matching inputs failed. Inspect the failure or verify independently if authorized. Never infer a current pass from a memory."
            }
            Self::InspectFailure => {
                "A recheck failed again on matching inputs. Compare the failing test with current code before deciding whether another run would help."
            }
            Self::CompareChecks => {
                "Checks disagreed on matching inputs. Compare the test conditions and dependencies. Establish the current outcome independently."
            }
            Self::RecheckGuide => {
                "A reply using this guide needed correction. Start from current code or check beyond the suggested lines. Reassess the guide after checking."
            }
            Self::RecheckDirect => {
                "A direct reply needed correction. Consider the guide as a second lead. Check current sources."
            }
            Self::RecheckBoth => {
                "Both routes have replies needing correction. Check the originals independently and resolve decisive gaps."
            }
            Self::TryDirect => {
                "Direct reads worked on multiple tasks. Try known sources if relevant. Recheck this case."
            }
            Self::TryGuide => {
                "Guided reads worked on multiple tasks. Consider lookup and verify the current originals."
            }
        }
    }
}

impl Outcome {
    pub(crate) fn needs_correction(&self) -> bool {
        self.feedback
            .is_some_and(|f| f.result == ReplyResult::NeedsCorrection)
    }

    fn view(&self, holds: &Holds, in_method_reserve: bool) -> GuideResultView {
        GuideResultView {
            turn_id: self.turn,
            memory_id: self.key.memory_id,
            guide_revision: self.key.revision,
            used_guide: self.route == Route::Guide,
            read_followup: self.followup.is_some(),
            in_method_reserve,
            effort: self.effort(),
            check_passed: self.check.map(|c| c.passed),
            learning_paused: holds.paused(self.key),
            feedback_revision: self.feedback.map_or(0, |f| f.revision),
            result: self.feedback.map(|f| f.result),
            reason: self.feedback.and_then(|f| f.reason),
        }
    }
}

impl History {
    /// Only for an explicit management listing by this task's model.
    /// These are reply counts. No cross-task votes or raw text appear here.
    pub(crate) fn local_results(&self, owner: TaskId, key: Key) -> [u8; 4] {
        let mut counts = [0; 4];
        for r in self.0.iter().filter(|r| r.key == key && r.owner == owner) {
            match r.feedback.map(|f| f.result) {
                Some(ReplyResult::Worked) => counts[0] += 1,
                Some(ReplyResult::NeedsCorrection) => counts[1] += 1,
                _ => {}
            }
            if let Some(c) = r.check {
                counts[2 + usize::from(!c.passed)] += 1;
            }
        }
        counts
    }

    pub(crate) fn disputed(&self, key: Key, extension: ReadExtension) -> bool {
        self.0.iter().any(|row| {
            row.key == key
                && row.needs_correction()
                && row.extension.or(row.followup).is_some_and(|r| {
                    ReadExtension {
                        prompted: false,
                        ..r
                    } == extension
                })
        })
    }

    pub(crate) fn views(&self, owner: TaskId, holds: &Holds) -> Vec<GuideResultView> {
        self.0
            .iter()
            .rev()
            .filter(|row| row.owner == owner && row.inputs.is_some())
            .map(|row| row.view(holds, self.in_reserve(row.turn)))
            .collect()
    }

    pub(crate) fn has_results(&self, key: Key) -> bool {
        self.0.iter().any(|r| {
            r.key == key
                && (r.check.is_some_and(|c| !c.passed)
                    || r.feedback
                        .is_some_and(|f| f.result != ReplyResult::Withdrawn))
        })
    }

    pub(crate) fn has_check(&self, key: Key, inputs: ContentDigest, recipe: ContentDigest) -> bool {
        self.0.iter().any(|r| {
            r.key == key
                && r.inputs == Some(inputs)
                && r.check.is_some_and(|c| {
                    c.recipe == recipe
                        && (!c.passed
                            || r.feedback
                                .is_some_and(|f| f.result != ReplyResult::Withdrawn))
                })
        })
    }

    #[cfg(test)]
    pub(crate) fn report(
        &self,
        owner: TaskId,
        turn: TurnId,
        expected: u64,
        result: ReplyResult,
        holds: &Holds,
    ) -> AgentResult<(Self, u64)> {
        self.report_with_reason(owner, turn, expected, result, None, holds)
    }

    pub(crate) fn report_with_reason(
        &self,
        owner: TaskId,
        turn: TurnId,
        expected: u64,
        result: ReplyResult,
        reason: Option<agent_contracts::GuideFeedbackReason>,
        holds: &Holds,
    ) -> AgentResult<(Self, u64)> {
        let unavailable = || {
            AgentError::InvalidRequest(
                "guide result needs the retained reply and its current feedback revision".into(),
            )
        };
        self.validate(Some(owner)).map_err(|_| unavailable())?;
        let mut next = self.clone();
        let row = next
            .0
            .iter_mut()
            .find(|r| r.turn == turn && r.owner == owner && r.inputs.is_some())
            .ok_or_else(unavailable)?;
        let feedback = Feedback::revised(
            row.feedback,
            expected,
            result,
            reason,
            row.effort().map(|e| e.observed),
            holds.paused(row.key),
        )
        .ok_or_else(unavailable)?;
        row.feedback = Some(feedback);
        Ok((next, feedback.revision))
    }

    /// One vote per contributing task and route. A reported problem
    /// remains visible until withdrawn, amended or deliberately forgotten.
    /// Fresh, unreported replies and repeated prompts cannot drown it out.
    pub(crate) fn results<'a>(
        &'a self,
        owner: TaskId,
        key: Key,
        observed: ContentDigest,
        verifier: Option<(ContentDigest, ContentDigest)>,
        others: impl Iterator<Item = (TaskId, &'a Self)>,
    ) -> Option<Results> {
        let mut tasks = HashSet::new();
        let mut turns = HashSet::new();
        let mut accepted = [HashSet::new(), HashSet::new()];
        let mut tally = Results::default();
        for (task, history) in std::iter::once((owner, self)).chain(others.take(OTHER_TASKS)) {
            if !tasks.insert(task) {
                continue;
            }
            let mut positive = [None, None];
            let mut independent = [None, None];
            let mut negative = [false, false];
            for row in history
                .0
                .iter()
                .rev()
                .filter(|r| r.key == key && r.inputs == Some(observed))
            {
                if row.owner != task || !row.valid() || !turns.insert(row.turn) {
                    return None;
                }
                if let Some(check) = row.check {
                    if Some((check.recipe, check.source)) != verifier {
                        continue;
                    }
                    let i = usize::from(!check.passed);
                    tally.checks[i] += 1;
                    if row.strategy.is_some_and(Strategy::about_test) {
                        tally.retests[i] += 1;
                    }
                }
                let Some(f) = row.feedback else {
                    continue;
                };
                let index = usize::from(row.route == Route::Guide);
                match f.result {
                    ReplyResult::NeedsCorrection => negative[index] = true,
                    ReplyResult::Worked => {
                        positive[index].get_or_insert(row.question);
                        if row.strategy.is_none() {
                            independent[index].get_or_insert(row.question);
                        }
                    }
                    ReplyResult::Withdrawn => {}
                }
                if let Some(s) = row.strategy
                    && f.result != ReplyResult::Withdrawn
                {
                    let i = usize::from(f.result == ReplyResult::NeedsCorrection);
                    let switched = matches!(
                        (s, row.route),
                        (Strategy::RecheckGuide | Strategy::TryDirect, Route::Direct)
                            | (Strategy::RecheckDirect | Strategy::TryGuide, Route::Guide)
                    );
                    if switched {
                        tally.after[i] += 1;
                    }
                }
            }
            for index in 0..2 {
                let group = if index == 0 {
                    &mut tally.direct
                } else {
                    &mut tally.guide
                };
                if negative[index] {
                    group[1] += 1;
                } else if positive[index].is_some() {
                    group[0] += 1;
                    if let Some(question) = independent[index] {
                        accepted[index].insert(question);
                    }
                }
            }
        }
        tally.strategy = Some(match (tally.direct[1] > 0, tally.guide[1] > 0) {
            (true, true) => Strategy::RecheckBoth,
            (true, false) => Strategy::RecheckDirect,
            (false, true) => Strategy::RecheckGuide,
            (false, false) if tally.checks[1] > 0 && tally.checks[0] > 0 => Strategy::CompareChecks,
            (false, false) if tally.retests[1] > 0 => Strategy::InspectFailure,
            (false, false) if tally.checks[1] > 0 => Strategy::RecheckTest,
            (false, false) => match (accepted[0].len() >= 2, accepted[1].len() >= 2) {
                (true, false) if tally.guide[0] == 0 => Strategy::TryDirect,
                (false, true) if tally.direct[0] == 0 => Strategy::TryGuide,
                _ => return None,
            },
        });
        Some(tally)
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
pub(crate) struct Results {
    pub direct: [usize; 2],
    pub guide: [usize; 2],
    pub after: [usize; 2],
    pub checks: [usize; 2],
    pub retests: [usize; 2],
    pub strategy: Option<Strategy>,
}
