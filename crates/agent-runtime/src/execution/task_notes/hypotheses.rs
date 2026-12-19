//! Current-question associations only. Neither shared words nor a matching
//! observation version say which explanation is true.
use super::*;

/// The current and earlier user questions must supply the subject. A
/// matching observation can support that link, never choose a new subject.
pub(crate) fn prior_reply_to(
    enabled: bool,
    investigate: bool,
    history: &crate::TaskDirectiveHistory,
    prior: &[agent_contracts::UserDirectiveView],
    frame: &TurnFrame,
) -> Option<ContentDigest> {
    let current = &frame.user_message;
    if !enabled || current.len() > 4096 || !history.complete || history.explicitly_edited {
        return None;
    }
    let steps = if investigate {
        frame.steps.as_slice()
    } else {
        &[]
    };
    related_question(prior, current, steps)
}

fn question_subjects(current: &str, key: &str) -> BTreeSet<String> {
    // Split discourse phrases before CJK bigrams are generated. A bigram
    // spanning two such phrases is not an independent subject.
    let mut question = current.to_lowercase().replace(key, " ");
    for phrase in [
        "后来",
        "现在",
        "情况",
        "进展",
        "怎么样",
        "怎样",
        "最新",
        "如何",
        "后续",
    ] {
        question = question.replace(phrase, " ");
    }
    let mut subjects = history_terms(&question);
    subjects.retain(|w| {
        !matches!(
            w.as_str(),
            "any"
                | "news"
                | "update"
                | "updates"
                | "latest"
                | "now"
                | "still"
                | "happen"
                | "progress"
                | "status"
        )
    });
    subjects
}

/// A short follow-up may identify an earlier exchange without identifying
/// its topic. The default on-demand projection provides an address only.
/// Explicit workspace pairing can request the bounded historical body.
pub(crate) fn reply_locator(
    history: &crate::TaskDirectiveHistory,
    prior: &[agent_contracts::UserDirectiveView],
    current: &str,
) -> Option<ContentDigest> {
    if !history.complete
        || history.explicitly_edited
        || current.len() > 256
        || prior.iter().any(|row| row.content.len() > 4096)
    {
        return None;
    }
    let mut ids = business_ids(current);
    let key = ids.next()?.to_ascii_lowercase();
    if ids.next().is_some() {
        return None;
    }
    let mut rest = current.to_lowercase().replace(&key, " ");
    if rest.contains(['/', '\\']) || rest.chars().any(|c| c.is_numeric()) {
        return None;
    }
    for phrase in ["怎么", "答复", "回复", "回答"] {
        rest = rest.replace(phrase, " ");
    }
    if question_subjects(&rest, &key)
        .iter()
        .any(|term| !matches!(term.as_str(), "reply" | "answer" | "respond" | "response"))
    {
        return None;
    }
    let mut matches = prior
        .iter()
        .filter(|row| business_ids(&row.content).any(|id| id.eq_ignore_ascii_case(&key)));
    let row = matches.next()?;
    if matches.next().is_some()
        || !business_ids(&row.content).all(|id| id.eq_ignore_ascii_case(&key))
    {
        return None;
    }
    let digest = ContentDigest::sha256_bytes(row.content.as_bytes());
    history
        .prior
        .iter()
        .any(|d| {
            d.committed_reply.is_some()
                && d.input.input_id == Some(row.input_id)
                && d.input.digest.as_deref() == Some(digest.to_string().as_str())
        })
        .then_some(digest)
}

/// An exact, single identifier and the older question's topic must occur
/// together on a bounded line. Assistant tool arguments, errors and other
/// tools (notably context fetches) must not confirm their own relevance.
fn observed_subject(
    steps: &[TurnFrameStep],
    key: &str,
    earlier: &BTreeSet<String>,
    current: &str,
) -> bool {
    if steps.is_empty() {
        return false;
    }
    let subjects = question_subjects(current, key);
    let mut remaining = 16_384;
    for step in steps.iter().rev().take(32) {
        let TurnFrameStep::ToolResult { output, .. } = step else {
            continue;
        };
        if !output.ok || !matches!(output.tool_name.as_str(), "search.grep" | "fs.read") {
            continue;
        }
        let text = &output.model_content;
        let end = text.floor_char_boundary(remaining.min(text.len()));
        for line in text[..end].split_inclusive('\n') {
            remaining -= line.len();
            if line.len() > 1024 || (remaining == 0 && end < text.len() && !line.ends_with('\n')) {
                continue;
            }
            let mut ids = business_ids(line).peekable();
            if ids.peek().is_none() || !ids.all(|id| id.eq_ignore_ascii_case(key)) {
                continue;
            }
            let terms = history_terms(&line.to_lowercase());
            if !terms.is_disjoint(earlier) && (subjects.is_empty() || !terms.is_disjoint(&subjects))
            {
                return true;
            }
        }
        if remaining == 0 {
            break;
        }
    }
    false
}

