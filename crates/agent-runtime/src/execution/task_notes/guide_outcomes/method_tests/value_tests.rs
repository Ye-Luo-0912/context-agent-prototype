//! Keep the saved method separate from a later preference to read first.
use super::*;
use agent_contracts::{GuideMethodDisposition, GuideMethodSkipReason};

fn good() -> Feedback {
    Feedback {
        reason: None,
        revision: 1,
        result: ReplyResult::Worked,
    }
}

fn run(source: &Outcome, search: bool) -> Outcome {
    let mut row = attempt("current", &[source]);
    row.route = Route::Direct;
    row.after_assessment = false;
    row.searches = u16::from(search);
    row.tools = 2 + row.searches;
    row.batches = 1 + row.searches;
    row.decisions = row.batches + 1;
    row.feedback = Some(good());
    row.grounding.as_mut().unwrap().terms[0].traced = search;
    assert!(row.valid());
    row
}

fn controls() -> Vec<Outcome> {
    let base = seed(Kind::TraceUses);
    let with = run(&base, true);
    let without = run(&base, false);
    vec![base, with, without]
}
fn inspect(rows: &[Outcome]) -> methods::Review {
    evaluate(rows, "lane", None).unwrap()
}

#[test]
fn guide_method_invitation_requires_matching_live_inputs_check_and_named_evidence() {
    let mut original = record("failed");
    original.check = Some(failed_check());
    original.tools += 1;
    original.batches += 1;
    original.decisions += 1;
    let (owner, key, inputs) = (original.owner, original.key, original.inputs.unwrap());
    let mut h = History(VecDeque::from([original]));
    let names = [token("lane")];
    let verifier = Some((failed_check().recipe, failed_check().source));
    {
        let study = Study::new(owner, key, &h, std::iter::empty()).unwrap();
        assert_eq!(
            study
                .invitation(owner, &h, key, inputs, &names, verifier)
                .map(|d| d.counts),
            Some([0, 0, 0])
        );
        assert!(
            study
                .invitation(owner, &h, key, inputs, &names, None)
                .is_none()
        );
        assert!(
            study
                .invitation(owner, &h, key, inputs, &[token("other")], verifier)
                .is_none()
        );
        assert!(
            study
                .invitation(owner, &h, key, digest("other"), &names, verifier)
                .is_none()
        );
        assert!(
            study
                .invitation(TaskId::new(), &h, key, inputs, &names, verifier)
                .is_none()
        );
        assert!(
            study
                .invitation(
                    owner,
                    &h,
                    key,
                    inputs,
                    &names,
                    Some((failed_check().recipe, digest("changed")))
                )
                .is_none()
        );
    }
    let menu = h.menu(owner, key, false).unwrap();
    h.skip_method(
        owner,
        key,
        menu,
        OperationId::new(),
        GuideMethodSkipReason::Uncertain,
    )
    .unwrap();
    let study = Study::new(owner, key, &h, std::iter::empty()).unwrap();
    assert!(
        study
            .invitation(owner, &h, key, inputs, &names, verifier)
            .is_none()
    );
}

#[test]
fn guide_method_comparison_needs_two_good_independent_deliveries_on_the_exact_question() {
    let rows = controls();
    let v = inspect(&rows);
    assert_eq!(v.value.both_worked, 1);
    assert_eq!(v.value.fewer_decisions_without_search, 1);
    assert!(v.exposure().unwrap().read_first.is_some());
    assert!(inspect(&rows[..2]).value.read_first.is_none());
    let mut reversed = rows.clone();
    reversed.reverse();
    assert_eq!(inspect(&reversed).value, v.value);
    for scenario in 0..13 {
        let mut changed = rows.clone();
        let owner = changed[1].owner;
        let row = &mut changed[2];
        match scenario {
            0 => row.feedback = None,
            1 => {
                row.feedback = Some(Feedback {
                    reason: None,
                    revision: 2,
                    result: ReplyResult::Withdrawn,
                })
            }
            2 => row.evidence = digest("other range"),
            3 => row.inputs = Some(digest("new source")),
            4 => row.owner = owner,
            5 => row.question = digest("similar, not identical"),
            6 => row.strategy = Some(Strategy::RecheckDirect),
            7 => row.after_assessment = true,
            8 => row.tools += 1,
            9 => row.grounding = None,
            10 => row.grounding.as_mut().unwrap().terms[0].occurrences_in_files = 1,
            11 => {
                row.closing = Some(Closing {
                    reviews: 1,
                    submitted: false,
                });
                row.decisions += 1;
            }
            _ => row
                .method_use
                .as_mut()
                .unwrap()
                .ids
                .push(OperationId::new()),
        }
        assert!(row.valid(), "scenario {scenario}");
        assert!(
            inspect(&changed).value.read_first.is_none(),
            "scenario {scenario}"
        );
    }
    let mut other = rows.clone();
    for r in &mut other[1..] {
        r.question = digest("not current");
    }
    let v = inspect(&other);
    assert_eq!(v.value.both_worked, 1);
    assert!(v.exposure().unwrap().read_first.is_none());
    let mut duplicate = rows.clone();
    duplicate.push(run(&rows[0], false));
    assert!(inspect(&duplicate).value.read_first.is_none());
}

