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
    window: usize,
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
    run_profile(
        steps,
        change,
        prompt,
        first,
        second,
        24000,
        &[
            ("FOCUS_AGENT_CONTEXT_BLOCKS", "1"),
            ("FOCUS_AGENT_READ_VIEW", if enabled { "1" } else { "0" }),
        ],
    )
    .await
}

async fn run_profile(
    steps: Vec<Vec<ToolCall>>,
    change: Option<(usize, bool)>,
    prompt: &str,
    first: &str,
    second: &str,
    window: usize,
    settings: &[(&str, &str)],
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
        window,
    });
    let flags = settings
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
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

const INLINE: &[(&str, &str)] = &[
    ("FOCUS_AGENT_CONTEXT_BLOCKS", "1"),
    ("FOCUS_AGENT_READ_TOGETHER", "1"),
];

fn scan(prefix: &str) -> String {
    (1..=130)
        .map(|line| format!("{prefix}_{line:03} {}\n", "x".repeat(68)))
        .collect()
}
fn rotate() -> Vec<Vec<ToolCall>> {
    vec![read(A, "first-a"), read(B, "first-b"), read(A, "back-a")]
}
fn keep(path: &str, id: &str, lines: Value) -> Vec<ToolCall> {
    call("fs.read", id, json!({"path":path,"keep_lines":lines}))
}
fn offered(req: &ModelRequest) -> bool {
    req.tools
        .iter()
        .any(|t| t.name == "fs.read" && t.input_schema["properties"].get("keep_lines").is_some())
}
fn notice(req: &ModelRequest, name: &str) -> Option<Value> {
    req.messages
        .iter()
        .find(|m| m.name.as_deref() == Some(name))
        .map(|m| {
            assert_eq!(m.role, ModelRole::User);
            assert!(m.content.len() <= 768);
            serde_json::from_str(&m.content).unwrap()
        })
}
async fn pressure(
    steps: Vec<Vec<ToolCall>>,
    edit: Option<(usize, bool)>,
    settings: &[(&str, &str)],
) -> (Vec<ModelRequest>, Vec<RuntimeEvent>) {
    run_profile(
        steps,
        edit,
        "Compare the key values.",
        &scan("left"),
        &scan("right"),
        8000,
        settings,
    )
    .await
}

#[tokio::test]
async fn together_is_triggered_by_loss_and_uses_the_original_read() {
    let mut steps = rotate();
    steps.extend([
        keep(B, "choose", json!(["a.txt:2-3", "b.txt:4"])),
        read("rollup/__init__.py", "next"),
    ]);
    let (req, rows) = pressure(steps, None, INLINE).await;
    assert_eq!(count(&rows, "fs.read"), 5);
    assert_eq!(count(&rows, "context.manage"), 0);
    assert!(req[..3].iter().all(|r| !offered(r)));
    assert!(
        offered(&req[3]),
        "windows: {:?}",
        (1..=4).map(|i| windows(&rows, i)).collect::<Vec<_>>()
    );
    let hint = notice(&req[3], "read_pressure").unwrap();
    assert_eq!(hint["returned"]["path"], A);
    assert_eq!(hint["no_longer_fully_covered"]["path"], B);
    let choice = output(&rows, "choose");
    assert!(choice.ok);
    assert_eq!(choice.metadata["keep_lines_status"]["applied"], true);
    assert_eq!(choice.model_content, output(&rows, "first-b").model_content);
    assert_eq!(
        notice(&req[4], "read_selection").unwrap()["selected_files"],
        2
    );
    assert!(
        windows(&rows, 5)
            .iter()
            .any(|w| w.path == B && w.covers_file)
    );
    let w = windows(&rows, 6);
    for (path, lo, hi) in [(A, 2, 3), (B, 4, 4)] {
        assert!(
            w.iter().any(|w| w.path == path
                && w.start_line == Some(lo)
                && w.end_line == Some(hi)
                && w.complete
                && !w.covers_file),
            "{w:?}"
        );
    }
    let body = req[5]
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect::<String>();
    assert!(body.contains("left_002") && body.contains("right_004"));
    assert!(!body.contains("left_129") && !body.contains("right_129"));
}

#[tokio::test]
async fn together_stays_absent_without_missing_reads_or_opt_in() {
    let mut steps = rotate();
    steps.push(keep(B, "unoffered", json!(["a.txt:2"])));
    for (window, flags) in [
        (24000, INLINE),
        (8000, &[("FOCUS_AGENT_CONTEXT_BLOCKS", "1")][..]),
        (8000, &[("FOCUS_AGENT_READ_TOGETHER", "1")][..]),
    ] {
        let (req, rows) = run_profile(
            steps.clone(),
            None,
            "Compare the key values.",
            &scan("left"),
            &scan("right"),
            window,
            flags,
        )
        .await;
        assert!(
            req.iter()
                .all(|r| !offered(r) && notice(r, "read_pressure").is_none())
        );
        let o = output(&rows, "unoffered");
        assert!(o.ok && o.metadata.get("read_view").is_none());
    }
}

