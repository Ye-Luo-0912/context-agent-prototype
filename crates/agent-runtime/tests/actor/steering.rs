//! F5 acceptance: in-task steering and identity-precise control.
//!
//! Two facts are under test and they are deliberately different facts:
//!
//! * a **submission** may create or re-focus a task; a **correction** may not.
//!   Steering that cannot find the task the caller named refuses instead of
//!   inventing a target or minting new work;
//! * every precise operation compares the caller's expected identity against
//!   the live value INSIDE the actor. A client that snapshots, then commands,
//!   must not be able to act on the state it saw if it has since moved.

use std::sync::Arc;

use agent_contracts::TaskId;
use agent_runtime::{
    CancelOutcome, ContinueOutcome, ContinueReason, SteeringDisposition, SteeringOutcome,
    SteeringRejection, SuspendOutcome, TurnIdentityExpectation,
};

use crate::harness::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn receipt_queries_and_status_remain_live_during_selector_sync() {
    use agent_contracts::{AgentError, AgentResult, RuntimeInputId};
    use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
    use agent_platform_protocol::{InputDelivery, WorkInputAction, WorkInputRequest};
    use agent_runtime::{AuthorityRecoveryServices, ModuleHost, RuntimeInstance, RuntimeServices};
    use std::{
        path::Path,
        sync::{Mutex, mpsc},
        time::{Duration, Instant},
    };
    use tokio::sync::oneshot;

    struct Gate {
        entered: oneshot::Sender<()>,
        release: mpsc::Receiver<()>,
    }
    static GATE: Mutex<Option<Gate>> = Mutex::new(None);

    fn publish(temp: &Path, destination: &Path) -> AgentResult<()> {
        if destination
            .file_name()
            .is_some_and(|name| name == "input-receipts-v2.json")
        {
            let gate = GATE.lock().unwrap().take();
            if let Some(gate) = gate {
                let _ = gate.entered.send(());
                gate.release
                    .recv_timeout(Duration::from_secs(10))
                    .map_err(|e| AgentError::Storage(format!("test publisher gate: {e}")))?;
            }
        }
        agent_storage::publish_synced_file(temp, destination)
    }

    let dir = tempfile::tempdir().unwrap();
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let journal = Arc::new(
        agent_storage::FileOperationJournal::open(workspace.state_dir().join("operations.jsonl"))
            .unwrap()
            .0,
    );
    let mut services = RuntimeServices::try_new(
        CoreAuthorityConfig::default(),
        Arc::new(TestContextEngine),
        Arc::new(SilentModel),
        Arc::new(TestToolDispatcher),
        Arc::new(PolicyApprovalGate::read_only()),
        None,
        AuthorityRecoveryServices::new(journal, None),
    )
    .unwrap()
    .with_artifact_workspace(workspace);
    services.set_state_file_publisher(publish);
    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let instance = RuntimeInstance::spawn(host, services);
    instance.start().await.unwrap();
    let handle = instance.handle();
    handle.enable_durable_turn_admission().await.unwrap();
    handle
        .set_focus("Observe confirmed receipts during a slow disk write".into())
        .await
        .unwrap();
    let task_id = handle
        .status_snapshot()
        .await
        .unwrap()
        .focus_task_id
        .unwrap();
    let pause = handle
        .work_input(WorkInputRequest {
            task_id,
            input_id: RuntimeInputId::new(),
            action: WorkInputAction::Pause,
        })
        .await
        .unwrap();
    assert_eq!(pause.state, InputDelivery::Paused);
    assert!(pause.durable);

    let (seen, entered) = oneshot::channel();
    let (release, waiting) = mpsc::channel();
    *GATE.lock().unwrap() = Some(Gate {
        entered: seen,
        release: waiting,
    });
    let input_id = RuntimeInputId::new();
    let sender = handle.clone();
    let delivery = tokio::spawn(async move {
        sender
            .work_input(WorkInputRequest {
                task_id,
                input_id,
                action: WorkInputAction::Deliver {
                    instruction: "Acknowledge this only after publication".into(),
                    interrupt: false,
                    expected_revision: None,
                    expected_turn: None,
                },
            })
            .await
    });
    tokio::time::timeout(Duration::from_secs(4), entered)
        .await
        .unwrap()
        .unwrap();
    let query = || {
        handle.work_input(WorkInputRequest {
            task_id,
            input_id,
            action: WorkInputAction::Query,
        })
    };
    let started = Instant::now();
    let reads = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(
            handle.status_snapshot(),
            query(),
            handle.input_receipts(task_id)
        )
    })
    .await;
    let elapsed = started.elapsed();
    let acknowledged_while_held = delivery.is_finished();
    release.send(()).unwrap();
    let (status, receipt, listing) = reads.expect("receipt sync blocked reads");
    assert!(!acknowledged_while_held);
    assert_eq!(status.unwrap().focus_task_id, Some(task_id));
    assert_eq!(receipt.unwrap().state, InputDelivery::Unknown);
    assert_eq!(listing.unwrap().total, 1);
    let delivered = delivery.await.unwrap().unwrap();
    assert!(delivered.durable);
    assert_eq!(delivered.state, InputDelivery::Queued);
    assert_eq!(query().await.unwrap().sequence, delivered.sequence);
    eprintln!(
        "three reads while selector publisher was held: {:.2} ms",
        elapsed.as_secs_f64() * 1000.0
    );
    instance.shutdown().await.unwrap();
}

