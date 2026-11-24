//! Local native host proof and broker scope regressions. No provider or
//! application endpoint is involved; generated output stays under target/.
use std::sync::Arc;

use agent_compose::HostProofVerifier;
use agent_contracts::{CancellationToken, OutputBroker, RunId, TaskId, ToolOutput};
use agent_runtime::{ProofVerifier, ProofVerifierRequest};
use agent_workspace::{TaskWorkspaceLimits, Workspace, WorkspaceOutputBroker};
use serde_json::json;
use tool_runtime::{RecipeProofRunner, VerificationRecipe, VerificationRecipes};

async fn two_tasks() -> (tempfile::TempDir, tempfile::TempDir, Workspace, Workspace) {
    let source = tempfile::tempdir().unwrap();
    std::fs::write(source.path().join("source.txt"), "same immutable source\n").unwrap();
    let pool = tempfile::tempdir().unwrap();
    let a = Workspace::prepare_task_isolation(
        source.path(),
        pool.path(),
        TaskId::new(),
        TaskWorkspaceLimits::default(),
    )
    .await
    .unwrap();
    let b = Workspace::prepare_task_isolation(
        source.path(),
        pool.path(),
        TaskId::new(),
        TaskWorkspaceLimits::default(),
    )
    .await
    .unwrap();
    (source, pool, a, b)
}

fn marker_recipe() -> VerificationRecipe {
    #[cfg(windows)]
    let argv = vec![
        "cmd".into(),
        "/D".into(),
        "/C".into(),
        "if not exist target mkdir target & echo host-proof-pass>target\\proof-marker.txt".into(),
    ];
    #[cfg(not(windows))]
    let argv = vec![
        "sh".into(),
        "-c".into(),
        "mkdir -p target && printf host-proof-pass > target/proof-marker.txt".into(),
    ];
    let mut recipe = VerificationRecipe::new(
        "scope.marker",
        "Write one ignored host proof marker",
        "v1",
        argv,
    )
    .unwrap()
    .with_exact_current_world_reuse()
    .with_exact_inputs(vec!["source.txt".into()])
    .unwrap();
    recipe.timeout_ms = 2000;
    recipe
}

fn request(task_id: TaskId) -> ProofVerifierRequest {
    ProofVerifierRequest {
        run_id: RunId::new(),
        task_id,
        recipe_id: "scope.marker".into(),
        verification_revision: 1,
        directive_revision: 1,
        workspace_revision: 1,
        cancel: CancellationToken::new(),
    }
}

#[tokio::test]
async fn equal_content_identity_does_not_authorize_another_tasks_host_process() {
    let (source, _pool, a, b) = two_tasks().await;
    let recipes = Arc::new(VerificationRecipes::new(vec![marker_recipe()]).unwrap());
    let runner_a = RecipeProofRunner::new(a.clone(), recipes.clone()).unwrap();
    let runner_b = RecipeProofRunner::new(b.clone(), recipes).unwrap();
    let exact_a = runner_a.exact_identity("scope.marker").unwrap();
    let exact_b = runner_b.exact_identity("scope.marker").unwrap();
    assert_eq!(
        exact_a, exact_b,
        "content-equivalent verification is not physical task ownership"
    );
    let verifier_b = HostProofVerifier::new(runner_b);
    assert_eq!(
        verifier_b.workspace_scope_identity(),
        Some(b.task_binding().unwrap().fingerprint())
    );
    assert_ne!(
        verifier_b.workspace_scope_identity(),
        Some(a.task_binding().unwrap().fingerprint())
    );
    let error = verifier_b
        .verify_exact(request(a.task_binding().unwrap().task_id))
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("different isolated task"),
        "{error}"
    );
    assert!(!a.root().join("target/proof-marker.txt").exists());
    assert!(!b.root().join("target/proof-marker.txt").exists());
    assert!(!tool_runtime::supervision::ledger_path(a.state_dir()).exists());
    assert!(
        !tool_runtime::supervision::ledger_path(b.state_dir()).exists(),
        "wrong task is refused before native child supervision/spawn"
    );

    let outcome = verifier_b
        .verify_exact(request(b.task_binding().unwrap().task_id))
        .await
        .unwrap();
    assert!(outcome.ok, "{}", outcome.summary);
    assert_eq!(outcome.verification_identity, exact_b);
    assert_eq!(
        std::fs::read_to_string(b.root().join("target/proof-marker.txt"))
            .unwrap()
            .trim(),
        "host-proof-pass"
    );
    assert!(!a.root().join("target/proof-marker.txt").exists());
    assert!(!source.path().join("target").exists());
    for root in [source.path(), a.root(), b.root()] {
        assert_eq!(
            std::fs::read_to_string(root.join("source.txt")).unwrap(),
            "same immutable source\n"
        );
    }
    assert!(
        !tool_runtime::supervision::ledger_path(b.state_dir()).exists(),
        "successful child has no pending supervision row"
    );
}

#[tokio::test]
async fn exact_long_output_is_stored_only_in_the_bound_tasks_artifact_state() {
    let (source, _pool, a, b) = two_tasks().await;
    let broker = WorkspaceOutputBroker::new(Arc::new(a.clone()));
    assert_eq!(
        broker.workspace_scope_identity(),
        Some(a.task_binding().unwrap().fingerprint())
    );
    let run_id = RunId::new();
    let content = format!("BEGIN{}END", "bounded-local-payload\n".repeat(2000));
    let output = broker.bound(run_id, None, ToolOutput {
        call_id: "long-local-output".into(), tool_name: "fixture.output".into(), ok: true,
        summary: "local output".into(), model_content: content.clone(), artifact_ref: None,
        // Arbitrary model/tool metadata is not a storage scope waiver.
        metadata: json!({"workspace_scope_identity":b.task_binding().unwrap().fingerprint()}),
    }).await;
    let reference = output
        .artifact_ref
        .as_deref()
        .expect("long output must have exact retained bytes");
    let (_, file) = a.open_artifact_for_run(reference, run_id).await.unwrap();
    let mut file = file.into_std();
    let mut bytes = Vec::new();
    use std::io::Read;
    file.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, content.as_bytes());
    assert!(b.open_artifact_for_run(reference, run_id).await.is_err());
    assert!(
        !b.state_dir()
            .join("artifacts")
            .join(run_id.to_string())
            .exists()
    );
    assert!(!source.path().join(".focus-agent").exists());
    assert!(output.model_content.chars().count() <= agent_contracts::MAX_TOOL_MODEL_CONTENT_CHARS);
}
