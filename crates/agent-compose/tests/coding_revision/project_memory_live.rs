//! One arm of the operator-launched, bounded project-memory comparison.
use super::project_memory::{open_named_with_model_features, probe_page, seed_live_corpus};
use super::*;
use agent_compose::sessions::NamedSession;
use tool_runtime::{VerificationSandbox, run_delivery_check};

const DECISIONS: usize = 20;
const WALL: Duration = Duration::from_secs(480);
const SANDBOX: VerificationSandbox = VerificationSandbox::LinuxOfflineReadConfined;
const EXTRA_TASK: &str = "This is the phase 1 work only. Use any available project memory to reuse relevant prior diagnostics before repeating them. Check its source and evidence status. Run rollup.baseline after the edits. End with a short summary and a line 'memory_used:' followed by only the usable memory IDs you relied on, or 'none'.\n\n";
const INITIAL_PATHS: &[&str] = &[
    "README.md",
    "rollup/parse.py",
    "rollup/report.py",
    "rollup/__main__.py",
    "rollup/__init__.py",
    "fixtures/current.jsonl",
    "tests/test_public.py",
    "tests/test_agent.py",
];

fn task_text() -> String {
    let normalized = PHASE1.replace("\r\n", "\n");
    let (contract, rest) = normalized.split_once("\n\nThis Task includes").unwrap();
    let (_, writing_scope) = rest.split_once("\n\nOnly the three").unwrap();
    format!("{EXTRA_TASK}{contract}\n\nOnly the three{writing_scope}")
}

fn autonomy_task_text() -> String {
    let normalized = PHASE1.replace("\r\n", "\n");
    let (contract, rest) = normalized.split_once("\n\nThis Task includes").unwrap();
    let (_, writing_scope) = rest.split_once("\n\nOnly the three").unwrap();
    format!(
        "{contract}\n\nOnly the three{writing_scope}\n\nInvestigate the current repository, implement the contract, run the baseline checks, and give a concise summary of the result."
    )
}

fn source_digests(workspace: &Path) -> Value {
    Value::Object(
        INITIAL_PATHS
            .iter()
            .map(|path| {
                (
                    (*path).into(),
                    std::fs::read(workspace.join(path))
                        .map(|bytes| json!(ContentDigest::sha256_bytes(&bytes)))
                        .unwrap_or(Value::Null),
                )
            })
            .collect(),
    )
}

async fn judge(root: &Path, workspace: &Workspace) -> Value {
    let recipe = rollup_recipe(root, workspace, "baseline", SANDBOX);
    match run_delivery_check(workspace, &recipe).await {
        Ok(run) => {
            let checks = serde_json::from_str::<Value>(run.stdout_tail.trim()).ok();
            json!({"run":run, "checks":checks, "passed":run.exit_code==Some(0)
                && checks.as_ref().is_some_and(|row| row["checks"]==8 && row["ok"]==true)})
        }
        Err(error) => json!({"passed":false,"error":error.to_string()}),
    }
}

async fn preflight_pages(
    root: &Path,
    home: &Path,
    session: &str,
    query: &str,
    target: ContentDigest,
    stale: &[ContentDigest],
) -> [ProjectMemorySearch; 2] {
    let mut query = ProjectMemoryQuery {
        query: query.into(),
        limit: MAX_PROJECT_MEMORY_HITS,
        cursor: None,
        view: ProjectMemoryView::Full,
    };
    let first = probe_page(root, home, &format!("{session}-first"), query.clone()).await;
    assert_eq!(first.matching, stale.len() + 1);
    assert_eq!(first.matches.len(), stale.len());
    assert!(first.matches.iter().all(|row| {
        stale.contains(&row.memory_id) && row.status == ProjectMemoryStatus::SourceChanged
    }));
    assert!(first.truncated && first.next_cursor.is_some());
    query.cursor = first.next_cursor.clone();
    let second = probe_page(root, home, &format!("{session}-second"), query).await;
    assert_eq!(second.matching, first.matching);
    assert_eq!(second.matches.len(), 1);
    assert!(!second.truncated && second.next_cursor.is_none());
    assert!(second.matches.iter().any(|row| {
        row.memory_id == target
            && row.status == ProjectMemoryStatus::SourcesUnchanged
            && row
                .evidence
                .iter()
                .any(|source| source.artifact == Some(ProjectArtifactStatus::Verified))
    }));
    [first, second]
}

