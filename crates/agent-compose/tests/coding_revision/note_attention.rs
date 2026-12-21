//! The model chooses how to resume an exact task-local judgment.
use super::project_memory::{open_named_with_model_features, probe};
use super::task_notes::{count, finish, output};
use super::*;

#[derive(Default)]
struct Model {
    actions: Mutex<VecDeque<Vec<ToolCall>>>,
    requests: Mutex<Vec<ModelRequest>>,
    late_edit: Mutex<Option<PathBuf>>,
}

#[async_trait::async_trait]
impl ModelTransport for Model {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            tool_calls: true,
            context_window: Some(24000),
            max_output_tokens: 512,
            ..Default::default()
        }
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        self.requests.lock().unwrap().push(request);
        if let Some(path) = self.late_edit.lock().unwrap().take() {
            write(&path, GOOD[0].1);
            return Ok(ModelOutput {
                content: "Answer using obsolete evidence.".into(),
                tool_calls: vec![],
                usage: Default::default(),
                response_state: None,
            });
        }
        let tool_calls = self.actions.lock().unwrap().pop_front().unwrap_or_default();
        Ok(ModelOutput {
            content: if tool_calls.is_empty() {
                "Review recorded observations.".into()
            } else {
                String::new()
            },
            tool_calls,
            usage: Default::default(),
            response_state: None,
        })
    }
}

fn load_notes() -> Vec<ToolCall> {
    call(
        "capability.manage",
        "load-notes",
        json!({"op":"load","name":"task.notes"}),
    )
}
fn set(id: &str, rev: u64, mode: &str) -> Vec<ToolCall> {
    call(
        "task.notes",
        mode,
        json!({"op":"attention","id":id,"expected_revision":rev,"attention":mode}),
    )
}
fn put(id: &str, base: u64, mode: Option<&str>) -> Vec<ToolCall> {
    let mut args = json!({"op":"put","id":id,"expected_revision":base,"kind":"finding","scope":"sources",
        "text":format!("Observation {id} edition {base}"),"evidence_call_ids":["read-parser"]});
    if let Some(mode) = mode {
        args["attention"] = json!(mode);
    }
    call("task.notes", id, args)
}
fn read() -> Vec<ToolCall> {
    call("fs.read", "read-parser", json!({"path":"rollup/parse.py"}))
}
fn notes(request: &ModelRequest) -> Value {
    let Some(row) = request
        .messages
        .iter()
        .find(|m| m.name.as_deref() == Some("task_notes"))
    else {
        return json!([]);
    };
    assert_eq!(row.role, ModelRole::User);
    assert!(row.content.len() <= 4096);
    let content: Value = serde_json::from_str(&row.content).unwrap();
    assert_eq!(content["note_text_is_model_claim"], true);
    content["task_notes"].clone()
}

async fn once(
    root: &Path,
    name: &str,
    enabled: bool,
    prompt: &str,
    actions: Vec<Vec<ToolCall>>,
) -> (Vec<ModelRequest>, Vec<RuntimeEvent>) {
    let model = Arc::new(Model {
        actions: Mutex::new(actions.into()),
        ..Default::default()
    });
    let mut flags = std::collections::BTreeMap::new();
    if enabled {
        flags.insert("FOCUS_AGENT_MEMORY_AUTONOMY".into(), "1".into());
    }
    let (runtime, _lock) = open_named_with_model_features(
        root,
        &root.join("sessions"),
        name,
        model.clone(),
        true,
        16,
        tool_runtime::VerificationSandbox::Host,
        &flags,
    )
    .await;
    let mut events = runtime.subscribe();
    runtime.handle().user_message(prompt.into()).await.unwrap();
    let rows = finish(&mut events).await;
    runtime.shutdown().await.unwrap();
    let requests = std::mem::take(&mut *model.requests.lock().unwrap());
    (requests, rows)
}