#[cfg(test)]
fn prior_question(
    prior: &[agent_contracts::UserDirectiveView],
    current: &str,
) -> Option<ContentDigest> {
    related_question(prior, current, &[])
}

fn related_question(
    prior: &[agent_contracts::UserDirectiveView],
    current: &str,
    steps: &[TurnFrameStep],
) -> Option<ContentDigest> {
    // Work in the same bounded tail as the existing user text projections.
    let keys = |text: &str| {
        business_ids(text)
            // A numeric modifier such as "22-minute" is not a second
            // ticket. Keep mixed codes and letter-prefixed identifiers.
            .filter(|word| {
                !word.split_once('-').is_some_and(|(n, unit)| {
                    n.bytes().all(|c| c.is_ascii_digit())
                        && unit.bytes().all(|c| c.is_ascii_lowercase())
                })
            })
            .map(str::to_ascii_lowercase)
            .collect::<BTreeSet<_>>()
    };
    let target = keys(current);
    if target.len() > 1 {
        return None;
    }
    // A shared ticket number by itself does not mean the same question.
    let terms = |text: &str| {
        let mut terms = history_terms(&text.to_lowercase());
        for id in &target {
            for part in history_terms(id) {
                terms.remove(&part);
            }
        }
        terms
    };
    let topic = terms(current);
    let mut found = None;
    for row in prior
        .iter()
        .rev()
        .take(agent_contracts::MAX_USER_TEXT_PROJECTION_COSTS)
    {
        let text = &row.content;
        if text.len() > 4096 {
            continue;
        }
        let ids = keys(text);
        if ids != target {
            if !ids.is_disjoint(&target) {
                return None;
            }
            continue;
        }
        let earlier = terms(text);
        let common = earlier.intersection(&topic).count();
        if let Some(key) = target.first() {
            // Do not reach past a more recent question on the same case.
            return (common > 0 || observed_subject(steps, key, &earlier, current))
                .then(|| ContentDigest::sha256_bytes(text.as_bytes()));
        }
        if common >= 3 {
            if found.is_some() {
                return None;
            }
            found = Some(ContentDigest::sha256_bytes(text.as_bytes()));
        }
    }
    found
}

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

    fn prior(text: &str) -> agent_contracts::UserDirectiveView {
        agent_contracts::UserDirectiveView {
            content: text.into(),
            input_id: agent_contracts::RuntimeInputId::new(),
        }
    }

    #[test]
    fn reply_locator_requires_a_unique_committed_source_and_unqualified_followup() {
        use agent_contracts::{RuntimeInputEnvelope, TurnId};
        let text = "Project ZX-94 packing rules";
        let earlier = prior(text);
        let task = TaskId::new();
        let turn = TurnId::new();
        let applied = RuntimeInputEnvelope::user_dialogue(
            text,
            Some(earlier.input_id),
            Some(task),
            Some(turn),
            None,
            None,
        );
        let directive = crate::TaskDirective::capture(task, text, applied.clone()).unwrap();
        let mut history = crate::TaskDirectiveHistory::new_task();
        history.prior.push(directive);
        let rows = std::slice::from_ref(&earlier);
        let ask = "ZX-94：现在怎么回复？";
        assert!(reply_locator(&history, rows, ask).is_none());
        history.prior[0].record_reply(task, turn, &applied, text);
        for q in [ask, "ZX-94: any update?", "How should I respond for ZX-94?"] {
            assert_eq!(
                reply_locator(&history, rows, q),
                Some(ContentDigest::sha256_bytes(text.as_bytes())),
                "{q}"
            );
        }
        for q in [
            "怎么答复？",
            "ZX-94 和 ZX-95",
            "ZX-941",
            "ZX-94：附件在哪？",
            "ZX-94 reply on pricing",
            "ZX-94 src/a.rs",
            "ZX-94 12 件",
        ] {
            assert!(reply_locator(&history, rows, q).is_none(), "{q}");
        }
        assert!(
            reply_locator(&history, &[earlier.clone(), prior("ZX-94 alternate")], ask).is_none()
        );
        assert!(reply_locator(&history, &[prior(text)], ask).is_none());
        history.complete = false;
        assert!(reply_locator(&history, rows, ask).is_none());
        history.complete = true;
        history.explicitly_edited = true;
        assert!(reply_locator(&history, rows, ask).is_none());
    }

    #[test]
    fn prior_reply_can_be_discovered_on_a_matching_observation_line() {
        let old = "What does the team know about AX-451 loading?";
        let rows = [prior(old)];
        let ask = "AX-451：后来怎么样了？";
        let result = |query: &str, name: &str, ok: bool, text: &str| {
            let mut frame = TurnFrame::new(query);
            frame.push_tool_result(
                agent_contracts::ToolOutput {
                    call_id: "s".into(),
                    tool_name: name.into(),
                    ok,
                    summary: String::new(),
                    model_content: text.into(),
                    artifact_ref: None,
                    metadata: serde_json::json!({}),
                },
                None,
                agent_contracts::ToolExecutionFacts::default(),
            );
            related_question(&rows, query, &frame.steps)
        };
        assert_eq!(prior_question(&rows, ask), None);
        let line = "audit/log:3: AX-451 loading finished.";
        for name in ["fs.read", "search.grep"] {
            assert_eq!(
                result(ask, name, true, line),
                Some(ContentDigest::sha256_bytes(old.as_bytes()))
            );
        }
        for (q, name, ok, text) in [
            ("AX-451 and AX-450", "fs.read", true, line),
            ("AX-451: where is the attachment?", "fs.read", true, line),
            ("AX-451 的附件", "fs.read", true, line),
            ("后来怎样？", "fs.read", true, line),
            (ask, "context.manage", true, line),
            (ask, "search.grep", false, line),
            (ask, "fs.read", true, "AX-4511 loading"),
            (ask, "fs.read", true, "AX-451 unrelated\nloading"),
            (ask, "fs.read", true, "AX-451 and AX-450 loading"),
        ] {
            assert!(result(q, name, ok, text).is_none(), "{text}");
        }
        let oversized = "a".repeat(16_383) + line;
        assert!(result(ask, "fs.read", true, &oversized).is_none());
    }

    #[test]
    fn prior_reply_requires_a_shared_topic_and_exact_case() {
        let text = "PK-73 新增的复核材料能说明上游延迟吗？";
        let old = prior(text);
        let later = prior("PK-736 复核上游延迟");
        let ask = "pk-73 复核后上游延迟的解释还成立吗？";
        let rows = [old.clone(), later];
        assert_eq!(
            prior_question(&rows, ask),
            Some(ContentDigest::sha256_bytes(text.as_bytes()))
        );
        for other in [
            "PK-73 改一下导出的字体",
            "PK-73 和 PK-736 的上游延迟",
            "PK-732 复核上游延迟",
            "继续",
        ] {
            assert!(prior_question(&rows, other).is_none(), "{other}");
        }
        let rows = [old, prior("PK-73 改字体")];
        assert!(prior_question(&rows, ask).is_none());
    }

    #[test]
    fn prior_reply_keeps_numeric_modifiers_separate_from_case_ids() {
        let text = "What is our timing estimate for CR-92?";
        let earlier = [prior(text)];
        for ask in [
            "CR-92 timing after a 22-minute timeout",
            "CR-92 timing after 22 minutes",
        ] {
            assert_eq!(
                prior_question(&earlier, ask),
                Some(ContentDigest::sha256_bytes(text.as_bytes()))
            );
        }
        assert!(prior_question(&earlier, "CR-92 timing vs 22-XF").is_none());
    }

    #[test]
    fn prior_reply_abstains_on_ambiguous_unlabelled_questions() {
        let text = "Which crane delayed the southern berth handover?";
        let mut rows = vec![prior(text)];
        let ask = "Recheck the crane handover at the southern berth";
        assert_eq!(
            prior_question(&rows, ask),
            Some(ContentDigest::sha256_bytes(text.as_bytes()))
        );
        assert!(prior_question(&rows, "Check the crane.").is_none());
        rows.push(prior("Inspect the southern crane berth handover"));
        assert!(prior_question(&rows, ask).is_none());
    }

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