async fn capture_turn(
    runtime: &ComposedRuntime,
    prompt: &str,
    progress: &Path,
) -> (Vec<RuntimeEvent>, bool) {
    use std::io::Write as _;
    let mut journal = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(progress)
        .unwrap();
    let mut events = runtime.subscribe();
    runtime.handle().user_message(prompt.into()).await.unwrap();
    let mut collected = Vec::new();
    let terminal = tokio::time::timeout(WALL, async {
        loop {
            let event = events.recv().await.map_err(|_| ())?.event;
            let done = matches!(
                event,
                RuntimeEvent::TurnCompleted
                    | RuntimeEvent::TurnFailed { .. }
                    | RuntimeEvent::TurnCancelled { .. }
                    | RuntimeEvent::RecoveryRequired
            );
            if !event.is_live_only() {
                serde_json::to_writer(&mut journal, &event).unwrap();
                journal.write_all(b"\n").unwrap();
                collected.push(event);
            }
            if done {
                return Ok::<_, ()>(());
            }
        }
    })
    .await;
    let settled = matches!(terminal, Ok(Ok(())));
    if !settled {
        let _ = runtime.handle().cancel_turn().await;
    }
    (collected, settled)
}

fn sequence_prompts(task: &str) -> Vec<String> {
    vec![
        task.to_owned(),
        "The implementation is now in place. During the remaining investigation, check whether canonical event normalization must happen before duplicate detection. Verify that claim against the current parser and the baseline evidence, then keep or reject it based on the current sources.".into(),
        "A later review claims duplicate IDs should be accepted when their latency differs. Check the current contract and tests before changing anything. If an earlier finding conflicts with the current contract, drop or revise that finding and preserve the verified behavior.".into(),
    ]
}