#[tokio::test]
async fn attention_survives_cold_resume_and_respects_explicit_questions() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    seed_project(root);
    let mut actions = vec![load_notes(), read(), put("pivotal", 0, Some("focus"))];
    for id in ["one", "two", "three", "four", "five"] {
        actions.push(put(id, 0, None));
    }
    let (requests, rows) = once(root, "owner", true, "Record observations.", actions).await;
    let spec = requests[2]
        .tools
        .iter()
        .find(|s| s.name == "task.notes")
        .unwrap();
    assert!(
        spec.input_schema["properties"].get("attention").is_some(),
        "attention missing from the actual tool surface"
    );
    let saved = output(&rows, "pivotal");
    assert!(saved.ok, "{saved:?}");
    assert_eq!(saved.metadata["attention"], "focus");
    assert_eq!(saved.metadata["persistence"], "checkpoint");
    assert!(output(&rows, "five").ok);
    let (resumed, rows) = once(root, "owner", true, "Continue.", vec![]).await;
    let first = notes(&resumed[0]);
    assert_eq!(first.as_array().unwrap().len(), 4);
    assert_eq!(first[0]["id"], "pivotal");
    assert_eq!(first[0]["source_validity"], "sources_unchanged");
    assert_eq!(count(&rows, "fs.read"), 0);
    let (disabled, _) = once(root, "owner", false, "Continue.", vec![load_notes()]).await;
    assert!(
        notes(&disabled[0])
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["id"] != "pivotal")
    );
    assert!(
        disabled[1]
            .tools
            .iter()
            .find(|spec| spec.name == "task.notes")
            .unwrap()
            .input_schema["properties"]
            .get("attention")
            .is_none()
    );
    let (returning, _) = once(root, "owner", true, "Continue.", vec![]).await;
    assert_eq!(notes(&returning[0])[0]["id"], "pivotal");
    let (named, _) = once(root, "owner", true, "Review note three.", vec![]).await;
    assert_eq!(notes(&named[0])[0]["id"], "three");
    let (other, _) = once(root, "other", true, "Continue.", vec![]).await;
    assert_eq!(notes(&other[0]), json!([]));
    assert_eq!(
        probe(root, &root.join("sessions"), "reader", "pivotal")
            .await
            .matching,
        0
    );
}

#[tokio::test]
async fn attention_changes_do_not_rewrite_notes_or_follow_replacements() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let source = seed_project(root);
    let (_, history) = once(
        root,
        "study",
        true,
        "Start an investigation.",
        vec![load_notes(), read(), put("key-rule", 0, None)],
    )
    .await;
    assert!(output(&history, "key-rule").ok);
    let (adjusted, rows) = once(
        root,
        "study",
        true,
        "Review the recorded observation.",
        vec![load_notes(), set("key-rule", 1, "background")],
    )
    .await;
    let response = output(&rows, "background");
    assert!(response.ok, "{response:?}");
    assert!(rows.iter().any(|e|matches!(e,RuntimeEvent::TaskNoteAttentionChanged{note_id,revision:1,attention:TaskNoteAttention::Background,..} if note_id=="key-rule")));
    assert_eq!(response.metadata["revision"], 1);
    assert_eq!(response.metadata["persistence"], "checkpoint");
    assert!(
        !rows
            .iter()
            .any(|e| matches!(e, RuntimeEvent::TaskNoteRecorded { .. }))
    );
    assert!(
        !notes(adjusted.last().unwrap())
            .to_string()
            .contains("Observation key-rule")
    );
    let (restored, rows) = once(
        root,
        "study",
        true,
        "Continue.",
        vec![
            load_notes(),
            set("key-rule", 2, "focus"),
            call(
                "task.notes",
                "inspect",
                json!({"op":"list","id":"key-rule"}),
            ),
        ],
    )
    .await;
    assert!(
        !notes(&restored[0])
            .to_string()
            .contains("Observation key-rule")
    );
    assert!(!output(&rows, "focus").ok);
    let listed: Value = serde_json::from_str(&output(&rows, "inspect").model_content).unwrap();
    assert_eq!(listed["attention"]["key-rule"], "background");
    assert_eq!(listed["notes"][0]["note"]["revision"], 1);
    let (named, rows) = once(
        root,
        "study",
        true,
        "Review key-rule.",
        vec![load_notes(), set("key-rule", 1, "focus")],
    )
    .await;
    assert_eq!(
        notes(&named[0])[0]["claim"],
        "Observation key-rule edition 0"
    );
    assert!(output(&rows, "focus").ok);
    write(&source.join("rollup/parse.py"), GOOD[0].1);
    let (changed, rows) = once(
        root,
        "study",
        true,
        "Continue.",
        vec![load_notes(), read(), put("key-rule", 1, None)],
    )
    .await;
    let first = notes(&changed[0]);
    assert_eq!(first[0]["source_validity"], "source_changed");
    assert_eq!(first[0]["changed_resources"], json!(["rollup/parse.py"]));
    assert!(first[0].get("claim").is_none());
    assert_eq!(output(&rows, "key-rule").metadata["revision"], 2);
    let (new, rows) = once(
        root,
        "study",
        true,
        "Continue.",
        vec![load_notes(), set("key-rule", 1, "background")],
    )
    .await;
    assert_eq!(notes(&new[0])[0]["revision"], 2);
    assert!(notes(&new[0])[0].get("attention").is_none());
    assert!(!output(&rows, "background").ok);
}

