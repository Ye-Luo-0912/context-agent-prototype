use agent_contracts::{TaskProgressView, VerificationProgressState, VerificationProgressView};

#[test]
fn old_progress_without_status_remains_unknown_after_roundtrip() {
    let legacy = serde_json::to_value(TaskProgressView::default()).unwrap();
    assert!(legacy.get("verification_status").is_none());
    let decoded: TaskProgressView = serde_json::from_value(legacy.clone()).unwrap();
    assert!(decoded.verification_status.is_none());
    assert_eq!(serde_json::to_value(decoded).unwrap(), legacy);
}

#[test]
fn verification_projection_roundtrips_each_validity_without_creating_evidence() {
    for state in [
        VerificationProgressState::NotRun,
        VerificationProgressState::Pending,
        VerificationProgressState::Current,
        VerificationProgressState::Stale,
        VerificationProgressState::Failed,
    ] {
        let view = TaskProgressView {
            verification_status: Some(VerificationProgressView {
                state,
                current_exact_pass: false,
            }),
            ..Default::default()
        };
        let encoded = serde_json::to_value(&view).unwrap();
        assert_eq!(encoded["verification_status"]["state"], state.as_str());
        assert_eq!(encoded["verification_status"]["current_exact_pass"], false);
        let decoded: TaskProgressView = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, view);
        assert!(decoded.verifications.is_empty());
        assert!(decoded.settlement.is_none());
    }
}
