//! Real Git -> Core -> Runtime prompt advice -> explicit post-repair check.
//! Fixture-only environment repair, with no provider or application effects.
use agent_contracts::{
    AgentResult, ContextEngine, ModelCapabilities, ModelOutput, ModelRequest, ModelTransport,
    RuntimeEvent, ToolCall,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{ModuleHost, RuntimeInstance, RuntimeServices};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::json;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct GitRecoveryModel {
    root: PathBuf,
    requests: Mutex<Vec<ModelRequest>>,
    repair_repository: bool,
}

#[async_trait::async_trait]
impl ModelTransport for GitRecoveryModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }

    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let mut requests = self.requests.lock().unwrap();
        let round = requests.len();
        let feedback = request
            .messages
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if round > 0 {
            assert!(
                feedback.contains("repository_unavailable"),
                "trusted failure feedback was lost"
            );
            assert!(feedback.contains("repository_environment_changed"));
        }
        if round == 6 {
            assert!(feedback.contains("execution_recovery_advice"), "{feedback}");
            assert!(
                feedback.contains("inspect_source_with_fs_tools_or_correct_repository_environment"),
                "{feedback}"
            );
            assert!(
                feedback.contains("\"attempts\":3"),
                "interleaved reads erased repetition: {feedback}"
            );
            assert!(
                !self.root.join(".git").exists(),
                "production advice must not initialize Git"
            );
            assert!(feedback.contains("unavailable_prerequisites"), "{feedback}");
            assert!(
                feedback.contains("\"adds_task_requirement\":false"),
                "{feedback}"
            );
            assert!(
                feedback.contains("do not repeat an unchanged unavailable check"),
                "{feedback}"
            );
            // Simulate an operator changing the external task environment.
            // The production tool did not execute this and cannot do so.
            if self.repair_repository {
                let repaired = std::process::Command::new("git")
                    .args(["init", "--quiet"])
                    .current_dir(&self.root)
                    .output()
                    .unwrap();
                assert!(repaired.status.success());
            }
        }
        if round == 7 {
            assert!(feedback.contains("source0.txt"));
        }
        requests.push(request);
        Ok(if round < 7 && (self.repair_repository || round < 6) {
            let (name, arguments) = if round.is_multiple_of(2) {
                ("git.status", json!({}))
            } else {
                (
                    "fs.read",
                    json!({"path":format!("source{}.txt", round / 2)}),
                )
            };
            ModelOutput {
                content: String::new(),
                tool_calls: vec![ToolCall {
                    id: format!("git-recovery-{round}"),
                    name: name.into(),
                    arguments,
                }],
                usage: Default::default(),
                response_state: None,
            }
        } else {
            ModelOutput {
                content: "offline fixture finished".into(),
                tool_calls: Vec::new(),
                usage: Default::default(),
                response_state: None,
            }
        })
    }
}

async fn run_git_fixture(repair_repository: bool) {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..3 {
        std::fs::write(
            dir.path().join(format!("source{i}.txt")),
            format!("source {i}\n"),
        )
        .unwrap();
    }
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let dispatcher =
        Arc::new(tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap());
    let context = Arc::new(SimpleContextEngine::new(SimpleContextConfig::default()));
    let model = Arc::new(GitRecoveryModel {
        root: dir.path().to_owned(),
        requests: Mutex::new(Vec::new()),
        repair_repository,
    });
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig::default(),
        context.clone(),
        model.clone(),
        dispatcher,
        Arc::new(PolicyApprovalGate::read_only()),
        Some(Arc::new(
            agent_storage::FileEventJournal::open(workspace.state_dir().join("traces"))
                .await
                .unwrap(),
        )),
        agent_runtime::AuthorityRecoveryServices::new(
            Arc::new(
                agent_storage::FileOperationJournal::open(
                    workspace.state_dir().join("operations.jsonl"),
                )
                .unwrap()
                .0,
            ),
            None,
        ),
    )
    .unwrap()
    .with_artifact_workspace(workspace);
    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let instance = RuntimeInstance::spawn(host, services);
    instance.start().await.unwrap();
    let mut events = instance.handle().subscribe();
    instance
        .handle()
        .set_focus("Inspect source files and the Git working state".into())
        .await
        .unwrap();
    instance
        .handle()
        .user_message("inspect the source and report the actual Git state".into())
        .await
        .unwrap();
    let mut outputs = Vec::new();
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::ToolFinished { output, .. } => outputs.push(output),
                RuntimeEvent::TurnCompleted => break,
                RuntimeEvent::TurnFailed { .. } => panic!("offline fixture failed"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        outputs.len(),
        if repair_repository { 7 } else { 6 },
        "only explicitly proposed calls execute"
    );
    let git: Vec<_> = outputs
        .iter()
        .filter(|out| out.tool_name == "git.status")
        .collect();
    assert_eq!(git.len(), if repair_repository { 4 } else { 3 });
    assert!(git.iter().take(3).all(|out| !out.ok
        && out.failure_class() == Some(agent_contracts::ToolFailureClass::ProcessExit)));
    if repair_repository {
        assert!(
            git[3].ok,
            "the explicit same check must discover the repaired environment"
        );
    }
    let checkpoint = instance.checkpoint().await.unwrap();
    assert!(checkpoint.current_task_id.is_some());
    assert_eq!(checkpoint.tasks.tasks.len(), 1);
    let failures = &checkpoint.tasks.tasks[0].resume.failed_commands;
    if repair_repository {
        assert!(failures.is_empty());
    } else {
        assert_eq!(
            failures.len(),
            1,
            "using alternatives cannot silently settle Git evidence"
        );
        assert_eq!(failures[0].attempts, 3);
        assert!(failures[0].git_repository_unavailable);
        assert!(!dir.path().join(".git").exists());
    }
    assert!(
        checkpoint.tasks.completed.is_empty(),
        "ordinary final is not persistent closure"
    );
    instance.shutdown().await.unwrap();
    context.gc().await.unwrap();
    assert!(
        context
            .checkpoint()
            .await
            .unwrap()
            .to_string()
            .contains("repository_unavailable")
    );
    for i in 0..3 {
        assert_eq!(
            std::fs::read_to_string(dir.path().join(format!("source{i}.txt"))).unwrap(),
            format!("source {i}\n")
        );
    }
    assert_eq!(
        model.requests.lock().unwrap().len(),
        if repair_repository { 8 } else { 7 }
    );
}

#[tokio::test]
async fn repeated_git_failure_survives_new_reads_and_recovers_only_on_explicit_same_check() {
    run_git_fixture(true).await;
}

#[tokio::test]
async fn unavailable_git_can_be_reported_without_extra_retries_or_erasing_evidence() {
    run_git_fixture(false).await;
}