#[tokio::test]
async fn together_limits_hints_and_never_takes_silence_as_consent() {
    let mut steps = rotate();
    for i in 0..5 {
        steps.push(read(if i % 2 == 0 { B } else { A }, &format!("again-{i}")));
    }
    let (req, rows) = pressure(steps, None, INLINE).await;
    assert_eq!(
        req.iter()
            .filter(|r| notice(r, "read_pressure").is_some())
            .count(),
        2
    );
    assert!(req[3..].iter().all(offered));
    assert!(!rows.iter().any(|e|matches!(e,RuntimeEvent::ToolFinished{output,..} if output.metadata.get("read_view").is_some())));
}

#[tokio::test]
async fn together_invalid_intervals_leave_selection_and_read_success_intact() {
    let mut steps = rotate();
    steps.extend([
        keep(B, "select", json!(["a.txt:2-3", "b.txt:4"])),
        keep(B, "wrong", json!(["a.txt:3", "b.txt:132"])),
        keep(B, "malformed", json!(["a.txt:abc"])),
        keep(B, "duplicate", json!(["a.txt:3", "a.txt:4"])),
        keep(B, "over", json!(["a.txt:1-35", "b.txt:1-30"])),
        keep(B, "clear", json!([])),
        read("rollup/__init__.py", "after-clear"),
    ]);
    let (req, rows) = pressure(steps, None, INLINE).await;
    for id in ["wrong", "malformed", "duplicate", "over"] {
        let o = output(&rows, id);
        assert!(o.ok && o.metadata.get("read_view").is_none());
        assert_eq!(
            o.metadata["keep_lines_status"]["view_unchanged"], true,
            "{id}"
        );
    }
    for i in 5..=9 {
        assert!(
            windows(&rows, i)
                .iter()
                .any(|w| w.path == A && w.start_line == Some(2) && w.end_line == Some(3)),
            "round {i}"
        );
    }
    assert_eq!(
        output(&rows, "clear").metadata["read_view"]["focus"],
        json!([])
    );
    assert!(
        windows(&rows, 10)
            .iter()
            .all(|w| w.path != A || w.covers_file)
    );
    assert!(
        req[9..]
            .iter()
            .all(|r| notice(r, "read_pressure").is_none())
    );
}

#[tokio::test]
async fn together_does_not_borrow_sibling_reads_or_accept_competing_choices() {
    let mut steps = rotate();
    let mut siblings = read("rollup/parse.py", "peer");
    siblings.extend(keep(B, "borrow", json!(["rollup/parse.py:1"])));
    let mut both = keep(A, "choose-a", json!(["a.txt:3"]));
    both.extend(keep(B, "choose-b", json!(["b.txt:4"])));
    steps.extend([
        siblings,
        both,
        call(
            "fs.read",
            "short",
            json!({"path":"rollup/report.py","start_line":2,"end_line":2,"keep_lines":["rollup/report.py:1"]}),
        ),
    ]);
    let (_, rows) = pressure(steps, None, INLINE).await;
    for id in ["borrow", "choose-a", "choose-b", "short"] {
        let o = output(&rows, id);
        assert!(o.ok && o.metadata.get("read_view").is_none());
        assert_eq!(o.metadata["keep_lines_status"]["applied"], false, "{id}");
    }
}

