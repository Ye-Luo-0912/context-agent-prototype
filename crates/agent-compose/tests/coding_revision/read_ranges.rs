//! Real fs.read, context.manage, revalidation and final parent dispatch.
use super::project_memory::open_named_with_model_features;
use super::task_notes::{count, finish, output};
use super::*;

const A: &str = "a.txt";
const B: &str = "b.txt";
const ORIGINAL: &str = "OUTSIDE_A\r\n选中的行 | key_a\r\nEND_A\r\n";

struct Model {
    steps: Mutex<VecDeque<Vec<ToolCall>>>,
    requests: Mutex<Vec<ModelRequest>>,
    edit: Option<(usize, PathBuf, bool)>,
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
        let mut requests = self.requests.lock().unwrap();
        requests.push(request);
        if let Some((round, file, delete)) = &self.edit
            && requests.len() == *round
        {
            if *delete {
                std::fs::remove_file(file).unwrap();
            } else {
                write(file, "NEW_A\nnew rule\n");
            }
        }
        let tool_calls = self.steps.lock().unwrap().pop_front().unwrap_or_default();
        Ok(ModelOutput {
            content: if tool_calls.is_empty() {
                "Read-only review.".into()
            } else {
                String::new()
            },
            tool_calls,
            usage: Default::default(),
            response_state: None,
        })
    }
}

fn range(path: &str, first: u32, last: u32) -> Value {
    json!({"path":path,"start_line":first,"end_line":last})
}
fn select(id: &str, ranges: Vec<Value>) -> Vec<ToolCall> {
    call("context.manage", id, json!({"op":"view","ranges":ranges}))
}
fn read(path: &str, id: &str) -> Vec<ToolCall> {
    call("fs.read", id, json!({"path":path}))
}

async fn run(
    steps: Vec<Vec<ToolCall>>,
    change: Option<(usize, bool)>,
    enabled: bool,
) -> (Vec<ModelRequest>, Vec<RuntimeEvent>) {
    run_with(
        steps,
        change,
        enabled,
        "Review the two files.",
        ORIGINAL,
        "outside_b\nkey_b\nthird\nend_b\n",
    )
    .await
}

async fn run_with(
    steps: Vec<Vec<ToolCall>>,
    change: Option<(usize, bool)>,
    enabled: bool,
    prompt: &str,
    first: &str,
    second: &str,
) -> (Vec<ModelRequest>, Vec<RuntimeEvent>) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    seed_project(root);
    let a = root.join("workspace").join(A);
    write(&a, first);
    write(&root.join("workspace").join(B), second);
    let model = Arc::new(Model {
        steps: Mutex::new(steps.into()),
        requests: Mutex::new(Vec::new()),
        edit: change.map(|(n, delete)| (n, a, delete)),
    });
    let flags = std::collections::BTreeMap::from([
        ("FOCUS_AGENT_CONTEXT_BLOCKS".into(), "1".into()),
        (
            "FOCUS_AGENT_READ_VIEW".into(),
            if enabled { "1" } else { "0" }.into(),
        ),
    ]);
    let (runtime, _lock) = open_named_with_model_features(
        root,
        &root.join("sessions"),
        "view",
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

fn text<'a>(r: &'a ModelRequest, id: &str) -> &'a str {
    &r.messages
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some(id))
        .unwrap()
        .content
}
fn windows(rows: &[RuntimeEvent], round: usize) -> &[FileBodyWindow] {
    rows.iter()
        .filter_map(|e| match e {
            RuntimeEvent::ModelDispatchRecordedV1 { context, .. } => {
                Some(context.file_body_windows.as_slice())
            }
            _ => None,
        })
        .nth(round - 1)
        .unwrap()
}

