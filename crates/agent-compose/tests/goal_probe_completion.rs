//! Current host goal proof, real failed probe and real persistent completion.
use agent_compose::{ComposeConfig, HostToolPolicyRegistry, compose};
use agent_contracts::*;
use agent_core::PolicyApprovalGate;
use agent_runtime::{
    AcceptanceCriterion, AnchorPatch, AutonomousExecutionPolicy, TaskCompletionPolicy,
};
use agent_workspace::{Workspace, WorkspaceOutputBroker};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::json;
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

struct Model {
    round: AtomicUsize,
    probe: Vec<String>,
}
#[async_trait::async_trait]
impl ModelTransport for Model {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            tool_calls: true,
            context_window: Some(32000),
            max_output_tokens: 1024,
            ..Default::default()
        }
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let round = self.round.fetch_add(1, Ordering::SeqCst);
        let (name, args) = match round {
            0 => (
                "process.run",
                json!({"argv":self.probe,"inherit_env":false}),
            ),
            1 => (
                "fs.write",
                json!({"path":"goal.txt","content":"verified goal\n"}),
            ),
            2 => ("verify.run", json!({"recipe_id":"goal.exact"})),
            _ => {
                let text = request
                    .messages
                    .iter()
                    .map(|m| m.content.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                let start = text
                    .rfind("artifact://v1/")
                    .expect("actual verifier retained an artifact");
                let reference = text[start..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || ":/_-".contains(*c))
                    .collect::<String>();
                (
                    "task.complete",
                    json!({"summary":"The declared goal is verified; old exited probe remains in history.","artifacts":[reference],"verification_refs":[reference],"final_output_ref":reference}),
                )
            }
        };
        Ok(ModelOutput {
            tool_calls: vec![ToolCall {
                id: format!("step-{round}"),
                name: name.into(),
                arguments: args,
            }],
            content: String::new(),
            usage: Default::default(),
            response_state: None,
        })
    }
}

#[tokio::test]
async fn current_exact_goal_proof_can_retain_native_exited_probe_history_only_under_host_opt_in() {
    for enabled in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let python = tool_runtime::resolve_python_interpreter(&[]).unwrap();
        let probe =
            python.command_argv(["-B".to_owned(), "-c".into(), "raise SystemExit(3)".into()]);
        let checker=python.command_argv(["-B".to_owned(),"-c".into(),"from pathlib import Path; assert Path('goal.txt').read_text()=='verified goal\\n'; print('GOAL_OK')".to_owned()]);
        let recipe = tool_runtime::VerificationRecipe::new(
            "goal.exact",
            "Read the actual goal artifact",
            "v1",
            checker,
        )
        .unwrap()
        .with_exact_current_world_reuse()
        .with_exact_inputs(vec!["goal.txt".into()])
        .unwrap()
        .with_coverage_domain("goal-current")
        .unwrap();
        let recipes = Arc::new(
            tool_runtime::VerificationRecipes::new(vec![recipe])
                .unwrap()
                .with_domains(vec![tool_runtime::VerificationCoverageDomain {
                    domain_id: "goal-current".into(),
                    declaration_revision: 1,
                    members: vec!["goal.exact".into()],
                }])
                .unwrap(),
        );
        let tools = Arc::new(
            tool_runtime::BuiltinToolDispatcher::with_config_and_verification_recipes(
                workspace.clone(),
                Default::default(),
                (*recipes).clone(),
            ),
        );
        for tool in ["process.run", "fs.write", "verify.run", "task.complete"] {
            tools.load(tool).unwrap();
        }
        let mut config = ComposeConfig::product_baseline(
            workspace.clone(),
            Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
            Arc::new(Model {
                round: AtomicUsize::new(0),
                probe,
            }),
            Arc::new(PolicyApprovalGate::permissive()),
            tools,
        );
        config.capability_aware = false;
        config.host_death_watchdog = false;
        config.max_tool_rounds = Some(8);
        config.host_policies = Some(Arc::new(
            HostToolPolicyRegistry::with_builtins_and_verification(&recipes).unwrap(),
        ));
        config.verification_recipes = Some(recipes.clone());
        config.project_proof_refresh = true;
        config.artifact_store = Some(Arc::new(workspace.clone()));
        config.output_broker = Some(Arc::new(WorkspaceOutputBroker::new(Arc::new(workspace))));
        let runtime = compose(config).await.unwrap();
        runtime.instance.start().await.unwrap();
        runtime
            .handle()
            .enable_autonomous_execution_until_verified_completion(AutonomousExecutionPolicy {
                max_final_reviews: 2,
                max_duration_ms: 60000,
            })
            .await
            .unwrap();
        runtime
            .handle()
            .configure_settled_probe_completion(enabled)
            .await
            .unwrap();
        runtime
            .handle()
            .set_focus("Publish the verified goal file".into())
            .await
            .unwrap();
        let task = runtime.handle().list_tasks().await.unwrap()[0].id;
        runtime
            .handle()
            .patch_task_anchor(
                task,
                0,
                AnchorPatch {
                    completion_policy: Some(TaskCompletionPolicy::EvidenceRequired),
                    acceptance_criteria: Some(vec![AcceptanceCriterion::declared(
                        "The actual goal file is correct",
                        recipes.coverage_declaration("goal-current").unwrap(),
                    )]),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let mut events = runtime.subscribe();
        runtime
            .handle()
            .user_message(
                "Complete the declared file after inspecting one obsolete exited probe.".into(),
            )
            .await
            .unwrap();
        let rows = tokio::time::timeout(Duration::from_secs(30), async {
            let mut rows = Vec::new();
            loop {
                let event = events.recv().await.unwrap().event;
                let terminal = matches!(
                    event,
                    RuntimeEvent::TurnCompleted | RuntimeEvent::TurnFailed { .. }
                );
                rows.push(event);
                if terminal {
                    break rows;
                }
            }
        })
        .await
        .unwrap();
        // TurnCompleted precedes the separate durable task-completion
        // transaction. Observe the public idle gate before reading its
        // checkpoint, just as the product session does.
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let status = runtime.handle().status_snapshot().await.unwrap();
                if !matches!(
                    status.continue_readiness.reason,
                    agent_runtime::ContinueReason::CleanupInFlight
                        | agent_runtime::ContinueReason::TurnRunning
                ) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the completion transaction must settle");
        let checkpoint = runtime.checkpoint().await.unwrap();
        assert_eq!(
            checkpoint
                .tasks
                .completed
                .iter()
                .any(|record| record.task_id == task),
            enabled,
            "enabled={enabled}; {rows:?}"
        );
        let retained = checkpoint
            .tasks
            .tasks
            .iter()
            .find(|row| row.id == task)
            .unwrap();
        assert_eq!(retained.resume.failed_commands.len(), 1);
        assert!(retained.resume.failed_commands[0].native_completed_process);
        assert!(
            retained.resume.failed_commands[0]
                .native_observation_digest
                .is_some()
        );
        if enabled {
            runtime.instance.restore(checkpoint).await.unwrap();
            assert_eq!(
                runtime.handle().list_tasks().await.unwrap()[0].status,
                agent_runtime::TaskStatus::Completed
            );
        }
        runtime.shutdown().await.unwrap();
    }
}
