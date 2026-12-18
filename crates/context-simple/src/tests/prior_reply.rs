use agent_contracts::{
    ContentDigest, ContextEngine, ContextHints, ContextIngress, ContextKind, ContextQuery,
    ContextResidency, SemanticState,
};

use super::harness::{acknowledge_all, open_focus};
use crate::engine::{SimpleContextConfig, SimpleContextEngine};

const ASK: &str = "Inspect the dispatch timing of OR-924 with both loading possibilities.";
const REPLY: &str = "OR-924 may have waited at the receiver or departed late. Only a receiving timestamp would separate these explanations.";

fn query() -> ContextQuery {
    ContextQuery {
        current_input: "OR-924 dispatch timing follow-up".into(),
        budget_tokens: 4096,
        hints: ContextHints {
            prior_reply_to: Some(ContentDigest::sha256_bytes(ASK.as_bytes())),
            ..Default::default()
        },
    }
}

async fn rotated(reply: &str) -> SimpleContextEngine {
    let config = || SimpleContextConfig {
        episode_max_user_turns: 1,
        ..Default::default()
    };
    let engine = SimpleContextEngine::new(config());
    open_focus(&engine, ASK).await;
    for ingress in [
        ContextIngress::UserMessage {
            content: ASK.into(),
        },
        ContextIngress::AssistantMessage {
            content: reply.into(),
        },
        ContextIngress::UserMessage {
            content: "Check the print queue".into(),
        },
        ContextIngress::AssistantMessage {
            content: "Paper ready".into(),
        },
    ] {
        engine.ingest(ingress).await.unwrap();
        engine
            .maintain(agent_contracts::ContextMaintenanceTrigger::BeforeModel)
            .await
            .unwrap();
    }
    engine.gc().await.unwrap();
    let snapshot = engine.checkpoint().await.unwrap();
    let restored = SimpleContextEngine::new(config());
    restored.restore(snapshot).await.unwrap();
    restored
        .ingest(ContextIngress::UserMessage {
            content: query().current_input,
        })
        .await
        .unwrap();
    restored
        .maintain(agent_contracts::ContextMaintenanceTrigger::BeforeModel)
        .await
        .unwrap();
    restored
}

#[tokio::test]
async fn prior_reply_reference_is_fetchable_without_implying_body_consumption() {
    use agent_contracts::PriorReplyMode;
    let answer = format!("{REPLY} {} End of counterexample.", "context ".repeat(290));
    let engine = rotated(&answer).await;
    let id = engine
        .state
        .lock()
        .await
        .eviction_buffer
        .iter()
        .find(|x| x.content == answer)
        .unwrap()
        .id;
    for mode in [
        PriorReplyMode::Reference,
        PriorReplyMode::OnDemand,
        PriorReplyMode::Full,
    ] {
        let mut q = query();
        q.hints.prior_reply_mode = Some(mode);
        let out = engine.materialize(q).await.unwrap();
        assert!(out.items.iter().all(|i| i.item_id != id));
        assert_eq!(out.external.iter().filter(|i| i.item_id == id).count(), 1);
        let entry = out.external.iter().find(|i| i.item_id == id).unwrap();
        assert!(!entry.context_ref.summary.contains("End of counterexample."));
        assert!(
            entry
                .context_ref
                .summary
                .contains("currency=not_revalidated")
        );
        assert_eq!(
            entry.context_ref.summary.contains("OR-924"),
            mode != PriorReplyMode::Reference
        );
        assert!(!out.required_item_ids.contains(&id));
        acknowledge_all(&engine, &out).await;
        assert_eq!(
            engine.fetch_external(id).await.unwrap().unwrap().content,
            answer
        );
    }
}

