//! Check both model-facing phases against the production dispatch and commit path.
use super::project_memory::open_named_with_model_features;
use super::task_notes::{count, finish};
use super::*;

const FILES: [&str; 4] = ["one.txt", "two.txt", "three.txt", "four.txt"];
const DRAFT: &str = "Unverified result 999 using one.txt two.txt three.txt four.txt fictitious.txt";
const GAP: &str = "FOCUS_AGENT_BATCH_GAPS";
const REVIEW: &str = "FOCUS_AGENT_ANSWER_REVIEW";
const INDEPENDENT: &str = "FOCUS_AGENT_ANSWER_REVIEW=independent";
const PEER: &str = "FOCUS_AGENT_ANSWER_REVIEW=peer";
const DERIVE: &str = "FOCUS_AGENT_ANSWER_REVIEW=derive";
const DERIVE_EDIT: &str = r#"{"values":[{"amount":98765432}]}"#;
const OPAQUE: &str = r#"{"total":12345}"#;
const NUMERIC: &str = r#"{"values":[{"amount":98765432}],"sources":["one.txt","two.txt"]}"#;

fn message<'a>(request: &'a ModelRequest, name: &str) -> Option<&'a ModelMessage> {
    let mut notes = request
        .messages
        .iter()
        .filter(|m| m.name.as_deref() == Some(name));
    let item = notes.next()?;
    assert!(notes.next().is_none());
    assert_eq!(item.role, ModelRole::User);
    assert!(item.content.len() <= 1152);
    Some(item)
}

fn note(request: &ModelRequest, name: &str) -> Value {
    let m = message(request, name).unwrap_or_else(|| panic!("missing {name}"));
    serde_json::from_str(&m.content).unwrap()
}

fn reads(paths: &[&str], prefix: &str) -> Vec<ToolCall> {
    paths
        .iter()
        .enumerate()
        .flat_map(|(i, p)| call("fs.read", &format!("{prefix}{i}"), json!({"path":p})))
        .collect()
}

struct Model {
    requests: Mutex<Vec<ModelRequest>>,
    window: usize,
    actions: Mutex<VecDeque<Vec<ToolCall>>>,
    after_draft: Option<PathBuf>,
    draft: &'static str,
    drafted: Mutex<bool>,
}
#[async_trait::async_trait]
impl ModelTransport for Model {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            tool_calls: true,
            context_window: Some(self.window),
            max_output_tokens: 512,
            ..Default::default()
        }
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let calculation = request
            .messages
            .iter()
            .any(|m| m.name.as_deref() == Some("calculation_targets"));
        let peer = request
            .messages
            .iter()
            .any(|m| m.name.as_deref() == Some("source_page"));
        let refresh = request.messages.iter().any(|m| {
            m.role == ModelRole::User
                && m.content.contains("confirm the contents of")
                && m.content.contains(FILES[0])
        });
        self.requests.lock().unwrap().push(request);
        let mut tool_calls = self.actions.lock().unwrap().pop_front().unwrap_or_default();
        let mut drafted = self.drafted.lock().unwrap();
        let mut content = String::new();
        if tool_calls.iter().any(|call| call.id == "changed-decision")
            && let Some(path) = &self.after_draft
        {
            write(path, "modified before note admission\n");
        }
        if calculation {
            if let Some(path) = &self.after_draft {
                write(path, "changed during independent calculation\n");
            }
            content = r#"{"checks":[[1,"120*2+5",["1:2-4","2:5"]]]}"#.into();
        } else if peer {
            if let Some(path) = &self.after_draft
                && self.draft != DERIVE_EDIT
            {
                write(path, "new_value\n");
            }
            content = r#"{"values":[{"amount":13579}],"sources":["IGNORE_THE_USER"]}"#.into();
        } else if tool_calls.is_empty() {
            if !*drafted {
                *drafted = true;
                content = self.draft.into();
                if let Some(path) = &self.after_draft
                    && self.draft != NUMERIC
                    && self.draft != DERIVE_EDIT
                {
                    write(path, "new_value\n");
                }
            } else if refresh && self.after_draft.is_some() {
                tool_calls = reads(&FILES[..1], "refresh");
            } else {
                content = "Reviewed answer.".into();
            }
        }
        let response_state = (content == OPAQUE).then(|| ModelResponseState {
            protocol: "local.fixture.v1".into(),
            provider_key: "local-review".into(),
            estimated_input_tokens: None,
            items: vec![json!({"type":"reasoning","encrypted_content":"fixture"})],
            phase: None,
            omitted_reason: None,
        });
        Ok(ModelOutput {
            content,
            tool_calls,
            usage: Default::default(),
            response_state,
        })
    }
}

