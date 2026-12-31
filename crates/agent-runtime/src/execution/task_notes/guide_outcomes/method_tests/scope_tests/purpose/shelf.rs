use super::*;
use crate::execution::task_notes::TaskNotes;
use agent_contracts::{GuideFeedbackReason, GuideMethodState};

mod reserve;

fn shelve(rows: &mut [Outcome], state: GuideMethodState) {
    let first = &mut rows[0];
    let mut n = TaskNotes::default();
    n.guide_outcomes.0.push_back(first.clone());
    let sample = n.samples(first.owner)[0];
    let menu = n
        .guide_outcomes
        .menu(first.owner, first.key, false)
        .unwrap();
    let edit = n
        .prepare_method_control(sample, menu, OperationId::new(), state)
        .unwrap();
    assert_eq!(
        edit.verify_inputs.is_some(),
        state != GuideMethodState::Paused
    );
    edit.install(&mut n);
    n.guide_outcomes.validate(Some(first.owner)).unwrap();
    *first = n.guide_outcomes.0[0].clone();
}

fn observation(rows: &[Outcome], profile: &str) -> Option<methods::ShelfObservation> {
    study(rows, |s| {
        s.shelf_visit(
            rows[0].inputs.unwrap(),
            &[token("lane"), token("alert")],
            digest(profile),
        )
    })
}

fn attention(rows: &[Outcome], profile: &str) -> Option<methods::Attention> {
    let first = &rows[0];
    study(rows, |s| {
        s.include_review_corrections(first.key, digest(profile), std::iter::empty())
            .unwrap()
            .owner(first.owner, &[])
            .unwrap()
            .attention
    })
}

fn ordinary(origin: &Outcome, q: &str) -> Outcome {
    let mut r = record(q);
    r.route = Route::Direct;
    r.key = origin.key;
    r.tools = 2;
    r.batches = 1;
    r.decisions = 2;
    r.after_assessment = false;
    r.grounding.as_mut().unwrap().terms.push(term("alert"));
    r.feedback = Some(Feedback {
        revision: 1,
        result: ReplyResult::Worked,
        reason: None,
    });
    assert!(r.valid());
    r
}

#[test]
fn guide_shelved_method_counts_only_new_rated_readers_on_the_exact_case() {
    let mut rows = vec![edit(&original(), &declared()).unwrap()];
    let before = ordinary(&rows[0], "before");
    rows.push(before);
    assert!(observation(&rows, "one").is_none());
    shelve(&mut rows, GuideMethodState::Shelved);
    assert!(view(&rows, "invisible", &["lane", "alert"]).is_none());
    let mark = observation(&rows, "one").unwrap();
    for k in 0..4 {
        let mut invalid = ordinary(&rows[0], "different");
        match k {
            0 => invalid.inputs = Some(digest("different files")),
            1 => invalid.evidence = digest("different lines"),
            2 => invalid.key.revision += 1,
            _ => invalid
                .grounding
                .as_mut()
                .unwrap()
                .terms
                .push(term("timeout")),
        }
        mark.attach(&mut invalid);
        assert!(invalid.grounding.unwrap().shelf.is_none());
    }
    let mut a = ordinary(&rows[0], "new");
    mark.attach(&mut a);
    let mut b = a.clone();
    b.turn = TurnId::new();
    b.question = digest("more");
    rows.extend([a, b]);
    assert!(attention(&rows, "one").is_none());
    rows[3].owner = TaskId::new();
    rows[3].question = rows[2].question;
    assert!(attention(&rows, "one").is_none());
    rows[3].question = digest("more");
    let alert = attention(&rows, "one").unwrap();
    assert_eq!(alert.counts["tasks"], 2);
    assert_eq!(alert.counts["questions"], 2);
    assert!(attention(&rows, "other").is_none());
    rows[3].feedback = None;
    assert!(attention(&rows, "one").is_none());
    rows[2].feedback = Some(Feedback {
        reason: Some(GuideFeedbackReason::MissedCondition),
        ..correction()
    });
    let problem = attention(&rows, "one").unwrap();
    assert_eq!(problem.counts["corrected"], 1);
    assert_eq!(problem.counts["missed_condition"], 1);
    assert_ne!(problem.basis, alert.basis);
    let mut h = History(VecDeque::from([rows[0].clone()]));
    let (id, key) = (rows[0].owner, rows[0].key);
    let menu = h.menu(id, key, false).unwrap();
    assert!(
        h.keep_method(
            id,
            key,
            menu,
            OperationId::new(),
            problem.basis,
            Some((2, vec![token("no")]))
        )
        .is_none()
    );
    h.keep_method(id, key, menu, OperationId::new(), problem.basis, None)
        .unwrap();
    rows[0] = h.0.pop_front().unwrap();
    assert!(attention(&rows, "one").is_none());
    rows[2].feedback.as_mut().unwrap().revision += 1;
    assert!(attention(&rows, "one").is_some());
    shelve(&mut rows, GuideMethodState::Active);
    let restored = transfer(&rows, "again");
    assert_eq!(restored.outcomes, methods::Outcomes::default());
    assert!(observation(&rows, "one").is_none());
    shelve(&mut rows, GuideMethodState::Shelved);
    assert!(attention(&rows, "one").is_none());
}

#[test]
fn guide_shelved_method_abstains_on_duplicate_shelves_and_manual_pause() {
    let mut rows = vec![edit(&original(), &declared()).unwrap()];
    shelve(&mut rows, GuideMethodState::Paused);
    assert!(observation(&rows, "one").is_none());
    shelve(&mut rows, GuideMethodState::Active);
    shelve(&mut rows, GuideMethodState::Shelved);
    let mut other = vec![edit(&original(), &declared()).unwrap()];
    shelve(&mut other, GuideMethodState::Shelved);
    rows.extend(other);
    assert!(observation(&rows, "one").is_none());
    rows.pop();
    let mut a = ordinary(&rows[0], "new");
    observation(&rows, "one").unwrap().attach(&mut a);
    a.feedback = Some(correction());
    rows.push(a);
    rows[0].feedback = Some(Feedback {
        reason: None,
        revision: 2,
        result: ReplyResult::Withdrawn,
    });
    assert!(attention(&rows, "one").is_none());
    assert!(observation(&rows, "one").is_none());
}

#[test]
fn guide_shelf_excludes_an_earlier_reader_and_hides_prior_periods() {
    let mut origins = vec![edit(&original(), &declared()).unwrap()];
    let earlier = decision(&origins, "prior", true, Some(Fit::Apply));
    shelve(&mut origins, GuideMethodState::Shelved);
    let key = origins[0].key;
    let inputs = origins[0].inputs.unwrap();
    let visit = |known: &[Outcome], other: &Outcome| {
        let current = History(VecDeque::from(known.to_vec()));
        let owner = History(VecDeque::from([other.clone()]));
        Study::new(
            earlier.owner,
            key,
            &current,
            [(other.owner, &owner)].into_iter(),
        )
        .unwrap()
        .shelf_visit(inputs, &[token("lane"), token("alert")], digest("profile"))
    };
    assert!(visit(std::slice::from_ref(&earlier), &origins[0]).is_none());
    let mark = visit(&[], &origins[0]).unwrap();
    let mut silent = ordinary(&origins[0], "silent");
    silent.owner = earlier.owner;
    mark.attach(&mut silent);
    assert!(visit(std::slice::from_ref(&silent), &origins[0]).is_some());
    shelve(&mut origins, GuideMethodState::Active);
    shelve(&mut origins, GuideMethodState::Shelved);
    assert!(visit(std::slice::from_ref(&silent), &origins[0]).is_none());
}
