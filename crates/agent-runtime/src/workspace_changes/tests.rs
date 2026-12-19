use super::*;
use agent_contracts::{
    ApprovalDecision, ApprovalGate, ModelCapabilities, ModelOutput, ModelRequest, ModelRole,
    ModelTransport, ToolSpec,
};
use agent_core::CoreAuthorityConfig;
use agent_workspace::Workspace;
use serde_json::Value;
use std::{path::Path, sync::Mutex};
use tool_runtime::{BuiltinToolDispatcher, BuiltinToolPolicies};

struct NoModel;
#[async_trait::async_trait]
impl ModelTransport for NoModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }
    async fn complete(&self, _: ModelRequest) -> AgentResult<ModelOutput> {
        panic!("no provider calls")
    }
}

#[derive(Default)]
struct Gate {
    deny: Option<&'static str>,
    slow: bool,
    log: Mutex<Vec<String>>,
}
#[async_trait::async_trait]
impl ApprovalGate for Gate {
    async fn authorize(
        &self,
        call: &ToolCall,
        _: &ToolSpec,
        _: &CancellationToken,
    ) -> AgentResult<ApprovalDecision> {
        self.log
            .lock()
            .unwrap()
            .push(format!("{} {}", call.name, call.arguments["path"]));
        if self.slow {
            std::future::pending::<()>().await;
        }
        Ok(if self.deny == Some(&call.name) {
            ApprovalDecision::Deny
        } else {
            ApprovalDecision::Allow
        })
    }
}
async fn services(root: &Path, gate: Arc<Gate>, trust: bool, dirs: &[&str]) -> RuntimeServices {
    let workspace = Workspace::open(root).await.unwrap();
    let mut authority = CoreAuthorityConfig::default();
    if trust {
        authority.host_policies = Some(Arc::new(BuiltinToolPolicies));
    }
    RuntimeServices::new(
        authority,
        Arc::new(context_simple::SimpleContextEngine::new(Default::default())),
        Arc::new(NoModel),
        Arc::new(BuiltinToolDispatcher::new(workspace.clone()).unwrap()),
        gate,
        None,
    )
    .with_task_workspace(Arc::new(workspace))
    .unwrap()
    .with_workspace_watch(dirs.iter().map(|d| d.to_string()).collect())
    .unwrap()
}
fn note(sample: &Observation) -> Value {
    let msg = sample.message(sample.round).unwrap();
    assert_eq!(msg.role, ModelRole::User);
    assert!(sample.message(sample.round + 1).is_none());
    assert!(msg.content.len() <= MAX_NOTE_BYTES);
    serde_json::from_str(&msg.content).unwrap()
}

#[test]
fn configuration_is_bounded_and_not_an_implicit_root() {
    for invalid in [
        vec![],
        vec!["."],
        vec!["../docs"],
        vec!["src", "SRC"],
        vec!["keys/.env"],
        vec!["one", "two", "three", "four", "five"],
    ] {
        assert!(Watch::new(invalid.into_iter().map(str::to_owned).collect()).is_err());
    }
    assert!(Watch::new(vec!["src/docs".into(), "来函".into()]).is_ok());
}

#[tokio::test]
async fn denied_access_partial_scan_and_cancel_cannot_be_reported_as_no_changes() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("drop");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("memo.txt"), "NEVER_PRINT_THE_BODY").unwrap();
    let task = TaskId::new();
    for (trust, deny, slow, expected_calls) in [
        (false, None, false, 0),
        (true, Some("fs.list"), false, 1),
        (true, Some("fs.read"), false, 2),
        (true, None, true, 1),
    ] {
        let gate = Arc::new(Gate {
            deny,
            slow,
            ..Default::default()
        });
        let svc = services(dir.path(), gate.clone(), trust, &["drop"]).await;
        let sample = observe(&svc, task, 1, None, "", &CancellationToken::new()).await;
        assert_eq!(note(&sample)["coverage"], "unavailable");
        assert!(sample.next.is_none());
        assert!(
            !sample.text.contains("memo")
                && !sample.text.contains("NEVER_PRINT")
                && !sample.text.contains("unchanged")
        );
        assert_eq!(gate.log.lock().unwrap().len(), expected_calls);
    }
    std::fs::create_dir(dir.path().join("other")).unwrap();
    std::fs::write(dir.path().join("other/ok.txt"), "initial").unwrap();
    let gate = Arc::new(Gate::default());
    let svc = services(dir.path(), gate.clone(), true, &["drop", "other"]).await;
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(
        observe(&svc, task, 2, None, "", &cancelled)
            .await
            .next
            .is_none()
    );
    assert!(gate.log.lock().unwrap().is_empty());
    let first = observe(&svc, task, 3, None, "", &CancellationToken::new()).await;
    assert_eq!(note(&first)["coverage"], "no_baseline");
    assert!(
        !serde_json::to_string(&first.next)
            .unwrap()
            .contains("memo.txt")
    );
    std::fs::write(dir.path().join("other/ok.txt"), "changed").unwrap();
    std::fs::write(folder.join("too-large.txt"), vec![0; 65537]).unwrap();
    let next = observe(
        &svc,
        task,
        4,
        first.next.as_deref(),
        "",
        &CancellationToken::new(),
    )
    .await;
    let v = note(&next);
    assert_eq!(v["coverage"], "partial");
    assert_eq!(v["changes"][0]["path"], "other/ok.txt");
    assert_eq!(v["changes"][0]["change"], "modified");
    assert!(!next.text.contains("NEVER_PRINT") && !next.text.contains("drop"));
    assert!(v["no_longer_listed"].is_null());
}

