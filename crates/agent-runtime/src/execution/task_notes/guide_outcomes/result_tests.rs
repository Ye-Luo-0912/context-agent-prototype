use super::results::{Check, Feedback, Results, Strategy, inputs};
use super::tests::{case, digest};
use super::*;
use crate::execution::task_notes::guide_learning::Holds;
use agent_contracts::{GuideLearningAction, ReplyResult::*};

fn sample(q: &str, route: Route) -> Outcome {
    Outcome {
        question: digest(q),
        ..case(TaskId::new(), route, 3, 4)
    }
}

fn histories(rows: &[Outcome]) -> Vec<(TaskId, History)> {
    let mut groups = Vec::<(TaskId, History)>::new();
    for r in rows {
        if let Some((_, group)) = groups.iter_mut().find(|(id, _)| *id == r.owner) {
            group.0.push_back(r.clone());
        } else {
            groups.push((r.owner, History(VecDeque::from([r.clone()]))));
        }
    }
    groups
}

fn decide(rows: &[Outcome], check: Option<Check>) -> Option<Results> {
    History::default().results(
        TaskId::new(),
        sample("other", Route::Guide).key,
        digest("same files"),
        check.map(|c| (c.recipe, c.source)),
        histories(rows).iter().map(|(t, h)| (*t, h)),
    )
}

#[test]
fn guide_operator_explanations_require_the_exact_result_and_actual_path() {
    use agent_contracts::{GuideFeedbackReason::*, GuideInvestigation as Seen};
    let r = sample("baseline", Route::Guide);
    let h = History(VecDeque::from([r.clone()]));
    let holds = Holds::default();
    for (grade, why) in [
        (Worked, UnproductiveSearch),
        (Worked, RedundantReview),
        (Worked, PrematureAnswer),
        (NeedsCorrection, RedundantReview),
    ] {
        assert!(
            h.report_with_reason(r.owner, r.turn, 0, grade, Some(why), &holds)
                .is_err()
        );
    }
    let (n, rev) = h
        .report_with_reason(
            r.owner,
            r.turn,
            0,
            NeedsCorrection,
            Some(MissedCondition),
            &holds,
        )
        .unwrap();
    assert_eq!(n.views(r.owner, &holds)[0].reason, Some(MissedCondition));
    assert!(
        n.report_with_reason(
            r.owner,
            r.turn,
            0,
            NeedsCorrection,
            Some(PrematureAnswer),
            &holds
        )
        .is_err()
    );
    assert!(
        n.report_with_reason(
            r.owner,
            r.turn,
            rev,
            Withdrawn,
            Some(MissedCondition),
            &holds
        )
        .is_err()
    );
    let (empty, _) = n.report(r.owner, r.turn, rev, Withdrawn, &holds).unwrap();
    assert_eq!(empty.views(r.owner, &holds)[0].reason, None);
    assert!(
        serde_json::to_value(empty).unwrap()[0]["feedback"]
            .get("reason")
            .is_none()
    );
    let mut forged = n;
    forged.0[0].feedback.as_mut().unwrap().reason = Some(RedundantReview);
    assert!(forged.validate(Some(r.owner)).is_err());
    assert!(
        Feedback::revised(
            None,
            0,
            Worked,
            Some(RedundantReview),
            Some(Seen::Independent),
            false
        )
        .is_some()
    );
    assert!(
        Feedback::revised(
            None,
            0,
            Worked,
            Some(UnproductiveSearch),
            Some(Seen::Verification),
            false
        )
        .is_none()
    );
}

