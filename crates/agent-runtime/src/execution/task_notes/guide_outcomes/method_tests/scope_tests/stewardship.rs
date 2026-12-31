use super::*;
use crate::execution::task_notes::guide_outcomes::methods::{Fit, StrategyState};
use agent_contracts::{GuideMethodPurpose, GuideStrategy, GuideStrategyGuard};

fn view_for_owner(rows: &[Outcome]) -> methods::OwnerReview {
    study(rows, |s| s.owner(rows[0].owner, &[]).unwrap())
}

fn scheduled(rows: &[Outcome], delay: u8) -> Outcome {
    let mut h = History(VecDeque::from([rows[0].clone()]));
    let (owner, key) = (rows[0].owner, rows[0].key);
    let menu = h.menu(owner, key, false).unwrap();
    let cue = view_for_owner(rows).attention.unwrap();
    h.keep_method(
        owner,
        key,
        menu,
        OperationId::new(),
        cue.basis,
        Some((delay, cue.watch.unwrap())),
    )
    .unwrap();
    h.0.pop_front().unwrap()
}

#[test]
fn guide_method_single_report_per_task_is_required_before_quoting_prior_cost() {
    let mut first = record("failed");
    first.feedback = Some(correction());
    let mut simple = record("cheap");
    simple.route = Route::Direct;
    simple.after_assessment = false;
    simple.batches = 1;
    simple.decisions = 2;
    simple.tools = 2;
    simple.searches = 0;
    simple.feedback = Some(Feedback {
        reason: None,
        revision: 1,
        result: ReplyResult::Worked,
    });
    let mut repeated = simple.clone();
    repeated.turn = TurnId::new();
    let mut failed = simple.clone();
    failed.turn = TurnId::new();
    failed.owner = TaskId::new();
    failed.feedback = Some(correction());
    let costs = |rows: &[Outcome]| study(rows, |s| s.recurrence(&rows[0], &[token("lane")]));
    let measured = costs(&[first.clone(), simple.clone(), failed.clone()]);
    assert_eq!(measured.counts, [2, 1, 1]);
    assert_eq!(measured.without_method.decisions, 4);
    assert_eq!(measured.without_method.one_batch_worked, 1);
    let ambiguous = costs(&[first, simple, repeated, failed]);
    assert_eq!(ambiguous.counts, [2, 1, 1]);
    assert_eq!(ambiguous.without_method.tasks, 1);
    assert_eq!(ambiguous.without_method.problems, 1);
    assert_eq!(ambiguous.without_method.one_batch_worked, 0);
}

#[test]
fn guide_method_cost_floor_survives_control_review_and_rewrite() {
    let mut rows = paired();
    let base = view_for_owner(&rows).accounting;
    assert_eq!((base.changes, base.min_management_rounds), (1, 2));
    assert_eq!(base.later_decisions_saved, 0);
    assert_eq!(base.evaluated_tasks, 4);
    rows[0] = scheduled(&rows, 2);
    let (owner, key) = (rows[0].owner, rows[0].key);
    let mut h = History(VecDeque::from([rows[0].clone()]));
    for state in [Status::Paused, Status::Active] {
        let menu = h.menu(owner, key, false).unwrap();
        h.control_method(owner, key, menu, OperationId::new(), state)
            .unwrap();
    }
    let mut update = plan();
    update.cases[1].fields = vec!["backup".into()];
    rows[0] = edit(&h.0[0], &update).unwrap();
    let cost = view_for_owner(&rows).accounting;
    assert_eq!((cost.changes, cost.min_management_rounds), (5, 10));
    rows.push(used(&rows, "novel", false));
    assert_eq!(view_for_owner(&rows).accounting.later_decisions_saved, 1);
    rows.push(used(&rows, "first", false));
    assert_eq!(view_for_owner(&rows).accounting.later_tasks_faster, 2);
    let index = rows.len() - 1;
    rows[index].owner = rows[index - 1].owner;
    assert_eq!(view_for_owner(&rows).accounting.later_decisions_saved, 0);
}

#[test]
fn guide_method_review_delay_counts_independent_tasks_and_yields_to_counterevidence() {
    let mut rows = paired();
    rows[0] = scheduled(&rows, 2);
    let first = rows.clone();
    rows.push(used(&rows, "new", false));
    assert!(view_for_owner(&rows).attention.is_none());
    rows.push(used(&rows, "another", false));
    assert!(view_for_owner(&rows).attention.is_some());
    rows[6].owner = rows[5].owner;
    assert!(view_for_owner(&rows).attention.is_none());
    rows[5].feedback = Some(correction());
    assert!(view_for_owner(&rows).attention.is_some());
    let mut reordered = first.clone();
    reordered[1..].reverse();
    assert!(view_for_owner(&reordered).attention.is_none());
    reordered[1].feedback.as_mut().unwrap().revision += 2;
    assert!(view_for_owner(&reordered).attention.is_some());
    let mut missing = first.clone();
    missing.pop();
    assert!(view_for_owner(&missing).attention.is_some());
    let mut unknown = first;
    let mut pending = used(&unknown, "unreported", false);
    pending.feedback = None;
    unknown.push(pending);
    unknown.push(used(&unknown, "rated", false));
    assert!(view_for_owner(&unknown).attention.is_none());
}

