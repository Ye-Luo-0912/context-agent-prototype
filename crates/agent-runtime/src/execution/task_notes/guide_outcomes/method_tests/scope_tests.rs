use super::*;
use crate::execution::task_notes::guide_outcomes::related::Stage;
use agent_contracts::{GuideMethodCase, GuideMethodState as Status};

mod case_control;
mod purpose;
mod reflection;
mod stewardship;

fn group(fields: &[&str], check: Kind, try_related: bool) -> GuideMethodCase {
    GuideMethodCase {
        fields: fields.iter().map(|s| s.to_string()).collect(),
        check,
        try_related,
        purpose: None,
        alternate_focus: None,
    }
}
fn plan() -> GuideMethod {
    GuideMethod {
        cases: vec![
            group(&["alert"], Kind::TraceUses, true),
            group(&["timeout"], Kind::ReadTogether, false),
        ],
        ..practice(Kind::TraceUses)
    }
}
fn term(field: &str) -> Term {
    Term {
        digest: token(field),
        occurrences_in_files: 1,
        traced: false,
    }
}
fn edit(row: &Outcome, claim: &GuideMethod) -> Option<Outcome> {
    let mut h = History(VecDeque::from([row.clone()]));
    let menu = h.menu(row.owner, row.key, false)?;
    h.edit_method(
        row.owner,
        row.key,
        menu,
        OperationId::new(),
        Action::RememberMethod,
        Some(claim),
    )?;
    h.0.pop_front()
}

fn original() -> Outcome {
    let mut src = record("origin");
    src.feedback = Some(correction());
    src.grounding
        .as_mut()
        .unwrap()
        .terms
        .extend([term("alert"), term("timeout"), term("backup")]);
    edit(&src, &plan()).unwrap()
}