#[tokio::test]
async fn attention_reset_is_idempotent_and_never_updates_the_shared_record() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    seed_project(root);
    let (_, rows) = once(
        root,
        "author",
        true,
        "Save a reusable finding.",
        vec![
            load_notes(),
            read(),
            put("rule", 0, Some("focus")),
            call(
                "capability.manage",
                "load-project",
                json!({"op":"load","name":"project.memory"}),
            ),
            call(
                "project.memory",
                "publish",
                json!({"op":"publish","id":"rule","expected_revision":1}),
            ),
        ],
    )
    .await;
    let shared = output(&rows, "publish");
    assert!(shared.ok, "{shared:?}");
    let id = shared.metadata["memory_id"].as_str().unwrap();
    let before = probe(root, &root.join("sessions"), "consumer-a", id).await;
    assert_eq!(before.matches[0].note_revision, 1);
    assert!(
        !serde_json::to_string(&before)
            .unwrap()
            .contains("\"attention\"")
    );
    let (requests, rows) = once(
        root,
        "author",
        true,
        "Continue.",
        vec![
            load_notes(),
            set("rule", 1, "focus"),
            set("rule", 1, "auto"),
        ],
    )
    .await;
    assert_eq!(notes(&requests[0])[0]["attention"], "focus");
    assert_eq!(output(&rows, "focus").metadata["attention_changed"], false);
    assert_eq!(output(&rows, "auto").metadata["attention_changed"], true);
    assert_eq!(
        rows.iter()
            .filter(|e| matches!(e, RuntimeEvent::TaskNoteAttentionChanged { .. }))
            .count(),
        1
    );
    assert_eq!(count(&rows, "project.memory"), 0);
    let (reset, _) = once(root, "author", true, "Continue.", vec![]).await;
    let first = notes(&reset[0]);
    assert!(first[0].get("attention").is_none());
    assert_eq!(first[0]["revision"], 1);
    let after = probe(root, &root.join("sessions"), "consumer-b", id).await;
    assert_eq!(
        serde_json::to_value(&before.matches).unwrap(),
        serde_json::to_value(&after.matches).unwrap()
    );
}

#[tokio::test]
async fn attention_alone_leaves_a_verified_learning_opportunity_available() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    seed_project(root);
    let (_, seed) = once(
        root,
        "owner",
        true,
        "Collect an observation.",
        vec![load_notes(), read(), put("prior", 0, None)],
    )
    .await;
    assert!(output(&seed, "prior").ok);
    let edits = GOOD
        .iter()
        .enumerate()
        .flat_map(|(i, (path, body))| {
            call(
                "fs.write",
                &format!("repair-{i}"),
                json!({"path":path,"content":body}),
            )
        })
        .collect();
    let (requests, rows) = once(
        root,
        "owner",
        true,
        "Repair and verify the implementation.",
        vec![
            load_notes(),
            set("prior", 1, "background"),
            edits,
            call(
                "verify.run",
                "check",
                json!({"recipe_id":"rollup.baseline"}),
            ),
        ],
    )
    .await;
    assert!(output(&rows, "background").ok && output(&rows, "check").ok);
    assert!(
        requests
            .last()
            .unwrap()
            .messages
            .iter()
            .any(|m| m.name.as_deref() == Some("memory_opportunity"))
    );
    assert!(
        !rows
            .iter()
            .any(|e| matches!(e, RuntimeEvent::TaskNoteRecorded { .. }))
    );
}

#[tokio::test]
async fn attention_rechecks_an_unnamed_focus_changed_during_the_answer() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let source = seed_project(root);
    // Bind a write receipt only. A carried fs.read window would let the
    // ordinary file dependency mask a missing note dependency.
    let recorded = call(
        "fs.write",
        "read-parser",
        json!({"path":"rollup/parse.py","content":"# original state\n"}),
    );
    let (_, seed) = once(
        root,
        "owner",
        true,
        "Record a finding.",
        vec![load_notes(), recorded, put("pivotal", 0, Some("focus"))],
    )
    .await;
    assert!(output(&seed, "pivotal").ok);
    let model = Arc::new(Model {
        late_edit: Mutex::new(Some(source.join("rollup/parse.py"))),
        actions: Mutex::new(vec![read()].into()),
        ..Default::default()
    });
    let (runtime, _lock) = open_named_with_model_features(
        root,
        &root.join("sessions"),
        "owner",
        model.clone(),
        true,
        8,
        tool_runtime::VerificationSandbox::Host,
        &std::collections::BTreeMap::from([("FOCUS_AGENT_MEMORY_AUTONOMY".into(), "1".into())]),
    )
    .await;
    let mut events = runtime.subscribe();
    runtime
        .handle()
        .user_message("Continue.".into())
        .await
        .unwrap();
    let rows = finish(&mut events).await;
    runtime.shutdown().await.unwrap();
    let requests = model.requests.lock().unwrap();
    assert_eq!(notes(&requests[0])[0]["attention"], "focus");
    assert_eq!(
        requests.len(),
        3,
        "the unchecked reply escaped before re-observation"
    );
    assert_eq!(count(&rows, "fs.read"), 1);
    assert!(
        requests[1]
            .messages
            .iter()
            .any(|m| m.content.contains("confirm the contents of")
                && m.content.contains("rollup/parse.py"))
    );
    assert!(!rows.iter().any(|e|matches!(e,RuntimeEvent::AssistantMessage{content} if content.contains("obsolete evidence"))));
}
