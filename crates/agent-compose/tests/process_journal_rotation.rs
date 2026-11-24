//! A real process.run is in flight when its owning Runtime is forcibly killed.
//! The legacy fixture seeds the old record limit without launching thousands
//! of children. Crossing the limit and recovery use the product entry points.

use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use agent_compose::{ComposeConfig, ComposedRuntime, compose};
use agent_contracts::{
    AgentError, AgentResult, ArgumentDigest, AuthorityRecoveryStatus, ContentDigest, EffectId,
    EffectReconciler, EffectReconciliation, ModelCapabilities, ModelOutput, ModelRequest,
    ModelTransport, OperationEffectContext, OperationId, OperationQueryResult, OperationState,
    RunId, RuntimeEvent, ToolCall, ToolOperationIdentity, TurnId,
};
use agent_core::PolicyApprovalGate;
use agent_workspace::Workspace;
use serde::{Deserialize, Serialize};
use tool_runtime::{BuiltinToolDispatcher, ToolLifecycleConfig};

#[path = "process_journal_rotation/archive_pruning.rs"]
mod archive_pruning;

const LIMIT: u64 = 65_536;
const HOST_ROOT: &str = "AGENT_TEST_PROCESS_ROTATION_ROOT";
const READY: &str = "rotation-ready.json";
const BASE: &str = "process-effects.jsonl";
const NEXT: &str = "process-effects.00000000000000000001.jsonl";

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum LegacyTransition<'a> {
    Spawned {
        context: &'a OperationEffectContext,
        pid: u32,
        identity_token: &'a str,
    },
    ExitedBound {
        context: &'a OperationEffectContext,
        pid: u32,
        identity_token: &'a str,
        exit_code: Option<i32>,
    },
    SegmentStarted {
        nonce: RunId,
    },
    SegmentSealed {
        successor: RunId,
    },
}

#[derive(Serialize)]
struct LegacyRecord<'a> {
    version: u32,
    seq: u64,
    transition: LegacyTransition<'a>,
}

#[derive(Serialize)]
struct LegacyFrame<'a> {
    record: LegacyRecord<'a>,
    checksum: ContentDigest,
}

fn context(run_id: RunId, turn_id: TurnId, call_id: &str) -> OperationEffectContext {
    OperationEffectContext {
        identity: ToolOperationIdentity {
            run_id,
            task_id: None,
            turn_id,
            scope_id: None,
            operation_id: OperationId::new(),
            generation: 1,
            call_id: call_id.into(),
            tool_name: "process.run".into(),
            argument_digest: ArgumentDigest::sha256_bytes(b"fixture"),
        },
        effect_id: EffectId::new(),
    }
}

fn seed_legacy_file(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut file = BufWriter::new(File::create(path).unwrap());
    let mut seq = 0;
    let run_id = RunId::new();
    let turn_id = TurnId::new();
    // One fixed, already-exited PID is deliberately reused across historical
    // effects. Recovery must resolve it by the original context, not the PID.
    const PID: u32 = 4_000_000_000;
    for index in 0..(LIMIT - 2) / 2 {
        let context = context(run_id, turn_id, "historical-process");
        write_legacy(
            &mut file,
            &mut seq,
            LegacyTransition::Spawned {
                context: &context,
                pid: PID,
                identity_token: "1",
            },
        );
        write_legacy(
            &mut file,
            &mut seq,
            LegacyTransition::ExitedBound {
                context: &context,
                pid: PID,
                identity_token: "1",
                exit_code: Some(0),
            },
        );
        if index == (LIMIT - 2) / 2 - 1 {
            // Legacy folds permit an exact duplicate bound exit.
            write_legacy(
                &mut file,
                &mut seq,
                LegacyTransition::ExitedBound {
                    context: &context,
                    pid: PID,
                    identity_token: "1",
                    exit_code: Some(0),
                },
            );
        }
    }
    assert_eq!(seq, LIMIT - 1);
    file.flush().unwrap();
    file.get_ref().sync_all().unwrap();
}