#[tokio::test]
async fn stale_queued_revision_does_not_cancel_the_accepted_correction() {
    use agent_contracts::{
        AgentResult, ModelCapabilities, ModelOutput, ModelRequest, ModelTransport, RuntimeInputId,
    };
    use agent_platform_protocol::{InputDelivery, WorkInputAction, WorkInputRequest};
    use std::time::Duration;
    use tokio::sync::{Mutex, Notify};

    #[derive(Default)]
    struct HeldModel {
        entered: Notify,
        release: Notify,
        requests: Mutex<Vec<ModelRequest>>,
    }

    #[async_trait::async_trait]
    impl ModelTransport for HeldModel {
        fn capabilities(&self) -> ModelCapabilities {
            ModelCapabilities::default()
        }

        async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
            let first = {
                let mut requests = self.requests.lock().await;
                requests.push(request);
                requests.len() == 1
            };
            if first {
                self.entered.notify_one();
                self.release.notified().await;
            }
            Ok(ModelOutput {
                content: "observed current directions".into(),
                tool_calls: vec![],
                usage: Default::default(),
                response_state: None,
            })
        }
    }

    let model = Arc::new(HeldModel::default());
    let (handle, _task) = start(model.clone()).await;
    let mut events = handle.subscribe();
    let initial = handle
        .start_work(
            "Keep the original constraint".into(),
            "revision-race".into(),
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), model.entered.notified())
        .await
        .unwrap();
    let first = RuntimeInputId::new();
    let stale = RuntimeInputId::new();
    for (input_id, instruction) in [(first, "Use the new path"), (stale, "Use the stale path")] {
        let receipt = handle
            .work_input(WorkInputRequest {
                task_id: initial.task_id,
                input_id,
                action: WorkInputAction::Deliver {
                    instruction: instruction.into(),
                    interrupt: false,
                    expected_revision: Some(1),
                    expected_turn: None,
                },
            })
            .await
            .unwrap();
        assert_eq!(receipt.state, InputDelivery::Queued);
    }
    model.release.notify_one();
    wait_for_turn_completed(&mut events).await;

    let receipts = handle
        .input_receipts(initial.task_id)
        .await
        .unwrap()
        .receipts;
    let applied = receipts.iter().find(|r| r.input_id == first).unwrap();
    assert_eq!(applied.state, InputDelivery::Applied);
    assert_eq!(applied.directive_revision, Some(2));
    assert!(applied.prepared_operation.is_some());
    assert_eq!(
        receipts.iter().find(|r| r.input_id == stale).unwrap().state,
        InputDelivery::Rejected
    );
    let requests = model.requests.lock().await;
    assert_eq!(requests.len(), 2);
    let messages = &requests[1].messages;
    assert!(
        messages
            .iter()
            .any(|m| m.content.contains("Use the new path"))
    );
    assert!(
        !messages
            .iter()
            .any(|m| m.content.contains("Use the stale path"))
    );
}

