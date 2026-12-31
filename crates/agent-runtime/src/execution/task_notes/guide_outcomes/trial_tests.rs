use super::results::{Feedback, Strategy};

mod batch;
use super::tests::{case, digest};
use super::trials::{Review, State, Study};
use super::*;
use agent_contracts::{GuideLearningAction as Action, OperationId, ReplyResult};

fn baseline(question: &str) -> Outcome {
    Outcome {
        question: digest(question),
        after_assessment: false,
        ..case(TaskId::new(), Route::Guide, 3, 4)
    }
}

fn propose(question: &str, action: Action) -> Outcome {
    let r = baseline(question);
    let mut h = History::default();
    h.record(r.clone());
    let menu = h.trial_menu(r.owner, r.key, false);
    h.edit_trial(r.owner, r.key, menu, action, OperationId::new())
        .unwrap();
    h.0.pop_front().unwrap()
}

fn id(r: &Outcome) -> OperationId {
    r.proposal.as_ref().unwrap().edit.id
}

fn attempt(question: &str, ids: &[OperationId]) -> Outcome {
    Outcome {
        question: digest(question),
        trials: ids.to_vec(),
        strategy: Some(Strategy::TestDirect),
        ..case(TaskId::new(), Route::Direct, 1, 2)
    }
}

fn compare(question: &str, rows: &[Outcome]) -> Option<Review> {
    let mut groups: Vec<(TaskId, History)> = Vec::new();
    for row in rows {
        if let Some((_, h)) = groups.iter_mut().find(|(owner, _)| *owner == row.owner) {
            h.0.push_back(row.clone());
        } else {
            groups.push((row.owner, History(VecDeque::from([row.clone()]))));
        }
    }
    let r = baseline(question);
    Study::new(
        r.owner,
        r.key,
        &History::default(),
        groups.iter().map(|(o, h)| (*o, h)),
    )
    .for_question(r.question, r.inputs.unwrap())
}

#[test]
fn guide_trials_reject_forged_edits_exposure_and_legacy_unbound_examples() {
    let source = propose("origin", Action::TestDirectRelated);
    let mut h = History(VecDeque::from([source.clone()]));
    assert!(h.validate(Some(source.owner)).is_ok());
    let raw = serde_json::to_vec(&h).unwrap();
    assert_eq!(serde_json::from_slice::<History>(&raw).unwrap(), h);
    for i in 0..7 {
        let mut broken = source.clone();
        let p = broken.proposal.as_mut().unwrap();
        match i {
            0 => p.edit.basis_turn = TurnId::new(),
            1 => p.edit.revision = 0,
            2 => p.action = Action::Local,
            3 => p.edit.replaces = Some(p.edit.id),
            4 => p.edit.revision = 2,
            5 => broken.inputs = None,
            _ => broken.strategy = Some(Strategy::TryGuide),
        }
        assert!(!broken.valid(), "trial {i}");
    }
    let mut other = propose("second", Action::TestGuideSame);
    other.owner = source.owner;
    h.0.push_back(other);
    assert!(h.validate(Some(source.owner)).is_err());
    let token = id(&source);
    assert!(!attempt("none", &[]).valid());
    assert!(!attempt("twice", &[token, token]).valid());
    let oversized: Vec<_> = (0..9).map(|_| OperationId::new()).collect();
    assert!(!attempt("many", &oversized).valid());
    let mut unbound = attempt("wrong", &[token]);
    unbound.strategy = None;
    assert!(!unbound.valid());
    let mut old = baseline("old");
    old.inputs = None;
    let mut one = case(old.owner, Route::Direct, 1, 1);
    let key = old.key;
    let owner = old.owner;
    let mut bare = History::default();
    bare.record(old);
    bare.record(one.clone());
    assert!(bare.trial_menu(owner, key, false).actions().is_empty());
    one = case(owner, Route::Guide, 2, 3);
    bare.record(one);
    assert_eq!(
        bare.trial_menu(owner, key, false).actions(),
        [Action::TestDirectSame, Action::TestDirectRelated]
    );
}