#[test]
fn guide_method_alternative_feedback_reverses_tactics_without_poisoning_the_original() {
    let mut rows = controls();
    let usage = inspect(&rows).exposure().unwrap();
    let mut followed = run(&rows[0], false);
    followed.method_use = Some(Box::new(usage));
    followed.feedback = None;
    rows.push(followed);
    let v = inspect(&rows);
    assert_eq!(
        (
            v.outcomes.unused,
            v.value.later_unrated,
            v.value.later_decisions_avoided
        ),
        (1, 1, 0)
    );
    rows[3].feedback = Some(good());
    let v = inspect(&rows);
    assert_eq!(
        (v.value.later_worked, v.value.later_decisions_avoided),
        (1, 1)
    );
    let mut repeated = rows[3].clone();
    repeated.turn = TurnId::new();
    rows.push(repeated);
    assert!(inspect(&rows).value.later_worked <= 1);
    rows[4].owner = TaskId::new();
    assert_eq!(inspect(&rows).value.later_worked, 2);
    assert_eq!(inspect(&rows).outcomes.unused, 1);
    rows[4].feedback = Some(correction());
    let v = inspect(&rows);
    assert_eq!(v.value.later_corrected, 1);
    assert!(v.value.current_read_corrected);
    assert_eq!(v.outcomes.corrected, 0);
    assert!(v.exposure().unwrap().read_first.is_none());
    rows[4].feedback = None;
    rows[1].feedback = Some(Feedback {
        reason: None,
        revision: 2,
        result: ReplyResult::Withdrawn,
    });
    assert!(inspect(&rows).value.read_first.is_none());
    rows[1].feedback = Some(Feedback {
        reason: None,
        revision: 3,
        ..good()
    });
    let new = inspect(&rows).value;
    assert!(new.read_first.is_some());
    assert_eq!(new.later_worked, 0);
    assert_eq!(new.later_unrated, 0);
    rows[2].feedback = Some(correction());
    assert_eq!(inspect(&rows).value.only_search_worked, 1);
    rows[2].feedback = Some(good());
    rows[1].feedback = Some(correction());
    let v = inspect(&rows);
    assert_eq!(v.value.only_reads_worked, 1);
    assert_eq!(v.state, State::Counterexample);
    assert!(v.exposure().is_none());
}

#[test]
fn guide_method_rejects_forged_preference_bindings_and_excludes_check_receipts() {
    let mut rows = controls();
    let usage = inspect(&rows).exposure().unwrap();
    let mut delegated = run(&rows[0], false);
    delegated.method_use = Some(Box::new(usage.clone()));
    for i in 0..5 {
        let mut row = delegated.clone();
        match i {
            0 => row.method_use.as_mut().unwrap().check = Kind::ReadTogether,
            1 => row
                .method_use
                .as_mut()
                .unwrap()
                .ids
                .push(OperationId::new()),
            2 => row.question = digest("changed"),
            3 => row.strategy = Some(Strategy::RecheckBoth),
            _ => row.method_use.as_mut().unwrap().when_quoted = Some(token("lane")),
        }
        assert!(!row.valid());
    }
    rows[1].check = Some(failed_check());
    rows[1].tools += 1;
    rows[1].batches += 1;
    rows[1].decisions += 1;
    assert!(rows[1].valid());
    assert!(inspect(&rows).value.read_first.is_none());
}

