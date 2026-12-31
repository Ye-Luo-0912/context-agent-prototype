//! Compare only committed nonempty replies within a question and an
//! exact native read set. Across questions, transfer only observations
//! of use and agreement between independent comparisons. No raw text.
use super::observations::Key;
use super::*;
#[cfg(test)]
mod method_tests;
pub(crate) mod methods;
pub(crate) mod related;
mod reserve;
#[cfg(test)]
mod result_tests;
pub(crate) mod results;
#[cfg(test)]
mod trial_tests;
pub(crate) mod trials;
pub(crate) mod value;

const RETAINED: usize = 8;
const MAX_STEPS: u16 = 96;
const OTHER_TASKS: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Route {
    Direct,
    Guide,
}

/// Counts only. A submitted model claim is distinct from verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Closing {
    pub reviews: u16,
    pub submitted: bool,
}

/// Only an offset relative to one published target. No file name,
/// absolute line, text, user instruction or model answer is retained.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadExtension {
    pub index: u8,
    pub before: u8,
    pub after: u8,
    pub prompted: bool,
}

impl ReadExtension {
    fn valid(self) -> bool {
        usize::from(self.index) < MAX_TASK_NOTE_SOURCES
            && (1..=2).contains(&(u16::from(self.before) + u16::from(self.after)))
    }

    pub(crate) fn range(
        self,
        original: &[agent_contracts::GuideRange],
    ) -> Option<agent_contracts::GuideRange> {
        if !self.valid() {
            return None;
        }
        let r = original.get(usize::from(self.index))?;
        let larger = agent_contracts::GuideRange {
            path: r.path.clone(),
            start_line: r.start_line.checked_sub(u32::from(self.before))?,
            end_line: r.end_line.checked_add(u32::from(self.after))?,
        };
        larger.valid().then_some(larger)
    }
}

/// A choice on a committed route. This records the windows that arrived,
/// never whether the final answer was correct or why the model chose them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReadChoice {
    Suggested,
    Original,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Suggestion {
    pub offered: ReadExtension,
    pub choice: ReadChoice,
}

