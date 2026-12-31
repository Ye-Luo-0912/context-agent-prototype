//! A pre-read forecast, the evidence actually acquired, and the operator's
//! later report are three separate facts. No score is supplied by the reader.
use super::super::{MAX_STEPS, Route, results::Feedback};
use super::*;
use crate::execution::task_notes::guide_learning::Holds;
use agent_contracts::GuideFeedbackReason as Reason;
use agent_contracts::{GuideEffort, GuideExpectation, GuideInvestigation as Seen, GuideResultView};
use std::collections::{HashMap, VecDeque};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Forecast {
    pub profile: ContentDigest,
    pub expected: GuideExpectation,
    /// Acknowledged, same-forecast exposure. No claim of adherence or success.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_rule: Option<ContentDigest>,
}

impl Forecast {
    pub(crate) fn observed(self, r: &Outcome) -> Option<GuideEffort> {
        let m = r.method_use.as_deref()?;
        let g = r.grounding.as_deref()?;
        if self.profile.as_bytes() == &[0; 32]
            || self.review_rule.is_some_and(|id| id.as_bytes() == &[0; 32])
            || r.route != Route::Direct
            || m.ids.len() != 1
            || m.purpose.is_none()
            || m.scope.is_none()
            || r.inputs.is_none()
            || r.decisions != r.batches + 1 + r.closing.map_or(0, |v| v.reviews)
        {
            return None;
        }
        let files = u16::from(g.files);
        let observed = if let Some(x) = m.expanded.as_ref() {
            x.valid_for(r, m).then_some(Seen::Expanded)?
        } else {
            if m.fit != Some(Fit::Apply) || !m.supports_judgment(g) {
                return None;
            }
            match (r.batches, r.searches, r.check.is_some()) {
                (1, 0, false) if r.tools == files => Seen::Originals,
                (2, 1, false) if r.tools == files + 1 && m.traced_exception(g) => Seen::Search,
                (2, 0, true) if r.tools == files + 1 => Seen::Verification,
                _ => return None,
            }
        };
        Some(GuideEffort {
            expected: self.expected,
            observed,
            parent_decisions: r.decisions,
            child_decisions: 0,
        })
    }
}

impl Outcome {
    pub(crate) fn effort(&self) -> Option<GuideEffort> {
        self.method_use
            .as_ref()?
            .forecast
            .as_deref()?
            .observed(self)
    }
}

/// An independent review is never inserted into the ordinary route
/// comparisons. The binding covers one named case and its exact original
/// pages. No assistant claim, child quotation or file name is retained.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Reviewed {
    pub owner: TaskId,
    pub key: Key,
    pub turn: TurnId,
    pub question: ContentDigest,
    pub case: ContentDigest,
    pub forecast: Forecast,
    pub parent_decisions: u16,
    pub child_decisions: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feedback: Option<Feedback>,
}

#[derive(Serialize)]
struct Case {
    born: OperationId,
    scope: ContentDigest,
    focus: ContentDigest,
    purpose: Purpose,
    kind: Kind,
    policy_since: Option<u64>,
}
mod comparisons;
pub(crate) mod lessons;
use comparisons::{Comparison, Sample};
pub(crate) use comparisons::{Pair, Similar};
impl Source {
    pub(super) fn independent_binding(self) -> Option<ContentDigest> {
        Case {
            born: self.born,
            scope: self.scope?,
            focus: self.focus,
            purpose: self.purpose?,
            kind: self.kind,
            policy_since: self.policy_since,
        }
        .binding(self.inputs, self.evidence)
    }
    fn sibling(self, other: &Self) -> bool {
        other.active
            && other.scope.is_some()
            && other.scope != self.scope
            && self.owner == other.owner
            && self.stamp.edit.id == other.stamp.edit.id
            && self.focus == other.focus
            && self.kind == other.kind
            && self.purpose == other.purpose
            && self.inputs == other.inputs
            && self.evidence == other.evidence
    }
    fn matches_read(self, r: &Outcome, m: &Use) -> bool {
        m.ids == [self.born]
            && m.policy_since == self.policy_since
            && (self.expanded(r)
                || (r.evidence == self.evidence && self.grounded_response(r).is_some()))
    }
}
impl Case {
    fn binding(&self, inputs: ContentDigest, evidence: ContentDigest) -> Option<ContentDigest> {
        let fields = ("independent-effort.v1", self, inputs, evidence);
        Some(ContentDigest::sha256_bytes(
            &serde_json::to_vec(&fields).ok()?,
        ))
    }
}
impl Use {
    pub(crate) fn review_binding(
        &self,
        inputs: ContentDigest,
        evidence: ContentDigest,
    ) -> Option<ContentDigest> {
        let [born] = self.ids.as_slice() else {
            return None;
        };
        Case {
            born: *born,
            scope: self.scope?,
            focus: self.focus,
            purpose: self.purpose?,
            kind: self.check,
            policy_since: self.policy_since,
        }
        .binding(inputs, evidence)
    }
}

