//! Independent check: a failed optional read does not remove operator closure
//! authority. This is an offline real Git/Core/Runtime fixture, not acceptance.
use agent_contracts::{
    AgentResult, ModelCapabilities, ModelOutput, ModelRequest, ModelTransport, RuntimeEvent,
    TaskId, ToolCall,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{ModuleHost, RuntimeInstance, RuntimeServices};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;

struct OptionalGitModel(AtomicUsize);
#[async_trait::async_trait]
impl ModelTransport for OptionalGitModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let round = self.0.fetch_add(1, Ordering::SeqCst);
        let feedback = request
            .messages
            .iter()
            .map(|row| row.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if round == 1 {
            assert!(feedback.contains("repository_unavailable"));
        }
        if round == 2 {
            assert!(feedback.contains("SOURCE_BODY"));
        }
        let calls = match round {
            0 => vec![ToolCall {
                id: "optional-git".into(),
                name: "git.status".into(),
                arguments: json!({}),
            }],
            1 => vec![ToolCall {
                id: "source-read".into(),
                name: "fs.read".into(),
                arguments: json!({"path":"source.txt"}),
            }],
            _ => Vec::new(),
        };
        Ok(ModelOutput {
            content: if round >= 2 {
                "source inspected; Git is unavailable and optional".into()
            } else {
                String::new()
            },
            tool_calls: calls,
            usage: Default::default(),
            response_state: None,
        })
    }
}

#[tokio::test]
async fn isolated_optional_git_failure_retains_evidence_but_operator_can_close_unverified() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("source.txt"), "SOURCE_BODY\n").unwrap();
    let git_init = std::process::Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(&source)
        .output()
        .unwrap();
    assert!(git_init.status.success());
    let task_id = TaskId::new();
    let workspace = Arc::new(
        agent_workspace::Workspace::prepare_task_isolation(
            &source,
            &dir.path().join("pool"),
            task_id,
            Default::default(),
        )
        .await
        .unwrap(),
    );
    assert!(
        !workspace.root().join(".git").exists(),
        "the copied task excludes source repository metadata"
    );
    let model = Arc::new(OptionalGitModel(AtomicUsize::new(0)));
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig::default(),
        Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
        model.clone(),
        Arc::new(tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap()),
        Arc::new(PolicyApprovalGate::read_only()),
        Some(Arc::new(
            agent_storage::FileEventJournal::open(workspace.state_dir().join("traces"))
                .await
                .unwrap(),
        )),
        agent_runtime::AuthorityRecoveryServices::new(
            Arc::new(
                agent_storage::FileOperationJournal::open(
                    workspace.state_dir().join("authority/operations.jsonl"),
                )
                .unwrap()
                .0,
            ),
            None,
        ),
    )
    .unwrap()
    .with_artifact_workspace(workspace.clone())
    .with_task_workspace(workspace.clone())
    .unwrap();
    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let instance = RuntimeInstance::spawn(host, services);
    instance.start().await.unwrap();
    let mut events = instance.handle().subscribe();
    instance
        .handle()
        .set_focus("Read source.txt and report its contents".into())
        .await
        .unwrap();
    instance
        .handle()
        .user_message("Read source.txt; Git history is not required".into())
        .await
        .unwrap();
    let mut outputs = Vec::new();
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::ToolFinished { output, .. } => outputs.push(output),
                RuntimeEvent::TurnCompleted => break,
                RuntimeEvent::TurnFailed { .. } => panic!("fixture failed"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(outputs.len(), 2);
    assert!(!outputs[0].ok && outputs[1].ok);
    let before = instance.checkpoint().await.unwrap();
    assert_eq!(before.current_task_id, Some(task_id));
    assert!(
        before.tasks.completed.is_empty(),
        "ordinary final is not persistent completion"
    );
    assert_eq!(
        before.tasks.tasks[0].resume.failed_commands.len(),
        1,
        "source reading does not silently erase the Git incident"
    );
    assert_eq!(
        before.tasks.tasks[0].resume.failed_commands[0].tool_name,
        "git.status"
    );

    instance
        .handle()
        .complete_current_task("operator reviewed source; optional Git check unavailable".into())
        .await
        .expect("explicit operator closure must be available when commit is safe");
    let after = instance.checkpoint().await.unwrap();
    assert!(after.current_task_id.is_none());
    assert_eq!(after.tasks.completed.len(), 1);
    let completion = &after.tasks.completed[0];
    assert_eq!(completion.task_id, task_id);
    assert_eq!(
        completion.disposition,
        agent_runtime::task::CompletionDisposition::OperatorOverride
    );
    assert_eq!(
        completion.verification_status,
        agent_runtime::task::CompletionVerificationStatus::Unverified
    );
    assert!(
        completion.unmet_reasons.iter().any(|reason| matches!(
            reason,
            agent_runtime::task::CompletionBlocker::FailedCommands { remaining: 1 }
        )),
        "failure remains visible in the operator override record: {completion:?}"
    );
    assert!(
        !workspace.root().join(".git").exists(),
        "no Git initialization was used to unblock closure"
    );
    assert_eq!(
        std::fs::read_to_string(source.join("source.txt")).unwrap(),
        "SOURCE_BODY\n"
    );
    assert_eq!(
        model.0.load(Ordering::SeqCst),
        3,
        "operator closure did not start another inference"
    );
    after.validate().unwrap();
    instance.restore(after.clone()).await.unwrap();
    let restored = instance.checkpoint().await.unwrap();
    assert_eq!(
        restored.tasks.completed, after.tasks.completed,
        "terminal evidence and override reasons survive validated restore"
    );
    instance.shutdown().await.unwrap();
}
