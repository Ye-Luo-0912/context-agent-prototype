use super::super::methods::{Grounding, Term, signature};
use super::*;

mod work;

fn split() -> Outcome {
    let mut r = case(TaskId::new(), Route::Direct, 2, 2);
    r.grounding = Some(Box::new(Grounding {
        files: 2,
        together: false,
        terms: vec![Term {
            digest: digest("name"),
            occurrences_in_files: 2,
            traced: false,
        }],
        split: None,
        shelf: None,
    }));
    r.note_split(digest("profile"), 1);
    assert!(r.valid());
    r
}

fn propose_batch() -> Outcome {
    let r = split();
    let mut h = History(VecDeque::from([r.clone()]));
    let menu = h.trial_menu(r.owner, r.key, false);
    h.edit_trial(
        r.owner,
        r.key,
        menu,
        Action::TestBatchRelated,
        OperationId::new(),
    )
    .unwrap();
    h.0.pop_front().unwrap()
}

fn later(origin: &Outcome, q: &str) -> Outcome {
    let mut r = attempt(q, &[id(origin)]);
    r.grounding = origin.grounding.clone();
    let g = r.grounding.as_mut().unwrap();
    g.split = None;
    g.together = true;
    assert!(r.valid());
    r
}

fn scope() -> Option<(ContentDigest, ContentDigest)> {
    Some((digest("profile"), signature([digest("name")])))
}

fn study(rows: &[Outcome]) -> Review {
    let origin = &rows[0];
    let mut all = std::collections::HashMap::<TaskId, History>::new();
    for r in rows {
        all.entry(r.owner).or_default().0.push_back(r.clone());
    }
    Study::new(
        TaskId::new(),
        origin.key,
        &History::default(),
        all.iter().map(|(t, h)| (*t, h)),
    )
    .for_reader(digest("other"), origin.inputs.unwrap(), scope(), None)
    .unwrap()
}

#[test]
fn guide_batch_idea_needs_separate_whole_reads_and_the_current_profile() {
    let r = split();
    for i in 0..7 {
        let mut v = r.clone();
        v.grounding.as_mut().unwrap().split = None;
        match i {
            0 => v.tools += 1,
            1 => v.grounding.as_mut().unwrap().together = true,
            2 => v.batches = 1,
            3 => v.searches = 1,
            4 => v.route = Route::Guide,
            5 => v.strategy = Some(Strategy::TryDirect),
            _ => {}
        }
        v.note_split(digest("profile"), if i == 6 { 2 } else { 1 });
        assert!(v.grounding.unwrap().split.is_none());
    }
    let mut reviewed = r;
    reviewed.grounding.as_mut().unwrap().split = None;
    reviewed.closing = Some(Closing {
        reviews: 1,
        submitted: false,
    });
    reviewed.decisions += 1;
    reviewed.note_split(digest("profile"), 1);
    assert!(reviewed.valid() && reviewed.grounding.unwrap().split.is_some());
    let r = propose_batch();
    let source = History(VecDeque::from([r.clone()]));
    let local = History::default();
    let study = Study::new(
        TaskId::new(),
        r.key,
        &local,
        [(r.owner, &source)].into_iter(),
    );
    let names = scope().unwrap().1;
    for (q, fg) in [
        (r.question, scope()),
        (digest("x"), None),
        (digest("x"), Some((digest("changed"), names))),
        (
            digest("x"),
            Some((digest("profile"), digest("other fields"))),
        ),
    ] {
        assert!(study.for_reader(q, r.inputs.unwrap(), fg, None).is_none());
    }
    assert!(
        study
            .for_reader(digest("x"), digest("changed inputs"), scope(), None)
            .is_none()
    );
    let own = Study::new(r.owner, r.key, &source, std::iter::empty());
    assert!(
        own.for_reader(digest("new"), r.inputs.unwrap(), scope(), None)
            .is_none()
    );
    let mut forged = source.clone();
    forged.0[0].grounding.as_mut().unwrap().split = None;
    assert!(forged.validate(Some(r.owner)).is_err());
}

