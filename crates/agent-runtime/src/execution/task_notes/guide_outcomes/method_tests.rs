use super::methods::{Grounding, State, Study, Term, Use, token};
use super::results::{Feedback, Strategy};
use super::tests::{case, digest};
use super::*;
use agent_contracts::{
    GuideLearningAction as Action, GuideMethod, GuideMethodCheck as Kind, OperationId, ReplyResult,
};

mod scope_tests;
mod value_tests;

fn practice(check: Kind) -> GuideMethod {
    GuideMethod {
        focus: "lane".into(),
        cases: Vec::new(),
        when_quoted: None,
        check,
        principle: "Compare the routing branch with the default.".into(),
        counterexample: "The caller can override the chosen lane.".into(),
    }
}

fn record(q: &str) -> Outcome {
    Outcome {
        question: digest(q),
        grounding: Some(Box::new(Grounding {
            shelf: None,
            split: None,
            files: 2,
            together: true,
            terms: vec![Term {
                digest: token("lane"),
                occurrences_in_files: 2,
                traced: false,
            }],
        })),
        ..case(TaskId::new(), Route::Guide, 2, 3)
    }
}

fn correction() -> Feedback {
    Feedback {
        reason: None,
        revision: 1,
        result: ReplyResult::NeedsCorrection,
    }
}

fn failed_check() -> results::Check {
    results::Check {
        recipe: digest("unit"),
        source: digest("tree"),
        passed: false,
    }
}

fn seed(goal: Kind) -> Outcome {
    let mut row = record("original question");
    if goal == Kind::RecheckSuite {
        row.check = Some(failed_check());
        row.tools += 1;
        row.batches += 1;
        row.decisions += 1;
    } else {
        row.feedback = Some(correction());
    }
    let (owner, key) = (row.owner, row.key);
    let mut history = History(VecDeque::from([row]));
    let menu = history.menu(owner, key, false).unwrap();
    history
        .edit_method(
            owner,
            key,
            menu,
            OperationId::new(),
            Action::RememberMethod,
            Some(&practice(goal)),
        )
        .unwrap();
    history.0.pop_front().unwrap()
}

fn attempt(q: &str, before: &[&Outcome]) -> Outcome {
    let mut row = record(q);
    let ids = before
        .iter()
        .map(|r| r.method.as_ref().unwrap().stamp.edit.id)
        .collect();
    let check = before[0].method.as_ref().unwrap().stamp.check;
    row.method_use = Some(Box::new(Use {
        after: None,
        scope: None,
        policy_since: None,
        related: None,
        purpose: None,
        fit: None,
        after_read: None,
        expanded: None,
        forecast: None,
        when_quoted: None,
        read_first: None,
        ids,
        focus: token("lane"),
        check,
    }));
    row.strategy = Some(Strategy::RecheckGuide);
    if check == Kind::RecheckSuite {
        row.strategy = Some(Strategy::RecheckTest);
        row.check = Some(results::Check {
            passed: true,
            ..failed_check()
        });
        row.tools += 1;
        row.batches += 1;
        row.decisions += 1;
    }
    row
}

fn evaluate(
    rows: &[Outcome],
    name: &str,
    verifier: Option<results::Check>,
) -> Option<methods::Review> {
    let mut grouped = Vec::<(TaskId, History)>::new();
    for row in rows {
        if let Some((_, history)) = grouped.iter_mut().find(|(task, _)| *task == row.owner) {
            history.0.push_back(row.clone());
        } else {
            grouped.push((row.owner, History(VecDeque::from([row.clone()]))));
        }
    }
    let current = record("current");
    Study::new(
        current.owner,
        current.key,
        &History::default(),
        grouped.iter().map(|(id, h)| (*id, h)),
    )?
    .current(
        current.inputs?,
        &[token(name)],
        verifier.map(|v| (v.recipe, v.source)),
        current.question,
    )
}

