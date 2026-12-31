use super::*;
use crate::execution::task_notes::TaskNotes;
use agent_contracts::{GuideStrategy, GuideStrategyGuard};
use methods::calibration::lessons::{Catalog, Pattern, State as RuleState};

type Task = (TaskId, TaskNotes);

fn notes(row: Outcome) -> Task {
    let mut n = TaskNotes::default();
    let owner = row.owner;
    assert!(row.valid());
    n.guide_outcomes.0.push_back(row);
    (owner, n)
}

fn comparison(q: &str) -> [Task; 3] {
    let mut origin = edit(&original(), &declared()).unwrap();
    origin.key.memory_id = digest(&format!("guide-{q}"));
    origin.inputs = Some(digest(&format!("files-{q}")));
    origin.evidence = digest(&format!("pages-{q}"));
    let mut direct = predicted(std::slice::from_ref(&origin), q, false);
    direct.key = origin.key;
    direct.inputs = origin.inputs;
    direct.evidence = origin.evidence;
    let m = direct.method_use.as_deref().unwrap();
    let owner = TaskId::new();
    let mut reviewed = TaskNotes::default();
    reviewed.guide_reviews.0.push_back(Reviewed {
        owner,
        turn: TurnId::new(),
        key: origin.key,
        question: direct.question,
        case: m
            .review_binding(origin.inputs.unwrap(), origin.evidence)
            .unwrap(),
        forecast: **m.forecast.as_ref().unwrap(),
        parent_decisions: 3,
        child_decisions: 2,
        feedback: direct.feedback,
    });
    direct.feedback = Some(correction());
    [notes(origin), notes(direct), (owner, reviewed)]
}

fn suite() -> Vec<Task> {
    comparison("a").into_iter().chain(comparison("b")).collect()
}

fn book(tasks: &[Task]) -> Option<Catalog> {
    Catalog::collect(
        digest("current"),
        tasks[0].0,
        &tasks[0].1,
        tasks[1..].iter().map(|(id, n)| (*id, n)),
    )
}

fn method(task: &Task) -> &methods::Method {
    task.1.guide_outcomes.0[0].method.as_deref().unwrap()
}

fn status(tasks: &[Task]) -> methods::calibration::lessons::Status {
    book(tasks).unwrap().owner(method(&tasks[0]))
}

fn reader(tasks: &[Task]) -> Option<methods::calibration::lessons::Across> {
    let k = comparison("c")[0].1.guide_outcomes.0[0].clone();
    let current = transfer(std::slice::from_ref(&k), "new");
    study(std::slice::from_ref(&k), |s| {
        book(tasks)?.for_reader(&s, k.key, &current).map(|(_, c)| c)
    })
}

fn distill(tasks: &mut [Task], withdraw: bool) {
    let claim = GuideStrategy {
        principle: "PRIVATE_AUTHORED_REVIEW".into(),
        counterexample: "An override may have been missed by both readers.".into(),
        unless: GuideStrategyGuard::CallerOverride,
    };
    let proposal = (!withdraw).then(|| (status(tasks).proposal.unwrap(), &claim));
    let (owner, n) = &mut tasks[0];
    let sample = n.samples(*owner)[0];
    let menu = n.guide_outcomes.menu(*owner, sample.key, false).unwrap();
    let change = n
        .prepare_review_rule(sample, menu, OperationId::new(), proposal)
        .unwrap();
    assert_eq!(change.verify_rule.is_some(), !withdraw);
    change.install(n);
    assert!(
        n.prepare_review_rule(sample, menu, OperationId::new(), proposal)
            .is_none()
    );
    n.guide_outcomes.validate(Some(*owner)).unwrap();
}

