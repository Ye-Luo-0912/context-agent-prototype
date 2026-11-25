use super::*;
use agent_contracts::{EventJournal, InputLifecycle, RuntimeEvent, RuntimeInputId, TaskId};
use agent_platform_protocol::{InputDelivery, WorkInputAction, WorkInputReceipt, WorkInputRequest};
use agent_platform_protocol::{WorkEventNotification, WorkSubscribeRequest, WorkSubscribeResponse};
use std::ffi::OsStr;

const ORIGINAL: &str = "Inspect the fixture and finish the original instruction.";
const CORRECTION: &str = "CORRECTION_X275: leave old-plan.txt untouched. Only explain.";
const STALE: &str = "STALE_REVISION_277: act on the old directive instead.";
const DRAFT: &str = "The first generation is working. ";

pub(super) fn input(
    stream: &mut (impl Read + Write),
    task: TaskId,
    id: RuntimeInputId,
    action: WorkInputAction,
) -> anyhow::Result<WorkInputReceipt> {
    let command = WorkInputRequest {
        task_id: task,
        input_id: id,
        action,
    };
    Ok(expect_value(exchange(
        stream,
        &request("work", "input", command),
    )?))
}

fn verify_queue_controls(
    control: &mut (impl Read + Write),
    task: TaskId,
    id: RuntimeInputId,
) -> anyhow::Result<()> {
    let conflicting = WorkInputRequest {
        task_id: task,
        input_id: id,
        action: WorkInputAction::Deliver {
            instruction: "different payload".into(),
            interrupt: false,
            expected_revision: None,
            expected_turn: None,
        },
    };
    assert!(matches!(
        exchange::<_, _, WorkInputReceipt>(control, &request("work", "input", conflicting))?,
        PlatformResponse::Error { .. }
    ));
    let second = RuntimeInputId::new();
    assert_eq!(
        input(
            control,
            task,
            second,
            WorkInputAction::Deliver {
                instruction: "withdraw me".into(),
                interrupt: false,
                expected_revision: None,
                expected_turn: None,
            }
        )?
        .state,
        InputDelivery::Queued
    );
    assert_eq!(
        input(control, task, second, WorkInputAction::Withdraw)?.state,
        InputDelivery::Withdrawn
    );
    let listing: agent_platform_protocol::TaskInputsResponse = expect_value(exchange(
        control,
        &request(
            "work",
            "inputs",
            agent_platform_protocol::TaskInputsRequest { task_id: task },
        ),
    )?);
    assert_eq!(listing.total, 2);
    assert_eq!(listing.receipts[0].input_id, id);
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Scenario {
    NextBoundary,
    Measure,
    Burst,
    Immediate,
    KillAfterReceipt,
    KillBeforeCheckpoint,
    KillAfterCheckpoint,
    StaleRevision,
    StaleRevisionAfterCheckpoint,
}

async fn probe(scenario: Scenario) -> anyhow::Result<Option<[f64; 3]>> {
    let fault = match scenario {
        Scenario::KillBeforeCheckpoint => Some("steering-before-checkpoint"),
        Scenario::KillAfterCheckpoint | Scenario::StaleRevisionAfterCheckpoint => {
            Some("steering-after-checkpoint")
        }
        _ => None,
    };
    let kill_at_ack = scenario == Scenario::KillAfterReceipt;
    let revision_race = matches!(
        scenario,
        Scenario::StaleRevision | Scenario::StaleRevisionAfterCheckpoint
    );
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("repo");
    let home = temp.path().join("sessions");
    std::fs::create_dir(&root)?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let (release, _) = watch::channel(false);
    let server_release = release.clone();
    let observed = Arc::new(Mutex::new(Vec::<bool>::new()));
    let sent = observed.clone();
    let server = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let Some(body) = read_provider_request(&mut socket).await else {
                continue;
            };
            let mut gate = server_release.subscribe();
            let count = {
                let mut requests = sent.lock().unwrap();
                requests.push(body.contains("CORRECTION_X275"));
                if scenario == Scenario::Burst && requests.len() > 1 {
                    assert!(
                        body.contains("BURST_SECOND_276"),
                        "wire omitted a queued correction"
                    );
                }
                assert!(
                    !body.contains(STALE),
                    "a stale directive reached the provider"
                );
                requests.len()
            };
            tokio::spawn(async move {
                if count == 1 {
                    let delta =
                        json!({"type":"response.output_text.delta","output_index":0,"delta":DRAFT});
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\nevent: response.output_text.delta\r\ndata: {delta}\r\n\r\n"
                    );
                    socket.write_all(header.as_bytes()).await.unwrap();
                    socket.flush().await.unwrap();
                    if !*gate.borrow() {
                        let _ = gate.changed().await;
                    }
                    let rest = sse_tool_call(
                        "old-allowed-write",
                        "fs.write",
                        json!({"path":"old-plan.txt","content":"from the old generation"}),
                    );
                    let _ = socket.write_all(rest.as_bytes()).await;
                } else {
                    let _ = socket
                        .write_all(ok_sse(&sse_final_text("This turn has ended.")).as_bytes())
                        .await;
                }
                let _ = socket.shutdown().await;
            });
        }
    });
    let args = [
        OsStr::new("--sessions-root"),
        home.as_os_str(),
        OsStr::new("--session"),
        OsStr::new("alpha"),
    ];
    let endpoint = procvar_endpoint("duplex-held");
    let mut host = spawn_host_with_fault(&root, &endpoint, port, &args, None, fault).await?;
    wait_host_ready(&mut host, &endpoint, "held host").await?;
    let mut events = connect(&endpoint).await;
    let _: WorkSubscribeResponse = expect_value(exchange(
        &mut events,
        &request(
            "work",
            "subscribe",
            WorkSubscribeRequest {
                replay_after_seq: None,
            },
        ),
    )?);
    let delta_seen = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        loop {
            let frame = agent_host::read_frame(&mut events)?
                .ok_or_else(|| anyhow::anyhow!("event stream closed"))?;
            let frame: PlatformEnvelope<WorkEventNotification> = serde_json::from_slice(&frame)?;
            let env = frame.payload.envelope;
            if let RuntimeEvent::ModelDelta { delta, .. } = env.event
                && delta.contains(DRAFT.trim())
            {
                return Ok((env.run_id, env.seq, events));
            }
        }
    });
    let mut control = connect(&endpoint).await;
    let work: WorkSubmitResponse = expect_value(exchange(
        &mut control,
        &request(
            "work",
            "submit",
            WorkSubmitRequest {
                goal: ORIGINAL.into(),
                client_request_id: "init".into(),
            },
        ),
    )?);
    let (run, first_delta_sequence, mut events) =
        tokio::time::timeout(Duration::from_secs(12), delta_seen).await???;
    let id = RuntimeInputId::new();
    let deliver = || WorkInputAction::Deliver {
        instruction: CORRECTION.into(),
        interrupt: scenario == Scenario::Immediate,
        expected_revision: revision_race.then_some(1),
        expected_turn: None,
    };
    let started = std::time::Instant::now();
    let timing = (scenario == Scenario::Measure).then(|| {
        tokio::task::spawn_blocking(move || -> anyhow::Result<[f64; 2]> {
            let mut applied = None;
            loop {
                let bytes = agent_host::read_frame(&mut events)?
                    .ok_or_else(|| anyhow::anyhow!("timing event stream closed"))?;
                let notice: PlatformEnvelope<WorkEventNotification> =
                    serde_json::from_slice(&bytes)?;
                match notice.payload.envelope.event {
                    RuntimeEvent::UserMessageAccepted { input }
                        if input.input_id == Some(id)
                            && input.lifecycle == InputLifecycle::Applied =>
                    {
                        applied = Some(started.elapsed().as_secs_f64() * 1000.0)
                    }
                    RuntimeEvent::ModelDelta { delta, .. } if delta.contains("This turn") => {
                        return Ok([
                            applied.expect("applied event before new text"),
                            started.elapsed().as_secs_f64() * 1000.0,
                        ]);
                    }
                    _ => {}
                }
            }
        })
    });
    let receipt = input(&mut control, work.task_id, id, deliver())?;
    let ack_ms = started.elapsed().as_secs_f64() * 1000.0;
    if scenario == Scenario::Measure {
        release.send_replace(true);
    }
    assert!(receipt.durable);
    assert_eq!(receipt.state, InputDelivery::Queued);
    let duplicate = input(&mut control, work.task_id, id, deliver())?;
    assert_eq!(duplicate.sequence, receipt.sequence);
    let second_id = RuntimeInputId::new();
    if scenario == Scenario::Burst || revision_race {
        let next = input(
            &mut control,
            work.task_id,
            second_id,
            WorkInputAction::Deliver {
                instruction: if revision_race {
                    STALE.into()
                } else {
                    "Also preserve BURST_SECOND_276.".into()
                },
                interrupt: false,
                expected_revision: revision_race.then_some(1),
                expected_turn: None,
            },
        )?;
        assert_eq!(next.state, InputDelivery::Queued);
        assert!(next.sequence > receipt.sequence);
    } else if !matches!(scenario, Scenario::Immediate | Scenario::Measure) {
        verify_queue_controls(&mut control, work.task_id, id)?;
    }
    let snap: WorkSnapshotResponse = expect_value(exchange(&mut control, &snapshot_request())?);
    assert_eq!(snap.run_id, run);
    assert!(!root.join("old-plan.txt").exists());
    let mut reopened_run = None;

    if kill_at_ack || fault.is_some() {
        drop(control);
        if fault.is_some() {
            release.send_replace(true);
            let status = tokio::time::timeout(Duration::from_secs(15), host.child.wait()).await??;
            assert_eq!(status.code(), Some(9));
            drop(host);
        } else {
            kill_and_confirm_exit(host, "host killed with a queued correction").await?;
            release.send_replace(true);
        }
        let endpoint = procvar_endpoint("duplex-cold");
        host = spawn_host_process(&root, &endpoint, port, &args).await?;
        wait_host_ready(&mut host, &endpoint, "restored host").await?;
        control = connect(&endpoint).await;
        let snap: WorkSnapshotResponse = expect_value(exchange(&mut control, &snapshot_request())?);
        reopened_run = Some(snap.run_id);
        assert_eq!(snap.focus.as_ref().map(|f| f.task_id), Some(work.task_id));
        let expected = if fault == Some("steering-after-checkpoint") {
            InputDelivery::Applied
        } else {
            InputDelivery::Queued
        };
        assert_eq!(
            input(&mut control, work.task_id, id, WorkInputAction::Query)?.state,
            expected
        );
        assert_eq!(
            input(&mut control, work.task_id, id, deliver())?.sequence,
            receipt.sequence
        );
        let pause = RuntimeInputId::new();
        assert_eq!(
            input(&mut control, work.task_id, pause, WorkInputAction::Pause)?.state,
            InputDelivery::Paused
        );
        assert_eq!(
            input(&mut control, work.task_id, id, WorkInputAction::Query)?.state,
            expected
        );
        assert_eq!(
            input(&mut control, work.task_id, pause, WorkInputAction::Resume)?.state,
            InputDelivery::Resumed
        );
    } else if scenario != Scenario::Immediate {
        release.send_replace(true);
    }
    // Resume can acknowledge an existing queue before the corrected turn
    // reaches the provider. Observe the same handoff after a cold restart.
    let wait = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            // A stale write would still be detected even if approved.
            answer_pending_approval(&mut control).await?;
            if observed.lock().unwrap().iter().any(|seen| *seen) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        anyhow::Ok(())
    })
    .await;
    if wait.is_err() {
        let session = agent_compose::sessions::NamedSession::inspect(&root, &home, "alpha").await?;
        let journal =
            agent_storage::FileEventJournal::open(session.state_dir().join("traces")).await?;
        let (rows, _) = journal.read_tail(run, 128).await?.unwrap_or_default();
        for row in rows {
            match row.event {
                RuntimeEvent::RecoveryRequired
                | RuntimeEvent::Warning { .. }
                | RuntimeEvent::Error { .. }
                | RuntimeEvent::TurnCommitFailed { .. }
                | RuntimeEvent::UserMessageAccepted { .. } => eprintln!("{:?}", row.event),
                _ => {}
            }
        }
        anyhow::bail!(
            "{scenario:?}: timed out waiting for corrected request; wire={:?}",
            observed.lock().unwrap()
        );
    }
    wait??;
    release.send_replace(true);
    let after_sequence = if reopened_run.is_some() {
        0
    } else {
        first_delta_sequence
    };
    drive_turn_to_idle(&mut control, after_sequence, "corrected task").await?;
    let applied = input(&mut control, work.task_id, id, WorkInputAction::Query)?;
    assert_eq!(applied.state, InputDelivery::Applied);
    assert!(applied.directive_revision.is_some());
    if scenario == Scenario::Burst {
        let second = input(
            &mut control,
            work.task_id,
            second_id,
            WorkInputAction::Query,
        )?;
        assert_eq!(second.state, InputDelivery::Applied);
        assert!(second.prepared_operation.is_some());
        assert!(second.directive_revision > applied.directive_revision);
    } else {
        assert!(applied.prepared_operation.is_some());
    }
    if revision_race {
        let rejected = input(
            &mut control,
            work.task_id,
            second_id,
            WorkInputAction::Query,
        )?;
        assert!(rejected.durable);
        assert_eq!(rejected.state, InputDelivery::Rejected);
        assert!(rejected.prepared_operation.is_none());
        assert_eq!(applied.directive_revision, Some(2));
    }
    assert!(!root.join("old-plan.txt").exists());
    assert_eq!(observed.lock().unwrap().as_slice(), [false, true]);
    drop(control);
    kill_and_confirm_exit(host, "final fixture host").await?;
    if scenario == Scenario::StaleRevisionAfterCheckpoint {
        let endpoint = procvar_endpoint("duplex-rejected");
        let mut reopened = spawn_host_process(&root, &endpoint, port, &args).await?;
        wait_host_ready(&mut reopened, &endpoint, "rejected receipt host").await?;
        let mut control = connect(&endpoint).await;
        let queried = input(
            &mut control,
            work.task_id,
            second_id,
            WorkInputAction::Query,
        )?;
        assert!(queried.durable);
        assert_eq!(queried.state, InputDelivery::Rejected);
        assert!(queried.prepared_operation.is_none());
        assert_eq!(observed.lock().unwrap().as_slice(), [false, true]);
        drop(control);
        kill_and_confirm_exit(reopened, "host reopened with a rejected receipt").await?;
    }
    let session = agent_compose::sessions::NamedSession::inspect(&root, &home, "alpha").await?;
    let journal = agent_storage::FileEventJournal::open(session.state_dir().join("traces")).await?;
    let mut facts = Vec::new();
    for run_id in std::iter::once(run).chain(reopened_run) {
        let (rows, complete) = journal
            .read_tail(run_id, 512)
            .await?
            .ok_or_else(|| anyhow::anyhow!("no trace for {id}"))?;
        assert!(complete);
        for row in rows {
            let fact = match &row.event {
                RuntimeEvent::UserMessageAccepted { input } if input.input_id == Some(id) => {
                    Some(format!("correction:{:?}", input.lifecycle))
                }
                RuntimeEvent::ToolStarted { call } if call.id == "old-allowed-write" => {
                    Some("old_tool_started".to_owned())
                }
                RuntimeEvent::ToolFinished { output, .. }
                    if output.call_id == "old-allowed-write" =>
                {
                    Some(format!("old_tool_finished_ok={}", output.ok))
                }
                RuntimeEvent::TurnCompleted => Some("turn_completed".to_owned()),
                RuntimeEvent::UserMessageAccepted { input }
                    if input.lifecycle == InputLifecycle::Rejected =>
                {
                    Some("second_rejected".to_owned())
                }
                _ => None,
            };
            if let Some(fact) = fact {
                facts.push(json!([run_id, row.seq, fact]));
            }
        }
    }
    assert_eq!(
        facts
            .iter()
            .filter(|row| row[2] == "correction:Applied")
            .count(),
        usize::from(fault != Some("steering-after-checkpoint"))
    );
    assert!(!facts.iter().any(|row| row[2] == "old_tool_started"));
    server.abort();
    if let Some(timing) = timing {
        let [applied, first] = tokio::time::timeout(Duration::from_secs(5), timing).await???;
        return Ok(Some([ack_ms, applied, first]));
    }
    Ok(None)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn durable_input_preempts_old_actions_and_survives_a_cold_restart() -> anyhow::Result<()> {
    for scenario in [
        Scenario::NextBoundary,
        Scenario::Burst,
        Scenario::Immediate,
        Scenario::KillAfterReceipt,
        Scenario::KillBeforeCheckpoint,
        Scenario::KillAfterCheckpoint,
    ] {
        probe(scenario).await?;
        eprintln!("verified {scenario:?}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stale_revision_never_supersedes_the_current_directive() -> anyhow::Result<()> {
    for scenario in [
        Scenario::StaleRevision,
        Scenario::StaleRevisionAfterCheckpoint,
    ] {
        probe(scenario).await?;
        eprintln!("verified {scenario:?}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "local operator latency measurement, fresh named session per sample"]
async fn measure_input_delivery_latency() -> anyhow::Result<()> {
    let mut samples = Vec::new();
    for _ in 0..20 {
        samples.push(probe(Scenario::Measure).await?.expect("timed fixture"));
    }
    for (index, name) in ["durable_ack", "applied_event", "first_corrected_delta"]
        .iter()
        .enumerate()
    {
        let mut sorted = samples
            .iter()
            .map(|sample| sample[index])
            .collect::<Vec<_>>();
        sorted.sort_by(f64::total_cmp);
        eprintln!(
            "{name} ms n=20 P50={:.2} P95={:.2} P99={:.2}",
            sorted[9], sorted[18], sorted[19]
        );
    }
    Ok(())
}