#[test]
fn corrections_bind_a_retained_turn_and_revision_across_suspend_and_withdrawal() {
    let mut notes = TaskNotes::default();
    let r = sample("first", Route::Guide);
    let (id, turn) = (r.owner, r.turn);
    notes.guide_outcomes.record(r.clone());
    let h = &notes.guide_outcomes;
    let holds = &notes.guide_learning;
    assert!(h.report(id, turn, 0, Withdrawn, holds).is_err());
    assert!(h.report(id, TurnId::new(), 0, Worked, holds).is_err());
    assert!(h.report(TaskId::new(), turn, 0, Worked, holds).is_err());
    let (reported, rev) = h.report(id, turn, 0, NeedsCorrection, holds).unwrap();
    assert_eq!(rev, 1);
    assert_eq!(h.views(id, holds)[0].result, None);
    assert!(
        reported
            .report(id, turn, 1, NeedsCorrection, holds)
            .is_err()
    );
    assert!(reported.report(id, turn, 0, Worked, holds).is_err());
    let before = notes.samples(id)[0];
    notes.guide_outcomes = reported;
    assert!(
        notes
            .prepare_learning(before, GuideLearningAction::Forget)
            .is_none()
    );
    let sample = notes.samples(id)[0];
    assert_eq!(sample.results, [0, 1, 0, 0]);
    notes
        .prepare_learning(sample, GuideLearningAction::Pause)
        .unwrap()
        .install(&mut notes);
    assert!(notes.outcomes_for(r.key).is_empty());
    assert_eq!(notes.samples(id)[0].results, [0; 4]);
    let h = &notes.guide_outcomes;
    let holds = &notes.guide_learning;
    assert!(h.views(id, holds)[0].learning_paused);
    assert!(h.report(id, turn, 1, Worked, holds).is_err());
    let (next, rev) = h.report(id, turn, 1, Withdrawn, holds).unwrap();
    assert_eq!(rev, 2);
    assert!(!next.has_results(r.key));
    assert!(next.report(id, turn, 0, Worked, holds).is_err());
    notes.guide_outcomes = next;
    notes
        .prepare_learning(notes.samples(id)[0], GuideLearningAction::Resume)
        .unwrap()
        .install(&mut notes);
    let (revised, rev) = notes
        .guide_outcomes
        .report(id, turn, 2, Worked, &notes.guide_learning)
        .unwrap();
    assert_eq!(rev, 3);
    assert_eq!(revised.local_results(id, r.key), [1, 0, 0, 0]);
    notes.guide_outcomes = revised;
    notes
        .prepare_learning(notes.samples(id)[0], GuideLearningAction::Forget)
        .unwrap()
        .install(&mut notes);
    assert!(
        notes
            .guide_outcomes
            .views(id, &notes.guide_learning)
            .is_empty()
    );
    assert!(
        notes
            .guide_outcomes
            .report(id, turn, 3, Withdrawn, &notes.guide_learning)
            .is_err()
    );
}

#[test]
fn inputs_are_ordered_version_sets_and_unbound_legacy_rows_are_not_ratable() {
    let a = inputs([("a", "1"), ("b", "2")].into_iter()).unwrap();
    assert_eq!(
        inputs([("b", "2"), ("a", "1"), ("a", "1")].into_iter()),
        Some(a)
    );
    assert_ne!(inputs([("a", "1"), ("b", "3")].into_iter()), Some(a));
    assert_eq!(inputs([("a", "1"), ("a", "2")].into_iter()), None);
    assert_eq!(inputs([("a", "")].into_iter()), None);
    assert_eq!(inputs(std::iter::empty()), None);
    let mut row = sample("legacy", Route::Guide);
    row.inputs = None;
    let raw = serde_json::to_value(&row).unwrap();
    for field in ["inputs", "check", "strategy", "followup", "feedback"] {
        assert!(raw.get(field).is_none());
    }
    let mut h = History::default();
    h.record(serde_json::from_value(raw).unwrap());
    assert_eq!(h.0.len(), 1);
    let (id, turn) = (row.owner, row.turn);
    let holds = Holds::default();
    assert!(h.views(id, &holds).is_empty());
    assert!(h.report(id, turn, 0, Worked, &holds).is_err());
    row.feedback = Some(Feedback {
        reason: None,
        revision: 1,
        result: Worked,
    });
    assert!(!row.valid());
    row.inputs = Some(a);
    for (revision, result) in [(0, Worked), (1, Withdrawn)] {
        row.feedback = Some(Feedback {
            revision,
            result,
            reason: None,
        });
        assert!(!row.valid());
    }
    row.feedback = Some(Feedback {
        reason: None,
        revision: u64::MAX,
        result: NeedsCorrection,
    });
    let h = History(VecDeque::from([row]));
    assert!(h.report(id, turn, u64::MAX, Withdrawn, &holds).is_err());
}