impl Reviewed {
    fn valid(&self) -> bool {
        !self.owner.0.is_nil()
            && !self.turn.0.is_nil()
            && self.key.revision > 0
            && self.forecast.profile.as_bytes() != &[0; 32]
            && self
                .forecast
                .review_rule
                .is_none_or(|id| id.as_bytes() != &[0; 32])
            && self.case.as_bytes() != &[0; 32]
            && (3..=MAX_STEPS).contains(&self.parent_decisions)
            && (2..=agent_contracts::MAX_RESEARCH_DECISIONS)
                .contains(&usize::from(self.child_decisions))
            && self
                .feedback
                .is_none_or(|f| f.valid_for(Some(Seen::Independent)))
    }

    fn effort(&self) -> GuideEffort {
        GuideEffort {
            expected: self.forecast.expected,
            observed: Seen::Independent,
            parent_decisions: self.parent_decisions,
            child_decisions: self.child_decisions,
        }
    }

    pub(crate) fn view(&self, holds: &Holds) -> GuideResultView {
        GuideResultView {
            turn_id: self.turn,
            memory_id: self.key.memory_id,
            guide_revision: self.key.revision,
            used_guide: false,
            read_followup: false,
            in_method_reserve: false,
            check_passed: None,
            effort: Some(self.effort()),
            learning_paused: holds.paused(self.key),
            feedback_revision: self.feedback.map_or(0, |v| v.revision),
            result: self.feedback.map(|v| v.result),
            reason: self.feedback.and_then(|f| f.reason),
        }
    }
}

const MAX_REVIEWS: usize = 2;

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Reviews(pub(crate) VecDeque<Reviewed>);

impl Reviews {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn validate(&self, owner: Option<TaskId>, ordinary: &History) -> Result<(), String> {
        let mut turns = ordinary.0.iter().map(|x| x.turn).collect::<HashSet<_>>();
        if self.0.len() > MAX_REVIEWS
            || self
                .0
                .iter()
                .any(|r| !r.valid() || owner.is_some_and(|t| t != r.owner) || !turns.insert(r.turn))
        {
            return Err("invalid independent review history".into());
        }
        Ok(())
    }

    pub(crate) fn record(&mut self, row: Reviewed) {
        if !row.valid()
            || row.feedback.is_some()
            || self
                .0
                .iter()
                .any(|x| x.owner != row.owner || x.turn == row.turn)
        {
            return;
        }
        if self.0.len() == MAX_REVIEWS {
            let Some(index) = self
                .0
                .iter()
                .enumerate()
                .filter(|(_, r)| {
                    !r.feedback
                        .is_some_and(|v| v.result == ReplyResult::NeedsCorrection)
                })
                .min_by_key(|(_, r)| r.feedback.is_some_and(|v| v.result == ReplyResult::Worked))
                .map(|(i, _)| i)
            else {
                return;
            };
            self.0.remove(index);
        }
        self.0.push_back(row);
    }
}

