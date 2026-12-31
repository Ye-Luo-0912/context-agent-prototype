use super::*;
mod review_rules;
use crate::execution::task_notes::guide_outcomes::methods::calibration::{
    Experience, Forecast, Reviewed, Reviews,
};
use agent_contracts::{GuideExpectation as Expect, GuideInvestigation as Seen};

fn predicted(rows: &[Outcome], q: &str, search: bool) -> Outcome {
    let mut r = decision(rows, q, search, Some(Fit::Apply));
    r.method_use.as_mut().unwrap().forecast = Some(Box::new(Forecast {
        profile: digest("current"),
        expected: Expect::Originals,
        review_rule: None,
    }));
    assert!(r.valid());
    r
}

fn review(rows: &[Outcome], profile: &str, children: &[(TaskId, Reviews)]) -> Experience {
    let current = transfer(rows, "another");
    study(rows, |s| {
        s.experience(
            &current,
            rows[0].key,
            digest(profile),
            None,
            children.iter().map(|(t, r)| (*t, r)),
        )
        .unwrap()
    })
}

#[test]
fn guide_cost_feedback_requires_two_independent_questions_and_expires_on_withdrawal() {
    use agent_contracts::GuideFeedbackReason::*;
    let mut rows = vec![edit(&original(), &declared()).unwrap()];
    let mut a = predicted(&rows, "further", true);
    a.feedback.as_mut().unwrap().reason = Some(UnproductiveSearch);
    let mut b = a.clone();
    b.turn = TurnId::new();
    b.question = digest("elsewhere");
    rows.extend([a, b]);
    let count = |rows: &[Outcome]| review(rows, "current", &[]).reported_reasons.unwrap();
    assert_eq!(count(&rows).unproductive_search, 1);
    assert!(!count(&rows).reconsider_search);
    rows.last_mut().unwrap().owner = TaskId::new();
    rows.last_mut().unwrap().question = digest("further");
    assert_eq!(count(&rows).unproductive_search, 2);
    assert!(!count(&rows).reconsider_search);
    rows.last_mut().unwrap().question = digest("fresh");
    assert!(count(&rows).reconsider_search);
    assert!(
        review(&rows, "changed-profile", &[])
            .reported_reasons
            .is_none()
    );
    let f = rows.last_mut().unwrap().feedback.as_mut().unwrap();
    f.result = ReplyResult::Withdrawn;
    f.revision = 2;
    f.reason = None;
    assert!(!count(&rows).reconsider_search);
    let mut old = reviewed(&rows);
    old.feedback = Some(Feedback {
        revision: 1,
        result: ReplyResult::Worked,
        reason: Some(RedundantReview),
    });
    let mut next = old.clone();
    next.turn = TurnId::new();
    next.owner = TaskId::new();
    next.question = digest("another-issue");
    let children = [old, next].map(|x| (x.owner, Reviews(VecDeque::from([x]))));
    assert!(
        review(&rows, "current", &children)
            .reported_reasons
            .unwrap()
            .reconsider_review
    );
    let mut invalid = children[0].1.clone();
    invalid.0[0].feedback.as_mut().unwrap().reason = Some(UnproductiveSearch);
    assert!(
        invalid
            .validate(Some(children[0].0), &History::default())
            .is_err()
    );
}

#[test]
fn guide_forecasts_need_new_questions_distinct_readers_and_explicit_later_reports() {
    let mut rows = declared_pairs();
    let a = predicted(&rows, "third", false);
    rows.push(a.clone());
    let mut same = predicted(&rows, "fourth", false);
    same.owner = a.owner;
    rows.push(same);
    assert_eq!(review(&rows, "current", &[]).originals_worked, 1);
    assert!(!review(&rows, "current", &[]).can_shorten);
    rows.pop();
    rows.push(predicted(&rows, "third", false));
    assert!(!review(&rows, "current", &[]).can_shorten);
    rows.pop();
    rows.push(predicted(&rows, "fourth", false));
    assert!(review(&rows, "current", &[]).can_shorten);
    assert_eq!(review(&rows, "other", &[]), Experience::default());
    let mut late = predicted(&rows, "fifth", false);
    late.feedback = None;
    rows.push(late);
    assert_eq!(review(&rows, "current", &[]).unrated, 1);
    assert!(!review(&rows, "current", &[]).can_shorten);
    let row = rows.last_mut().unwrap();
    row.owner = a.owner;
    row.feedback = Some(correction());
    let mixed = review(&rows, "current", &[]);
    assert_eq!((mixed.originals_worked, mixed.originals_corrected), (1, 1));
    assert!(mixed.needs_caution() && !mixed.can_shorten);
    rows.last_mut().unwrap().feedback = Some(Feedback {
        reason: None,
        revision: 2,
        result: ReplyResult::Withdrawn,
    });
    assert!(review(&rows, "current", &[]).can_shorten);
}