#[test]
fn unreported_churn_cannot_evict_a_correction_or_overflow_the_ring() {
    let owner = TaskId::new();
    let mut h = History::default();
    let holds = Holds::default();
    for _ in 0..RETAINED {
        let r = case(owner, Route::Guide, 2, 3);
        let turn = r.turn;
        h.record(r);
        h = h.report(owner, turn, 0, NeedsCorrection, &holds).unwrap().0;
    }
    let first = h.0[0].turn;
    let last = h.0[RETAINED - 1].turn;
    let copy = h.clone();
    h.record(case(owner, Route::Direct, 1, 2));
    assert_eq!(h, copy);
    h = h.report(owner, first, 1, Withdrawn, &holds).unwrap().0;
    for _ in 0..2 * RETAINED {
        h.record(case(owner, Route::Direct, 1, 2));
    }
    assert_eq!(h.0.len(), RETAINED);
    assert!(!h.0.iter().any(|v| v.turn == first));
    assert!(h.0.iter().any(|v| v.turn == last && v.needs_correction()));
    assert_eq!(
        h.0.iter().filter(|v| v.needs_correction()).count(),
        RETAINED - 1
    );
}

fn worked(q: &str, route: Route) -> Outcome {
    Outcome {
        feedback: Some(Feedback {
            reason: None,
            revision: 1,
            result: Worked,
        }),
        ..sample(q, route)
    }
}

#[test]
fn failure_and_operator_feedback_survive_routine_traffic_but_leave_room_for_new_evidence() {
    let mut h = History::default();
    let reported = worked("rated", Route::Guide);
    let id = reported.owner;
    let mut checked = case(id, Route::Direct, 2, 3);
    checked.check = Some(Check {
        recipe: digest("registered"),
        source: digest("version"),
        passed: false,
    });
    h.record(reported.clone());
    h.record(checked.clone());
    for _ in 0..2 * RETAINED {
        h.record(case(id, Route::Direct, 1, 2));
    }
    assert!(h.0.contains(&reported) && h.0.contains(&checked));
    for _ in 0..RETAINED {
        h.record(Outcome {
            turn: TurnId::new(),
            ..checked.clone()
        });
    }
    let latest = case(id, Route::Guide, 2, 3);
    h.record(latest.clone());
    assert_eq!(h.0.back(), Some(&latest));
    assert_eq!(h.0.len(), RETAINED);
}

#[test]
fn positive_advice_needs_distinct_tasks_and_questions_without_self_reinforcement() {
    let a = worked("one", Route::Guide);
    let b = worked("two", Route::Guide);
    let mut two = [a.clone(), b.clone()];
    let got = decide(&two, None).unwrap();
    assert_eq!(got.guide, [2, 0]);
    assert_eq!(got.strategy, Some(Strategy::TryGuide));
    for kind in 0..8 {
        two[1] = b.clone();
        let second = &mut two[1];
        match kind {
            0 => second.owner = a.owner,
            1 => second.question = a.question,
            2 => second.turn = a.turn,
            3 => second.strategy = Some(Strategy::TryGuide),
            4 => second.inputs = Some(digest("changed sources")),
            5 => second.key.binding = digest("changed ranges"),
            6 => second.key.revision += 1,
            _ => second.feedback = None,
        }
        assert!(decide(&two, None).is_none(), "case {kind}");
    }
    let mut c = worked("alternative", Route::Direct);
    assert!(decide(&[a.clone(), b.clone(), c.clone()], None).is_none());
    c.strategy = Some(Strategy::RecheckGuide);
    let mut unhappy = worked("later", Route::Guide);
    unhappy.owner = a.owner;
    unhappy.feedback.as_mut().unwrap().result = NeedsCorrection;
    let mut votes = [unhappy, a, b, c];
    let revised = decide(&votes, None).unwrap();
    assert_eq!(revised.guide, [1, 1]);
    assert_eq!(revised.direct, [1, 0]);
    assert_eq!(revised.strategy, Some(Strategy::RecheckGuide));
    assert_eq!(revised.after, [1, 0]);
    votes[3].feedback.as_mut().unwrap().result = NeedsCorrection;
    let mixed = decide(&votes, None).unwrap();
    assert_eq!(mixed.strategy, Some(Strategy::RecheckBoth));
    assert_eq!(mixed.after, [0, 1]);
    votes[0].feedback = Some(Feedback {
        reason: None,
        revision: 2,
        result: Withdrawn,
    });
    assert_eq!(
        decide(&votes, None).unwrap().strategy,
        Some(Strategy::RecheckDirect)
    );
    assert_eq!(
        decide(&votes[1..3], None).unwrap().strategy,
        Some(Strategy::TryGuide)
    );
}