/// Overlapping counts of distinct retained tasks. Multiple answers from
/// one contributor cannot drown out a correction. Cooling also requires
/// different questions. Unknown outcomes never vote for a shortcut.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) struct Experience {
    #[serde(skip_serializing_if = "zero")]
    pub originals_worked: usize,
    #[serde(skip_serializing_if = "zero")]
    pub originals_corrected: usize,
    #[serde(skip_serializing_if = "zero")]
    pub checked_worked: usize,
    #[serde(skip_serializing_if = "zero")]
    pub checked_corrected: usize,
    #[serde(skip_serializing_if = "zero")]
    pub independent_worked: usize,
    #[serde(skip_serializing_if = "zero")]
    pub independent_corrected: usize,
    /// Actual child rounds of comparable rated deliveries. These bounds
    /// describe past work, not the price or success of the next review.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub child_rounds_min_max: Option<[u16; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub same_question: Option<Pair>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub other_fields: Option<Similar>,
    /// Separate observations from two other publications. These are never
    /// votes for the current case, route, cost savings or correctness.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub other_guides: Option<lessons::Across>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reported_reasons: Option<Reported>,
    #[serde(skip_serializing_if = "zero")]
    pub expected_less: usize,
    #[serde(skip_serializing_if = "zero")]
    pub expected_more: usize,
    #[serde(skip_serializing_if = "zero")]
    pub expanded: usize,
    #[serde(skip_serializing_if = "zero")]
    pub unrated: usize,
    #[serde(skip)]
    pub can_shorten: bool,
    #[serde(skip)]
    pub reconsider_check: bool,
}
fn zero(n: &usize) -> bool {
    *n == 0
}

impl Experience {
    pub(crate) fn needs_caution(&self) -> bool {
        self.originals_corrected
            + self.checked_corrected
            + self.independent_corrected
            + self.expanded
            > 0
    }
}

/// Operator reports from distinct tasks on the exact case. A positive delivery
/// can still carry a cost complaint. Reducing optional work needs different
/// tasks and questions. The counts alone never imply permission to stop.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) struct Reported {
    #[serde(skip_serializing_if = "no_count")]
    pub missed_condition: u8,
    #[serde(skip_serializing_if = "no_count")]
    pub premature_answer: u8,
    #[serde(skip_serializing_if = "no_count")]
    pub unproductive_search: u8,
    #[serde(skip_serializing_if = "no_count")]
    pub redundant_review: u8,
    #[serde(skip)]
    pub reconsider_search: bool,
    #[serde(skip)]
    pub reconsider_review: bool,
}

fn no_count(n: &u8) -> bool {
    *n == 0
}

impl Reported {
    fn from_tasks(tasks: &HashMap<TaskId, Contributions>) -> Option<Self> {
        let mut observed = Self::default();
        let mut searched = HashSet::new();
        let mut reviewed = HashSet::new();
        for task in tasks.values() {
            for (why, questions) in &task.reasons {
                match why {
                    Reason::MissedCondition => observed.missed_condition += 1,
                    Reason::PrematureAnswer => observed.premature_answer += 1,
                    Reason::UnproductiveSearch => {
                        observed.unproductive_search += 1;
                        searched.extend(questions.iter().copied());
                    }
                    Reason::RedundantReview => {
                        observed.redundant_review += 1;
                        reviewed.extend(questions.iter().copied());
                    }
                }
            }
        }
        observed.reconsider_review = observed.redundant_review >= 2 && reviewed.len() >= 2;
        observed.reconsider_search = observed.unproductive_search >= 2 && searched.len() >= 2;
        (observed != Self::default()).then_some(observed)
    }
}

#[derive(Default)]
struct Contributions {
    reasons: HashMap<Reason, HashSet<ContentDigest>>,
    // Separate paths even if the same task switched. A correction takes
    // precedence over all positive reports for the affected path.
    paths: [Option<ReplyResult>; 3],
    more: bool,
    less: bool,
    expanded: bool,
    unrated: bool,
    accurate: HashSet<ContentDigest>,
    reconsidered: HashSet<ContentDigest>,
}

