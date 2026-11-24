//! File-byte revalidation must not repeatedly spend its quota on directory snapshots.

use std::sync::Mutex;

use agent_contracts::{
    AgentError, AgentResult, CancellationToken, ResourceFreshness, ResourceVersionOracle, RunId,
    ToolCall, ToolDispatcher, ToolExecutionFacts, ToolExecutionRequest, ToolOutcome, ToolOutput,
};
use agent_runtime::ExecutionState;
use agent_workspace::Workspace;
use serde_json::json;
use tool_runtime::BuiltinToolDispatcher;

struct CountingOracle {
    workspace: Workspace,
    calls: Mutex<Vec<String>>,
    fail_files: bool,
}

#[async_trait::async_trait]
impl ResourceVersionOracle for CountingOracle {
    async fn revision(&self, path: &str) -> AgentResult<Option<String>> {
        self.calls.lock().unwrap().push(path.to_string());
        if self.fail_files {
            return Err(AgentError::Io("controlled file revision failure".into()));
        }
        self.workspace.resource_revision(path).await
    }
}

async fn observe_read(
    dispatcher: &BuiltinToolDispatcher,
    state: &mut ExecutionState,
    run_id: RunId,
    name: &str,
    path: &str,
    round: u64,
) {
    let output = dispatcher
        .execute(ToolExecutionRequest {
            run_id,
            call: ToolCall {
                id: format!("{name}-{round}"),
                name: name.into(),
                arguments: json!({"path": path}),
            },
            effect_context: None,
            cancel: CancellationToken::new(),
        })
        .await
        .unwrap();
    let ToolOutcome::Value(output) = output else {
        panic!("a read-only builtin returns a value");
    };
    assert!(output.ok, "{output:?}");
    state.observe_tool(&output, 1, round);
}

fn observe_unknown_process(state: &mut ExecutionState, round: u64) {
    // Controlled native observation: no child process is launched or replayed.
    let output = ToolOutput {
        call_id: format!("unknown-process-{round}"),
        tool_name: "process.run".into(),
        ok: true,
        summary: "completed opaque process fixture".into(),
        model_content: String::new(),
        artifact_ref: None,
        metadata: json!({"argv": ["opaque"]}),
    }
    .with_native_execution_facts(ToolExecutionFacts::empty().with_mutation_bound(true));
    state.observe_tool(&output, 1, round);
}

#[tokio::test]
async fn directory_snapshots_cannot_starve_file_revalidation_across_rounds() {
    let dir = tempfile::tempdir().unwrap();
    for index in 0..20 {
        std::fs::write(dir.path().join(format!("source{index}.txt")), "source\n").unwrap();
    }
    for index in 0..8 {
        std::fs::create_dir(dir.path().join(format!("dir{index}"))).unwrap();
    }
    let workspace = Workspace::open(dir.path()).await.unwrap();
    let dispatcher = BuiltinToolDispatcher::new(workspace.clone()).unwrap();
    let run_id = RunId::new();
    let mut state = ExecutionState::default();
    for index in 0..20 {
        observe_read(
            &dispatcher,
            &mut state,
            run_id,
            "fs.read",
            &format!("source{index}.txt"),
            index + 1,
        )
        .await;
    }
    for index in 0..8 {
        observe_read(
            &dispatcher,
            &mut state,
            run_id,
            "fs.list",
            &format!("dir{index}"),
            index + 21,
        )
        .await;
    }
    observe_unknown_process(&mut state, 29);
    assert!(state.view().checked_files.is_empty());
    let oracle = CountingOracle {
        workspace,
        calls: Mutex::new(Vec::new()),
        fail_files: false,
    };
    let mut call_counts = Vec::new();
    for _ in 0..4 {
        oracle.calls.lock().unwrap().clear();
        state.revalidate(&oracle, "continue implementation").await;
        let calls = oracle.calls.lock().unwrap();
        assert!(
            calls.len() <= 8,
            "the existing per-round bound stays intact"
        );
        assert!(
            calls.iter().all(|path| path.starts_with("source")),
            "a file-only identity oracle cannot certify directory snapshots: {calls:?}"
        );
        call_counts.push(calls.len());
    }
    assert_eq!(call_counts, [8, 8, 4, 0]);
    for index in 0..20 {
        assert_eq!(
            state
                .fact_for(&format!("source{index}.txt"))
                .unwrap()
                .freshness,
            ResourceFreshness::Fresh
        );
    }
    for index in 0..8 {
        assert_eq!(
            state.fact_for(&format!("dir{index}")).unwrap().freshness,
            ResourceFreshness::NeedsRevalidation,
            "historical listing facts stay uncertain until a fresh listing"
        );
    }
}

