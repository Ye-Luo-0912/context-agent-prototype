//! Only a rated, unambiguous pair on this exact question can compare
//! independent review with an answer on the originals. Other field sets
//! inform a risk check without training the current case's success rate.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) struct Pair {
    pub originals: ReplyResult,
    pub reviewed: ReplyResult,
    pub originals_rounds: u16,
    /// All decisions on the reviewed route, including the child.
    pub reviewed_rounds: u16,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Similar {
    pub tasks: usize,
    pub corrected: usize,
    pub expected_less: usize,
    pub expected_more: usize,
}

#[derive(Clone, Copy)]
pub(super) struct Sample {
    pub owner: TaskId,
    pub question: ContentDigest,
    pub effort: GuideEffort,
    pub feedback: Option<Feedback>,
}

#[derive(Default)]
pub(super) struct Comparison {
    current: Vec<Sample>,
    other: Vec<Sample>,
}

impl Comparison {
    pub(super) fn push(&mut self, exact: bool, question: ContentDigest, sample: Sample) {
        if sample
            .feedback
            .is_some_and(|v| v.result == ReplyResult::Withdrawn)
        {
            return;
        }
        if !exact {
            self.other.push(sample);
        } else if question == sample.question {
            self.current.push(sample);
        }
    }

    pub(super) fn pair(&self) -> Option<Pair> {
        let [a, b] = self.current.as_slice() else {
            return None;
        };
        let (a, b) = if a.effort.observed == Seen::Originals {
            (a, b)
        } else {
            (b, a)
        };
        if a.owner == b.owner
            || a.effort.observed != Seen::Originals
            || b.effort.observed != Seen::Independent
            || a.effort.expected != b.effort.expected
        {
            return None;
        }
        Some(Pair {
            originals: a.feedback?.result,
            reviewed: b.feedback?.result,
            originals_rounds: a.effort.parent_decisions,
            reviewed_rounds: b
                .effort
                .parent_decisions
                .checked_add(b.effort.child_decisions)?,
        })
    }

    pub(super) fn similar(&self, exact: &HashMap<TaskId, Contributions>) -> Option<Similar> {
        // No vote from this reader, the author, owners already counted
        // on the current case, or a repeated version of just one question.
        let mut questions = HashSet::new();
        let mut tasks = HashMap::<TaskId, (bool, bool, bool)>::new();
        for s in &self.other {
            if exact.contains_key(&s.owner) {
                continue;
            }
            let Some(f) = s.feedback else { continue };
            questions.insert(s.question);
            let entry = tasks.entry(s.owner).or_default();
            let simple = s.effort.observed == Seen::Originals;
            let predicted = s.effort.expected == GuideExpectation::Originals;
            entry.0 |= f.result == ReplyResult::NeedsCorrection;
            entry.1 |= !simple && predicted;
            entry.2 |= simple && !predicted;
        }
        if tasks.len() < 2 || questions.len() < 2 {
            return None;
        }
        Some(Similar {
            tasks: tasks.len(),
            corrected: tasks.values().filter(|t| t.0).count(),
            expected_less: tasks.values().filter(|t| t.1).count(),
            expected_more: tasks.values().filter(|t| t.2).count(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(question: &str, seen: Seen) -> Sample {
        Sample {
            owner: TaskId::new(),
            question: token(question),
            effort: GuideEffort {
                expected: GuideExpectation::Independent,
                observed: seen,
                parent_decisions: 3,
                child_decisions: if seen == Seen::Independent { 2 } else { 0 },
            },
            feedback: Some(Feedback {
                reason: None,
                revision: 1,
                result: ReplyResult::Worked,
            }),
        }
    }

    #[test]
    fn guide_review_pairs_need_two_owners_one_question_and_one_shared_forecast() {
        let mut c = Comparison::default();
        let x = sample("same", Seen::Originals);
        let mut y = sample("different", Seen::Independent);
        c.push(true, x.question, x);
        c.push(true, x.question, y);
        assert_eq!(c.pair(), None);
        y.question = x.question;
        c.push(true, x.question, y);
        let p = c.pair().unwrap();
        assert_eq!((p.originals_rounds, p.reviewed_rounds), (3, 5));
        c.current[0].owner = y.owner;
        assert_eq!(c.pair(), None);
        c.current[0] = x;
        c.current[1].effort.expected = GuideExpectation::Check;
        assert_eq!(c.pair(), None);
        c.current[1] = y;
        c.current.reverse();
        assert_eq!(c.pair(), Some(p));
        c.push(true, x.question, x);
        assert_eq!(c.pair(), None);
    }

    #[test]
    fn guide_related_scope_votes_require_distinct_rated_tasks_outside_current_group() {
        let mut c = Comparison::default();
        let mut a = sample("east", Seen::Originals);
        let mut b = sample("west", Seen::Originals);
        a.feedback = None;
        c.push(false, token("current"), a);
        c.push(false, token("current"), b);
        assert!(c.similar(&HashMap::new()).is_none());
        a.feedback = Some(Feedback {
            reason: None,
            revision: 1,
            result: ReplyResult::NeedsCorrection,
        });
        c.push(false, token("current"), a);
        c.push(false, token("current"), a);
        b.feedback = Some(Feedback {
            reason: None,
            revision: 2,
            result: ReplyResult::Withdrawn,
        });
        c.push(false, token("current"), b);
        let stats = c.similar(&HashMap::new()).unwrap();
        assert_eq!(
            (stats.tasks, stats.expected_more, stats.corrected),
            (2, 2, 1)
        );
        assert!(
            c.similar(&HashMap::from([(a.owner, Contributions::default())]))
                .is_none()
        );
    }
}
