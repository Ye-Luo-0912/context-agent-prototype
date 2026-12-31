//! A model may notice that independent originals arrived in separate
//! rounds. Record the fact only when all tools were those full reads.
//! A later co-read can test cost without certifying the answer.
use super::super::methods::signature;
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Split {
    profile: ContentDigest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) dismissed: Option<OperationId>,
}

impl Outcome {
    fn split_reads(&self) -> bool {
        self.route == Route::Direct
            && self.batches >= 2
            && (self.closing.is_some() || self.decisions == self.batches + 1)
            && self.searches == 0
            && self.strategy.is_none()
            && self.check.is_none()
            && self.grounding.as_ref().is_some_and(|g| {
                g.shelf.is_none() && !g.together && self.tools == u16::from(g.files)
            })
    }

    pub(crate) fn note_split(&mut self, profile: ContentDigest, quoted: usize) {
        if self.split_reads()
            && profile.as_bytes() != &[0; 32]
            && let Some(g) = self.grounding.as_mut()
            && g.terms.len() == quoted
            && g.split.is_none()
        {
            g.split = Some(Box::new(Split {
                profile,
                dismissed: None,
            }));
        }
    }

    pub(super) fn valid_split(&self) -> bool {
        self.grounding
            .as_ref()
            .and_then(|g| g.split.as_ref())
            .is_none_or(|s| {
                s.profile.as_bytes() != &[0; 32]
                    && self.split_reads()
                    && s.dismissed.is_none_or(|id| !id.0.is_nil())
            })
    }

    pub(crate) fn split_profile(&self) -> Option<ContentDigest> {
        let split = self.grounding.as_ref()?.split.as_ref()?;
        split.dismissed.is_none().then_some(split.profile)
    }

    pub(super) fn dismiss_split(&mut self, id: OperationId) -> Option<()> {
        self.split_profile()?;
        self.grounding.as_mut()?.split.as_mut()?.dismissed = Some(id);
        Some(())
    }

    pub(super) fn scope(&self) -> Option<ContentDigest> {
        Some(signature(
            self.grounding.as_ref()?.terms.iter().map(|t| t.digest),
        ))
    }
}

impl Menu {
    pub(crate) fn offers_batch(self, profile: ContentDigest) -> bool {
        self.prior.is_none() && self.basis.and_then(|b| b.split) == Some(profile)
    }
}

impl Study<'_> {
    /// A different purpose may share the same quoted fields. Only invite
    /// comparison. No knowledge of dependency or permission is implied.
    pub(crate) fn for_reader(
        &self,
        question: ContentDigest,
        inputs: ContentDigest,
        batch: Option<(ContentDigest, ContentDigest)>,
    ) -> Option<Review> {
        let reader = self.rows.first()?.0;
        self.review(|s| {
            s.base.inputs == Some(inputs)
                && s.accepts(question)
                && (s.scope != Scope::BatchRelated
                    || (s.base.owner != reader
                        && batch.is_some_and(|(profile, names)| {
                            s.base.split_profile() == Some(profile) && s.base.scope() == Some(names)
                        })))
        })
    }
}

impl Source<'_> {
    pub(super) fn classify_batch(&self, row: &Outcome) -> ResultKind {
        if row.needs_correction() {
            return ResultKind::Corrected;
        }
        if row.inputs != self.base.inputs || row.evidence != self.base.evidence {
            return ResultKind::OtherPages;
        }
        if let Some(check) = row.check {
            return if check.passed {
                ResultKind::VerifiedSeparately
            } else {
                ResultKind::FailedCheck
            };
        }
        if row.route != Route::Direct {
            return ResultKind::OtherRoute;
        }
        // Reopening an identical page intentionally invalidates the
        // co-read proof. The already matched exposure, files and final
        // windows still establish that this was not a one-batch saving.
        // Absence of that proof can never support a positive vote.
        match row.scope() {
            None if row.batches > 1 || row.tools > self.base.tools => return ResultKind::NoGain,
            scope if scope != self.base.scope() => return ResultKind::OtherPages,
            _ => {}
        }
        if row.batches == 1
            && row.decisions < self.base.decisions
            && row.tools == self.base.tools
            && row
                .grounding
                .as_ref()
                .is_some_and(|g| g.together && u16::from(g.files) == row.tools)
        {
            ResultKind::Saved
        } else {
            ResultKind::NoGain
        }
    }
}

/// The proposing task can weigh repeated delivery work against the
/// cost of its own proposal. Count comparable attempts here, including
/// repetitions. They still give at most one independent vote per reader.
#[derive(Default, Serialize)]
pub(crate) struct BatchEffort {
    comparable_attempts: usize,
    fewer_decisions: usize,
    extra_decisions: usize,
    excluded_attempts: usize,
    proposal_tool_calls_at_least: u64,
}

impl Study<'_> {
    /// Called only after the owning study has checked identities.
    pub(crate) fn batch_effort(&self, owner: TaskId) -> Option<BatchEffort> {
        let (_, history) = self.rows.iter().find(|(id, _)| *id == owner)?;
        let base = history
            .0
            .iter()
            .find(|r| r.key == self.key && r.proposal.is_some())?;
        let proposal = *base.proposal.as_deref()?;
        if proposal.action != Action::TestBatchRelated || base.needs_correction() {
            return None;
        }
        let source = Source {
            base,
            proposal,
            target: Route::Direct,
            scope: Scope::BatchRelated,
        };
        // Listing and editing are distinct calls. This lower bound omits
        // unsuccessful attempts, follow-up inspection and final replies.
        let mut cost = BatchEffort {
            proposal_tool_calls_at_least: proposal.edit.revision.saturating_mul(2),
            ..Default::default()
        };
        for row in self.rows.iter().flat_map(|(_, history)| history.0.iter()) {
            match source.classify(row) {
                Some(ResultKind::Saved | ResultKind::NoGain) => {
                    cost.comparable_attempts += 1;
                    cost.fewer_decisions +=
                        usize::from(base.decisions.saturating_sub(row.decisions));
                    cost.extra_decisions +=
                        usize::from(row.decisions.saturating_sub(base.decisions));
                }
                Some(_) => cost.excluded_attempts += 1,
                None => {}
            }
        }
        Some(cost)
    }
}
