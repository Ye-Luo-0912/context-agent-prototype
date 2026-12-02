//! The dynamic capability plane of the runtime: a shared registry that
//! accepts capabilities at composition time or at runtime, and a tool
//! dispatcher that merges the trusted core's tools with the capabilities'
//! tools under one unified lifecycle — `capability.search` / `inspect` /
//! `load` / `unload` cover both, and a capability's tools only enter the
//! model surface when they are loaded (explicitly or by the runtime), so
//! the prompt does not grow with every registered capability.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, RwLock,
        atomic::{AtomicU64, Ordering},
    },
};

use agent_contracts::{
    AgentError, AgentResult, ArtifactHandle, CAPABILITY_MANAGE, CancellationToken, Capability,
    CapabilityActivation, CapabilityInvocationContext, CapabilityLifecycle, CapabilityManifest,
    CapabilityOutcome, CapabilityStatus, CapabilityTransport, Effect, HostToolPolicies,
    RUNTIME_CONTEXT_CONTROL, ToolCatalogEntry, ToolCatalogSearchPage, ToolDispatcher,
    ToolExecutionRequest, ToolLeaseReconcileReport, ToolLifecycle, ToolOutcome, ToolOutput,
    ToolSemanticRole, ToolSpec, ToolSurfaceSnapshot, WORKSPACE_READ, WORKSPACE_WRITE,
    WorkspaceHandle, sanitize_untrusted_producer_output, unbound_effect_intent,
};
use agent_core::{CapabilityAdmission, CapabilityState, CapabilityStateAuthority};
use agent_workspace::{ArtifactStoreHandle, ConfinedWorkspaceHandle, RemoteEffectAck, Workspace};
use async_trait::async_trait;
use serde_json::json;

/// The asynchronous lifecycle of a capability, from registration through
/// start/stop. Transitions are serialized per capability: a per-capability
/// async `run_lock` guards the transition, so concurrent `ensure_started`
/// calls cannot double-start, and a stop cannot race an in-flight start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityRunState {
    /// Registered but never started (or stopped since).
    Stopped,
    /// A `start()` is in flight.
    Starting,
    /// `start()` returned Ok; the capability is running.
    Started,
    /// A `stop()` is in flight.
    Stopping,
    /// The last start/stop transition failed; a later start may retry.
    Failed,
}

impl CapabilityRunState {
    pub fn as_str(&self) -> &'static str {
        match self {
            CapabilityRunState::Stopped => "stopped",
            CapabilityRunState::Starting => "starting",
            CapabilityRunState::Started => "started",
            CapabilityRunState::Stopping => "stopping",
            CapabilityRunState::Failed => "failed",
        }
    }
}

/// 统一表面驻留预算：与 builtin 侧共用同一组水位。
/// 合并（本侧 + builtin 侧）已加载字节数超高位才冷却，回到低位即停。
pub(crate) const SURFACE_SOFT_HIGH_BYTES: usize = 18_000;
pub(crate) const SURFACE_LOW_WATERMARK_BYTES: usize = 9_000;

/// 一个 ToolSpec 的 schema 序列化字节数，表面压力的计量单位。
fn spec_schema_bytes(spec: &ToolSpec) -> usize {
    serde_json::to_vec(&spec.input_schema)
        .unwrap_or_default()
        .len()
}

/// 把名为 `name` 的 Loaded 工具冷却到 Warm。持写锁调用；找到并修改
/// 返回 true。
fn set_tool_warm(inner: &mut HashMap<String, Entry>, name: &str) -> bool {
    for entry in inner.values_mut() {
        if let Some(state) = entry.tool_states.get_mut(name)
            && state.lifecycle == ToolLifecycle::Loaded
        {
            state.lifecycle = ToolLifecycle::Warm;
            return true;
        }
    }
    false
}

struct Entry {
    capability: Arc<dyn Capability>,
    /// Manifest snapshot captured once at registration. The registry never
    /// calls back into the capability object while holding its lock: a slow
    /// or re-entrant `manifest()`/`tool_specs()` must not stall (or deadlock)
    /// a catalog read. Registration validates and caches both, and every
    /// later query reads the cache.
    manifest: CapabilityManifest,
    tool_specs: Vec<ToolSpec>,
    /// Lifecycle state. The lock is held across the async `start()`/`stop()`
    /// call, so a capability's start/stop must not re-enter the registry
    /// for the same capability (that would deadlock).
    run_state: CapabilityRunState,
    run_lock: Arc<tokio::sync::Mutex<()>>,
    /// Which tools of this capability are on the model surface and how
    /// recently each was used. This is per-tool surface state, split from
    /// the capability's process lifecycle (`run_state`): `capability.load`
    /// (or the runtime) puts exactly the named tool on the surface —
    /// sibling tools of the same capability stay off until they are loaded
    /// individually — and each loaded tool ages independently
    /// (Loaded → Warm → Unloaded) exactly like the builtin catalog, so a
    /// task that requires a capability tool roots it against idle GC the
    /// same way it roots a builtin.
    tool_states: HashMap<String, CapabilityToolState>,
    /// A tool of this capability is executing right now (per-capability
    /// executing marker; the catalog's `Active` row).
    active: bool,
    /// Cancellation handles of in-flight invocations. `set_activation`
    /// cancels every live handle when the capability turns unusable, so a
    /// disable or quarantine settles running calls before the service
    /// stops. Registered and removed under the per-capability lifecycle
    /// lock, like `active`.
    inflight: Vec<CancellationToken>,
}

/// Per-tool surface lifecycle of one capability tool: the tool's
/// model-surface state (Loaded / Warm / Unloaded; absent means Available)
/// and the tick of its last use, which idle GC ages against. The split is
/// deliberate — loading one tool never exposes its siblings, and each tool
/// cools independently of the capability's process lifecycle.
#[derive(Debug, Clone, Copy)]
struct CapabilityToolState {
    lifecycle: ToolLifecycle,
    last_used_tick: u64,
    /// Live composition/operator residency source. Runtime lease loads leave
    /// this false and are released when their task/call/result roots vanish.
    /// This flag never grants invoke authority.
    persistent_load: bool,
}

/// Fail-closed meet for activation restored from an older authority
/// snapshot. Restore may preserve or reduce live authority, never promote a
/// currently Disabled/Quarantined capability back to Enabled. Quarantine is
/// the strongest state and therefore also survives a stale Disabled row.
fn restore_activation_meet(
    current: CapabilityActivation,
    checkpoint: CapabilityActivation,
) -> CapabilityActivation {
    use CapabilityActivation::{Disabled, Enabled, Quarantined};
    match (current, checkpoint) {
        (Quarantined, _) | (_, Quarantined) => Quarantined,
        (Disabled, _) | (_, Disabled) => Disabled,
        (Enabled, Enabled) => Enabled,
    }
}

/// One row of the platform's capability catalog (the discovery surface).
#[derive(Debug, Clone)]
pub struct CapabilityCatalogEntry {
    pub id: String,
    pub status: CapabilityStatus,
    pub activation: CapabilityActivation,
    pub transport: CapabilityTransport,
    pub tools: Vec<String>,
    pub run_state: CapabilityRunState,
}

/// Runtime-mutable registry of dynamic capabilities, shared between the
/// module host (registration) and the tool dispatcher (specs + routing).
/// Registration is not gated on the host lifecycle: a capability can be
/// published mid-run and its tools appear on the next model request.
pub struct CapabilityRegistry {
    /// Coordinates a unified snapshot with surface mutations without holding
    /// `inner` across the lower dispatcher's `snapshot()` callback. Writers
    /// always acquire this gate before `inner`; readers may consequently
    /// freeze the capability half while the independent base snapshot is
    /// captured at one common linearization point.
    surface_gate: RwLock<()>,
    inner: RwLock<HashMap<String, Entry>>,
    /// The core-owned record of each registered capability's effective
    /// maturity and activation. Every state read and every transition
    /// (enable/disable/quarantine) routes through this authority — the
    /// registry keeps only the mutable surface mechanics (loaded tools,
    /// active marks, run lifecycle) that react to it.
    state: CapabilityStateAuthority,
    /// Tool names the runtime owns (builtin core tools plus the unified
    /// control tools). A capability may never shadow them: routing would
    /// otherwise be hijackable by declaration.
    reserved: RwLock<HashSet<String>>,
    /// The registry's surface generation: bumped on every capability
    /// surface change (register / activation / load / unload), so the
    /// unified dispatcher snapshot's `generation` reflects dynamic
    /// capability changes — not just the builtin catalog's.
    generation: AtomicU64,
    /// Derived catalog metadata (`catalog_rows`) is cached and invalidated
    /// by this counter: bumped on *every* mutation that can change what the
    /// discovery rows report (register, activation, load/unload, active
    /// marks, restore). Distinct from `generation`, which is the audit
    /// surface generation — a tool executing mid-round must not churn the
    /// snapshot's audit identity.
    catalog_version: AtomicU64,
    /// Cached unified discovery rows, keyed on `catalog_version`: an
    /// unchanged catalog answers `capability.search` without rebuilding
    /// every row from the registry lock.
    rows_cache: RwLock<Option<(u64, Arc<Vec<ToolCatalogEntry>>)>>,
    /// 单调生命周期时钟：只在每次模型轮的 gc 安全点推进。load 与使用
    /// 只打戳不推进，空闲阈值才真正表示"多少个推理轮没用过"。
    tick: AtomicU64,
    /// Idle model rounds before a loaded capability tool cools to Warm.
    idle_to_warm_ticks: u64,
    /// Idle model rounds before a warm capability tool is unloaded from the model
    /// surface.
    warm_to_unload_ticks: u64,
}

impl Default for CapabilityRegistry {
    fn default() -> Self {
        Self {
            surface_gate: RwLock::new(()),
            inner: RwLock::new(HashMap::new()),
            state: CapabilityStateAuthority::default(),
            reserved: RwLock::new(HashSet::new()),
            generation: AtomicU64::new(0),
            catalog_version: AtomicU64::new(0),
            rows_cache: RwLock::new(None),
            tick: AtomicU64::new(0),
            // Defaults mirror the builtin catalog's idle thresholds, so
            // capability tools and builtin tools cool at the same rate.
            idle_to_warm_ticks: 8,
            warm_to_unload_ticks: 24,
        }
    }
}