#[tokio::test]
async fn subranges_are_request_local_and_do_not_replace_original_receipts() {
    let mut both = read(A, "a");
    both.extend(read(B, "b"));
    let (req, rows) = run(
        vec![
            both,
            select("pick", vec![range(A, 2, 2), range(B, 2, 3)]),
            select("bad", vec![range(A, 1, 1), range(B, 1, 5)]),
            select("clear", vec![]),
        ],
        None,
        true,
    )
    .await;
    assert!(output(&rows, "pick").ok, "{:?}", output(&rows, "pick"));
    assert!(!output(&rows, "bad").ok);
    assert!(output(&rows, "clear").ok);
    assert_eq!(count(&rows, "fs.read"), 2);
    assert!(output(&rows, "a").model_content.contains("OUTSIDE_A"));
    for i in [2, 3] {
        assert!(text(&req[i], "a").contains("选中的行 | key_a"));
        assert!(!text(&req[i], "a").contains("OUTSIDE_A"));
        assert!(text(&req[i], "b").contains("third"));
        assert!(!text(&req[i], "b").contains("end_b"));
        assert!(
            req[i]
                .messages
                .iter()
                .all(|m| !m.content.contains("OUTSIDE_A")
                    && !m.content.contains("end_b")
                    && m.name.as_deref() != Some("read_range_status"))
        );
        let w = windows(&rows, i + 1);
        assert!(w.iter().any(|w| w.path == A
            && !w.covers_file
            && w.complete
            && w.start_line == Some(2)
            && w.end_line == Some(2)));
        assert!(w.iter().any(|w| w.path == B
            && !w.covers_file
            && w.complete
            && w.start_line == Some(2)
            && w.end_line == Some(3)));
        assert!(
            !w.iter()
                .any(|w| w.covers_file && [A, B].contains(&w.path.as_str()))
        );
    }
    assert!(text(&req[4], "a").contains("OUTSIDE_A"));
    assert!(text(&req[4], "b").contains("end_b"));
}

#[tokio::test]
async fn no_range_outside_observed_page_or_from_same_batch() {
    let mut sibling = read(B, "b");
    sibling.extend(select("parallel", vec![range(B, 2, 2)]));
    let (_, rows) = run(
        vec![
            call(
                "fs.read",
                "page",
                json!({"path":A,"start_line":2,"end_line":3}),
            ),
            sibling,
            select("outside", vec![range(A, 1, 2)]),
            select("zero", vec![range(A, 0, 2)]),
            select("duplicate", vec![range(A, 2, 2), range(A, 3, 3)]),
            call(
                "context.manage",
                "named",
                json!({"op":"view","name":"test","ranges":[range(A,2,2)]}),
            ),
            select("inside", vec![range(A, 2, 2)]),
            read(A, "explicit"),
        ],
        None,
        true,
    )
    .await;
    for id in ["parallel", "outside", "zero", "duplicate", "named"] {
        assert!(!output(&rows, id).ok, "{id}");
    }
    assert!(output(&rows, "inside").ok, "{:?}", output(&rows, "inside"));
    assert!(
        windows(&rows, 9)
            .iter()
            .any(|w| w.path == A && w.covers_file)
    );
}

#[tokio::test]
async fn source_replacement_or_deletion_cannot_reuse_a_selected_body() {
    for delete in [true, false] {
        let (req, rows) = run(
            vec![
                read(A, "a"),
                select("pick", vec![range(A, 2, 2)]),
                read(B, "other"),
                select("stale", vec![range(A, 2, 2)]),
                read(A, "retry"),
            ],
            Some((3, delete)),
            true,
        )
        .await;
        assert!(text(&req[2], "a").contains("key_a"));
        assert!(text(&req[3], "a").contains("unconfirmed"));
        assert!(req[3].messages.iter().all(|m| !m.content.contains("key_a")));
        assert!(
            req[3]
                .messages
                .iter()
                .any(|m| m.name.as_deref() == Some("read_range_status")
                    && m.role == ModelRole::User
                    && m.content.contains("version_unconfirmed"))
        );
        assert!(!windows(&rows, 4).iter().any(|w| w.path == A));
        assert!(!output(&rows, "stale").ok);
        assert_eq!(output(&rows, "retry").ok, !delete);
        if !delete {
            assert!(text(&req[5], "retry").contains("NEW_A"));
        }
    }
}