#[test]
fn guide_two_publications_link_only_four_independent_ratings_and_keep_private_text_local() {
    let mut tasks = suite();
    let before = reader(&tasks).unwrap();
    assert_eq!(before.pattern, Pattern::OriginalsCorrected);
    assert_eq!(
        (
            before.originals_rounds,
            before.reviewed_rounds,
            before.child_rounds
        ),
        (4, 10, 4)
    );
    assert!(before.unless.is_none());
    let other = tasks[1..].to_vec();
    distill(&mut tasks, false);
    assert_eq!(tasks[1..], other);
    assert_eq!(status(&tasks).state, Some(RuleState::Active));
    let stored = serde_json::to_value(&tasks[0].1).unwrap();
    assert!(stored.to_string().contains("PRIVATE_AUTHORED_REVIEW"));
    for task in &tasks[1..] {
        assert!(
            !stored["guide_outcomes"][0]["method"]["review_rule"]
                .to_string()
                .contains(&task.0.0.to_string())
        );
    }
    tasks[0].1 = serde_json::from_value(stored.clone()).unwrap();
    let view = reader(&tasks).unwrap();
    assert_eq!(view.unless, Some(GuideStrategyGuard::CallerOverride));
    assert!(!serde_json::to_string(&view).unwrap().contains("PRIVATE"));
    assert_eq!(
        method(&tasks[0]).expenditure().changes,
        method(&tasks[3]).expenditure().changes + 1
    );
    tasks.rotate_left(3);
    assert_eq!(status(&tasks).state, Some(RuleState::AlreadyCovered));
    assert!(status(&tasks).proposal.is_none());
    assert_eq!(reader(&tasks), Some(view));
    tasks.rotate_left(3);
    let mut forged = stored;
    forged["guide_outcomes"][0]["method"]["review_rule"]["proof"]["case_index"] =
        serde_json::json!(1);
    let invalid: TaskNotes = serde_json::from_value(forged).unwrap();
    assert!(invalid.guide_outcomes.validate(Some(tasks[0].0)).is_err());
    distill(&mut tasks, true);
    assert_eq!(status(&tasks).state, Some(RuleState::Withdrawn));
    assert_eq!(reader(&tasks), Some(before));
    assert!(method(&tasks[0]).review_principle().is_none());
}

#[test]
fn guide_review_rule_suspends_on_revisions_reversals_and_task_local_controls() {
    let mut tasks = suite();
    distill(&mut tasks, false);
    for action in [Action::Local, Action::Pause, Action::Forget] {
        for i in [3, 4, 5] {
            let mut changed = tasks.clone();
            let (id, n) = &mut changed[i];
            let change = n.prepare_learning(n.samples(*id)[0], action).unwrap();
            change.install(n);
            assert!(reader(&changed).is_none());
            assert_eq!(status(&changed).state, Some(RuleState::EvidenceChanged));
            distill(&mut changed, true);
        }
    }
    let mut different = tasks.clone();
    different[5].1.guide_reviews.0[0].feedback = Some(Feedback {
        reason: None,
        revision: 2,
        result: ReplyResult::NeedsCorrection,
    });
    assert_eq!(status(&different).state, Some(RuleState::Contradiction));
    let conflicted = reader(&different).unwrap();
    assert!(conflicted.unless.is_none());
    assert_eq!(conflicted.pattern, Pattern::Mixed);
    different[5].1.guide_reviews.0[0].feedback = Some(Feedback {
        reason: None,
        revision: 3,
        result: ReplyResult::Worked,
    });
    assert_eq!(status(&different).state, Some(RuleState::EvidenceChanged));
    assert!(reader(&different).unwrap().unless.is_none());
    different[5].1.guide_reviews.0[0].feedback = Some(Feedback {
        reason: None,
        revision: 4,
        result: ReplyResult::Withdrawn,
    });
    assert!(reader(&different).is_none());
    tasks[3].1.guide_outcomes.0[0].feedback = Some(Feedback {
        reason: None,
        revision: 2,
        result: ReplyResult::Withdrawn,
    });
    assert!(reader(&tasks).is_none());
}