#[test]
fn guide_method_disposition_is_local_bound_reversible_and_cannot_be_submitted_as_a_delivery() {
    let mut seed = record("operator warning");
    seed.feedback = Some(correction());
    let (owner, key) = (seed.owner, seed.key);
    let mut notes = TaskNotes {
        guide_outcomes: History(VecDeque::from([seed])),
        ..Default::default()
    };
    let sample = notes.samples(owner)[0];
    let menu = notes.guide_outcomes.menu(owner, key, false).unwrap();
    let id = OperationId::new();
    let reason = GuideMethodSkipReason::OneOff;
    let change = notes.prepare_skip(sample, menu, id, reason).unwrap();
    assert_eq!(
        change.method_decision.unwrap().disposition,
        GuideMethodDisposition::Skipped(reason)
    );
    assert!(change.method.is_none());
    assert_eq!(change.verify_inputs, notes.guide_outcomes.0[0].inputs);
    assert!(notes.guide_outcomes.0[0].method_decision.is_none());
    change.install(&mut notes);
    assert!(
        notes
            .prepare_skip(sample, menu, OperationId::new(), reason)
            .is_none()
    );
    let menu = notes.guide_outcomes.menu(owner, key, false).unwrap();
    assert!(!menu.can_skip());
    assert!(
        notes
            .prepare_skip(sample, menu, OperationId::new(), reason)
            .is_none()
    );
    let row = notes.guide_outcomes.0[0].clone();
    let mut other = History::default();
    other.record(row.clone());
    assert!(other.is_empty());
    let mut bad = row.clone();
    bad.method_decision.as_mut().unwrap().basis_turn = TurnId::new();
    assert!(!bad.valid());
    let mut bad = row.clone();
    bad.feedback = Some(good());
    assert!(!bad.valid());
    let mut bad = row.clone();
    bad.turn = TurnId::new();
    bad.method_decision.as_mut().unwrap().basis_turn = bad.turn;
    assert!(
        History(VecDeque::from([row.clone(), bad]))
            .validate(Some(owner))
            .is_err()
    );
    let change = notes
        .prepare_method(
            sample,
            Action::RememberMethod,
            menu,
            OperationId::new(),
            Some(&practice(Kind::TraceUses)),
        )
        .unwrap();
    change.install(&mut notes);
    assert!(notes.guide_outcomes.0[0].method_decision.is_none());
    assert!(
        !notes
            .guide_outcomes
            .menu(owner, key, false)
            .unwrap()
            .can_skip()
    );
}

#[test]
fn guide_method_condition_and_recurrence_require_both_names_on_same_version() {
    let mut original = record("incident");
    original.feedback = Some(correction());
    let (owner, key) = (original.owner, original.key);
    let mut h = History(VecDeque::from([original.clone()]));
    let mut claim = practice(Kind::TraceUses);
    claim.when_quoted = Some("alert".into());
    let menu = h.menu(owner, key, false).unwrap();
    assert!(
        h.edit_method(
            owner,
            key,
            menu,
            OperationId::new(),
            Action::RememberMethod,
            Some(&claim)
        )
        .is_none()
    );
    let term = Term {
        digest: token("alert"),
        occurrences_in_files: 1,
        traced: false,
    };
    h.0[0].grounding.as_mut().unwrap().terms.push(term);
    let menu = h.menu(owner, key, false).unwrap();
    h.edit_method(
        owner,
        key,
        menu,
        OperationId::new(),
        Action::RememberMethod,
        Some(&claim),
    )
    .unwrap();
    let mut damaged = h.0[0].clone();
    damaged.method.as_mut().unwrap().stamp.when_quoted = None;
    assert!(!damaged.valid());
    let mut peer = h.0[0].clone();
    peer.method = None;
    peer.turn = TurnId::new();
    peer.owner = TaskId::new();
    peer.feedback = Some(good());
    let mut second = peer.clone();
    second.turn = TurnId::new();
    second.feedback = Some(correction());
    let others = History(VecDeque::from([peer.clone(), second]));
    let empty = History::default();
    let study = Study::new(
        TaskId::new(),
        key,
        &empty,
        [(owner, &h), (peer.owner, &others)].into_iter(),
    )
    .unwrap();
    let input = original.inputs.unwrap();
    let both = [token("lane"), token("alert")];
    assert!(
        study
            .current(input, &both[..1], None, digest("q"))
            .is_none()
    );
    assert!(study.current(input, &both, None, digest("q")).is_some());
    assert_eq!(study.recurrence(&h.0[0], &both).counts, [1, 0, 1]);
    assert_eq!(study.recurrence(&original, &both).counts, [0, 0, 0]);
    original.evidence = digest("other scope");
    assert_eq!(study.recurrence(&original, &both[..1]).counts, [0, 0, 0]);
}