#[test]
fn guide_forecasts_separate_an_extra_search_from_an_originals_only_delivery() {
    let mut rows = declared_pairs();
    let extra = predicted(&rows, "more", true);
    assert_eq!(extra.effort().unwrap().observed, Seen::Search);
    rows.push(extra);
    let mut less = predicted(&rows, "less", false);
    less.method_use
        .as_mut()
        .unwrap()
        .forecast
        .as_mut()
        .unwrap()
        .expected = Expect::Check;
    rows.push(less);
    let e = review(&rows, "current", &[]);
    assert_eq!(
        (
            e.originals_worked,
            e.checked_worked,
            e.expected_less,
            e.expected_more
        ),
        (1, 1, 1, 1)
    );
    assert!(!e.can_shorten);
    let mut candidate = rows.last().unwrap().clone();
    candidate.method_use.as_mut().unwrap().fit = Some(Fit::Different);
    assert!(!candidate.valid());
    candidate.method_use.as_mut().unwrap().fit = Some(Fit::Apply);
    candidate.tools += 1;
    assert!(!candidate.valid());
    candidate.tools -= 1;
    candidate
        .method_use
        .as_mut()
        .unwrap()
        .forecast
        .as_mut()
        .unwrap()
        .profile = ContentDigest::from_bytes([0; 32]);
    assert!(!candidate.valid());
    let mut old = serde_json::to_value(&candidate).unwrap();
    old["method_use"]["forecast"]["expected"] = serde_json::json!("worked");
    assert!(serde_json::from_value::<Outcome>(old.clone()).is_err());
    old["method_use"]
        .as_object_mut()
        .unwrap()
        .remove("forecast");
    assert!(serde_json::from_value::<Outcome>(old).unwrap().valid());
}

#[test]
fn guide_forecasts_do_not_transfer_after_a_recipe_or_case_change() {
    let mut rows = declared_pairs();
    let mut r = predicted(&rows, "confirm", false);
    r.check = Some(results::Check {
        passed: true,
        ..failed_check()
    });
    r.tools += 1;
    r.batches += 1;
    r.decisions += 1;
    assert!(r.valid());
    assert_eq!(r.effort().unwrap().observed, Seen::Verification);
    rows.push(r);
    let current = transfer(&rows, "another");
    let measure = |rows: &[Outcome], recipe, project| {
        study(rows, |s| {
            s.experience(
                &current,
                rows[0].key,
                digest("current"),
                Some((digest(recipe), digest(project))),
                std::iter::empty(),
            )
            .unwrap()
        })
    };
    assert_eq!(measure(&rows, "unit", "tree").checked_worked, 1);
    assert_eq!(review(&rows, "current", &[]), Experience::default());
    assert_eq!(measure(&rows, "unit", "new"), Experience::default());
    assert_eq!(measure(&rows, "other", "tree"), Experience::default());
    rows.last_mut().unwrap().method_use.as_mut().unwrap().ids = vec![OperationId::new()];
    assert_eq!(measure(&rows, "unit", "tree"), Experience::default());
}

