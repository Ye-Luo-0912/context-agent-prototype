use super::*;
use agent_contracts::{
    AgentResult, ModelCapabilities, ModelOutput, ModelRole, RuntimeEvent, ToolCall,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Mutex};

const QUESTION: &str = "What is the routing condition?";
const PRIVATE: &str = "Parent-only context.";
const SOURCE: &str = "routes.txt";

struct Probe {
    requests: Mutex<Vec<ModelRequest>>,
    proposal: Option<Value>,
    scenario: Scenario,
    source: std::path::PathBuf,
}

#[derive(Clone, Copy, PartialEq)]
enum Scenario {
    Normal,
    LateEdit,
    Late,
    Mixed,
    MoreReads,
    OutOfForwards,
    TightInput,
    TightOutput,
    UnknownUsage,
    Unavailable,
    Room,
}

fn call(id: &str, name: &str, arguments: Value) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: name.into(),
        arguments,
    }
}

#[async_trait::async_trait]
impl ModelTransport for Probe {
    fn cumulative_budget_feedback(&self) -> Option<agent_contracts::CumulativeBudgetFeedback> {
        use Scenario::*;
        match self.scenario {
            Normal | Late | Mixed | MoreReads | LateEdit => return None,
            Unavailable => {
                return Some(agent_contracts::CumulativeBudgetFeedback {
                    state: agent_contracts::CumulativeBudgetState::Unavailable,
                    snapshot: None,
                });
            }
            _ => {}
        }
        let used = self.requests.lock().unwrap().len();
        let unknown = usize::from(self.scenario == UnknownUsage && used > 0);
        Some(serde_json::from_value(json!({"state":"current","snapshot":{
            "schema":agent_contracts::CUMULATIVE_BUDGET_SCHEMA,"scope":"a".repeat(32),"sequence":used+1,
            "request_limit":if self.scenario==OutOfForwards {2}else{12},"requests_used":used,
            "input_limit":if self.scenario==TightInput {5000}else{100_000},
            "output_limit":if self.scenario==TightOutput {1600}else{16_000},
            "input_committed":used*100,"output_committed":used*10,
            "input_reserved":100*unknown,"output_reserved":10*unknown,
            "unknown_input_reserved":100*unknown,"unknown_output_reserved":10*unknown,
            "unknown_requests":unknown,"input_reservation_overhead_bytes":512,
            "observed_input_reservation_peak":3000,"observed_output_reservation_peak":1024,
            "admission_closed":false
        }})).unwrap())
    }

    fn closeout_request_body_bytes(&self, request: &ModelRequest) -> Option<usize> {
        Some(if request.tools.iter().any(|t| t.name == "research.read") {
            1000
        } else {
            3000
        })
    }

    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            tool_calls: true,
            max_output_tokens: 1024,
            context_window: Some(32_000),
            ..Default::default()
        }
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let child = request.metadata["research_round"].as_u64();
        let mut requests = self.requests.lock().unwrap();
        let index = requests.len();
        requests.push(request);
        let (content, tool_calls) = match child {
            None if index == 3 && self.scenario == Scenario::LateEdit => {
                std::fs::write(&self.source, "UPDATED_EVIDENCE\n").unwrap();
                ("Obsolete child-based answer.", vec![])
            }
            None if index == 4 && self.scenario == Scenario::LateEdit => {
                ("", vec![call("recover", "fs.read", json!({"path":SOURCE}))])
            }
            Some(1) => (
                "",
                vec![
                    call(
                        "local",
                        "research.read",
                        json!({"path":SOURCE,"start_line":1}),
                    ),
                    call(
                        "beyond",
                        "research.read",
                        json!({"path":"other.txt","start_line":1}),
                    ),
                ],
            ),
            Some(2) if self.scenario == Scenario::MoreReads => (
                "",
                vec![call(
                    "again",
                    "research.read",
                    json!({"path":SOURCE,"start_line":1}),
                )],
            ),
            Some(_) => ("Route only for the EU site (routes.txt line 1).", vec![]),
            None if index == 0 && self.scenario == Scenario::Late => (
                "",
                vec![call("initial", "fs.read", json!({"path":"other.txt"}))],
            ),
            None if index == usize::from(self.scenario == Scenario::Late)
                && self.proposal.is_some() =>
            {
                let mut calls = vec![call(
                    "delegate",
                    "research.request",
                    self.proposal.clone().unwrap(),
                )];
                if self.scenario == Scenario::Mixed {
                    calls.push(call("sibling", "fs.read", json!({"path":"other.txt"})));
                }
                ("", calls)
            }
            _ => ("Parent answer.", vec![]),
        };
        Ok(ModelOutput {
            content: content.into(),
            tool_calls,
            usage: Default::default(),
            response_state: None,
        })
    }
}