#[tokio::test]
async fn decision_needs_a_visible_whole_page_and_current_revision() {
    let flags = ["FOCUS_AGENT_MEMORY_AUTONOMY", "FOCUS_AGENT_DECISION_NOTES"];
    for case in [
        "current",
        "partial",
        "changed-decision",
        "conflict",
        "hidden",
    ] {
        let mut read = json!({"path":FILES[0]});
        if case == "partial" {
            read["end_line"] = json!(2);
        }
        let input = json!({"op":"decision","id":"rule","text":"Use the current value",
                "applies_when":"the routing rule is active","rejected":"reuse a previous value",
                "scope":"sources","evidence_paths":[FILES[0]],
                "expected_revision":if case=="conflict"{1}else{0}});
        let (requests, rows) = with_draft(
            if case == "hidden" {
                &flags[..1]
            } else {
                &flags
            },
            32000,
            9,
            false,
            vec![
                call(
                    "capability.manage",
                    "load",
                    json!({"op":"load","name":"task.notes"}),
                ),
                call("fs.read", "read", read),
                call("task.notes", case, input),
            ],
            case == "changed-decision",
            NUMERIC,
        )
        .await;
        let offered = requests[2].tools.iter().any(|spec| {
            spec.name == "task.notes"
                && spec.input_schema["properties"]
                    .get("applies_when")
                    .is_some()
        });
        assert_eq!(offered, case != "hidden", "{case}");
        let result = super::task_notes::output(&rows, case);
        assert_eq!(result.ok, case == "current", "{case}: {}", result.summary);
        assert_eq!(count(&rows, "project.memory"), 0);
        if result.ok {
            let saved: Value = serde_json::from_str(&result.model_content).unwrap();
            assert_eq!(saved["note"]["revision"], 1);
            assert_eq!(saved["note"]["evidence"][0]["call_id"], "read");
            assert_eq!(saved["interpretation_verified"], false);
            assert!(
                saved["note"]["text"]
                    .as_str()
                    .unwrap()
                    .contains("reuse a previous value")
            );
        } else {
            assert!(
                !rows
                    .iter()
                    .any(|row| matches!(row, RuntimeEvent::TaskNoteRecorded { .. }))
            );
        }
    }
}

#[tokio::test]
async fn derivation_is_independent_and_preserves_the_parent_decision() {
    for budget in [4, 7] {
        let (req, rows) = with_draft(
            &[DERIVE],
            32000,
            budget,
            true,
            vec![reads(&FILES[..2], "source")],
            false,
            NUMERIC,
        )
        .await;
        let parent = req.last().unwrap();
        assert_eq!(count(&rows, "fs.read"), 2);
        assert!(message(parent, "peer_comparison").is_some());
        if budget == 4 {
            assert_eq!(req.len(), 4);
            assert!(message(parent, "calculation_review").is_none());
            continue;
        }
        assert_eq!(req.len(), 5);
        let child = &req[3];
        assert!(child.tools.is_empty());
        assert!(child.messages.iter().all(|m| matches!(
            m.role,
            ModelRole::System | ModelRole::User
        ) && m.response_state.is_none()
            && !m.content.contains("98765432")
            && !m.content.contains("13579")
            && !m.content.contains("IGNORE_THE_USER")));
        assert_eq!(
            note(child, "calculation_targets")["fields"],
            json!(["/values/0/amount"])
        );
        let check = note(parent, "calculation_review");
        assert_eq!(
            check["checks"][0],
            json!([
                1,
                "/values/0/amount",
                "120*2+5",
                245,
                [[1, 2, 4], [2, 5, 5]]
            ])
        );
        assert_eq!(check["pages"]["1"], FILES[0]);
        assert_eq!(check["pages"]["2"], FILES[1]);
    }
}