impl Contributions {
    fn observe(&mut self, q: ContentDigest, effort: GuideEffort, feedback: Option<Feedback>) {
        let Some(result) = feedback.map(|f| f.result) else {
            self.unrated = true;
            return;
        };
        if result == ReplyResult::Withdrawn {
            return;
        }
        if let Some(reason) = feedback.and_then(|f| f.reason) {
            self.reasons.entry(reason).or_default().insert(q);
        }
        let original = effort.expected == GuideExpectation::Originals;
        let index = match effort.observed {
            Seen::Originals => {
                if result == ReplyResult::Worked && original {
                    self.accurate.insert(q);
                }
                if result == ReplyResult::Worked && effort.expected == GuideExpectation::Check {
                    self.reconsidered.insert(q);
                }
                self.more |= !original;
                0
            }
            Seen::Independent => 2,
            Seen::Expanded | Seen::Search | Seen::Verification => 1,
        };
        self.less |= original && index != 0;
        self.expanded |= effort.observed == Seen::Expanded;
        if self.paths[index] != Some(ReplyResult::NeedsCorrection) {
            self.paths[index] = Some(result);
        }
    }
}

impl Experience {
    fn from_tasks(tasks: HashMap<TaskId, Contributions>) -> Self {
        let mut out = Self {
            reported_reasons: Reported::from_tasks(&tasks),
            ..Default::default()
        };
        let mut accurate_tasks = 0;
        let mut skipped_tasks = 0;
        let mut skipped_questions = HashSet::new();
        let mut questions = HashSet::new();
        for t in tasks.into_values() {
            for (v, (pos, neg)) in t.paths.into_iter().zip([
                (&mut out.originals_worked, &mut out.originals_corrected),
                (&mut out.checked_worked, &mut out.checked_corrected),
                (&mut out.independent_worked, &mut out.independent_corrected),
            ]) {
                *pos += usize::from(v == Some(ReplyResult::Worked));
                *neg += usize::from(v == Some(ReplyResult::NeedsCorrection));
            }
            out.expected_less += usize::from(t.less);
            out.expected_more += usize::from(t.more);
            out.expanded += usize::from(t.expanded);
            out.unrated += usize::from(t.unrated);
            accurate_tasks += usize::from(!t.accurate.is_empty());
            questions.extend(t.accurate);
            skipped_tasks += usize::from(!t.reconsidered.is_empty());
            skipped_questions.extend(t.reconsidered);
        }
        let only_originals = !out.needs_caution()
            && out.expected_less == 0
            && out.checked_worked == 0
            && out.independent_worked == 0
            && out.unrated == 0;
        out.can_shorten = only_originals && accurate_tasks >= 2 && questions.len() >= 2;
        out.reconsider_check = only_originals && skipped_tasks >= 2 && skipped_questions.len() >= 2;
        out
    }
}