fn write_legacy(file: &mut BufWriter<File>, seq: &mut u64, transition: LegacyTransition<'_>) {
    *seq += 1;
    let record = LegacyRecord {
        version: 1,
        seq: *seq,
        transition,
    };
    let checksum = ContentDigest::sha256_bytes(&serde_json::to_vec(&record).unwrap());
    serde_json::to_writer(&mut *file, &LegacyFrame { record, checksum }).unwrap();
    file.write_all(b"\n").unwrap();
}

struct ProcessModel(Vec<String>);

#[async_trait::async_trait]
impl ModelTransport for ProcessModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            tool_calls: true,
            ..Default::default()
        }
    }

    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        assert!(
            !self.0.is_empty(),
            "the recovery fence must stop before reaching the model"
        );
        if request
            .messages
            .iter()
            .any(|message| message.role == agent_contracts::ModelRole::Tool)
        {
            return Ok(ModelOutput {
                content: "fixture process completed".into(),
                tool_calls: Vec::new(),
                usage: Default::default(),
                response_state: None,
            });
        }
        Ok(ModelOutput {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "in-flight-process".into(),
                name: "process.run".into(),
                arguments: serde_json::json!({"argv": &self.0, "inherit_env": false, "timeout_ms": 60_000}),
            }],
            usage: Default::default(),
            response_state: None,
        })
    }
}

async fn runtime(root: &Path, argv: Vec<String>) -> ComposedRuntime {
    let workspace = Workspace::open(root).await.unwrap();
    let tools = Arc::new(
        BuiltinToolDispatcher::with_config(
            workspace.clone(),
            ToolLifecycleConfig {
                always_loaded: vec!["process.run".into()],
                ..Default::default()
            },
        )
        .unwrap(),
    );
    let mut config = ComposeConfig::product_baseline(
        workspace,
        Arc::new(context_simple::SimpleContextEngine::new(Default::default())),
        Arc::new(ProcessModel(argv)),
        Arc::new(PolicyApprovalGate::permissive()),
        tools,
    );
    config.capability_aware = false;
    config.host_death_watchdog = false;
    let runtime = compose(config).await.unwrap();
    runtime.instance.start().await.unwrap();
    runtime
}

#[derive(Serialize, Deserialize)]
struct Ready {
    in_flight: OperationEffectContext,
    known_exit: OperationEffectContext,
    pid: u32,
}

#[tokio::test]
#[ignore = "subprocess fixture for the rotation crash test"]
async fn rotation_host_fixture() {
    let root = std::path::PathBuf::from(std::env::var_os(HOST_ROOT).unwrap());
    let python = tool_runtime::resolve_python_interpreter(&[]).unwrap();
    let argv = python.command_argv(["-B", "-c", "import os,pathlib,time; pathlib.Path('child.pid').write_text(str(os.getpid())); time.sleep(60)"]);
    let runtime = runtime(&root, argv).await;
    let mut events = runtime.subscribe();
    runtime
        .handle()
        .set_focus("verify durable process rotation".into())
        .await
        .unwrap();
    runtime
        .handle()
        .user_message("Run the bounded process fixture".into())
        .await
        .unwrap();
    let operation = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let RuntimeEvent::OperationAccepted { snapshot } = events.recv().await.unwrap().event
                && snapshot.identity.tool_name == "process.run"
            {
                break snapshot.identity.operation_id;
            }
        }
    })
    .await
    .expect("process.run was not admitted");

    let successor = runtime.workspace.state_dir().join("authority").join(NEXT);
    let pid_path = root.join("child.pid");
    let pid = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if successor.is_file()
                && let Some(pid) = std::fs::read_to_string(&pid_path)
                    .ok()
                    .and_then(|value| value.parse::<u32>().ok())
            {
                break pid;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("process PID or committed successor was never observed");
    let OperationQueryResult::Found { snapshot } =
        runtime.handle().query_operation(operation).await.unwrap()
    else {
        panic!("in-flight operation disappeared");
    };
    let OperationState::Executing {
        effect_id: Some(effect_id),
    } = snapshot.state
    else {
        panic!("operation must be unsettled before the hard kill: {snapshot:?}");
    };
    let in_flight = OperationEffectContext {
        identity: snapshot.identity,
        effect_id,
    };

    // Exercise ordinary durable writes in the successor before killing its
    // owner. This second benign process is observed through Workspace's
    // normal evidence writer and has a fully bound exit.
    let known_exit = context(
        in_flight.identity.run_id,
        in_flight.identity.turn_id,
        "after-rollover",
    );
    let argv = python.command_argv(["-B", "-c", "pass"]);
    let mut finished = std::process::Command::new(&argv[0])
        .args(&argv[1..])
        .spawn()
        .unwrap();
    let finished_pid = finished.id();
    runtime
        .workspace
        .record_process_spawn(&known_exit, finished_pid)
        .unwrap();
    let exit = finished.wait().unwrap();
    assert!(exit.success());
    runtime
        .workspace
        .record_process_exit(&known_exit, finished_pid, exit.code())
        .unwrap();

    let staging = root.join("rotation-ready.tmp");
    std::fs::write(
        &staging,
        serde_json::to_vec(&Ready {
            in_flight,
            known_exit,
            pid,
        })
        .unwrap(),
    )
    .unwrap();
    std::fs::rename(staging, root.join(READY)).unwrap();
    std::future::pending::<()>().await;
}