fn features() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("FOCUS_AGENT_RESEARCH_MODE".into(), "sequential".into()),
        (
            "FOCUS_AGENT_RESEARCH_PATHS".into(),
            json!([SOURCE, "other.txt"]).to_string(),
        ),
        ("FOCUS_AGENT_RESEARCH_DISPATCH".into(), "model".into()),
    ])
}

async fn exercise(proposal: Option<Value>, limit: usize) -> (Vec<ModelRequest>, Vec<RuntimeEvent>) {
    run(proposal, limit, Scenario::Normal).await
}

async fn run(
    proposal: Option<Value>,
    limit: usize,
    scenario: Scenario,
) -> (Vec<ModelRequest>, Vec<RuntimeEvent>) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(SOURCE), "EU_SITE_EVIDENCE\n").unwrap();
    std::fs::write(dir.path().join("other.txt"), "EXCLUDED_CONTENT\n").unwrap();
    let workspace = Workspace::open(dir.path()).await.unwrap();
    let mut config = compose_config(workspace, None, false);
    config.artifact_store = Some(Arc::new(config.workspace.clone()));
    let flags = features();
    config.base_tools = Arc::new(
        native_services::install_from_environment(
            BuiltinToolDispatcher::new(config.workspace.clone()).unwrap(),
            SessionEnvironment::new(&flags),
        )
        .unwrap(),
    );
    let probe = Arc::new(Probe {
        requests: Default::default(),
        proposal,
        scenario,
        source: dir.path().join(SOURCE),
    });
    config.model = probe.clone();
    config.max_tool_rounds = Some(limit);
    let runtime = compose_with_prompt_layout_features(config, Default::default(), &flags)
        .await
        .unwrap();
    runtime.instance.start().await.unwrap();
    let mut rx = runtime.subscribe();
    runtime.handle().user_message(PRIVATE.into()).await.unwrap();
    let events = tokio::time::timeout(std::time::Duration::from_secs(12), async {
        let mut seen = vec![];
        loop {
            let e = rx.recv().await.unwrap().event;
            assert!(
                !matches!(
                    e,
                    RuntimeEvent::RecoveryRequired | RuntimeEvent::TurnFailed { .. }
                ),
                "{e:?}"
            );
            if matches!(e, RuntimeEvent::TurnCompleted) {
                break;
            }
            seen.push(e);
        }
        seen
    })
    .await
    .unwrap();
    runtime.shutdown().await.unwrap();
    let requests = std::mem::take(&mut *probe.requests.lock().unwrap());
    (requests, events)
}

fn proposal() -> Value {
    json!({"question":QUESTION,"paths":[SOURCE],"max_decisions":3})
}

