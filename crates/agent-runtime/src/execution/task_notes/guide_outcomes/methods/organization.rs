//! Partitions are model-authored but must be wholly grounded. Only a
//! digest of the exact set of requested identifiers travels to a reader.
//! Pausing or merging parks one owner's contribution without erasing it.
use super::*;
use agent_contracts::{GuideMethodCase, GuideMethodControl as Control, GuideMethodState as Status};

pub(crate) fn signature(names: impl IntoIterator<Item = ContentDigest>) -> ContentDigest {
    let mut names = names.into_iter().collect::<Vec<_>>();
    names.sort_unstable();
    names.dedup();
    let bytes = names
        .into_iter()
        .flat_map(|d| *d.as_bytes())
        .collect::<Vec<_>>();
    ContentDigest::sha256_bytes(&bytes)
}

pub(super) fn subject(focus: ContentDigest, case: &GuideMethodCase) -> ContentDigest {
    case.alternate_focus.as_deref().map(token).unwrap_or(focus)
}

fn scope(focus: ContentDigest, case: &GuideMethodCase) -> ContentDigest {
    signature(std::iter::once(subject(focus, case)).chain(case.fields.iter().map(|s| token(s))))
}

pub(super) fn plan(claim: &GuideMethod) -> Option<ContentDigest> {
    if claim.cases.is_empty() {
        return None;
    }
    let mut entries: Vec<_> = claim
        .cases
        .iter()
        .map(|c| {
            let focus = token(&claim.focus);
            let names = scope(focus, c);
            // Keep legacy plan hashes stable. The same set can assign the
            // leading role to a different name or have a different purpose.
            let identity = match c.purpose {
                None => names,
                Some(p) => ContentDigest::sha256_bytes(
                    serde_json::json!(("case.purpose.v1", names, subject(focus, c), p))
                        .to_string()
                        .as_bytes(),
                ),
            };
            (identity, c.check, c.try_related)
        })
        .collect();
    entries.sort_by_key(|e| e.0);
    Some(ContentDigest::sha256_bytes(
        serde_json::json!(entries).to_string().as_bytes(),
    ))
}

/// Separately identify uninterrupted cases across edits of sibling cases.
/// Two cases born in one operation still have distinct scope signatures.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Binding {
    pub(super) scope: ContentDigest,
    pub(super) born: OperationId,
    pub(super) revision: u64,
    // Changing the transfer policy does not change the underlying check.
    // Earlier contrasts cannot authorize a newly enabled transfer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) policy_since: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) control: Option<Box<Control>>,
}

impl Binding {
    pub(super) fn held(&self) -> bool {
        self.control
            .as_deref()
            .is_some_and(|c| c.state == Status::Paused)
    }
    fn valid_control(&self) -> bool {
        self.control.as_deref().is_none_or(|c| {
            c.method_id == self.born
                && c.case_scope == Some(self.scope)
                && !c.id.0.is_nil()
                && c.id != self.born
                && c.revision > 0
                && (c.revision > 1) == c.replaces.is_some()
                && c.replaces
                    .is_none_or(|id| !id.0.is_nil() && id != self.born && id != c.id)
                && c.state
                    == if c.revision.is_multiple_of(2) {
                        Status::Active
                    } else {
                        Status::Paused
                    }
        })
    }
}

impl Method {
    pub(super) fn create(stamp: Edit, claim: &GuideMethod, previous: Option<&Method>) -> Self {
        let prior_actions = previous.map_or(0, Method::non_author_actions);
        let previous = previous.filter(|m| {
            m.stamp.focus == stamp.focus
                && m.stamp.basis == stamp.basis
                && m.stamp.edit.basis_turn == stamp.edit.basis_turn
        });
        let bindings = claim
            .cases
            .iter()
            .map(|case| {
                let key = scope(stamp.focus, case);
                let mut binding = previous
                    .and_then(|old| {
                        old.claim
                            .cases
                            .iter()
                            .zip(&old.bindings)
                            .find(|(c, b)| {
                                b.scope == key
                                    && c.check == case.check
                                    && c.purpose == case.purpose
                                    && c.alternate_focus == case.alternate_focus
                            })
                            .map(|(_, b)| b.clone())
                    })
                    .unwrap_or(Binding {
                        scope: key,
                        born: stamp.edit.id,
                        control: None,
                        revision: stamp.edit.revision,
                        policy_since: None,
                    });
                binding.policy_since = case
                    .try_related
                    .then_some(binding.policy_since.unwrap_or(stamp.edit.revision));
                binding
            })
            .collect();
        Self {
            stamp,
            claim: claim.clone(),
            bindings,
            control: None,
            reviewed: None,
            watched: Vec::new(),
            strategy: None,
            review_rule: None,
            prior_actions,
        }
    }

