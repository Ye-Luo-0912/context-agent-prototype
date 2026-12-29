//! One fixture-only focus transition. No model, input, approval or raw
//! checkpoint edits. The trial uses agent-session for all actual turns.
use agent_compose::operator_session::{compose_operator_session, configure_operator_autonomy};
use agent_compose::operator_settings::Settings;
use agent_compose::sessions::NamedSession;
use agent_core::PolicyApprovalGate;
use agent_runtime::CheckpointStore;
use agent_workspace::TaskWorkspaceScope;
use std::sync::Arc;

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    let profile = std::env::args().nth(1).unwrap();
    let expected = std::env::args().nth(2).unwrap();
    let count = std::env::args()
        .nth(3)
        .map(|s| s.parse::<usize>())
        .transpose()?
        .unwrap_or(1);
    // A method cost cohort uses an author, two comparison tasks and
    // eight independent repeats. Keep an explicit bound and verify the
    // exact pre- and post-transition task counts below.
    anyhow::ensure!((1..=11).contains(&count));
    let settings = Settings::load(std::path::Path::new(&profile))?;
    anyhow::ensure!(settings.workspace.canonicalize()? == std::env::current_dir()?.canonicalize()?);
    let session = NamedSession::inspect(&settings.workspace, &settings.state_dir, "cycle").await?;
    let _lock = session.acquire()?;
    let scope = TaskWorkspaceScope::new(settings.isolation_sources.clone())?;
    let plan = session.plan_with_scope(false, scope).await?;
    let policy = settings.system_policy(plan.checkpoint.as_ref())?;
    let runtime = compose_operator_session(
        &settings,
        Arc::new(PolicyApprovalGate::read_only()),
        Some(&plan),
        policy,
    )
    .await?
    .runtime;
    runtime.instance.start().await?;
    configure_operator_autonomy(&runtime, &settings, true, None, None).await?;
    session
        .boot(&runtime.instance, &runtime.workspace, plan.checkpoint)
        .await?;
    let handle = runtime.handle();
    let was = handle.status_snapshot().await?;
    anyhow::ensure!(
        was.focus_task_id.unwrap().to_string() == expected
            && was.tasks.len() == count
            && was.active_turn_id.is_none()
    );
    // Return to the owner to inspect or retire its proposal through the
    // regular task-note lane. Never inject state into the checkpoint.
    let revisit = std::env::args().nth(4);
    if let Some(named) = revisit.as_deref() {
        let desired = named
            .strip_prefix("--return-to=")
            .ok_or_else(|| anyhow::anyhow!("expected return-to"))?;
        let id = was
            .tasks
            .iter()
            .find(|t| t.id.to_string() == desired)
            .ok_or_else(|| anyhow::anyhow!("missing task"))?
            .id;
        anyhow::ensure!(was.focus_task_id != Some(id));
        handle.activate_task(id).await?;
    } else {
        let goal = if count == 1 {
            "Audit the next rollout of the calculator".to_string()
        } else {
            format!("Inspect example project, independent task {}", count + 1)
        };
        handle.set_focus(goal).await?;
    }
    let snapshot = handle.status_snapshot().await?;
    let id = snapshot.focus_task_id.unwrap();
    anyhow::ensure!(
        was.focus_task_id != Some(id)
            && snapshot.tasks.len() == count + usize::from(revisit.is_none())
    );
    if revisit.is_none() {
        let requirements =
            agent_runtime::work::with_task_management_requirement(&[])?.unwrap_or_default();
        handle
            .replace_task_tool_requirements(id, 0, requirements)
            .await?;
    }
    let ck = runtime.instance.checkpoint_for_persistence().await?;
    let store = CheckpointStore::new(runtime.workspace.state_dir().join("checkpoints"));
    store.write_runtime_checkpoint(&ck).await?;
    runtime.shutdown().await?;
    println!("{id}");
    Ok(())
}
