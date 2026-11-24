#![cfg(target_os = "linux")]
use agent_process::{CommandChild, ProcessCleanupOutcome, ProcessState, inspect_process};
use std::{
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[test]
fn inherited_filter_blocks_detach_but_keeps_ordinary_descendants_managed() {
    let dir = tempfile::tempdir().unwrap();
    let script = r#"
import errno, os, pathlib, subprocess, sys, time
root = pathlib.Path(sys.argv[1])
for op in (lambda: os.setsid(), lambda: os.setpgid(0, 0)):
    try:
        op()
        raise AssertionError('managed process detached')
    except OSError as error:
        assert error.errno == errno.EPERM
try:
    subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'], start_new_session=True)
    raise AssertionError('descendant escaped through a new session')
except OSError as error:
    assert error.errno == errno.EPERM
child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'])
(root/'child.pid').write_text(str(child.pid))
(root/'ready').write_text('detach denied; ordinary fork succeeded')
time.sleep(60)
"#;
    let python = std::env::var_os("AGENT_PYTHON").unwrap_or_else(|| "python3".into());
    let mut command = Command::new(python);
    command
        .args(["-I", "-c", script])
        .arg(dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = CommandChild::spawn(&mut command).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !dir.path().join("ready").exists() {
        assert!(
            child.try_wait().unwrap().is_none(),
            "the managed probe exited before its containment assertions passed"
        );
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    let descendant: u32 = std::fs::read_to_string(dir.path().join("child.pid"))
        .unwrap()
        .parse()
        .unwrap();
    assert!(matches!(
        inspect_process(descendant),
        Ok(ProcessState::Running(_))
    ));
    assert_eq!(
        child.terminate(Duration::from_secs(5)),
        ProcessCleanupOutcome::ExitConfirmed
    );
    assert!(matches!(
        inspect_process(descendant),
        Ok(ProcessState::Exited)
    ));
}