impl CapabilityRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// A registry with explicit idle thresholds for the per-tool surface
    /// lifecycle (Loaded → Warm → Unloaded). The defaults mirror the
    /// builtin catalog; tests and composition roots can tune them.
    pub fn with_idle_thresholds(idle_to_warm_ticks: u64, warm_to_unload_ticks: u64) -> Self {
        Self {
            idle_to_warm_ticks,
            warm_to_unload_ticks,
            ..Self::default()
        }
    }

    /// Current lifecycle-clock value. Loads and active-use stamps carry
    /// it; ONLY `gc` — the merged dispatcher's once-per-model-round safe
    /// point — advances the clock, so idle thresholds mean "model rounds
    /// without use". A load or a tool call must never make time pass
    /// faster (that feedback loop cooled in-use tools mid-task).
    fn stamp_now(&self) -> u64 {
        self.tick.load(Ordering::Relaxed)
    }

    /// The registry's surface generation: any capability surface change
    /// (register / activation / load / unload) bumps it, so an auditor can
    /// tell that a dynamic capability changed the model surface.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }

    /// Claim tool names the runtime owns. Called by the tool dispatcher
    /// with the builtin catalog plus its control tools, so `register` can
    /// reject a capability that tries to shadow them.
    pub fn reserve_names(&self, names: impl IntoIterator<Item = String>) {
        self.reserved
            .write()
            .expect("capability registry poisoned")
            .extend(names);
    }

    /// Register a capability. Rejects duplicate ids, missing declared
    /// dependencies, tool names that shadow the runtime's own tools, and
    /// tool names already owned by another capability — the model must
    /// never see a half-wired tool or an ambiguous route. The manifest and
    /// tool schemas are read and validated *once*, before the lock, and
    /// cached on the entry: the registry never calls back into the
    /// capability object while holding its lock.
    pub fn register(&self, capability: Arc<dyn Capability>) -> AgentResult<()> {
        // Lock-free validation up front: manifest + tool schemas are read
        // exactly once per registration and cached. A slow, re-entrant or
        // panicking capability implementation can only do so at register
        // time — never under the registry's lock.
        let manifest = capability.manifest().clone();
        let tool_specs = capability.tool_specs();
        // Admission is a core decision: the core's stateless authority
        // validates the manifest, tool schemas and authority derivation
        // lock-free, then checks collisions against this registry's live
        // state (duplicate id, missing requires, shadowed/owned tool names).
        CapabilityAdmission::validate_static(&manifest, &tool_specs)?;
        let tool_names: Vec<&str> = tool_specs.iter().map(|spec| spec.name.as_str()).collect();

        let _surface = self
            .surface_gate
            .write()
            .expect("capability registry poisoned");
        let mut inner = self.inner.write().expect("capability registry poisoned");
        let reserved = self.reserved.read().expect("capability registry poisoned");
        let ctx = agent_core::AdmissionContext {
            is_registered: &|id| inner.contains_key(id),
            reserved_names: &reserved,
            owner_of_tool: &|name| {
                inner.iter().find_map(|(id, entry)| {
                    entry
                        .tool_specs
                        .iter()
                        .any(|spec| spec.name == name)
                        .then(|| id.clone())
                })
            },
        };
        CapabilityAdmission::validate_collisions(&manifest, &tool_names, &ctx)?;
        drop(reserved);

        // Maturity and activation are decided by the core's admission
        // authority, never declared: external capabilities always start
        // Experimental and Disabled; only the trusted in-process core keeps
        // its declared status and starts Enabled.
        let status = CapabilityAdmission::initial_status(&manifest);
        let activation = CapabilityAdmission::initial_activation(&manifest);
        // Core owns the state: record maturity + activation and the
        // effective permission grant in the authority before the entry
        // appears in the surface maps, so no reader ever sees an entry
        // without its state record.
        self.state.register(
            &manifest.id,
            CapabilityState { status, activation },
            manifest.permissions.clone(),
        )?;
        inner.insert(
            manifest.id.clone(),
            Entry {
                capability,
                manifest,
                tool_specs,
                run_state: CapabilityRunState::Stopped,
                run_lock: Arc::new(tokio::sync::Mutex::new(())),
                tool_states: HashMap::new(),
                active: false,
                inflight: Vec::new(),
            },
        );
        // A new capability changes the catalog; surface-related flags are
        // covered by their own bumps below.
        self.generation.fetch_add(1, Ordering::Relaxed);
        self.catalog_version.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// The effective maturity of a registered capability (Experimental for
    /// external capabilities regardless of declaration). The record lives
    /// in the core's capability-state authority.
    pub fn status(&self, id: &str) -> Option<CapabilityStatus> {
        self.state.status(id)
    }

    /// The current activation of a registered capability. The record lives
    /// in the core's capability-state authority.
    pub fn activation(&self, id: &str) -> Option<CapabilityActivation> {
        self.state.activation(id)
    }

    /// The effective permission grant of a registered capability — what the
    /// runtime may hand it at invoke time. The grant is a core record
    /// captured at registration, so a capability that returns a different
    /// manifest after registration cannot escalate what it holds.
    pub fn granted_permissions(&self, id: &str) -> Option<Arc<Vec<String>>> {
        self.state.granted_permissions(id)
    }

    /// Set a capability's activation: `Enabled` makes it loadable and
    /// invocable; `Disabled`/`Quarantined` take its tools off the model
    /// surface, cancel every in-flight invocation and stop the backing
    /// service. Enabling is the operator/evaluator action that external
    /// capabilities wait for; it records the usable surface without
    /// starting anything (the first call starts lazily or at host start).
    ///
    /// The transition is decided and recorded by the core's capability-
    /// state authority; the registry reacts with the surface and lifecycle
    /// effects (loaded tools, running invocations, generation bumps). The
    /// lifecycle half is serialized per capability with the same
    /// [`run_lock`] every start/stop uses, so settling a running
    /// capability never races its start or a newly admitted invocation: an
    /// invocation admitted before the transition is cancelled, one
    /// admitted after it is refused at `ensure_started`/`mark_active`.
    pub async fn set_activation(
        &self,
        id: &str,
        activation: CapabilityActivation,
    ) -> AgentResult<()> {
        let run_lock = {
            let inner = self.inner.read().expect("capability registry poisoned");
            match inner.get(id) {
                Some(entry) => entry.run_lock.clone(),
                None => {
                    return Err(AgentError::InvalidRequest(format!(
                        "capability '{id}' is not registered"
                    )));
                }
            }
        };
        // Serialize the transition with start/stop and invocation
        // admission; the whole unusable direction settles under it.
        let _guard = run_lock.lock().await;
        let (becoming_unusable, inflight) = {
            let _surface = self
                .surface_gate
                .write()
                .expect("capability registry poisoned");
            let mut inner = self.inner.write().expect("capability registry poisoned");
            // The entry must exist for the surface effects below; the
            // authority record is updated right after, so the two never
            // diverge.
            let entry = inner.get_mut(id).ok_or_else(|| {
                AgentError::InvalidRequest(format!("capability '{id}' is not registered"))
            })?;
            self.state.set_activation(id, activation)?;
            // A capability that cannot run must not keep its tools on the
            // model surface, and every invocation it was serving is
            // settled before the service stops.
            let becoming_unusable = !activation.usable();
            if becoming_unusable {
                entry.tool_states.clear();
            }
            let inflight = std::mem::take(&mut entry.inflight);
            // Activation flips the usable surface: bump the generation.
            self.generation.fetch_add(1, Ordering::Relaxed);
            // ... and the derived discovery rows.
            self.catalog_version.fetch_add(1, Ordering::Relaxed);
            (becoming_unusable, inflight)
        };
        if !becoming_unusable {
            return Ok(());
        }
        // Cancel current invocations first (their children abort), then
        // stop the service once they have settled. All registry locks are
        // released while awaiting; the lifecycle lock alone keeps this
        // transition exclusive without stalling unrelated registry reads.
        for token in &inflight {
            token.cancel();
        }
        let capability = {
            let inner = self.inner.read().expect("capability registry poisoned");
            match inner.get(id) {
                Some(entry) => entry.capability.clone(),
                None => return Ok(()),
            }
        };
        let outcome = capability.stop().await;
        // The transition endpoint stays idempotent: a later transition
        // under the same lock either settles the already-stopped service
        // again (a no-op) or sees the record written here.
        let mut inner = self.inner.write().expect("capability registry poisoned");
        if let Some(entry) = inner.get_mut(id) {
            entry.run_state = if outcome.is_ok() {
                CapabilityRunState::Stopped
            } else {
                CapabilityRunState::Failed
            };
        }
        outcome
    }

    /// Convenience: enable a capability (usable from now on). Enabling
    /// never starts the service; the first use or host start does.
    pub async fn enable(&self, id: &str) -> AgentResult<()> {
        self.set_activation(id, CapabilityActivation::Enabled).await
    }

    /// Convenience: disable a capability (registered, but not usable).
    pub async fn disable(&self, id: &str) -> AgentResult<()> {
        self.set_activation(id, CapabilityActivation::Disabled)
            .await
    }

    /// Convenience: quarantine a capability after misbehavior.
    pub async fn quarantine(&self, id: &str) -> AgentResult<()> {
        self.set_activation(id, CapabilityActivation::Quarantined)
            .await
    }

    /// Snapshot of every registered capability, for the discovery surface.
    pub fn catalog(&self) -> Vec<CapabilityCatalogEntry> {
        // Pre-fetch the core state record before taking `inner`, so this
        // read never nests the authority lock inside the registry lock.
        let states = self.state.state_map();
        let inner = self.inner.read().expect("capability registry poisoned");
        let mut entries: Vec<_> = inner
            .values()
            .filter_map(|entry| {
                let manifest = &entry.manifest;
                let state = states.get(&manifest.id).copied()?;
                Some(CapabilityCatalogEntry {
                    id: manifest.id.clone(),
                    status: state.status,
                    activation: state.activation,
                    transport: manifest.transport.clone(),
                    tools: entry.tool_specs.iter().map(|s| s.name.clone()).collect(),
                    run_state: entry.run_state,
                })
            })
            .collect();
        entries.sort_by(|a, b| a.id.cmp(&b.id));
        entries
    }

    /// The tool schemas of *loaded and usable* capability tools only — the
    /// model surface. Unloaded or disabled capabilities stay registered but
    /// invisible, so the prompt does not grow with every registered
    /// capability and a suspended one cannot linger on the surface. Loading
    /// one tool of a capability never surfaces its siblings.
    pub fn loaded_tool_specs(&self) -> Vec<ToolSpec> {
        self.loaded_surface().0
    }

    /// Loaded schemas and their exact registry generation. Surface writers
    /// bump the generation before releasing `inner`, so this single read
    /// lock pairs the two values atomically.
    fn loaded_surface(&self) -> (Vec<ToolSpec>, u64) {
        // Pre-fetch the core activation record: the usable gate reads it,
        // but never while `inner` is held.
        let states = self.state.state_map();
        let inner = self.inner.read().expect("capability registry poisoned");
        let specs = inner
            .values()
            .filter(|entry| {
                states
                    .get(&entry.manifest.id)
                    .is_some_and(|state| state.activation.usable())
                    && !entry.tool_states.is_empty()
            })
            .flat_map(|entry| {
                entry
                    .tool_specs
                    .iter()
                    .filter(|spec| {
                        entry
                            .tool_states
                            .get(&spec.name)
                            .is_some_and(|state| state.lifecycle == ToolLifecycle::Loaded)
                    })
                    .cloned()
            })
            .collect();
        let generation = self.generation.load(Ordering::Relaxed);
        (specs, generation)
    }

    /// The capability that owns a tool name, if any.
    pub fn by_tool(&self, tool_name: &str) -> Option<Arc<dyn Capability>> {
        let inner = self.inner.read().expect("capability registry poisoned");
        inner.values().find_map(|entry| {
            entry
                .tool_specs
                .iter()
                .any(|spec| spec.name == tool_name)
                .then(|| entry.capability.clone())
        })
    }

    /// The capability id owning a tool name.
    pub fn owner_of(&self, tool_name: &str) -> Option<String> {
        let inner = self.inner.read().expect("capability registry poisoned");
        inner.iter().find_map(|(id, entry)| {
            entry
                .tool_specs
                .iter()
                .any(|spec| spec.name == tool_name)
                .then(|| id.clone())
        })
    }

    /// Host/operator persistent load: put exactly one tool of the owning
    /// capability on the model surface until explicit unload. Sibling tools
    /// stay off, and activation remains the authority gate. Model control and
    /// Runtime-derived demand must use `load_tool_for_lease` below so they do
    /// not mint a hidden persistent source.
    pub fn load_tool(&self, tool_name: &str) -> AgentResult<()> {
        self.load_tool_with_source(tool_name, true)
    }

    /// Runtime-owned lease load. Kept separate from the public host load so
    /// a model `capability.manage load` does not become an accidental
    /// task-global pin.
    fn load_tool_for_lease(&self, tool_name: &str) -> AgentResult<()> {
        self.load_tool_with_source(tool_name, false)
    }

    fn load_tool_with_source(&self, tool_name: &str, persistent: bool) -> AgentResult<()> {
        let owner = self
            .owner_of(tool_name)
            .ok_or_else(|| AgentError::Tool(format!("unknown tool: {tool_name}")))?;
        // Pre-fetch the core activation record before the surface gate and
        // `inner`: the gate reads it without nesting the authority lock.
        let activation = self
            .state
            .activation(&owner)
            .unwrap_or(CapabilityActivation::Disabled);
        let _surface = self
            .surface_gate
            .write()
            .expect("capability registry poisoned");
        let mut inner = self.inner.write().expect("capability registry poisoned");
        let entry = inner
            .get_mut(&owner)
            .ok_or_else(|| AgentError::Tool(format!("unknown tool: {tool_name}")))?;
        if !activation.usable() {
            return Err(AgentError::InvalidRequest(format!(
                "capability '{owner}' is {}; enable it before loading its tools",
                activation.as_str()
            )));
        }
        let tick = self.stamp_now();
        let state = entry
            .tool_states
            .entry(tool_name.to_string())
            .or_insert(CapabilityToolState {
                lifecycle: ToolLifecycle::Loaded,
                last_used_tick: tick,
                persistent_load: persistent,
            });
        state.lifecycle = ToolLifecycle::Loaded;
        state.last_used_tick = tick;
        // A runtime lease reload must never weaken an existing host source.
        state.persistent_load |= persistent;
        // A load puts tools on the surface: bump the generation.
        self.generation.fetch_add(1, Ordering::Relaxed);
        self.catalog_version.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Unified `capability.unload`: take one tool of the owning capability
    /// off the model surface. Siblings stay loaded. Roots only protect the
    /// idle path (like the builtin catalog): an explicit unload always
    /// works, and round-surface planning degrades per task demand.
    pub fn unload_tool(&self, tool_name: &str) -> AgentResult<()> {
        let owner = self
            .owner_of(tool_name)
            .ok_or_else(|| AgentError::Tool(format!("unknown tool: {tool_name}")))?;
        let _surface = self
            .surface_gate
            .write()
            .expect("capability registry poisoned");
        let mut inner = self.inner.write().expect("capability registry poisoned");
        if let Some(entry) = inner.get_mut(&owner) {
            entry.tool_states.remove(tool_name);
        }
        // An unload takes tools off the surface: bump the generation.
        self.generation.fetch_add(1, Ordering::Relaxed);
        self.catalog_version.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Lifecycle state of one capability tool: `Active` while executing,
    /// `Loaded` when that tool itself is on the surface, `Warm`/`Unloaded`
    /// after idle cooling, `Available` otherwise. Sibling tools of the
    /// same capability report `Available` until they are loaded
    /// individually. A disabled/quarantined capability reports
    /// `Available` regardless — its tools are not on the surface.
    pub fn tool_state(&self, tool_name: &str) -> Option<ToolLifecycle> {
        // Pre-fetch the core activation record: the Loaded gate reads it
        // without nesting the authority lock inside the registry read.
        let states = self.state.state_map();
        let inner = self.inner.read().expect("capability registry poisoned");
        inner.values().find_map(|entry| {
            entry
                .tool_specs
                .iter()
                .any(|spec| spec.name == tool_name)
                .then(|| {
                    let usable = states
                        .get(&entry.manifest.id)
                        .is_some_and(|state| state.activation.usable());
                    if entry.active {
                        ToolLifecycle::Active
                    } else if usable {
                        entry
                            .tool_states
                            .get(tool_name)
                            .map(|state| state.lifecycle)
                            .unwrap_or(ToolLifecycle::Available)
                    } else {
                        ToolLifecycle::Available
                    }
                })
        })
    }

    /// The full spec of one capability tool (for `capability.inspect`).
    pub fn tool_spec(&self, tool_name: &str) -> Option<ToolSpec> {
        let inner = self.inner.read().expect("capability registry poisoned");
        inner.values().find_map(|entry| {
            entry
                .tool_specs
                .iter()
                .find(|spec| spec.name == tool_name)
                .cloned()
        })
    }

    /// Unified discovery rows: every capability tool with its owner id and
    /// lifecycle state. The rows are derived metadata, cached across calls
    /// and rebuilt only when `catalog_version` changes — an unchanged
    /// catalog answers `capability.search` with an `Arc` clone instead of
    /// re-reading the registry and re-cloning every tool description.
    pub fn catalog_rows(&self) -> Arc<Vec<ToolCatalogEntry>> {
        let version = self.catalog_version.load(Ordering::Relaxed);
        if let Some((cached_version, rows)) = self.rows_cache.read().expect("poisoned").as_ref()
            && *cached_version == version
        {
            return rows.clone();
        }
        let rows = {
            // Pre-fetch the core activation record: the Loaded gate reads
            // it without nesting the authority lock inside the registry
            // read.
            let states = self.state.state_map();
            let inner = self.inner.read().expect("capability registry poisoned");
            let mut rows = Vec::new();
            for (id, entry) in inner.iter() {
                let owner = id.clone();
                let active = entry.active;
                let usable = states
                    .get(id)
                    .is_some_and(|state| state.activation.usable());
                for spec in &entry.tool_specs {
                    let state = if active {
                        ToolLifecycle::Active
                    } else if usable {
                        entry
                            .tool_states
                            .get(&spec.name)
                            .map(|state| state.lifecycle)
                            .unwrap_or(ToolLifecycle::Available)
                    } else {
                        ToolLifecycle::Available
                    };
                    rows.push(ToolCatalogEntry {
                        name: spec.name.clone(),
                        state,
                        owner: owner.clone(),
                        description: spec.description.clone(),
                        risk: spec.risk,
                        roles: spec.effective_roles(),
                    });
                }
            }
            rows.sort_by(|a, b| a.name.cmp(&b.name));
            rows
        };
        let rows = Arc::new(rows);
        *self
            .rows_cache
            .write()
            .expect("capability registry poisoned") = Some((version, rows.clone()));
        rows
    }

    /// Mark a capability tool as executing (Active until `mark_idle`).
    /// Executing a tool also refreshes its idle clock: a tool in active use
    /// never ages out mid-work. The per-capability lifecycle lock
    /// serializes the mark with an activation transition, so a
    /// disable/quarantine that is settling the capability either precedes
    /// this call (the invocation is refused and returns `false`) or follows
    /// it (the recorded cancellation handle is settled with the service).
    pub async fn mark_active(
        &self,
        tool_name: &str,
        cancel: &CancellationToken,
    ) -> AgentResult<bool> {
        let tick = self.stamp_now();
        let Some(owner) = self.owner_of(tool_name) else {
            return Ok(false);
        };
        let run_lock = {
            let inner = self.inner.read().expect("capability registry poisoned");
            match inner.get(&owner) {
                Some(entry) => entry.run_lock.clone(),
                None => return Ok(false),
            }
        };
        let _guard = run_lock.lock().await;
        // Re-check usability under the lifecycle lock: a transition that
        // waits here finished first and turned the capability unusable.
        let usable = self
            .state
            .activation(&owner)
            .is_some_and(|activation| activation.usable());
        if !usable {
            return Ok(false);
        }
        if let Some(entry) = self
            .inner
            .write()
            .expect("capability registry poisoned")
            .get_mut(&owner)
        {
            entry.active = true;
            entry.inflight.push(cancel.clone());
            if let Some(state) = entry.tool_states.get_mut(tool_name) {
                state.last_used_tick = tick;
            }
        }
        // The discovery rows carry the Active state: invalidate the cache.
        self.catalog_version.fetch_add(1, Ordering::Relaxed);
        Ok(true)
    }

    /// Clear the executing marker after a call finished and drop the
    /// invocation's cancellation handle from the in-flight set. Serialized
    /// with activation transitions like `mark_active`, so a settling
    /// disable cannot observe a half-cleared record.
    pub async fn mark_idle(&self, tool_name: &str, cancel: &CancellationToken) -> AgentResult<()> {
        let Some(owner) = self.owner_of(tool_name) else {
            return Ok(());
        };
        let run_lock = {
            let inner = self.inner.read().expect("capability registry poisoned");
            match inner.get(&owner) {
                Some(entry) => entry.run_lock.clone(),
                None => return Ok(()),
            }
        };
        let _guard = run_lock.lock().await;
        if let Some(entry) = self
            .inner
            .write()
            .expect("capability registry poisoned")
            .get_mut(&owner)
        {
            entry.active = false;
            entry.inflight.retain(|token| !token.same_token(cancel));
        }
        // The discovery rows carry the Active state: invalidate the cache.
        self.catalog_version.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// The per-tool lifecycle safe point, called by the merged dispatcher
    /// once per model round (the same safe point that ages the builtin
    /// catalog). A loaded capability tool that stays idle cools
    /// Loaded -> Warm -> Unloaded exactly like a builtin tool; the active
    /// task's tool-demand set (`roots`) protects required capability tools
    /// from idle aging, so TaskAnchor-driven roots cover the whole unified
    /// surface, not just the builtin half.
    pub fn gc(&self, roots: &[String]) {
        self.gc_with_pressure(roots, 0)
    }

    /// Reconcile runtime-owned schema leases without advancing the idle
    /// clock. Loaded, unrooted capability tools move to Warm: their process,
    /// catalog row and exact reload path remain intact, but their schema no
    /// longer consumes the next model request.
    pub fn reconcile_leases(&self, roots: &[String]) -> ToolLeaseReconcileReport {
        let _surface = self
            .surface_gate
            .write()
            .expect("capability registry poisoned");
        let mut inner = self.inner.write().expect("capability registry poisoned");
        let mut candidates: Vec<(String, String)> = inner
            .iter()
            .flat_map(|(owner, entry)| {
                entry.tool_states.iter().filter_map(move |(name, state)| {
                    (state.lifecycle == ToolLifecycle::Loaded)
                        .then_some((owner.clone(), name.clone()))
                })
            })
            .collect();
        candidates.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

        let mut report = ToolLeaseReconcileReport::default();
        let mut changed = false;
        for (owner, name) in candidates {
            let persistent = inner
                .get(&owner)
                .and_then(|entry| entry.tool_states.get(&name))
                .is_some_and(|state| state.persistent_load);
            if persistent {
                report.record_retained_persistent();
                continue;
            }
            if roots.iter().any(|root| root == &name) {
                report.record_retained();
                continue;
            }
            if let Some(state) = inner
                .get_mut(&owner)
                .and_then(|entry| entry.tool_states.get_mut(&name))
            {
                state.lifecycle = ToolLifecycle::Warm;
                changed = true;
                report.record_released(&name);
            }
        }
        if changed {
            self.generation.fetch_add(1, Ordering::Relaxed);
            self.catalog_version.fetch_add(1, Ordering::Relaxed);
        }
        report
    }

    /// 统一表面驻留预算下的安全点：Loaded→Warm 冷却
    /// 只由合并压力驱动（本侧 + builtin 侧字节数共用同一组水位，超
    /// 高位才按最久未用冷却到低水位），替代 capability 侧原纯 TTL；
    /// Warm→Unloaded 的闲置卸载保持不变。外部表面先于核心表面承担
    /// 压力；`external_loaded_bytes` 为 0 时本侧只在自身超预算时冷却。
    pub fn gc_with_pressure(&self, roots: &[String], external_loaded_bytes: usize) {
        // The single place this clock advances: once per model round, at
        // the same safe point that ages the builtin catalog.
        let tick = self.tick.fetch_add(1, Ordering::Relaxed) + 1;
        let mut changed = false;
        {
            let mut inner = self.inner.write().expect("capability registry poisoned");
            let own = Self::loaded_bytes_locked(&inner);
            let total = own.saturating_add(external_loaded_bytes);
            let over_pressure = SURFACE_SOFT_HIGH_BYTES > 0 && total > SURFACE_SOFT_HIGH_BYTES;
            // 压力路径：与 builtin 相同的资格规则（非 root、已达闲置
            // 阈值），按最久未用把 Loaded 冷却到 Warm，到低水位为止。
            // 低水位以下不再有纯 TTL 冷却——Loaded 驻留完全由统一
            // 预算驱动（替代 capability 侧纯 TTL）。
            if over_pressure {
                let mut aging: Vec<(String, u64, usize)> = Vec::new();
                for entry in inner.values() {
                    let bytes_by_name: std::collections::HashMap<&str, usize> = entry
                        .tool_specs
                        .iter()
                        .map(|spec| (spec.name.as_str(), spec_schema_bytes(spec)))
                        .collect();
                    for (name, state) in &entry.tool_states {
                        if roots.iter().any(|root| root == name)
                            || state.persistent_load
                            || state.lifecycle != ToolLifecycle::Loaded
                        {
                            continue;
                        }
                        let idle = tick.saturating_sub(state.last_used_tick);
                        if idle < self.idle_to_warm_ticks {
                            continue;
                        }
                        if let Some(bytes) = bytes_by_name.get(name.as_str()) {
                            aging.push((name.clone(), idle, *bytes));
                        }
                    }
                }
                aging.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
                let mut running_total = total;
                for (name, _, bytes) in aging {
                    if running_total <= SURFACE_LOW_WATERMARK_BYTES {
                        break;
                    }
                    if set_tool_warm(&mut inner, &name) {
                        running_total = running_total.saturating_sub(bytes);
                        changed = true;
                    }
                }
            }
            // Warm→Unloaded 的闲置卸载保持不变（与 builtin 一致）：Warm
            // 已不在模型表面，卸载只影响重载成本，不占表面预算。
            for entry in inner.values_mut() {
                for (name, state) in entry.tool_states.iter_mut() {
                    if roots.iter().any(|root| root == name) {
                        continue;
                    }
                    if state.persistent_load {
                        continue;
                    }
                    let idle = tick.saturating_sub(state.last_used_tick);
                    if matches!(state.lifecycle, ToolLifecycle::Warm)
                        && idle >= self.warm_to_unload_ticks
                    {
                        state.lifecycle = ToolLifecycle::Unloaded;
                        changed = true;
                    }
                }
            }
        }
        if changed {
            self.generation.fetch_add(1, Ordering::Relaxed);
            self.catalog_version.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// 本侧当前 Loaded 工具的 schema 字节总量。持锁调用。
    fn loaded_bytes_locked(inner: &HashMap<String, Entry>) -> usize {
        inner
            .values()
            .flat_map(|entry| {
                entry.tool_states.iter().filter_map(|(name, state)| {
                    (state.lifecycle == ToolLifecycle::Loaded).then_some(name.as_str())
                })
            })
            .filter_map(|name| {
                inner.values().find_map(|entry| {
                    entry
                        .tool_specs
                        .iter()
                        .find(|spec| spec.name == name)
                        .map(spec_schema_bytes)
                })
            })
            .sum()
    }

    /// 当前 Loaded 工具的 schema 字节总量（统一预算的压力输入之一）。
    pub fn loaded_surface_bytes(&self) -> usize {
        let inner = self.inner.read().expect("capability registry poisoned");
        Self::loaded_bytes_locked(&inner)
    }

    /// Snapshot of every registered capability's surface state (activation +
    /// loaded tools), for checkpoints. Registration identity itself is not
    /// part of the snapshot: capabilities are re-registered by the
    /// composition root on a fresh run, then this re-applies their flags.
    pub fn snapshot(&self) -> Vec<crate::checkpoint::CapabilitySnapshot> {
        // Pre-fetch the core state record: the activation column reads it
        // without nesting the authority lock inside the registry read.
        let states = self.state.state_map();
        let inner = self.inner.read().expect("capability registry poisoned");
        let mut entries: Vec<_> = inner
            .iter()
            .map(|(id, entry)| {
                // Loaded and Warm tools both survive a checkpoint: Warm is
                // off the surface but retained in the catalog, so restore
                // brings it back ready. Unloaded/Available are not on the
                // surface and do not need a surface claim.
                let mut loaded_tools: Vec<String> = entry
                    .tool_states
                    .iter()
                    .filter(|(_, state)| {
                        matches!(state.lifecycle, ToolLifecycle::Loaded | ToolLifecycle::Warm)
                    })
                    .map(|(name, _)| name.clone())
                    .collect();
                loaded_tools.sort();
                crate::checkpoint::CapabilitySnapshot {
                    id: id.clone(),
                    // Fail closed: an entry without a core state record
                    // (unreachable by construction) snapshots as Disabled.
                    activation: states
                        .get(id)
                        .map(|state| state.activation)
                        .unwrap_or(CapabilityActivation::Disabled),
                    // The legacy whole-capability flag mirrors "at least one
                    // tool loaded" so older readers still see a non-empty
                    // surface; the per-tool list is authoritative.
                    loaded: !loaded_tools.is_empty(),
                    loaded_tools,
                }
            })
            .collect();
        entries.sort_by(|a, b| a.id.cmp(&b.id));
        entries
    }

    /// Re-apply a checkpoint's capability surface state. Activation uses a
    /// fail-closed monotonic meet with current live authority, so an old
    /// Enabled checkpoint cannot undo a newer disable/quarantine. The
    /// loaded-tool surface is rebuilt only when that effective activation
    /// remains usable. Old whole-capability checkpoints
    /// (`loaded: true` with no tool list) migrate to "every declared tool
    /// loaded". Returns how many registered capability rows were actually
    /// applied; unknown ids do not count.
    pub fn restore(&self, state: &[crate::checkpoint::CapabilitySnapshot]) -> usize {
        let _surface = self
            .surface_gate
            .write()
            .expect("capability registry poisoned");
        // The surface gate freezes registry activation transitions, so this
        // one authority view stays valid while the mechanical surface is
        // rebuilt below without nesting authority and registry locks.
        let live_states = self.state.state_map();
        let mut inner = self.inner.write().expect("capability registry poisoned");
        let mut restored_states = Vec::with_capacity(state.len());
        for entry in state {
            let Some(current) = inner.get_mut(&entry.id) else {
                // The capability is not registered in this run; its flags
                // have nothing to apply to.
                continue;
            };
            let Some(live_state) = live_states.get(&entry.id).copied() else {
                // Registration guarantees a core state row. If that
                // invariant is ever broken, fail closed rather than
                // constructing a model-visible surface without authority.
                current.tool_states.clear();
                continue;
            };
            let activation = restore_activation_meet(live_state.activation, entry.activation);
            // The checkpoint carries only mechanical residency. Live host
            // sources are re-established by the composition root before
            // restore and merged here; restored-only rows remain releasable.
            let persistent_tools: HashSet<String> = current
                .tool_states
                .iter()
                .filter(|(_, state)| state.persistent_load)
                .map(|(name, _)| name.clone())
                .collect();
            if activation.usable() && !entry.loaded_tools.is_empty() {
                // Per-tool format: only the named tools go on the surface,
                // and only those the capability actually declares in this
                // run (names unknown here are dropped).
                current.tool_states = entry
                    .loaded_tools
                    .iter()
                    .filter(|name| {
                        current
                            .tool_specs
                            .iter()
                            .any(|spec| spec.name.as_str() == *name)
                    })
                    .map(|name| {
                        (
                            name.clone(),
                            CapabilityToolState {
                                lifecycle: ToolLifecycle::Loaded,
                                last_used_tick: 0,
                                persistent_load: persistent_tools.contains(name),
                            },
                        )
                    })
                    .collect();
            } else if activation.usable() && entry.loaded {
                // Legacy whole-capability format: everything was on the
                // surface in the checkpoint.
                current.tool_states = current
                    .tool_specs
                    .iter()
                    .map(|spec| {
                        (
                            spec.name.clone(),
                            CapabilityToolState {
                                lifecycle: ToolLifecycle::Loaded,
                                last_used_tick: 0,
                                persistent_load: persistent_tools.contains(&spec.name),
                            },
                        )
                    })
                    .collect();
            } else {
                current.tool_states.clear();
            }
            if activation.usable() {
                // A current-run host source outranks stale mechanical
                // residency. Union it back even when an older checkpoint did
                // not list the tool; only tools still declared now qualify.
                for name in persistent_tools {
                    if current.tool_specs.iter().any(|spec| spec.name == name) {
                        current
                            .tool_states
                            .entry(name)
                            .or_insert(CapabilityToolState {
                                lifecycle: ToolLifecycle::Loaded,
                                last_used_tick: 0,
                                persistent_load: true,
                            });
                    }
                }
            }
            restored_states.push((
                entry.id.clone(),
                CapabilityState {
                    status: live_state.status,
                    activation,
                },
            ));
        }
        drop(inner);
        let applied = restored_states.len();
        self.state.restore(&restored_states);
        // The restore attempt is a serialized surface epoch even when none
        // of its ids are registered. Preserve that generation fence while
        // reporting only actually matched rows to the restore event.
        self.generation.fetch_add(1, Ordering::Relaxed);
        self.catalog_version.fetch_add(1, Ordering::Relaxed);
        applied
    }

    /// Start every eager capability that has not started yet (host start).
    /// Disabled/quarantined capabilities are not started — they are not
    /// usable, so there is nothing to run.
    pub async fn start_eager(&self) -> AgentResult<()> {
        // Pre-fetch the core activation record: the usable gate reads it
        // without nesting the authority lock inside the registry read.
        let states = self.state.state_map();
        let ids: Vec<String> = {
            let inner = self.inner.read().expect("capability registry poisoned");
            inner
                .iter()
                .filter(|(_, entry)| {
                    states
                        .get(&entry.manifest.id)
                        .is_some_and(|state| state.activation.usable())
                        && entry.manifest.lifecycle == CapabilityLifecycle::Eager
                        && matches!(
                            entry.run_state,
                            CapabilityRunState::Stopped | CapabilityRunState::Failed
                        )
                })
                .map(|(id, _)| id.clone())
                .collect()
        };
        for id in ids {
            self.ensure_started(&id).await?;
        }
        Ok(())
    }

    /// Start a capability on first use (lazy lifecycle) and drive it to
    /// `Started`. A disabled/quarantined capability is rejected: the start
    /// is the point where "not usable" would otherwise turn into a running
    /// process.
    ///
    /// The transition is serialized per capability: a second concurrent
    /// caller either observes `Started` (and returns immediately) or waits
    /// for the in-flight transition to finish, then re-checks — it never
    /// issues a second `start()`. The per-capability lock is held across the
    /// async `start()` call, so the capability's `start` must not re-enter
    /// the registry for the same capability.
    ///
    /// The `Started` record is probed against the adapter's liveness: a
    /// child that died behind a stale record is downgraded and re-started
    /// through the adapter's restart path instead of being trusted because
    /// the registry never observed the death.
    pub async fn ensure_started(&self, id: &str) -> AgentResult<()> {
        // Fast path: a Started record whose adapter probes live is ready —
        // no lifecycle-lock round-trip. A stale Started record (dead
        // child) falls through to the serialized path below.
        {
            let capability = {
                let inner = self.inner.read().expect("capability registry poisoned");
                match inner.get(id) {
                    Some(entry) if entry.run_state == CapabilityRunState::Started => {
                        Some(entry.capability.clone())
                    }
                    _ => None,
                }
            };
            if let Some(capability) = capability
                && capability.is_live().await
            {
                return Ok(());
            }
        }
        let run_lock = {
            let inner = self.inner.read().expect("capability registry poisoned");
            inner
                .get(id)
                .ok_or_else(|| {
                    AgentError::InvalidRequest(format!("capability '{id}' is not registered"))
                })?
                .run_lock
                .clone()
        };
        // Serialize the transition: only one caller drives
        // Stopped/Failed -> Starting -> Started/Failed at a time.
        let _guard = run_lock.lock().await;
        // Pre-fetch the core activation record before the inner read: the
        // usable gate below reads it without nesting the authority lock.
        let activation = self
            .state
            .activation(id)
            .unwrap_or(CapabilityActivation::Disabled);
        // The record snapshot is stable while the lifecycle lock is held
        // (every transition mutates `run_state` under it), so the probe
        // below cannot race a concurrent start/stop/activation.
        let (capability, run_state) = {
            let inner = self.inner.read().expect("capability registry poisoned");
            let entry = inner.get(id).ok_or_else(|| {
                AgentError::InvalidRequest(format!("capability '{id}' is not registered"))
            })?;
            (entry.capability.clone(), entry.run_state)
        };
        match run_state {
            CapabilityRunState::Started => {
                if capability.is_live().await {
                    return Ok(());
                }
                // Live probe failed behind a Started record: the service
                // died without the registry noticing. Downgrade so the
                // start path below runs the adapter's restart path.
                let mut inner = self.inner.write().expect("capability registry poisoned");
                if let Some(entry) = inner.get_mut(id) {
                    entry.run_state = CapabilityRunState::Failed;
                }
            }
            // Unreachable while holding the run lock (the other caller
            // finished before we acquired it), kept defensive.
            CapabilityRunState::Starting | CapabilityRunState::Stopping => {
                return Err(AgentError::InvalidRequest(format!(
                    "capability '{id}' is {}; cannot start now",
                    run_state.as_str()
                )));
            }
            CapabilityRunState::Stopped | CapabilityRunState::Failed => {}
        }
        if !activation.usable() {
            return Err(AgentError::InvalidRequest(format!(
                "capability '{id}' is {}; enable it before use",
                activation.as_str()
            )));
        }
        {
            let mut inner = self.inner.write().expect("capability registry poisoned");
            if let Some(entry) = inner.get_mut(id) {
                entry.run_state = CapabilityRunState::Starting;
            }
        }
        match capability.start().await {
            Ok(()) => {
                let mut inner = self.inner.write().expect("capability registry poisoned");
                if let Some(entry) = inner.get_mut(id) {
                    entry.run_state = CapabilityRunState::Started;
                }
                Ok(())
            }
            Err(error) => {
                let mut inner = self.inner.write().expect("capability registry poisoned");
                if let Some(entry) = inner.get_mut(id) {
                    entry.run_state = CapabilityRunState::Failed;
                }
                Err(error)
            }
        }
    }

    /// Whether the capability's backing service is live right now (the
    /// adapter's answer, not the registry record). Consulted after a failed
    /// invocation to decide whether the lifecycle record must downgrade.
    pub async fn is_live(&self, id: &str) -> bool {
        let capability = {
            let inner = self.inner.read().expect("capability registry poisoned");
            match inner.get(id) {
                Some(entry) => entry.capability.clone(),
                None => return false,
            }
        };
        capability.is_live().await
    }

    /// Downgrade a Started capability to Failed after an invocation left
    /// its connection dead, so the next start drives the adapter's restart
    /// path. Conditional on purpose: a disable/quarantine transition owns
    /// the record while it settles (never overwrite its Stopped endpoint),
    /// and an unusable capability must not be pushed into a restart.
    pub fn record_poisoned(&self, id: &str) {
        let usable = self
            .state
            .activation(id)
            .is_some_and(|activation| activation.usable());
        if !usable {
            return;
        }
        let mut inner = self.inner.write().expect("capability registry poisoned");
        if let Some(entry) = inner.get_mut(id)
            && entry.run_state == CapabilityRunState::Started
        {
            entry.run_state = CapabilityRunState::Failed;
        }
    }

    /// Stop every capability and drive it back to `Stopped` (host stop).
    /// Best effort: every capability gets its stop call even when an
    /// earlier one fails, and all errors are aggregated into one result.
    /// Each stop transition takes the per-capability run lock, so it cannot
    /// race an in-flight start of the same capability; a stop failure
    /// leaves the capability `Failed` (observable, retryable).
    pub async fn stop_all(&self) -> AgentResult<()> {
        let ids: Vec<String> = self
            .inner
            .read()
            .expect("capability registry poisoned")
            .keys()
            .cloned()
            .collect();
        let mut errors = Vec::new();
        for id in ids {
            let run_lock = {
                let inner = self.inner.read().expect("capability registry poisoned");
                match inner.get(&id) {
                    Some(entry) => entry.run_lock.clone(),
                    None => continue,
                }
            };
            let _guard = run_lock.lock().await;
            let capability = {
                let inner = self.inner.read().expect("capability registry poisoned");
                match inner.get(&id) {
                    Some(entry) => entry.capability.clone(),
                    None => continue,
                }
            };
            {
                let mut inner = self.inner.write().expect("capability registry poisoned");
                if let Some(entry) = inner.get_mut(&id) {
                    entry.run_state = CapabilityRunState::Stopping;
                }
            }
            match capability.stop().await {
                Ok(()) => {
                    let mut inner = self.inner.write().expect("capability registry poisoned");
                    if let Some(entry) = inner.get_mut(&id) {
                        entry.run_state = CapabilityRunState::Stopped;
                    }
                }
                Err(error) => {
                    let mut inner = self.inner.write().expect("capability registry poisoned");
                    if let Some(entry) = inner.get_mut(&id) {
                        entry.run_state = CapabilityRunState::Failed;
                    }
                    errors.push(error);
                }
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(aggregate_errors(errors))
        }
    }
}

/// Join multiple errors into one message so a best-effort teardown can
/// report every failure instead of the first one it hit.
fn aggregate_errors(errors: Vec<AgentError>) -> AgentError {
    let message = errors
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ");
    AgentError::Internal(message)
}

/// A `ToolDispatcher` that merges the trusted core's tools with the dynamic
/// capabilities' tools under one unified lifecycle. The kernel keeps talking
/// to one `ToolDispatcher`; capabilities are registered against the shared
/// registry at runtime. The unified control tools (`capability.search` /
/// `capability.inspect` / `capability.load` / `capability.unload`) are
/// provided here — they cover the builtin catalog *and* the capability
/// registry, and the builtin's own control tools are filtered out of the
/// surface to avoid duplicates.
pub struct CapabilityAwareDispatcher {
    base: Arc<dyn ToolDispatcher>,
    capabilities: Arc<CapabilityRegistry>,
    /// The workspace capabilities may touch, if the composition root wired
    /// one in. Capabilities never receive this directly — every invocation
    /// gets a `CapabilityInvocationContext` whose confined handles are
    /// built from it.
    workspace: Option<Arc<Workspace>>,
    /// 宿主授权映射：为已准入插件推导批准意图。组合根注入与内核租约
    /// 路径相同的来源；缺省时退回按声明风险的空意图，未准入插件无法
    /// 借此扩权。
    host_policies: Option<std::sync::Arc<dyn HostToolPolicies>>,
    /// Installed plugin packages (E1): the source of on-demand skill body
    /// reads through `capability.manage` `read_skill`. `None` means the
    /// composition configured no plugin catalog and skill reads refuse.
    plugins: Option<Arc<crate::PluginRegistry>>,
}

impl CapabilityAwareDispatcher {
    pub fn new(base: Arc<dyn ToolDispatcher>, capabilities: Arc<CapabilityRegistry>) -> Self {
        Self::with_workspace(base, capabilities, None)
    }

    /// Constructor with a workspace: capabilities that declare
    /// `workspace:*` / artifact permissions receive confined handles into
    /// it inside their invocation context. Without it, those permissions
    /// are granted as declarations only (nothing to touch).
    pub fn with_workspace(
        base: Arc<dyn ToolDispatcher>,
        capabilities: Arc<CapabilityRegistry>,
        workspace: Option<Arc<Workspace>>,
    ) -> Self {
        // The runtime owns the builtin tool names and the control tools;
        // capabilities may never shadow them (registration rejects them).
        let mut reserved: Vec<String> =
            base.catalog().into_iter().map(|entry| entry.name).collect();
        reserved.push(CAPABILITY_MANAGE.to_string());
        capabilities.reserve_names(reserved);
        Self {
            base,
            capabilities,
            workspace,
            host_policies: None,
            plugins: None,
        }
    }

    /// 安装宿主授权映射（与内核配置同一来源）。
    pub fn with_host_policies(mut self, policies: std::sync::Arc<dyn HostToolPolicies>) -> Self {
        self.host_policies = Some(policies);
        self
    }

    /// Wire the installed-plugin catalog (E1): `capability.manage`
    /// `read_skill` serves on-demand, bounded skill bodies from it. Without
    /// a catalog, skill reads refuse — they never silently return empty.
    pub fn with_plugin_registry(mut self, plugins: Arc<crate::PluginRegistry>) -> Self {
        self.plugins = Some(plugins);
        self
    }

    /// The control tool is always visible; skill reads require a wired provider.
    /// Package activation is checked at read time and does not rewrite schemas.
    fn control_specs(&self) -> Vec<ToolSpec> {
        let mut ops = vec!["search", "find_load", "inspect", "load", "unload"];
        let mut named_ops = vec!["inspect", "load", "unload"];
        if self.plugins.is_some() {
            ops.push("read_skill");
            named_ops.push("read_skill");
        }
        let name_description = if self.plugins.is_some() {
            "Tool name; read_skill: ACTIVE plugin skill id."
        } else {
            "Exact tool name."
        };
        vec![ToolSpec {
            name: CAPABILITY_MANAGE.into(),
            description: "Find tools. find_load loads a unique match.".into(),
            input_schema: json!({
                    "type": "object",
                    "required": ["op"],
                    "allOf": [{"if":{"properties":{"op":{"enum":named_ops}},"required":["op"]},
                        "then":{"required":["name"]}}],
                    "properties": {
                        "op": {"type": "string", "enum": ops},
                    "name": {"type": "string", "minLength":1, "description":name_description},
                    "query": {"type": "string"},
                    "role": {
                        "type": "string",
                        "enum": ["read_resource", "search", "inspect_diff", "verify", "mutate", "escape_hatch"]
                    },
                    "limit": {"type": "integer", "minimum": 1, "maximum": 50},
                    "cursor": {"type": "string"}
                }
            }),
            risk: agent_contracts::ToolRisk::ReadOnly,
            output_budget: None,
            roles: vec![ToolSemanticRole::Search],
        }]
    }

    /// The unified catalog: builtin rows plus capability rows, sorted by name.
    fn unified_catalog(&self) -> Vec<ToolCatalogEntry> {
        let mut rows = self.base.catalog();
        rows.extend(self.capabilities.catalog_rows().iter().cloned());
        rows.sort_by(|a, b| a.name.cmp(&b.name));
        rows
    }
}

#[async_trait]
impl ToolDispatcher for CapabilityAwareDispatcher {
    async fn shutdown(&self) -> AgentResult<()> {
        self.base.shutdown().await
    }

    fn workspace_scope_identity(&self) -> Option<String> {
        let declared = self.workspace.as_ref()?.task_binding()?.fingerprint();
        self.base
            .workspace_scope_identity()
            .filter(|actual| *actual == declared)
    }

    fn specs(&self) -> Vec<ToolSpec> {
        // Keep the compatibility read just as coherent as the round path;
        // `snapshot` no longer delegates back to `specs`, so this cannot
        // recurse.
        self.snapshot().specs
    }

    fn snapshot(&self) -> ToolSurfaceSnapshot {
        // Return the complete currently-loaded candidate surface. The
        // RuntimeActor's RoundSurfacePlan owns the only schema-budget
        // projection because Task Must/Prefer/KeepReady demands must be able
        // to participate before anything is omitted.
        // Freeze capability surface writers while the independent base
        // dispatcher captures its own atomic snapshot. `inner` is not held
        // across that callback, and the base layer cannot depend on this
        // runtime registry, so the two source revisions describe one real
        // common cut without retries or an unstable fallback.
        let _surface = self
            .capabilities
            .surface_gate
            .read()
            .expect("capability registry poisoned");
        let (capability_specs, capability_generation) = self.capabilities.loaded_surface();
        let base_snapshot = self.base.snapshot();
        let base_generation = base_snapshot.generation;
        let mut source_revisions = base_snapshot.source_revisions;
        source_revisions.capability_catalog_generation = capability_generation;
        let mut specs: Vec<ToolSpec> = base_snapshot
            .specs
            .into_iter()
            // The unified control tool lives here; drop the builtin's own
            // copy so the surface has no duplicate.
            .filter(|spec| spec.name != CAPABILITY_MANAGE)
            .collect();
        specs.extend(capability_specs);
        specs.extend(self.control_specs());
        specs.sort_by(|a, b| a.name.cmp(&b.name));
        ToolSurfaceSnapshot {
            specs,
            // The unified surface generation: the base catalog's generation
            // (its own load/unload/gc transitions) combined with the
            // capability registry's (register/activation/load/unload), so a
            // dynamic capability change is auditably visible in the
            // snapshot — the generation tracks the whole surface, not just
            // the builtin half of it.
            generation: base_generation.wrapping_add(capability_generation),
            source_revisions,
            ..ToolSurfaceSnapshot::default()
        }
    }

    fn may_omit_from_round(&self, name: &str) -> bool {
        // A capability tool is optional at this pre-TaskAnchor stage. Base
        // tools delegate to their own catalog because only the concrete
        // provider knows which entries are configured as core.
        // `capability.manage` stays fail-closed. `context.manage` follows
        // the builtin catalog (production default is catalog-only).
        if name == CAPABILITY_MANAGE {
            false
        } else if self.capabilities.owner_of(name).is_some() {
            true
        } else {
            self.base.may_omit_from_round(name)
        }
    }

    fn gc(&self, roots: &[String]) {
        // 统一表面驻留预算：先取 builtin 侧已加载字节
        // 数作为外部压力输入，能力侧与 builtin 共用同一组水位；外部
        // 表面优先承担冷却，builtin 核心随后按自身水位评估。
        let base_bytes = self.base.loaded_surface_bytes();
        self.capabilities.gc_with_pressure(roots, base_bytes);
        self.base.gc(roots);
    }

    fn reconcile_leases(&self, roots: &[String]) -> ToolLeaseReconcileReport {
        // Both partitions make their transition at the same actor safe
        // point. Merge exact counters and a bounded deterministic sample.
        let mut report = self.capabilities.reconcile_leases(roots);
        report.merge(self.base.reconcile_leases(roots));
        report
    }

    fn loaded_surface_bytes(&self) -> usize {
        self.base
            .loaded_surface_bytes()
            .saturating_add(self.capabilities.loaded_surface_bytes())
    }

    fn catalog(&self) -> Vec<ToolCatalogEntry> {
        self.unified_catalog()
    }

    fn load_tool(&self, name: &str) -> AgentResult<()> {
        if self.capabilities.owner_of(name).is_some() {
            return self.capabilities.load_tool(name);
        }
        self.base.load_tool(name)
    }

    fn load_tool_for_lease(&self, name: &str) -> AgentResult<()> {
        if self.capabilities.owner_of(name).is_some() {
            return self.capabilities.load_tool_for_lease(name);
        }
        self.base.load_tool_for_lease(name)
    }

    fn unload_tool(&self, name: &str) -> AgentResult<()> {
        if self.capabilities.owner_of(name).is_some() {
            return self.capabilities.unload_tool(name);
        }
        self.base.unload_tool(name)
    }

    fn inspect_tool(&self, name: &str) -> Option<ToolSpec> {
        self.capabilities
            .tool_spec(name)
            .or_else(|| self.base.inspect_tool(name))
    }

    fn execution_attribution(
        &self,
        call: &agent_contracts::ToolCall,
    ) -> agent_contracts::ToolExecutionAttribution {
        if self.capabilities.owner_of(&call.name).is_some() {
            // Capability-declared roles and output metadata are discovery /
            // model payload, not Runtime fact authority. A future operator
            // policy may explicitly attribute an admitted capability; until
            // then dynamic calls fail closed as unattributed.
            agent_contracts::ToolExecutionAttribution::default()
        } else {
            self.base.execution_attribution(call)
        }
    }

    /// This layer owns the reserved control handler and its native stamps.
    /// Foreign capability stamps are stripped before reaching this lane;
    /// unstamped control results stay unknown, including delegated lifecycle ops.
    fn execution_facts(&self, output: &ToolOutput) -> agent_contracts::ToolExecutionFacts {
        if output.tool_name == CAPABILITY_MANAGE {
            output
                .native_execution_facts()
                .unwrap_or_else(agent_contracts::ToolExecutionFacts::empty)
        } else if self.capabilities.owner_of(&output.tool_name).is_some() {
            agent_contracts::ToolExecutionFacts::empty()
        } else {
            self.base.execution_facts(output)
        }
    }

    /// Capability-owned tools never carry a recipe table; the decision
    /// delegates to the wrapped builtin dispatcher, which fails closed.
    fn verification_equivalent(&self, left: (&str, &str), right: (&str, &str)) -> bool {
        self.base.verification_equivalent(left, right)
    }

    fn process_sessions(
        &self,
        task_id: agent_contracts::TaskId,
    ) -> Option<agent_contracts::ProcessSessionInventory> {
        self.base.process_sessions(task_id)
    }

    fn verification_coverage_declarations(
        &self,
    ) -> Vec<agent_contracts::VerificationCoverageDeclaration> {
        self.base.verification_coverage_declarations()
    }

    fn verification_recipe_probes(&self) -> Option<Vec<agent_contracts::VerificationProbe>> {
        self.base.verification_recipe_probes()
    }

    async fn execute(&self, request: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
        request.validate().map_err(AgentError::InvalidRequest)?;
        let name = request.call.name.clone();
        match name.as_str() {
            CAPABILITY_MANAGE => self.run_manage(request).await.map(ToolOutcome::Value),
            _ => {
                if let Some(id) = self.capabilities.owner_of(&name) {
                    let effectful = self
                        .capabilities
                        .tool_spec(&name)
                        .is_some_and(|spec| spec.risk != agent_contracts::ToolRisk::ReadOnly);
                    if effectful != request.effect_context.is_some() {
                        return Err(AgentError::InvalidRequest(format!(
                            "capability tool '{name}' {} a Core-issued effect context",
                            if effectful {
                                "requires"
                            } else {
                                "must not receive"
                            }
                        )));
                    }
                    let capability = self
                        .capabilities
                        .by_tool(&name)
                        .ok_or_else(|| AgentError::Tool(format!("unknown tool: {name}")))?;
                    // The id and the grant come from the registry's records
                    // (the grant is a core record captured at admission),
                    // never from the live capability object: a capability
                    // that returns a different manifest after registration
                    // cannot escalate what it holds.
                    let grant = self
                        .capabilities
                        .granted_permissions(&id)
                        .ok_or_else(|| AgentError::Tool(format!("unknown tool: {name}")))?;
                    // Activation gate (defense in depth: `load_tool` already
                    // blocks disabled capabilities; the route here must too).
                    match self.capabilities.activation(&id) {
                        Some(activation) if activation.usable() => {}
                        Some(activation) => {
                            return Err(AgentError::Tool(format!(
                                "capability '{id}' is {}; enable it before invoking its tools",
                                activation.as_str()
                            )));
                        }
                        None => return Err(AgentError::Tool(format!("unknown tool: {name}"))),
                    }
                    self.capabilities.ensure_started(&id).await?;
                    // Disable/quarantine waits on the same per-capability
                    // lifecycle lock, so this admission is race-free: a
                    // capability that turned unusable between the start
                    // and the mark refuses the invocation instead of
                    // starting a call against a settling service.
                    if !self
                        .capabilities
                        .mark_active(&name, &request.cancel)
                        .await?
                    {
                        return Err(AgentError::Tool(format!(
                            "capability '{id}' became {} while its tool was starting",
                            self.capabilities
                                .activation(&id)
                                .map(|activation| activation.as_str())
                                .unwrap_or("unavailable")
                        )));
                    }
                    let cancel = request.cancel.clone();
                    let ctx = self.invocation_context(&grant, &request);
                    let outcome = self
                        .invoke_capability_with_remote_barrier(capability.as_ref(), request, ctx)
                        .await;
                    let _ = self.capabilities.mark_idle(&name, &cancel).await;
                    // A failed invocation that left the adapter dead
                    // (poisoned connection) downgrades the lifecycle record
                    // so the next start uses the adapter's restart path.
                    // Domain failures with a live connection stay untouched.
                    if outcome.is_err() && !self.capabilities.is_live(&id).await {
                        self.capabilities.record_poisoned(&id);
                    }
                    return Self::map_capability_outcome(&id, &grant, outcome);
                }
                self.base.execute(request).await
            }
        }
    }
}

/// A staged-only view over a confined workspace handle, handed to a
/// capability that declared `workspace:write`. The direct `write` path is
/// refused: a capability must stage a mutation as an `EffectRequest` via
/// `prepare_write`, and the runtime commits it behind the generation fence —
/// the capability computes, the core executes. A mutation applied during
/// `invoke` would bypass actor generation, cancellation and effect rollback.
struct StagedOnlyWorkspace(Arc<dyn WorkspaceHandle>);

#[async_trait]
impl WorkspaceHandle for StagedOnlyWorkspace {
    fn root(&self) -> &Path {
        self.0.root()
    }
    async fn resolve(&self, relative: &str) -> AgentResult<PathBuf> {
        self.0.resolve(relative).await
    }
    async fn read(&self, relative: &str) -> AgentResult<Vec<u8>> {
        self.0.read(relative).await
    }
    async fn read_bounded(
        &self,
        relative: &str,
        max_bytes: usize,
    ) -> AgentResult<agent_contracts::BoundedRead> {
        self.0.read_bounded(relative, max_bytes).await
    }
    async fn write(&self, _relative: &str, _content: &[u8]) -> AgentResult<()> {
        Err(AgentError::InvalidRequest(
            "capability writes must be staged: call prepare_write and return a CapabilityOutcome::EffectRequest; direct write bypasses the effect fence".into(),
        ))
    }
    async fn prepare_write(&self, relative: &str, content: &[u8]) -> AgentResult<Box<dyn Effect>> {
        self.0.prepare_write(relative, content).await
    }
}

/// A read-only view over a confined workspace handle, handed to a
/// capability that declared `workspace:read` but not `workspace:write`.
/// The write path is blocked by construction, not by trust.
struct ReadOnlyWorkspace(Arc<dyn WorkspaceHandle>);

#[async_trait]
impl WorkspaceHandle for ReadOnlyWorkspace {
    fn root(&self) -> &Path {
        self.0.root()
    }
    async fn resolve(&self, relative: &str) -> AgentResult<PathBuf> {
        self.0.resolve(relative).await
    }
    async fn read(&self, relative: &str) -> AgentResult<Vec<u8>> {
        self.0.read(relative).await
    }
    async fn read_bounded(
        &self,
        relative: &str,
        max_bytes: usize,
    ) -> AgentResult<agent_contracts::BoundedRead> {
        self.0.read_bounded(relative, max_bytes).await
    }
    async fn write(&self, _relative: &str, _content: &[u8]) -> AgentResult<()> {
        Err(AgentError::InvalidRequest(
            "workspace:write was not granted to this capability".into(),
        ))
    }
    async fn prepare_write(
        &self,
        _relative: &str,
        _content: &[u8],
    ) -> AgentResult<Box<dyn Effect>> {
        Err(AgentError::InvalidRequest(
            "workspace:write was not granted to this capability".into(),
        ))
    }
}

impl CapabilityAwareDispatcher {
    /// 有 workspace 且这次调用带 Core effect 身份时，先落下远程幂等屏障
    /// 再把请求交给子进程/MCP。没有屏障的崩溃窗口不得声称 at-most-one。
    async fn invoke_capability_with_remote_barrier(
        &self,
        capability: &dyn Capability,
        request: ToolExecutionRequest,
        ctx: CapabilityInvocationContext,
    ) -> AgentResult<CapabilityOutcome> {
        let Some((context, workspace)) =
            request.effect_context.as_ref().zip(self.workspace.as_ref())
        else {
            return capability.invoke(request.call, ctx).await;
        };
        workspace
            .record_remote_reserved(context, Some(&context.identity.operation_id.to_string()))?;
        if ctx.cancel.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        workspace.record_remote_dispatched(context.effect_id)?;
        let outcome = capability.invoke(request.call, ctx).await;
        // A local error cannot establish whether the peer received/applied
        // the request. Leave dispatched without ACK so cold recovery keeps
        // the original effect fenced. Peer failures are ordinary Value
        // outcomes with ok=false and therefore do carry a received result.
        if let Ok(value) = &outcome {
            let ack = if matches!(value, CapabilityOutcome::EffectRequest { .. }) {
                RemoteEffectAck::Staged
            } else {
                RemoteEffectAck::Completed
            };
            workspace.record_remote_acked(context.effect_id, ack)?;
        }
        match outcome {
            Ok(value) => Ok(value),
            Err(error) => Err(AgentError::RecoveryRequired(
                crate::output::bound_error_message(format!(
                    "remote effect {} was dispatched without a confirmed peer result: {error}",
                    context.effect_id,
                )),
            )),
        }
    }

    fn map_capability_outcome(
        id: &str,
        grant: &[String],
        outcome: AgentResult<CapabilityOutcome>,
    ) -> AgentResult<ToolOutcome> {
        // The core owns every side effect: a capability can only
        // stage an effect (the actor commits it behind the
        // generation fence) or attach a runtime directive —
        // which is refused unless the registered grant declares
        // `runtime:context-control`. A plain value passes
        // through with producer-authority metadata stripped.
        match outcome? {
            CapabilityOutcome::Value(mut output) => {
                // 动态 capability 的 metadata 不是 Runtime 事实。
                sanitize_untrusted_producer_output(&mut output);
                Ok(ToolOutcome::Value(output))
            }
            CapabilityOutcome::EffectRequest { mut output, effect } => {
                sanitize_untrusted_producer_output(&mut output);
                Ok(ToolOutcome::PreparedEffect { output, effect })
            }
            CapabilityOutcome::RuntimeDirective {
                mut output,
                directive,
            } => {
                sanitize_untrusted_producer_output(&mut output);
                if grant
                    .iter()
                    .any(|permission| permission == RUNTIME_CONTEXT_CONTROL)
                {
                    Ok(ToolOutcome::RuntimeDirective { output, directive })
                } else {
                    Ok(ToolOutcome::Value(ToolOutput {
                        ok: false,
                        summary: format!(
                            "capability '{id}' attempted a runtime directive without '{}' permission",
                            RUNTIME_CONTEXT_CONTROL
                        ),
                        model_content: format!(
                            "runtime directive denied: capability '{id}' does not hold '{}' permission",
                            RUNTIME_CONTEXT_CONTROL
                        ),
                        ..output
                    }))
                }
            }
        }
    }

    /// Build the invocation context for one capability call from its
    /// *registered* grant (the admission-validated permissions), plus
    /// confined handles for everything the runtime actually wired in. A
    /// capability that declared no workspace permission gets no workspace
    /// handle at all.
    fn invocation_context(
        &self,
        grant: &[String],
        request: &ToolExecutionRequest,
    ) -> CapabilityInvocationContext {
        let declares = |permission: &str| grant.iter().any(|p| p == permission);

        let workspace = if declares(WORKSPACE_READ) || declares(WORKSPACE_WRITE) {
            self.workspace.as_ref().map(|workspace| {
                let handle: Arc<dyn WorkspaceHandle> = match &request.effect_context {
                    Some(effect_context) => {
                        Arc::new(ConfinedWorkspaceHandle::new_with_effect_context(
                            workspace,
                            &request.call.name,
                            effect_context.clone(),
                        ))
                    }
                    None => Arc::new(ConfinedWorkspaceHandle::new(workspace, &request.call.name)),
                };
                if declares(WORKSPACE_WRITE) {
                    // Writes are staged, never applied during invoke.
                    Arc::new(StagedOnlyWorkspace(handle)) as Arc<dyn WorkspaceHandle>
                } else {
                    Arc::new(ReadOnlyWorkspace(handle)) as Arc<dyn WorkspaceHandle>
                }
            })
        } else {
            None
        };
        let artifacts = if grant.iter().any(|p| p.starts_with("artifact")) {
            self.workspace.as_ref().map(|workspace| {
                let handle: Arc<dyn ArtifactHandle> =
                    Arc::new(ArtifactStoreHandle::new(workspace, request.run_id));
                handle
            })
        } else {
            None
        };
        let approved_intent =
            self.inspect_tool(&request.call.name)
                .map(|spec| match &self.host_policies {
                    Some(policies) => policies.effect_intent(&request.call, &spec),
                    None => unbound_effect_intent(&spec),
                });
        CapabilityInvocationContext {
            granted_permissions: grant.to_vec(),
            workspace,
            artifacts,
            cancel: request.cancel.clone(),
            approved_intent,
        }
    }
}

#[derive(serde::Deserialize)]
struct ManageArgs {
    op: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    cursor: Option<String>,
}

impl CapabilityAwareDispatcher {
    /// One bounded line naming the tools already on the model surface.
    /// Tool observations leave the frame when their scope closes, so the
    /// loaded set is otherwise invisible after eviction and the model
    /// re-loads tools it already has (observed live: repeated
    /// `capability.manage op=load` within one cell).
    fn loaded_surface_trailer(&self) -> String {
        let catalog = self.unified_catalog();
        let mut names: Vec<&str> = catalog
            .iter()
            .filter(|entry| entry.state.in_surface())
            .map(|entry| entry.name.as_str())
            .collect();
        names.sort_unstable();
        names.truncate(16);
        if names.is_empty() {
            String::new()
        } else {
            format!("\nsession-loaded: {}", names.join(" "))
        }
    }

    async fn run_search(
        &self,
        request: ToolExecutionRequest,
        args: ManageArgs,
    ) -> AgentResult<ToolOutput> {
        let role = ToolSemanticRole::parse_search_arg(args.role.as_deref())
            .map_err(AgentError::InvalidRequest)?;
        let find_load = args.op == "find_load";
        let catalog = self.unified_catalog();
        if find_load
            && let Some(output) = ToolCatalogSearchPage::find_load_argument_feedback(
                &request.call.id,
                &catalog,
                args.query.as_deref(),
                args.cursor.as_deref(),
                args.name.as_deref(),
                role,
            )?
        {
            return Ok(output);
        }
        let page = match ToolCatalogSearchPage::new(
            &catalog,
            args.query.as_deref(),
            role,
            args.limit,
            args.cursor.as_deref(),
        ) {
            Ok(page) => page,
            Err(error) => return Ok(error.into_output(request.call.id)),
        };
        if find_load
            && let Some(name) = page.find_load_target(args.query.as_deref().unwrap_or_default())
        {
            let mut output = self.run_load(request, name).await?;
            output.metadata["requested_op"] = json!("find_load");
            return Ok(output);
        }
        let artifact_ref = if let Some(workspace) = &self.workspace
            && let Some(listing) = page.listing_to_spill()
        {
            Some(
                workspace
                    .write_artifact(
                        request.run_id,
                        "capability-search",
                        "txt",
                        listing.as_bytes(),
                    )
                    .await?,
            )
        } else {
            None
        };
        Ok(if find_load {
            page.into_find_load_miss(request.call.id, artifact_ref)
        } else {
            page.into_output(request.call.id, artifact_ref)
        })
    }

    async fn run_inspect(
        &self,
        request: ToolExecutionRequest,
        name: String,
    ) -> AgentResult<ToolOutput> {
        let Some(spec) = self.inspect_tool(&name) else {
            let mut metadata = agent_contracts::DiscoveryMiss::NotFound.to_metadata();
            metadata["op"] = json!("inspect");
            return Ok(agent_contracts::tool_failure_output(
                request.call.id,
                CAPABILITY_MANAGE,
                agent_contracts::ToolFailureClass::NoSearchMatch,
                format!("unknown tool: {name}"),
                format!("unknown tool: {name}"),
                metadata,
            ));
        };
        let state = self
            .capabilities
            .tool_state(&name)
            .or_else(|| {
                self.base
                    .catalog()
                    .into_iter()
                    .find(|entry| entry.name == name)
                    .map(|entry| entry.state)
            })
            .map(|s| s.as_str().to_string())
            .unwrap_or_else(|| "unknown".to_string());
        let owner = self
            .capabilities
            .owner_of(&name)
            .or_else(|| {
                self.base
                    .catalog()
                    .into_iter()
                    .find(|entry| entry.name == name)
                    .map(|entry| entry.owner)
            })
            .unwrap_or_else(|| "builtin".to_string());
        let activation = self
            .capabilities
            .owner_of(&name)
            .and_then(|owner_id| self.capabilities.activation(&owner_id))
            .map(|activation| activation.as_str().to_string())
            .unwrap_or_else(|| "n/a".to_string());
        Ok(ToolOutput {
            call_id: request.call.id,
            tool_name: CAPABILITY_MANAGE.into(),
            ok: true,
            summary: format!("tool {name}: {state}"),
            model_content: format!(
                "name: {}\nowner: {}\nactivation: {}\nstate: {}\ndescription: {}\nschema: {}",
                spec.name, owner, activation, state, spec.description, spec.input_schema
            ),
            artifact_ref: None,
            metadata: json!({
                "op": "inspect",
                "name": spec.name,
                "owner": owner,
                "activation": activation,
                "state": state,
                "risk": format!("{:?}", spec.risk),
            }),
        })
    }

    async fn run_load(
        &self,
        request: ToolExecutionRequest,
        name: String,
    ) -> AgentResult<ToolOutput> {
        // A repeat load for a tool already on the surface is a cheap
        // no-op: the model cannot see the loaded set after its earlier
        // observations were evicted, so treat the redundancy as expected.
        let already = self
            .unified_catalog()
            .iter()
            .find(|entry| entry.name == name)
            .is_some_and(|entry| entry.state.in_surface());
        if !already {
            self.load_tool_for_lease(&name)?;
        }
        let trailer = self.loaded_surface_trailer();
        let (summary, model_content) = if already {
            (
                format!("already loaded: {name}"),
                format!(
                    "already loaded: {name} — catalog ready; check the next bounded TOOL SURFACE report for callability{trailer}"
                ),
            )
        } else {
            (
                format!("tool loaded: {name}"),
                format!(
                    "tool loaded: {name} — catalog ready; check the next bounded TOOL SURFACE report for callability{trailer}"
                ),
            )
        };
        Ok(ToolOutput {
            call_id: request.call.id,
            tool_name: CAPABILITY_MANAGE.into(),
            ok: true,
            summary,
            model_content,
            artifact_ref: None,
            metadata: json!({"op": "load", "tool": name, "already_loaded": already}),
        })
    }

    /// E1: on-demand skill body read. The body is served from the
    /// installed plugin catalog only — bounded, provenance-stamped, and
    /// only for an active package with an active skill. It enters the
    /// model surface as ordinary tool output at the moment it is asked
    /// for: never injected wholesale into a request, never System
    /// authority, and the skill's own scripts still run (or refuse)
    /// through the existing tools and their approval gates.
    fn run_read_skill(
        &self,
        request: ToolExecutionRequest,
        name: String,
    ) -> AgentResult<ToolOutput> {
        let refused =
            |class, summary: String, hint: &str, miss: Option<agent_contracts::DiscoveryMiss>| {
                let mut metadata = miss.map_or_else(|| json!({}), |miss| miss.to_metadata());
                metadata["op"] = json!("read_skill");
                metadata["recovery_hint"] = json!(hint);
                agent_contracts::tool_failure_output(
                    request.call.id.clone(),
                    CAPABILITY_MANAGE,
                    class,
                    summary.clone(),
                    summary,
                    metadata,
                )
            };
        let Some(plugins) = self.plugins.as_ref() else {
            return Ok(refused(
                agent_contracts::ToolFailureClass::SurfaceUnavailable,
                "no plugin catalog is configured in this composition; skill bodies are unavailable"
                    .into(),
                "This composition has no skill provider. Use available tool schemas; changing read_skill arguments cannot configure a provider.",
                Some(agent_contracts::DiscoveryMiss::ProviderUnavailable {
                    reason: "no plugin catalog configured".into(),
                }),
            ));
        };
        // Resolve the skill id across packages: a unique match reads; an
        // ambiguous or unknown id is reported with the candidates.
        let mut matches: Vec<(String, crate::SkillView)> = Vec::new();
        for package in plugins.list() {
            if let Some(skills) = plugins.skills(&package.id)
                && let Some(skill) = skills.iter().find(|skill| skill.id == name)
            {
                matches.push((package.id.clone(), skill.clone()));
            }
        }
        match matches.as_slice() {
            [] => Ok(refused(
                agent_contracts::ToolFailureClass::NoSearchMatch,
                format!("unknown skill: {name}"),
                "Choose a declared skill id from the installed plugin catalog. A tool name is not a skill id.",
                Some(agent_contracts::DiscoveryMiss::NotFound),
            )),
            [(_, _)] => match plugins.skill_read(&matches[0].0, &name) {
                Ok(body) => {
                    let body_bytes = body.body.len();
                    Ok(ToolOutput {
                        call_id: request.call.id.clone(),
                        tool_name: CAPABILITY_MANAGE.into(),
                        ok: true,
                        summary: format!(
                            "skill {} v{} from package {} ({:?})",
                            body.skill, body.version, body.package, body.provenance
                        ),
                        model_content: body.body,
                        artifact_ref: None,
                        metadata: json!({
                            "op": "read_skill",
                            "package": body.package,
                            "skill": body.skill,
                            "version": body.version,
                            "provenance": body.provenance,
                            "reference": body.reference,
                            "body_bytes": body_bytes,
                        }),
                    })
                }
                Err(error) => {
                    let class = if matches!(error, AgentError::InvalidRequest(_)) {
                        agent_contracts::ToolFailureClass::SurfaceUnavailable
                    } else {
                        agent_contracts::ToolFailureClass::Io
                    };
                    Ok(refused(
                        class,
                        error.to_string(),
                        "The skill body was not delivered. Inspect the reported package state or body failure; changing argument shape does not enable a skill or grant permissions.",
                        None,
                    ))
                }
            },
            _ => Ok(refused(
                agent_contracts::ToolFailureClass::InvalidRequest,
                format!(
                    "ambiguous skill id '{name}': declared by {} packages",
                    matches.len()
                ),
                "Choose a unique skill id; this ambiguous id cannot select a package.",
                None,
            )),
        }
    }

    async fn run_unload(
        &self,
        request: ToolExecutionRequest,
        name: String,
    ) -> AgentResult<ToolOutput> {
        self.unload_tool(&name)?;
        Ok(ToolOutput {
            call_id: request.call.id,
            tool_name: CAPABILITY_MANAGE.into(),
            ok: true,
            summary: format!("tool unloaded: {name}"),
            model_content: format!("tool unloaded: {name}"),
            artifact_ref: None,
            metadata: json!({"op": "unload", "tool": name}),
        })
    }

    /// Mint facts only for our pure control paths, never for a delegated
    /// load/unload implementation whose workspace effects are unspecified.
    async fn run_manage(&self, request: ToolExecutionRequest) -> AgentResult<ToolOutput> {
        let args: ManageArgs = serde_json::from_value(request.call.arguments.clone())
            .map_err(|e| AgentError::InvalidRequest(format!("capability.manage args: {e}")))?;
        if matches!(args.op.as_str(), "inspect" | "load" | "unload")
            && let Some(name) = args.name.as_deref()
            && self.inspect_tool(name).is_none()
        {
            let catalog = self.unified_catalog();
            if !catalog.iter().any(|entry| entry.name == name) {
                let output = agent_contracts::unknown_tool_name_output(
                    request.call.id,
                    &args.op,
                    name,
                    &catalog,
                );
                let facts=agent_contracts::ToolExecutionFacts::empty().with_mutation_bound(false)
                    .with_verification(false).with_failure(agent_contracts::RuntimeDiagnosis{
                        class:agent_contracts::ToolFailureClass::NoSearchMatch,
                        hint:"Choose an exact catalog name or search the current catalog; the refused operation performed no load or invocation.".into(),
                    });
                return Ok(output.with_native_execution_facts(facts));
            }
        }
        let pure = matches!(args.op.as_str(), "search" | "inspect" | "read_skill");
        let call_id = request.call.id.clone();
        let result = self.run_manage_op(request, args).await;
        if !pure {
            return result;
        }
        let mut output = result.unwrap_or_else(|error| {
            let class = if matches!(error, AgentError::InvalidRequest(_)) {
                agent_contracts::ToolFailureClass::InvalidRequest
            } else {
                agent_contracts::ToolFailureClass::Io
            };
            agent_contracts::tool_failure_output(
                call_id,
                CAPABILITY_MANAGE,
                class,
                error.to_string(),
                error.to_string(),
                json!({}),
            )
        });
        let mut facts = agent_contracts::ToolExecutionFacts::empty()
            .with_mutation_bound(false)
            .with_verification(false);
        if !output.ok
            && let Some(diagnosis) = agent_contracts::take_runtime_diagnosis(&mut output.clone())
        {
            facts = facts.with_failure(diagnosis);
        }
        output.set_native_execution_facts(facts);
        Ok(output)
    }

    async fn run_manage_op(
        &self,
        request: ToolExecutionRequest,
        args: ManageArgs,
    ) -> AgentResult<ToolOutput> {
        match args.op.as_str() {
            "search" | "find_load" => self.run_search(request, args).await,
            "inspect" => {
                let name = args.name.ok_or_else(|| {
                    AgentError::InvalidRequest("capability.manage inspect: missing 'name'".into())
                })?;
                self.run_inspect(request, name).await
            }
            "load" => {
                let name = args.name.ok_or_else(|| {
                    AgentError::InvalidRequest("capability.manage load: missing 'name'".into())
                })?;
                self.run_load(request, name).await
            }
            "unload" => {
                let name = args.name.ok_or_else(|| {
                    AgentError::InvalidRequest("capability.manage unload: missing 'name'".into())
                })?;
                self.run_unload(request, name).await
            }
            "read_skill" => {
                let name = args.name.ok_or_else(|| {
                    AgentError::InvalidRequest(
                        "capability.manage read_skill: missing 'name' (the skill id)".into(),
                    )
                })?;
                self.run_read_skill(request, name)
            }
            other => Err(AgentError::InvalidRequest(format!(
                "capability.manage: unknown op '{other}'"
            ))),
        }
    }
}

#[cfg(test)]
mod tests;