#[tokio::test]
async fn range_limits_and_anonymous_reset_are_atomic() {
    let mut both = read(A, "a");
    both.extend(read(B, "b"));
    let (req, rows) = run(
        vec![
            both,
            select("pick", vec![range(A, 2, 2)]),
            select("long", vec![range(B, 1, u32::MAX)]),
            select(
                "many",
                (0..9).map(|i| range(&format!("{i}.txt"), 1, 1)).collect(),
            ),
            select("inverted", vec![range(A, 3, 2)]),
            call(
                "context.manage",
                "mixed",
                json!({"op":"view","focus":[B],"ranges":[range(A,1,2)]}),
            ),
            call("context.manage", "reset", json!({"op":"view","focus":[]})),
        ],
        None,
        true,
    )
    .await;
    for id in ["long", "many", "inverted", "mixed"] {
        assert!(!output(&rows, id).ok);
    }
    assert!(output(&rows, "reset").ok);
    assert_eq!(count(&rows, "fs.read"), 2);
    assert!(
        !req[6]
            .messages
            .iter()
            .any(|m| m.content.contains("OUTSIDE_A"))
    );
    assert!(
        req[7]
            .messages
            .iter()
            .any(|m| m.content.contains("OUTSIDE_A"))
    );
}

#[tokio::test]
async fn total_lines_and_utf8_bytes_are_bounded_across_files() {
    let first = format!("{}{}\n", "short\n".repeat(33), "甲".repeat(700));
    let second = format!("{}{}\n", "short\n".repeat(33), "乙".repeat(700));
    let mut both = read(A, "a");
    both.extend(read(B, "b"));
    let (req, rows) = run_with(
        vec![
            both,
            select("exactly-64", vec![range(A, 1, 32), range(B, 1, 32)]),
            select("total-65", vec![range(A, 1, 32), range(B, 1, 33)]),
            select("wide-pair", vec![range(A, 34, 34), range(B, 34, 34)]),
            select("single", vec![range(B, 34, 34)]),
        ],
        None,
        true,
        "Review both files.",
        &first,
        &second,
    )
    .await;
    assert!(output(&rows, "exactly-64").ok);
    assert!(!output(&rows, "total-65").ok);
    assert!(!output(&rows, "wide-pair").ok);
    assert!(output(&rows, "single").ok);
    for i in [2, 3, 4] {
        assert!(text(&req[i], "a").contains("excerpt=1-32"));
        assert!(text(&req[i], "b").contains("excerpt=1-32"));
        assert!(
            req[i]
                .messages
                .iter()
                .all(|m| !m.content.contains(['甲', '乙']))
        );
    }
    assert!(text(&req[5], "b").contains(&"乙".repeat(700)));
    assert!(text(&req[5], "a").contains(&"甲".repeat(700)));
}

#[tokio::test]
async fn user_named_source_keeps_full_read_when_other_files_narrow() {
    let mut both = read(A, "a");
    both.extend(read(B, "b"));
    let (req, rows) = run_with(
        vec![both, select("focus", vec![range(A, 2, 2), range(B, 2, 2)])],
        None,
        true,
        "Review all of a.txt with its dependency.",
        ORIGINAL,
        "outside_b\nkey_b\nthird\n",
    )
    .await;
    assert!(output(&rows, "focus").ok);
    assert!(text(&req[2], "a").contains("OUTSIDE_A"));
    assert!(!text(&req[2], "b").contains("outside_b"));
    let w = windows(&rows, 3);
    assert!(w.iter().any(|w| w.path == A && w.covers_file));
    assert!(w.iter().any(|w| w.path == B
        && !w.covers_file
        && w.start_line == Some(2)
        && w.end_line == Some(2)));
}

#[tokio::test]
async fn disabled_view_never_exposes_or_applies_ranges() {
    let (req, rows) = run(
        vec![read(A, "a"), select("forged", vec![range(A, 2, 2)])],
        None,
        false,
    )
    .await;
    assert!(!output(&rows, "forged").ok);
    assert!(req.iter().all(|r| r.tools.iter().all(
        |t| t.name != "context.manage" || t.input_schema["properties"].get("ranges").is_none()
    )));
    assert!(text(&req[2], "a").contains("OUTSIDE_A"));
}