#[test]
fn observed_checks_are_not_ratings_and_require_the_current_recipe_and_scope() {
    let fail = Check {
        recipe: digest("test"),
        source: digest("tree"),
        passed: false,
    };
    let mut rows = [sample("1", Route::Guide), sample("2", Route::Direct)];
    rows[0].check = Some(fail);
    rows[1].check = Some(Check {
        passed: true,
        ..fail
    });
    rows[1].strategy = Some(Strategy::RecheckTest);
    let first = decide(&rows[..1], Some(fail)).unwrap();
    assert_eq!(first.strategy, Some(Strategy::RecheckTest));
    let got = decide(&rows, Some(fail)).unwrap();
    assert_eq!(got.strategy, Some(Strategy::CompareChecks));
    assert_eq!(got.checks, [1, 1]);
    assert_eq!(got.retests, [1, 0]);
    assert_eq!(got.direct, [0; 2]);
    assert_eq!(got.guide, [0; 2]);
    assert_eq!(got.after, [0; 2]);
    assert!(decide(&rows[1..], Some(fail)).is_none());
    rows[1].check = Some(fail);
    let after = decide(&rows, Some(fail)).unwrap();
    assert_eq!(after.strategy, Some(Strategy::InspectFailure));
    assert_eq!(after.retests, [0, 1]);
    rows[0].feedback = Some(Feedback {
        reason: None,
        revision: 1,
        result: NeedsCorrection,
    });
    assert_eq!(
        decide(&rows, Some(fail)).unwrap().strategy,
        Some(Strategy::RecheckGuide)
    );
    for probe in [
        None,
        Some(Check {
            source: digest("edited"),
            ..fail
        }),
        Some(Check {
            recipe: digest("other"),
            ..fail
        }),
    ] {
        assert!(decide(&rows, probe).is_none());
    }
    let h = History(VecDeque::from([rows[0].clone()]));
    assert_eq!(h.local_results(rows[0].owner, rows[0].key), [0, 1, 0, 1]);
    rows[0].inputs = None;
    assert!(!rows[0].valid());
    rows[1].batches = 1;
    assert!(!rows[1].valid());
}

#[test]
fn later_corrections_veto_a_supported_range_and_a_recorded_prompt_cannot_train_it() {
    let extra = ReadExtension {
        index: 0,
        before: 0,
        after: 1,
        prompted: false,
    };
    let a = Outcome {
        followup: Some(extra),
        ..sample("a", Route::Guide)
    };
    let b = Outcome {
        followup: Some(extra),
        ..sample("b", Route::Guide)
    };
    let c = Outcome {
        extension: Some(ReadExtension {
            prompted: true,
            ..extra
        }),
        suggestion: Some(Suggestion {
            offered: extra,
            choice: ReadChoice::Suggested,
        }),
        ..sample("c", Route::Guide)
    };
    let owner = TaskId::new();
    let key = a.key;
    let ask = |rows: &[Outcome]| {
        History::extension(owner, key, histories(rows).iter().map(|(t, h)| (*t, h)))
    };
    let mut rows = vec![a, b, c];
    assert_eq!(ask(&rows), Some((extra, 2, 2, 2)));
    assert!(ask(&rows[1..]).is_none());
    rows[2].feedback = Some(Feedback {
        reason: None,
        revision: 1,
        result: NeedsCorrection,
    });
    assert!(ask(&rows).is_none());
    let mut new = sample("later", Route::Guide);
    new.owner = rows[2].owner;
    rows.push(new);
    assert!(ask(&rows).is_none());
    rows[2].feedback = Some(Feedback {
        reason: None,
        revision: 2,
        result: Withdrawn,
    });
    assert_eq!(ask(&rows), Some((extra, 2, 3, 2)));
    let mut shown = rows[1].clone();
    shown.followup.as_mut().unwrap().prompted = true;
    shown.suggestion = Some(Suggestion {
        offered: extra,
        choice: ReadChoice::Other,
    });
    assert!(shown.valid());
    assert!(ask(&[rows[0].clone(), shown]).is_none());
    for kind in 0..7 {
        let mut r = rows[0].clone();
        match kind {
            0 => r.extension = Some(extra),
            1 => r.route = Route::Direct,
            2 => r.batches = 2,
            3 => r.searches = 2,
            4 => r.followup.as_mut().unwrap().prompted = true,
            5 => r.inputs = None,
            _ => {
                r.check = Some(Check {
                    recipe: digest("t"),
                    source: digest("v"),
                    passed: true,
                })
            }
        }
        assert!(!r.valid());
    }
}
