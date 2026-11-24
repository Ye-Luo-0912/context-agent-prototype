use std::sync::Arc;

use agent_contracts::{ToolCall, ToolDispatcher, ToolExecutionRequest, ToolLifecycle};

use super::*;
use crate::{BuiltinToolDispatcher, ToolLifecycleConfig, VerificationRecipes};

const SOURCE: &str = "def grade():\n    return 1\n";
const OTHER: &str = "def grade():\n    return 2\n";
const CONSUMER: &str = "x = '🚀'; grade()\n";

fn digest(text: &str) -> ContentDigest {
    ContentDigest::sha256_bytes(text.as_bytes())
}

fn bundle(consumer: &str, reference_column: u32) -> Value {
    json!({
        "schema":"agent.scip-index.v1",
        "inputs":[
            {"path":"a.py","sha256":digest(SOURCE)},
            {"path":"b.py","sha256":digest(OTHER)},
            {"path":"test.py","sha256":digest(consumer)},
            {"path":"pyproject.toml","sha256":digest("[project]\n")}
        ],
        "default_position_encoding":"utf16",
        "index":{"documents":[
            {"relative_path":"a.py","occurrences":[
                {"range":[0,0,2,0],"symbol":"rust-analyzer cargo repo v1 a/","symbol_roles":1},
                {"range":[0,4,9],"symbol":"scip-python python repo v1 a/grade().","symbol_roles":1}]},
            {"relative_path":"b.py","occurrences":[
                {"range":[0,4,9],"symbol":"scip-python python repo v1 b/grade().","symbol_roles":1},
                {"range":[1,4,10],"symbol":"scip-python python repo v1 b/grade().","symbol_roles":8}]},
            {"relative_path":"test.py","occurrences":[
                {"TypedRange":{"SingleLineRange":{"start_character":reference_column,"end_character":reference_column+5}},
                 "symbol":"scip-python python repo v1 a/grade().","symbol_roles":8}]}
        ]}
    })
}

fn save(path: &std::path::Path, value: &Value) {
    std::fs::write(path, serde_json::to_vec(value).unwrap()).unwrap();
}

async fn navigate(dispatcher: &BuiltinToolDispatcher, arguments: Value) -> ToolOutput {
    let outcome = dispatcher
        .execute(ToolExecutionRequest {
            run_id: RunId::new(),
            call: ToolCall {
                id: "navigate".into(),
                name: SEMANTIC_TOOL_NAME.into(),
                arguments,
            },
            effect_context: None,
            cancel: CancellationToken::new(),
        })
        .await
        .unwrap();
    let ToolOutcome::Value(output) = outcome else {
        panic!("navigation must be a read-only value");
    };
    output
}

