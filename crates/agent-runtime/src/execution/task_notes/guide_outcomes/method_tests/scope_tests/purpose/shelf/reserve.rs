use super::*;

fn full(shelves: usize, protected: usize) -> (TaskNotes, Outcome) {
    let mut rows = [edit(&original(), &declared()).unwrap()];
    shelve(&mut rows, GuideMethodState::Shelved);
    let [origin] = rows;
    let mut notes = TaskNotes::default();
    let h = &mut notes.guide_outcomes;
    for i in 0..shelves {
        let mut row = if i == 0 {
            origin.clone()
        } else {
            let mut r = [edit(&original(), &declared()).unwrap()];
            shelve(&mut r, GuideMethodState::Shelved);
            r[0].clone()
        };
        row.owner = origin.owner;
        row.key.revision += i as u64;
        h.0.push_back(row);
    }
    for i in 0..RETAINED {
        let mut row = ordinary(&origin, &format!("next {i}"));
        row.owner = origin.owner;
        row.key.revision += 10;
        row.feedback = (i < protected).then(correction);
        h.record(row);
    }
    notes.validate(Some(origin.owner)).unwrap();
    (notes, origin)
}

fn control(n: &TaskNotes, r: &Outcome) -> Option<guide_learning::Change> {
    let sample = n.samples(r.owner).into_iter().find(|s| s.key == r.key)?;
    let menu = n.guide_outcomes.menu(r.owner, r.key, false)?;
    n.prepare_method_control(sample, menu, OperationId::new(), Status::Active)
}

#[test]
fn guide_reserve_keeps_the_full_active_ring_and_all_corrections_after_restore() {
    let (n, r) = full(2, 8);
    let h = &n.guide_outcomes;
    assert_eq!(h.0.len(), RETAINED + 2);
    assert_eq!(h.active_count(), RETAINED);
    assert_eq!(
        h.views(r.owner, &n.guide_learning)
            .iter()
            .filter(|v| v.in_method_reserve)
            .count(),
        2
    );
    assert!(h.has_results(r.key));
    assert!(h.0.iter().all(|v| v.needs_correction()));
    let clone = n.clone();
    assert!(std::ptr::eq(
        h.0[0].method.as_deref().unwrap(),
        clone.guide_outcomes.0[0].method.as_deref().unwrap()
    ));
    let mut cold: TaskNotes = serde_json::from_slice(&serde_json::to_vec(&n).unwrap()).unwrap();
    cold.validate(Some(r.owner)).unwrap();
    assert_eq!(&cold.guide_outcomes, h);
    assert!(control(&cold, &r).is_none());
    let mut extra = ordinary(&r, "blocked");
    extra.owner = r.owner;
    cold.guide_outcomes.record(extra);
    assert_eq!(&cold.guide_outcomes, h);

    let sample = cold
        .samples(r.owner)
        .into_iter()
        .find(|s| s.key == r.key)
        .unwrap();
    let menu = h.menu(r.owner, r.key, false).unwrap();
    let retire = cold
        .prepare_method(sample, Action::RetireMethod, menu, OperationId::new(), None)
        .unwrap();
    retire.install(&mut cold);
    assert!(cold.guide_outcomes.in_reserve(r.turn));
    assert!(cold.guide_outcomes.0[0].method.is_none());
    assert!(cold.guide_outcomes.0[0].needs_correction());
    assert!(control(&cold, &r).is_none());
    cold.validate(Some(r.owner)).unwrap();
    assert!(
        cold.prepare_method(
            sample,
            Action::RememberMethod,
            cold.guide_outcomes.menu(r.owner, r.key, false).unwrap(),
            OperationId::new(),
            Some(&declared())
        )
        .is_none()
    );
    cold.prepare_learning(sample, Action::Forget)
        .unwrap()
        .install(&mut cold);
    assert!(cold.guide_outcomes.0.iter().all(|v| v.key != r.key));
    assert_eq!(cold.guide_outcomes.0.len(), RETAINED + 1);
    cold.validate(Some(r.owner)).unwrap();
}

#[test]
fn guide_reserve_recheck_rolls_only_a_plain_unrated_reply_and_is_copy_on_write() {
    let (mut n, r) = full(1, 6);
    let shared = n.clone();
    let old = &shared.guide_outcomes.0;
    let update = control(&n, &r).unwrap();
    assert_eq!(update.verify_inputs, r.inputs);
    assert_eq!(n.guide_outcomes, shared.guide_outcomes);
    update.install(&mut n);
    n.validate(Some(r.owner)).unwrap();
    let h = &n.guide_outcomes;
    assert_eq!(h.0.len(), RETAINED);
    assert!(h.0.iter().all(|v| v.turn != old[7].turn));
    assert_eq!(h.0.back(), old.back());
    assert!(shared.guide_outcomes.in_reserve(r.turn));
    assert!(!h.in_reserve(r.turn));
    assert_ne!(&h.0[0], &old[0]);
    assert_eq!(
        h.0[0].method.as_ref().unwrap().claim,
        r.method.as_ref().unwrap().claim
    );
    assert!(!h.menu(r.owner, r.key, false).unwrap().parked());
}

#[test]
fn guide_reserve_cannot_hide_overflow_duplicate_turn_or_lost_feedback() {
    let (mut n, r) = full(2, 8);
    let mut forged = n.clone();
    forged.guide_outcomes.0.push_back(ordinary(&r, "too many"));
    assert!(forged.validate(Some(r.owner)).is_err());
    let mut forged = n.clone();
    forged.guide_outcomes.0[9].turn = r.turn;
    assert!(forged.validate(Some(r.owner)).is_err());
    let mut forged = n.clone();
    forged.guide_outcomes.0[0].method = None;
    assert!(forged.validate(Some(r.owner)).is_err());
    let (withdrawn, _) = n
        .guide_outcomes
        .report(
            r.owner,
            r.turn,
            1,
            ReplyResult::Withdrawn,
            &n.guide_learning,
        )
        .unwrap();
    n.guide_outcomes = withdrawn;
    n.validate(Some(r.owner)).unwrap();
    assert!(n.guide_outcomes.in_reserve(r.turn));
    assert!(control(&n, &r).is_none());
    assert!(!n.guide_outcomes.has_results(r.key));
}