#[tokio::test]
async fn view_finds_an_earlier_covering_page_without_splicing_or_crossing_versions() {
    let page = |id: &str, first: u32, last: u32| {
        call(
            "fs.read",
            id,
            json!({"path":A,"start_line":first,"end_line":last}),
        )
    };
    let (req, rows) = run_with(
        vec![
            page("tail", 81, 152),
            page("head", 1, 80),
            select("span", vec![range(A, 79, 82)]),
            select("recover", vec![range(A, 140, 152)]),
            select("too-many", vec![range(A, 1, 67)]),
        ],
        None,
        true,
        "Compare the two windows.",
        &format!("{}tail_marker\n", "x\n".repeat(151)),
        "unused",
    )
    .await;
    assert!(!output(&rows, "span").ok);
    assert!(
        output(&rows, "recover").ok,
        "{}",
        output(&rows, "recover").summary
    );
    assert!(!output(&rows, "too-many").ok);
    assert_eq!(count(&rows, "fs.read"), 2);
    assert!(text(&req[4], "tail").contains("tail_marker"));
    assert!(text(&req[4], "head").contains("body_in_this_entry"));
    assert!(output(&rows, "head").model_content.contains("80 | x"));
    assert!(
        !windows(&rows, 5)
            .iter()
            .any(|w| w.path == A && w.start_line == Some(1))
    );
    assert!(windows(&rows, 6).iter().any(|w| w.path == A
        && w.start_line == Some(140)
        && w.end_line == Some(152)
        && w.complete
        && !w.covers_file));

    let (_, rows) = run(
        vec![
            read(A, "original"),
            page("new", 1, 1),
            select("obsolete", vec![range(A, 2, 2)]),
            read(A, "refresh"),
            select("current", vec![range(A, 2, 2)]),
        ],
        Some((2, false)),
        true,
    )
    .await;
    assert!(!output(&rows, "obsolete").ok);
    assert!(output(&rows, "current").ok);
    let fresh = output(&rows, "refresh").metadata["revision"]
        .as_str()
        .unwrap();
    assert!(windows(&rows, 6).iter().any(|w| w.path == A
        && w.revision.as_deref() == Some(fresh)
        && w.covers_file
        && w.complete));
    assert_eq!(
        output(&rows, "current").metadata["read_view"]["focus"][0]["revision"],
        output(&rows, "refresh").metadata["revision"]
    );
}

#[tokio::test]
async fn together_can_keep_a_previous_page_when_reading_a_different_page() {
    let mut steps = rotate();
    steps.push(call(
        "fs.read",
        "new-page",
        json!({"path":B,"start_line":9,"end_line":10,"keep_lines":["a.txt:2","b.txt:4"]}),
    ));
    let (req, rows) = pressure(steps, None, INLINE).await;
    let o = output(&rows, "new-page");
    assert!(o.ok);
    assert_eq!(o.metadata["keep_lines_status"]["applied"], true);
    assert_eq!(o.metadata["start_line"], 9);
    assert_eq!(o.metadata["end_line"], 10);
    assert!(text(&req[4], "new-page").contains("right_009"));
    assert!(!text(&req[4], "new-page").contains("right_004"));
    assert!(
        windows(&rows, 5)
            .iter()
            .any(|w| w.path == B && w.start_line == Some(4) && w.end_line == Some(4))
    );
}

#[tokio::test]
async fn together_rejects_mixed_view_controls_and_failure_cannot_clear() {
    let mut steps = rotate();
    steps.push(keep(B, "chosen", json!(["a.txt:3", "b.txt:4"])));
    let mut conflict = select("separate", vec![range(A, 1, 2)]);
    conflict.extend(keep(B, "inline", json!([])));
    steps.push(conflict);
    steps.push(keep("missing.txt", "failed", json!([])));
    steps.push(read("rollup/__init__.py", "observe"));
    let mut flags = INLINE.to_vec();
    flags.push(("FOCUS_AGENT_READ_VIEW", "1"));
    let (_, rows) = pressure(steps, None, &flags).await;
    assert_eq!(
        output(&rows, "chosen").metadata["keep_lines_status"]["applied"],
        true
    );
    assert!(!output(&rows, "separate").ok);
    assert!(output(&rows, "inline").ok);
    assert_eq!(
        output(&rows, "inline").metadata["keep_lines_status"]["view_unchanged"],
        true
    );
    let failed = output(&rows, "failed");
    assert!(!failed.ok && failed.metadata.get("read_view").is_none());
    assert!(
        windows(&rows, 8)
            .iter()
            .any(|w| w.path == A && w.start_line == Some(3) && w.end_line == Some(3))
    );
}

#[tokio::test]
async fn together_cannot_project_a_changed_or_removed_source() {
    for delete in [true, false] {
        let mut steps = rotate();
        steps.extend([
            keep(B, "choose", json!(["a.txt:2", "b.txt:4"])),
            read("rollup/__init__.py", "other"),
            read(A, "refresh"),
        ]);
        let (req, rows) = pressure(steps, Some((5, delete)), INLINE).await;
        assert_eq!(
            output(&rows, "choose").metadata["keep_lines_status"]["applied"],
            true
        );
        assert!(windows(&rows, 6).iter().all(|w| w.path != A));
        assert!(
            req[5]
                .messages
                .iter()
                .all(|m| !m.content.contains("left_002"))
        );
        assert_eq!(
            notice(&req[5], "read_range_status").unwrap()["selected_read_gaps"][0]["reason"],
            "version_unconfirmed"
        );
        assert_eq!(output(&rows, "refresh").ok, !delete);
        if !delete {
            assert!(text(&req[6], "refresh").contains("NEW_A"));
        }
    }
}
