use agent_contracts::{
    ContextConsumptionAck, ContextEngine, ContextIngress, ContextItemId, ContextKind,
    ContextMaintenanceTrigger, FocusState, MaterializedContext, OperationId, TaskId, ToolOutput,
    TurnId,
};

use crate::engine::SimpleContextEngine;

pub(crate) async fn acknowledge_all(
    engine: &SimpleContextEngine,
    materialized: &MaterializedContext,
) {
    engine
        .acknowledge_consumption(ContextConsumptionAck {
            file_body_windows: Vec::new(),
            turn_id: TurnId::new(),
            operation_id: OperationId::new(),
            model_round: 1,
            materialization_id: materialized.materialization_id,
            item_ids: materialized.items.iter().map(|item| item.item_id).collect(),
            external_item_ids: materialized
                .external
                .iter()
                .map(|entry| entry.item_id)
                .collect(),
            foreground_item_ids: materialized
                .foreground
                .iter()
                .map(|item| item.item_id)
                .collect(),
        })
        .await
        .unwrap();
}

/// Open a runtime-owned focus (the engine must never mint a `TaskId`), so
/// the message that follows lands in a real task scope instead of the
/// session fallback.
pub(crate) async fn open_focus(engine: &SimpleContextEngine, goal: &str) -> TaskId {
    let task_id = TaskId::new();
    engine
        .ingest(ContextIngress::FocusChanged {
            focus: FocusState::for_task(task_id, goal),
        })
        .await
        .unwrap();
    task_id
}

// ---------------------------------------------------------------------------
// Model/operator context directives: `ContextIngress::ContextDirective`
// applies gc hints, tags and leases; GC treats the targeted items as roots
// until the hint is cleared or the lease expires. Every protection is
// explainable in the eviction/reactivation reasons.
// ---------------------------------------------------------------------------

pub(crate) fn observation_output(id: &str, ok: bool, content: &str) -> ToolOutput {
    observation_touching(id, ok, content, None)
}

pub(crate) fn observation_touching(
    id: &str,
    ok: bool,
    content: &str,
    path: Option<&str>,
) -> ToolOutput {
    ToolOutput {
        call_id: id.into(),
        tool_name: "shell.exec".into(),
        ok,
        summary: if ok { "ok" } else { "failed" }.into(),
        model_content: content.into(),
        artifact_ref: None,
        metadata: match path {
            Some(path) => serde_json::json!({ "path": path }),
            None => serde_json::json!({}),
        },
    }
}

pub(crate) fn fs_read_with_revision(
    id: &str,
    path: &str,
    body: &str,
    revision: &str,
) -> ToolOutput {
    fs_read_window(id, path, body, revision, None)
}

pub(crate) fn fs_read_window(
    id: &str,
    path: &str,
    body: &str,
    revision: &str,
    range: Option<(u32, u32)>,
) -> ToolOutput {
    let mut metadata = serde_json::json!({ "path": path, "revision": revision });
    if let Some((start_line, end_line)) = range {
        metadata["start_line"] = serde_json::json!(start_line);
        metadata["end_line"] = serde_json::json!(end_line);
        metadata["covers_file"] = serde_json::json!(false);
    }
    ToolOutput {
        call_id: id.into(),
        tool_name: "fs.read".into(),
        ok: true,
        summary: "read".into(),
        model_content: body.into(),
        artifact_ref: None,
        metadata,
    }
}

pub(crate) fn fs_read_touching(id: &str, path: &str, body: &str) -> ToolOutput {
    ToolOutput {
        call_id: id.into(),
        tool_name: "fs.read".into(),
        ok: true,
        summary: "read".into(),
        model_content: body.into(),
        artifact_ref: None,
        metadata: serde_json::json!({ "path": path, "revision": "test-rev", "start_line": 1, "end_line": 1 }),
    }
}

/// A consumed observation (Archived + Ephemeral + Turn) outside the focus
/// scope chain: the default GC heuristic evicts it, so a directive's
/// protection is the only thing keeping it resident.
pub(crate) async fn consumed_observation_outside_focus(
    engine: &SimpleContextEngine,
) -> ContextItemId {
    engine
        .ingest(ContextIngress::UserMessage {
            content: "fix AuthService.rs".into(),
        })
        .await
        .unwrap();
    engine
        .ingest(ContextIngress::ToolObservation {
            facts: None,
            output: observation_output("1", true, "tests passed in AuthService.rs"),
            scope_id: None,
        })
        .await
        .unwrap();
    engine
        .maintain(ContextMaintenanceTrigger::AfterModel)
        .await
        .unwrap();
    let items = engine.inspect(usize::MAX).await.unwrap();
    let observation_id = items
        .iter()
        .find(|item| item.kind == ContextKind::ToolObservation)
        .expect("the observation exists")
        .id;
    {
        let mut state = engine.state.lock().await;
        for item in &mut state.items {
            if item.id == observation_id {
                item.scope_id = None; // outside the focus scope chain
                item.content = "fix CacheStore.rs".into();
                item.entities = crate::index::entity::extract_entities(&item.content);
            }
        }
    }
    observation_id
}