#[tokio::test]
async fn resuming_a_pause_without_a_directive_leaves_the_task_usable() {
    use agent_contracts::RuntimeInputId;
    use agent_platform_protocol::{InputDelivery, WorkInputAction, WorkInputRequest};

    let (handle, _task) = start(Arc::new(SilentModel)).await;
    handle
        .set_focus("New task without dialogue".into())
        .await
        .unwrap();
    let task = handle
        .status_snapshot()
        .await
        .unwrap()
        .focus_task_id
        .unwrap();
    let input_id = RuntimeInputId::new();
    for (action, state) in [
        (WorkInputAction::Pause, InputDelivery::Paused),
        (WorkInputAction::Resume, InputDelivery::Resumed),
    ] {
        let receipt = handle
            .work_input(WorkInputRequest {
                task_id: task,
                input_id,
                action,
            })
            .await
            .unwrap();
        assert_eq!(receipt.state, state);
    }
    assert_eq!(
        handle
            .status_snapshot()
            .await
            .unwrap()
            .continue_readiness
            .reason,
        ContinueReason::NoRetainedDirective
    );

    let mut events = handle.subscribe();
    handle
        .user_message("Begin this task.".into())
        .await
        .unwrap();
    wait_for_turn_completed(&mut events).await;
    assert_eq!(
        handle.status_snapshot().await.unwrap().focus_task_id,
        Some(task)
    );
}

/// Steering is not submission: with nothing active there is no task to correct,
/// and the runtime says so rather than creating one.
#[tokio::test]
async fn steering_never_creates_a_task() {
    let (handle, _task) = start(Arc::new(SilentModel)).await;

    let outcome = handle
        .steer_active_task("tighten the timeout".into(), None)
        .await
        .unwrap();
    assert_eq!(
        outcome,
        SteeringOutcome::Rejected {
            rejection: SteeringRejection::NoActiveTask,
            active_task_id: None,
        }
    );
    assert!(
        handle.list_tasks().await.unwrap().is_empty(),
        "a refused correction must leave no task behind"
    );
}

/// A correction applies to the task the caller named, and the receipt binds to
/// that same task. The task table does not grow: the correction is part of the
/// work already in progress.
#[tokio::test]
async fn steering_applies_to_the_named_active_task() {
    let (handle, _task) = start(Arc::new(SilentModel)).await;
    let mut events = handle.subscribe();

    let submitted = handle
        .start_work("migrate the retry table".into(), "steer-1".into())
        .await
        .unwrap();
    wait_for_turn_completed(&mut events).await;

    let outcome = handle
        .steer_active_task(
            "keep the five second timeout".into(),
            Some(submitted.task_id),
        )
        .await
        .unwrap();
    assert_eq!(
        outcome,
        SteeringOutcome::Accepted {
            disposition: SteeringDisposition::Applied,
            task_id: submitted.task_id,
        }
    );
    wait_for_turn_completed(&mut events).await;
    assert_eq!(
        handle.list_tasks().await.unwrap().len(),
        1,
        "a correction is not a second piece of work"
    );
}

/// The identity guard: a correction aimed at a task the runtime is no longer on
/// is refused, and the refusal names what IS live so the caller can re-target
/// instead of retrying into the wrong task.
#[tokio::test]
async fn steering_refuses_a_stale_task_expectation() {
    let (handle, _task) = start(Arc::new(SilentModel)).await;
    let mut events = handle.subscribe();

    let first = handle
        .start_work("first goal".into(), "steer-a".into())
        .await
        .unwrap();
    wait_for_turn_completed(&mut events).await;
    let second = handle
        .start_work("second goal".into(), "steer-b".into())
        .await
        .unwrap();
    wait_for_turn_completed(&mut events).await;
    assert_ne!(first.task_id, second.task_id);

    let outcome = handle
        .steer_active_task("belongs to the first task".into(), Some(first.task_id))
        .await
        .unwrap();
    assert_eq!(
        outcome,
        SteeringOutcome::Rejected {
            rejection: SteeringRejection::ExpectedTaskMismatch,
            active_task_id: Some(second.task_id),
        },
        "the correction must not be delivered to the task that happens to be current"
    );
}

