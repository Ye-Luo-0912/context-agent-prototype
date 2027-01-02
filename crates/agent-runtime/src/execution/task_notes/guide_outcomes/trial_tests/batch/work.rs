use super::*;

fn balance(rows: &[Outcome], profile: ContentDigest) -> Option<serde_json::Value> {
    let author = &rows[0];
    let h = History(VecDeque::from([author.clone()]));
    let mut peers = std::collections::HashMap::<TaskId, History>::new();
    for r in &rows[1..] {
        peers.entry(r.owner).or_default().0.push_back(r.clone())
    }
    let s = Study::new(
        author.owner,
        author.key,
        &h,
        peers.iter().map(|(o, h)| (*o, h)),
    );
    s.decision_balance(author.owner, profile)
        .map(|b| serde_json::to_value(b).unwrap())
}

fn propose_cost(decisions: u8) -> Outcome {
    let r = propose_batch();
    let mut h = History(VecDeque::from([r.clone()]));
    h.record_read_trial_charge(r.owner, r.proposal.unwrap().edit, TurnId::new(), decisions);
    h.validate(Some(r.owner)).unwrap();
    h.0.pop_front().unwrap()
}

#[test]
fn guide_read_trial_work_is_private_versioned_and_only_counts_comparable_exposures() {
    let r = propose_cost(2);
    let profile = digest("profile");
    let mut rows = vec![r.clone(), later(&r, "one"), later(&r, "two")];
    let current = |rows: &[Outcome]| balance(rows, profile).unwrap();
    assert!(balance(&rows, digest("other")).is_none());
    assert_eq!(current(&rows)["saved_after_edits"], 0);
    assert_eq!(current(&rows)["comparable"], 2);
    let mut joint = later(&r, "joint");
    joint.trials.push(OperationId::new());
    rows.push(joint);
    let mut changed = later(&r, "other");
    changed.evidence = digest("different page");
    rows.push(changed);
    let mut heavier = later(&r, "reread");
    heavier.batches = 3;
    heavier.decisions = 4;
    heavier.tools = 4;
    heavier.grounding = None;
    rows.push(heavier);
    let tally = current(&rows);
    assert_eq!(tally["saved_after_edits"], -1);
    assert_eq!(tally["joint"], 1);
    assert_eq!(tally["excluded"], 1);
    assert_eq!(tally["extra"], 1);
    rows[1].feedback = Some(Feedback {
        result: ReplyResult::NeedsCorrection,
        revision: 1,
        reason: None,
    });
    assert_eq!(current(&rows)["saved_after_edits"], -2);
    rows.remove(2);
    assert_eq!(current(&rows)["saved_after_edits"], -3);
    rows[0].feedback = Some(Feedback {
        result: ReplyResult::NeedsCorrection,
        revision: 1,
        reason: None,
    });
    assert!(balance(&rows, profile).is_none());
}

#[test]
fn guide_read_trial_preserves_edit_prices_without_reinstating_a_withdrawn_prediction() {
    let r = propose_cost(3);
    let later = later(&r, "one");
    let mut h = History(VecDeque::from([r.clone()]));
    let menu = h.trial_menu(r.owner, r.key, false);
    let edit = h
        .edit_trial(
            r.owner,
            r.key,
            menu,
            Action::WithdrawTrial,
            OperationId::new(),
        )
        .unwrap();
    let view = |h: &History| balance(&[h.0[0].clone(), later.clone()], digest("profile")).unwrap();
    assert!(view(&h).get("saved_after_edits").is_none());
    assert_eq!(view(&h)["withdrawal_cost_unknown"], true);
    h.record_read_trial_charge(
        r.owner,
        agent_contracts::GuideTrialEdit {
            replaces: Some(OperationId::new()),
            ..edit
        },
        TurnId::new(),
        2,
    );
    assert!(view(&h).get("saved_after_edits").is_none());
    h.record_read_trial_charge(r.owner, edit, TurnId::new(), 2);
    h.record_read_trial_charge(r.owner, edit, TurnId::new(), 3);
    let h: History = serde_json::from_slice(&serde_json::to_vec(&h).unwrap()).unwrap();
    h.validate(Some(r.owner)).unwrap();
    assert!(!h.has_trial(r.key));
    let b = view(&h);
    assert_eq!(b["withdrawn"], true);
    assert_eq!(b["management_tools"], 4);
    assert_eq!(b["saved_after_edits"], -4);
    assert!(
        Study::new(r.owner, r.key, &h, std::iter::empty())
            .for_owner(r.owner)
            .is_none()
    );
}