#[tokio::test]
async fn a_directory_replaced_by_a_file_needs_a_fresh_file_observation() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("target")).unwrap();
    let workspace = Workspace::open(dir.path()).await.unwrap();
    let dispatcher = BuiltinToolDispatcher::new(workspace.clone()).unwrap();
    let run_id = RunId::new();
    let mut state = ExecutionState::default();
    observe_read(&dispatcher, &mut state, run_id, "fs.list", "target", 1).await;
    observe_unknown_process(&mut state, 2);
    std::fs::remove_dir(dir.path().join("target")).unwrap();
    std::fs::write(dir.path().join("target"), "new file\n").unwrap();
    let oracle = CountingOracle {
        workspace,
        calls: Mutex::new(Vec::new()),
        fail_files: false,
    };
    state.revalidate(&oracle, "target").await;
    assert!(oracle.calls.lock().unwrap().is_empty());
    assert_eq!(
        state.fact_for("target").unwrap().freshness,
        ResourceFreshness::NeedsRevalidation,
        "a file hash cannot certify an old directory-listing identity"
    );
    observe_read(&dispatcher, &mut state, run_id, "fs.read", "target", 3).await;
    let digest = state.fact_for("target").unwrap().digest.clone();
    observe_unknown_process(&mut state, 4);
    state.revalidate(&oracle, "target").await;
    assert_eq!(*oracle.calls.lock().unwrap(), ["target"]);
    assert_eq!(state.fact_for("target").unwrap().digest, digest);
    assert_eq!(
        state.fact_for("target").unwrap().freshness,
        ResourceFreshness::Fresh
    );
}

#[tokio::test]
async fn file_oracle_failure_stays_pending_without_promoting_uncertainty() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("source.txt"), "source\n").unwrap();
    let workspace = Workspace::open(dir.path()).await.unwrap();
    let dispatcher = BuiltinToolDispatcher::new(workspace.clone()).unwrap();
    let run_id = RunId::new();
    let mut state = ExecutionState::default();
    observe_read(&dispatcher, &mut state, run_id, "fs.read", "source.txt", 1).await;
    let digest = state.fact_for("source.txt").unwrap().digest.clone();
    observe_unknown_process(&mut state, 2);
    let oracle = CountingOracle {
        workspace,
        calls: Mutex::new(Vec::new()),
        fail_files: true,
    };
    state.revalidate(&oracle, "source.txt").await;
    assert_eq!(state.fact_for("source.txt").unwrap().digest, digest);
    assert_eq!(
        state.fact_for("source.txt").unwrap().freshness,
        ResourceFreshness::NeedsRevalidation
    );
    assert!(state.view().checked_files.is_empty());
}

#[tokio::test]
async fn changed_and_missing_files_keep_the_existing_revalidation_semantics() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("changed.txt"), "before\n").unwrap();
    std::fs::write(dir.path().join("missing.txt"), "before\n").unwrap();
    let workspace = Workspace::open(dir.path()).await.unwrap();
    let dispatcher = BuiltinToolDispatcher::new(workspace.clone()).unwrap();
    let run_id = RunId::new();
    let mut state = ExecutionState::default();
    observe_read(&dispatcher, &mut state, run_id, "fs.read", "changed.txt", 1).await;
    observe_read(&dispatcher, &mut state, run_id, "fs.read", "missing.txt", 2).await;
    let old_digest = state.fact_for("changed.txt").unwrap().digest.clone();
    observe_unknown_process(&mut state, 3);
    std::fs::write(dir.path().join("changed.txt"), "after\n").unwrap();
    std::fs::remove_file(dir.path().join("missing.txt")).unwrap();
    let oracle = CountingOracle {
        workspace,
        calls: Mutex::new(Vec::new()),
        fail_files: false,
    };
    state.revalidate(&oracle, "continue implementation").await;
    assert_ne!(state.fact_for("changed.txt").unwrap().digest, old_digest);
    assert_eq!(
        state.fact_for("changed.txt").unwrap().freshness,
        ResourceFreshness::Fresh
    );
    assert_eq!(
        state.fact_for("missing.txt").unwrap().freshness,
        ResourceFreshness::Missing
    );
    assert!(
        state
            .view()
            .checked_files
            .iter()
            .all(|path| !path.starts_with("missing.txt@"))
    );
}