#[tokio::test]
async fn recheck_new_findings_while_parent_is_answering() {
    let (reqs, events) = run(Some(proposal()), 8, Scenario::LateEdit).await;
    assert_eq!(reqs.len(), 6);
    assert!(
        reqs[3]
            .messages
            .iter()
            .any(|m| m.content.contains("EU site"))
    );
    assert!(
        reqs[4]
            .messages
            .iter()
            .any(|m| m.content.contains("confirm the contents of") && m.content.contains(SOURCE))
    );
    assert!(
        reqs[5]
            .messages
            .iter()
            .any(|m| m.content.contains("UPDATED_EVIDENCE"))
    );
    assert!(events.iter().all(
        |e| !matches!(e,RuntimeEvent::AssistantMessage{content} if content.contains("Obsolete"))
    ));
}

#[tokio::test]
async fn parent_can_skip_or_delegate_a_strict_subset() {
    let (solo, _) = exercise(None, 8).await;
    assert_eq!(solo.len(), 1);
    assert!(solo[0].tools.iter().any(|t| t.name == "research.request"));
    assert!(solo[0].messages.iter().any(|m| m.role == ModelRole::User
        && m.name.as_deref() == Some("research_scope")
        && m.content.contains("other.txt")));
    let (requests, events) = exercise(Some(proposal()), 8).await;
    assert_eq!(requests.len(), 4, "{events:?}");
    assert_eq!(json!(requests[0].tools), json!(solo[0].tools));
    for req in &requests[1..3] {
        assert_eq!(req.tools.len(), 1);
        assert_eq!(req.tools[0].name, "research.read");
        assert!(
            req.messages
                .iter()
                .any(|m| m.role == ModelRole::User && m.content.contains(QUESTION))
        );
        assert!(
            req.messages
                .iter()
                .all(|m| !m.content.contains(PRIVATE) && !m.content.contains("EXCLUDED_CONTENT"))
        );
    }
    assert!(
        !requests[1]
            .messages
            .iter()
            .any(|m| m.content.contains("other.txt"))
    );
    assert!(
        requests[2]
            .messages
            .iter()
            .any(|m| m.content.contains("EU_SITE_EVIDENCE"))
    );
    assert!(
        requests[3]
            .messages
            .iter()
            .any(|m| m.role == ModelRole::User
                && m.content.contains("READ-ONLY RESEARCH HANDOFF")
                && m.content.contains("EU site"))
    );
    assert!(
        events.iter().any(
            |e| matches!(e,RuntimeEvent::AssistantMessage{content} if content=="Parent answer.")
        )
    );
}

#[tokio::test]
async fn decline_unlisted_paths_mixed_batches_and_last_decisions() {
    for (args, mode, reason) in [
        (
            json!({"question":QUESTION,"paths":["not-approved.txt"]}),
            Scenario::Normal,
            "outside_research_scope",
        ),
        (proposal(), Scenario::Mixed, "call_research_alone"),
    ] {
        let (reqs, events) = run(Some(args), 8, mode).await;
        assert_eq!(reqs.len(), 2);
        assert!(events.iter().any(|e|matches!(e,RuntimeEvent::ToolFinished{output,..} if output.call_id=="delegate" && !output.ok && output.metadata["reason"]==reason)));
        assert!(reqs.iter().all(|r| r.metadata["research_round"].is_null()));
    }
    let (limited, _) = exercise(None, 3).await;
    assert!(
        !limited[0]
            .tools
            .iter()
            .any(|t| t.name == "research.request")
    );
    assert!(
        limited[0]
            .messages
            .iter()
            .all(|m| m.name.as_deref() != Some("research_scope"))
    );
}

#[tokio::test]
async fn late_request_does_not_copy_prior_reads_or_reoffer_itself() {
    let (reqs, _) = run(Some(proposal()), 8, Scenario::Late).await;
    assert_eq!(reqs.len(), 5);
    assert!(
        reqs[1]
            .messages
            .iter()
            .any(|m| m.content.contains("EXCLUDED_CONTENT"))
    );
    assert!(
        reqs[2]
            .messages
            .iter()
            .all(|m| !m.content.contains("EXCLUDED_CONTENT"))
    );
    assert!(reqs[4].tools.iter().all(|t| t.name != "research.request"));
    assert!(
        reqs[4]
            .messages
            .iter()
            .any(|m| m.content.contains("EU site"))
    );
}