    pub(super) fn valid_structure(&self, row: &Outcome) -> bool {
        let id = self.stamp.edit;
        if !self.valid_review()
            || !self.valid_strategy()
            || !self.valid_rule(row)
            || self
                .control
                .as_ref()
                .is_some_and(|c| c.state == Status::Shelved && !self.can_shelve())
            || self.stamp.case_plan != plan(&self.claim)
            || self.claim.cases.len() != self.bindings.len()
            || (!self.bindings.is_empty() && row.check.is_some())
            || self
                .bindings
                .iter()
                .filter_map(|b| b.control.as_deref())
                .fold(0u64, |n, c| n.saturating_add(c.revision))
                > self.prior_actions
        {
            return false;
        }
        if let Some(c) = self.control.as_deref()
            && (c.id.0.is_nil()
                || c.case_scope.is_some()
                || c.method_id != id.id
                || c.id == id.id
                || c.revision == 0
                || (c.revision > 1) != c.replaces.is_some()
                || c.replaces
                    .is_some_and(|p| p.0.is_nil() || p == c.id || p == id.id)
                || (c.state == Status::Active) != (c.revision.is_multiple_of(2)))
        {
            return false;
        }
        let mut seen = HashSet::new();
        self.claim
            .cases
            .iter()
            .zip(&self.bindings)
            .all(|(case, b)| {
                !b.born.0.is_nil()
                    && b.valid_control()
                    && b.policy_since.is_some() == case.try_related
                    && b.policy_since
                        .is_none_or(|v| (b.revision..=id.revision).contains(&v))
                    && (1..=id.revision).contains(&b.revision)
                    && (b.revision == id.revision) == (b.born == id.id)
                    && (b.revision.checked_add(1) == Some(id.revision))
                        == (Some(b.born) == id.replaces)
                    && b.scope == scope(self.stamp.focus, case)
                    && seen.insert(b.scope)
                    && row.permits(subject(self.stamp.focus, case), case.check)
                    && row
                        .grounding
                        .as_ref()
                        .is_some_and(|g| case.fields.iter().all(|s| g.contains(token(s))))
            })
    }
}

impl Menu {
    pub(crate) fn parked(self) -> bool {
        self.control.is_some_and(|c| c.state != Status::Active)
    }
}