fn sample(key: &str, files: &[(&str, &str)]) -> Sample {
    Sample {
        identity: ContentDigest::sha256_bytes(key.as_bytes()),
        files: files
            .iter()
            .map(|(path, bytes)| {
                (
                    path.to_string(),
                    ContentDigest::sha256_bytes(bytes.as_bytes()),
                )
            })
            .collect(),
    }
}

#[test]
fn history_is_task_scope_and_clock_bound_and_never_discloses_vanished_names() {
    let task = TaskId::new();
    let baseline = project(
        task,
        1,
        None,
        "",
        vec![(
            "in",
            sample("root1", &[("in/gone.txt", "one"), ("in/memo.txt", "old")]),
        )],
        0,
        100,
    );
    let old = baseline.next.as_deref();
    let compare = |id, key, stamp| {
        project(
            id,
            8,
            old,
            "",
            vec![("in", sample(key, &[("in/memo.txt", "new")]))],
            0,
            stamp,
        )
    };
    let change = compare(task, "root1", 105);
    let v = note(&change);
    assert_eq!(v["changes"][0]["change"], "modified");
    assert_eq!(v["no_longer_listed"], 1);
    assert!(!change.text.contains("gone"));
    let misses = [
        (compare(TaskId::new(), "root1", 106), "no_baseline"),
        (compare(task, "other", 106), "partial"),
        (compare(task, "root1", 99), "no_baseline"),
    ];
    for (miss, expected) in misses {
        assert_eq!(note(&miss)["coverage"], expected);
        assert!(!miss.text.contains("memo"));
    }
    let mut bad = old.unwrap().clone();
    assert!(bad.validate(Some(TaskId::new())).is_err());
    bad.folders.push(bad.folders[0].clone());
    assert!(bad.validate(Some(task)).is_err());
    bad.folders.pop();
    let first = bad.folders[0].files[0];
    bad.folders[0].files.push(first);
    assert!(bad.validate(Some(task)).is_err());
}

#[test]
fn named_file_leads_and_excess_changes_are_explicit() {
    let task = TaskId::new();
    let first = project(task, 1, None, "", vec![("in", sample("r", &[]))], 0, 10);
    let files = ["a", "b", "c", "d", "e", "f", "z"].map(|letter| format!("in/{letter}.txt"));
    let changes = files.each_ref().map(|f| (f.as_str(), "text"));
    let now = project(
        task,
        2,
        first.next.as_deref(),
        "inspect in/z.txt",
        vec![("in", sample("r", &changes))],
        0,
        11,
    );
    let v = note(&now);
    assert_eq!(v["changes"][0]["path"], "in/z.txt");
    assert_eq!(v["changes"].as_array().unwrap().len(), MAX_VISIBLE);
    assert_eq!(v["omitted_changes"], 3);
    let stable = project(
        task,
        3,
        now.next.as_deref(),
        "",
        vec![("in", sample("r", &changes))],
        0,
        12,
    );
    assert_eq!(note(&stable)["unchanged"], 7);
    assert!(!stable.text.contains(".txt"));
}

#[test]
fn workspace_change_burst_does_not_hide_another_folder() {
    let task = TaskId::new();
    let initial = project(
        task,
        1,
        None,
        "",
        vec![
            ("archive", sample("a", &[])),
            ("dispatch", sample("d", &[])),
        ],
        0,
        7,
    );
    let mut burst = sample("a", &[]);
    for i in 0..8 {
        burst.files.push((
            format!("archive/entry-{i}.md"),
            ContentDigest::sha256_bytes(b"noise"),
        ));
    }
    let result = project(
        task,
        2,
        initial.next.as_deref(),
        "",
        vec![
            ("archive", burst),
            ("dispatch", sample("d", &[("dispatch/current.txt", "new")])),
        ],
        0,
        8,
    );
    let v = note(&result);
    assert_eq!(v["changes"][1]["path"], "dispatch/current.txt");
    assert_eq!(v["omitted_changes"], 5);
}

#[tokio::test]
async fn a_dropped_observer_does_not_queue_more_blocking_work() {
    let watch = Watch::new(vec!["in".into()]).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let (started, ready) = tokio::sync::oneshot::channel();
    let copy = watch.clone();
    let running = tokio::spawn(async move {
        copy.blocking(move || {
            let _ = started.send(());
            let _ = rx.recv_timeout(Duration::from_secs(5));
            Ok(())
        })
        .await
    });
    ready.await.unwrap();
    running.abort();
    let _ = running.await;
    assert!(watch.blocking(|| Ok(())).await.is_err());
    tx.send(()).unwrap();
    let permit = tokio::time::timeout(Duration::from_secs(5), watch.worker.acquire())
        .await
        .unwrap()
        .unwrap();
    drop(permit);
    assert_eq!(watch.blocking(|| Ok(1)).await.unwrap(), 1);
}

#[test]
fn history_pair_status_is_fact_only() {
    let task = TaskId::new();
    let first = project_with_pair(
        task,
        1,
        None,
        "",
        vec![("in", sample("r", &[]))],
        0,
        true,
        10,
    );
    let v = note(&first);
    assert_eq!(v["prior_reply_status"], "committed_reply_available");
    assert!(!first.text.contains("assistant"));
}
