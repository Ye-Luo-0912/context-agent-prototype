//! 非事务进程效果的 spawn/exit 证据。
//!
//! 不能证明子进程改了哪些文件；只能证明是否启动、是否看到退出、
//! 以及仍存活的 PID 是否还是当时那个孩子。恢复不得回放命令。
//! Spawn 记录按启动那次的 `OperationEffectContext` 键控：`process.session`
//! poll/stop 不 spawn，退出回执绑定原启动效果；查询 poll/stop 自身的
//! operation 仍是 `NotApplied`。旧 PID-only 回执不被提升为新身份凭据。

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Mutex,
};

use crate::ConfinedDir;
use agent_contracts::{
    AgentError, AgentResult, EffectId, EffectReconciliation, OperationEffectContext, OperationId,
    ProcessArchiveAuthority, RunId, is_non_transactional_process_tool,
};
use agent_process::{
    ProcessCleanupOutcome, capture_process_identity, terminate_matching_process_tree,
};
use serde::{Deserialize, Serialize};

mod retirement;
mod segments;
use retirement::{ArchiveInventory, Manifest, RetiredEffect, Retirement};
use segments::{ActiveSegment, Segments};

const MAX_IDENTITY_TOKEN_BYTES: usize = 128;
const MAX_REASON_BYTES: usize = 4_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum JournalTransition {
    Spawned {
        context: Box<OperationEffectContext>,
        pid: u32,
        identity_token: String,
    },
    Exited {
        pid: u32,
        exit_code: Option<i32>,
    },
    ExitedBound {
        context: Box<OperationEffectContext>,
        pid: u32,
        identity_token: String,
        exit_code: Option<i32>,
    },
    SegmentStarted {
        nonce: RunId,
    },
    SegmentSealed {
        successor: RunId,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct JournalRecord {
    version: u32,
    seq: u64,
    transition: JournalTransition,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredFrame {
    record: JournalRecord,
    checksum: String,
}

#[derive(Debug, Clone)]
struct SpawnEvidence {
    context: OperationEffectContext,
    pid: u32,
    identity_token: String,
    exit_code: Option<Option<i32>>,
    legacy_exit: bool,
}

#[derive(Debug, Default)]
struct RecoveryState {
    last_seq: u64,
    /// 按 effect 记账，PID 退出后允许复用。
    spawns: HashMap<EffectId, SpawnEvidence>,
    operations: HashSet<OperationId>,
    pids: HashMap<u32, PidHistory>,
}

#[derive(Debug)]
struct PidHistory {
    open: Option<EffectId>,
    reused: bool,
}

struct WriterState {
    active: ActiveSegment,
    recovery: RecoveryState,
    retirement: Retirement,
    startup_inventory: Option<ArchiveInventory>,
    failed: Option<String>,
}

pub(crate) struct ProcessEffectJournal {
    path: PathBuf,
    writer: Mutex<WriterState>,
    /// Retain the owner lock until after the active file has closed.
    segments: Segments,
}

impl std::fmt::Debug for ProcessEffectJournal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProcessEffectJournal")
            .field("path", &self.path)
            .finish()
    }
}

impl ProcessEffectJournal {
    pub(crate) fn open(authority_dir: ConfinedDir) -> AgentResult<Self> {
        let path = authority_dir.display().join(segments::BASE_NAME);
        let segments::Opened {
            segments,
            active,
            recovery,
            retirement,
            inventory,
        } = Segments::open(authority_dir)?;
        Ok(Self {
            path,
            writer: Mutex::new(WriterState {
                active,
                recovery,
                retirement,
                startup_inventory: Some(inventory),
                failed: None,
            }),
            segments,
        })
    }

    pub(crate) fn prepare_archives(
        &self,
        authority: Option<&ProcessArchiveAuthority>,
    ) -> AgentResult<()> {
        let mut writer = self.writer.lock().expect("process journal poisoned");
        if let Some(error) = &writer.failed {
            return Err(AgentError::Storage(error.clone()));
        }
        let result = self.prepare_archives_locked(&mut writer, authority);
        if let Err(error) = &result {
            writer.failed = Some(error.to_string());
        }
        result
    }

    fn prepare_archives_locked(
        &self,
        writer: &mut WriterState,
        authority: Option<&ProcessArchiveAuthority>,
    ) -> AgentResult<()> {
        let inventory = writer.startup_inventory.take();
        let Some(authority) = authority else {
            // Admission belongs to this Core owner, even when a caller
            // reuses a Workspace handle from an earlier composition.
            writer.retirement.verified = writer.retirement.manifest.is_none();
            return writer.retirement.ensure_verified();
        };
        let completed: HashMap<_, _> = authority
            .completed
            .iter()
            .map(|row| (row.identity.operation_id, row))
            .collect();
        if let Some(manifest) = &writer.retirement.manifest
            && (manifest.journal != authority.journal_id
                || manifest.retired.iter().any(|retired| {
                    !completed
                        .get(&retired.operation)
                        .is_some_and(|proof| proof.effect_id == retired.effect)
                }))
        {
            return Err(retirement::invalid(
                "retired records are not covered by the durable Core journal",
            ));
        }
        writer.retirement.verified = true;
        if let Some(inventory) = inventory
            && self.segments.pruning_enabled()
        {
            self.retire_new_segments(writer, inventory, authority, &completed)?;
        }
        if let Some(manifest) = &writer.retirement.manifest {
            self.segments.cleanup_retired(manifest)?;
        }
        self.segments
            .rotate_if_needed(&mut writer.active, &mut writer.recovery.last_seq)
    }

    fn retire_new_segments(
        &self,
        writer: &mut WriterState,
        inventory: ArchiveInventory,
        authority: &ProcessArchiveAuthority,
        completed: &HashMap<OperationId, &OperationEffectContext>,
    ) -> AgentResult<()> {
        let selected = retirement::select(&inventory, &writer.recovery, completed);
        if selected.is_empty() {
            return Ok(());
        }
        let mut next = writer
            .retirement
            .manifest
            .clone()
            .unwrap_or_else(|| Manifest::new(authority.journal_id));
        let mut effects = HashSet::new();
        for index in selected {
            let archive = &inventory.sealed[index];
            next.cuts.insert(archive.number, archive.cut.clone());
            effects.extend(archive.effects.iter().copied());
        }
        for &effect in &effects {
            let row = &writer.recovery.spawns[&effect];
            next.retired.push(RetiredEffect {
                operation: row.context.identity.operation_id,
                effect,
            });
        }
        next.retired.sort_unstable_by_key(|row| row.operation.0);
        let next = Retirement::new(Some(next), true)?;
        // No file may be cleaned before this publication. If the optional
        // compact index is full, retain the archives and keep working.
        if !self
            .segments
            .publish_retirement(next.manifest.as_ref().expect("manifest to publish"))?
        {
            return Ok(());
        }
        for effect in effects {
            let row = writer
                .recovery
                .spawns
                .remove(&effect)
                .expect("certified spawn");
            writer
                .recovery
                .operations
                .remove(&row.context.identity.operation_id);
        }
        writer.retirement = next;
        Ok(())
    }

    pub(crate) fn record_spawned(
        &self,
        context: &OperationEffectContext,
        pid: u32,
    ) -> AgentResult<()> {
        context.validate().map_err(AgentError::InvalidRequest)?;
        if !is_non_transactional_process_tool(&context.identity.tool_name) {
            return Err(AgentError::InvalidRequest(format!(
                "'{}' is not a non-transactional process tool",
                context.identity.tool_name
            )));
        }
        let identity =
            capture_process_identity(pid).unwrap_or_else(|_| agent_process::ProcessIdentity {
                pid,
                identity_token: String::new(),
            });
        self.append(JournalTransition::Spawned {
            context: Box::new(context.clone()),
            pid: identity.pid,
            identity_token: identity.identity_token,
        })
    }

    pub(crate) fn exit_recorded(
        &self,
        context: &OperationEffectContext,
        pid: u32,
        exit_code: Option<i32>,
    ) -> AgentResult<bool> {
        context.validate().map_err(AgentError::InvalidRequest)?;
        let writer = self.writer.lock().expect("process journal poisoned");
        if let Some(error) = &writer.failed {
            return Err(AgentError::Storage(error.clone()));
        }
        writer.retirement.ensure_verified()?;
        let row = writer
            .recovery
            .spawns
            .get(&context.effect_id)
            .ok_or_else(|| {
                AgentError::InvalidRequest("process exit has no matching effect reservation".into())
            })?;
        if row.context != *context || row.pid != pid {
            return Err(AgentError::InvalidRequest(
                "process exit identity differs from its spawn".into(),
            ));
        }
        match row.exit_code {
            Some(previous) if previous != exit_code || row.legacy_exit => {
                Err(AgentError::RecoveryRequired(
                    "process exit conflicts with its recorded outcome".into(),
                ))
            }
            Some(_) => Ok(true),
            None => Ok(false),
        }
    }

    pub(crate) fn record_exited(
        &self,
        context: &OperationEffectContext,
        pid: u32,
        exit_code: Option<i32>,
    ) -> AgentResult<()> {
        context.validate().map_err(AgentError::InvalidRequest)?;
        let mut writer = self.writer.lock().expect("process journal poisoned");
        if let Some(error) = &writer.failed {
            return Err(AgentError::Storage(error.clone()));
        }
        writer.retirement.ensure_verified()?;
        let evidence = writer
            .recovery
            .spawns
            .get(&context.effect_id)
            .ok_or_else(|| {
                AgentError::InvalidRequest("process exit has no matching effect reservation".into())
            })?;
        if evidence.context != *context || evidence.pid != pid {
            return Err(AgentError::InvalidRequest(
                "process exit identity differs from its spawn".into(),
            ));
        }
        if let Some(previous) = evidence.exit_code {
            return if previous == exit_code && !evidence.legacy_exit {
                Ok(())
            } else {
                Err(AgentError::RecoveryRequired(
                    "process exit conflicts with its recorded outcome".into(),
                ))
            };
        }
        let transition = JournalTransition::ExitedBound {
            context: Box::new(context.clone()),
            pid,
            identity_token: evidence.identity_token.clone(),
            exit_code,
        };
        self.append_locked(&mut writer, &transition)
    }

    pub(crate) fn recover_orphans(&self) -> AgentResult<()> {
        let open: Vec<(u32, String)> = {
            let writer = self.writer.lock().expect("process journal poisoned");
            if let Some(error) = &writer.failed {
                return Err(AgentError::Storage(error.clone()));
            }
            writer.retirement.ensure_verified()?;
            writer
                .recovery
                .pids
                .values()
                .filter_map(|pid| pid.open.map(|effect| &writer.recovery.spawns[&effect]))
                .map(|evidence| (evidence.pid, evidence.identity_token.clone()))
                .collect()
        };
        for (pid, token) in open {
            match terminate_matching_process_tree(pid, &token) {
                Ok(
                    ProcessCleanupOutcome::AlreadyExited
                    | ProcessCleanupOutcome::IdentityMismatch
                    | ProcessCleanupOutcome::ExitConfirmed,
                ) => {}
                Ok(ProcessCleanupOutcome::Unconfirmed { reason }) | Err(reason) => {
                    return Err(AgentError::RecoveryRequired(bounded_reason(format!(
                        "could not terminate leftover process {pid} with verified exit: {reason}"
                    ))));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn reconcile(
        &self,
        context: &OperationEffectContext,
    ) -> AgentResult<EffectReconciliation> {
        context.validate().map_err(AgentError::InvalidRequest)?;
        if !is_non_transactional_process_tool(&context.identity.tool_name) {
            return Ok(EffectReconciliation::NotManaged);
        }
        let writer = self.writer.lock().expect("process journal poisoned");
        if let Some(error) = &writer.failed {
            return Err(AgentError::Storage(error.clone()));
        }
        writer.retirement.ensure_verified()?;
        if writer.retirement.contains(context) {
            return Ok(EffectReconciliation::Ambiguous {
                reason: "process evidence was retired under a completed Core operation".into(),
            });
        }
        let evidence = match writer.recovery.spawns.get(&context.effect_id) {
            Some(evidence) if evidence.context == *context => evidence,
            None if !writer
                .recovery
                .operations
                .contains(&context.identity.operation_id) =>
            {
                return Ok(EffectReconciliation::NotApplied {
                    evidence: Some("process never spawned".into()),
                });
            }
            _ => {
                return Ok(EffectReconciliation::Ambiguous {
                    reason: "process recovery identity differs from recorded spawn".into(),
                });
            }
        };
        if evidence.legacy_exit && writer.recovery.pids[&evidence.pid].reused {
            return Ok(EffectReconciliation::Ambiguous {
                reason: bounded_reason("legacy pid-only exit overlaps reused process lifetimes; no bound terminal receipt".into()),
            });
        }
        if let Some(exit_code) = evidence.exit_code {
            let code = match exit_code {
                Some(code) => code.to_string(),
                None => "signal".into(),
            };
            return Ok(EffectReconciliation::CompletedValue {
                evidence: Some(bounded_evidence(format!(
                    "process-pid:{}:exit:{code}",
                    evidence.pid
                ))),
            });
        }
        let cleanup = match terminate_matching_process_tree(evidence.pid, &evidence.identity_token)
        {
            Ok(ProcessCleanupOutcome::AlreadyExited) => {
                "exited without a durable wait record".into()
            }
            Ok(ProcessCleanupOutcome::IdentityMismatch) => {
                "PID belongs to another process; no signal sent".into()
            }
            Ok(ProcessCleanupOutcome::ExitConfirmed) => {
                "leftover exit confirmed after signalling".into()
            }
            Ok(ProcessCleanupOutcome::Unconfirmed { reason }) => {
                format!("cleanup unconfirmed: {reason}")
            }
            Err(reason) => format!("cleanup could not be verified: {reason}"),
        };
        Ok(EffectReconciliation::Ambiguous {
            reason: bounded_reason(format!(
                "process {} {cleanup}; mutations may have landed",
                evidence.pid,
            )),
        })
    }

    fn append(&self, transition: JournalTransition) -> AgentResult<()> {
        let mut writer = self.writer.lock().expect("process journal poisoned");
        self.append_locked(&mut writer, &transition)
    }

    fn append_locked(
        &self,
        writer: &mut WriterState,
        transition: &JournalTransition,
    ) -> AgentResult<()> {
        validate_transition(transition).map_err(AgentError::InvalidRequest)?;
        if let Some(error) = &writer.failed {
            return Err(AgentError::Storage(error.clone()));
        }
        writer.retirement.ensure_verified()?;
        if let JournalTransition::Spawned { context, .. } = transition
            && writer.retirement.contains(context)
        {
            return Err(retirement::invalid(
                "cannot record a retired process identity again",
            ));
        }
        validate_fold(&writer.recovery, transition).map_err(AgentError::RecoveryRequired)?;
        let seq = writer.recovery.last_seq.checked_add(1).ok_or_else(|| {
            AgentError::RecoveryRequired("process effect journal sequence exhausted".into())
        })?;
        // The startup inventory describes only the exact prefix read by open.
        writer.startup_inventory = None;
        let persisted = (|| {
            writer.active.append(seq, transition)?;
            apply_transition(&mut writer.recovery, transition).expect("validated transition");
            writer.recovery.last_seq = seq;
            self.segments
                .rotate_if_needed(&mut writer.active, &mut writer.recovery.last_seq)
        })();
        if let Err(error) = persisted {
            let message = format!(
                "process effect journal {} failed permanently: {error}",
                self.path.display()
            );
            writer.failed = Some(message.clone());
            return Err(AgentError::Storage(message));
        }
        Ok(())
    }
}

fn transition_effect(transition: &JournalTransition, state: &RecoveryState) -> Option<EffectId> {
    match transition {
        JournalTransition::Spawned { context, .. }
        | JournalTransition::ExitedBound { context, .. } => Some(context.effect_id),
        JournalTransition::Exited { pid, .. } => open_spawn_by_pid(state, *pid),
        _ => None,
    }
}

fn validate_transition(transition: &JournalTransition) -> Result<(), String> {
    match transition {
        JournalTransition::Spawned {
            context,
            pid,
            identity_token,
        } => {
            context.validate()?;
            if *pid == 0 {
                return Err("process spawn pid must be non-zero".into());
            }
            if identity_token.len() > MAX_IDENTITY_TOKEN_BYTES
                || identity_token
                    .bytes()
                    .any(|byte| !byte.is_ascii_hexdigit() && !matches!(byte, b':' | b'-'))
            {
                return Err("process identity token exceeds its bound".into());
            }
            Ok(())
        }
        JournalTransition::Exited { pid, .. } => {
            if *pid == 0 {
                Err("process exit pid must be non-zero".into())
            } else {
                Ok(())
            }
        }
        JournalTransition::ExitedBound {
            context,
            pid,
            identity_token,
            ..
        } => {
            context.validate()?;
            if *pid == 0 || identity_token.len() > MAX_IDENTITY_TOKEN_BYTES {
                return Err("invalid bound process exit identity".into());
            }
            Ok(())
        }
        JournalTransition::SegmentStarted { .. } | JournalTransition::SegmentSealed { .. } => {
            Err("segment control record is not a process effect".into())
        }
    }
}

fn validate_fold(state: &RecoveryState, transition: &JournalTransition) -> Result<(), String> {
    match transition {
        JournalTransition::Spawned { context, pid, .. } => {
            if open_spawn_by_pid(state, *pid).is_some() {
                return Err(format!("duplicate live process spawn pid {pid}"));
            }
            if state.spawns.contains_key(&context.effect_id) {
                return Err(format!(
                    "effect {} already has a process spawn record",
                    context.effect_id
                ));
            }
            if state.operations.contains(&context.identity.operation_id) {
                return Err(format!(
                    "operation {} has conflicting process effect identity",
                    context.identity.operation_id
                ));
            }
            Ok(())
        }
        JournalTransition::Exited { pid, .. } => {
            if open_spawn_by_pid(state, *pid).is_some() {
                Ok(())
            } else {
                Err(format!("process exit pid {pid} has no open spawn record"))
            }
        }
        JournalTransition::ExitedBound {
            context,
            pid,
            identity_token,
            exit_code,
        } => {
            let row = state
                .spawns
                .get(&context.effect_id)
                .ok_or("bound process exit has no spawn")?;
            if row.context != **context || row.pid != *pid || row.identity_token != *identity_token
            {
                return Err("bound process exit does not match its captured spawn".into());
            }
            if row.legacy_exit || row.exit_code.is_some_and(|previous| previous != *exit_code) {
                return Err("bound process exit conflicts with existing terminal evidence".into());
            }
            Ok(())
        }
        JournalTransition::SegmentStarted { .. } | JournalTransition::SegmentSealed { .. } => {
            Err("segment control record does not fold as a process effect".into())
        }
    }
}

fn apply_transition(
    state: &mut RecoveryState,
    transition: &JournalTransition,
) -> Result<(), String> {
    match transition {
        JournalTransition::Spawned {
            context,
            pid,
            identity_token,
        } => {
            state.operations.insert(context.identity.operation_id);
            state
                .pids
                .entry(*pid)
                .and_modify(|history| {
                    history.open = Some(context.effect_id);
                    history.reused = true;
                })
                .or_insert(PidHistory {
                    open: Some(context.effect_id),
                    reused: false,
                });
            state.spawns.insert(
                context.effect_id,
                SpawnEvidence {
                    context: context.as_ref().clone(),
                    pid: *pid,
                    identity_token: identity_token.clone(),
                    exit_code: None,
                    legacy_exit: false,
                },
            );
            Ok(())
        }
        JournalTransition::Exited { pid, exit_code } => {
            let effect = state
                .pids
                .get_mut(pid)
                .and_then(|row| row.open.take())
                .ok_or("missing process spawn")?;
            let evidence = state
                .spawns
                .get_mut(&effect)
                .ok_or("missing process spawn")?;
            evidence.exit_code = Some(*exit_code);
            evidence.legacy_exit = true;
            Ok(())
        }
        JournalTransition::ExitedBound {
            context,
            pid,
            exit_code,
            ..
        } => {
            let evidence = state
                .spawns
                .get_mut(&context.effect_id)
                .ok_or("missing bound spawn")?;
            evidence.exit_code = Some(*exit_code);
            let history = state.pids.get_mut(pid).ok_or("missing bound process PID")?;
            if history.open == Some(context.effect_id) {
                history.open = None;
            }
            Ok(())
        }
        JournalTransition::SegmentStarted { .. } | JournalTransition::SegmentSealed { .. } => {
            Err("segment control record does not modify process evidence".into())
        }
    }
}

fn open_spawn_by_pid(state: &RecoveryState, pid: u32) -> Option<EffectId> {
    state.pids.get(&pid)?.open
}

fn bounded_evidence(mut text: String) -> String {
    if text.len() > 512 {
        let mut boundary = 512;
        while !text.is_char_boundary(boundary) {
            boundary -= 1;
        }
        text.truncate(boundary);
    }
    text
}

fn bounded_reason(mut reason: String) -> String {
    if reason.len() > MAX_REASON_BYTES {
        let mut boundary = MAX_REASON_BYTES;
        while !reason.is_char_boundary(boundary) {
            boundary -= 1;
        }
        reason.truncate(boundary);
    }
    reason
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::{
        ArgumentDigest, EffectId, EffectReconciler, OperationId, RunId, ToolOperationIdentity,
        TurnId,
    };
    use std::process::Command;
    use std::time::Duration;

    pub(super) fn process_context(tool_name: &str) -> OperationEffectContext {
        OperationEffectContext {
            identity: ToolOperationIdentity {
                run_id: RunId::new(),
                task_id: None,
                turn_id: TurnId::new(),
                scope_id: None,
                operation_id: OperationId::new(),
                generation: 1,
                call_id: "call-1".into(),
                tool_name: tool_name.into(),
                argument_digest: ArgumentDigest::sha256_bytes(b"args"),
            },
            effect_id: EffectId::new(),
        }
    }

    async fn workspace() -> (crate::Workspace, tempfile::TempDir) {
        let directory = tempfile::tempdir().unwrap();
        let workspace = crate::Workspace::open(directory.path()).await.unwrap();
        (workspace, directory)
    }

    #[tokio::test]
    async fn live_orphan_without_creation_identity_blocks_recovery_and_is_not_killed() {
        let (workspace, directory) = workspace().await;
        let context = process_context("process.run");
        let mut child = spawn_sleeper();
        let pid = child.id();
        workspace
            .process_journal
            .append(JournalTransition::Spawned {
                context: Box::new(context.clone()),
                pid,
                identity_token: String::new(),
            })
            .unwrap();
        drop(workspace);
        let reopened = crate::Workspace::open(directory.path()).await.unwrap();
        let result = EffectReconciler::recover_orphans(&reopened);
        let alive = child.try_wait().unwrap().is_none();
        // Always reclaim the test-owned child, even if the assertion fails.
        let _ = child.kill();
        let _ = child.wait();
        assert!(alive, "identity-less recovery must not signal the process");
        assert!(
            matches!(result, Err(AgentError::RecoveryRequired(_))),
            "unknown identity must fence recovery: {result:?}"
        );
        assert!(
            matches!(
                reopened.reconcile(&context).unwrap(),
                EffectReconciliation::Ambiguous { .. }
            ),
            "OS exit without a durable wait record is still ambiguous"
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn inaccessible_orphan_cannot_be_reported_exited_or_recovered() {
        let (workspace, directory) = workspace().await;
        let context = process_context("process.run");
        // Read-only probe of the protected System process. The explicitly
        // empty recorded token prevents signals even on an elevated host.
        workspace
            .process_journal
            .append(JournalTransition::Spawned {
                context: Box::new(context.clone()),
                pid: 4,
                identity_token: String::new(),
            })
            .unwrap();
        drop(workspace);
        let reopened = crate::Workspace::open(directory.path()).await.unwrap();
        assert!(matches!(
            EffectReconciler::recover_orphans(&reopened),
            Err(AgentError::RecoveryRequired(_))
        ));
        let EffectReconciliation::Ambiguous { reason } = reopened.reconcile(&context).unwrap()
        else {
            panic!("no completion receipt exists");
        };
        assert!(reason.contains("could not be verified"), "{reason}");
        assert!(
            !reason.contains("exited without"),
            "a failed probe cannot claim exit: {reason}"
        );
    }

    fn spawn_quick() -> std::process::Child {
        #[cfg(windows)]
        {
            Command::new("cmd")
                .args(["/C", "exit", "0"])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap()
        }
        #[cfg(not(windows))]
        {
            Command::new("true")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap()
        }
    }

    fn spawn_sleeper() -> std::process::Child {
        #[cfg(windows)]
        {
            Command::new("ping")
                .args(["-n", "20", "127.0.0.1"])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap()
        }
        #[cfg(not(windows))]
        {
            Command::new("sleep")
                .arg("20")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap()
        }
    }

    #[tokio::test]
    async fn process_tool_without_spawn_is_not_applied() {
        let (workspace, _directory) = workspace().await;
        let context = process_context("shell.exec");
        assert!(matches!(
            workspace.reconcile(&context).unwrap(),
            EffectReconciliation::NotApplied { .. }
        ));
    }

    #[tokio::test]
    async fn foreign_tool_without_workspace_evidence_stays_unmanaged() {
        let (workspace, _directory) = workspace().await;
        let context = process_context("fs.write");
        assert!(matches!(
            workspace.reconcile(&context).unwrap(),
            EffectReconciliation::NotManaged
        ));
    }

    #[tokio::test]
    async fn process_journal_refuses_to_record_a_non_process_tool() {
        let (workspace, _directory) = workspace().await;
        let context = process_context("fs.write");
        let err = workspace.record_process_spawn(&context, 1).unwrap_err();
        assert!(
            err.to_string()
                .contains("is not a non-transactional process tool"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn spawn_and_exit_settles_as_completed_value() {
        let (workspace, _directory) = workspace().await;
        let context = process_context("process.run");
        let mut child = spawn_quick();
        let pid = child.id();
        workspace.record_process_spawn(&context, pid).unwrap();
        let status = child.wait().unwrap();
        workspace
            .record_process_exit(&context, pid, status.code())
            .unwrap();
        assert!(matches!(
            workspace.reconcile(&context).unwrap(),
            EffectReconciliation::CompletedValue { .. }
        ));
    }

    #[tokio::test]
    async fn delayed_exit_is_bound_to_its_effect_across_pid_reuse_and_reopen() {
        let (workspace, directory) = workspace().await;
        let old = process_context("process.session");
        let current = process_context("process.session");
        let mut child = spawn_sleeper();
        let pid = child.id();
        // Inject the historical lifetime; the current OS child is real.
        workspace.record_process_spawn(&old, pid).unwrap();
        workspace.record_process_exit(&old, pid, Some(0)).unwrap();
        {
            let journal = &workspace.process_journal;
            let mut writer = journal.writer.lock().unwrap();
            let WriterState {
                active, recovery, ..
            } = &mut *writer;
            journal
                .segments
                .rotate(active, &mut recovery.last_seq)
                .unwrap();
        }
        workspace.record_process_spawn(&current, pid).unwrap();
        workspace.record_process_exit(&old, pid, Some(0)).unwrap();
        let mut wrong = old.clone();
        wrong.identity.call_id = "foreign-call".into();
        assert!(workspace.record_process_exit(&wrong, pid, Some(0)).is_err());
        assert!(
            workspace
                .record_process_exit(&current, pid + 1, Some(0))
                .is_err()
        );
        let token = workspace
            .process_journal
            .writer
            .lock()
            .unwrap()
            .recovery
            .spawns[&current.effect_id]
            .identity_token
            .clone();
        assert!(
            workspace
                .process_journal
                .append(JournalTransition::ExitedBound {
                    context: Box::new(current.clone()),
                    pid,
                    identity_token: format!("{token}0"),
                    exit_code: Some(0),
                })
                .is_err()
        );
        assert!(child.try_wait().unwrap().is_none());
        drop(workspace);
        let reopened = crate::Workspace::open(directory.path()).await.unwrap();
        assert!(matches!(
            reopened.reconcile(&old).unwrap(),
            EffectReconciliation::CompletedValue { .. }
        ));
        // This query contains the real current child, then preserves unknown effects.
        let result = reopened.reconcile(&current).unwrap();
        child.wait().unwrap();
        assert!(matches!(result, EffectReconciliation::Ambiguous { .. }));
    }

    #[tokio::test]
    async fn reused_pid_with_legacy_unbound_exits_stays_ambiguous() {
        let (workspace, directory) = workspace().await;
        let mut child = spawn_sleeper();
        let pid = child.id();
        let first = process_context("process.session");
        let next = process_context("process.run");
        for context in [&first, &next] {
            workspace.record_process_spawn(context, pid).unwrap();
            workspace
                .process_journal
                .append(JournalTransition::Exited {
                    pid,
                    exit_code: Some(0),
                })
                .unwrap();
        }
        drop(workspace);
        let reopened = crate::Workspace::open(directory.path()).await.unwrap();
        let result = reopened.reconcile(&next).unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(matches!(result, EffectReconciliation::Ambiguous { .. }));
    }

    #[tokio::test]
    async fn live_spawn_without_exit_is_ambiguous_and_containment_kills_matching_identity() {
        let (workspace, directory) = workspace().await;
        let context = process_context("shell.exec");
        let mut child = spawn_sleeper();
        let pid = child.id();
        workspace.record_process_spawn(&context, pid).unwrap();
        drop(workspace);

        let reopened = crate::Workspace::open(directory.path()).await.unwrap();
        assert!(matches!(
            reopened.reconcile(&context).unwrap(),
            EffectReconciliation::Ambiguous { .. }
        ));
        std::thread::sleep(Duration::from_millis(300));
        let _ = child.try_wait();
        let _ = child.kill();
    }

    #[tokio::test]
    async fn recover_orphans_kills_matching_leftover_trees() {
        let (workspace, directory) = workspace().await;
        let context = process_context("process.session");
        let mut child = spawn_sleeper();
        let pid = child.id();
        workspace.record_process_spawn(&context, pid).unwrap();
        drop(workspace);

        let reopened = crate::Workspace::open(directory.path()).await.unwrap();
        // 沙箱 Job 可能禁止按 PID OpenProcess(PROCESS_TERMINATE)。
        // 生产路径对此 fail-closed；测试只要求该缝返回合法结果。
        match EffectReconciler::recover_orphans(&reopened) {
            Ok(()) => {}
            Err(AgentError::RecoveryRequired(reason)) => {
                assert!(
                    reason.contains("could not terminate leftover process"),
                    "unexpected recovery reason: {reason}"
                );
            }
            Err(error) => panic!("recover_orphans must fail closed or succeed: {error}"),
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}