#[test]
fn guide_trial_exposures_do_not_feed_a_second_independent_signal() {
    let a = propose("origin", Action::TestDirectRelated);
    let mut b = attempt("b", &[id(&a)]);
    b.feedback = Some(Feedback {
        reason: None,
        revision: 1,
        result: ReplyResult::Worked,
    });
    let mut c = b.clone();
    c.owner = TaskId::new();
    c.turn = TurnId::new();
    c.question = digest("c");
    let h = History::default();
    let x = History(VecDeque::from([b.clone()]));
    let y = History(VecDeque::from([c.clone()]));
    assert!(
        h.results(
            a.owner,
            a.key,
            a.inputs.unwrap(),
            None,
            [(b.owner, &x), (c.owner, &y)].into_iter()
        )
        .is_none()
    );
    assert!(x.trial_menu(b.owner, b.key, false).actions().is_empty());
    assert!(!x.has_trial(b.key));
    let classified = compare("observer", &[a, b, c]).unwrap();
    assert_eq!(classified.state, State::Supported);
    assert_eq!(classified.stats.reported_worked, 2);
}

#[test]
fn guide_trials_are_conditional_and_related_results_require_new_questions() {
    let a = propose("first", Action::TestDirectRelated);
    let token = id(&a);
    assert!(compare("first", std::slice::from_ref(&a)).is_none());
    let mut cases = vec![a, attempt("first", &[token])];
    assert_eq!(compare("next", &cases).unwrap().state, State::Proposed);
    cases.push(attempt("second", &[token]));
    cases.push(attempt("second", &[token]));
    let review = compare("next", &cases).unwrap();
    assert_eq!(review.state, State::Observed);
    assert_eq!(review.stats.saved, 1);
    cases.push(attempt("third", &[token]));
    let review = compare("next", &cases).unwrap();
    assert_eq!(review.state, State::Supported);
    assert_eq!(review.stats.saved, 2);
    assert_eq!(review.strategy(), Strategy::TestDirect);
    let mut self_vote = attempt("fourth", &[token]);
    self_vote.owner = cases[0].owner;
    cases.push(self_vote);
    assert_eq!(compare("next", &cases).unwrap().stats.saved, 2);

    let a = propose("first", Action::TestDirectSame);
    let trials = [id(&a)];
    let same = [a, attempt("first", &trials), attempt("first", &trials)];
    assert!(compare("another", &same).is_none());
    assert_eq!(compare("first", &same).unwrap().state, State::Supported);
}

#[test]
fn guide_trials_reject_cheaper_partial_evidence_and_keep_a_counterexample() {
    let source = propose("origin", Action::TestDirectRelated);
    let refs = [id(&source)];
    let mut rows = vec![source, attempt("one", &refs), attempt("two", &refs)];
    let mut partial = attempt("third", &refs);
    partial.evidence = digest("fewer lines");
    let mut declined = attempt("fourth", &refs);
    declined.route = Route::Guide;
    declined.batches = 2;
    declined.decisions = 3;
    declined.tools = 3;
    rows.extend([partial, declined]);
    let review = compare("test", &rows).unwrap();
    assert_eq!(review.stats.saved, 2);
    assert_eq!(review.stats.other_route, 1);
    assert_eq!(review.stats.other_pages, 1);
    for (batches, decisions, tools) in [(3, 4, 3), (1, 4, 2), (2, 3, 5)] {
        let mut slow = attempt("counterexample", &refs);
        slow.batches = batches;
        slow.decisions = decisions;
        if decisions > batches + 1 {
            slow.closing = Some(Closing {
                reviews: decisions - batches - 1,
                submitted: false,
            });
        }
        slow.tools = tools;
        slow.owner = rows[1].owner;
        rows.insert(1, slow);
        let review = compare("test", &rows).unwrap();
        assert_eq!(review.state, State::Counterexample);
        assert_eq!(review.strategy(), Strategy::ReviewTrial);
        assert_eq!(review.stats.saved, 1);
        rows.remove(1);
    }
    rows[1].feedback = Some(Feedback {
        reason: None,
        revision: 1,
        result: ReplyResult::NeedsCorrection,
    });
    let review = compare("test", &rows).unwrap();
    assert_eq!(review.stats.corrected, 1);
    assert_eq!(review.state, State::Counterexample);
    rows[1].feedback = Some(Feedback {
        reason: None,
        revision: 2,
        result: ReplyResult::Withdrawn,
    });
    assert_eq!(compare("test", &rows).unwrap().state, State::Supported);
    rows[0].feedback = Some(Feedback {
        reason: None,
        revision: 1,
        result: ReplyResult::NeedsCorrection,
    });
    assert_eq!(compare("test", &rows).unwrap().state, State::BasisCorrected);
}