/// Open a focus and produce `n` tool observations inside its task scope.
pub(crate) async fn observations_in_focus(
    engine: &SimpleContextEngine,
    n: usize,
) -> Vec<ContextItemId> {
    engine
        .ingest(ContextIngress::UserMessage {
            content: "work on the service layer".into(),
        })
        .await
        .unwrap();
    for i in 0..n {
        engine
            .ingest(ContextIngress::ToolObservation {
                facts: None,
                output: observation_output(
                    &format!("step-{i}"),
                    true,
                    &format!("step {i} completed"),
                ),
                scope_id: None,
            })
            .await
            .unwrap();
    }
    engine
        .maintain(ContextMaintenanceTrigger::AfterModel)
        .await
        .unwrap();
    let items = engine.inspect(usize::MAX).await.unwrap();
    items
        .iter()
        .filter(|item| item.kind == ContextKind::ToolObservation)
        .map(|item| item.id)
        .collect()
}

/// Build a successful tool observation for a turn.
pub(crate) async fn tool_observation(engine: &SimpleContextEngine, call_id: &str, content: &str) {
    engine
        .ingest(ContextIngress::ToolObservation {
            facts: None,
            output: ToolOutput {
                call_id: call_id.into(),
                tool_name: "shell.exec".into(),
                ok: true,
                summary: "ok".into(),
                model_content: content.into(),
                artifact_ref: None,
                metadata: serde_json::Value::Null,
            },
            scope_id: None,
        })
        .await
        .unwrap();
}

/// Build a successful trusted-verification observation (`verify.run`) —
/// the only tool result whose success verifies an error as fixed, and only
/// for errors recorded by the SAME recipe (M17-B3/F08): the success stamps
/// `metadata.recipe_id`.
pub(crate) fn verification_facts(
    recipe_id: &str,
    revision: &str,
    digest: &str,
) -> agent_contracts::ToolExecutionFacts {
    agent_contracts::ToolExecutionFacts::empty().with_verification_probe(
        agent_contracts::VerificationProbe {
            recipe_id: recipe_id.into(),
            recipe_revision: revision.into(),
            definition_digest: digest.into(),
        },
    )
}

pub(crate) async fn verify_observation(engine: &SimpleContextEngine, call_id: &str, content: &str) {
    verify_observation_for_recipe(engine, call_id, content, "auth.tests").await;
}

pub(crate) async fn verify_observation_for_recipe(
    engine: &SimpleContextEngine,
    call_id: &str,
    content: &str,
    recipe_id: &str,
) {
    engine
        .ingest(ContextIngress::ToolObservation {
            facts: Some(Box::new(verification_facts(
                recipe_id,
                "v1",
                "definition-v1",
            ))),
            output: ToolOutput {
                call_id: call_id.into(),
                tool_name: "verify.run".into(),
                ok: true,
                summary: "ok".into(),
                model_content: content.into(),
                artifact_ref: None,
                metadata: serde_json::json!({ "recipe_id": recipe_id }),
            },
            scope_id: None,
        })
        .await
        .unwrap();
}

/// Build a failing trusted-verification observation: the error it records
/// carries the recipe identity, so a later success of the same recipe can
/// finalize it.
pub(crate) async fn verify_failure_observation(
    engine: &SimpleContextEngine,
    call_id: &str,
    content: &str,
    recipe_id: &str,
) {
    engine
        .ingest(ContextIngress::ToolObservation {
            facts: Some(Box::new(verification_facts(
                recipe_id,
                "v1",
                "definition-v1",
            ))),
            output: ToolOutput {
                call_id: call_id.into(),
                tool_name: "verify.run".into(),
                ok: false,
                summary: "tests failed".into(),
                model_content: content.into(),
                artifact_ref: None,
                metadata: serde_json::json!({ "recipe_id": recipe_id }),
            },
            scope_id: None,
        })
        .await
        .unwrap();
}

/// Build a failing tool observation for a turn (persists as an Error).
pub(crate) async fn failed_observation(engine: &SimpleContextEngine, call_id: &str, content: &str) {
    engine
        .ingest(ContextIngress::ToolObservation {
            facts: None,
            output: ToolOutput {
                call_id: call_id.into(),
                tool_name: "shell.exec".into(),
                ok: false,
                summary: "failed".into(),
                model_content: content.into(),
                artifact_ref: None,
                metadata: serde_json::Value::Null,
            },
            scope_id: None,
        })
        .await
        .unwrap();
}
