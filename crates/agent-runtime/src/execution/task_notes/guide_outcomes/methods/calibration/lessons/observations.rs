//! Rebuild comparisons from the bounded, opted-in session window only.
//! No free-standing training log or text-based attribution.
use super::*;

pub(super) struct Example {
    pub key: Key,
    pub source: Source,
    pub index: u8,
    pub question: ContentDigest,
    pub expected: GuideExpectation,
    pub owners: [TaskId; 3],
    pub trace: Trace,
    pub pair: Pair,
    pub child: u16,
    pub rule: Option<GuideStrategyEdit>,
}

#[derive(Clone, Copy)]
struct Observation {
    turn: TurnId,
    sample: Sample,
}

impl Catalog {
    pub(crate) fn collect<'a>(
        profile: ContentDigest,
        current: TaskId,
        local: &'a TaskNotes,
        other: impl Iterator<Item = (TaskId, &'a TaskNotes)>,
    ) -> Option<Self> {
        let mut book = Self {
            profile,
            examples: Vec::new(),
            concerns: Vec::new(),
            later: Vec::new(),
        };
        let tasks = std::iter::once((current, local))
            .chain(other.take(OTHER_TASKS))
            .collect::<Vec<_>>();
        let mut owners = HashSet::new();
        let mut turns = HashSet::new();
        let mut keys = Vec::new();
        for &(id, notes) in &tasks {
            if !owners.insert(id)
                || id.0.is_nil()
                || notes.guide_reviews.0.len() > MAX_REVIEWS
                || notes.guide_outcomes.0.len() > super::super::super::super::RETAINED
            {
                return None;
            }
            for row in &notes.guide_outcomes.0 {
                if notes.shared_reviews(row.key).is_none() {
                    continue;
                }
                if row.owner != id || !turns.insert(row.turn) {
                    return None;
                }
                if row
                    .method_use
                    .as_ref()
                    .and_then(|m| m.forecast.as_ref())
                    .is_some_and(|f| f.profile == profile && f.review_rule.is_some())
                    && row
                        .feedback
                        .is_some_and(|f| f.result != ReplyResult::Withdrawn)
                    && !keys.contains(&row.key)
                {
                    keys.push(row.key)
                }
            }
            for row in &notes.guide_reviews.0 {
                if notes.shared_reviews(row.key).is_none() {
                    continue;
                }
                if row.owner != id || !turns.insert(row.turn) || !row.valid() {
                    return None;
                }
                if row.forecast.profile == profile
                    && row
                        .feedback
                        .is_some_and(|f| f.result != ReplyResult::Withdrawn)
                    && !keys.contains(&row.key)
                {
                    keys.push(row.key)
                }
            }
        }
        if keys.len() < 2 {
            return Some(book);
        }
        for key in keys {
            let study = Study::new(
                current,
                key,
                local.shared_outcomes(key),
                tasks
                    .iter()
                    .skip(1)
                    .map(|(id, n)| (*id, n.shared_outcomes(key))),
            )?;
            for s in study
                .sources
                .iter()
                .copied()
                .filter(|s| s.active && s.purpose.is_some_and(applicable))
            {
                // Multiple live methods on the same field set cannot
                // supply two independent histories.
                if study
                    .sources
                    .iter()
                    .filter(|other| {
                        other.active && (other.scope == s.scope || other.scope.is_none())
                    })
                    .count()
                    != 1
                {
                    continue;
                }
                let origin = study
                    .rows
                    .iter()
                    .copied()
                    .find(|r| r.turn == s.stamp.edit.basis_turn && r.owner == s.owner)?;
                let binding = s.independent_binding()?;
                let reviews = tasks
                    .iter()
                    .filter_map(|(_, n)| n.shared_reviews(key))
                    .flat_map(|h| h.0.iter())
                    .filter(|r| {
                        r.key == key
                            && r.case == binding
                            && r.forecast.profile == profile
                            && r.owner != s.owner
                    });
                book.add_case(origin, s, &study.rows, reviews)?;
            }
        }
        Some(book)
    }

    fn add_case<'a>(
        &mut self,
        origin: &Outcome,
        s: Source,
        ordinary: &[&Outcome],
        reviews: impl Iterator<Item = &'a Reviewed>,
    ) -> Option<()> {
        let method = origin.method.as_deref()?;
        let binding = s.independent_binding()?;
        let index = method
            .bindings
            .iter()
            .position(|b| Some(b.scope) == s.scope && b.born == s.born)?;
        let mut by_question = HashMap::<ContentDigest, Vec<Observation>>::new();
        let mut add = |turn: TurnId, sample: Sample, receipt: Option<ContentDigest>| {
            // A reader who already saw a distilled rule is never a
            // fresh control for a new one.
            if let Some(id) = receipt {
                self.later.push((id, sample));
                return;
            }
            if sample
                .feedback
                .is_some_and(|f| f.result == ReplyResult::Withdrawn)
            {
                return;
            }
            if sample
                .feedback
                .is_some_and(|f| f.result == ReplyResult::NeedsCorrection)
            {
                self.concerns
                    .push((binding, sample.effort.expected, sample.effort.observed));
            }
            by_question
                .entry(sample.question)
                .or_default()
                .push(Observation { turn, sample });
        };
        for &r in ordinary {
            let Some(m) = r.method_use.as_deref() else {
                continue;
            };
            if m.forecast
                .as_deref()
                .is_none_or(|f| f.profile != self.profile)
                || !s.matches_read(r, m)
            {
                continue;
            }
            // Any third route on the same question makes the contrast
            // ambiguous. It can never stand in for reading just originals.
            add(
                r.turn,
                Sample {
                    owner: r.owner,
                    question: r.question,
                    effort: r.effort()?,
                    feedback: r.feedback,
                },
                m.forecast.as_ref()?.review_rule,
            );
        }
        for r in reviews {
            add(
                r.turn,
                Sample {
                    owner: r.owner,
                    question: r.question,
                    effort: r.effort(),
                    feedback: r.feedback,
                },
                r.forecast.review_rule,
            );
        }
        for (question, observations) in by_question {
            let [a, b] = observations.as_slice() else {
                continue;
            };
            let (a, b) = if a.sample.effort.observed == Seen::Originals {
                (a, b)
            } else {
                (b, a)
            };
            let mut comparison = Comparison::default();
            comparison.push(true, question, a.sample);
            comparison.push(true, question, b.sample);
            let Some(pair) = comparison.pair() else {
                continue;
            };
            let expected = a.sample.effort.expected;
            let trace = Trace {
                origin: receipt(origin.turn),
                originals: receipt(a.turn),
                reviewed: receipt(b.turn),
                identity: fingerprint((
                    "review-comparison.v1",
                    origin.owner,
                    origin.key,
                    s.stamp,
                    binding,
                    method.control.as_deref(),
                    method.bindings.get(index)?,
                    question,
                    (a.sample.owner, a.sample.effort, a.sample.feedback),
                    (b.sample.owner, b.sample.effort, b.sample.feedback),
                ))?,
            };
            self.examples.push(Example {
                key: origin.key,
                source: s,
                index: u8::try_from(index).ok()?,
                question,
                expected,
                trace,
                owners: [s.owner, a.sample.owner, b.sample.owner],
                pair,
                child: b.sample.effort.child_decisions,
                rule: method
                    .review_rule
                    .as_ref()
                    .filter(|r| {
                        r.claim.is_some()
                            && r.proof.profile == self.profile
                            && usize::from(r.proof.case_index) == index
                    })
                    .map(|r| r.edit),
            });
        }
        Some(())
    }
}
