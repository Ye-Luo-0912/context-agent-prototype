//! Child lifecycle adapter for native verification and ordinary process tools.

use std::process::ExitStatus;

use agent_contracts::{AgentError, AgentResult};
use agent_process::kill_process_tree;
use tokio::{
    process::{Child, ChildStderr, ChildStdout},
    sync::mpsc,
    time::Duration,
};

use super::{StreamChunk, spawn_stderr_reader, spawn_stdout_reader};
use crate::verification_sandbox::{VerificationChild, VerificationExit};

const PROCESS_CLEANUP_GRACE: Duration = Duration::from_secs(5);

// Offline commands use the native group owner to observe exit without
// reaping the leader. The normal process.run path keeps its Tokio child.
pub(super) enum ProcessChild {
    Host(Child),
    Offline(Option<VerificationChild>),
}

impl ProcessChild {
    pub(super) fn id(&self) -> Option<u32> {
        match self {
            Self::Host(child) => child.id(),
            Self::Offline(child) => child.as_ref().map(|process| process.child.id()),
        }
    }

    pub(super) fn capture_output(&mut self, tx: &mpsc::Sender<StreamChunk>) -> AgentResult<()> {
        let (stdout, stderr) = self.take_pipes().map_err(|error| {
            AgentError::RecoveryRequired(format!("register verification pipes: {error}"))
        })?;
        if let Some(stdout) = stdout {
            spawn_stdout_reader(stdout, tx.clone());
        }
        if let Some(stderr) = stderr {
            spawn_stderr_reader(stderr, tx.clone());
        }
        Ok(())
    }

    fn take_pipes(&mut self) -> std::io::Result<(Option<ChildStdout>, Option<ChildStderr>)> {
        match self {
            Self::Host(child) => Ok((child.stdout.take(), child.stderr.take())),
            Self::Offline(child) => {
                let child = &mut child.as_mut().expect("live verification child").child;
                Ok((
                    child.take_stdout().map(ChildStdout::from_std).transpose()?,
                    child.take_stderr().map(ChildStderr::from_std).transpose()?,
                ))
            }
        }
    }

    pub(super) async fn wait_for_exit(&mut self) -> std::io::Result<ExitStatus> {
        match self {
            Self::Host(child) => child.wait().await,
            Self::Offline(child) => {
                let child = &mut child.as_mut().expect("live verification child").child;
                loop {
                    if let Some(status) = child.try_wait()? {
                        return Ok(status);
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
        }
    }

    pub(super) fn request_stop(&mut self) {
        if let Self::Host(child) = self {
            kill_process_tree(child.id().unwrap_or(0));
            let _ = child.start_kill();
        }
        // For offline commands, settle() owns both the signal and the wait.
    }

    pub(super) async fn cleanup_after_refusal(&mut self) -> AgentResult<()> {
        self.request_stop();
        self.settle().await.map(|_| ())
    }

    pub(super) async fn settle(&mut self) -> AgentResult<VerificationExit> {
        let status = match self {
            Self::Host(child) => tokio::time::timeout(PROCESS_CLEANUP_GRACE, child.wait())
                .await
                .map_err(|_| {
                    AgentError::RecoveryRequired(
                        "process exit was not confirmed before the cleanup deadline".into(),
                    )
                })?,
            Self::Offline(child) => {
                let mut process = child.take().expect("live verification child");
                return tokio::task::spawn_blocking(move || process.settle(PROCESS_CLEANUP_GRACE))
                    .await
                    .map_err(|error| {
                        AgentError::RecoveryRequired(format!(
                            "verification cleanup worker stopped: {error}"
                        ))
                    })?;
            }
        };
        status
            .map(|status| VerificationExit {
                status: Some(status),
                resources: None,
            })
            .map_err(|error| {
                AgentError::RecoveryRequired(format!("process exit could not be observed: {error}"))
            })
    }
}