/// While a turn runs, a correction takes that turn's single input slot and is
/// reported as queued — admitted, not yet executed. A second correction finds
/// the slot taken and is refused rather than silently overwriting the first.
#[tokio::test]
async fn steering_queues_behind_a_running_turn_and_refuses_a_full_slot() {
    let (handle, _task) = start(Arc::new(HangingModel)).await;

    let submitted = handle
        .start_work("long running".into(), "steer-queue".into())
        .await
        .unwrap();

    let queued = handle
        .steer_active_task("first correction".into(), Some(submitted.task_id))
        .await
        .unwrap();
    assert_eq!(
        queued,
        SteeringOutcome::Accepted {
            disposition: SteeringDisposition::Queued,
            task_id: submitted.task_id,
        }
    );

    let refused = handle
        .steer_active_task("second correction".into(), Some(submitted.task_id))
        .await
        .unwrap();
    assert_eq!(
        refused,
        SteeringOutcome::Rejected {
            rejection: SteeringRejection::QueueFull,
            active_task_id: Some(submitted.task_id),
        },
        "a taken correction slot is a typed refusal, never a silent overwrite"
    );

    handle.cancel_turn().await.unwrap();
}

/// Suspend, activate and continue all compare the caller's expectation against
/// the live task, and a mismatch changes nothing at all.
#[tokio::test]
async fn suspend_activate_and_continue_honour_the_expected_task() {
    let (handle, _task) = start(Arc::new(SilentModel)).await;
    let mut events = handle.subscribe();

    let first = handle
        .start_work("first goal".into(), "identity-a".into())
        .await
        .unwrap();
    wait_for_turn_completed(&mut events).await;
    let second = handle
        .start_work("second goal".into(), "identity-b".into())
        .await
        .unwrap();
    wait_for_turn_completed(&mut events).await;

    // Suspending the wrong task suspends nothing.
    assert_eq!(
        handle
            .suspend_task_expecting(Some(first.task_id))
            .await
            .unwrap(),
        SuspendOutcome::ExpectedTaskMismatch {
            active_task_id: Some(second.task_id),
        }
    );
    let status = handle.status_snapshot().await.unwrap();
    assert_eq!(
        status.focus_task_id,
        Some(second.task_id),
        "a refused suspension must leave focus exactly where it was"
    );

    // Suspending the live task returns the identity it suspended.
    assert_eq!(
        handle
            .suspend_task_expecting(Some(second.task_id))
            .await
            .unwrap(),
        SuspendOutcome::Suspended {
            task_id: second.task_id,
        }
    );

    // Activation goes through the same actor and reports what moved.
    let activation = handle.activate_task_reporting(first.task_id).await.unwrap();
    assert_eq!(activation.task_id, first.task_id);
    assert!(!activation.already_active);
    let repeat = handle.activate_task_reporting(first.task_id).await.unwrap();
    assert!(
        repeat.already_active,
        "re-activating the live task must report that nothing moved"
    );

    // Continuing the wrong task starts no turn.
    assert_eq!(
        handle
            .continue_active_task_expecting(Some(second.task_id))
            .await
            .unwrap(),
        ContinueOutcome::ExpectedTaskMismatch {
            active_task_id: Some(first.task_id),
        }
    );
    assert_eq!(
        handle.status_snapshot().await.unwrap().focus_task_id,
        Some(first.task_id)
    );

    // Continuing the live task resumes its retained directive.
    assert!(matches!(
        handle
            .continue_active_task_expecting(Some(first.task_id))
            .await
            .unwrap(),
        ContinueOutcome::Continued { task_id, turn_id }
            if task_id == first.task_id && turn_id != first.turn_id
    ));
    wait_for_turn_completed(&mut events).await;
}