#[test]
fn guide_method_delayed_review_requires_consistent_bounded_checkpoint() {
    let rows = paired();
    let owner = scheduled(&rows, 4);
    let snapshot = serde_json::to_value(&owner).unwrap();
    assert!(
        serde_json::from_value::<Outcome>(snapshot.clone())
            .unwrap()
            .valid()
    );
    for bad in [0, 1, 3, 5] {
        let mut value = snapshot.clone();
        value["method"]["reviewed"]["review_after"] = serde_json::json!(bad);
        assert!(!serde_json::from_value::<Outcome>(value).unwrap().valid());
    }
    let mut broken = snapshot;
    broken["method"]["watched"][1] = broken["method"]["watched"][0].clone();
    assert!(!serde_json::from_value::<Outcome>(broken).unwrap().valid());
}

fn claim() -> GuideStrategy {
    GuideStrategy {
        principle: "Check defaults against the branch using them.".into(),
        counterexample: "An outer caller may apply another override.".into(),
        unless: GuideStrategyGuard::CallerOverride,
    }
}

fn matching(fields: &str, rows: &[Outcome], q: &str, search: bool) -> Outcome {
    let mut row = used(rows, q, search);
    let mut seen = view(rows, q, &["lane", fields])
        .unwrap()
        .exposure()
        .unwrap();
    seen.fit = Some(Fit::Apply);
    row.method_use = Some(Box::new(seen));
    row.grounding.as_mut().unwrap().terms[1] = term(fields);
    assert!(row.valid());
    row
}

fn controls() -> Vec<Outcome> {
    let mut m = plan();
    for c in &mut m.cases {
        c.purpose = Some(GuideMethodPurpose::Behavior);
        c.try_related = true;
        c.check = Kind::TraceUses;
    }
    let mut rows = vec![edit(&original(), &m).unwrap()];
    for (field, q) in [("alert", "alpha"), ("timeout", "beta")] {
        for search in [true, false] {
            assert!(view_for_owner(&rows).strategy.offer.is_none());
            rows.push(matching(field, &rows, q, search));
        }
    }
    rows
}
fn change(rows: &mut [Outcome], activate: bool) {
    let mut h = History(VecDeque::from([rows[0].clone()]));
    let (owner, key) = (rows[0].owner, rows[0].key);
    let menu = h.menu(owner, key, false).unwrap();
    let principle = claim();
    let proposal = activate.then(|| (view_for_owner(rows).strategy.offer.unwrap(), &principle));
    h.change_strategy(owner, key, menu, OperationId::new(), proposal)
        .unwrap();
    rows[0] = h.0.pop_front().unwrap();
}

#[test]
fn guide_method_generalization_requires_two_purposes_to_match_and_four_distinct_tasks() {
    let rows = controls();
    assert_eq!(
        view_for_owner(&rows).strategy.state,
        Some(StrategyState::Available)
    );
    assert!(transfer(&rows, "new").exposure().unwrap().related.is_none());
    let mut duplicate = rows.clone();
    duplicate[3].owner = duplicate[1].owner;
    assert!(view_for_owner(&duplicate).strategy.offer.is_none());
    let mut mixed = rows.clone();
    mixed[4].method_use.as_mut().unwrap().fit = Some(Fit::Different);
    assert!(view_for_owner(&mixed).strategy.offer.is_none());
    let mut altered = rows.clone();
    for r in &mut altered[3..] {
        r.evidence = digest("different full pages");
    }
    assert!(view_for_owner(&altered).strategy.offer.is_none());
    let mut owner = rows[0].method.as_ref().unwrap().claim.clone();
    owner.cases[1].purpose = Some(GuideMethodPurpose::Callers);
    let mut amended = rows;
    amended[0] = edit(&amended[0], &owner).unwrap();
    for flag in [true, false] {
        amended.push(matching("timeout", &amended, "fresh", flag));
    }
    assert!(view_for_owner(&amended).strategy.offer.is_none());
}