#[test]
fn guide_read_trial_unknown_cost_and_tampered_receipts_cannot_create_credit() {
    let profile = digest("profile");
    assert!(balance(&[propose_batch()], profile).is_none());
    for cost in [0, 1, 4, u8::MAX] {
        assert!(balance(&[propose_cost(cost)], profile).is_none())
    }
    let r = propose_cost(2);
    let raw = serde_json::to_value(History(VecDeque::from([r.clone()]))).unwrap();
    for (field, invalid) in [
        ("decisions", serde_json::json!(4)),
        ("operation", serde_json::json!(OperationId::new())),
        ("turn", serde_json::json!(r.turn)),
    ] {
        let mut data = raw.clone();
        data[0]["grounding"]["split"]["work"]["proposal"][field] = invalid;
        let broken: History = serde_json::from_value(data).unwrap();
        assert!(broken.validate(Some(r.owner)).is_err());
    }
}

#[test]
fn guide_read_trial_retention_recomputes_the_price_and_releases_the_withdrawn_row() {
    let anchor = propose_cost(2);
    let owner = anchor.owner;
    let key = anchor.key;
    let profile = digest("profile");
    let vote = later(&anchor, "next");
    let reader = vote.owner;
    let peer = History(VecDeque::from([vote]));
    let mut history = History(VecDeque::from([anchor]));
    let inspect = |h: &History, skip: usize| {
        let empty = History::default();
        let peers = (0..skip)
            .map(|_| (TaskId::new(), &empty))
            .chain([(reader, &peer)]);
        Study::new(owner, key, h, peers)
            .decision_balance(owner, profile)
            .map(|v| serde_json::to_value(v).unwrap())
    };
    for _ in 0..RETAINED * 2 {
        history.record(case(owner, Route::Direct, 1, 2));
    }
    assert_eq!(history.0.len(), RETAINED);
    assert_eq!(
        inspect(&history, OTHER_TASKS - 1).unwrap()["saved_after_edits"],
        -1
    );
    assert_eq!(
        inspect(&history, OTHER_TASKS).unwrap()["saved_after_edits"],
        -2
    );
    let menu = history.trial_menu(owner, key, false);
    let edit = history
        .edit_trial(owner, key, menu, Action::WithdrawTrial, OperationId::new())
        .unwrap();
    history.record_read_trial_charge(owner, edit, TurnId::new(), 2);
    assert_eq!(inspect(&history, 0).unwrap()["saved_after_edits"], -3);
    history.record(case(owner, Route::Direct, 1, 2));
    assert_eq!(history.0.len(), RETAINED);
    assert!(inspect(&history, 0).is_none());
    history.validate(Some(owner)).unwrap();
}

#[test]
fn guide_read_trial_rejects_reused_management_turns_on_restore() {
    let a = propose_cost(2);
    let mut other = case(a.owner, Route::Direct, 1, 2);
    let h = History(VecDeque::from([a.clone(), other.clone()]));
    h.validate(Some(a.owner)).unwrap();
    let raw = serde_json::to_value(&h).unwrap();
    other.turn =
        serde_json::from_value(raw[0]["grounding"]["split"]["work"]["proposal"]["turn"].clone())
            .unwrap();
    let forged = History(VecDeque::from([a.clone(), other]));
    assert!(forged.validate(Some(a.owner)).is_err());
}