#[tokio::test]
async fn prior_reply_reference_yields_to_required_body() {
    use agent_contracts::{AnchorRootClaim, AnchorRootStrength, PriorReplyMode, RootReason};
    let engine = rotated(REPLY).await;
    let id = engine
        .state
        .lock()
        .await
        .eviction_buffer
        .iter()
        .find(|x| x.content == REPLY)
        .unwrap()
        .id;
    let mut q = query();
    q.hints.prior_reply_mode = Some(PriorReplyMode::OnDemand);
    q.hints.anchor_roots = vec![AnchorRootClaim {
        item_ref: id.to_string(),
        strength: AnchorRootStrength::PromptRequired,
        source_field_id: "evidence_refs".into(),
        anchor_revision: 0,
        reason: RootReason::HardConstraint,
    }];
    let out = engine.materialize(q).await.unwrap();
    assert!(out.required_item_ids.contains(&id));
    assert_eq!(out.items.iter().filter(|i| i.content == REPLY).count(), 1);
    assert!(!out.external.iter().any(|i| i.item_id == id));
}

#[tokio::test]
async fn prior_reply_is_optional_history_not_a_root_or_an_admission() {
    let engine = rotated(REPLY).await;
    let id = engine
        .state
        .lock()
        .await
        .eviction_buffer
        .iter()
        .find(|i| i.content == REPLY)
        .unwrap()
        .id;
    let mut plain = query();
    plain.hints.prior_reply_to = None;
    let before = engine.materialize(plain).await.unwrap();
    assert!(before.items.iter().all(|i| i.item_id != id));
    let mut limited = query();
    limited.hints.max_selected_items = Some(before.items.len());
    assert!(
        engine
            .materialize(limited)
            .await
            .unwrap()
            .items
            .iter()
            .all(|i| i.item_id != id)
    );
    let mut tiny = query();
    tiny.budget_tokens = 1;
    assert!(
        engine
            .materialize(tiny)
            .await
            .unwrap()
            .items
            .iter()
            .all(|i| i.item_id != id)
    );

    let recalled = engine.materialize(query()).await.unwrap();
    let item = recalled.items.iter().find(|i| i.item_id == id).unwrap();
    assert_eq!(item.kind, ContextKind::AssistantMessage);
    assert_eq!(item.content, REPLY);
    assert!(recalled.approx_tokens <= query().budget_tokens);
    assert!(recalled.required_item_ids.is_empty());
    assert!(recalled.external.iter().all(|e| e.item_id != id));
    assert_eq!(
        recalled.selected.iter().filter(|s| s.item_id == id).count(),
        1
    );
    assert!(
        before
            .items
            .iter()
            .all(|i| recalled.items.iter().any(|j| j.item_id == i.item_id))
    );
    acknowledge_all(&engine, &recalled).await;
    let state = engine.state.lock().await;
    let stored = state.eviction_buffer.iter().find(|i| i.id == id).unwrap();
    assert_eq!(stored.residency, ContextResidency::Warm);
    assert!(!stored.keep_alive && stored.lease_until_turn.is_none());
}

#[tokio::test]
async fn prior_reply_never_revives_retired_or_cross_task_dialogue() {
    for change in 0..4 {
        let engine = rotated(REPLY).await;
        if change == 0 {
            open_focus(&engine, "A different task with similar terminology").await;
        } else {
            let mut state = engine.state.lock().await;
            let item = state
                .eviction_buffer
                .iter_mut()
                .find(|i| i.content == REPLY)
                .unwrap();
            match change {
                1 => item.semantic = SemanticState::Tombstoned,
                2 => item.source = Some("tool:fs.read".into()),
                _ => item.created_turn += 1,
            }
        }
        let result = engine.materialize(query()).await.unwrap();
        assert!(result.items.iter().all(|i| i.content != REPLY));
    }
}

#[tokio::test]
async fn prior_reply_never_clips_an_oversize_condition() {
    let text = format!(
        "{}only if the receiver accepted it.",
        "An unverified explanation. ".repeat(90)
    );
    let engine = rotated(&text).await;
    let result = engine.materialize(query()).await.unwrap();
    assert!(
        !result
            .items
            .iter()
            .any(|i| i.content.contains("An unverified explanation."))
    );
}