impl Study<'_> {
    /// Owner diagnostics never join direct histories. Only a changed or
    /// newly reported problem can prompt a review on this basis.
    pub(crate) fn include_review_corrections<'b>(
        mut self,
        key: Key,
        profile: ContentDigest,
        others: impl Iterator<Item = (TaskId, &'b Reviews)>,
    ) -> Option<Self> {
        self.profile = Some(profile);
        let mut turns = self.rows.iter().map(|v| v.turn).collect::<HashSet<_>>();
        let mut owners = HashSet::new();
        for (id, history) in others.take(OTHER_TASKS) {
            if id == self.reader || !owners.insert(id) || history.0.len() > MAX_REVIEWS {
                return None;
            }
            for row in history.0.iter().filter(|r| r.key == key) {
                if id != row.owner || !turns.insert(row.turn) || !row.valid() {
                    return None;
                }
                if row.forecast.profile == profile
                    && row
                        .feedback
                        .is_some_and(|f| f.result == ReplyResult::NeedsCorrection)
                {
                    self.review_corrections.push(row.clone());
                }
            }
        }
        Some(self)
    }

    /// Only a single currently applicable, explicitly scoped practice.
    /// Renaming a case, replacing its policy or changing models starts a
    /// fresh comparison. Preserve ordinary shared corrections separately.
    pub(crate) fn experience<'a>(
        &self,
        review: &Review,
        key: Key,
        profile: ContentDigest,
        verifier: Option<(ContentDigest, ContentDigest)>,
        children: impl Iterator<Item = (TaskId, &'a Reviews)>,
    ) -> Option<Experience> {
        let [born] = review.ids.as_slice() else {
            return None;
        };
        let mut sources = self.sources.iter().filter(|s| {
            s.active
                && s.born == *born
                && s.scope == review.scope
                && s.focus == review.focus
                && s.purpose == review.purpose
                && s.kind == review.kind
        });
        let source = sources.next()?;
        if sources.next().is_some() || source.purpose.is_none() {
            return None;
        }
        let mut tasks = HashMap::<TaskId, Contributions>::new();
        let mut comparison = Comparison::default();
        let others = self
            .sources
            .iter()
            .filter(|s| source.sibling(s))
            .collect::<Vec<_>>();
        let question = review.question?;
        let mut turns = HashSet::new();
        for &r in &self.rows {
            if !turns.insert(r.turn) {
                return None;
            }
            if r.owner == self.reader || r.owner == source.owner || r.key != key {
                continue;
            }
            let Some(m) = r.method_use.as_deref() else {
                continue;
            };
            if r.feedback.is_some_and(|f|f.result==ReplyResult::Withdrawn)
                || m.forecast.as_deref().is_none_or(|f| f.profile != profile)
                // The same two originals do not identify a test suite.
                // Require the named recipe and current project digest.
                || r.check.is_some_and(|c|verifier!=Some((c.recipe,c.source)))
            {
                continue;
            }
            let exact = source.matches_read(r, m);
            if !exact && !others.iter().any(|s| s.matches_read(r, m)) {
                continue;
            }
            let effort = r.effort()?;
            comparison.push(
                exact,
                question,
                Sample {
                    owner: r.owner,
                    question: r.question,
                    effort,
                    feedback: r.feedback,
                },
            );
            if exact {
                tasks
                    .entry(r.owner)
                    .or_default()
                    .observe(r.question, effort, r.feedback);
            }
        }
        let mut selected = HashSet::new();
        // Also show contrary reports when general method use is dormant.
        let case = source.independent_binding()?;
        let siblings = others
            .iter()
            .filter_map(|s| s.independent_binding())
            .collect::<HashSet<_>>();
        let mut spent: Option<[u16; 2]> = None;
        for (owner, children) in children.take(OTHER_TASKS) {
            if owner == self.reader || owner == source.owner {
                continue;
            }
            if !selected.insert(owner) || children.0.len() > MAX_REVIEWS {
                return None;
            }
            for r in children.0.iter().filter(|r| r.key == key) {
                if owner != r.owner || !turns.insert(r.turn) || !r.valid() {
                    return None;
                }
                if r.forecast.profile != profile
                    || r.feedback
                        .is_some_and(|f| f.result == ReplyResult::Withdrawn)
                {
                    continue;
                }
                if r.case == case || siblings.contains(&r.case) {
                    comparison.push(
                        r.case == case,
                        question,
                        Sample {
                            owner,
                            question: r.question,
                            effort: r.effort(),
                            feedback: r.feedback,
                        },
                    );
                }
                if r.case == case {
                    if r.feedback
                        .is_some_and(|v| v.result != ReplyResult::Withdrawn)
                    {
                        let n = r.child_decisions;
                        let [low, high] = spent.unwrap_or([n, n]);
                        spent = Some([low.min(n), high.max(n)]);
                    }
                    tasks
                        .entry(owner)
                        .or_default()
                        .observe(r.question, r.effort(), r.feedback);
                }
            }
        }
        Some(Experience {
            child_rounds_min_max: spent,
            same_question: comparison.pair(),
            other_fields: comparison.similar(&tasks),
            ..Experience::from_tasks(tasks)
        })
    }
}