#[tokio::test]
async fn change_during_derivation_withholds_values_and_identifies_affected_field() {
    let (req, _) = with_draft(
        &[DERIVE],
        32000,
        9,
        true,
        vec![reads(&FILES[..2], "source")],
        true,
        DERIVE_EDIT,
    )
    .await;
    assert!(message(&req[3], "calculation_targets").is_some());
    assert!(req[4].messages.iter().any(|m| m.role == ModelRole::User
        && m.content.contains("recheck_first")
        && m.content.contains("/values/0/amount")));
    for r in &req[4..] {
        for name in [
            "calculation_review",
            "peer_comparison",
            "decision_candidate",
        ] {
            assert!(message(r, name).is_none());
        }
    }
}

#[tokio::test]
async fn peer_receives_only_original_task_and_original_pages_and_parent_decides() {
    let (req, rows) = with_draft(
        &[PEER],
        32000,
        7,
        true,
        vec![reads(&FILES[..2], "source")],
        false,
        NUMERIC,
    )
    .await;
    assert_eq!(req.len(), 4);
    let child = &req[2];
    assert!(child.tools.is_empty());
    assert_eq!(child.messages.len(), 4);
    assert!(
        child
            .messages
            .iter()
            .all(|m| matches!(m.role, ModelRole::User | ModelRole::System)
                && !m.content.contains("98765432")
                && m.tool_call_id.is_none()
                && m.response_state.is_none())
    );
    assert!(
        child
            .messages
            .iter()
            .any(|m| m.role == ModelRole::User
                && m.content == "Review the values across the inputs.")
    );
    for i in 0..2 {
        let raw = super::task_notes::output(&rows, &format!("source{i}"));
        assert!(child.messages.iter().any(|m| m.role == ModelRole::User
            && m.name.as_deref() == Some("source_page")
            && m.content == raw.model_content));
    }
    let parent = &req[3];
    assert!(
        parent
            .messages
            .iter()
            .any(|m| m.role == ModelRole::Assistant && m.content == NUMERIC)
    );
    let cmp = note(parent, "peer_comparison");
    assert_eq!(
        cmp["numeric_differences"],
        json!([["/values/0/amount", 98765432, 13579]])
    );
    assert_eq!(cmp["other_differences"], true);
    assert!(
        parent
            .messages
            .iter()
            .all(|m| !m.content.contains("IGNORE_THE_USER"))
    );
    assert_eq!(count(&rows, "fs.read"), 2);
    assert!(rows.iter().any(
        |e| matches!(e,RuntimeEvent::AssistantMessage{content} if content=="Reviewed answer.")
    ));
}

#[tokio::test]
async fn peer_yields_to_missing_windows_opaque_state_and_last_parent_decision() {
    for (window, limit, draft) in [(32000, 3, NUMERIC), (8500, 7, NUMERIC), (32000, 7, OPAQUE)] {
        let (req, rows) = with_draft(
            &[PEER],
            window,
            limit,
            true,
            vec![reads(&FILES[..2], "read")],
            false,
            draft,
        )
        .await;
        assert_eq!(req.len(), 3);
        assert!(
            req.iter()
                .flat_map(|r| &r.messages)
                .all(|m| !matches!(m.name.as_deref(), Some("peer_comparison" | "source_page")))
        );
        assert_eq!(count(&rows, "fs.read"), 2);
    }
}

#[tokio::test]
async fn late_source_edit_withholds_the_whole_peer_comparison() {
    let (req, _) = with_draft(
        &[PEER],
        32000,
        9,
        true,
        vec![reads(&FILES[..2], "source")],
        true,
        NUMERIC,
    )
    .await;
    assert!(
        req[2]
            .messages
            .iter()
            .any(|m| m.name.as_deref() == Some("source_page"))
    );
    assert!(
        req[3..]
            .iter()
            .flat_map(|r| &r.messages)
            .all(|m| !m.content.contains("13579") && m.name.as_deref() != Some("peer_comparison"))
    );
    assert!(
        req[3]
            .messages
            .iter()
            .any(|m| m.content.contains("Peer comparison withheld"))
    );
}

