//! Task-local, bounded observations of exact *published* rule revisions.
//! Presentation counts and independent comparisons are separate facts.
//! No answers, file bodies or user inputs are retained here.
use super::*;

const RECORDS: usize = 8;
const SIGNATURES: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Key {
    pub memory_id: ContentDigest,
    pub revision: u64,
    pub binding: ContentDigest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Comparison {
    Pending,
    Agrees(ContentDigest),
    Conflict,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Observation {
    pub owner: TaskId,
    pub key: Key,
    pub comparison: Comparison,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    owner: TaskId,
    key: Key,
    presentations: u32,
    agreements: Vec<ContentDigest>,
    conflict: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct History(VecDeque<Record>);

#[derive(Debug, Default, Serialize)]
pub(crate) struct Summary {
    pub prior_presentations: u32,
    pub distinct_agreements: usize,
    pub prior_conflict: bool,
    pub at_capacity: bool,
    pub other_tasks: usize,
}

impl History {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn validate(&self, owner: Option<TaskId>) -> Result<(), String> {
        if self.0.len() > RECORDS
            || self.0.iter().enumerate().any(|(i, r)| {
                r.owner.0.is_nil()
                    || owner.is_some_and(|id| id != r.owner)
                    || r.key.revision == 0
                    || r.presentations == 0
                    || r.agreements.len() > SIGNATURES
                    || r.agreements.len() + usize::from(r.conflict) > r.presentations as usize
                    || r.agreements.iter().collect::<HashSet<_>>().len() != r.agreements.len()
                    || self.0.iter().take(i).any(|entry| entry.key == r.key)
            })
        {
            return Err("invalid task rule observation history".into());
        }
        Ok(())
    }

    pub(crate) fn summary(&self, owner: TaskId, key: Key) -> Summary {
        match self.0.iter().find(|r| r.key == key && r.owner == owner) {
            Some(r) => Summary {
                prior_presentations: r.presentations,
                distinct_agreements: r.agreements.len(),
                prior_conflict: r.conflict,
                at_capacity: r.agreements.len() == SIGNATURES,
                other_tasks: 0,
            },
            None => Summary {
                at_capacity: self.0.len() == RECORDS && self.0.iter().all(|r| r.conflict),
                ..Default::default()
            },
        }
    }

    /// Aggregate only records for a currently visible public version.
    /// Never include private note identities, old prompts, or input hashes.
    pub(crate) fn session_summary<'a>(
        &'a self,
        owner: TaskId,
        key: Key,
        others: impl Iterator<Item = (TaskId, &'a Self)>,
    ) -> Summary {
        let mut result = self.summary(owner, key);
        let mut signatures = HashSet::new();
        let mut seen = HashSet::new();
        for (task, log) in std::iter::once((owner, self)).chain(others.take(32)) {
            if !seen.insert(task) {
                continue;
            }
            if let Some(r) = log.0.iter().find(|r| r.owner == task && r.key == key) {
                if task != owner {
                    result.other_tasks += 1;
                    result.prior_presentations =
                        result.prior_presentations.saturating_add(r.presentations);
                }
                result.prior_conflict |= r.conflict;
                result.at_capacity |= r.agreements.len() == SIGNATURES;
                signatures.extend(r.agreements.iter().copied());
            }
        }
        result.distinct_agreements = signatures.len();
        result
    }

    pub(crate) fn record(&mut self, obs: Observation) {
        let mut entry = if let Some(slot) = self
            .0
            .iter()
            .position(|r| r.key == obs.key && r.owner == obs.owner)
        {
            self.0.remove(slot).expect("existing revision")
        } else {
            if self.0.len() >= RECORDS {
                let Some(slot) = self.0.iter().position(|r| !r.conflict) else {
                    return;
                };
                self.0.remove(slot);
            }
            Record {
                owner: obs.owner,
                key: obs.key,
                presentations: 0,
                agreements: Vec::new(),
                conflict: false,
            }
        };
        entry.presentations = entry.presentations.saturating_add(1);
        match obs.comparison {
            Comparison::Pending => {}
            Comparison::Conflict => entry.conflict = true,
            Comparison::Agrees(signature)
                if !entry.conflict
                    && entry.agreements.len() < SIGNATURES
                    && !entry.agreements.contains(&signature) =>
            {
                entry.agreements.push(signature);
            }
            _ => {}
        }
        self.0.push_back(entry);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key(n: u64) -> Key {
        Key {
            memory_id: ContentDigest::sha256_bytes(b"published"),
            revision: n,
            binding: ContentDigest::sha256_bytes(b"sources"),
        }
    }
    #[test]
    fn active_task_only_deduplicates_and_keeps_prior_counterexamples() {
        let owner = TaskId::new();
        let mut notes = TaskNotes::default();
        let snapshot = serde_json::to_value(&notes).unwrap();
        assert!(snapshot.get("rule_history").is_none());
        let k = key(1);
        let sig = ContentDigest::sha256_bytes(b"one input set");
        for comparison in [
            Comparison::Pending,
            Comparison::Agrees(sig),
            Comparison::Agrees(sig),
            Comparison::Conflict,
            Comparison::Agrees(sig),
        ] {
            notes.rule_history.record(Observation {
                owner,
                key: k,
                comparison,
            });
        }
        assert!(!notes.is_empty());
        let mut restored: TaskNotes =
            serde_json::from_value(serde_json::to_value(&notes).unwrap()).unwrap();
        assert!(restored.validate(Some(owner)).is_ok());
        assert!(restored.validate(Some(TaskId::new())).is_err());
        let summary = restored.rule_history.summary(owner, k);
        assert_eq!(summary.prior_presentations, 5);
        assert_eq!(summary.distinct_agreements, 1);
        assert!(summary.prior_conflict);
        assert!(!restored.rule_history.summary(owner, key(2)).prior_conflict);
        for n in 2..=40 {
            restored.rule_history.record(Observation {
                owner,
                key: key(n),
                comparison: Comparison::Pending,
            });
        }
        assert_eq!(restored.rule_history.0.len(), RECORDS);
        assert!(restored.rule_history.summary(owner, k).prior_conflict);
        let bad = restored.rule_history.0[0].clone();
        restored.rule_history.0[1] = bad;
        assert!(restored.validate(Some(owner)).is_err());
    }

    #[test]
    fn same_public_binding_in_a_retained_session_shares_only_bounded_counts() {
        let (one, two) = (TaskId::new(), TaskId::new());
        let mut past = History::default();
        let mut current = History::default();
        for (h, owner) in [(&mut past, one), (&mut current, two)] {
            h.record(Observation {
                owner,
                key: key(1),
                comparison: Comparison::Agrees(ContentDigest::sha256_bytes(b"same cases")),
            });
        }
        past.record(Observation {
            owner: one,
            key: key(1),
            comparison: Comparison::Conflict,
        });
        let prior = current.session_summary(two, key(1), [(one, &past), (one, &past)].into_iter());
        assert_eq!(prior.other_tasks, 1);
        assert_eq!(prior.distinct_agreements, 1);
        assert_eq!(prior.prior_presentations, 3);
        assert!(prior.prior_conflict);
        assert!(
            !current
                .session_summary(two, key(2), [(one, &past)].into_iter())
                .prior_conflict
        );
        let mut changed = key(1);
        changed.binding = ContentDigest::sha256_bytes(b"changed");
        assert_eq!(
            current
                .session_summary(two, changed, [(one, &past)].into_iter())
                .prior_presentations,
            0
        );
    }
    #[test]
    fn bound_storage_and_never_turn_conflict_into_support() {
        let owner = TaskId::new();
        let mut h = History::default();
        for n in 1..=100 {
            h.record(Observation {
                owner,
                key: key(1),
                comparison: Comparison::Agrees(ContentDigest::sha256_bytes(&[n])),
            });
        }
        assert_eq!(h.summary(owner, key(1)).distinct_agreements, SIGNATURES);
        for n in 1..=10 {
            h.record(Observation {
                owner,
                key: key(n),
                comparison: Comparison::Conflict,
            });
        }
        assert!(h.summary(owner, key(1)).prior_conflict);
        assert!(h.summary(owner, key(20)).at_capacity);
        assert!(h.validate(Some(owner)).is_ok());
        h.0[0].presentations = 0;
        assert!(h.validate(Some(owner)).is_err());
    }
}