#[tokio::test]
async fn a_child_at_the_requested_limit_yields_checked_coverage_only() {
    let mut args = proposal();
    args["max_decisions"] = json!(2);
    let (reqs, events) = run(Some(args), 8, Scenario::MoreReads).await;
    assert_eq!(reqs.len(), 4);
    for (req, remaining) in reqs[1..3].iter().zip([2, 1]) {
        let note = req
            .messages
            .iter()
            .find(|m| m.name.as_deref() == Some("research_budget"))
            .unwrap();
        assert_eq!(note.role, ModelRole::User);
        assert_eq!(
            serde_json::from_str::<Value>(&note.content).unwrap()["decisions_left_including_this"],
            remaining
        );
    }
    assert!(events.iter().any(|e| matches!(
        e,
        RuntimeEvent::ResearchStopped {
            reason: agent_contracts::ResearchStopReason::ChildDecisionLimit,
            child_decisions: 2,
            ..
        }
    )));
    assert!(
        reqs[3]
            .messages
            .iter()
            .any(|m| m.content.contains("child_decision_limit")
                && m.content.contains(SOURCE)
                && m.content.contains(QUESTION))
    );
    assert!(
        reqs[3]
            .messages
            .iter()
            .all(|m| !m.content.contains("EU site"))
    );
}

#[tokio::test]
async fn reserve_the_final_parent_dispatch_with_current_metering() {
    use Scenario::*;
    for case in [
        OutOfForwards,
        TightInput,
        TightOutput,
        UnknownUsage,
        Unavailable,
    ] {
        let (reqs, events) = run(Some(proposal()), 8, case).await;
        assert_eq!(reqs.len(), 2);
        assert!(reqs[1].messages.iter().any(|m| m.role == ModelRole::User
            && m.name.as_deref() == Some("research_status")
            && m.content.contains("shared_provider_budget")));
        assert!(reqs.iter().all(|r| r.metadata["research_round"].is_null()));
        assert!(events.iter().any(|e| matches!(
            e,
            RuntimeEvent::ResearchStopped {
                reason: agent_contracts::ResearchStopReason::SharedProviderBudget,
                child_decisions: 0,
                ..
            }
        )));
        assert!(
            reqs[1]
                .messages
                .iter()
                .all(|m| !m.content.contains("READ-ONLY RESEARCH HANDOFF"))
        );
    }
    let (reqs, _) = run(Some(proposal()), 8, Room).await;
    assert_eq!(reqs.len(), 4);
    assert!(
        reqs[3]
            .messages
            .iter()
            .any(|m| m.content.contains("EU site"))
    );
}

#[test]
fn malformed_settings_and_requests_are_rejected() {
    let mut flags = features();
    for (k, v) in [
        ("FOCUS_AGENT_RESEARCH_DISPATCH", "yes"),
        ("FOCUS_AGENT_RESEARCH_MODE", "other"),
        ("FOCUS_AGENT_RESEARCH_PATHS", "[]"),
    ] {
        let mut bad = flags.clone();
        bad.insert(k.into(), v.into());
        assert!(research_from_environment(SessionEnvironment::new(&bad)).is_err());
    }
    flags.insert("FOCUS_AGENT_RESEARCH_DISPATCH".into(), "automatic".into());
    assert!(!model_research_dispatch(SessionEnvironment::new(&flags)).unwrap());
    for (k, v) in [
        ("question", json!(" ")),
        ("paths", json!([SOURCE, SOURCE])),
        ("paths", json!(["../a"])),
        ("max_decisions", json!(1)),
        ("max_decisions", json!(6)),
        ("scope", json!("write")),
    ] {
        let mut a = proposal();
        a[k] = v;
        assert!(
            !serde_json::from_value::<agent_contracts::ResearchRequest>(a)
                .is_ok_and(|request| request.validate().is_ok())
        );
    }
}
