use super::*;

fn attention(rows: &[Outcome]) -> Option<methods::Attention> {
    study(rows, |s| s.owner(rows[0].owner, &[]).unwrap().attention)
}

#[test]
fn guide_method_keeping_an_assessment_neither_resets_nor_approves_its_results() {
    let mut rows = paired();
    let (owner, key) = (rows[0].owner, rows[0].key);
    let mut notes = TaskNotes {
        guide_outcomes: History(VecDeque::from([rows[0].clone()])),
        ..Default::default()
    };
    let sample = notes.samples(owner)[0];
    let menu = notes.guide_outcomes.menu(owner, key, false).unwrap();
    assert!(attention(&rows[..1]).is_none());
    let seen = attention(&rows).unwrap();
    assert_eq!(
        serde_json::to_value(&seen).unwrap(),
        serde_json::json!({"case_index":0,"reason":"repeated_support", "counts":{"worked":2,"paired":2}})
    );
    let before = transfer(&rows, "new").value;
    let post = notes
        .prepare_keep_method(sample, menu, OperationId::new(), seen.basis, None)
        .unwrap();
    assert_eq!(post.verify_inputs, rows[0].inputs);
    assert!(post.method.is_none() && post.method_control.is_none());
    let first = post.method_review.unwrap();
    post.install(&mut notes);
    assert!(
        notes
            .prepare_keep_method(sample, menu, OperationId::new(), seen.basis, None)
            .is_none()
    );
    rows[0] = notes.guide_outcomes.0[0].clone();
    assert!(attention(&rows).is_none());
    rows[1..].reverse();
    assert!(attention(&rows).is_none());
    assert_eq!(transfer(&rows, "new").value, before);

    // Same number of helpful answers, different precise report epoch.
    rows[1].feedback.as_mut().unwrap().revision += 2;
    let again = attention(&rows).unwrap();
    assert_ne!(again.basis, seen.basis);
    let menu = notes.guide_outcomes.menu(owner, key, false).unwrap();
    let post = notes
        .prepare_keep_method(sample, menu, OperationId::new(), again.basis, None)
        .unwrap();
    assert_eq!(post.method_review.unwrap().replaces, Some(first.id));
    post.install(&mut notes);
    rows[0] = notes.guide_outcomes.0[0].clone();
    rows[1].feedback = Some(correction());
    let harm = attention(&rows).unwrap();
    assert_ne!(harm.basis, again.basis);
    let menu = notes.guide_outcomes.menu(owner, key, false).unwrap();
    notes
        .prepare_keep_method(sample, menu, OperationId::new(), harm.basis, None)
        .unwrap()
        .install(&mut notes);
    rows[0] = notes.guide_outcomes.0[0].clone();
    assert!(attention(&rows).is_none());
    assert!(transfer(&rows, "new").value.related.offer.is_none());
    let mut corrupt = serde_json::to_value(&rows[0]).unwrap();
    corrupt["method"]["reviewed"]["revision"] = serde_json::json!(1);
    assert!(!serde_json::from_value::<Outcome>(corrupt).unwrap().valid());
}

#[test]
fn guide_method_prioritizes_conflicts_and_does_not_wake_parked_contributions() {
    let mut rows = paired();
    rows.push(original());
    let cue =
        |r: &[Outcome]| serde_json::to_value(attention(r).unwrap()).unwrap()["reason"].clone();
    assert_eq!(cue(&rows), "duplicate");
    let mut other = plan();
    other.cases[0].try_related = false;
    *rows.last_mut().unwrap() = edit(rows.last().unwrap(), &other).unwrap();
    assert_eq!(cue(&rows), "competing_checks");
    rows[1].feedback = Some(correction());
    assert_eq!(cue(&rows), "counterexample");
    let (owner, key) = (rows[0].owner, rows[0].key);
    let mut stored = History(VecDeque::from([rows[0].clone()]));
    let menu = stored.menu(owner, key, false).unwrap();
    stored
        .control_method(owner, key, menu, OperationId::new(), Status::Paused)
        .unwrap();
    rows[0] = stored.0[0].clone();
    assert!(attention(&rows).is_none());
    let current = stored.menu(owner, key, false).unwrap();
    assert!(
        stored
            .keep_method(
                owner,
                key,
                current,
                OperationId::new(),
                digest("stale"),
                None
            )
            .is_none()
    );
}