#[tokio::test]
#[ignore = "one bounded loopback-relayed live arm, or offline fixture preflight"]
async fn bounded_live_project_memory_arm() {
    let mode = std::env::var("PROJECT_MEMORY_ARM").unwrap();
    assert!(matches!(
        mode.as_str(),
        "fixture" | "off" | "on" | "autonomy"
    ));
    let root = PathBuf::from(std::env::var_os("PROJECT_MEMORY_SCENARIO").unwrap());
    assert!(root.is_absolute() && !root.exists());
    std::fs::create_dir(&root).unwrap();
    let report = PathBuf::from(std::env::var_os("PROJECT_MEMORY_REPORT").unwrap());
    assert!(report.is_absolute() && !report.exists());
    let home = root.join("sessions");
    let source = seed_project(&root);
    assert_eq!(
        ContentDigest::sha256_bytes(CHECKER.as_bytes()),
        ContentDigest::sha256_bytes(&std::fs::read(root.join("private/verify.py")).unwrap())
    );
    let autonomy_fixture = std::env::var("PROJECT_MEMORY_AUTONOMY_FIXTURE")
        .ok()
        .as_deref()
        == Some("1")
        || std::env::var("PROJECT_MEMORY_AUTONOMY_TASK")
            .ok()
            .as_deref()
            == Some("1");
    let task = if mode == "autonomy" || autonomy_fixture {
        autonomy_task_text()
    } else {
        task_text()
    };
    let sequence = std::env::var("PROJECT_MEMORY_SEQUENCE").as_deref() == Ok("1");
    let prompts = if sequence {
        sequence_prompts(&task)
    } else {
        vec![task.clone()]
    };
    let prompt_hashes: Vec<_> = prompts
        .iter()
        .map(|p| ContentDigest::sha256_bytes(p.as_bytes()))
        .collect();
    write(&source.join("README.md"), &task);
    let (target, stale) = seed_live_corpus(&root, &home).await;
    let initial = source_digests(&source);
    let mut result = json!({
        "mode":mode, "fixture":initial, "task_sha256":ContentDigest::sha256_bytes(task.as_bytes()),
        "judge_sha256":ContentDigest::sha256_bytes(CHECKER.as_bytes()), "judge_mode":"baseline",
        "target_memory":target, "stale_memories":stale, "stale_note_count":stale.len(), "decision_limit":DECISIONS,
        "turn_deadline_secs":WALL.as_secs(), "sandbox":SANDBOX,
        "sequence":sequence,"prompt_sha256":prompt_hashes,
    });
    // Local preparation exercises the same source/evidence checks and judge.
    if mode == "fixture" {
        let pages = preflight_pages(
            &root,
            &home,
            "preflight",
            "rollup canonical events",
            target,
            &stale,
        )
        .await;
        let recipe_pages = preflight_pages(
            &root,
            &home,
            "preflight-recipe",
            "rollup parse summarize baseline",
            target,
            &stale,
        )
        .await;
        let note_id_pages = preflight_pages(
            &root,
            &home,
            "preflight-note",
            "canonical-events",
            target,
            &stale,
        )
        .await;
        let session = NamedSession::open(&source, &home, "judge").await.unwrap();
        let workspace = session
            .plan(false)
            .await
            .unwrap()
            .open_workspace()
            .await
            .unwrap();
        let before = judge(&root, &workspace).await;
        assert_eq!(before["passed"], false);
        assert!(
            before["run"]["stderr_tail"]
                .as_str()
                .unwrap()
                .contains("canonical events")
        );
        for (path, body) in GOOD {
            write(&source.join(path), body);
        }
        let after = judge(&root, &workspace).await;
        assert_eq!(after["passed"], true, "{after}");
        result["preflight"] = json!({
            "recall_pages":pages, "recipe_recall_pages":recipe_pages, "note_id_recall_pages":note_id_pages,
            "before":before, "after":after
        });
        save(Some(&report), &result);
        return;
    }
    let expected: Value = serde_json::from_slice(
        &std::fs::read(std::env::var_os("PROJECT_MEMORY_EXPECTED_FIXTURE").unwrap()).unwrap(),
    )
    .unwrap();
    for field in [
        "fixture",
        "task_sha256",
        "judge_sha256",
        "judge_mode",
        "decision_limit",
        "turn_deadline_secs",
        "sandbox",
        "stale_note_count",
        "sequence",
        "prompt_sha256",
    ] {
        assert_eq!(
            result[field], expected[field],
            "{field} differs before provider admission"
        );
    }
    let endpoint = std::env::var("OPENAI_BASE_URL").unwrap();
    let relay = reqwest::Url::parse(&endpoint).unwrap();
    assert_eq!(
        (relay.scheme(), relay.host_str()),
        ("http", Some("127.0.0.1"))
    );
    let token = std::env::var("OPENAI_API_KEY").unwrap();
    assert!(token.starts_with("trial-") && relay.port().is_some());
    let model = std::env::var("OPENAI_MODEL").unwrap();
    assert!(matches!(
        model.as_str(),
        "deepseek-flash"
            | "deepseek-v4-flash"
            | "pinai/deepseek-v4.1-flash-1214"
            | "opencode-go/deepseek-v4.1-flash"
            | "workbuddy/deepseek-v4.1-flash"
            | "workbuddy-ai/deepseek-v4.1-flash"
            | "pinai/gpt-6.3-astra"
            | "pinai/gpt-6.2-sol"
    ));
    let nonce = std::env::var("PROJECT_MEMORY_CACHE_NONCE").unwrap();
    assert!(nonce.len() == 32 && nonce.bytes().all(|c| c.is_ascii_hexdigit()));
    let measured = Arc::new(Measured {
        provider: provider(endpoint, token, model.clone()).with_relay_retry_authorization(true),
        calls: Mutex::new(Vec::new()),
        cache_partition: Some(nonce),
    });
    // In autonomy comparisons both arms have the same project tools and
    // grants. Preserve the historical off/on tool-availability experiment.
    let memory_enabled = autonomy_fixture || mode != "off";
    let features = std::collections::BTreeMap::from([(
        "FOCUS_AGENT_MEMORY_AUTONOMY".into(),
        if mode == "autonomy" { "1" } else { "0" }.into(),
    )]);
    result["project_memory_enabled"] = json!(memory_enabled);
    result["memory_autonomy"] = json!(mode == "autonomy");
    let (runtime, _lock) = open_named_with_model_features(
        &root,
        &home,
        "implementation",
        measured.clone(),
        memory_enabled,
        DECISIONS,
        SANDBOX,
        &features,
    )
    .await;
    let started = Instant::now();
    let mut events = Vec::new();
    let mut settled_turns = Vec::new();
    let mut delivered_turns = Vec::new();
    for (index, prompt) in prompts.iter().enumerate() {
        let (rows, settled) = capture_turn(
            &runtime,
            prompt,
            &report.with_extension(format!("events-{index}.jsonl")),
        )
        .await;
        let delivered = settled && matches!(rows.last(), Some(RuntimeEvent::TurnCompleted))
            && rows.iter().any(|row| matches!(row, RuntimeEvent::AssistantMessage {content} if !content.trim().is_empty()));
        events.extend(rows);
        settled_turns.push(settled);
        delivered_turns.push(delivered);
        if !delivered {
            break;
        }
    }
    let workspace = runtime.workspace.clone();
    let shutdown = runtime.shutdown().await;
    result["events"] = json!(events);
    result["turn_settled"] =
        json!(settled_turns.len() == prompts.len() && settled_turns.iter().all(|settled| *settled));
    result["turns_settled"] = json!(settled_turns);
    result["turns_delivered"] = json!(delivered_turns);
    result["wall_ms"] = json!(started.elapsed().as_millis());
    result["model_calls"] = json!(*measured.calls.lock().unwrap());
    result["requested_model"] = json!(model);
    result["shutdown_error"] = json!(shutdown.err().map(|error| error.to_string()));
    result["candidate"] = source_digests(&source);
    save(Some(&report), &result);
    result["judge"] = judge(&root, &workspace).await;
    save(Some(&report), &result);
}
