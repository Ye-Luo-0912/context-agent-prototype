//! Relevance is the reader's decision. It is separate from what the
//! reader actually inspected, and from any later assessment of its answer.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Fit {
    Apply,
    Different,
    TraceCallers,
    CheckException,
    Verify,
    Unsure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Expansion {
    pub inputs: ContentDigest,
    pub evidence: ContentDigest,
    pub exception: Fit,
}

impl Expansion {
    pub(crate) fn valid_for(&self, row: &Outcome, m: &Use) -> bool {
        row.route == super::super::Route::Direct
            && row.batches == 3
            && row.searches == 1
            && row.check.is_none()
            && row.inputs.is_some_and(|v| v != self.inputs)
            && row.evidence != self.evidence
            && m.fit.is_none()
            && m.after_read.is_none()
            && m.purpose.is_some()
            && m.check == Kind::TraceUses
            && m.ids.len() == 1
            && matches!(self.exception, Fit::CheckException | Fit::TraceCallers)
            && m.related
                .as_ref()
                .is_none_or(|a| a.evidence == self.evidence)
            && m.read_first
                .as_ref()
                .is_none_or(|a| a.evidence == self.evidence)
            && row.grounding.as_deref().is_some_and(|g| {
                !g.together
                    && (3..=4).contains(&g.files)
                    && row.tools == u16::from(g.files) + 1
                    && m.scope == Some(signature(g.terms.iter().map(|t| t.digest)))
                    && g.terms
                        .iter()
                        .any(|t| t.digest == m.focus && t.traced && t.occurrences_in_files >= 3)
            })
    }
}

impl Source {
    pub(super) fn expanded(&self, row: &Outcome) -> bool {
        let Some(m) = row.method_use.as_deref() else {
            return false;
        };
        row.owner != self.owner
            && self.focus == m.focus
            && self.scope == m.scope
            && self.kind == m.check
            && self.purpose == m.purpose
            && m.ids == [self.born]
            && m.policy_since == self.policy_since
            && row
                .feedback
                .is_some_and(|f| f.result != ReplyResult::Withdrawn)
            && m.expanded
                .as_ref()
                .is_some_and(|x| x.inputs == self.inputs && x.evidence == self.evidence)
    }
}

impl Use {
    pub(super) fn effective_fit(&self) -> Option<Fit> {
        self.after_read.or(self.fit)
    }

    pub(crate) fn traced_exception(&self, g: &Grounding) -> bool {
        self.check == Kind::TraceUses
            && self.fit == Some(Fit::Apply)
            && self.supports_judgment(g)
            && g.terms.iter().any(|t| t.digest == self.focus && t.traced)
    }

    pub(crate) fn supports_judgment(&self, g: &Grounding) -> bool {
        self.purpose.is_some()
            && self.scope == Some(signature(g.terms.iter().map(|t| t.digest)))
            && g.together
            && g.permits(self.focus, self.check)
    }

    pub(super) fn valid_fit(&self, row: &Outcome) -> bool {
        (self.purpose.is_none() || self.scope.is_some())
            && self
                .expanded
                .as_deref()
                .is_none_or(|x| x.valid_for(row, self))
            && self.after_read.is_none_or(|f| {
                matches!(f, Fit::TraceCallers | Fit::CheckException)
                    && row.route == super::super::Route::Direct
                    && row.batches == 2
                    && row.searches == 1
                    && row.check.is_none()
                    && row.grounding.as_deref().is_some_and(|g| {
                        self.traced_exception(g) && row.tools == u16::from(g.files) + 1
                    })
            })
            && (self.fit.is_none()
                || row
                    .grounding
                    .as_deref()
                    .is_some_and(|g| self.supports_judgment(g)))
    }
}

/// Count one decision per retained task. Conflicting decisions remain
/// visible to the author without choosing the most favorable one.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) struct Judgments {
    pub applied: usize,
    pub different: usize,
    pub callers: usize,
    pub exception: usize,
    pub verify: usize,
    pub unsure: usize,
    pub silent: usize,
    pub mixed: usize,
    #[serde(skip_serializing_if = "is_zero")]
    pub changed_after_read: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

impl Study<'_> {
    pub(super) fn judgments(&self, sources: &[Source]) -> Judgments {
        let mut tasks = std::collections::HashMap::new();
        let mut changed = HashSet::new();
        for &row in &self.rows {
            let Some(m) = row.method_use.as_ref() else {
                continue;
            };
            if !sources.iter().all(|s| s.grounded_response(row).is_some())
                || !row
                    .grounding
                    .as_deref()
                    .is_some_and(|g| m.supports_judgment(g))
            {
                continue;
            }
            if m.after_read.is_some() {
                changed.insert(row.owner);
            }
            let entry = tasks.entry(row.owner).or_insert(Some(m.effective_fit()));
            if *entry != Some(m.effective_fit()) {
                *entry = None;
            }
        }
        let mut counts = Judgments {
            changed_after_read: changed.len(),
            ..Default::default()
        };
        for choice in tasks.into_values() {
            let n = match choice {
                Some(Some(Fit::Apply)) => &mut counts.applied,
                Some(Some(Fit::Different)) => &mut counts.different,
                Some(Some(Fit::TraceCallers)) => &mut counts.callers,
                Some(Some(Fit::CheckException)) => &mut counts.exception,
                Some(Some(Fit::Verify)) => &mut counts.verify,
                Some(Some(Fit::Unsure)) => &mut counts.unsure,
                Some(None) => &mut counts.silent,
                None => &mut counts.mixed,
            };
            *n += 1;
        }
        counts
    }
}