#[test]
fn guide_method_requires_a_real_negative_signal_and_matching_source_names() {
    let mut row = record("basis");
    let (owner, key) = (row.owner, row.key);
    let mut h = History(VecDeque::from([row.clone()]));
    assert!(h.menu(owner, key, false).is_none());
    row.feedback = Some(correction());
    let mut old = row.clone();
    old.grounding = None;
    assert!(
        History(VecDeque::from([old]))
            .menu(owner, key, false)
            .is_none()
    );
    row.grounding.as_mut().unwrap().terms[0].occurrences_in_files = 1;
    h.0[0] = row;
    let menu = h.menu(owner, key, false).unwrap();
    for check in [Kind::RecheckSuite, Kind::TraceUses] {
        assert!(
            h.edit_method(
                owner,
                key,
                menu,
                OperationId::new(),
                Action::RememberMethod,
                Some(&practice(check))
            )
            .is_none()
        );
    }
    let mut invalid = practice(Kind::ReadTogether);
    invalid.focus = "irrelevant".into();
    assert!(
        h.edit_method(
            owner,
            key,
            menu,
            OperationId::new(),
            Action::RememberMethod,
            Some(&invalid)
        )
        .is_none()
    );
    h.edit_method(
        owner,
        key,
        menu,
        OperationId::new(),
        Action::RememberMethod,
        Some(&practice(Kind::ReadTogether)),
    )
    .unwrap();
    let decoded: History = serde_json::from_slice(&serde_json::to_vec(&h).unwrap()).unwrap();
    assert!(decoded.validate(Some(owner)).is_ok());
    assert!(evaluate(&[h.0[0].clone()], "different", None).is_none());
    let mut damaged = h.0[0].clone();
    damaged.method.as_mut().unwrap().stamp.edit.basis_turn = TurnId::new();
    assert!(!damaged.valid());
    let mut damaged = h.0[0].clone();
    damaged.method.as_mut().unwrap().claim.principle = "a\nb".into();
    assert!(!damaged.valid());
    let mut stale = h.0[0].clone();
    stale.inputs = Some(digest("changed"));
    assert!(evaluate(&[stale], "lane", None).is_none());
}

#[test]
fn guide_method_counts_adoption_and_quality_independently_and_stops_at_a_counterexample() {
    let source = seed(Kind::ReadTogether);
    let mut rows = vec![source.clone()];
    let mut mine = attempt("mine", &[&source]);
    mine.owner = source.owner;
    rows.push(mine);
    assert_eq!(
        evaluate(&rows, "lane", None).unwrap().state,
        State::Proposed
    );
    rows.push(attempt("first", &[&source]));
    let view = evaluate(&rows, "lane", None).unwrap();
    assert_eq!(view.state, State::Observed);
    assert_eq!(view.outcomes.worked, 0);
    let good = Feedback {
        reason: None,
        revision: 1,
        result: ReplyResult::Worked,
    };
    rows[2].feedback = Some(good);
    let mut other = attempt("first", &[&source]);
    other.feedback = Some(good);
    rows.push(other);
    assert_eq!(
        evaluate(&rows, "lane", None).unwrap().state,
        State::Observed
    );
    rows[3].question = digest("other condition");
    assert_eq!(
        evaluate(&rows, "lane", None).unwrap().state,
        State::Supported
    );
    let mut conflict = attempt("reported issue", &[&source]);
    conflict.owner = rows[2].owner;
    conflict.feedback = Some(correction());
    rows.insert(2, conflict);
    let view = evaluate(&rows, "lane", None).unwrap();
    assert_eq!(view.state, State::Counterexample);
    assert!(view.exposure().is_none());
    assert_eq!(view.outcomes.corrected, 1);
    assert_eq!(view.outcomes.worked, 1);
    rows[2].feedback = Some(Feedback {
        reason: None,
        revision: 2,
        result: ReplyResult::Withdrawn,
    });
    assert_eq!(
        evaluate(&rows, "lane", None).unwrap().state,
        State::Supported
    );
}

#[test]
fn guide_method_disuse_is_distinct_from_disagreement_or_missing_evidence() {
    let origin = seed(Kind::TraceUses);
    let one = attempt("one", &[&origin]);
    let mut two = attempt("two", &[&origin]);
    let mut partial = attempt("partial", &[&origin]);
    partial.grounding = None;
    let rows = [origin.clone(), one.clone(), partial];
    let r = evaluate(&rows, "lane", None).unwrap();
    assert_eq!(r.outcomes.unused, 1);
    assert!(r.exposure().is_some());
    let disused = evaluate(&[origin.clone(), one.clone(), two.clone()], "lane", None).unwrap();
    assert_eq!(disused.state, State::Unused);
    assert!(disused.exposure().is_none());
    two.grounding.as_mut().unwrap().terms[0].traced = true;
    two.searches = 1;
    two.tools = 4;
    let counts = evaluate(&[origin.clone(), one, two], "lane", None)
        .unwrap()
        .outcomes;
    assert_eq!(
        (counts.observed, counts.unused, counts.corrected),
        (1, 1, 0)
    );
    let incompatible = seed(Kind::ReadTogether);
    let decision = evaluate(&[origin, incompatible], "lane", None).unwrap();
    assert_eq!(decision.state, State::DifferentPriorities);
    assert!(decision.exposure().is_none());
}