#[test]
fn guide_batch_prediction_is_about_cost_and_needs_distinct_questions_and_readers() {
    let r = propose_batch();
    let mut rows = vec![r.clone(), later(&r, "one"), later(&r, "one")];
    assert_eq!(study(&rows).state, State::Observed);
    rows[2].question = digest("two");
    let other = rows[2].owner;
    rows[2].owner = rows[1].owner;
    assert_eq!(study(&rows).stats.saved, 1);
    rows[2].owner = other;
    let reviewed = study(&rows);
    assert_eq!(reviewed.state, State::Supported);
    assert_eq!(reviewed.stats.reported_worked, 0);
    let mut control = later(&r, "different");
    control.evidence = digest("partial evidence");
    rows.push(control);
    assert_eq!(study(&rows).stats.other_pages, 1);
    let mut repeated = later(&r, "still split");
    repeated.grounding.as_mut().unwrap().together = false;
    repeated.batches = 2;
    repeated.decisions = 3;
    rows.push(repeated);
    assert_eq!(study(&rows).stats.no_gain, 1);
    assert_eq!(study(&rows).state, State::Counterexample);
    rows.pop();
    let mut check = later(&r, "verify");
    check.tools += 1;
    check.batches += 1;
    check.decisions += 1;
    check.check = Some(results::Check {
        recipe: digest("suite"),
        source: digest("tree"),
        passed: true,
    });
    rows.push(check);
    assert_eq!(study(&rows).stats.with_check, 1);
    assert_eq!(study(&rows).state, State::Supported);
    rows.last_mut().unwrap().check.as_mut().unwrap().passed = false;
    let bad = study(&rows);
    assert_eq!(bad.state, State::Counterexample);
    assert_eq!(bad.stats.check_failed, 1);
    assert_eq!(bad.stats.corrected, 0);
    rows.pop();
    rows[2].feedback = Some(Feedback {
        result: ReplyResult::NeedsCorrection,
        revision: 1,
        reason: None,
    });
    assert_eq!(study(&rows).stats.corrected, 1);
    assert_eq!(study(&rows).strategy(), Strategy::ReviewTrial);
}

#[test]
fn guide_batch_reopened_identical_page_can_refute_but_never_confirm_a_saving() {
    let source = propose_batch();
    let mut retry = later(&source, "reopened");
    retry.grounding = None;
    let evaluate = |row: &Outcome| study(&[source.clone(), row.clone()]);
    assert_eq!(evaluate(&retry).stats.other_pages, 1);
    retry.tools += 1;
    retry.batches += 1;
    retry.decisions += 1;
    let result = evaluate(&retry);
    assert_eq!(result.stats.no_gain, 1);
    assert_eq!(result.state, State::Counterexample);
    retry.evidence = digest("different windows");
    assert_eq!(evaluate(&retry).stats.other_pages, 1);
    assert_eq!(evaluate(&retry).stats.no_gain, 0);
}

#[test]
fn guide_batch_unrelated_field_sets_and_profiles_do_not_supply_peers() {
    let source = propose_batch();
    let mine = History(VecDeque::from([source.clone()]));
    let peers = |v: Outcome| {
        let owner = v.owner;
        let other = History(VecDeque::from([v]));
        Study::new(
            source.owner,
            source.key,
            &mine,
            [(owner, &other)].into_iter(),
        )
        .overlaps(source.owner)
    };
    assert_eq!(peers(propose_batch()), Some([1, 0]));
    let mut changed = propose_batch();
    changed.grounding.as_mut().unwrap().terms[0].digest = digest("other");
    assert!(peers(changed).is_none());
    let mut changed = propose_batch();
    changed.grounding.as_mut().unwrap().split = None;
    changed.note_split(digest("other"), 1);
    assert!(peers(changed).is_none());
}

#[test]
fn guide_batch_skip_and_withdraw_survive_restart_without_reactivating_the_idea() {
    for (r, action) in [
        (split(), Action::SkipBatch),
        (propose_batch(), Action::WithdrawTrial),
    ] {
        let mut h = History(VecDeque::from([r.clone()]));
        let menu = h.trial_menu(r.owner, r.key, false);
        let id = OperationId::new();
        h.edit_trial(r.owner, r.key, menu, action, id).unwrap();
        let h: History = serde_json::from_slice(&serde_json::to_vec(&h).unwrap()).unwrap();
        h.validate(Some(r.owner)).unwrap();
        assert!(!h.has_trial(r.key));
        let new = h.trial_menu(r.owner, r.key, false);
        assert!(new.actions().contains(&Action::TestDirectRelated));
        assert!(!new.actions().contains(&Action::TestBatchRelated));
        assert!(!new.actions().contains(&Action::SkipBatch));
        assert!(h.0[0].feedback.is_none());
        assert_eq!(
            h.0[0]
                .grounding
                .as_ref()
                .unwrap()
                .split
                .as_ref()
                .unwrap()
                .dismissed,
            Some(id)
        );
    }
}