#[derive(Debug, Default, Serialize, PartialEq, Eq)]
pub(crate) struct Choices {
    pub suggested: usize,
    pub original: usize,
    pub other: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Outcome {
    pub owner: TaskId,
    pub turn: TurnId,
    pub key: Key,
    pub question: ContentDigest,
    pub evidence: ContentDigest,
    /// File identities and versions only, independent of the split into
    /// pages. Older samples remain usable for the original cost controls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inputs: Option<ContentDigest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<results::Check>,
    pub route: Route,
    pub decisions: u16,
    pub batches: u16,
    pub tools: u16,
    pub searches: u16,
    pub after_assessment: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extension: Option<ReadExtension>,
    /// A later read after the entire original selection was consumed.
    /// It cannot also be a first-pass extension.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub followup: Option<ReadExtension>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feedback: Option<results::Feedback>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strategy: Option<results::Strategy>,
    /// A model can attach one testable prediction to a retained reply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<Box<trials::Proposal>>,
    /// Only IDs actually offered and consumed, never other tasks' text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trials: Vec<agent_contracts::OperationId>,
    /// Grounding contains digests and counts only. A written method's
    /// private explanation belongs solely to its owning task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grounding: Option<Box<methods::Grounding>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<reserve::StoredMethod>,
    /// A local decision about one assessment. Holds no private explanation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method_decision: Option<Box<agent_contracts::GuideMethodDecision>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method_use: Option<Box<methods::Use>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<Suggestion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closing: Option<Closing>,
}

impl Outcome {
    fn valid(&self) -> bool {
        !self.owner.0.is_nil()
            && !self.turn.0.is_nil()
            && self.key.revision > 0
            && (2..=MAX_STEPS + 1).contains(&self.decisions)
            && (1..=MAX_STEPS).contains(&self.tools)
            && (1..=self.tools).contains(&self.batches)
            && self.decisions > self.batches
            && self.batches + self.tools <= MAX_STEPS
            && self.closing.is_none_or(|c| {
                (c.reviews > 0 || c.submitted)
                    && c.reviews <= MAX_STEPS
                    && self.decisions == self.batches + c.reviews + 1
                    && self.batches + self.tools + c.reviews <= MAX_STEPS
            })
            && self.searches < self.tools
            && self.valid_trial_fields()
            && self.valid_method_fields()
            && (self.strategy.is_none() || self.inputs.is_some())
            && self.feedback.is_none_or(|f| {
                self.inputs.is_some() && f.valid_for(self.effort().map(|e| e.observed))
            })
            && self.check.is_none_or(|_| {
                self.inputs.is_some()
                    && self.batches >= 2
                    && self.tools >= self.searches + 2 + u16::from(self.route == Route::Guide)
                    && self.followup.is_none()
                    && self.extension.is_none()
                    && self.suggestion.is_none()
            })
            && self.followup.is_none_or(|extra| {
                self.route == Route::Guide
                    && extra.valid()
                    && self.inputs.is_some()
                    && self.extension.is_none()
                    && self.batches >= 3
                    && self.tools >= self.searches + 3
                    && extra.prompted == self.suggestion.is_some()
                    && self
                        .suggestion
                        .is_none_or(|s| s.choice == ReadChoice::Other)
            })
            && self.suggestion.is_none_or(|s| {
                let matched = Some(ReadExtension {
                    prompted: true,
                    ..s.offered
                });
                self.route == Route::Guide
                    && !s.offered.prompted
                    && s.offered.valid()
                    && match s.choice {
                        ReadChoice::Suggested => self.extension == matched,
                        ReadChoice::Original => self.extension.is_none(),
                        ReadChoice::Other => {
                            self.extension != matched && self.extension.is_none_or(|x| x.prompted)
                        }
                    }
            })
            && self
                .extension
                .is_none_or(|e| self.route == Route::Guide && e.valid())
            && (self.route != Route::Guide || self.tools >= self.searches + 2)
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct History(pub(super) VecDeque<Outcome>);

#[derive(Default)]
struct Costs {
    cases: u16,
    decisions: u32,
    tools: u32,
    searches: u32,
    rated_here: u16,
    reviews: u32,
    submitted: u16,
    low: Option<(u16, u16, u16)>,
    high: (u16, u16, u16),
}

impl Costs {
    fn add(&mut self, x: &Outcome, owner: TaskId) {
        self.cases += 1;
        self.decisions += u32::from(x.decisions);
        self.tools += u32::from(x.tools);
        self.searches += u32::from(x.searches);
        self.rated_here += u16::from(x.owner == owner && x.after_assessment);
        if let Some(c) = x.closing {
            self.reviews += u32::from(c.reviews);
            self.submitted += u16::from(c.submitted);
        }
        let (a, b, c) = self.low.unwrap_or((u16::MAX, u16::MAX, u16::MAX));
        self.low = Some((a.min(x.decisions), b.min(x.tools), c.min(x.batches)));
        self.high = (
            self.high.0.max(x.decisions),
            self.high.1.max(x.tools),
            self.high.2.max(x.batches),
        );
    }

    fn consistently_lower(&self, other: &Self) -> bool {
        // An omitted final review alone cannot count as navigation savings.
        other
            .low
            .is_some_and(|(d, t, b)| self.high.0 < d && self.high.1 <= t && self.high.2 < b)
    }

    fn lower_work(direct: &Self, guide: &Self) -> &'static str {
        if direct.consistently_lower(guide) {
            "direct"
        } else if guide.consistently_lower(direct) {
            "guide"
        } else {
            "mixed"
        }
    }

    fn totals(&self) -> [u32; 5] {
        [
            u32::from(self.cases),
            self.decisions,
            self.tools,
            self.searches,
            u32::from(self.rated_here),
        ]
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Comparison {
    columns: [&'static str; 5],
    direct: [u32; 5],
    guide: [u32; 5],
    pub lower_work: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    closing: Option<ClosingTotals>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct ClosingTotals {
    // Direct, then guide. Exclude this control from acquisition tools.
    reviews: [u32; 2],
    submitted: [u16; 2],
}

/// Other questions never add votes to the current question's statistics.
/// Only non-identifying counts are exposed. A prior use is not a saving.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Transfer {
    adopting_tasks: usize,
    distinct_questions: usize,
    paired_questions: usize,
    pub lower_work: Option<&'static str>,
}

impl History {
    /// Take the latest committed use per other task. Agreement requires
    /// distinct questions and identical final observation sets. Exact or
    /// conflicting reads count against the suggestion. Never amplify it
    /// by counting a read following our own suggestion as independent.
    pub(crate) fn extension<'a>(
        owner: TaskId,
        key: Key,
        others: impl Iterator<Item = (TaskId, &'a History)>,
    ) -> Option<(ReadExtension, usize, usize, usize)> {
        let mut tasks = HashSet::new();
        let mut questions = HashSet::new();
        let mut turns = HashSet::new();
        let mut counts = HashMap::new();
        let mut disputed = HashSet::new();
        for (task, history) in others.take(OTHER_TASKS) {
            if task == owner || !tasks.insert(task) {
                continue;
            }
            for old in history
                .0
                .iter()
                .filter(|r| r.owner == task && r.key == key && r.needs_correction())
            {
                if let Some(e) = old.extension.or(old.followup) {
                    disputed.insert(ReadExtension {
                        prompted: false,
                        ..e
                    });
                }
            }
            let Some(row) = history.0.iter().rev().find(|x| {
                x.key == key && x.route == Route::Guide && x.check.is_none() && !x.in_trial()
            }) else {
                continue;
            };
            if row.owner != task || !turns.insert(row.turn) || !row.valid() {
                return None;
            }
            // Older prompted observations do not identify the proposed
            // range. Never infer adoption from such a row. A different
            // choice counts against, but cannot train a rival extension.
            if (row.extension.is_some_and(|x| x.prompted)
                && row
                    .suggestion
                    .is_none_or(|s| s.choice == ReadChoice::Suggested))
                || !questions.insert(row.question)
            {
                continue;
            }
            if !row.needs_correction()
                && let Some(x) = row.extension.or(row.followup).filter(|x| !x.prompted)
            {
                let stats = counts.entry((x, row.evidence)).or_insert((0usize, 0usize));
                stats.0 += 1;
                stats.1 += usize::from(row.followup.is_some());
            }
        }
        let total = questions.len();
        counts
            .into_iter()
            .find_map(|((extension, _), (n, followups))| {
                (n >= 2 && 2 * n > total && !disputed.contains(&extension))
                    .then_some((extension, n, total, followups))
            })
    }

    /// Separate actual use of this precise proposal from the independent
    /// observations supporting it. Do not expose a question or source.
    pub(crate) fn choices<'a>(
        owner: TaskId,
        key: Key,
        extension: ReadExtension,
        others: impl Iterator<Item = (TaskId, &'a History)>,
    ) -> Option<Choices> {
        let mut tasks = HashSet::new();
        let mut turns = HashSet::new();
        let mut counts = Choices::default();
        for (task, h) in others.take(OTHER_TASKS) {
            if task == owner || !tasks.insert(task) {
                continue;
            }
            let Some(row) =
                h.0.iter()
                    .rev()
                    .find(|x| x.key == key && x.route == Route::Guide && x.check.is_none())
            else {
                continue;
            };
            let Some(s) = row.suggestion.filter(|s| s.offered == extension) else {
                continue;
            };
            if row.owner != task || !turns.insert(row.turn) || !row.valid() {
                return None;
            }
            match s.choice {
                ReadChoice::Suggested => counts.suggested += 1,
                ReadChoice::Original => counts.original += 1,
                ReadChoice::Other => counts.other += 1,
            }
        }
        (!turns.is_empty()).then_some(counts)
    }

    /// Only two consecutive uses of the published range on different
    /// questions cool this precise alternative for the contributing task.
    /// A whole read or a silent decision says nothing about preference.
    pub(crate) fn kept_original_twice(
        &self,
        owner: TaskId,
        key: Key,
        offered: ReadExtension,
    ) -> bool {
        let mut uses = self
            .0
            .iter()
            .rev()
            .filter(|r| r.key == key && r.route == Route::Guide && r.check.is_none());
        let (Some(a), Some(b)) = (uses.next(), uses.next()) else {
            return false;
        };
        a.turn != b.turn
            && a.question != b.question
            && [a, b].iter().all(|r| {
                r.owner == owner
                    && r.valid()
                    && r.suggestion
                        == Some(Suggestion {
                            offered,
                            choice: ReadChoice::Original,
                        })
            })
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub(super) fn validate(&self, owner: Option<TaskId>) -> Result<(), String> {
        let mut seen = HashSet::new();
        if !self.within_capacity()
            || !self.valid_trial_bindings()
            || !self.valid_method_bindings()
            || self.0.iter().any(|v| {
                !v.valid() || owner.is_some_and(|id| id != v.owner) || !seen.insert(v.turn)
            })
        {
            return Err("invalid guide outcome history".into());
        }
        Ok(())
    }

    pub(crate) fn record(&mut self, row: Outcome) {
        if !row.valid()
            || row.proposal.is_some()
            || row.method.is_some()
            || row.method_decision.is_some()
            || self
                .0
                .iter()
                .any(|v| v.turn == row.turn || v.owner != row.owner)
        {
            return;
        }
        if self.active_count() >= RETAINED {
            // Keep reported counterexamples and active baselines until
            // explicit review. Neither may silently lose its binding.
            // Prefer the oldest unrated row to an operator report or
            // a test failure. If all remaining slots are such observations,
            // let the oldest one go so they cannot prevent new learning.
            let Some(slot) = self
                .0
                .iter()
                .enumerate()
                .filter(|(_, r)| {
                    !r.needs_correction()
                        && r.proposal.is_none()
                        && r.method.is_none()
                        && !self.in_reserve(r.turn)
                })
                .min_by_key(|(_, r)| {
                    r.in_trial()
                        || r.method_use.is_some()
                        || r.check.is_some_and(|c| !c.passed)
                        || r.feedback
                            .is_some_and(|f| f.result == agent_contracts::ReplyResult::Worked)
                })
                .map(|(i, _)| i)
            else {
                return;
            };
            self.0.remove(slot);
        }
        self.0.push_back(row);
    }

    pub(crate) fn compare<'a>(
        &'a self,
        owner: TaskId,
        key: Key,
        question: ContentDigest,
        others: impl Iterator<Item = (TaskId, &'a History)>,
    ) -> Option<Comparison> {
        let mut tasks = HashSet::new();
        let mut turns = HashSet::new();
        let mut groups = HashMap::<ContentDigest, (Costs, Costs)>::new();
        for (task, h) in std::iter::once((owner, self)).chain(others.take(OTHER_TASKS)) {
            if !tasks.insert(task) {
                continue;
            }
            for x in h.0.iter().filter(|v| {
                v.owner == task
                    && v.key == key
                    && v.question == question
                    && v.check.is_none()
                    && !v.in_trial()
            }) {
                if x.needs_correction() || !turns.insert(x.turn) {
                    return None;
                }
                let (direct, guide) = groups.entry(x.evidence).or_default();
                match x.route {
                    Route::Direct => direct,
                    Route::Guide => guide,
                }
                .add(x, owner);
            }
        }
        // Do not select a convenient subgroup when there are competing
        // comparable evidence sets. A single example cannot steer discovery.
        let mut pairs = groups
            .into_values()
            .filter(|(d, g)| d.cases >= 2 && g.cases >= 2);
        let (direct, guide) = pairs.next()?;
        if pairs.next().is_some() {
            return None;
        }
        Some(Comparison {
            columns: [
                "replies",
                "decisions",
                "tools",
                "searches",
                "after_rating_here",
            ],
            direct: direct.totals(),
            guide: guide.totals(),
            lower_work: Costs::lower_work(&direct, &guide),
            closing: (direct.reviews + guide.reviews > 0 || direct.submitted + guide.submitted > 0)
                .then_some(ClosingTotals {
                    reviews: [direct.reviews, guide.reviews],
                    submitted: [direct.submitted, guide.submitted],
                }),
        })
    }

    pub(crate) fn transfer<'a>(
        &self,
        owner: TaskId,
        key: Key,
        question: ContentDigest,
        others: impl Iterator<Item = (TaskId, &'a History)>,
    ) -> Option<Transfer> {
        if self
            .0
            .iter()
            .any(|x| x.key == key && x.question == question)
        {
            return None;
        }
        let mut tasks = HashSet::new();
        let mut turns = HashSet::new();
        let mut evidence = None;
        let mut adopting = HashSet::new();
        let mut questions = HashSet::new();
        let mut groups = HashMap::<(TaskId, ContentDigest), (Costs, Costs)>::new();
        for (task, h) in others.take(OTHER_TASKS) {
            if task == owner || !tasks.insert(task) {
                continue;
            }
            for x in
                h.0.iter()
                    .filter(|v| v.key == key && v.check.is_none() && !v.in_trial())
            {
                // Reject ambiguous evidence and duplicated restored samples.
                // If this question has its own data, let only compare() speak.
                if x.needs_correction()
                    || x.owner != task
                    || x.question == question
                    || !turns.insert(x.turn)
                    || *evidence.get_or_insert(x.evidence) != x.evidence
                {
                    return None;
                }
                let (direct, guide) = groups.entry((task, x.question)).or_default();
                match x.route {
                    Route::Direct => direct.add(x, owner),
                    Route::Guide => {
                        adopting.insert(task);
                        questions.insert(x.question);
                        guide.add(x, owner);
                    }
                }
            }
        }
        if adopting.len() < 2 || questions.len() < 2 {
            return None;
        }
        let mut paired = HashSet::new();
        let mut directions = HashSet::new();
        let mut complete = true;
        for ((_, q), (d, g)) in groups {
            if d.cases < 2 || g.cases < 2 {
                complete = false;
                continue;
            }
            paired.insert(q);
            directions.insert(Costs::lower_work(&d, &g));
        }
        Some(Transfer {
            adopting_tasks: adopting.len(),
            distinct_questions: questions.len(),
            paired_questions: paired.len(),
            lower_work: if !complete {
                None
            } else if directions.len() == 1 {
                directions.into_iter().next()
            } else {
                Some("mixed")
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn digest(s: &str) -> ContentDigest {
        ContentDigest::sha256_bytes(s.as_bytes())
    }

    pub(super) fn case(owner: TaskId, route: Route, batches: u16, tools: u16) -> Outcome {
        Outcome {
            owner,
            turn: TurnId::new(),
            key: Key {
                memory_id: digest("guide"),
                revision: 1,
                binding: digest("sources"),
            },
            question: digest("which?"),
            evidence: digest("same final pages"),
            inputs: Some(digest("same files")),
            check: None,
            route,
            decisions: batches + 1,
            tools,
            batches,
            searches: 0,
            after_assessment: true,
            feedback: None,
            strategy: None,
            proposal: None,
            trials: Vec::new(),
            grounding: None,
            method: None,
            method_use: None,
            method_decision: None,
            followup: None,
            extension: None,
            suggestion: None,
            closing: None,
        }
    }

    fn twice(h: &mut History, row: &Outcome) {
        for _ in 0..2 {
            h.record(Outcome {
                turn: TurnId::new(),
                ..row.clone()
            });
        }
    }

    #[test]
    fn local_downgrade_needs_distinct_questions_and_expires_on_a_different_choice() {
        let owner = TaskId::new();
        let mut h = History::default();
        let mut row = case(owner, Route::Guide, 2, 3);
        let offered = ReadExtension {
            index: 0,
            before: 0,
            after: 1,
            prompted: false,
        };
        row.suggestion = Some(Suggestion {
            offered,
            choice: ReadChoice::Original,
        });
        twice(&mut h, &row);
        assert!(!h.kept_original_twice(owner, row.key, offered));
        row.question = digest("second");
        h.record(row.clone());
        assert!(h.kept_original_twice(owner, row.key, offered));
        assert!(!h.kept_original_twice(TaskId::new(), row.key, offered));
        assert!(!h.kept_original_twice(
            owner,
            row.key,
            ReadExtension {
                after: 2,
                ..offered
            }
        ));
        row.turn = TurnId::new();
        row.suggestion = Some(Suggestion {
            offered,
            choice: ReadChoice::Other,
        });
        h.record(row.clone());
        assert!(!h.kept_original_twice(owner, row.key, offered));
    }

    #[test]
    fn responses_are_scoped_to_the_offered_range_and_contrary_reads_can_end_a_recommendation() {
        let owner = TaskId::new();
        let e = ReadExtension {
            index: 0,
            before: 0,
            after: 1,
            prompted: false,
        };
        let record = |n: &str, extension, choice: Option<ReadChoice>| {
            let mut row = case(TaskId::new(), Route::Guide, 2, 3);
            row.question = digest(n);
            row.extension = extension;
            row.suggestion = choice.map(|choice| Suggestion { offered: e, choice });
            row
        };
        let accepted = ReadExtension {
            prompted: true,
            ..e
        };
        let different = ReadExtension {
            before: 1,
            ..accepted
        };
        let a = record("a", Some(e), None);
        let b = record("b", Some(e), None);
        let c = record("c", Some(accepted), Some(ReadChoice::Suggested));
        let d = record("d", None, Some(ReadChoice::Original));
        let f = record("f", Some(different), Some(ReadChoice::Other));
        let data =
            [&a, &b, &c, &d, &f].map(|row| (row.owner, History(VecDeque::from([row.clone()]))));
        let all = || data.iter().map(|(id, history)| (*id, history));
        assert_eq!(
            History::extension(owner, a.key, all().take(3)),
            Some((e, 2, 2, 0))
        );
        assert_eq!(
            History::extension(owner, a.key, all().take(4)),
            Some((e, 2, 3, 0))
        );
        assert!(History::extension(owner, a.key, all()).is_none());
        assert_eq!(
            History::choices(owner, a.key, e, all()),
            Some(Choices {
                suggested: 1,
                original: 1,
                other: 1
            })
        );
        assert!(History::choices(owner, a.key, ReadExtension { before: 1, ..e }, all()).is_none());
        for invalid in [
            record("bad", None, Some(ReadChoice::Suggested)),
            record("bad", Some(accepted), Some(ReadChoice::Original)),
            record("bad", Some(accepted), Some(ReadChoice::Other)),
        ] {
            assert!(!invalid.valid());
        }
    }

    #[test]
    fn extra_lines_require_independent_completed_routes_not_exposure_to_our_suggestion() {
        let owner = TaskId::new();
        let extension = ReadExtension {
            index: 0,
            before: 0,
            after: 1,
            prompted: false,
        };
        let mut a = case(TaskId::new(), Route::Guide, 2, 3);
        a.extension = Some(extension);
        let mut b = a.clone();
        b.owner = TaskId::new();
        b.turn = TurnId::new();
        let ask = |values: &[&Outcome]| {
            let records = values
                .iter()
                .map(|row| (row.owner, History(VecDeque::from([(*row).clone()]))))
                .collect::<Vec<_>>();
            History::extension(owner, a.key, records.iter().map(|(o, h)| (*o, h)))
        };
        assert!(ask(&[&a, &b]).is_none());
        b.question = digest("different");
        assert_eq!(ask(&[&a, &b]), Some((extension, 2, 2, 0)));
        for case in 0..6 {
            let mut invalid = b.clone();
            match case {
                0 => invalid.owner = a.owner,
                1 => invalid.turn = a.turn,
                2 => invalid.evidence = digest("other"),
                3 => invalid.key.revision += 1,
                4 => invalid.extension.as_mut().unwrap().prompted = true,
                _ => invalid.route = Route::Direct,
            }
            assert!(ask(&[&a, &invalid]).is_none());
        }
        let mut small = case(TaskId::new(), Route::Guide, 2, 3);
        small.question = digest("short");
        let mut other = case(TaskId::new(), Route::Guide, 2, 3);
        other.question = digest("short too");
        assert_eq!(ask(&[&a, &b, &small]), Some((extension, 2, 3, 0)));
        assert!(ask(&[&a, &b, &small, &other]).is_none());
    }

    #[test]
    fn malformed_offsets_are_rejected_and_previous_outcomes_still_decode() {
        let mut row = case(TaskId::new(), Route::Guide, 2, 3);
        let raw = serde_json::to_value(&row).unwrap();
        assert!(raw.get("extension").is_none());
        assert_eq!(serde_json::from_value::<Outcome>(raw).unwrap(), row);
        for (index, before, after) in [(4, 1, 0), (0, 0, 0), (0, 1, 2), (1, 255, 1)] {
            row.extension = Some(ReadExtension {
                index,
                before,
                after,
                prompted: false,
            });
            assert!(!row.valid());
        }
    }

    #[test]
    fn closing_costs_are_separate_from_navigation_and_cannot_invent_savings() {
        let owner = TaskId::new();
        let mut direct = case(owner, Route::Direct, 2, 3);
        let guide = case(owner, Route::Guide, 2, 3);
        let previous = serde_json::to_value(&direct).unwrap();
        assert!(previous.get("closing").is_none());
        assert_eq!(serde_json::from_value::<Outcome>(previous).unwrap(), direct);
        direct.closing = Some(Closing {
            reviews: 1,
            submitted: false,
        });
        assert!(!direct.valid());
        direct.decisions += 1;
        let mut h = History::default();
        twice(&mut h, &direct);
        twice(
            &mut h,
            &Outcome {
                closing: Some(Closing {
                    reviews: 0,
                    submitted: true,
                }),
                ..guide.clone()
            },
        );
        h.validate(Some(owner)).unwrap();
        let c = h
            .compare(owner, guide.key, guide.question, std::iter::empty())
            .unwrap();
        assert_eq!(c.lower_work, "mixed");
        assert_eq!(
            c.closing.unwrap(),
            ClosingTotals {
                reviews: [2, 0],
                submitted: [0, 2]
            }
        );
        for invalid in [
            Closing {
                reviews: 0,
                submitted: false,
            },
            Closing {
                reviews: u16::MAX,
                submitted: true,
            },
        ] {
            let bad = Outcome {
                closing: Some(invalid),
                ..guide.clone()
            };
            assert!(!bad.valid());
        }
    }

    #[test]
    fn independent_questions_require_adoption_not_ratings_and_agreement_not_pooling() {
        let here = TaskId::new();
        let one = TaskId::new();
        let two = TaskId::new();
        let mut a = History::default();
        let mut b = History::default();
        let guide = case(one, Route::Guide, 2, 3);
        let other = Outcome {
            question: digest("other"),
            ..case(two, Route::Guide, 2, 3)
        };
        let session = History::default();
        let transfer = |x: &History, y: &History| {
            session.transfer(
                here,
                guide.key,
                digest("new"),
                [(one, x), (two, y)].into_iter(),
            )
        };
        twice(&mut a, &guide);
        twice(&mut a, &case(one, Route::Direct, 1, 2));
        assert!(transfer(&a, &b).is_none());
        b.record(other.clone());
        let shown = transfer(&a, &b).unwrap();
        assert_eq!(
            (
                shown.adopting_tasks,
                shown.distinct_questions,
                shown.paired_questions
            ),
            (2, 2, 1)
        );
        assert_eq!(shown.lower_work, None);
        assert!(!serde_json::to_string(&shown).unwrap().contains("rating"));
        b.record(Outcome {
            turn: TurnId::new(),
            ..other.clone()
        });
        let mut counter = b.clone();
        twice(
            &mut b,
            &Outcome {
                question: other.question,
                ..case(two, Route::Direct, 1, 2)
            },
        );
        twice(
            &mut counter,
            &Outcome {
                question: other.question,
                ..case(two, Route::Direct, 3, 3)
            },
        );
        assert_eq!(transfer(&a, &b).unwrap().lower_work, Some("direct"));
        assert_eq!(transfer(&a, &counter).unwrap().lower_work, Some("mixed"));
        assert!(
            session
                .transfer(
                    here,
                    guide.key,
                    other.question,
                    [(one, &a), (two, &b)].into_iter()
                )
                .is_none()
        );
        assert!(
            session
                .transfer(
                    here,
                    guide.key,
                    digest("new"),
                    [(one, &a), (one, &a)].into_iter()
                )
                .is_none()
        );
        let mut same = b.clone();
        for x in &mut same.0 {
            x.question = guide.question;
        }
        assert!(transfer(&a, &same).is_none());
        for x in &mut b.0 {
            x.evidence = digest("stale");
        }
        assert!(transfer(&a, &b).is_none());
    }

    #[test]
    fn lower_work_requires_fewer_batches_and_decisions_without_more_tools() {
        let owner = TaskId::new();
        let guide = case(owner, Route::Guide, 2, 3);
        let compare = |direct: &Outcome| {
            let mut h = History::default();
            twice(&mut h, &guide);
            twice(&mut h, direct);
            h.compare(owner, guide.key, guide.question, std::iter::empty())
                .unwrap()
                .lower_work
        };
        assert_eq!(compare(&case(owner, Route::Direct, 1, 2)), "direct");
        assert_eq!(compare(&case(owner, Route::Direct, 3, 3)), "guide");
        assert_eq!(compare(&case(owner, Route::Direct, 1, 4)), "mixed");
        let mut reviewed = case(owner, Route::Direct, 2, 3);
        reviewed.decisions += 1;
        assert_eq!(compare(&reviewed), "mixed");
        let mut h = History::default();
        twice(&mut h, &guide);
        twice(&mut h, &case(owner, Route::Direct, 1, 2));
        h.record(reviewed);
        assert_eq!(
            h.compare(owner, guide.key, guide.question, std::iter::empty())
                .unwrap()
                .lower_work,
            "mixed"
        );
    }

    #[test]
    fn comparison_is_bound_to_one_question_publication_and_exact_evidence_set() {
        let owner = TaskId::new();
        let other = TaskId::new();
        let direct = case(owner, Route::Direct, 1, 2);
        let guide = case(other, Route::Guide, 2, 3);
        let mut here = History::default();
        let mut there = History::default();
        twice(&mut here, &direct);
        there.record(guide.clone());
        let compare = |h: &History, g: &History| {
            h.compare(
                owner,
                guide.key,
                guide.question,
                [(other, g), (other, g)].into_iter(),
            )
        };
        assert!(compare(&here, &there).is_none());
        for different in [
            Outcome {
                question: digest("other"),
                ..guide.clone()
            },
            Outcome {
                key: Key {
                    revision: 2,
                    ..guide.key
                },
                ..guide.clone()
            },
            Outcome {
                key: Key {
                    binding: digest("changed"),
                    ..guide.key
                },
                ..guide.clone()
            },
            Outcome {
                evidence: digest("other pages"),
                ..guide.clone()
            },
        ] {
            let mut changed = there.clone();
            twice(&mut changed, &different);
            assert!(compare(&here, &changed).is_none());
        }
        there.record(Outcome {
            turn: TurnId::new(),
            ..guide.clone()
        });
        let report = compare(&here, &there).unwrap();
        assert_eq!(report.direct, [2, 4, 4, 0, 2]);
        assert_eq!(report.guide, [2, 6, 6, 0, 0]);
        twice(
            &mut here,
            &Outcome {
                evidence: digest("new pages"),
                ..direct
            },
        );
        twice(
            &mut there,
            &Outcome {
                evidence: digest("new pages"),
                ..guide.clone()
            },
        );
        assert!(compare(&here, &there).is_none());
    }

    #[test]
    fn restored_outcomes_have_bounded_identity_checked_costs() {
        let owner = TaskId::new();
        let mut h = History::default();
        let first = case(owner, Route::Direct, 1, 1);
        h.record(first.clone());
        h.record(first.clone());
        h.record(case(TaskId::new(), Route::Guide, 2, 3));
        assert_eq!(h.0.len(), 1);
        assert!(h.validate(Some(TaskId::new())).is_err());
        for _ in 0..RETAINED {
            h.record(case(owner, Route::Guide, 2, 3));
        }
        assert_eq!(h.0.len(), RETAINED);
        assert!(!h.0.contains(&first));
        h.validate(Some(owner)).unwrap();
        h.0.push_front(first.clone());
        assert!(h.validate(Some(owner)).is_err());
        h.0.pop_back();
        h.0[1] = first.clone();
        assert!(h.validate(None).is_err());
        for bad in [
            Outcome {
                batches: 2,
                ..first.clone()
            },
            Outcome {
                decisions: 1,
                ..first.clone()
            },
            Outcome {
                route: Route::Guide,
                ..first.clone()
            },
            Outcome {
                searches: 1,
                ..first.clone()
            },
            Outcome {
                tools: u16::MAX,
                ..first.clone()
            },
        ] {
            assert!(
                History(VecDeque::from([bad]))
                    .validate(Some(owner))
                    .is_err()
            );
        }
    }
}