#[test]
fn guide_method_disuse_is_relative_to_actual_adoptions_not_task_order() {
    let base = seed(Kind::ReadTogether);
    let make_miss = |q| {
        let mut r = attempt(q, &[&base]);
        r.grounding.as_mut().unwrap().together = false;
        r
    };
    let old = make_miss("old");
    let one = attempt("first", &[&base]);
    let two = attempt("second", &[&base]);
    let use_now = evaluate(
        &[base.clone(), old.clone(), one.clone(), two.clone()],
        "lane",
        None,
    )
    .unwrap()
    .exposure()
    .unwrap();
    assert!(use_now.after.is_some());
    let mut left = make_miss("left");
    left.method_use = Some(Box::new(use_now.clone()));
    let mut right = left.clone();
    right.turn = TurnId::new();
    let mut rows = vec![right, two, old, one, left, base.clone()];
    let open = evaluate(&rows, "lane", None).unwrap();
    assert_eq!(open.outcomes.unused_since_use, 1);
    assert_eq!(open.exposure(), Some(use_now));
    rows[0].owner = TaskId::new();
    let paused = evaluate(&rows, "lane", None).unwrap();
    assert_eq!(
        (
            paused.state,
            paused.outcomes.unused,
            paused.outcomes.unused_since_use
        ),
        (State::Unused, 3, 2)
    );
    rows.reverse();
    assert_eq!(
        evaluate(&rows, "lane", None).unwrap().outcomes,
        paused.outcomes
    );
    // No fresh opportunity established after a change in visible history.
    rows.retain(|r| r.question != digest("second"));
    let updated = evaluate(&rows, "lane", None).unwrap();
    assert_eq!(
        (updated.state, updated.outcomes.unused_since_use),
        (State::Observed, 0)
    );
}

#[test]
fn guide_method_restore_rejects_unbound_search_credit_and_unrelated_strategies() {
    let base = seed(Kind::TraceUses);
    let mut row = attempt("other", &[&base]);
    row.grounding.as_mut().unwrap().terms[0].traced = true;
    row.searches = 1;
    row.tools = 4;
    assert!(row.valid());
    row.strategy = Some(Strategy::TryGuide);
    assert!(!row.valid());
    row.strategy = Some(Strategy::RecheckDirect);
    row.method_use.as_mut().unwrap().focus = token("other");
    assert!(!row.valid());
    row.method_use.as_mut().unwrap().focus = token("lane");
    row.method_use.as_mut().unwrap().check = Kind::ReadTogether;
    assert!(!row.valid());
    row.method_use = None;
    assert!(!row.valid());
}

#[test]
fn guide_method_only_matching_verification_facts_can_confirm_a_recheck() {
    let base = seed(Kind::RecheckSuite);
    let later = attempt("other", &[&base]);
    let known = failed_check();
    let mut rows = [base, later];
    for probe in [
        None,
        Some(results::Check {
            recipe: digest("different"),
            ..known
        }),
        Some(results::Check {
            source: digest("changed project"),
            ..known
        }),
    ] {
        assert!(evaluate(&rows, "lane", probe).is_none());
    }
    let r = evaluate(&rows, "lane", Some(known)).unwrap();
    assert_eq!(
        (r.state, r.outcomes.passed, r.outcomes.worked),
        (State::Observed, 1, 0)
    );
    rows[1].check = Some(results::Check {
        source: digest("unrelated"),
        ..known
    });
    assert_eq!(
        evaluate(&rows, "lane", Some(known)).unwrap().state,
        State::Proposed
    );
    rows[1].check = Some(known);
    let r = evaluate(&rows, "lane", Some(known)).unwrap();
    assert_eq!(r.state, State::Counterexample);
    assert_eq!((r.outcomes.failed, r.outcomes.corrected), (1, 0));
}