fn supplied() -> Outcome {
    let mut row = split();
    row.searches = 1;
    row.tools = 3;
    let g = row.grounding.as_mut().unwrap();
    g.together = true;
    g.split = None;
    row.note_supplied_sources(digest("profile"), 1, digest("name"), digest("scan"));
    assert!(row.valid());
    row
}

#[test]
fn guide_named_first_requires_matching_profile_subject_and_explicit_paths() {
    let row = supplied();
    let mut history = History(VecDeque::from([row.clone()]));
    let menu = history.trial_menu(row.owner, row.key, false);
    assert!(menu.actions().contains(&Action::TestNamedFirst));
    assert!(menu.actions().contains(&Action::SkipNamedFirst));
    assert!(!menu.actions().contains(&Action::TestBatchRelated));
    assert!(!menu.actions().contains(&Action::SkipBatch));
    history
        .edit_trial(
            row.owner,
            row.key,
            menu,
            Action::TestNamedFirst,
            OperationId::new(),
        )
        .unwrap();
    let empty = History::default();
    let book = Study::new(
        TaskId::new(),
        row.key,
        &empty,
        [(row.owner, &history)].into_iter(),
    );
    let ask =
        |intent, subject| book.for_reader(digest("other"), row.inputs.unwrap(), intent, subject);
    assert!(ask(scope(), None).is_none());
    assert!(ask(scope(), Some(digest("another name"))).is_none());
    assert!(ask(None, Some(digest("name"))).is_none());
    assert!(ask(scope(), Some(digest("name"))).is_some());
    for n in 0..5 {
        let mut bad = history.clone();
        let r = &mut bad.0[0];
        match n {
            0 => r.searches = 0,
            1 => r.grounding.as_mut().unwrap().together = false,
            2 => r.grounding.as_mut().unwrap().terms[0].occurrences_in_files = 1,
            3 => r.proposal.as_mut().unwrap().action = Action::TestBatchRelated,
            _ => r.grounding.as_mut().unwrap().split = None,
        }
        assert!(bad.validate(Some(row.owner)).is_err());
    }
}

#[test]
fn guide_named_first_compares_only_exposed_complete_files_and_stops_on_a_new_check_failure() {
    let row = supplied();
    let mut history = History(VecDeque::from([row.clone()]));
    let menu = history.trial_menu(row.owner, row.key, false);
    let stamp = history
        .edit_trial(
            row.owner,
            row.key,
            menu,
            Action::TestNamedFirst,
            OperationId::new(),
        )
        .unwrap();
    let proposal = &history.0[0];
    let assess = |r: Outcome| {
        let h = History(VecDeque::from([r.clone()]));
        Study::new(row.owner, row.key, &history, [(r.owner, &h)].into_iter())
            .for_owner(row.owner)
            .unwrap()
    };
    let mut r = later(proposal, "early");
    assert_eq!(assess(r.clone()).stats.saved, 1);
    r.inputs = Some(digest("changed inputs"));
    assert_eq!(assess(r.clone()).stats.other_pages, 1);
    r.inputs = row.inputs;
    r.batches = 2;
    r.tools = 3;
    r.decisions = 3;
    r.searches = 1;
    let repeat = assess(r.clone());
    assert_eq!(repeat.stats.no_gain, 1);
    assert_eq!(repeat.strategy(), Strategy::ReviewTrial);
    r.searches = 0;
    r.check = Some(results::Check {
        recipe: digest("checks"),
        source: digest("tree"),
        passed: false,
    });
    assert_eq!(assess(r).stats.check_failed, 1);
    let menu = history.trial_menu(row.owner, row.key, false);
    let retired = history
        .edit_trial(
            row.owner,
            row.key,
            menu,
            Action::WithdrawTrial,
            OperationId::new(),
        )
        .unwrap();
    assert_eq!(retired.replaces, Some(stamp.id));
    let recovered: History =
        serde_json::from_slice(&serde_json::to_vec(&history).unwrap()).unwrap();
    assert!(
        !recovered
            .trial_menu(row.owner, row.key, false)
            .actions()
            .contains(&Action::TestNamedFirst)
    );
    assert!(!recovered.has_trial(row.key));
}
