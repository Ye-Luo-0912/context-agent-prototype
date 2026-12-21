//! N5 end-to-end: the host's `--restore-latest` startup consumes the real
//! runtime checkpoint store, not bare JSON.
//!
//! The save side composes a real runtime, runs one turn, and saves through
//! the same atomic envelope store the TUI's `/checkpoint` uses, so the
//! artifact on disk is the genuine `runtime-checkpoint-envelope-v1` form
//! (header + checksum + payload). The restore side then runs exactly what
//! `agent-host --restore-latest` runs —
//! [`agent_host::resolve_latest_verified_checkpoint`] followed by the full
//! [`agent_runtime::RuntimeInstance::restore`] transaction — and the
//! original task identity must come back with an explicit continue
//! available. A corrupt store must fail closed instead of restoring a
//! guessed state.

use std::sync::Arc;
use std::time::Duration;

use agent_compose::{ComposeConfig, ContextPolicy, HostToolPolicyRegistry, compose};
use agent_contracts::{ModelTransport, RunId, RuntimeEvent, TaskId};
use agent_core::{PolicyApprovalGate, TaskApprovalGate};
use agent_runtime::{CheckpointStore, RUNTIME_CHECKPOINT_VERSION, RunMetadata, RuntimeCheckpoint};
use agent_workspace::Workspace;

/// The demo mock the host binary itself uses in demo mode: one canned
/// read-only `fs.list` round, then a plain final, so the turn is real
/// (kernel + tools + approval) without needing provider credentials or
/// standing write grants.
fn demo_model() -> Arc<dyn ModelTransport> {
    Arc::new(agent_compose::MockModelTransport)
}

/// The host binary's composition shape, reduced to what a restore test
/// needs: persistent journal and effect-reservation journal across the
/// restart, real builtin tools, read-only base approval (the writes would
/// need grants; this flow stays read-only), and the workspace artifact
/// store that backs the automatic safe-point store.
async fn host_config(
    root: &std::path::Path,
    model: Arc<dyn ModelTransport>,
) -> anyhow::Result<ComposeConfig> {
    host_config_for_workspace(Workspace::open(root).await?, model).await
}

async fn host_config_for_workspace(
    workspace: Workspace,
    model: Arc<dyn ModelTransport>,
) -> anyhow::Result<ComposeConfig> {
    let journal = Arc::new(
        agent_storage::FileEventJournal::open(workspace.state_dir().join("traces")).await?,
    );
    let recipes = Arc::new(tool_runtime::VerificationRecipes::discover(&workspace)?);
    let host_policies = Arc::new(
        HostToolPolicyRegistry::with_builtins_and_verification(&recipes)
            .map_err(anyhow::Error::msg)?,
    );
    let task_gate = Arc::new(
        TaskApprovalGate::new(Arc::new(PolicyApprovalGate::read_only()))
            .with_host_policies(host_policies.clone()),
    );
    // The host binary's default policy is Rolling, and it tracks the focused
    // task (ROLLING-FOCUS): the kernel's restore-side focus authority check
    // reads `diagnostics.focus_task_id`, so an active-task checkpoint
    // restores under the default profile instead of being irrecoverably
    // refused.
    let context_engine = agent_compose::build_context_engine(
        ContextPolicy::Rolling,
        workspace.state_dir(),
        None,
        None,
        &agent_compose::MaintenanceBudget::default(),
        None,
    )
    .await?;
    let base_tools = Arc::new(
        tool_runtime::BuiltinToolDispatcher::with_config_and_verification_recipes(
            workspace.clone(),
            Default::default(),
            (*recipes).clone(),
        ),
    );
    let reservation = workspace
        .state_dir()
        .join("authority")
        .join("broker-reservations.jsonl");
    Ok(ComposeConfig {
        provider_profile_digest: None,
        cache_routing: None,
        defer_proof_refresh: false,
        shadow_context_frame: false,
        workspace: workspace.clone(),
        context_engine,
        model,
        approval: task_gate,
        base_tools,
        capability_aware: true,
        journal: Some(journal),
        artifact_store: Some(Arc::new(workspace.clone())),
        output_broker: None,
        max_tool_rounds: None,
        project_task_progress: true,
        project_settlement: false,
        settlement_projection_diagnostics: false,
        project_completion_opportunity: false,
        recovery_surface: false,
        host_policies: Some(host_policies),
        effect_reservation_journal: Some(reservation),
        verification_recipes: Some(recipes.clone()),
        project_proof_refresh: false,
        // Harness composition: no watchdog dispatch in this executable.
        host_death_watchdog: false,
        mcp_servers: Vec::new(),
        plugins: None,
    })
}