#[tokio::test]
async fn dispatcher_keeps_semantic_navigation_on_demand_and_revision_bound() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("project");
    std::fs::create_dir(&root).unwrap();
    for (path, text) in [
        ("a.py", SOURCE),
        ("b.py", OTHER),
        ("test.py", CONSUMER),
        ("pyproject.toml", "[project]\n"),
    ] {
        std::fs::write(root.join(path), text).unwrap();
    }
    let workspace = Workspace::open(&root).await.unwrap();
    let dispatcher = BuiltinToolDispatcher::with_config_and_verification_recipes(
        workspace,
        ToolLifecycleConfig::default(),
        VerificationRecipes::default(),
    );
    assert!(
        !dispatcher
            .catalog()
            .iter()
            .any(|row| row.name == SEMANTIC_TOOL_NAME)
    );
    let index = fixture.path().join("scip-sha256-latest.json");
    save(&index, &bundle(CONSUMER, 10));
    let dispatcher = Arc::new(dispatcher.with_semantic_index(index.clone()).unwrap());
    assert!(
        dispatcher
            .catalog()
            .iter()
            .any(|row| row.name == SEMANTIC_TOOL_NAME && row.state == ToolLifecycle::Available)
    );
    assert!(
        !dispatcher
            .specs()
            .iter()
            .any(|spec| spec.name == SEMANTIC_TOOL_NAME)
    );
    dispatcher.load(SEMANTIC_TOOL_NAME).unwrap();
    let spec = dispatcher
        .specs()
        .into_iter()
        .find(|spec| spec.name == SEMANTIC_TOOL_NAME)
        .unwrap();
    agent_contracts::SchemaProfile::compile(&spec.input_schema).unwrap();

    let references =
        json!({"path":"a.py","line":1,"column":5,"base_revision":digest(SOURCE),"op":"references"});
    let definition = json!({"path":"test.py","line":1,"column":10,"base_revision":digest(CONSUMER),"op":"definition"});
    let first = navigate(&dispatcher, references.clone()).await;
    assert!(first.ok, "{first:?}");
    assert_eq!(first.metadata["returned"], 1);
    assert_eq!(
        first.metadata["navigation_metrics"]["parsed_cache_hit"],
        false
    );
    assert!(first.model_content.contains("test.py:1:10 revision="));
    assert!(!first.model_content.contains("b.py:"));
    assert!(
        first
            .native_execution_facts()
            .unwrap()
            .resource_touches()
            .is_empty()
    );
    let found = navigate(&dispatcher, definition.clone()).await;
    assert_eq!(found.metadata["returned"], 1);
    assert_eq!(
        found.metadata["navigation_metrics"]["parsed_cache_hit"],
        true
    );
    assert!(found.model_content.contains("a.py:1:5 revision="));

    let changed = "x = '🚀';  grade()\n";
    std::fs::write(root.join("test.py"), changed).unwrap();
    let stale_origin = navigate(&dispatcher, definition).await;
    assert_eq!(stale_origin.metadata["status"], "stale_source");
    let stale_target = navigate(&dispatcher, references.clone()).await;
    assert_eq!(stale_target.metadata["status"], "stale_index");
    assert!(!stale_target.model_content.contains("test.py:1:10"));
    save(&index, &bundle(changed, 11));
    let refreshed = navigate(&dispatcher, references.clone()).await;
    assert!(refreshed.ok, "{refreshed:?}");
    assert_eq!(
        refreshed.metadata["navigation_metrics"]["parsed_cache_hit"],
        false
    );
    assert!(refreshed.model_content.contains("test.py:1:11 revision="));
    assert_ne!(
        refreshed.metadata["index_revision"],
        first.metadata["index_revision"]
    );

    std::fs::write(root.join("pyproject.toml"), "[other]\n").unwrap();
    assert_eq!(
        navigate(&dispatcher, references.clone()).await.metadata["status"],
        "stale_index"
    );
    std::fs::write(root.join("pyproject.toml"), "[project]\n").unwrap();
    let mut overlapping = bundle(changed, 11);
    overlapping["index"]["documents"][0]["occurrences"]
        .as_array_mut()
        .unwrap()
        .push(json!({"range":[0,4,9],"symbol":"rust-analyzer cargo repo v1 same-range#","symbol_roles":1}));
    save(&index, &overlapping);
    assert_eq!(
        navigate(&dispatcher, references.clone()).await.metadata["status"],
        "ambiguous_symbol"
    );
    let mut invalid = bundle(changed, 11);
    invalid["inputs"][0]["path"] = json!("../outside.py");
    save(&index, &invalid);
    let unavailable = navigate(&dispatcher, references).await;
    assert_eq!(unavailable.metadata["status"], "index_unavailable");
    assert!(unavailable.artifact_ref.is_none());
}

#[tokio::test]
async fn pinned_index_reuses_verified_bytes_and_still_checks_all_sources() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("project");
    std::fs::create_dir(&root).unwrap();
    for (path, text) in [
        ("a.py", SOURCE),
        ("b.py", OTHER),
        ("test.py", CONSUMER),
        ("pyproject.toml", "[project]\n"),
    ] {
        std::fs::write(root.join(path), text).unwrap();
    }
    let expected = serde_json::to_vec(&bundle(CONSUMER, 10)).unwrap();
    let bundle_digest = ContentDigest::sha256_bytes(&expected);
    let index = fixture
        .path()
        .join(format!("scip-sha256-{bundle_digest}.json"));
    let workspace = Workspace::open(&root).await.unwrap();
    let dispatcher = BuiltinToolDispatcher::with_config_and_verification_recipes(
        workspace,
        ToolLifecycleConfig::default(),
        VerificationRecipes::default(),
    )
    .with_semantic_index(index.clone())
    .unwrap();
    dispatcher.load(SEMANTIC_TOOL_NAME).unwrap();
    let query =
        json!({"path":"a.py","line":1,"column":5,"base_revision":digest(SOURCE),"op":"references"});
    std::fs::write(&index, b"{}").unwrap();
    assert_eq!(
        navigate(&dispatcher, query.clone()).await.metadata["status"],
        "index_unavailable"
    );
    std::fs::write(&index, &expected).unwrap();
    let first = navigate(&dispatcher, query.clone()).await;
    assert!(first.ok);
    assert_eq!(
        first.metadata["navigation_metrics"]["pinned_bundle_cache_hit"],
        false
    );
    std::fs::remove_file(&index).unwrap();
    let second = navigate(&dispatcher, query.clone()).await;
    assert!(second.ok);
    assert_eq!(second.model_content, first.model_content);
    assert_eq!(
        second.metadata["navigation_metrics"]["pinned_bundle_cache_hit"],
        true
    );
    assert_eq!(
        second.metadata["navigation_metrics"]["index_read_and_hash_us"],
        0
    );
    let cold_index = index::IndexSource::new(index, &root).unwrap();
    assert!(cold_index.load(&CancellationToken::new()).await.is_err());
    std::fs::write(root.join("pyproject.toml"), "[changed]\n").unwrap();
    assert_eq!(
        navigate(&dispatcher, query).await.metadata["status"],
        "stale_index"
    );
}