impl History {
    /// A pause is local to this exact binding. An active sibling must
    /// not lose its history. Restore needs the same evidence as the owner.
    pub(in crate::execution::task_notes) fn control_case(
        &mut self,
        owner: TaskId,
        key: Key,
        menu: Menu,
        id: OperationId,
        index: usize,
        state: Status,
    ) -> Option<(Control, Option<ContentDigest>, Option<Check>)> {
        if self.menu(owner, key, false)? != menu
            || menu.parked()
            || !matches!(state, Status::Paused | Status::Active)
        {
            return None;
        }
        let stamp = menu.existing?;
        let row = self
            .0
            .iter_mut()
            .find(|r| r.owner == owner && r.key == key && r.turn == stamp.edit.basis_turn)?;
        let inputs = if state == Status::Active {
            if row.method_basis() != Some(stamp.basis) {
                return None;
            }
            Some(row.inputs?)
        } else {
            None
        };
        let method = row.method.as_mut()?;
        let binding = method.bindings.get_mut(index)?;
        if binding.held() != (state == Status::Active) {
            return None;
        }
        let ctrl = Control {
            id,
            method_id: binding.born,
            case_scope: Some(binding.scope),
            state,
            revision: binding
                .control
                .as_ref()
                .map_or(0, |c| c.revision)
                .checked_add(1)?,
            replaces: binding.control.as_ref().map(|c| c.id),
        };
        binding.control = Some(Box::new(ctrl));
        method.prior_actions = method.prior_actions.checked_add(1)?;
        method.clear_review();
        self.validate(Some(owner)).ok()?;
        Some((ctrl, inputs, None))
    }
    pub(in crate::execution::task_notes) fn control_method(
        &mut self,
        owner: TaskId,
        key: Key,
        menu: Menu,
        id: OperationId,
        state: Status,
    ) -> Option<(Control, Option<ContentDigest>, Option<Check>)> {
        if self.menu(owner, key, false)? != menu || menu.parked() != (state == Status::Active) {
            return None;
        }
        let e = menu.existing?;
        let r = self
            .0
            .iter_mut()
            .find(|r| r.owner == owner && r.key == key && r.turn == e.edit.basis_turn)?;
        // Pausing must remain possible when source verification is unavailable.
        let (inputs, check) = if state == Status::Paused {
            (None, None)
        } else {
            if r.method_basis() != Some(e.basis) {
                return None;
            }
            (Some(r.inputs?), r.check)
        };
        let c = Control {
            id,
            method_id: e.edit.id,
            case_scope: None,
            state,
            revision: menu.control.map_or(0, |v| v.revision).checked_add(1)?,
            replaces: menu.control.map(|v| v.id),
        };
        let method = r.method.as_mut()?;
        if state == Status::Shelved && !method.can_shelve() {
            return None;
        }
        method.control = Some(Box::new(c));
        method.clear_review();
        if state == Status::Active {
            self.activate(e.edit.basis_turn)?;
        }
        self.validate(Some(owner)).ok()?;
        Some((c, inputs, check))
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct CaseSummary {
    index: usize,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    paused: bool,
    state: State,
    observed: usize,
    corrected: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    independent_corrected: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    related: Option<super::super::related::Stats>,
    #[serde(skip_serializing_if = "Option::is_none")]
    purpose: Option<Purpose>,
    #[serde(skip_serializing_if = "Option::is_none")]
    decisions: Option<Judgments>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expanded_tasks: Option<usize>,
}

pub(crate) struct OwnerReview {
    pub review: Review,
    pub overlaps: [usize; 2],
    pub cases: Vec<CaseSummary>,
    pub merge: Option<ContentDigest>,
    pub matched: Option<usize>,
    pub basis_active: bool,
    pub attention: Option<Attention>,
    pub shelved_demand: Vec<shelf::Demand>,
    pub accounting: Accounting,
    pub strategy: strategy::Summary,
}

impl Source {
    fn same_plan(&self, peer: &Self) -> bool {
        !self.has_strategy
            && !self.any_held
            && !peer.any_held
            && !peer.has_strategy
            && self.stamp.focus == peer.stamp.focus
            && self.stamp.when_quoted == peer.stamp.when_quoted
            && self.stamp.check == peer.stamp.check
            && self.stamp.case_plan == peer.stamp.case_plan
            && self.check == peer.check
            && self.inputs == peer.inputs
    }
    pub(super) fn overlaps(&self, other: &Self) -> bool {
        if self.case_held || other.case_held {
            return false;
        }
        if self.focus != other.focus || self.inputs != other.inputs {
            return false;
        }
        match (self.scope, other.scope) {
            (Some(a), Some(b)) => a == b,
            (None, None) => {
                self.stamp.when_quoted == other.stamp.when_quoted
                    || self.stamp.when_quoted.is_none()
                    || other.stamp.when_quoted.is_none()
            }
            _ => true,
        }
    }
}

impl Study<'_> {
    /// A secondary name may identify a single approved publication,
    /// never a private claim or the most popular of several publications.
    pub(crate) fn alternate_key<'a>(
        reader: TaskId,
        current: &'a crate::execution::task_notes::TaskNotes,
        others: impl Iterator<Item = (TaskId, &'a crate::execution::task_notes::TaskNotes)>,
        name: ContentDigest,
        requested: ContentDigest,
    ) -> Option<Key> {
        let mut candidate = None;
        for (owner, notes) in std::iter::once((reader, current)).chain(others.take(OTHER_TASKS)) {
            for sample in notes.samples(owner) {
                let h = if reader == owner {
                    notes.outcomes_for(sample.key)
                } else {
                    notes.shared_outcomes(sample.key)
                };
                for r in
                    h.0.iter()
                        .filter(|r| r.key == sample.key && r.owner == owner)
                {
                    let Some(m) = r.method.as_deref() else {
                        continue;
                    };
                    if !m.claim.cases.iter().zip(&m.bindings).any(|(case, b)| {
                        !b.held()
                            && case.alternate_focus.as_deref().map(token) == Some(name)
                            && case.purpose.is_some()
                            && b.scope == requested
                    }) {
                        continue;
                    }
                    if !r.valid() {
                        return None;
                    }
                    if Source::from(r)?.active && candidate.replace(r.key).is_some() {
                        return None;
                    }
                }
            }
        }
        candidate
    }

    /// A merge only parks this duplicate. Never choose between peers
    /// by order, combine their grades, or silently restore a lost peer.
    pub(crate) fn owner(&self, owner: TaskId, requested: &[ContentDigest]) -> Option<OwnerReview> {
        let mine = self
            .sources
            .iter()
            .filter(|s| s.owner == owner)
            .collect::<Vec<_>>();
        let first = **mine.first()?;
        let target = signature(requested.iter().copied());
        let matched = mine.iter().position(|s| s.scope == Some(target));
        let mut reviews = Vec::new();
        let mut cases = Vec::new();
        for (index, &s) in mine.iter().enumerate() {
            let view = self.review(std::slice::from_ref(s), None)?;
            if s.scope.is_some() {
                cases.push(CaseSummary {
                    index,
                    state: view.state,
                    paused: s.case_held,
                    observed: view.outcomes.observed,
                    corrected: view.outcomes.corrected,
                    independent_corrected: s.independent_binding().and_then(|case| {
                        let n = self
                            .review_corrections
                            .iter()
                            .filter(|r| r.case == case && r.owner != owner)
                            .map(|r| r.owner)
                            .collect::<HashSet<_>>()
                            .len();
                        (n > 0).then_some(n)
                    }),
                    related: view.value.related.stats(),
                    purpose: s.purpose,
                    decisions: s.purpose.map(|_| view.judgments),
                    expanded_tasks: (view.expanded > 0).then_some(view.expanded),
                });
            }
            reviews.push(view);
        }
        let mut same = HashSet::new();
        let mut others = HashSet::new();
        let mut peer = None;
        for s in self
            .sources
            .iter()
            .filter(|s| s.active && s.owner != owner && mine.iter().any(|m| m.overlaps(s)))
        {
            if first.same_plan(s) {
                same.insert(s.owner);
                peer = Some(token(&s.stamp.edit.id.to_string()));
            } else {
                others.insert(s.owner);
            }
        }
        let contrary = |r: &Review| {
            r.state == State::Counterexample
                || r.value.related.has_correction()
                || r.value.later_corrected > 0
        };
        let mut safe = !reviews.iter().any(contrary);
        if same.len() == 1 && others.is_empty() && safe {
            for s in self
                .sources
                .iter()
                .filter(|s| s.active && same.contains(&s.owner))
            {
                if contrary(&self.review(std::slice::from_ref(s), None)?) {
                    safe = false;
                    break;
                }
            }
        }
        let merge = if same.len() == 1 && others.is_empty() && first.basis_active && safe {
            peer
        } else {
            None
        };
        let select = matched
            .or_else(|| {
                reviews.iter().position(|r| {
                    r.state == State::Counterexample || r.value.related.has_correction()
                })
            })
            .unwrap_or(0);
        let method = self
            .rows
            .iter()
            .find(|r| r.owner == owner && r.turn == first.stamp.edit.basis_turn)?
            .method
            .as_deref()?;
        let shared = self.shared_strategy(&mine, &reviews, method);
        let strategy = shared.summary(method, same.len() + others.len() > 0);
        let accounting = self.accounting(&mine, &reviews, method, &shared);
        let (shelved_demand, shelf_review) = self.shelf_demand(&mine, method);
        let attention = shelf_review
            .or_else(|| self.attention(&mine, &reviews, [same.len(), others.len()], &strategy));
        Some(OwnerReview {
            attention,
            shelved_demand,
            accounting,
            strategy,
            review: reviews.swap_remove(select),
            overlaps: [same.len(), others.len()],
            cases,
            merge,
            matched,
            basis_active: first.basis_active,
        })
    }
}