async fn wait_for(
    events: &mut tokio::sync::broadcast::Receiver<agent_contracts::RuntimeEventEnvelope>,
    matches: impl Fn(&RuntimeEvent) -> bool,
    what: &str,
) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        if events
            .try_recv()
            .is_ok_and(|envelope| matches(&envelope.event))
        {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the runtime never {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Save → end process → `--restore-latest` → explicit continue, across two
/// real compositions on one workspace. The saved artifact is the store's
/// genuine envelope form, and whichever newest artifact verifies is the one
/// restored; the original task identity must survive both.
#[tokio::test]
async fn restore_latest_resumes_the_saved_task_and_continue_works() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().to_path_buf();

    // ---- Session 1: one real turn, then a store envelope checkpoint. ----
    let composed = compose(host_config(&root, demo_model()).await?).await?;
    let checkpoints_dir = composed.workspace.state_dir().join("checkpoints");
    let mut events = composed.subscribe();
    let handle = composed.handle().clone();
    handle.start().await?;
    handle.set_focus("demo: list files".into()).await?;
    handle.user_message("demo: list files".into()).await?;
    wait_for(
        &mut events,
        |event| matches!(event, RuntimeEvent::TurnCompleted),
        "complete the first turn",
    )
    .await;

    let saved = composed.instance.checkpoint().await?;
    let expected_task: TaskId = saved
        .current_task_id
        .expect("an active task after the first turn");
    // The deliberate save rides the runtime's own atomic envelope store —
    // the same write the TUI's `/checkpoint` performs.
    let store = CheckpointStore::new(&checkpoints_dir);
    let stored = store
        .write_atomic(&serde_json::to_vec(&saved)?)
        .await
        .map_err(anyhow::Error::from)?;
    assert!(
        stored.artifact.starts_with("checkpoint-"),
        "store artifact naming: {}",
        stored.artifact
    );
    let on_disk = std::fs::read(checkpoints_dir.join(&stored.artifact))?;
    let header = std::str::from_utf8(&on_disk)?
        .lines()
        .next()
        .unwrap()
        .to_string();
    assert!(
        header.contains("runtime-checkpoint-envelope-v1"),
        "the saved artifact must be a real envelope, got header: {header}"
    );
    composed.shutdown().await?;

    // ---- Session 2: --restore-latest's exact code path, then continue. ----
    let composed = compose(host_config(&root, demo_model()).await?).await?;
    let mut events = composed.subscribe();
    composed.instance.start().await?;
    let (checkpoint, resolved) =
        agent_host::resolve_latest_verified_checkpoint(&checkpoints_dir).await?;
    assert_eq!(
        resolved.parent(),
        Some(checkpoints_dir.as_path()),
        "the resolved checkpoint must come from the workspace store"
    );
    assert_eq!(
        checkpoint.current_task_id.as_ref().map(|id| id.to_string()),
        Some(expected_task.to_string()),
        "the newest verifiable checkpoint must carry the saved task identity"
    );
    // The full cross-plane restore transaction — the same call the host
    // binary and the TUI make; no field picking.
    composed
        .instance
        .restore(checkpoint)
        .await
        .map_err(anyhow::Error::from)?;
    wait_for(
        &mut events,
        |event| matches!(event, RuntimeEvent::RuntimeRestored { .. }),
        "commit the restore",
    )
    .await;

    // The original task identity is back in the restored task table.
    let tasks = composed.handle().list_tasks().await?;
    let restored = tasks
        .iter()
        .find(|task| task.id.to_string() == expected_task.to_string())
        .expect("the restored task table must contain the original task");
    assert_eq!(restored.goal, "demo: list files");

    // Explicit continue is usable: a fresh turn runs and completes on the
    // restored task.
    let continued = composed
        .handle()
        .continue_active_task()
        .await
        .map_err(anyhow::Error::from)?;
    assert_eq!(continued.to_string(), expected_task.to_string());
    wait_for(
        &mut events,
        |event| matches!(event, RuntimeEvent::TurnCompleted),
        "complete the continued turn",
    )
    .await;
    composed.shutdown().await?;
    Ok(())
}

/// The real host composition can reopen the active task without reading a
/// suspended body, and only a verified body can re-enter the working set.
#[tokio::test]
async fn rolling_host_reopens_and_refocuses_archived_task_history() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let composed = compose(host_config(root, demo_model()).await?).await?;
    let mut events = composed.subscribe();
    let handle = composed.handle().clone();
    composed.instance.start().await?;

    handle
        .set_focus("inspect first workspace history".into())
        .await?;
    handle
        .user_message("FIRST_ONLY_CONTEXT_RECEIPT".into())
        .await?;
    wait_for(
        &mut events,
        |event| matches!(event, RuntimeEvent::TurnCompleted),
        "finish first history turn",
    )
    .await;
    let first = composed
        .instance
        .checkpoint()
        .await?
        .current_task_id
        .unwrap();
    handle.suspend_task().await?;
    handle
        .set_focus("inspect second workspace history".into())
        .await?;
    handle
        .user_message("SECOND_ONLY_CONTEXT_RECEIPT".into())
        .await?;
    wait_for(
        &mut events,
        |event| matches!(event, RuntimeEvent::TurnCompleted),
        "finish second history turn",
    )
    .await;
    let saved = composed.instance.checkpoint().await?;
    let second = saved.current_task_id.unwrap();
    assert_ne!(first, second);
    let first_key = first.to_string();
    let second_key = second.to_string();
    let archived = &saved.context["tasks"][&first_key]["archive"];
    let digest = archived["digest"]
        .as_str()
        .expect("first task is archived at the host safe point");
    assert!(
        saved.context["tasks"][&second_key]
            .to_string()
            .contains("SECOND_ONLY_CONTEXT_RECEIPT")
    );
    assert!(
        !saved
            .context
            .to_string()
            .contains("FIRST_ONLY_CONTEXT_RECEIPT")
    );
    let bodies = composed
        .workspace
        .state_dir()
        .join("context-checkpoint-bodies");
    let archived_body = bodies.join(digest);
    let held = bodies.join("test-withheld");
    let store = CheckpointStore::new(composed.workspace.state_dir().join("checkpoints"));
    store.write_atomic(&serde_json::to_vec(&saved)?).await?;
    composed.shutdown().await?;

    // A missing suspended body never turns a restored active task empty.
    std::fs::rename(&archived_body, &held)?;
    let composed = compose(host_config(root, demo_model()).await?).await?;
    composed.instance.start().await?;
    let (snapshot, _) = agent_host::resolve_latest_verified_checkpoint(
        &composed.workspace.state_dir().join("checkpoints"),
    )
    .await?;
    composed.instance.restore(snapshot).await?;
    assert!(composed.handle().activate_task(first).await.is_err());
    let unchanged = composed.instance.checkpoint().await?;
    assert_eq!(unchanged.current_task_id, Some(second));
    assert!(unchanged.context["tasks"][&first_key]["archive"].is_object());

    std::fs::rename(held, archived_body)?;
    composed.handle().activate_task(first).await?;
    let refocused = composed.instance.checkpoint().await?;
    assert_eq!(refocused.current_task_id, Some(first));
    let active = refocused.context["tasks"][&first_key].to_string();
    assert!(active.contains("FIRST_ONLY_CONTEXT_RECEIPT"));
    assert!(!active.contains("SECOND_ONLY_CONTEXT_RECEIPT"));
    assert!(refocused.context["tasks"][&second_key]["archive"].is_object());
    composed.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn rolling_body_collection_preserves_every_retained_revision_and_refuses_incomplete_inventory()
-> anyhow::Result<()> {
    use agent_compose::sessions::NamedSession;
    use agent_workspace::TaskWorkspaceScope;

    let project = tempfile::tempdir()?;
    let operator = tempfile::tempdir()?;
    let named = NamedSession::open(project.path(), operator.path(), "archive-sweep").await?;
    let scope = TaskWorkspaceScope::default();
    let workspace = Workspace::open_with_state_dir(project.path(), named.state_dir()).await?;
    let composed = compose(host_config_for_workspace(workspace, demo_model()).await?).await?;
    let mut events = composed.subscribe();
    let handle = composed.handle().clone();
    composed.instance.start().await?;
    handle.set_focus("first task".into()).await?;
    handle.user_message("first archive revision".into()).await?;
    wait_for(
        &mut events,
        |e| matches!(e, RuntimeEvent::TurnCompleted),
        "finish first task",
    )
    .await;
    let first = composed
        .instance
        .checkpoint()
        .await?
        .current_task_id
        .unwrap();
    handle.suspend_task().await?;
    handle.set_focus("second task".into()).await?;
    handle
        .user_message("stay focused on the second task".into())
        .await?;
    wait_for(
        &mut events,
        |e| matches!(e, RuntimeEvent::TurnCompleted),
        "finish second task",
    )
    .await;
    let old = composed.instance.checkpoint().await?;
    let second = old.current_task_id.unwrap();
    let store = CheckpointStore::new(named.state_dir().join("checkpoints"));
    let old_manifest = store.write_runtime_checkpoint(&old).await?;

    handle.activate_task(first).await?;
    handle
        .user_message("second archive revision".into())
        .await?;
    wait_for(
        &mut events,
        |e| matches!(e, RuntimeEvent::TurnCompleted),
        "edit the first history",
    )
    .await;
    handle.activate_task(second).await?;
    let current = composed.instance.checkpoint().await?;
    store.write_runtime_checkpoint(&current).await?;
    assert!(
        named
            .reclaim_rolling_checkpoint_bodies(&scope)
            .await
            .is_err(),
        "live context store must hold a lease"
    );
    composed.shutdown().await?;

    let digest = |snapshot: &RuntimeCheckpoint| -> String {
        snapshot.context["tasks"][first.to_string()]["archive"]["digest"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let bodies = named.state_dir().join("context-checkpoint-bodies");
    let old_body = bodies.join(digest(&old));
    let current_body = bodies.join(digest(&current));
    assert_ne!(old_body, current_body);
    let orphan =
        bodies.join(agent_contracts::ContentDigest::sha256_bytes(b"test orphan").to_string());
    std::fs::write(&orphan, b"test orphan")?;
    let extra_orphans = (0..2051)
        .map(|index| {
            let body = format!("test body {index}");
            let name = agent_contracts::ContentDigest::sha256_bytes(body.as_bytes());
            let path = bodies.join(name.to_string());
            std::fs::write(&path, body)?;
            Ok::<_, std::io::Error>(path)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let unrecognized = bodies.join("operator-note");
    std::fs::write(&unrecognized, b"not collector-owned")?;
    let checkpoint_dir = named.state_dir().join("checkpoints");
    let old_envelope = std::fs::read(checkpoint_dir.join(&old_manifest.artifact))?;
    for index in 0..65 {
        let name = format!("checkpoint-{index}-{}.json", RunId::new());
        std::fs::write(checkpoint_dir.join(name), &old_envelope)?;
    }
    let corrupt = named
        .state_dir()
        .join("checkpoints")
        .join(format!("checkpoint-1-{}.json", RunId::new()));
    std::fs::write(&corrupt, b"invalid retained manifest")?;
    assert!(
        named.plan_with_scope(false, scope.clone()).await.is_err(),
        "a corrupt retained manifest must block reopen, too"
    );
    assert!(
        named
            .reclaim_rolling_checkpoint_bodies(&scope)
            .await
            .is_err()
    );
    assert!(orphan.is_file() && old_body.is_file() && current_body.is_file());
    assert!(extra_orphans.iter().all(|path| path.is_file()));

    std::fs::remove_file(corrupt)?;
    let original = std::fs::read(&old_body)?;
    let mut corrupted = original.clone();
    corrupted[0] ^= 1;
    std::fs::write(&old_body, corrupted)?;
    assert!(
        named
            .reclaim_rolling_checkpoint_bodies(&scope)
            .await
            .is_err()
    );
    assert!(orphan.is_file() && extra_orphans.iter().all(|path| path.is_file()));
    std::fs::write(&old_body, original)?;
    let (retained, report) = named.reclaim_rolling_checkpoint_bodies(&scope).await?;
    assert!(retained >= 67 && report.deleted > extra_orphans.len());
    // The same complete inventory is used by named-session reopen.
    let reopened = named.plan_with_scope(false, scope.clone()).await?;
    let restored = reopened
        .checkpoint
        .expect("verified checkpoint after sweep");
    assert_eq!(restored.current_task_id, current.current_task_id);
    assert_eq!(restored.snapshot_sequence, current.snapshot_sequence);
    assert!(extra_orphans.iter().all(|path| !path.exists()));
    assert!(
        !orphan.exists() && old_body.is_file() && current_body.is_file() && unrecognized.is_file()
    );

    store
        .write_atomic_bounded(&serde_json::to_vec(&current)?, 1)
        .await?;
    let (retained, report) = named.reclaim_rolling_checkpoint_bodies(&scope).await?;
    assert_eq!(retained, 1);
    assert!(report.deleted >= 1 && !old_body.exists() && current_body.is_file());
    Ok(())
}

/// A decodable idle checkpoint payload, as any real runtime capture would
/// serialize it (no active task, no authority marker). Only its transport
/// matters here: selection and verification semantics, not provenance.
fn idle_checkpoint_payload() -> Vec<u8> {
    let checkpoint = RuntimeCheckpoint {
        version: RUNTIME_CHECKPOINT_VERSION,
        run_metadata: RunMetadata {
            task_workspace_binding: None,
            run_id: RunId::new(),
            created_at_ms: 1,
            provider_profile_digest: String::new(),
            system_policy_pin: None,
        },
        tasks: agent_runtime::TaskManagerSnapshot {
            tasks: Vec::new(),
            active: None,
            completed: Vec::new(),
        },
        current_task_id: None,
        focus_revision: 0,
        last_surface_revision: 0,
        context: serde_json::json!({}),
        capabilities: Vec::new(),
        authority: None,
        snapshot_sequence: 0,
        capability_generation: 0,
        unresolved_ack_debts: Vec::new(),
        event_cover_seq: 0,
        terminal_commit: false,
    };
    serde_json::to_vec(&checkpoint).unwrap()
}

/// Newest artifact corrupt → skipped with a note, the last verifiable one
/// is restored; once every candidate fails, selection fails closed instead
/// of degrading silently.
#[tokio::test]
async fn restore_latest_skips_a_corrupt_newest_and_picks_the_last_verifiable() -> anyhow::Result<()>
{
    let temp = tempfile::tempdir()?;
    let checkpoints_dir = temp.path().to_path_buf();
    let store = CheckpointStore::new(&checkpoints_dir);
    let payload = idle_checkpoint_payload();

    let older = store
        .write_atomic(&payload)
        .await
        .map_err(anyhow::Error::from)?;
    tokio::time::sleep(Duration::from_millis(20)).await;
    let newest = store
        .write_atomic(&payload)
        .await
        .map_err(anyhow::Error::from)?;
    assert_ne!(older.artifact, newest.artifact);

    // Corrupt the newest artifact's payload bytes: the envelope header
    // stays, the checksum no longer matches.
    let newest_path = checkpoints_dir.join(&newest.artifact);
    let mut bytes = std::fs::read(&newest_path)?;
    let last = bytes.len() - 1;
    bytes[last] ^= 0x5A;
    std::fs::write(&newest_path, &bytes)?;

    let (checkpoint, resolved) =
        agent_host::resolve_latest_verified_checkpoint(&checkpoints_dir).await?;
    assert_eq!(
        resolved.file_name().unwrap().to_string_lossy(),
        older.artifact,
        "the corrupt newest candidate must be skipped for the last verifiable one"
    );
    assert_eq!(checkpoint.version, RUNTIME_CHECKPOINT_VERSION);

    // All candidates broken → fail closed.
    let older_path = checkpoints_dir.join(&older.artifact);
    let mut bytes = std::fs::read(&older_path)?;
    bytes.truncate(bytes.len() - 8);
    std::fs::write(&older_path, &bytes)?;
    let error = agent_host::resolve_latest_verified_checkpoint(&checkpoints_dir)
        .await
        .expect_err("a store with no verifiable candidate must fail closed");
    assert!(
        error.to_string().contains("failed verification"),
        "unexpected error: {error}"
    );
    Ok(())
}

/// An empty store is a configuration error, and a store whose only
/// artifacts decode to nothing (checksum-valid envelope, non-checkpoint
/// payload) refuses startup rather than restoring a guess.
#[tokio::test]
async fn restore_latest_fails_closed_on_an_empty_or_unreadable_store() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let checkpoints_dir = temp.path().to_path_buf();

    let error = agent_host::resolve_latest_verified_checkpoint(&checkpoints_dir)
        .await
        .expect_err("an empty store must be a configuration error");
    assert!(
        error.to_string().contains("no verifiable checkpoints"),
        "unexpected error: {error}"
    );

    let store = CheckpointStore::new(&checkpoints_dir);
    store
        .write_atomic(b"definitely not a runtime checkpoint payload")
        .await
        .map_err(anyhow::Error::from)?;
    let error = agent_host::resolve_latest_verified_checkpoint(&checkpoints_dir)
        .await
        .expect_err("a store with only undecodable artifacts must fail closed");
    assert!(
        error.to_string().contains("failed verification"),
        "unexpected error: {error}"
    );
    Ok(())
}