#[tokio::test]
async fn hard_kill_after_65536_records_preserves_pending_effect_and_recovery_fence() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let authority = root.join(".focus-agent/authority");
    seed_legacy_file(&authority.join(BASE));
    let mut child = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "rotation_host_fixture",
            "--ignored",
            "--nocapture",
        ])
        .env(HOST_ROOT, root)
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let ready: Ready = tokio::time::timeout(Duration::from_secs(35), async {
        loop {
            if let Ok(bytes) = std::fs::read(root.join(READY)) {
                break serde_json::from_slice(&bytes).unwrap();
            }
            assert!(
                child.try_wait().unwrap().is_none(),
                "fixture host exited before it could be killed"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("host did not reach the crash point");
    assert!(agent_process::process_is_running(ready.pid));
    child.kill().await.unwrap();
    let exit = child.wait().await.unwrap();
    assert!(!exit.success());
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt as _;
        assert_eq!(exit.signal(), Some(9));
    }

    let lines = |name| {
        BufReader::new(File::open(authority.join(name)).unwrap())
            .lines()
            .count() as u64
    };
    assert_eq!(lines(BASE), LIMIT + 1); // the last admitted spawn, then the seal
    assert_eq!(lines(NEXT), 3); // successor header, spawn and bound exit
    for _ in 0..2 {
        let runtime = runtime(root, Vec::new()).await;
        let status = runtime.handle().status_snapshot().await.unwrap();
        let AuthorityRecoveryStatus::RecoveryRequired { reason } = status.authority_recovery else {
            panic!("restart cleared the unresolved process fence");
        };
        assert!(
            reason.contains(&ready.in_flight.effect_id.to_string()) && reason.contains("ambiguous"),
            "{reason}"
        );
        assert!(status.authority_recovery_operations.iter().any(|snapshot| {
            snapshot.identity == ready.in_flight.identity && matches!(snapshot.state,
                OperationState::Executing { effect_id: Some(id) } if id == ready.in_flight.effect_id)
        }));
        assert!(matches!(
            runtime.workspace.reconcile(&ready.known_exit).unwrap(),
            EffectReconciliation::CompletedValue { .. }
        ));
        assert!(matches!(
            runtime
                .handle()
                .set_focus("should remain fenced".into())
                .await,
            Err(AgentError::RecoveryRequired(_))
        ));
        assert!(!agent_process::process_is_running(ready.pid));
        runtime.shutdown().await.unwrap();
    }
    eprintln!(
        "65,538 effect records across two segments; exact pending effect and recovery fence survived two restarts"
    );
}