/// A precise cancel must not kill the successor of the turn the client saw. An
/// expectation that no longer matches cancels nothing and reports the live
/// identity; the matching expectation cancels exactly that turn.
#[tokio::test]
async fn cancel_only_stops_the_turn_the_caller_named() {
    let (handle, _task) = start(Arc::new(HangingModel)).await;
    let submitted = handle
        .start_work("long running".into(), "cancel-identity".into())
        .await
        .unwrap();

    // A turn id from another era matches nothing that is live.
    let stale = handle
        .cancel_turn_expecting(Some(TurnIdentityExpectation {
            task_id: Some(submitted.task_id),
            turn_id: Some(agent_contracts::TurnId::new()),
        }))
        .await
        .unwrap();
    match stale {
        CancelOutcome::ExpectedIdentityMismatch {
            active_task_id,
            active_turn_id,
        } => {
            assert_eq!(active_task_id, Some(submitted.task_id));
            assert!(
                active_turn_id.is_some(),
                "the live turn is named so the caller can retry precisely"
            );
        }
        CancelOutcome::Acknowledged(ack) => {
            panic!("a stale turn expectation must not cancel anything, got {ack:?}")
        }
        CancelOutcome::CommitInProgress { .. } => {
            panic!("stale identity should be checked before the commit boundary")
        }
    }

    // The turn the mismatch reported is the one a precise cancel can stop.
    let live_turn = match handle
        .cancel_turn_expecting(Some(TurnIdentityExpectation {
            task_id: Some(submitted.task_id),
            turn_id: None,
        }))
        .await
        .unwrap()
    {
        CancelOutcome::Acknowledged(ack) => ack,
        CancelOutcome::ExpectedIdentityMismatch { .. } => {
            panic!("the live task expectation must match")
        }
        CancelOutcome::CommitInProgress { .. } => panic!("the model is still running"),
    };
    assert!(
        matches!(live_turn, agent_contracts::TurnCancelAck::Cancelled { .. }),
        "cancelling the named task's running turn must reach the durable barrier"
    );

    // Naming a task that is not focused refuses even when a turn exists.
    let foreign = handle
        .cancel_turn_expecting(Some(TurnIdentityExpectation {
            task_id: Some(TaskId::new()),
            turn_id: None,
        }))
        .await
        .unwrap();
    assert!(matches!(
        foreign,
        CancelOutcome::ExpectedIdentityMismatch { .. }
    ));
}

/// The status snapshot answers "can I continue, and if not why" and "what round
/// budget is enforced" without a GUI and without attempting the operation.
#[tokio::test]
async fn status_reports_the_round_budget_and_why_continuation_is_unavailable() {
    let (handle, _task) = start(Arc::new(SilentModel)).await;
    let mut events = handle.subscribe();

    let idle = handle.status_snapshot().await.unwrap();
    assert!(
        idle.max_model_rounds >= 1,
        "the enforced model-round budget must be finite and positive"
    );
    assert_eq!(idle.continue_readiness.reason, ContinueReason::NoActiveTask);
    assert!(!idle.continue_readiness.can_continue);

    let submitted = handle
        .start_work("budget probe".into(), "status-1".into())
        .await
        .unwrap();
    wait_for_turn_completed(&mut events).await;

    let ready = handle.status_snapshot().await.unwrap();
    assert_eq!(ready.continue_readiness.reason, ContinueReason::Ready);
    assert!(ready.continue_readiness.can_continue);
    assert_eq!(ready.focus_task_id, Some(submitted.task_id));

    handle
        .suspend_task_expecting(Some(submitted.task_id))
        .await
        .unwrap();
    let suspended = handle.status_snapshot().await.unwrap();
    assert_eq!(
        suspended.continue_readiness.reason,
        ContinueReason::NoActiveTask,
        "a suspended run reports no continuation instead of offering one"
    );
}