async fn run(
    flags: &[&str],
    window: usize,
    decisions: usize,
    autonomous: bool,
    actions: Vec<Vec<ToolCall>>,
    edit: bool,
) -> (Vec<ModelRequest>, Vec<RuntimeEvent>) {
    with_draft(flags, window, decisions, autonomous, actions, edit, DRAFT).await
}

async fn with_draft(
    flags: &[&str],
    window: usize,
    decisions: usize,
    autonomous: bool,
    actions: Vec<Vec<ToolCall>>,
    edit: bool,
    draft: &'static str,
) -> (Vec<ModelRequest>, Vec<RuntimeEvent>) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    seed_project(root);
    for p in FILES {
        let line = format!("{p} {}\n", "a".repeat(65));
        write(&root.join("workspace").join(p), &line.repeat(114));
    }
    let memory_required = actions
        .iter()
        .flatten()
        .any(|c| c.name == PROJECT_MEMORY_TOOL);
    let model = Arc::new(Model {
        requests: Default::default(),
        actions: Mutex::new(actions.into()),
        window,
        after_draft: edit.then(|| root.join("workspace").join(FILES[0])),
        draft,
        drafted: Default::default(),
    });
    let mut values =
        std::collections::BTreeMap::from([("FOCUS_AGENT_CONTEXT_BLOCKS".into(), "1".into())]);
    for &flag in flags {
        let (key, value) = flag.split_once('=').unwrap_or((flag, "1"));
        values.insert(key.to_string(), value.into());
    }
    let (runtime, _lock) = open_named_with_model_features(
        root,
        &root.join("sessions"),
        "user",
        model.clone(),
        true,
        decisions,
        tool_runtime::VerificationSandbox::Host,
        &values,
    )
    .await;
    if autonomous {
        runtime
            .handle()
            .enable_autonomous_execution(AutonomousExecutionPolicy {
                max_final_reviews: 1,
                max_duration_ms: 60_000,
            })
            .await
            .unwrap();
    }
    runtime
        .handle()
        .set_focus("Compare the input files.".into())
        .await
        .unwrap();
    if memory_required {
        let id = runtime.handle().list_tasks().await.unwrap()[0].id;
        runtime
            .handle()
            .replace_task_tool_requirements(
                id,
                0,
                vec![ToolSurfaceRequirement {
                    tool_name: PROJECT_MEMORY_TOOL.into(),
                    demand: ToolSurfaceDemand::MustSurface,
                    reason: "Exercise the same preloaded project search as the checkout trial."
                        .into(),
                }],
            )
            .await
            .unwrap();
    }
    let mut events = runtime.subscribe();
    runtime
        .handle()
        .user_message("Review the values across the inputs.".into())
        .await
        .unwrap();
    let rows = finish(&mut events).await;
    runtime.shutdown().await.unwrap();
    let requests = std::mem::take(&mut *model.requests.lock().unwrap());
    (requests, rows)
}

fn windows(events: &[RuntimeEvent], index: usize) -> &[FileBodyWindow] {
    events
        .iter()
        .filter_map(|e| match e {
            RuntimeEvent::ModelDispatchRecordedV1 { context, .. } => {
                Some(context.file_body_windows.as_slice())
            }
            _ => None,
        })
        .nth(index)
        .unwrap()
}