#[test]
fn guide_read_forecast_overestimates_need_independent_successes_and_no_hidden_failure() {
    let mut rows = declared_pairs();
    for q in ["third", "fourth"] {
        let mut row = predicted(&rows, q, false);
        row.method_use
            .as_mut()
            .unwrap()
            .forecast
            .as_mut()
            .unwrap()
            .expected = Expect::Check;
        rows.push(row);
    }
    let e = review(&rows, "current", &[]);
    assert!(e.reconsider_check && !e.can_shorten);
    let review_used = reviewed(&rows);
    let mut child = Reviews::default();
    child.record(review_used.clone());
    assert!(!review(&rows, "current", &[(review_used.owner, child.clone())]).reconsider_check);
    child.0[0].feedback = Some(correction());
    let e = review(&rows, "current", &[(review_used.owner, child.clone())]);
    assert_eq!(e.child_rounds_min_max, Some([2, 2]));
    assert!(!e.reconsider_check);
    child.0[0].feedback = Some(Feedback {
        reason: None,
        revision: 2,
        result: ReplyResult::Withdrawn,
    });
    assert_eq!(
        review(&rows, "current", &[(review_used.owner, child)]).child_rounds_min_max,
        None
    );
}

fn reviewed(rows: &[Outcome]) -> Reviewed {
    let r = predicted(rows, "reviewed", false);
    let m = r.method_use.as_deref().unwrap();
    Reviewed {
        owner: r.owner,
        turn: r.turn,
        key: r.key,
        question: r.question,
        case: m.review_binding(r.inputs.unwrap(), r.evidence).unwrap(),
        forecast: **m.forecast.as_ref().unwrap(),
        parent_decisions: 3,
        child_decisions: 2,
        feedback: None,
    }
}

#[test]
fn guide_reviewed_replies_do_not_train_direct_routes_or_escape_their_owner() {
    let rows = declared_pairs();
    let one = reviewed(&rows);
    let mut notes = crate::execution::task_notes::TaskNotes::default();
    notes.guide_reviews.record(one.clone());
    let row = notes.guide_reviews.0.front_mut().unwrap();
    row.feedback = Some(correction());
    let e = review(
        &rows,
        "current",
        &[(one.owner, notes.guide_reviews.clone())],
    );
    assert_eq!((e.originals_corrected, e.independent_corrected), (0, 1));
    assert!(e.needs_caution());
    assert_eq!(e.child_rounds_min_max, Some([2, 2]));
    let view = notes.guide_reviews.0[0].view(&notes.guide_learning);
    assert_eq!(view.effort.unwrap().observed, Seen::Independent);
    assert!(
        notes
            .guide_outcomes
            .views(one.owner, &notes.guide_learning)
            .is_empty()
    );
    let mut different = notes.guide_reviews.clone();
    different.0[0].case = digest("other method");
    assert_eq!(
        review(&rows, "current", &[(one.owner, different)]),
        Experience::default()
    );
    for action in [Action::Local, Action::Pause, Action::Forget] {
        let sample = notes.samples(one.owner)[0];
        assert_eq!(
            (sample.replies(), sample.independent, sample.direct),
            (1, 1, 0)
        );
        notes
            .prepare_learning(sample, action)
            .unwrap()
            .install(&mut notes);
        assert!(notes.shared_reviews(one.key).is_none());
    }
    assert!(notes.guide_reviews.is_empty());
    assert_eq!(notes.samples(one.owner)[0].replies(), 0);
}

#[test]
fn guide_review_history_bounds_and_protects_corrections_across_restore() {
    let rows = declared_pairs();
    let mut r = reviewed(&rows);
    let mut history = Reviews::default();
    for i in 0..3 {
        r.turn = TurnId::new();
        history.record(r.clone());
        if i < 2 {
            history.0[i].feedback = Some(correction());
        }
    }
    assert_eq!(history.0.len(), 2);
    assert!(!history.0.iter().any(|v| v.turn == r.turn));
    let restored: Reviews = serde_json::from_slice(&serde_json::to_vec(&history).unwrap()).unwrap();
    let empty = History::default();
    assert!(restored.validate(Some(r.owner), &empty).is_ok());
    assert!(restored.validate(Some(TaskId::new()), &empty).is_err());
    history.0[0].child_decisions = 1;
    assert!(history.validate(Some(r.owner), &empty).is_err());
    history.0[0].child_decisions = 2;
    history.0[0].turn = rows[0].turn;
    assert!(
        history
            .validate(Some(r.owner), &History(VecDeque::from([rows[0].clone()])))
            .is_err()
    );
    history.0.push_back(r.clone());
    assert!(history.validate(Some(r.owner), &empty).is_err());
}
