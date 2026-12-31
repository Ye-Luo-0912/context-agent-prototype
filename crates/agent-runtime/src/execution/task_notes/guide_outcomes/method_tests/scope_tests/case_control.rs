use super::*;

#[test]
fn guide_case_pause_survives_restore_reordering_and_preserves_its_sibling() {
    let row = original();
    let (owner, key) = (row.owner, row.key);
    let mut notes = TaskNotes {
        guide_outcomes: History(VecDeque::from([row.clone()])),
        ..Default::default()
    };
    let menu = notes.guide_outcomes.menu(owner, key, false).unwrap();
    let sample = notes.samples(owner)[0];
    let id = OperationId::new();
    assert!(
        notes
            .prepare_scoped_control(sample, menu, id, Status::Active, Some(1))
            .is_none()
    );
    assert!(
        notes
            .prepare_scoped_control(sample, menu, id, Status::Paused, Some(2))
            .is_none()
    );
    let hold = notes
        .prepare_scoped_control(sample, menu, id, Status::Paused, Some(0))
        .unwrap();
    assert!(hold.verify_inputs.is_none() && hold.verify_check.is_none());
    let key_before = hold.method_control.unwrap().case_scope.unwrap();
    hold.install(&mut notes);
    let history = serde_json::to_vec(&notes.guide_outcomes).unwrap();
    notes.guide_outcomes = serde_json::from_slice(&history).unwrap();
    notes.guide_outcomes.validate(Some(owner)).unwrap();
    let held = &notes.guide_outcomes.0[0];
    assert_eq!(held.feedback, row.feedback);
    assert!(view(std::slice::from_ref(held), "q", &["lane", "alert"]).is_none());
    assert!(view(std::slice::from_ref(held), "q", &["lane", "timeout"]).is_some());
    assert!(
        notes
            .prepare_scoped_control(sample, menu, OperationId::new(), Status::Active, Some(0))
            .is_none()
    );
    let changed = notes.guide_outcomes.menu(owner, key, false).unwrap();
    assert!(
        notes
            .prepare_scoped_control(sample, changed, OperationId::new(), Status::Active, Some(1))
            .is_none()
    );
    let mut rule = plan();
    rule.cases[1].fields = vec!["backup".into()];
    rule.cases.reverse();
    let updated = edit(held, &rule).unwrap();
    assert!(view(std::slice::from_ref(&updated), "q", &["lane", "alert"]).is_none());
    assert!(view(std::slice::from_ref(&updated), "q", &["lane", "backup"]).is_some());
    notes.guide_outcomes = History(VecDeque::from([updated.clone()]));
    let fresh = notes.guide_outcomes.menu(owner, key, false).unwrap();
    assert_eq!(fresh.held, [false, true, false]);
    let recheck = notes
        .prepare_scoped_control(sample, fresh, OperationId::new(), Status::Active, Some(1))
        .unwrap();
    assert_eq!(recheck.verify_inputs, row.inputs);
    assert_eq!(recheck.method_control.unwrap().replaces, Some(id));
    assert_eq!(recheck.method_control.unwrap().case_scope, Some(key_before));
    recheck.install(&mut notes);
    assert!(
        view(
            std::slice::from_ref(&notes.guide_outcomes.0[0]),
            "q",
            &["lane", "alert"]
        )
        .is_some()
    );
    assert_eq!(
        notes.guide_outcomes.0[0]
            .method
            .as_ref()
            .unwrap()
            .expenditure()
            .changes,
        4
    );
    let mut lost = updated;
    lost.feedback = Some(Feedback {
        reason: None,
        revision: 2,
        result: ReplyResult::Withdrawn,
    });
    notes.guide_outcomes = History(VecDeque::from([lost]));
    assert!(
        notes
            .prepare_scoped_control(
                notes.samples(owner)[0],
                fresh,
                OperationId::new(),
                Status::Active,
                Some(1)
            )
            .is_none()
    );
}

#[test]
fn guide_case_controls_reject_identity_and_scope_mismatches_on_restore() {
    let r = original();
    let (a, k) = (r.owner, r.key);
    let mut history = History(VecDeque::from([r]));
    let menu = history.menu(a, k, false).unwrap();
    history
        .control_case(a, k, menu, OperationId::new(), 0, Status::Paused)
        .unwrap();
    let row = &history.0[0];
    let raw = serde_json::to_value(row).unwrap();
    for (key, value) in [
        ("revision", serde_json::json!(2)),
        ("case_scope", raw["method"]["bindings"][1]["scope"].clone()),
        ("method_id", serde_json::json!(OperationId::new())),
        ("state", serde_json::json!("active")),
        ("id", raw["method"]["stamp"]["edit"]["id"].clone()),
    ] {
        let mut wrong = raw.clone();
        wrong["method"]["bindings"][0]["control"][key] = value;
        assert!(
            !serde_json::from_value::<Outcome>(wrong).unwrap().valid(),
            "{key}"
        );
    }
}