#[test]
fn guide_method_merges_only_joint_evidence_and_honors_owner_visibility() {
    let first = seed(Kind::ReadTogether);
    let second = seed(Kind::ReadTogether);
    let older = attempt("older", &[&first]);
    let fresh = attempt("after", &[&first, &second]);
    let mut rows = vec![first.clone(), second.clone(), older.clone(), fresh.clone()];
    let r = evaluate(&rows, "lane", None).unwrap();
    assert_eq!(r.contributors, 2);
    assert_eq!(r.outcomes.observed, 1);
    let mut notes = TaskNotes {
        guide_outcomes: History(VecDeque::from([fresh.clone()])),
        ..Default::default()
    };
    let hold = notes.samples(fresh.owner)[0];
    notes
        .prepare_learning(hold, Action::Local)
        .unwrap()
        .install(&mut notes);
    assert!(notes.shared_outcomes(fresh.key).is_empty());
    assert!(!notes.outcomes_for(fresh.key).is_empty());
    rows[1].feedback = Some(Feedback {
        reason: None,
        revision: 2,
        result: ReplyResult::Withdrawn,
    });
    let now = evaluate(&rows, "lane", None).unwrap();
    assert_eq!(now.contributors, 1);
    assert_eq!(now.outcomes.observed, 2);
    let mut damaged = first.clone();
    damaged.owner = TaskId::new();
    damaged.turn = TurnId::new();
    damaged.method.as_mut().unwrap().stamp.edit.basis_turn = damaged.turn;
    assert!(evaluate(&[first.clone(), damaged], "lane", None).is_none());
    let mut invalid = attempt("receipt", &[&first, &first]);
    assert!(!invalid.valid());
    invalid.method_use.as_mut().unwrap().ids.clear();
    assert!(!invalid.valid());
}

#[test]
fn guide_method_revisions_cannot_erase_evidence_by_rephrasing_or_resume_a_withdrawn_grade() {
    let old = seed(Kind::TraceUses);
    let (owner, key) = (old.owner, old.key);
    let first = old.method.as_ref().unwrap().stamp.edit;
    let mut notes = TaskNotes {
        guide_outcomes: History(VecDeque::from([old.clone()])),
        ..Default::default()
    };
    let sample = notes.samples(owner)[0];
    let menu = notes.guide_outcomes.menu(owner, key, false).unwrap();
    let mut revised = practice(Kind::TraceUses);
    revised.principle = "Same check, just reworded.".into();
    assert!(
        notes
            .prepare_method(
                sample,
                Action::RememberMethod,
                menu,
                OperationId::new(),
                Some(&revised)
            )
            .is_none()
    );
    revised.check = Kind::ReadTogether;
    let change = notes
        .prepare_method(
            sample,
            Action::RememberMethod,
            menu,
            OperationId::new(),
            Some(&revised),
        )
        .unwrap();
    let update = change.method.unwrap().edit;
    assert_eq!(update.replaces, Some(first.id));
    assert_eq!(update.revision, 2);
    assert_eq!(change.verify_inputs, old.inputs);
    change.install(&mut notes);
    assert!(
        notes
            .prepare_method(sample, Action::RetireMethod, menu, OperationId::new(), None)
            .is_none()
    );
    let (withdrawn, _) = notes
        .guide_outcomes
        .report(
            owner,
            old.turn,
            1,
            ReplyResult::Withdrawn,
            &notes.guide_learning,
        )
        .unwrap();
    let (returned, _) = withdrawn
        .report(
            owner,
            old.turn,
            2,
            ReplyResult::NeedsCorrection,
            &notes.guide_learning,
        )
        .unwrap();
    assert!(evaluate(&[returned.0[0].clone()], "lane", None).is_none());
    notes.guide_outcomes = returned;
    notes
        .prepare_learning(notes.samples(owner)[0], Action::Pause)
        .unwrap()
        .install(&mut notes);
    let held = notes.guide_outcomes.menu(owner, key, true).unwrap();
    assert!(held.source.is_none());
    let retired = notes
        .prepare_method(
            notes.samples(owner)[0],
            Action::RetireMethod,
            held,
            OperationId::new(),
            None,
        )
        .unwrap();
    assert_eq!(retired.method.unwrap().edit.replaces, Some(update.id));
    assert!(retired.verify_inputs.is_none() && retired.verify_check.is_none());
    retired.install(&mut notes);
    assert!(notes.guide_outcomes.menu(owner, key, true).is_none());
    assert!(notes.guide_learning.paused(key));
}

#[test]
fn guide_method_survives_ordinary_churn_and_forget_drops_its_private_claim() {
    let old = seed(Kind::RecheckSuite);
    let mut notes = TaskNotes {
        guide_outcomes: History(VecDeque::from([old.clone()])),
        ..Default::default()
    };
    for _ in 0..2 * RETAINED {
        notes
            .guide_outcomes
            .record(case(old.owner, Route::Direct, 1, 1));
    }
    assert_eq!(notes.guide_outcomes.0.len(), RETAINED);
    assert_eq!(notes.guide_outcomes.0[0], old);
    notes
        .prepare_learning(notes.samples(old.owner)[0], Action::Forget)
        .unwrap()
        .install(&mut notes);
    assert!(notes.guide_outcomes.is_empty());
    assert!(
        !serde_json::to_string(&notes)
            .unwrap()
            .contains(&practice(Kind::RecheckSuite).principle)
    );
}
