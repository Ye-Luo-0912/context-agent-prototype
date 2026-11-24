//! The shared JSON-lines process host for every process-boundary
//! integration: spawning the child, the startup handshake, bounded framed
//! request/response, per-request deadlines, cancellation, and a
//! poisoned-connection policy so a wedged or malicious child can never be
//! reused or grow the parent's memory without bound. Connection health,
//! epochs and a bounded restart circuit (live here, as
//! do peer cancel-ACK frames and coalescible progress;
//! they are never task state or Core authority.
//!
//! Thin protocol layers build on top of this host — the context-service
//! adapter (`ContextEngine` over a process, in `context-contextcore`) and
//! the process capability adapter (`Capability` over a process, in
//! `agent-capability-process`). [`FramedProtocolSession`] implements
//! [`DuplexTransport`]; child lifecycle lives in [`ProcessSupervisor`]
//! (`ProcessHost` and MCP stdio both own one). Local transport identity
//! is never a Core grant.

mod command_child;
mod frame;
mod health;
mod host;
mod lifecycle;
#[cfg(target_os = "linux")]
mod linux_group;
mod session;
mod supervisor;
pub mod watchdog;
#[cfg(windows)]
mod windows_offline;
#[cfg(windows)]
mod windows_scratch;
#[cfg(windows)]
mod windows_tree;

#[cfg(windows)]
mod contained_spawn;
#[cfg(windows)]
pub mod integrity;
#[cfg(target_os = "linux")]
pub mod landlock;
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod offline_command;
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod verification_cgroup;
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod verification_scratch;

pub use frame::{FrameError, FrameErrorKind, encode_frame, encode_frame_bytes, read_frame};
pub use health::{
    ConnectKind, ConnectionEpoch, ConnectionHealth, ConnectionStatus,
    DEFAULT_MAX_CONNECTION_RESTARTS, HostLifecycle, RestartCircuit,
};
pub use host::{
    DEFAULT_CANCEL_ACK_TIMEOUT, MAX_PROGRESS_FRAMES_PER_CALL, MAX_PROGRESS_NOTE_CHARS,
    MAX_SYSTEM_REQUESTS_PER_CALL, PROTOCOL_VERSION, ProcessHost, ProcessHostConfig, ProcessSandbox,
    SystemBroker, kill_process_tree, probe_siblings, resolve_program,
};
// `offered_features` is part of this crate's public config surface, so the
// feature type is re-exported with it: callers in roles that may not name the
// wire layer directly (context-adapter) construct it through this path and
// keep their dependency matrix clean.
pub use agent_platform_protocol::ActiveFeatures;
pub use command_child::{
    CommandChild, OfflineReadScope, OfflineResourceLimits, OfflineResourceUsage,
};
#[cfg(windows)]
pub use host::JobObject as ProcessJob;
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub use verification_cgroup::{CgroupIdentity, VerificationCgroupParent};
#[cfg(windows)]
pub use windows_offline::WindowsVerificationContainer;
#[cfg(windows)]
pub use windows_scratch::WindowsQuotaVolume;
#[cfg(windows)]
mod job_cleanup;
#[cfg(target_os = "linux")]
pub use linux_group::{
    confine_process_group, peek_child_exit as observe_child_exit, process_group_is_empty,
    process_group_is_empty_until,
};

/// Establish the managed process group before child code can run. Linux
/// additionally prevents descendants from escaping that group at the kernel.
pub fn configure_process_group(command: &mut std::process::Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
        #[cfg(target_os = "linux")]
        unsafe {
            command.pre_exec(confine_process_group);
        }
    }
    #[cfg(not(unix))]
    let _ = command;
}
#[cfg(unix)]
pub use host::{apply_unix_rlimits, close_inherited_fds};
#[cfg(target_os = "linux")]
pub use lifecycle::process_group_members;
pub use lifecycle::{
    ProcessCleanupOutcome, ProcessIdentity, ProcessState, capture_process_identity,
    inspect_process, kill_matching_process_tree, process_identity_matches, process_is_running,
    terminate_matching_process_tree,
};
pub use session::{BoundedSendError, DuplexTransport, FramedProtocolSession, StdioDuplexTransport};
pub use supervisor::ProcessSupervisor;
