//! Current-question associations only. Neither shared words nor a matching
//! observation version say which explanation is true.
use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Group {
    task: TaskId,
    question: ContentDigest,
    // Only current versions can participate. A revised finding may have
    // started as a hypothesis, but its old wording stays in history.
    members: Vec<Member>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Member {
    id: String,
    revision: u64,
    hypothesis_revision: Option<u64>,
}

fn eligible(note: &TaskNote) -> bool {
    matches!(
        note.kind,
        TaskNoteKind::Finding | TaskNoteKind::Hypothesis | TaskNoteKind::Failure
    )
}

impl TaskNotes {
    pub(crate) fn prepare_hypotheses(&mut self, text: &str, enabled: bool) {
        self.hypotheses = if enabled && self.entries.len() >= 2 && text.len() <= 4096 {
            Group::find(self, text)
        } else {
            None
        };
    }
}

impl Group {
    fn find(notes: &TaskNotes, text: &str) -> Option<Self> {
        let query = TaskNoteQuery::new(text);
        let task = notes.entries.first()?.task_id;
        let candidates: Vec<_> = notes
            .entries
            .iter()
            .filter(|n| n.task_id == task && eligible(n))
            .collect();
        let named: Vec<_> = notes.entries.iter().filter(|n| query.names(n)).collect();
        if named.iter().any(|n| !eligible(n)) {
            return None;
        }
        // A literal case identity is decisive for association only. Never
        // let shared vocabulary bridge two different case identifiers.
        let ids = |s: &str| {
            business_ids(s)
                .filter(|id| !notes.entries.iter().any(|n| n.id.eq_ignore_ascii_case(id)))
                .map(str::to_ascii_lowercase)
                .collect::<BTreeSet<_>>()
        };
        let mut keys = ids(text);
        if keys.is_empty() && named.len() == 1 {
            keys = ids(&named[0].text);
        }
        if keys.len() > 1 {
            return None;
        }
        let terms = history_terms(&query.text);
        let key = keys.first();
        let matches = |n: &TaskNote| {
            let found = ids(&n.text);
            if let Some(key) = key {
                return found.len() == 1 && found.contains(key);
            }
            if !found.is_empty() {
                return false;
            }
            let claim = history_terms(&n.text);
            let mut common = claim.intersection(&terms);
            let (Some(first), Some(second)) = (common.next(), common.next()) else {
                return false;
            };
            first.chars().count() >= 4 || second.chars().count() >= 4 || common.next().is_some()
        };
        if named.iter().any(|n| !matches(n)) {
            return None;
        }
        let peers: Vec<_> = candidates.iter().copied().filter(|n| matches(n)).collect();
        let mut members = Vec::new();
        let mut shared = terms.clone();
        for n in peers {
            let hypothesis_revision = std::iter::once(n)
                .chain(notes.earlier_revisions(&n.id))
                .find(|old| {
                    old.kind == TaskNoteKind::Hypothesis && old.task_id == task && matches(old)
                })
                .map(|old| old.revision);
            if hypothesis_revision.is_some() && key.is_none() {
                let claim = history_terms(&n.text);
                shared.retain(|t| claim.contains(t));
            }
            members.push(Member {
                id: n.id.clone(),
                revision: n.revision,
                hypothesis_revision,
            });
        }
        if members
            .iter()
            .filter(|m| m.hypothesis_revision.is_some())
            .count()
            < 2
        {
            return None;
        }
        if key.is_none() {
            // Distinct topics in a compound question cannot create a group
            // by separately matching two different sets of words.
            if shared.len() < 2 || shared.len() == 2 && shared.iter().all(|t| t.chars().count() < 4)
            {
                return None;
            }
            members.retain(|member| {
                notes
                    .get(&member.id)
                    .is_some_and(|n| history_terms(&n.text).intersection(&shared).count() >= 2)
            });
        }
        Some(Self {
            task,
            question: ContentDigest::sha256_bytes(text.as_bytes()),
            members,
        })
    }

    pub(crate) fn includes(&self, n: &TaskNote) -> bool {
        self.task == n.task_id
            && self
                .members
                .iter()
                .any(|m| m.id == n.id && m.revision == n.revision)
    }

    pub(crate) fn prior_hypothesis(&self, n: &TaskNote) -> Option<u64> {
        self.members
            .iter()
            .find(|m| m.id == n.id && m.revision == n.revision && self.task == n.task_id)?
            .hypothesis_revision
            .filter(|r| *r < n.revision)
    }

    pub(crate) fn applies(&self, text: &str, views: &[TaskNoteView]) -> bool {
        self.question == ContentDigest::sha256_bytes(text.as_bytes())
            && self.members.iter().all(|m| {
                views.iter().any(|v| {
                    v.note.task_id == self.task
                        && v.note.id == m.id
                        && v.note.revision == m.revision
                })
            })
    }

    // The stable base ordering still breaks ties. Protect named and changed
    // rows before reserving room for a second hypothesis and observed limits.
    pub(crate) fn diversify(&self, ranked: &mut [(&TaskNoteView, TaskNotePriority)], slots: usize) {
        let locked = ranked
            .iter()
            .take_while(|(row, p)| {
                *p == TaskNotePriority::Named
                    || (*p == TaskNotePriority::Related && !row.changed_resources.is_empty())
            })
            .count();
        let mut pos = locked;
        let hypothesis = |n: &TaskNote| {
            self.includes(n)
                && (n.kind == TaskNoteKind::Hypothesis || self.prior_hypothesis(n).is_some())
        };
        for (kind, count) in [
            (TaskNoteKind::Hypothesis, 2),
            (TaskNoteKind::Failure, 1),
            (TaskNoteKind::Finding, 1),
        ] {
            let wanted = |n: &TaskNote| {
                if kind == TaskNoteKind::Hypothesis {
                    hypothesis(n)
                } else {
                    self.includes(n) && n.kind == kind
                }
            };
            let present = ranked[..pos]
                .iter()
                .filter(|(v, _)| wanted(&v.note))
                .count();
            for _ in present..count {
                if pos >= slots {
                    return;
                }
                let Some(offset) = ranked[pos..].iter().position(|(v, _)| wanted(&v.note)) else {
                    break;
                };
                ranked[pos..=pos + offset].rotate_right(1);
                pos += 1;
            }
        }
    }
}

pub(crate) fn priority(
    group: Option<&Group>,
    note: &TaskNote,
    named: &[&TaskNote],
) -> TaskNotePriority {
    let base = task_note_priority(note, named);
    if group.is_some_and(|g| g.includes(note)) {
        base.max(TaskNotePriority::Related)
    } else {
        base
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::TaskNoteBasis;

    fn make(task: TaskId, id: &str, claim: &str) -> TaskNote {
        TaskNote {
            task_id: task,
            id: id.into(),
            revision: 1,
            kind: TaskNoteKind::Hypothesis,
            text: claim.into(),
            directive_revision: 1,
            evidence: Vec::new(),
            basis: Some(TaskNoteBasis {
                scope: TaskNoteScope::Task,
                directive_id: None,
                directive_digest: None,
            }),
        }
    }

    fn sample() -> TaskNotes {
        let id = TaskId::new();
        let mut notes = TaskNotes::default();
        for (name, claim) in [
            ("left", "PK-73 Extra input buffering"),
            ("right", "PK-73 Output flushing"),
            ("stranger", "PK-736 Input buffering"),
            ("different", "BK-73 Output flushing"),
            ("mix", "PK-73 or BK-73"),
        ] {
            notes.install(make(id, name, claim))
        }
        notes
    }

    #[test]
    fn hypothesis_context_selects_complete_shared_identity_and_survives_restore_as_notes_only() {
        let mut notes = sample();
        let query = "Is left still right for PK-73?";
        notes.prepare_hypotheses(query, true);
        let group = notes.hypotheses.as_ref().unwrap();
        assert!(group.applies(query, &notes.views(1)));
        assert!(!group.applies("new question", &notes.views(1)));
        for n in &notes.entries {
            assert_eq!(group.includes(n), matches!(n.id.as_str(), "left" | "right"));
        }
        let saved = serde_json::to_vec(&notes).unwrap();
        let mut restored: TaskNotes = serde_json::from_slice(&saved).unwrap();
        assert!(restored.hypotheses.is_none());
        restored.prepare_hypotheses(query, true);
        assert_eq!(restored.hypotheses, notes.hypotheses);
        restored.prepare_hypotheses(query, false);
        assert!(restored.hypotheses.is_none());
    }

    #[test]
    fn hypothesis_context_abstains_on_mixed_topics_and_id_collisions() {
        let mut notes = sample();
        for q in [
            "PK-73 BK-73",
            "PK-736",
            "left BK-73",
            "mix",
            "Input buffering",
            "unknown",
            "PK-7",
        ] {
            assert!(Group::find(&notes, q).is_none(), "{q}");
        }
        assert!(Group::find(&notes, "Reconsider left").is_some());
        notes.entries[1].task_id = TaskId::new();
        assert!(Group::find(&notes, "PK-73").is_none());
    }

    #[test]
    fn hypothesis_context_uses_current_revision_and_does_not_revive_an_old_subject() {
        let mut notes = sample();
        let current = TaskNote {
            kind: TaskNoteKind::Finding,
            revision: 2,
            ..notes.entries[1].clone()
        };
        let old = Group::find(&notes, "PK-73").unwrap();
        notes.install(current.clone());
        assert!(!old.applies("PK-73", &notes.views(1)));
        let group = Group::find(&notes, "PK-73").unwrap();
        assert_eq!(group.prior_hypothesis(&current), Some(1));
        assert!(!group.includes(notes.earlier_revisions("right").next().unwrap()));
        notes.install(TaskNote {
            revision: 3,
            text: "RX-97 another issue".into(),
            ..current
        });
        assert!(Group::find(&notes, "PK-73").is_none());
    }

    #[test]
    fn hypothesis_context_supports_unlabelled_claims_but_not_a_single_shared_term() {
        let id = TaskId::new();
        let mut notes = TaskNotes::default();
        notes.install(make(id, "a", "Parcel sorting delay. Camera disagreeing."));
        notes.install(make(id, "b", "Parcel sorting delay. Conveyor slipping."));
        notes.install(make(id, "c", "Valve pressure drop. Seal leak."));
        notes.install(make(id, "d", "Valve pressure drop. Incorrect gauge."));
        assert!(Group::find(&notes, "Why the parcel sorting delay?").is_some());
        assert!(Group::find(&notes, "delay").is_none());
        assert!(Group::find(&notes, "parcel sorting delay and valve pressure").is_none());
        notes.install(make(id, "e", "货架扫码延迟可能源于反光"));
        notes.install(make(id, "f", "货架扫码延迟也可能是缓存未更新"));
        assert!(Group::find(&notes, "再看货架扫码延迟").is_some());
        assert!(Group::find(&notes, "延迟").is_none());
    }
}