#[test]
fn guide_review_rule_refuses_ambiguous_forecasts_duplicate_owners_and_misaligned_sources() {
    for i in 0..10 {
        let mut tasks = suite();
        let r = &mut tasks[5].1.guide_reviews.0[0];
        match i {
            0 => r.forecast.expected = Expect::Independent,
            1 => r.forecast.profile = digest("different"),
            2 => r.case = digest("another"),
            3 => r.feedback = None,
            4 => r.question = digest("other"),
            5 => {
                tasks[4].1.guide_outcomes.0[0].inputs = Some(digest("changed"));
            }
            6 => {
                let mut extra = tasks[1].1.guide_outcomes.0[0].clone();
                extra.turn = TurnId::new();
                extra.owner = TaskId::new();
                tasks.push(notes(extra));
            }
            7 => {
                let (_, mut t) = tasks.pop().unwrap();
                t.guide_reviews.0[0].owner = tasks[1].0;
                tasks[1].1.guide_reviews = t.guide_reviews;
            }
            8 => tasks.extend(comparison("third")),
            _ => {
                tasks[4].1.guide_outcomes.0[0].question = digest("a");
                tasks[5].1.guide_reviews.0[0].question = digest("a");
            }
        }
        assert!(status(&tasks).proposal.is_none(), "{i}");
        assert!(reader(&tasks).is_none(), "{i}");
    }
    let mut tasks = suite();
    tasks[4].1.guide_outcomes.0[0].turn = tasks[5].1.guide_reviews.0[0].turn;
    assert!(book(&tasks).is_none());
}

#[test]
fn guide_review_rule_separates_rated_exposures_from_controls_and_reacts_to_corrections() {
    let mut tasks = suite();
    distill(&mut tasks, false);
    let offered = reader(&tasks).unwrap();
    let seen = offered.receipt.unwrap();
    let mut new = comparison("later");
    let r = &mut new[1].1.guide_outcomes.0[0];
    r.method_use
        .as_mut()
        .unwrap()
        .forecast
        .as_mut()
        .unwrap()
        .review_rule = Some(seen);
    r.feedback = None;
    new[2].1.guide_reviews.0[0].forecast.review_rule = Some(seen);
    tasks.extend(new);
    assert_eq!(status(&tasks).later.rated_tasks, 1);
    assert_eq!(status(&tasks).later.child_rounds, 2);
    assert_eq!(reader(&tasks), Some(offered));
    tasks[7].1.guide_outcomes.0[0].feedback = Some(correction());
    let counts = status(&tasks).later;
    assert_eq!(
        (counts.rated_tasks, counts.reviewed, counts.corrected),
        (2, 1, 1)
    );
    assert_eq!(status(&tasks).state, Some(RuleState::LaterCorrection));
    assert!(status(&tasks).proposal.is_none());
    assert!(
        reader(&tasks).is_none(),
        "suspended evidence still surfaced"
    );
    distill(&mut tasks, true);
    assert!(status(&tasks).proposal.is_none());
    tasks.rotate_left(3);
    assert!(status(&tasks).proposal.is_none());
    tasks.rotate_right(3);
    tasks[7].1.guide_outcomes.0[0].feedback = Some(Feedback {
        reason: None,
        revision: 2,
        result: ReplyResult::Withdrawn,
    });
    assert!(status(&tasks).proposal.is_some());
    assert!(reader(&tasks).unwrap().unless.is_none());
}

#[test]
fn guide_review_rule_keeps_reverse_and_equal_outcomes_and_obeys_window_limit() {
    let mut tasks = suite();
    for i in [1, 4] {
        tasks[i].1.guide_outcomes.0[0].feedback = Some(Feedback {
            reason: None,
            revision: 2,
            result: ReplyResult::Worked,
        });
    }
    assert_eq!(reader(&tasks).unwrap().pattern, Pattern::BothWorked);
    tasks[2].1.guide_reviews.0[0].feedback = Some(correction());
    assert_eq!(reader(&tasks).unwrap().pattern, Pattern::Mixed);
    assert!(status(&tasks).proposal.is_none());
    tasks[5].1.guide_reviews.0[0].feedback = Some(correction());
    assert_eq!(reader(&tasks).unwrap().pattern, Pattern::ReviewCorrected);
    distill(&mut tasks, false);
    let last = tasks.pop().unwrap();
    while tasks.len() <= OTHER_TASKS {
        tasks.push((TaskId::new(), TaskNotes::default()));
    }
    tasks.push(last);
    assert!(reader(&tasks).is_none());
    assert_eq!(status(&tasks).state, Some(RuleState::EvidenceChanged));
}