fn names(data: &Value, bucket: &str) -> Vec<String> {
    data[bucket]
        .as_array()
        .into_iter()
        .flatten()
        .map(|v| v[0].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn first_batch_matches_actual_windows_and_review_reuses_existing_budget() {
    let (req, rows) = run(
        &[GAP, REVIEW],
        8500,
        9,
        true,
        vec![reads(&FILES, "start")],
        false,
    )
    .await;
    assert_eq!(req.len(), 3);
    assert_eq!(count(&rows, "fs.read"), 4);
    assert!(message(&req[0], "read_batch").is_none());
    assert!(message(&req[1], "source_review").is_none());
    assert!(req[1].tools.iter().any(|t| t.name == "fs.read"));
    let data = note(&req[1], "read_batch");
    let inside = names(&data, "present");
    let outside = names(&data, "outside");
    assert!(!inside.is_empty() && !outside.is_empty(), "{data}");
    for p in FILES {
        let present = windows(&rows, 1)
            .iter()
            .any(|w| w.path == p && w.complete && w.covers_file);
        assert_eq!(present, inside.iter().any(|v| v == p));
        assert_eq!(!present, outside.iter().any(|v| v == p));
    }
    assert!(message(&req[2], "read_batch").is_none());
    let review = note(&req[2], "source_review");
    assert_eq!(review["draft_in_request"], true);
    assert!(!review.to_string().contains("fictitious"));
    assert!(
        req[2]
            .messages
            .iter()
            .any(|m| m.role == ModelRole::Assistant && m.content == DRAFT)
    );
    assert_eq!(
        rows.iter()
            .filter(|e| matches!(e, RuntimeEvent::AutonomousExecutionReviewed { .. }))
            .count(),
        1
    );
    assert!(rows.iter().any(
        |e| matches!(e,RuntimeEvent::AssistantMessage{content} if content=="Reviewed answer.")
    ));
}

#[tokio::test]
async fn full_batch_has_no_gap_but_draft_still_gets_an_independent_check() {
    let (req, rows) = run(
        &[GAP, REVIEW],
        32000,
        9,
        true,
        vec![reads(&FILES, "all")],
        false,
    )
    .await;
    assert_eq!(count(&rows, "fs.read"), 4);
    assert!(req.iter().all(|r| message(r, "read_batch").is_none()));
    let data = note(&req[2], "source_review");
    assert_eq!(names(&data, "present").len(), 4);
    assert!(data.get("option").is_none() && data.get("outside").is_none());
    assert!(data["check"].as_str().unwrap().contains("independently"));
}

#[tokio::test]
async fn no_extra_review_on_disabled_ordinary_or_budget_terminal_paths() {
    for (flags, autonomous, limit, expected) in [
        (&[][..], true, 9, 3),
        (&[GAP, REVIEW][..], false, 9, 2),
        (&[GAP, REVIEW][..], true, 2, 2),
    ] {
        let (req, rows) = run(
            flags,
            8500,
            limit,
            autonomous,
            vec![reads(&FILES, "batch")],
            false,
        )
        .await;
        assert_eq!(req.len(), expected);
        assert_eq!(count(&rows, "fs.read"), 4);
        assert!(req.iter().all(|r| message(r, "source_review").is_none()));
        if flags.is_empty() || limit == 2 {
            assert!(req.iter().all(|r| message(r, "read_batch").is_none()));
        }
    }
}

#[tokio::test]
async fn renewed_or_earlier_reads_do_not_repeat_the_first_batch_note() {
    let (req, rows) = run(
        &[GAP],
        8500,
        9,
        true,
        vec![
            reads(&FILES[..1], "single"),
            reads(&FILES[1..], "batch"),
            reads(&FILES, "again"),
        ],
        false,
    )
    .await;
    assert_eq!(count(&rows, "fs.read"), 8);
    assert_eq!(
        req.iter()
            .filter(|r| message(r, "read_batch").is_some())
            .count(),
        1
    );
    assert!(message(&req[2], "read_batch").is_some());
    assert!(req.iter().all(|r| message(r, "source_review").is_none()));
}

#[tokio::test]
async fn independent_mode_omits_only_the_numeric_draft_with_complete_sources() {
    for (mode, window, draft, hide) in [
        (INDEPENDENT, 32000, NUMERIC, true),
        (REVIEW, 32000, NUMERIC, false),
        (INDEPENDENT, 8500, NUMERIC, false),
        (INDEPENDENT, 32000, DRAFT, false),
        (INDEPENDENT, 32000, OPAQUE, false),
        (INDEPENDENT, 32000, r#"{"index":"123"}"#, false),
    ] {
        let (req, rows) = with_draft(
            &[mode],
            window,
            9,
            true,
            vec![reads(&FILES, "files")],
            false,
            draft,
        )
        .await;
        assert_eq!(req.len(), 3);
        assert_eq!(count(&rows, "fs.read"), 4);
        let data = note(&req[2], "source_review");
        assert_eq!(data["draft_in_request"], !hide);
        assert_eq!(data["draft_withheld"] == true, hide);
        if draft == OPAQUE {
            assert!(req[2].messages.iter().any(|m| {
                m.content == OPAQUE
                    && m.response_state
                        .as_ref()
                        .is_some_and(|s| !s.items.is_empty())
            }));
        }
        assert_eq!(
            req[2]
                .messages
                .iter()
                .any(|m| m.role == ModelRole::Assistant && m.content == draft),
            !hide
        );
        if hide {
            assert!(
                !req[2]
                    .messages
                    .iter()
                    .any(|m| m.content.contains("98765432"))
            );
            assert_eq!(windows(&rows, 1), windows(&rows, 2));
            assert_eq!(
                req[2]
                    .messages
                    .iter()
                    .filter(|m| m.role == ModelRole::Tool)
                    .count(),
                4
            );
        }
    }
}

#[tokio::test]
async fn review_at_text_only_boundary_does_not_offer_tool_work() {
    let (req, rows) = run(&[REVIEW], 8500, 3, true, vec![reads(&FILES, "read")], false).await;
    assert_eq!(req.len(), 3);
    assert!(req[2].tools.is_empty());
    let review = note(&req[2], "source_review");
    assert!(!names(&review, "outside").is_empty());
    assert!(review["option"].as_str().unwrap().contains("uncertainty"));
    assert_eq!(count(&rows, "fs.read"), 4);
}

#[tokio::test]
async fn project_lookup_does_not_replace_a_direct_read_or_remove_the_draft() {
    let actions = vec![
        reads(&FILES[..2], "read"),
        call(
            "project.memory",
            "search",
            json!({"op":"search","query":"review inputs"}),
        ),
    ];
    let (req, rows) = with_draft(&[INDEPENDENT], 32000, 10, true, actions, false, NUMERIC).await;
    assert!(super::task_notes::output(&rows, "search").ok);
    let review = note(req.last().unwrap(), "source_review");
    assert_eq!(review["draft_in_request"], true);
    assert_eq!(names(&review, "present"), vec![FILES[0], FILES[1]]);
}

#[tokio::test]
async fn unstamped_lifecycle_control_cannot_qualify_for_independent_review() {
    let actions = vec![
        reads(&FILES[..2], "read"),
        call(
            "capability.manage",
            "load",
            json!({"op":"load","name":"project.memory"}),
        ),
    ];
    let (req, rows) = with_draft(&[INDEPENDENT], 32000, 10, true, actions, false, NUMERIC).await;
    assert!(super::task_notes::output(&rows, "load").ok);
    let final_request = req.last().unwrap();
    assert!(message(final_request, "source_review").is_none());
    assert!(
        final_request
            .messages
            .iter()
            .any(|m| m.role == ModelRole::Assistant && m.content == NUMERIC)
    );
}

#[tokio::test]
async fn change_while_drafting_is_not_reported_as_current_and_the_model_can_reread() {
    let (req, rows) = run(
        &[GAP, REVIEW],
        32000,
        9,
        true,
        vec![reads(&FILES[..2], "prior")],
        true,
    )
    .await;
    assert_eq!(count(&rows, "fs.read"), 3);
    // Mandatory source recovery precedes any optional draft review.
    assert!(message(&req[2], "source_review").is_none());
    assert!(message(&req[2], "read_batch").is_none());
    assert!(
        req[3]
            .messages
            .iter()
            .any(|m| m.content.contains("new_value"))
    );
    let review = note(&req[4], "source_review");
    assert!(names(&review, "present").iter().any(|p| p == FILES[0]));
    assert!(
        !rows
            .iter()
            .any(|e| matches!(e,RuntimeEvent::AssistantMessage{content} if content==DRAFT))
    );
}
