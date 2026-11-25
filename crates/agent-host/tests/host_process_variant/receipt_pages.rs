use super::*;
use agent_contracts::RuntimeInputId;
use agent_platform_protocol::{
    InputDelivery, TaskInputsRequest, TaskInputsResponse, WorkInputAction, WorkInputReceipt,
};
use std::{ffi::OsStr, path::Path};

const CORRECTED: &str = "Keep the confirmed correction RECEIPT_ORIGINAL.";
const UNPUBLISHED: &str = "Unpublished candidate RECEIPT_BEFORE_SELECTOR.";
const PUBLISHED: &str = "Use the committed correction RECEIPT_AFTER_SELECTOR.";

fn deliver(instruction: &str) -> WorkInputAction {
    WorkInputAction::Deliver {
        instruction: instruction.into(),
        interrupt: false,
        expected_revision: None,
        expected_turn: None,
    }
}

fn page_count(dir: &Path) -> anyhow::Result<usize> {
    let mut count = 0;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if name
            .to_str()
            .is_some_and(|n| n.starts_with("input-receipts-v2-") && n.ends_with(".page"))
        {
            count += 1;
        }
    }
    Ok(count)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn receipt_pages_keep_dedup_pause_and_checkpoint_evidence_after_interrupted_publication()
-> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("repo");
    let home = temp.path().join("sessions");
    std::fs::create_dir(&root)?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let observed = bodies.clone();
    let provider = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            if let Some(body) = read_provider_request(&mut socket).await {
                observed.lock().unwrap().push(body);
                let _ = socket
                    .write_all(ok_sse(&sse_final_text("Ready.")).as_bytes())
                    .await;
            }
        }
    });
    let args = [
        OsStr::new("--sessions-root"),
        home.as_os_str(),
        OsStr::new("--session"),
        OsStr::new("alpha"),
    ];
    let endpoint = procvar_endpoint("receipt-pages-fill");
    let mut host = spawn_host_process(&root, &endpoint, port, &args).await?;
    wait_host_ready(&mut host, &endpoint, "receipt page fill").await?;
    let mut control = connect(&endpoint).await;
    let submitted: WorkSubmitResponse = expect_value(exchange(
        &mut control,
        &request(
            "work",
            "submit",
            WorkSubmitRequest {
                goal: "Keep the original operator constraints.".into(),
                client_request_id: "receipt-page-task".into(),
            },
        ),
    )?);
    let task = submitted.task_id;
    let initial = drive_turn_to_idle(&mut control, 0, "starting receipt task").await?;
    let applied_id = RuntimeInputId::new();
    duplex::input(&mut control, task, applied_id, deliver(CORRECTED))?;
    drive_turn_to_idle(
        &mut control,
        initial.watermark,
        "application of the archived correction",
    )
    .await?;
    let applied = duplex::input(&mut control, task, applied_id, WorkInputAction::Query)?;
    assert_eq!(applied.state, InputDelivery::Applied);
    assert!(applied.prepared_operation.is_some());
    assert_eq!(applied.sequence, Some(1));

    let pause = RuntimeInputId::new();
    let pinned = RuntimeInputId::new();
    assert_eq!(
        duplex::input(&mut control, task, pause, WorkInputAction::Pause)?.state,
        InputDelivery::Paused,
    );
    assert_eq!(
        duplex::input(
            &mut control,
            task,
            pinned,
            deliver("Retain this waiting input.")
        )?
        .sequence,
        Some(3),
    );
    for sequence in 4..=128 {
        let id = RuntimeInputId::new();
        assert_eq!(
            duplex::input(&mut control, task, id, deliver("Withdraw this receipt."))?.sequence,
            Some(sequence)
        );
        assert_eq!(
            duplex::input(&mut control, task, id, WorkInputAction::Withdraw)?.state,
            InputDelivery::Withdrawn
        );
    }
    let session = agent_compose::sessions::NamedSession::inspect(&root, &home, "alpha").await?;
    assert_eq!(page_count(session.state_dir())?, 1);
    drop(control);
    kill_and_confirm_exit(host, "host with a full receipt page and a paused task").await?;

    let dropped_id = RuntimeInputId::new();
    let committed_id = RuntimeInputId::new();
    for (fault, id, action, expected, interrupted_pages, recovered_pages, total) in [
        (
            "receipt-before-selector",
            dropped_id,
            deliver(UNPUBLISHED),
            InputDelivery::Unknown,
            2,
            1,
            128,
        ),
        (
            "receipt-after-selector",
            committed_id,
            deliver(PUBLISHED),
            InputDelivery::Queued,
            2,
            2,
            129,
        ),
        (
            "receipt-after-selector",
            pinned,
            WorkInputAction::Withdraw,
            InputDelivery::Withdrawn,
            3,
            2,
            129,
        ),
    ] {
        let endpoint = procvar_endpoint("receipt-pages-crash");
        let mut host =
            spawn_host_with_fault(&root, &endpoint, port, &args, None, Some(fault)).await?;
        wait_host_ready(&mut host, &endpoint, fault).await?;
        let mut stream = connect(&endpoint).await;
        assert!(duplex::input(&mut stream, task, id, action).is_err());
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(12), host.child.wait())
                .await??
                .code(),
            Some(9)
        );
        drop(stream);
        drop(host);
        assert_eq!(page_count(session.state_dir())?, interrupted_pages);

        let endpoint = procvar_endpoint("receipt-pages-reopen");
        let mut host = spawn_host_process(&root, &endpoint, port, &args).await?;
        wait_host_ready(&mut host, &endpoint, "recover chosen receipt pages").await?;
        assert_eq!(page_count(session.state_dir())?, recovered_pages);
        let mut control = connect(&endpoint).await;
        assert_eq!(
            duplex::input(&mut control, task, id, WorkInputAction::Query)?.state,
            expected
        );
        assert_eq!(
            duplex::input(&mut control, task, pause, WorkInputAction::Query)?.state,
            InputDelivery::Paused
        );
        let duplicate = duplex::input(&mut control, task, applied_id, deliver(CORRECTED))?;
        assert_eq!(duplicate.state, InputDelivery::Applied);
        assert_eq!(duplicate.sequence, applied.sequence);
        assert_eq!(duplicate.prepared_operation, applied.prepared_operation);
        assert_eq!(duplicate.turn_id, applied.turn_id);
        assert!(matches!(
            exchange::<_, _, WorkInputReceipt>(
                &mut control,
                &request(
                    "work",
                    "input",
                    agent_platform_protocol::WorkInputRequest {
                        task_id: task,
                        input_id: applied_id,
                        action: deliver("An ID conflict"),
                    }
                ),
            )?,
            PlatformResponse::Error { .. }
        ));
        let listing: TaskInputsResponse = expect_value(exchange(
            &mut control,
            &request("work", "inputs", TaskInputsRequest { task_id: task }),
        )?);
        assert_eq!(listing.total, total);
        assert_eq!(listing.receipts.len(), 32);
        if id != pinned {
            assert!(
                listing
                    .receipts
                    .iter()
                    .any(|r| r.input_id == pinned && r.state == InputDelivery::Queued)
            );
        } else {
            assert_eq!(
                duplex::input(&mut control, task, committed_id, deliver(PUBLISHED))?.sequence,
                Some(129)
            );
            let before_resume: WorkSnapshotResponse =
                expect_value(exchange(&mut control, &snapshot_request())?);
            assert_eq!(
                duplex::input(&mut control, task, pause, WorkInputAction::Resume)?.state,
                InputDelivery::Resumed
            );
            drive_turn_to_idle(
                &mut control,
                before_resume.watermark,
                "run the recovered correction",
            )
            .await?;
            let adopted = duplex::input(&mut control, task, committed_id, WorkInputAction::Query)?;
            assert_eq!(adopted.state, InputDelivery::Applied);
            assert!(adopted.prepared_operation.is_some());
        }
        eprintln!(
            "{fault} for {expected:?}: {interrupted_pages} pages before restart, {recovered_pages} after"
        );
        drop(control);
        kill_and_confirm_exit(host, "page recovery fixture").await?;
    }

    let requests = bodies.lock().unwrap();
    assert!(requests.iter().any(|body| body.contains(PUBLISHED)));
    assert!(!requests.iter().any(|body| body.contains(UNPUBLISHED)));
    drop(requests);
    provider.abort();
    Ok(())
}