fn study<T>(rows: &[Outcome], read: impl FnOnce(Study<'_>) -> T) -> T {
    let mut tasks = std::collections::HashMap::<TaskId, History>::new();
    for r in rows {
        tasks.entry(r.owner).or_default().0.push_back(r.clone());
    }
    read(
        Study::new(
            TaskId::new(),
            rows[0].key,
            &History::default(),
            tasks.iter().map(|(k, v)| (*k, v)),
        )
        .unwrap(),
    )
}
fn view(rows: &[Outcome], q: &str, names: &[&str]) -> Option<methods::Review> {
    let names = names.iter().map(|s| token(s)).collect::<Vec<_>>();
    study(rows, |s| {
        s.current(rows[0].inputs.unwrap(), &names, None, digest(q))
    })
}
fn transfer(rows: &[Outcome], q: &str) -> methods::Review {
    view(rows, q, &["lane", "alert"]).unwrap()
}
fn used(rows: &[Outcome], q: &str, search: bool) -> Outcome {
    let mut r = record(q);
    r.route = Route::Direct;
    r.after_assessment = false;
    r.feedback = Some(Feedback {
        reason: None,
        revision: 1,
        result: ReplyResult::Worked,
    });
    r.strategy = Some(Strategy::RecheckGuide);
    r.method_use = Some(Box::new(transfer(rows, q).exposure().unwrap()));
    r.searches = u16::from(search);
    r.tools = 2 + r.searches;
    r.batches = 1 + r.searches;
    r.decisions = 1 + r.batches;
    let pages = r.grounding.as_mut().unwrap();
    pages.terms[0].traced = search;
    pages.terms.push(term("alert"));
    assert!(r.valid());
    r
}
fn paired() -> Vec<Outcome> {
    let mut rows = vec![original()];
    for (q, search) in [
        ("first", true),
        ("second", true),
        ("first", false),
        ("second", false),
    ] {
        assert!(transfer(&rows, "another").value.related.offer.is_none());
        rows.push(used(&rows, q, search));
    }
    rows
}

#[test]
fn guide_method_fields_are_exact_grounded_and_stable_across_sibling_edits() {
    let src = original();
    let old = src.method.as_ref().unwrap().stamp.edit.id;
    let mut rows = vec![src.clone()];
    for fields in [
        &["lane"][..],
        &["alert"],
        &["lane", "unknown"],
        &["lane", "alert", "timeout"],
    ] {
        assert!(view(&rows, "disjoint", fields).is_none());
    }
    assert_eq!(
        view(&rows, "read", &["timeout", "lane"]).unwrap().kind,
        Kind::ReadTogether
    );
    let mut reordered = plan();
    reordered.cases.reverse();
    assert!(edit(&src, &reordered).is_none());
    let mut bad = plan();
    bad.cases[0].fields = vec!["phantom".into()];
    assert!(edit(&src, &bad).is_none());
    let mut counter = used(&rows, "failure", true);
    counter.feedback = Some(correction());
    rows.push(counter);
    assert_eq!(transfer(&rows, "next").state, State::Counterexample);
    assert_eq!(
        view(&rows, "read", &["lane", "timeout"]).unwrap().state,
        State::Proposed
    );
    let mut changed = plan();
    changed.cases[1].fields = vec!["timeout".into(), "backup".into()];
    rows[0] = edit(&src, &changed).unwrap();
    assert_eq!(transfer(&rows, "next").state, State::Counterexample);
    assert!(view(&rows, "read", &["timeout", "lane"]).is_none());
    let other = view(&rows, "read", &["lane", "backup", "timeout"])
        .unwrap()
        .exposure()
        .unwrap();
    assert_ne!(other.ids, vec![old]);
    changed.cases[1].fields.reverse();
    assert!(edit(&rows[0], &changed).is_none());
    let mut forged = rows[0].clone();
    forged.method.as_mut().unwrap().claim.cases[0].try_related = false;
    assert!(!forged.valid());
}

#[test]
fn guide_method_graded_matched_alternatives_do_not_end_exact_comparisons() {
    let mut rules = plan();
    rules.cases[0].try_related = false;
    let source = edit(&original(), &rules).unwrap();
    let mut rows = vec![source];
    for (q, search) in [
        ("first", true),
        ("second", true),
        ("first", false),
        ("second", false),
    ] {
        rows.push(used(&rows, q, search));
    }
    let other = transfer(&rows, "other");
    assert_eq!(other.outcomes.unused, 2);
    assert_eq!(other.outcomes.unused_since_use, 0);
    assert!(other.exposure().unwrap().related.is_none());
    assert!(
        transfer(&rows, "first")
            .exposure()
            .unwrap()
            .read_first
            .is_some()
    );
    // Removing one qualifying report must not exempt unrelated omissions.
    rows[3].feedback = None;
    assert_eq!(transfer(&rows, "other").outcomes.unused_since_use, 1);
    rows[4].question = digest("unrelated");
    assert_eq!(transfer(&rows, "other").state, State::Unused);
}

#[test]
fn guide_method_transfer_preserves_counterexamples_without_inheriting_old_permission() {
    let mut rows = paired();
    assert!(transfer(&rows, "origin").value.related.offer.is_none());
    let mut narrow = plan();
    narrow.cases[0].try_related = false;
    let original_id = rows[0].method.as_ref().unwrap().stamp.edit.id;
    rows[0] = edit(&rows[0], &narrow).unwrap();
    let v = transfer(&rows, "unseen");
    assert!(v.value.related.offer.is_none());
    assert_eq!(v.exposure().unwrap().ids, vec![original_id]);
    rows[0] = edit(&rows[0], &plan()).unwrap();
    let v = transfer(&rows, "unseen");
    assert!(v.value.related.offer.is_none());
    assert_eq!(v.outcomes.worked, 2);
    assert_eq!(v.value.related.stats().unwrap().pairs, 0);
    assert_eq!(v.exposure().unwrap().policy_since, Some(3));
    rows[1].feedback = Some(correction());
    assert_eq!(transfer(&rows, "new").state, State::Counterexample);
    rows[0] = edit(&rows[0], &narrow).unwrap();
    assert_eq!(transfer(&rows, "still").state, State::Counterexample);
    let mut damaged = serde_json::to_value(&rows[0]).unwrap();
    damaged["method"]["bindings"][0]["policy_since"] = serde_json::json!(99);
    assert!(!serde_json::from_value::<Outcome>(damaged).unwrap().valid());
}

#[test]
fn guide_method_idle_case_only_compares_one_unpaired_rated_repeat_in_a_different_task() {
    let mut rows = vec![original()];
    rows.push(used(&rows, "first", false));
    rows.push(used(&rows, "second", false));
    assert_eq!(transfer(&rows, "third").state, State::Unused);
    let view = transfer(&rows, "first");
    assert_eq!(view.state, State::CompareOnly);
    assert!(view.exposure().unwrap().related.is_none());
    let data = rows
        .iter()
        .map(|v| (v.owner, History(VecDeque::from([v.clone()]))))
        .collect::<Vec<_>>();
    for current in &data[..2] {
        let review = Study::new(
            current.0,
            rows[0].key,
            &current.1,
            data.iter()
                .filter(|r| r.0 != current.0)
                .map(|r| (r.0, &r.1)),
        )
        .unwrap()
        .current(
            rows[0].inputs.unwrap(),
            &[token("lane"), token("alert")],
            None,
            digest("first"),
        )
        .unwrap();
        assert_eq!(review.state, State::Unused);
        assert!(review.exposure().is_none());
    }
    let mut second = used(&rows, "first", false);
    second.feedback = None;
    rows.push(second);
    assert_eq!(transfer(&rows, "first").state, State::Unused);
    rows.pop();
    rows[1].feedback = None;
    assert_eq!(transfer(&rows, "first").state, State::Unused);
}

#[test]
fn guide_method_transfer_needs_two_independent_pairs_and_two_new_confirmations() {
    let mut rows = paired();
    let initial = transfer(&rows, "third");
    let marker = initial.exposure().unwrap().related.unwrap();
    assert_eq!(marker.stage, Stage::Candidate);
    let same = transfer(&rows, "first").exposure().unwrap();
    assert!(same.read_first.is_some() && same.related.is_none());
    let raw = serde_json::to_string(&rows).unwrap();
    let mut reversed: Vec<Outcome> = serde_json::from_str(&raw).unwrap();
    reversed.reverse();
    assert_eq!(
        transfer(&reversed, "third").value.related.offer,
        Some(*marker)
    );
    rows.push(used(&rows, "third", false));
    assert_eq!(
        transfer(&rows, "fourth").value.related.offer.unwrap().stage,
        Stage::Candidate
    );
    rows.push(used(&rows, "fourth", false));
    let advanced = transfer(&rows, "fifth");
    assert_eq!(
        advanced.value.related.offer.unwrap().stage,
        Stage::Supported
    );
    assert_eq!(advanced.value.related.stats().unwrap().worked, 2);
    assert_eq!(advanced.value.related.stats().unwrap().fewer_decisions, 2);
    assert_eq!(advanced.value.both_worked, 2);
    assert_eq!(advanced.outcomes.observed, 2);
    rows.push(used(&rows, "fifth", false));
    rows.last_mut().unwrap().feedback = Some(correction());
    let vetoed = transfer(&rows, "changed");
    assert!(vetoed.value.related.has_correction());
    assert!(vetoed.exposure().unwrap().related.is_none());
    assert_eq!(vetoed.outcomes.corrected, 0);
    assert_eq!(vetoed.value.related.stats().unwrap().corrected, 1);
    assert_eq!(
        view(&rows, "independent", &["lane", "timeout"])
            .unwrap()
            .state,
        State::Proposed
    );
}

#[test]
fn guide_method_an_unpaired_correction_blocks_transfer_without_charging_a_failed_attempt() {
    let mut rows = paired();
    let mut direct = used(&rows, "uncertain", false);
    direct.method_use.as_mut().unwrap().related = None;
    direct.feedback = Some(correction());
    rows.push(direct);
    let pending = transfer(&rows, "new").value.related;
    assert!(pending.offer.is_none());
    assert!(!pending.has_correction());
    assert_eq!(pending.stats().unwrap().corrected, 0);
    rows.pop();
    let mut failed = used(&rows, "actual attempt", false);
    failed.feedback = Some(correction());
    rows.push(failed);
    rows[1].feedback = Some(Feedback {
        reason: None,
        revision: 2,
        result: ReplyResult::Withdrawn,
    });
    let after = transfer(&rows, "next").value.related;
    assert!(after.has_correction());
    assert_eq!(after.stats().unwrap().corrected, 1);
}

#[test]
fn guide_method_transfer_rejects_mixed_evidence_and_withdrawn_support() {
    let mut rows = paired();
    let first = transfer(&rows, "third").value.related.offer.unwrap();
    for variant in 0..8 {
        let mut changed = rows.clone();
        let owner = rows[1].owner;
        let r = &mut changed[2];
        match variant {
            0 => r.evidence = digest("other range"),
            1 => r.inputs = Some(digest("new version")),
            2 => r.owner = owner,
            3 => r.feedback = None,
            4 => r.grounding = None,
            5 => r
                .grounding
                .as_mut()
                .unwrap()
                .terms
                .pop()
                .map(|_| ())
                .unwrap(),
            6 => r.method_use.as_mut().unwrap().scope = Some(digest("other case")),
            _ => {
                r.feedback = Some(Feedback {
                    reason: None,
                    revision: 2,
                    result: ReplyResult::Withdrawn,
                })
            }
        }
        assert!(
            transfer(&changed, "third").value.related.offer.is_none(),
            "variant {variant}"
        );
    }
    rows.push(used(&rows, "third", false));
    rows[1].feedback = Some(Feedback {
        reason: None,
        revision: 2,
        result: ReplyResult::Withdrawn,
    });
    assert!(transfer(&rows, "fourth").value.related.offer.is_none());
    rows[1].feedback = Some(Feedback {
        reason: None,
        revision: 3,
        result: ReplyResult::Worked,
    });
    let new = transfer(&rows, "fourth").value.related;
    assert_ne!(new.offer.unwrap().basis, first.basis);
    assert_eq!(new.stats().unwrap().worked, 0);
}

#[test]
fn guide_method_choices_do_not_reward_wrong_owner_or_partial_transfers() {
    let rows = paired();
    for i in 0..6 {
        let mut entries = rows.clone();
        let a = used(&rows, "new A", false);
        let mut b = used(&rows, "new B", false);
        match i {
            0 => b.owner = a.owner,
            1 => b.owner = entries[1].owner,
            2 => b = used(&rows, "new A", false),
            3 => b.grounding = None,
            4 => b.feedback = None,
            _ => b.evidence = digest("unrelated"),
        }
        entries.extend([a, b]);
        let view = transfer(&entries, "another");
        assert!(view.value.related.stats().unwrap().worked < 2);
        assert_eq!(view.value.related.offer.unwrap().stage, Stage::Candidate);
    }
    let mut row = used(&rows, "new", false);
    let mark = row.method_use.as_mut().unwrap().related.take().unwrap();
    let mut incorrect = row.clone();
    incorrect.method_use.as_mut().unwrap().related = Some(mark.clone());
    incorrect.question = digest("forged");
    assert!(!incorrect.valid());
    row.method_use.as_mut().unwrap().scope = None;
    row.method_use.as_mut().unwrap().related = Some(mark);
    assert!(!row.valid());
    let mut voted = rows.clone();
    voted.extend([used(&rows, "one", true), used(&rows, "two", true)]);
    let use_search = transfer(&voted, "next");
    assert!(use_search.value.related.prefer_search);
    assert!(use_search.exposure().unwrap().related.is_none());
    assert_eq!(use_search.value.related.stats().unwrap().searched_worked, 2);
}

#[test]
fn guide_method_parking_keeps_original_reports_and_cannot_restore_a_withdrawn_source() {
    let src = original();
    let (owner, key) = (src.owner, src.key);
    let mut notes = TaskNotes {
        guide_outcomes: History(VecDeque::from([src.clone()])),
        ..Default::default()
    };
    let sample = notes.samples(owner)[0];
    let menu = notes.guide_outcomes.menu(owner, key, false).unwrap();
    assert!(
        notes
            .prepare_method_control(sample, menu, OperationId::new(), Status::Active)
            .is_none()
    );
    let hold = notes
        .prepare_method_control(sample, menu, OperationId::new(), Status::Paused)
        .unwrap();
    assert!(hold.verify_inputs.is_none() && hold.verify_check.is_none());
    assert!(
        !notes
            .guide_outcomes
            .menu(owner, key, false)
            .unwrap()
            .parked()
    );
    let id = hold.method_control.unwrap().id;
    hold.install(&mut notes);
    assert!(
        notes
            .prepare_method_control(sample, menu, OperationId::new(), Status::Paused)
            .is_none()
    );
    let now = notes.guide_outcomes.menu(owner, key, false).unwrap();
    assert!(now.parked() && now.source.is_none());
    let parked = &notes.guide_outcomes.0[0];
    assert_eq!(parked.feedback, src.feedback);
    assert!(view(std::slice::from_ref(parked), "q", &["lane", "alert"]).is_none());
    let release = notes
        .prepare_method_control(sample, now, OperationId::new(), Status::Active)
        .unwrap();
    assert_eq!(release.verify_inputs, src.inputs);
    assert_eq!(release.method_control.unwrap().replaces, Some(id));
    let mut damaged = serde_json::to_value(parked).unwrap();
    damaged["method"]["control"]["revision"] = serde_json::json!(2);
    assert!(!serde_json::from_value::<Outcome>(damaged).unwrap().valid());
    notes.guide_outcomes.0[0].feedback = Some(Feedback {
        reason: None,
        revision: 2,
        result: ReplyResult::Withdrawn,
    });
    let sample = notes.samples(owner)[0];
    let now = notes.guide_outcomes.menu(owner, key, false).unwrap();
    assert!(
        notes
            .prepare_method_control(sample, now, OperationId::new(), Status::Active)
            .is_none()
    );
    assert!(
        notes
            .prepare_method(sample, Action::RetireMethod, now, OperationId::new(), None)
            .is_some()
    );
}

#[test]
fn guide_method_merge_targets_are_unique_live_and_structurally_equal() {
    let a = original();
    let b = original();
    let c = original();
    let inspect = |rows: &[Outcome]| {
        study(rows, |s| {
            s.owner(a.owner, &[token("lane"), token("alert")]).unwrap()
        })
    };
    let m = inspect(&[a.clone(), b.clone()]);
    assert!(m.merge.is_some());
    assert_eq!(m.overlaps, [1, 0]);
    assert_eq!(m.matched, Some(0));
    assert_eq!(m.cases.len(), 2);
    assert!(inspect(&[a.clone(), b.clone(), c.clone()]).merge.is_none());
    let mut diff = plan();
    diff.cases[0].try_related = false;
    let older = edit(&c, &diff).unwrap();
    let mixed = inspect(&[a.clone(), b.clone(), older.clone()]);
    assert!(mixed.merge.is_none());
    assert_eq!(mixed.overlaps, [1, 1]);
    let conflict = transfer(&[a.clone(), older], "different");
    assert_eq!(conflict.state, State::DifferentPriorities);
    assert!(conflict.exposure().is_none());
    let mut revoked = b;
    revoked.feedback = Some(Feedback {
        reason: None,
        revision: 2,
        result: ReplyResult::Withdrawn,
    });
    assert!(inspect(&[a.clone(), revoked]).merge.is_none());
}