#[test]
fn guide_method_strategy_needs_positive_results_in_each_case_and_loses_stale_support() {
    let mut rows = controls();
    change(&mut rows, true);
    let cue = |r: &[Outcome]| transfer(r, "new").exposure().unwrap().related;
    assert_eq!(cue(&rows).unwrap().stage, Stage::Candidate);
    assert!(
        transfer(&rows, "alpha")
            .exposure()
            .unwrap()
            .read_first
            .is_some()
    );
    let mut bad = serde_json::to_value(&rows[0]).unwrap();
    bad["method"]["strategy"]["claim"]["unless"] = serde_json::json!("different_conditions");
    assert!(!serde_json::from_value::<Outcome>(bad).unwrap().valid());
    for q in ["one", "two"] {
        rows.push(matching("alert", &rows, q, false));
    }
    assert_eq!(cue(&rows).unwrap().stage, Stage::Candidate);
    rows.push(matching("timeout", &rows, "three", false));
    assert_eq!(cue(&rows).unwrap().stage, Stage::Supported);
    let summary = view_for_owner(&rows);
    assert_eq!(summary.strategy.stats.worked, 3);
    assert_eq!(summary.accounting.later_decisions_saved, 3);
    let mut regraded = rows.clone();
    regraded[1].feedback.as_mut().unwrap().revision += 2;
    assert!(cue(&regraded).is_none());
    assert_eq!(
        view_for_owner(&regraded).strategy.state,
        Some(StrategyState::EvidenceChanged)
    );
    rows.last_mut().unwrap().feedback = Some(correction());
    assert!(cue(&rows).is_none());
    assert_eq!(
        view_for_owner(&rows).strategy.state,
        Some(StrategyState::Counterexample)
    );
    change(&mut rows, false);
    assert!(view_for_owner(&rows).strategy.offer.is_none());
    assert_eq!(view_for_owner(&rows).accounting.min_management_rounds, 8);
}

#[test]
fn guide_method_expanded_sources_pause_sibling_shortcuts_without_credit() {
    let mut rows = controls();
    change(&mut rows, true);
    let mut new = matching("alert", &rows, "downstream", true);
    let extra = methods::Expansion {
        inputs: new.inputs.unwrap(),
        evidence: new.evidence,
        exception: Fit::TraceCallers,
    };
    new.inputs = Some(digest("one more file"));
    new.evidence = digest("one more page");
    new.tools = 4;
    new.batches = 3;
    new.decisions = 4;
    let g = new.grounding.as_mut().unwrap();
    g.files = 3;
    g.together = false;
    g.terms[0].occurrences_in_files = 3;
    let m = new.method_use.as_mut().unwrap();
    m.fit = None;
    m.expanded = Some(Box::new(extra));
    assert!(new.valid());
    let mut bad = new.clone();
    bad.method_use.as_mut().unwrap().fit = Some(Fit::Apply);
    assert!(!bad.valid());
    bad = new.clone();
    bad.grounding.as_mut().unwrap().terms[0].occurrences_in_files = 2;
    assert!(!bad.valid());
    bad = new.clone();
    bad.batches = 2;
    assert!(!bad.valid());
    rows.push(new);
    let after = view_for_owner(&rows);
    assert_eq!(after.strategy.state, Some(StrategyState::BroaderEvidence));
    assert_eq!(after.accounting.later_decisions_saved, 0);
    assert_eq!(after.accounting.expanded_tasks, 1);
    assert_eq!(after.strategy.stats.worked, 0);
    assert_eq!(after.accounting.corrections, 0);
    let sibling = view(&rows, "sibling", &["lane", "timeout"]).unwrap();
    assert!(sibling.exposure().unwrap().related.is_none());
    assert_eq!(sibling.expanded, 1);
    rows.last_mut().unwrap().feedback = Some(Feedback {
        reason: None,
        revision: 2,
        result: ReplyResult::Withdrawn,
    });
    assert_eq!(
        view_for_owner(&rows).strategy.state,
        Some(StrategyState::Trial)
    );
}

#[test]
fn guide_method_withdrawn_strategy_never_backfills_a_new_trial() {
    let mut rows = controls();
    change(&mut rows, true);
    rows.push(matching("alert", &rows, "first-new", false));
    rows.push(matching("timeout", &rows, "second-new", false));
    let original = transfer(&rows, "future")
        .exposure()
        .unwrap()
        .related
        .unwrap();
    assert_eq!(original.stage, Stage::Supported);
    change(&mut rows, false);
    assert!(
        transfer(&rows, "future")
            .exposure()
            .unwrap()
            .related
            .is_none()
    );
    change(&mut rows, true);
    let fresh = transfer(&rows, "future")
        .exposure()
        .unwrap()
        .related
        .unwrap();
    assert_ne!(original.basis, fresh.basis);
    assert_eq!(fresh.stage, Stage::Candidate);
    assert_eq!(view_for_owner(&rows).accounting.later_decisions_saved, 0);
}