#[test]
fn guide_trials_merge_exact_proposals_once_and_do_not_backfill_new_owners() {
    let a = propose("a", Action::TestDirectRelated);
    let b = propose("b", Action::TestDirectRelated);
    let refs = [id(&a), id(&b)];
    let older = attempt("old", &refs[..1]);
    let left = History(VecDeque::from([a.clone()]));
    let right = History(VecDeque::from([b.clone()]));
    assert_eq!(
        Study::new(a.owner, a.key, &left, [(b.owner, &right)].into_iter()).overlaps(a.owner),
        Some([1, 0])
    );
    let mut rows = vec![a, b, older, attempt("new", &refs)];
    let r = compare("next", &rows).unwrap();
    assert_eq!(r.proposals, 2);
    assert_eq!(r.ids.len(), 2);
    assert_eq!(r.stats.saved, 1);
    let mut other = propose("c", Action::TestGuideRelated);
    for i in 0..3 {
        match i {
            1 => {
                other = propose("c", Action::TestDirectRelated);
                other.evidence = digest("different coverage");
            }
            2 => other = propose("next", Action::TestDirectSame),
            _ => {}
        }
        rows.push(other.clone());
        let r = compare("next", &rows).unwrap();
        assert_eq!(r.state, State::Conflict);
        assert!(r.ids.is_empty() && r.target.is_none());
        rows.pop();
    }
    rows[0].inputs = Some(digest("other versions"));
    assert_eq!(compare("next", &rows).unwrap().proposals, 1);
    rows[1].key.revision += 1;
    assert!(compare("next", &rows).is_none());
}

#[test]
fn guide_trial_lifecycle_binds_the_current_menu_and_releases_the_anchor() {
    let source = baseline("baseline");
    let (owner, key) = (source.owner, source.key);
    let mut notes = TaskNotes::default();
    notes.guide_outcomes.record(source.clone());
    let sample = notes.samples(owner)[0];
    let menu = notes.guide_outcomes.trial_menu(owner, key, false);
    let test = OperationId::new();
    let change = notes
        .prepare_trial(sample, Action::TestDirectSame, menu, test)
        .unwrap();
    assert_eq!(change.verify_inputs, source.inputs);
    change.install(&mut notes);
    assert!(
        notes
            .prepare_trial(sample, Action::TestDirectRelated, menu, OperationId::new())
            .is_none()
    );
    let menu = notes.guide_outcomes.trial_menu(owner, key, false);
    assert!(!menu.actions().contains(&Action::TestDirectSame));
    let replacement = OperationId::new();
    let revised = notes
        .prepare_trial(sample, Action::TestGuideRelated, menu, replacement)
        .unwrap();
    let receipt = revised.trial.unwrap();
    assert_eq!(receipt.replaces, Some(test));
    assert_eq!(receipt.revision, 2);
    revised.install(&mut notes);
    for _ in 0..2 * RETAINED {
        notes
            .guide_outcomes
            .record(case(owner, Route::Direct, 1, 1));
    }
    assert_eq!(notes.guide_outcomes.0.len(), RETAINED);
    assert!(notes.guide_outcomes.has_trial(key));
    notes
        .prepare_learning(notes.samples(owner)[0], Action::Local)
        .unwrap()
        .install(&mut notes);
    assert!(!notes.shared_outcomes(key).has_trial(key));
    assert!(notes.outcomes_for(key).has_trial(key));
    notes
        .prepare_learning(notes.samples(owner)[0], Action::Pause)
        .unwrap()
        .install(&mut notes);
    assert!(!notes.outcomes_for(key).has_trial(key));
    let paused = notes.guide_outcomes.trial_menu(owner, key, true);
    assert_eq!(paused.actions(), [Action::WithdrawTrial]);
    let withdraw = notes
        .prepare_trial(
            notes.samples(owner)[0],
            Action::WithdrawTrial,
            paused,
            OperationId::new(),
        )
        .unwrap();
    assert_eq!(withdraw.trial.unwrap().replaces, Some(replacement));
    assert!(withdraw.verify_inputs.is_none());
    withdraw.install(&mut notes);
    assert!(!notes.guide_outcomes.has_trial(key));
    notes
        .prepare_learning(notes.samples(owner)[0], Action::Resume)
        .unwrap()
        .install(&mut notes);
    assert!(!notes.shared_outcomes(key).has_trial(key));
    for _ in 0..RETAINED {
        notes
            .guide_outcomes
            .record(case(owner, Route::Direct, 1, 1));
    }
    assert!(!notes.guide_outcomes.0.iter().any(|r| r.turn == source.turn));
}
