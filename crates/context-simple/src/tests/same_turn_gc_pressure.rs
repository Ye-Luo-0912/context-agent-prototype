//! A long autonomous user turn accumulates consumed observations even
//! though minor maintenance archives them. Existing full GC can release
//! that residency reversibly without inventing additional user-turn age.

use super::harness::{fs_read_window, observation_output, open_focus};
use crate::engine::{SimpleContextConfig, SimpleContextEngine};
use agent_contracts::{
    AnchorRootClaim, AnchorRootStrength, ContextAction, ContextEngine, ContextHints,
    ContextIngress, ContextMaintenanceTrigger, ContextQuery, RootReason,
};

#[tokio::test]
async fn one_user_turn_gc_releases_consumed_history_preserving_required_error_and_latest_file() {
    let dir = tempfile::tempdir().unwrap();
    let engine = SimpleContextEngine::new(SimpleContextConfig {
        context_store_dir: Some(dir.path().to_path_buf()),
        ..Default::default()
    });
    open_focus(&engine, "continue investigation").await;
    engine
        .ingest(ContextIngress::UserMessage {
            content: "continue investigation".into(),
        })
        .await
        .unwrap();
    for n in 0..600 {
        engine
            .ingest(ContextIngress::ToolObservation {
                facts: None,
                output: observation_output(
                    &format!("round-{n}"),
                    true,
                    &format!("settled output {n}: {}", "detail ".repeat(150)),
                ),
                scope_id: None,
            })
            .await
            .unwrap();
        engine
            .maintain(ContextMaintenanceTrigger::AfterModel)
            .await
            .unwrap();
    }
    let protected = engine
        .inspect(1000)
        .await
        .unwrap()
        .into_iter()
        .find(|item| item.source.as_deref() == Some("tool:shell.exec"))
        .unwrap()
        .id;
    let claim = AnchorRootClaim {
        item_ref: protected.to_string(),
        strength: AnchorRootStrength::PromptRequired,
        source_field_id: "evidence_refs".into(),
        anchor_revision: 1,
        reason: RootReason::CompletionEvidence,
    };
    engine
        .ingest(ContextIngress::ContextDirective {
            action: ContextAction::AnchorRoots {
                roots: vec![claim.clone()],
            },
        })
        .await
        .unwrap();
    engine
        .ingest(ContextIngress::ToolObservation {
            facts: None,
            output: observation_output(
                "unresolved-fault",
                false,
                "unresolved trusted check failed",
            ),
            scope_id: None,
        })
        .await
        .unwrap();
    engine
        .ingest(ContextIngress::ToolObservation {
            facts: None,
            output: fs_read_window(
                "latest-file",
                "src/a.rs",
                "     1 | necessary body",
                "rev-a",
                Some((1, 1)),
            ),
            scope_id: None,
        })
        .await
        .unwrap();
    engine
        .maintain(ContextMaintenanceTrigger::AfterModel)
        .await
        .unwrap();
    let before = engine.diagnostics().await.unwrap();
    assert_eq!(before.turn, 1);
    assert!(before.resident_items >= 600 && before.resident_bytes > 512 * 1024);

    let report = engine.gc().await.unwrap();
    let after = engine.diagnostics().await.unwrap();
    assert_eq!(
        after.turn, 1,
        "GC is not an invented user turn or TTL advancement"
    );
    assert!(
        report.evicted >= 590,
        "consumed history should leave resident: {report:?}"
    );
    assert!(
        after.resident_items < 20,
        "same-turn residency can shrink while information stays owned: {after:?}"
    );
    assert_eq!(
        after.total_items, before.total_items,
        "Context GC never deletes information"
    );
    assert_eq!(after.gc_storage_deleted_total, 0);
    let frame = engine
        .materialize(ContextQuery {
            current_input: "continue investigation".into(),
            budget_tokens: 10_000,
            hints: ContextHints {
                anchor_roots: vec![claim],
                ..Default::default()
            },
        })
        .await
        .unwrap();
    assert_eq!(frame.required_misses.total(), 0);
    assert!(frame.items.iter().any(|item| item.item_id == protected));
    assert!(
        frame
            .items
            .iter()
            .any(|item| item.content.contains("unresolved trusted check failed"))
    );
    assert!(
        frame
            .items
            .iter()
            .any(|item| item.file_path.as_deref() == Some("src/a.rs"))
    );
    let (external_id, checksum) = {
        let state = engine.state.lock().await;
        let entry = state
            .external
            .iter()
            .next()
            .expect("bounded full GC externalized an overflow item");
        (entry.context_ref.item_id, entry.blob_checksum.clone())
    };
    let recovered = engine
        .fetch_external(external_id)
        .await
        .unwrap()
        .expect("externalized consumed history remains retrievable");
    assert!(recovered.content.contains("settled output"));
    assert!(
        checksum.is_some(),
        "the reversible store owner carries its checksum"
    );
}
