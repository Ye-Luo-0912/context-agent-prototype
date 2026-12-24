//! Bounded per-task evidence of navigation costs. Opening a guide, reading
//! the indicated lines and reaching a correct conclusion are separate facts.
//! No raw paths, ranges, bodies, questions, grants or model scores persist.
use super::observations::Key;
use super::*;

const RETAINED: usize = 8;
const MAX_CARD_BYTES: usize = 1536;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Visit {
    pub owner: TaskId,
    pub key: Key,
    pub missing: u8,
    pub reached: u8,
    pub reads: u8,
    pub broader: u8,
    pub lines: u64,
    pub outside: u64,
    pub dismissed: bool,
    pub hint_bytes: u32,
}

impl Visit {
    fn valid(&self) -> bool {
        !self.owner.0.is_nil()
            && self.key.revision != 0
            && self.missing as usize <= MAX_TASK_NOTE_SOURCES
            && self.reached <= self.missing
            && self.reached <= self.reads
            && self.reads <= 4
            && self.broader <= self.reads
            && u64::from(self.broader) <= self.outside
            && self.outside <= self.lines
            && u64::from(self.reached.max(self.broader)) <= self.lines - self.outside
            && self.lines <= u64::from(self.reads) * u64::from(u32::MAX)
            && self.lines >= u64::from(self.reads)
            && self.hint_bytes > 0
            && self.hint_bytes as usize <= MAX_CARD_BYTES * 5
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct History(VecDeque<Visit>);

#[derive(Default, Debug, Serialize)]
pub(crate) struct Summary {
    pub lookups: usize,
    pub already_visible: usize,
    pub all_gaps_read: usize,
    pub broader_visits: usize,
    pub dismissed: usize,
    pub direct_reads: usize,
    pub read_lines: u64,
    pub outside_lines: u64,
    pub hint_bytes: u64,
    pub other_tasks: usize,
}

impl History {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub(super) fn validate(&self, owner: Option<TaskId>) -> Result<(), String> {
        if self.0.len() > RETAINED
            || self
                .0
                .iter()
                .any(|s| !s.valid() || owner.is_some_and(|id| id != s.owner))
        {
            return Err("invalid navigation history".into());
        }
        Ok(())
    }

    /// Updates require the exact active tail. A restored record can only
    /// contribute to a summary, never resume an in-flight consultation.
    pub(crate) fn observe(&mut self, previous: Option<&Visit>, next: &Visit) -> bool {
        if !next.valid() {
            return false;
        }
        if let Some(old) = previous {
            if self.0.back() != Some(old)
                || old.owner != next.owner
                || old.key != next.key
                || old.missing != next.missing
                || old.dismissed
                || old.reads > next.reads
                || old.reached > next.reached
                || old.lines > next.lines
                || old.broader > next.broader
                || old.outside > next.outside
                || old.hint_bytes > next.hint_bytes
            {
                return false;
            }
            self.0.pop_back();
        } else if self.0.len() == RETAINED {
            self.0.pop_front();
        }
        self.0.push_back(next.clone());
        true
    }

    pub(crate) fn summary<'a>(
        &'a self,
        owner: TaskId,
        key: Key,
        other: impl Iterator<Item = (TaskId, &'a History)>,
    ) -> Summary {
        let mut answer = Summary::default();
        let mut seen = HashSet::new();
        for (task, h) in std::iter::once((owner, self)).chain(other.take(32)) {
            if !seen.insert(task) {
                continue;
            }
            let before = answer.lookups;
            for r in h.0.iter().filter(|r| r.owner == task && r.key == key) {
                answer.lookups += 1;
                answer.already_visible += usize::from(r.missing == 0);
                answer.all_gaps_read += usize::from(r.missing != 0 && r.reached == r.missing);
                answer.broader_visits += usize::from(r.broader > 0);
                answer.dismissed += usize::from(r.dismissed);
                answer.direct_reads += r.reads as usize;
                answer.read_lines += r.lines;
                answer.outside_lines += r.outside;
                answer.hint_bytes += u64::from(r.hint_bytes);
            }
            answer.other_tasks += usize::from(task != owner && answer.lookups > before);
        }
        answer
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(owner: TaskId) -> Visit {
        Visit {
            owner,
            key: Key {
                memory_id: ContentDigest::sha256_bytes(b"public"),
                revision: 1,
                binding: ContentDigest::sha256_bytes(b"source"),
            },
            missing: 2,
            reached: 0,
            reads: 0,
            broader: 0,
            lines: 0,
            outside: 0,
            dismissed: false,
            hint_bytes: 128,
        }
    }

    #[test]
    fn exact_revisions_only_replace_a_live_tail_and_bound_the_checkpoint() {
        let owner = TaskId::new();
        let first = sample(owner);
        let mut notes = TaskNotes::default();
        let old = serde_json::to_value(&notes).unwrap();
        assert!(old.get("guide_history").is_none());
        assert!(serde_json::from_value::<TaskNotes>(old).unwrap().is_empty());
        let h = &mut notes.guide_history;
        assert!(h.observe(None, &first));
        let mut done = first.clone();
        done.reached = 2;
        done.reads = 2;
        done.lines = 7;
        assert!(h.observe(Some(&first), &done));
        assert!(!h.observe(Some(&first), &done));
        assert!(!h.observe(Some(&done), &first));
        let second = TaskId::new();
        let mut other = History::default();
        let mut sample = sample(second);
        sample.dismissed = true;
        assert!(other.observe(None, &sample));
        let stats = h.summary(
            owner,
            first.key,
            [(second, &other), (second, &other)].into_iter(),
        );
        assert_eq!(
            (
                stats.other_tasks,
                stats.lookups,
                stats.all_gaps_read,
                stats.dismissed
            ),
            (1, 2, 1, 1)
        );
        assert_eq!(
            h.summary(
                owner,
                Key {
                    revision: 2,
                    ..first.key
                },
                std::iter::empty()
            )
            .lookups,
            0
        );
        assert_eq!(
            h.summary(
                owner,
                Key {
                    binding: ContentDigest::sha256_bytes(b"new"),
                    ..first.key
                },
                std::iter::empty()
            )
            .lookups,
            0
        );
        for _ in 0..20 {
            assert!(h.observe(None, &first));
        }
        assert_eq!(h.0.len(), RETAINED);
        assert!(!notes.is_empty());
        let mut restored: TaskNotes =
            serde_json::from_slice(&serde_json::to_vec(&notes).unwrap()).unwrap();
        assert!(restored.validate(Some(owner)).is_ok());
        assert!(restored.validate(Some(second)).is_err());
        restored.guide_history.0[0].reached = 3;
        assert!(restored.validate(Some(owner)).is_err());
    }
}
