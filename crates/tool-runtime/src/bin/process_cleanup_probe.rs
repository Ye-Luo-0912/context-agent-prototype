//! Internal Linux process-lifecycle fixture, driven through CARGO_BIN_EXE.
#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
fn main() {
    agent_process::watchdog::run_if_armed_and_exit();
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(run());
}

#[cfg(target_os = "linux")]
async fn run() {
    use agent_contracts::*;
    use serde_json::json;
    let root = std::path::PathBuf::from(std::env::args_os().nth(1).unwrap());
    let mode = std::env::args().nth(2).unwrap();
    std::fs::create_dir_all(&root).unwrap();
    let workspace = agent_workspace::Workspace::open(&root).await.unwrap();
    let mut config = tool_runtime::ToolLifecycleConfig::default();
    config.always_loaded.push("process.run".into());
    let dispatcher =
        tool_runtime::BuiltinToolDispatcher::with_config_recipes_and_host_death_watchdog(
            workspace.clone(),
            config,
            tool_runtime::VerificationRecipes::default(),
            true,
        );
    let script = r#"
import errno, json, os, pathlib, subprocess, sys, time
def record(pid, name):
    stat = pathlib.Path('/proc/%d/stat' % pid).read_text().rsplit(')', 1)[1].split()
    token = pathlib.Path('/proc/sys/kernel/random/boot_id').read_text().strip() + ':' + stat[19]
    pathlib.Path(name).write_text(json.dumps({'pid':pid,'identity_token':token}))
record(os.getpid(), 'root.json')
try:
    escaped = subprocess.Popen([sys.executable, '-I', '-c', 'import time; time.sleep(60)'], start_new_session=True, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    record(escaped.pid, 'escape.json')
    result = 'escaped'
except OSError as error:
    assert error.errno == errno.EPERM
    result = 'denied'
child = subprocess.Popen([sys.executable, '-I', '-c', 'import time; time.sleep(60)'])
record(child.pid, 'normal.json')
pathlib.Path('ready').write_text(result)
time.sleep(60)
"#;
    let python =
        tool_runtime::resolve_python_interpreter(&[tool_runtime::PYTHON_EXECUTABLE_ENV]).unwrap();
    let session_mode = mode.starts_with("session-");
    let script = script.to_owned();
    let script = if mode == "session-exit" {
        let mut script = script;
        let index = script.rfind("time.sleep(60)").unwrap();
        script.replace_range(index..index + 14, "time.sleep(.5)");
        script
    } else {
        script
    };
    let arguments = if session_mode {
        json!({"action":"start","argv":python.command_argv(["-I", "-c", &script])})
    } else {
        json!({"argv":python.command_argv(["-I", "-c", &script]),"timeout_ms":if mode=="timeout" {1500} else {60000}})
    };
    let run_id = RunId::new();
    let context = OperationEffectContext {
        effect_id: EffectId::new(),
        identity: ToolOperationIdentity {
            run_id,
            task_id: Some(TaskId::new()),
            turn_id: TurnId::new(),
            scope_id: None,
            operation_id: OperationId::new(),
            generation: 1,
            call_id: "linux-cleanup".into(),
            tool_name: if session_mode {
                "process.session"
            } else {
                "process.run"
            }
            .into(),
            argument_digest: ArgumentDigest::from_json(&arguments),
        },
    };
    let cancel = CancellationToken::new();
    std::fs::write(
        root.join("context.json"),
        serde_json::to_vec(&context).unwrap(),
    )
    .unwrap();
    if mode == "cancel" {
        let token = cancel.clone();
        let root = root.clone();
        tokio::spawn(async move {
            while !root.join("ready").exists() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            token.cancel();
        });
    }
    let result = dispatcher
        .execute(ToolExecutionRequest {
            run_id,
            call: ToolCall {
                id: "linux-cleanup".into(),
                name: context.identity.tool_name.clone(),
                arguments,
            },
            effect_context: Some(context.clone()),
            cancel,
        })
        .await
        .unwrap();
    let ToolOutcome::Value(output) = result else {
        panic!("native process must return a value");
    };
    if session_mode {
        assert!(output.ok);
        while !root.join("ready").exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        std::fs::write(
            root.join("session-admitted"),
            "start returned with durable spawn",
        )
        .unwrap();
        if mode == "session-host-death" {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            return;
        }
        let session_id = output.metadata["session_id"].as_str().unwrap();
        if mode == "session-drain" {
            dispatcher.shutdown().await.unwrap();
        } else {
            let action = if mode == "session-exit" {
                "poll"
            } else {
                "stop"
            };
            let arguments = json!({"action":action,"session_id":session_id,"wait_ms":if action=="poll" {2000} else {0}});
            if action == "poll" {
                tokio::time::sleep(std::time::Duration::from_millis(650)).await;
            }
            let invocation = OperationEffectContext {
                effect_id: EffectId::new(),
                identity: ToolOperationIdentity {
                    operation_id: OperationId::new(),
                    call_id: action.into(),
                    argument_digest: ArgumentDigest::from_json(&arguments),
                    ..context.identity.clone()
                },
            };
            let result = dispatcher
                .execute(ToolExecutionRequest {
                    run_id,
                    call: ToolCall {
                        id: action.into(),
                        name: "process.session".into(),
                        arguments,
                    },
                    effect_context: Some(invocation),
                    cancel: CancellationToken::new(),
                })
                .await
                .unwrap();
            let ToolOutcome::Value(output) = result else {
                panic!("expected session value")
            };
            assert!(output.ok, "{output:?}");
            dispatcher.shutdown().await.unwrap();
        }
    } else {
        assert!(!output.ok);
    }
    assert!(matches!(
        workspace.reconcile(&context).unwrap(),
        EffectReconciliation::CompletedValue { .. }
    ));
    println!(
        "{}",
        json!({"mode":mode,"outcome":output.metadata["outcome"],"tree_acknowledged":true})
    );
}
