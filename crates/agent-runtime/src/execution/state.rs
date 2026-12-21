//! Resource facts, verification facts, and failures. Checkpointable.

use std::path::Path;

use agent_contracts::{
    ArtifactLocator, ContentDigest, EvidenceValidity, ExecutionEvidence, FileBodyWindow,
    FrontierDelta, MAX_FOREGROUND_RESOURCES, MAX_TASK_ANCHOR_ITEM_CHARS, NegativeFactEventKind,
    ResourceFreshness, ResourceKey, TaskProgressView, TaskVerificationView,
    ToolExecutionAttribution, ToolExecutionPurpose, ToolFailureClass, ToolFailureDomain,
    ToolOutput, VerificationPassEventKind, VerificationProbe, path_exactly_in_directive,
};
#[cfg(test)]
use agent_contracts::{ToolResultDisposition, TurnFrame, TurnFrameStep};

pub(crate) const MAX_RESUME_FILES: usize = 32;
pub(super) const MAX_RESUME_FAILURES: usize = 32;
/// W05: a legal task may require one proof per coverage domain (the
/// contract allows 16), and acceptance receipts resolve against the exact
/// PASS facts still retained here. The cap therefore matches the contract
/// maximum, and the eviction below keeps the latest proof per verifier
/// identity instead of draining the oldest rows blindly.
pub(super) const MAX_VERIFICATION_FACTS: usize =
    agent_contracts::MAX_VERIFICATION_COVERAGE_DECLARATIONS;
const MAX_FAILED_RECIPE_EXCERPT_CHARS: usize = 640;
pub(crate) const MAX_REVALIDATE_PER_ROUND: usize = 8;
pub(super) const MAX_COVERAGE_PATHS: usize = 8;
/// Consecutive identical no-progress rounds before the runtime tells the
/// model its repeated behavior is not moving the world.
pub(super) const STALL_THRESHOLD: u32 = 3;
/// 连续同类失败命中的不同目标数达到该值即上报聚类提示：换拼写的
/// 连击在任一单独签名上永远到不了 [`STALL_THRESHOLD`]。
pub(super) const STALL_CLUSTER_DISTINCT_TARGETS: u32 = 2;
/// 连续无前沿推进的动作数达到该值即给收敛 advisory（软提示，不阻断）。
pub(super) const FRONTIER_ADVISORY_THRESHOLD: u32 = 5;

/// 交付停滞 advisory 阈值。数值与前沿阈值相同，但统计口径不同：
/// 只累计"没有产物变更、验证通过或义务解除"的动作。只读知识更新——
/// 包括反复读到被外部控制器改写的外部反馈文件——不解除它。
pub(super) const DELIVERY_ADVISORY_THRESHOLD: u32 = FRONTIER_ADVISORY_THRESHOLD;
/// 前沿证据行数上限（最新在前）。
const MAX_EVIDENCE_ROWS: usize = 16;
/// A single semantic evidence row may retain several disjoint fs.read
/// windows, but the table remains bounded even for adversarial read loops.
const MAX_EVIDENCE_COVERAGE_WINDOWS: usize = agent_contracts::MAX_VISIBLE_BODY_WINDOWS;
/// The typed plan may carry eight bounded criterion descriptions. Character
/// caps are not byte caps, so reserve the legal four-byte UTF-8 envelope plus
/// JSON/provenance overhead while keeping checkpoint growth strictly bounded.
const MAX_COMPLETION_REPAIR_PLAN_BYTES: usize = 16 * 1024;
/// recent_deltas 环形缓冲长度上限。
const MAX_RECENT_DELTAS: usize = 8;
/// 单条证据 outcome / 参数摘要的字符上限。
const EVIDENCE_TEXT_CHARS: usize = 80;
/// Exact obligation hot-set and per-obligation target caps. Overflow becomes
/// a fail-closed omitted sentinel; unresolved rows are never silently evicted.
pub(super) const MAX_OBLIGATIONS: usize = MAX_RESUME_FAILURES;
const MAX_OBLIGATION_TARGETS: usize = 8;
/// Speculative negative path observations and trusted verifier sources are
/// operational identities, never transcript history. Both tables are small
/// and checkpoint-validated.
pub(super) const MAX_NEGATIVE_FACTS: usize = 8;
pub(super) const MAX_VERIFICATION_SOURCES: usize = 4;

/// 一轮工具观察的确定性前沿分类结果，随 `ExecutionFrontier` 事件上报。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontierObservation {
    pub delta: FrontierDelta,
    pub actions_since_frontier_advance: u32,
    /// 无产物变更/验收推进的动作连击（知识更新不解除）。
    pub actions_since_delivery_advance: u32,
    pub evidence_revision: u64,
    pub invalidated: u64,
    /// 本次观察产生的义务账目事件（有界）。
    pub obligation_events: Vec<agent_contracts::ExecutionObligationEvent>,
    /// Bounded lifecycle transitions for speculative negative facts.
    pub negative_fact_events: Vec<NegativeFactTransition>,
    /// Body-free lifecycle transitions for exact verification PASS receipts.
    pub verification_pass_events: Vec<VerificationPassTransition>,
}

/// [`ExecutionState::record_observation_evidence`] 的分类结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ObservationEvidence {
    /// 新证据或证据内容变化。
    Advanced,
    /// A dormant row became current again with the same arguments and
    /// semantic outcome. Currentness improved; knowledge did not.
    Reconfirmed,
    /// 同 key 同 validity 同结果的重复观察。
    Repeated,
    /// BR3: the successful read carries a body window the bounded coverage
    /// ledger cannot represent (cap full, no legal coalescing). Local
    /// summary capacity is "cannot fully compare", not "proven repeated":
    /// the observation stays honest no-progress debt and never counts as
    /// repeated behavior.
    UntrackedNovelty,
    /// 该输出不产生前沿证据（无可键化路径且非命令成功）。
    None,
}

/// Semantic effect of stamping one resource identity. Returning from
/// NeedsRevalidation to the same digest repairs currentness but is not a new
/// world fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ResourceObservation {
    None,
    Reconfirmed,
    Advanced,
}

/// 一轮观察的推进类别。知识更新不等于交付推进：读到一份被外部控制器
/// 反复改写的外部反馈文件是知识更新，不是产物变更，也不是验收推进
/// （审查 5.2：反馈心跳不得清空任务级停滞）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FrontierProgress {
    /// 本轮没有可证明的前沿推进。
    None,
    /// 只有知识更新：新的只读事实、只读证据或语义证据重新确认。
    Knowledge,
    /// 交付推进：已知足迹的产物变更、通过的验证结果，或一条义务解除。
    Delivery,
}

impl ResourceObservation {
    pub(super) fn merge(&mut self, other: Self) {
        if matches!(other, Self::Advanced)
            || matches!(other, Self::Reconfirmed) && matches!(self, Self::None)
        {
            *self = other;
        }
    }
}

/// Consecutive no-progress counter for one operation signature
/// (tool + target + failure class). Reset by any progress or by a
/// signature change.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct StallState {
    #[serde(default)]
    pub consecutive_no_progress: u32,
    #[serde(default)]
    pub tool: String,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub failure: Option<ToolFailureClass>,
}

/// 同类失败跨不同目标的连击：逐签名的计数器看不见"每次换一个拼写"
/// 的虚构路径连击。
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct FailureCluster {
    #[serde(default)]
    pub tool: String,
    #[serde(default)]
    pub failure: Option<ToolFailureClass>,
    /// 本轮聚类里真实尝试过的目标（有界去重，按首次顺序）。
    /// 数量取 len；A→B→A 只算两个，不再按变化次数虚增。
    #[serde(default)]
    pub tried_targets: Vec<String>,
}

/// Fail-closed summary for unresolved identities that did not fit in the
/// checkpoint hot set. We deliberately do not retain a lossy hash set and
/// pretend it can prove later membership: exact successes resolve exact
/// retained rows, while this sentinel remains a blocker for the lifetime of
/// the task. Ordinary user directives and TaskContinuations are not waivers;
/// only an explicit operator completion override or a new task boundary can
/// leave opaque old debt behind.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct UnresolvedFailureOverflow {
    /// Directive epoch in which omission first occurred.
    #[serde(default)]
    pub directive_revision: u64,
    /// Number of unresolved typed obligation identities omitted from the hot
    /// set. Saturating and allocation-free.
    #[serde(default)]
    pub omitted_obligations: u32,
    /// Number of unresolved failed-command identities omitted from the hot
    /// set. Includes non-deterministic failures that do not open obligations.
    #[serde(default)]
    pub omitted_failed_commands: u32,
}

impl UnresolvedFailureOverflow {
    fn is_empty(&self) -> bool {
        self.omitted_obligations == 0 && self.omitted_failed_commands == 0
    }
}

/// Bounded durable result of a deferred terminal-completion transaction.
/// It retains no proposal body or transcript, only the latest failure and
/// the attempt count needed by the next decision.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct CompletionCommitFailure {
    pub reason: String,
    #[serde(default)]
    pub attempts: u32,
}

pub(crate) const MAX_HISTORICAL_REVIEWS: usize = 4;
pub(crate) const MAX_HISTORICAL_REVIEW_CHARS: usize = 1536;
pub(crate) const MAX_HISTORICAL_FILE_REVIEW_CHARS: usize = 4096;

/// Earlier reviewer advice. File windows record the dependency shown to the
/// parent, without supplying native file bodies or verification authority.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HistoricalEvidenceReview {
    pub(crate) turn_id: agent_contracts::TurnId,
    pub(crate) directive_revision: u64,
    pub(crate) recipe_id: String,
    pub(crate) call_id: String,
    pub(crate) receipt: String,
    pub(crate) scope: agent_contracts::VerificationSourceScope,
    pub(crate) source_digest: ContentDigest,
    pub(crate) observation_window_ms: Option<(u64, u64)>,
    pub(crate) excerpt: String,
    pub(crate) partial: bool,
    /// Set for a file review received by the parent, including limits-only
    /// handoffs. A missing field denotes a legacy process receipt review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) source_windows: Option<Vec<FileBodyWindow>>,
}

impl HistoricalEvidenceReview {
    fn has_valid_source(&self) -> bool {
        let Some(windows) = &self.source_windows else {
            return ArtifactLocator::parse_sealed(&self.receipt)
                .is_ok_and(|locator| locator.owner() == "process");
        };
        let valid_kind = match self.recipe_id.as_str() {
            agent_contracts::COUNTEREXAMPLE_TOOL
            | super::INDEPENDENT_HANDOFF
            | super::DOCUMENT_PAIR => {
                self.receipt.is_empty()
                    && windows.len() <= agent_contracts::MAX_COUNTEREXAMPLE_PATHS
            }
            super::BLIND_DECISION | super::SHARED_DECISION => {
                self.receipt.is_empty()
                    && (3..=super::MAX_DECISION_RECORDS).contains(&windows.len())
            }
            "fs.read" => {
                windows.len() <= 1
                    && ArtifactLocator::parse_sealed(&self.receipt).is_ok_and(|locator| {
                        locator.owner() == super::body_cache::CARRIED_READ_OWNER
                    })
            }
            _ => false,
        };
        valid_kind
            && self.observation_window_ms.is_none()
            && windows.iter().all(|window| {
                !window.complete
                    && agent_contracts::resource_path_has_exact_identity(&window.path)
                    && agent_contracts::canonical_workspace_relative_path(&window.path).as_deref()
                        == Some(window.path.as_str())
                    && window
                        .revision
                        .as_deref()
                        .and_then(|revision| revision.parse::<ContentDigest>().ok())
                        .is_some_and(|digest| {
                            self.recipe_id != "fs.read" || digest == self.source_digest
                        })
                    && (window.covers_file && self.recipe_id == "fs.read"
                        || matches!((window.start_line, window.end_line),
                            (Some(start), Some(end)) if start > 0 && end >= start))
            })
    }
}

/// Native search version stamp indexed by the observed model-facing body.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RetainedSearch {
    pub(crate) body_digest: ContentDigest,
    pub(crate) observation: agent_contracts::SearchObservation,
}

pub(crate) const MAX_RETAINED_SEARCHES: usize = 4;
pub(crate) const MAX_INTERPRETATION_WINDOWS: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[doc(hidden)]
pub struct InterpretationBasis {
    pub(crate) proposal_digest: ContentDigest,
    pub(crate) windows: Vec<FileBodyWindow>,
}

/// Compact attribution for historical reads, never task completion or
/// freshness. Hashes point into carried_reads and cannot retain an artifact.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AnsweredReads {
    pub(crate) source: agent_contracts::DirectiveSource,
    pub(crate) versions: Vec<ContentDigest>,
    pub(crate) incomplete_read: bool,
}

/// Bounded operational cache bound to `task_id + anchor_revision +
/// workspace_revision`. Serialized as `resume` on `TaskRecord`.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ExecutionState {
    /// Last target-bound input included in this task's restore plane.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steering_sequence: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steering_turn: Option<agent_contracts::TurnId>,
    #[serde(
        default,
        skip_serializing_if = "super::task_notes::TaskNotes::is_empty"
    )]
    pub task_notes: super::task_notes::TaskNotes,
    /// Native source identity for the current model interpretation. The
    /// optional snapshot stores versions and ranges without retaining text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[doc(hidden)]
    pub interpretation_basis: Option<InterpretationBasis>,
    /// Native write receipts, independent of the most recent observation
    /// in checked_files. A subsequent read cannot establish authorship.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[doc(hidden)]
    pub task_written_versions: Vec<ResourceKey>,
    /// Version links for explicit references in a confirmed document. These
    /// are provenance hints only, never a read or permission to use a path.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[doc(hidden)]
    pub document_origins: Vec<super::DocumentOrigin>,
    /// Sealed, bounded read windows from this task. A new turn only
    /// materializes a body after checking the current file revision.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub carried_reads: Vec<super::body_cache::CarriedReadBody>,
    /// A bounded advisory child report bound to the current directive and
    /// exact source revisions. It is reauthorized before reuse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub research_handoff: Option<Box<crate::research::RetainedResearchHandoff>>,

    /// Preferences committed with a reply. A label cannot keep a body alive.
    #[doc(hidden)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub investigations: Vec<super::Investigation>,
    #[doc(hidden)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_reads: Option<Box<AnsweredReads>>,
    /// Optional host observations, never proof of a model read or an effect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[doc(hidden)]
    pub workspace_baseline: Option<Box<crate::WorkspaceBaseline>>,
    /// Bounded scope stamps for tool observations that Context can recall.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[doc(hidden)]
    pub retained_searches: Vec<RetainedSearch>,
    /// Observation only: live autonomous admission requires the owning
    /// Actor's monotonic budget record and explicit host opt-in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autonomous_budget: Option<Box<crate::autonomy::AutonomousRunBudget>>,
    pub anchor_revision: u64,
    /// Monotonic user-directive clock. Exact PASS reuse is deliberately
    /// limited to one directive so an explicit later request to rerun a
    /// verifier is never silently served by an older result.
    #[serde(default)]
    pub directive_revision: u64,
    /// Whether the current directive already has an exact task-rooted
    /// resource identity. Once true, unrelated catalog/workspace discoveries
    /// remain available as evidence but no longer reset the task-convergence
    /// frontier merely because their evidence key is novel.
    #[serde(default)]
    pub directive_has_rooted_evidence: bool,
    /// Model regeneration history; never adds budget or replays tool effects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_output_recovery: Option<Box<super::ModelOutputRecovery>>,
    /// Monotonic world clock. Bumped on any may-mutate observation.
    /// Verification facts bind to this value and do not auto-promote.
    #[serde(default)]
    pub workspace_revision: u64,
    pub checked_files: Vec<ResourceFact>,
    /// Scheduling hint for pending hashes. It carries no freshness evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_revalidation_cursor: Option<String>,
    pub verifications: Vec<VerificationFact>,
    /// Task-local reviewer advice and source identities for later replies.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[doc(hidden)]
    pub historical_evidence_reviews: Vec<HistoricalEvidenceReview>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[doc(hidden)]
    pub historical_reviews_truncated: Option<bool>,
    /// Bounded diagnostic history for ordinary verification and cold review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comparisons: Option<Box<agent_contracts::ComparisonHistory>>,
    /// Bounded unresolved blocker projection. Historical attempts remain in
    /// durable tool-result and obligation-transition events; they are not
    /// copied into this checkpoint hot state. Exact operation proof or the
    /// typed obligation matcher retires resolved conditions. Capacity may
    /// move an unresolved row out of this hot projection; its durable events
    /// and conservative overflow debt remain, so this is never resolution.
    pub failed_commands: Vec<FailedCommandFact>,
    /// Execution-instance receipts, not task completion. Re-observing a
    /// terminal child must not replay its failure after a successful retry.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terminal_session_observations: Vec<String>,
    /// Native session receipts and immutable launch bases, not live-process
    /// authority. Missing/evicted/restored instances never establish freshness.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runtime_instances: Vec<super::NativeRuntimeInstance>,
    #[serde(default)]
    pub runtime_instance_overflow: bool,
    #[serde(default = "super::instances::legacy_history")]
    pub runtime_history: super::NativeRuntimeHistory,
    /// Bounded accepted host observations; not a second verification authority.
    #[serde(default)]
    pub validation_observations: Vec<agent_contracts::ValidationObservationView>,
    /// Bounded index into failed_commands. It preserves an original witness
    /// for selection, without adding a second failure/completion ledger.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repair_focus: Option<super::RepairFocus>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub validation_check_observations: Vec<super::validation::CheckObservation>,
    #[serde(default)]
    pub validation_association_overflow: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub argument_repairs: Vec<agent_contracts::ArgumentRepairView>,
    #[serde(default)]
    pub decision_state: agent_contracts::ExecutionDecisionView,
    /// Optional checkpoint stamp for assessing the model's proposed next action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_action_basis: Option<NextActionBasis>,
    #[serde(default)]
    pub completion_commit_failure: Option<CompletionCommitFailure>,
    #[serde(default)]
    pub verification: VerificationObligation,
    #[serde(default)]
    pub stall: StallState,
    #[serde(default)]
    pub failure_cluster: FailureCluster,
    /// Legacy advisory ledger retained for checkpoint compatibility. Current
    /// model projections keep stall/frontier warnings visible until a real
    /// frontier advance; these flags are no longer used to hide a current
    /// warning from a later request.
    #[serde(default)]
    pub stall_advice_emitted: bool,
    #[serde(default)]
    pub frontier_advice_emitted: bool,
    /// 证据前沿：成功只读观察与成功命令运行的有界记录（最新在前）。
    /// 只存身份/结果/版本，不存正文。
    #[serde(default)]
    pub evidence: Vec<ExecutionEvidence>,
    /// 收敛账目：无推进动作连击、证据版本与最近 delta 环形缓冲。
    #[serde(default)]
    pub convergence: ConvergenceState,
    /// 最近一次观察的模型轮号，Turn 有效性的判定基准。
    #[serde(default)]
    pub last_turn: u64,
    /// 义务账本：只能由 typed 失效事实产生；无关推进不清除，
    /// 仅前置变化或同类成功解除。
    #[serde(default)]
    pub obligations: Vec<ExecutionObligation>,
    /// Conservative overflow sentinel for the two unresolved-failure hot
    /// sets. This is task/checkpoint state, not transcript history.
    #[serde(default)]
    pub failure_overflow: UnresolvedFailureOverflow,
    /// Trusted path misses that were speculative rather than rooted in task
    /// authority. They are bound to `workspace_revision`, retain no body,
    /// and may be reused only after a live Workspace absence check.
    #[serde(default)]
    pub negative_facts: Vec<NegativeExecutionFact>,
    /// Exact host-attributed verifier identities for this task anchor. They
    /// become schema roots only while verification is due.
    #[serde(default)]
    pub verification_sources: Vec<VerificationSourceLease>,
    /// LONG-TASK advisory (default off upstream): the last actually offered
    /// completion-opportunity key. Body-free and bounded, so unchanged reads
    /// and progress-only anchor edits cannot re-arm the same hint.
    #[serde(default)]
    pub last_offered_opportunity: Option<String>,
    /// Durable completion-gate repair state for a refused `task.complete`.
    /// Survives checkpoints and deferred safe-point refusals. Volatile anchor
    /// and workspace revisions remain recorded for audit/freshness, but they
    /// do not reset semantic no-progress accounting; a new user directive or
    /// verification-authority revision starts a fresh episode.
    #[serde(default)]
    pub completion_repair: Option<CompletionRepairRecord>,
    /// One bounded pure argument-route advisory; never completion debt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress_role_diagnostic: Option<ProgressRoleDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProgressRoleDiagnostic {
    pub key: String,
    pub attempts: u32,
}

/// The last refused `task.complete` repair stage, persisted with the basis
/// it was derived against. `plan` is the bounded `completion-repair.v2`
/// stage; `text` is the bounded rendered instruction for the model view.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct CompletionRepairRecord {
    pub basis_anchor_revision: Option<u64>,
    pub basis_verification_revision: Option<u64>,
    pub basis_directive_revision: Option<u64>,
    pub basis_workspace_revision: Option<u64>,
    pub plan: serde_json::Value,
    pub text: String,
    pub refused_at_ms: u64,
    /// Total refusals in the current semantic repair episode. Anchor/world
    /// revisions do not reset it; a new directive or verification-authority
    /// revision does.
    pub refusal_count: u32,
    /// Canonical digest of the current typed blocker shape, deliberately
    /// excluding volatile basis revisions and free-form prompt text.
    #[serde(default)]
    pub blocker_fingerprint: String,
    /// Consecutive refusals with the same semantic blocker fingerprint.
    #[serde(default)]
    pub same_blocker_refusals: u32,
    /// Completion proposals or subsequent repair actions since the episode
    /// last reached a strictly better completion potential. Lateral blocker
    /// replacement, repeated calls and revision churn do not reset it.
    #[serde(default, alias = "no_progress_refusals")]
    pub no_progress_steps: u32,
    /// Best (lowest) typed blocker potential reached in this episode.
    #[serde(default)]
    pub best_potential: Option<CompletionRepairPotential>,
    /// Sticky terminal state for this completion episode. Its live typed
    /// scope determines whether only closure calls or the whole turn ends;
    /// it never authorizes or records durable task completion.
    #[serde(default)]
    pub terminal: bool,
}

/// Lexicographic completion distance. Earlier fields are prerequisites of
/// later ones: operator/safety, task progress, execution debt, then proof.
/// A lower value is a provable improvement; arbitrary revision or prose
/// changes are absent by construction.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Default,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub struct CompletionRepairPotential {
    pub operator: u32,
    pub progress: u32,
    pub execution: u32,
    pub proof: u32,
}

impl CompletionRepairRecord {
    /// Whether this record was derived against the exact safety/freshness
    /// basis the readiness decision currently holds. This is useful for
    /// diagnostics; liveness uses [`Self::matches_episode`] instead.
    #[cfg(test)]
    pub(crate) fn matches_basis(&self, readiness: &crate::task::CompletionReadiness) -> bool {
        let task_basis = readiness
            .task_state_basis
            .map(|basis| basis.anchor_revision);
        let verification_basis = readiness.verification_basis;
        self.basis_anchor_revision == task_basis
            && self.basis_verification_revision
                == verification_basis.map(|basis| basis.verification_revision)
            && self.basis_directive_revision
                == verification_basis.map(|basis| basis.directive_revision)
            && self.basis_workspace_revision
                == verification_basis.map(|basis| basis.workspace_revision)
    }

    /// Semantic episode identity. Progress-only anchor changes and workspace
    /// mutations remain inside the episode; new user intent or changed
    /// completion authority starts a fresh one.
    pub(crate) fn matches_episode(&self, readiness: &crate::task::CompletionReadiness) -> bool {
        let verification_basis = readiness.verification_basis;
        self.basis_verification_revision
            == verification_basis.map(|basis| basis.verification_revision)
            && self.basis_directive_revision
                == verification_basis.map(|basis| basis.directive_revision)
    }

    /// A terminal record applies only while the same semantic episode has not
    /// reached a strictly better typed frontier. This lets a sibling action or
    /// externally repaired condition reopen the decision without discarding
    /// the durable history.
    pub(crate) fn terminal_applies(&self, readiness: &crate::task::CompletionReadiness) -> bool {
        self.terminal
            && self.matches_episode(readiness)
            && self
                .best_potential
                .is_none_or(|best| readiness.repair_potential() >= best)
    }

    pub(crate) fn finalizes_turn(&self, readiness: &crate::task::CompletionReadiness) -> bool {
        self.terminal_applies(readiness)
            && readiness.repair_scope() == crate::task::CompletionRepairScope::Turn
    }
}

/// 一条已证明存在的执行 blocker（lineage 模型）。
/// `scope_key` 是稳定 lineage 身份（ExecutableResolution = 解析上下文
/// digest：规范化 argv0 + 有序候选族 + 平台规则；EditTarget/ResourcePath =
/// 路径；ProjectMarker = 目标身份），跨 epoch 不变。`precondition` 是
/// 当前 epoch 的前置指纹（ExecutableResolution = resolution_fingerprint，
/// 覆盖完整有界目录状态；EditTarget = path@被拒revision；其余 = 目标
/// 路径）。世界推进只推进 epoch、不解除义务——PreconditionChanged ≠
/// ObligationResolved；只有 blocker 特定的证明（同一规范化候选族的
/// 成功启动，或目标以新身份落地）才解除。`attempts` 计当前 epoch 内失败，
/// `total_attempts` 计整个 lineage 累计。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ExecutionObligation {
    pub domain: ToolFailureDomain,
    #[serde(default)]
    pub scope_key: String,
    pub precondition: String,
    pub attempts: u32,
    #[serde(default)]
    pub epoch: u32,
    #[serde(default)]
    pub total_attempts: u32,
    pub tried_targets: Vec<String>,
    #[serde(default)]
    pub opened_at_evidence_revision: u64,
    /// The exact tool whose failed execution opened this obligation, stamped
    /// by the trusted recording path from pre-dispatch truth. Empty on rows
    /// that predate the field; drives obligation-scoped lease provenance.
    #[serde(default)]
    pub source_tool_name: String,
}

impl ExecutionObligation {
    /// 旧 checkpoint 行没有 total_attempts（反序列化为 0）；显示取两者
    /// 较大值即可兼容，无需迁移。
    pub fn effective_total(&self) -> u32 {
        self.total_attempts.max(self.attempts)
    }
}

/// 收敛状态。`evidence_revision` 在前沿内容变化（新证据/失效）时单调
/// 递增；`actions_since_frontier_advance` 只被可证明推进的 delta 清零。
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ConvergenceState {
    #[serde(default)]
    pub evidence_revision: u64,
    #[serde(default)]
    pub actions_since_frontier_advance: u32,
    /// 交付推进债：只有产物变更（已知足迹的 mutation）、通过的验证或
    /// 义务解除能清零。只读知识更新——包括反复读到被外部控制器改写的
    /// 外部反馈文件——只清零知识前沿，不能清零这里。它让"又读到一份新的
    /// 监控快照"不能无限推后任务级停滞（审查 5.2/§7）。
    #[serde(default)]
    pub actions_since_delivery_advance: u32,
    /// 最近 delta，最旧在前，有界环形。
    #[serde(default)]
    pub recent_deltas: Vec<FrontierDelta>,
    /// BR3: bounded count of reads whose body window could not be retained
    /// by the coverage ledger (cap full, no legal coalescing). They are
    /// honest no-progress debt but never "repeated behavior": the runtime
    /// cannot compare what it did not retain. Any provable frontier
    /// advance ends the episode.
    #[serde(default)]
    pub untracked_observations: u32,
}

/// How one [`ResourceFact`] was last observed. Observability only: it
/// never gates freshness or authority — it explains why the fact is
/// believed (effect, observation, and attention are separate truths).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceProvenance {
    /// Observed by a successful read-only tool (or runtime revalidation).
    #[default]
    Read,
    /// Observed by a successful mutation's own result stamp.
    MutationResult,
    /// Observed by a refused mutation: the tool read the target to
    /// refuse it, so the stamped path+revision is trusted world truth
    /// even though the write did not apply.
    MutationRefusal,
    /// Observed by a verification result.
    Verification,
}

/// What a resource fact can safely provide to a model-facing foreground
/// projection. This is separate from [`ResourceProvenance`]: a directory
/// listing and a mutation result both carry useful path/version facts, but
/// neither carries a reusable file body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceFactKind {
    /// A successful `fs.read` body. The default keeps older checkpoints and
    /// hand-built facts conservative and compatible with the former shape.
    #[default]
    FileBody,
    /// A directory enumeration; its digest identifies the listing snapshot,
    /// not a file revision.
    DirectoryListing,
    /// A path/version observation without a reusable file body (for example
    /// a write result, verification result, diff, or search result).
    Metadata,
}

/// One bounded operational fact about a workspace path.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ResourceFact {
    pub path: String,
    pub digest: String,
    #[serde(default)]
    pub freshness: ResourceFreshness,
    pub turn: u64,
    #[serde(default)]
    pub provenance: ResourceProvenance,
    /// Body capability is distinct from path freshness and observation
    /// provenance. Old serialized facts default to `FileBody` so a prior
    /// fs.read remains eligible; newly recorded non-body tools set an
    /// explicit kind.
    #[serde(default)]
    pub kind: ResourceFactKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct VerificationObligation {
    #[serde(default)]
    pub spec_revision: u64,
    #[serde(default)]
    pub state: VerificationState,
    /// Why this obligation exists. Independent of whether it is due now.
    #[serde(default)]
    pub cause: VerificationCause,
    #[serde(default)]
    pub coverage: VerificationCoverage,
    /// A Known digest change since the last successful verification.
    /// Persists across user turns; `verification_due_now` decides whether
    /// to surface Verify this round.
    #[serde(default)]
    pub source_changed: bool,
    /// An Unknown footprint is awaiting identity revalidation. PASS is
    /// already omitted via `workspace_revision`.
    #[serde(default)]
    pub unknown_pending: bool,
    /// Typed verification failed and has not been succeeded since.
    /// Survives user turns ("still fixing").
    #[serde(default)]
    pub failed_open: bool,
    /// When true, completion is refused unless [`ExecutionState::validity`]
    /// is [`VerificationState::Current`]. Default false: do not force a
    /// test run on every task.
    #[serde(default)]
    pub required_for_completion: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationState {
    #[default]
    NotRun,
    Pending,
    Current,
    Stale,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationCause {
    #[default]
    None,
    SourceChanged,
    UserRequested,
    FailureRepair,
    AcceptanceGate,
    SpecChanged,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationCoverage {
    #[default]
    Unspecified,
    Workspace,
    Resources(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct VerificationFact {
    pub summary: String,
    pub ok: bool,
    pub turn: u64,
    #[serde(default)]
    pub anchor_revision: u64,
    #[serde(default)]
    pub workspace_revision: u64,
    /// Exact verifier provenance is populated only from trusted pre-dispatch
    /// attribution. Empty fields keep legacy/non-exact evidence fail-closed.
    #[serde(default)]
    pub source_tool_name: String,
    #[serde(default)]
    pub argument_digest: String,
    #[serde(default)]
    pub verification_identity: String,
    #[serde(default)]
    pub directive_revision: u64,
    /// Artifact locator of the verification output, when the tool retained one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_ref: Option<String>,
    /// Host-resolved provenance of the exact recipe that produced this PASS,
    /// when the dispatcher captured one. Legacy and non-exact facts keep
    /// `None` and never join domain-equivalent reuse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipe_provenance: Option<agent_contracts::VerificationRecipeProvenance>,
    /// Measured host invocation window. Legacy rows remain unknown.
    /// Does not establish deployment identity or continuous requirement coverage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observation_window_ms: Option<(u64, u64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) recipe_observation: Option<Box<VerificationRecipeObservation>>,
}

/// Native recipe observation, independent of eligibility for exact PASS reuse.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct VerificationRecipeObservation {
    pub probe: agent_contracts::VerificationProbe,
    pub purpose: Option<String>,
    pub exited: bool,
    pub source_read_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_digest: Option<ContentDigest>,
    #[serde(
        default,
        skip_serializing_if = "agent_contracts::VerificationSourceScope::is_project"
    )]
    pub(crate) source_scope: agent_contracts::VerificationSourceScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reported_counts: Option<agent_contracts::SuiteCounts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reported_selection: Option<String>,
    /// A conclusive native exit eligible to satisfy a user outcome condition.
    /// Older observations without this binding remain unconfirmed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) procedural_receipt: Option<ProceduralVerificationReceipt>,
    #[serde(default)]
    pub source_changed: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub source_unconfirmed: bool,
    /// Links a settled read-only failure to its retained incident.
    pub read_only_failure_witness: Option<ContentDigest>,
    /// Set only for an exact, completed process with a full sealed capture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) comparable_failure_exit: Option<i32>,
    /// Bounded model-visible excerpt of the completed captured output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) failure_excerpt: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ProceduralVerificationReceipt {
    pub(crate) turn_id: agent_contracts::TurnId,
    pub(crate) exit_code: i32,
}

impl VerificationRecipeObservation {
    pub(crate) fn source_inputs_unconfirmed(&self) -> bool {
        self.source_unconfirmed || self.source_digest.is_none()
    }

    fn is_valid(&self) -> bool {
        self.probe.is_valid()
            && self.purpose.as_ref().is_none_or(|purpose| {
                purpose.len() <= agent_contracts::MAX_VERIFICATION_RECIPE_PURPOSE_BYTES
            })
            && (self.read_only_failure_witness.is_none() || (self.exited && self.source_read_only))
            && (self.procedural_receipt.is_none()
                || (self.exited && self.source_digest.is_some() && self.has_conclusive_counts()))
            && self
                .comparable_failure_exit
                .is_none_or(|code| code != 0 && self.read_only_failure_witness.is_some())
            && self.failure_excerpt.as_ref().is_none_or(|excerpt| {
                self.comparable_failure_exit.is_some()
                    && !excerpt.is_empty()
                    && excerpt.chars().count() <= MAX_FAILED_RECIPE_EXCERPT_CHARS
            })
    }

    fn has_conclusive_counts(&self) -> bool {
        self.reported_counts.map_or_else(
            || {
                !agent_contracts::SuiteEvidence::requires_counts(
                    &self.probe.recipe_id,
                    &self.probe.recipe_revision,
                )
            },
            |counts| {
                counts.is_fully_classified() && counts.executed > 0 && !counts.has_inconclusive()
            },
        )
    }
}

impl VerificationFact {
    fn comparable_failure(&self) -> Option<(&VerificationRecipeObservation, i32, ContentDigest)> {
        if self.ok || self.verification_identity.is_empty() {
            return None;
        }
        let observation = self.recipe_observation.as_deref()?;
        Some((
            observation,
            observation.comparable_failure_exit?,
            process_capture_digest(self.evidence_ref.as_deref()?)?,
        ))
    }

    pub(crate) fn recipe_id(&self) -> Option<&str> {
        self.recipe_observation
            .as_ref()
            .map(|row| row.probe.recipe_id.as_str())
            .or_else(|| {
                self.recipe_provenance
                    .as_ref()
                    .map(|row| row.recipe_id.as_str())
            })
    }

    pub(crate) fn recipe_view(
        &self,
        current: bool,
    ) -> Option<agent_contracts::RecipeVerificationView> {
        use agent_contracts::VerificationProgressState;
        let row = self.recipe_observation.as_ref()?;
        Some(agent_contracts::RecipeVerificationView {
            recipe_id: row.probe.recipe_id.clone(),
            revision: row.probe.recipe_revision.clone(),
            purpose: row.purpose.clone(),
            domain: self
                .recipe_provenance
                .as_ref()
                .and_then(|recipe| recipe.coverage_domain.clone()),
            state: if !current && row.source_inputs_unconfirmed() && !row.source_changed {
                VerificationProgressState::Pending
            } else if !current {
                VerificationProgressState::Stale
            } else if !row.exited
                || (self.ok
                    && row.reported_counts.map_or_else(
                        || {
                            agent_contracts::SuiteEvidence::requires_counts(
                                &row.probe.recipe_id,
                                &row.probe.recipe_revision,
                            )
                        },
                        agent_contracts::SuiteCounts::has_inconclusive,
                    ))
            {
                VerificationProgressState::Pending
            } else if self.ok && row.reported_counts.is_none_or(|counts| counts.executed > 0) {
                VerificationProgressState::Current
            } else {
                VerificationProgressState::Failed
            },
            role: agent_contracts::RecipeVerificationRole::Unbound,
            condition: None,
            current_exact_pass: false,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NextActionBasis {
    workspace_revision: u64,
    directive_revision: u64,
    verifier: Option<(String, u64)>,
}

impl ExecutionState {
    fn last_host_verifier(&self) -> Option<&agent_contracts::ValidationObservationView> {
        self.validation_observations
            .iter()
            .filter(|row| row.host_verification && row.process.is_some())
            .max_by_key(|row| row.observation_window_ms.1)
    }

    fn next_action_basis(&self) -> NextActionBasis {
        NextActionBasis {
            workspace_revision: self.workspace_revision,
            directive_revision: self.directive_revision,
            verifier: self
                .last_host_verifier()
                .map(|row| (row.call_id.clone(), row.observation_window_ms.1)),
        }
    }

    pub(crate) fn record_next_action_basis(&mut self) {
        self.next_action_basis = Some(self.next_action_basis());
    }

    pub(crate) fn action_matches_directive(&self) -> bool {
        self.next_action_basis
            .as_ref()
            .is_some_and(|basis| basis.directive_revision == self.directive_revision)
    }

    pub(crate) fn resume_notes_need_review(
        &self,
        links: &[agent_contracts::TaskResumeNote],
    ) -> bool {
        links.iter().any(|link| {
            self.task_notes.get(&link.id).is_none_or(|note| {
                note.revision != link.revision
                    || self
                        .task_notes
                        .revision_assessment(note, self.directive_revision)
                        .0
                        != agent_contracts::TaskNoteValidity::SourcesUnchanged
            })
        })
    }

    pub(crate) fn next_action_needs_review(&self) -> bool {
        if let Some(accepted) = &self.next_action_basis {
            return accepted != &self.next_action_basis();
        }
        // Legacy checkpoints did not bind their next action to a directive
        // or verifier. A later workspace revision still proves staleness.
        self.decision_state
            .reported_plan_world
            .is_some_and(|world| world != self.workspace_revision)
            || self.last_host_verifier().is_some()
    }

    pub(crate) fn continuation_view(
        &self,
        has_next_action: bool,
        resume_notes: &[agent_contracts::TaskResumeNote],
        directive: Option<&str>,
    ) -> Option<Box<agent_contracts::TaskContinuationView>> {
        let next_action_needs_review = has_next_action
            && (self.next_action_needs_review() || self.resume_notes_need_review(resume_notes));
        let recent_edits = self
            .checked_files
            .iter()
            .rev()
            .filter(|fact| fact.provenance == ResourceProvenance::MutationResult)
            .filter(|fact| agent_contracts::resource_path_has_exact_identity(&fact.path))
            .take(4)
            .map(|fact| agent_contracts::ContinuationEdit {
                path: fact.path.clone(),
                revision: fact.digest.clone(),
                freshness: fact.freshness,
            })
            .collect::<Vec<_>>();
        let verification =
            self.last_host_verifier()
                .map(|row| agent_contracts::ContinuationVerification {
                    tool: row.tool_name.clone(),
                    call_id: row.call_id.clone(),
                    observed_world: row.observed_world_revision,
                    process: row.process.clone(),
                    host_verification: row.host_verification,
                    recipe_outcome: self
                        .verifications
                        .iter()
                        .rev()
                        .find(|fact| {
                            fact.observation_window_ms == Some(row.observation_window_ms)
                                && fact.workspace_revision == row.observed_world_revision
                        })
                        .map(|fact| fact.summary.clone()),
                    evidence_ref: row.output_ref.clone(),
                });
        let mut comparison_failures = self
            .comparisons
            .iter()
            .flat_map(|history| history.rows.iter().rev())
            .filter(|r| {
                r.directive_revision == self.directive_revision
                    && (self
                        .comparisons
                        .as_ref()
                        .is_some_and(|h| h.intent_needs_review(r, directive))
                        || r.reassessed_by.as_ref().is_some_and(|proof| {
                            proof.workspace_revision != self.workspace_revision
                        }))
            })
            .cloned()
            .collect::<Vec<_>>();
        let additional_comparison_cases = comparison_failures
            .len()
            .saturating_sub(4)
            .saturating_add(self.comparisons.as_ref().map_or(0, |h| h.omitted));
        comparison_failures.truncate(4);
        if !next_action_needs_review
            && recent_edits.is_empty()
            && verification.is_none()
            && comparison_failures.is_empty()
            && additional_comparison_cases == 0
        {
            return None;
        }
        Some(Box::new(agent_contracts::TaskContinuationView {
            workspace_revision: self.workspace_revision,
            next_action_needs_review,
            recent_edits,
            comparison_failures,
            additional_comparison_cases,
            verification,
            verification_due: matches!(
                self.validity(),
                VerificationState::Pending | VerificationState::Stale | VerificationState::Failed
            ),
        }))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct FailedCommandFact {
    pub tool_name: String,
    /// Native observed terminal nonzero exit, never producer display text.
    /// Missing legacy provenance stays blocking under every host policy.
    #[serde(default)]
    pub native_completed_process: bool,
    /// Advisory-only incident details. They never grant retries or resolve
    /// debt. Legacy checkpoints retain an unknown class and one attempt.
    #[serde(default)]
    pub failure_class: Option<ToolFailureClass>,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub git_repository_unavailable: bool,
    #[serde(default)]
    pub target: String,
    /// Runtime-computed argument identity. New production observations use
    /// this digest for exact-operation resolution; an empty value is a
    /// fail-closed legacy row and is never matched to a new digest by
    /// comparing display command text.
    #[serde(default)]
    pub argument_digest: String,
    /// Host-trusted digest of the effective operation after semantic defaults
    /// are applied. A later success may reconcile this row when this key
    /// matches even if its exact submitted JSON (and therefore
    /// `argument_digest`) differs. Empty legacy rows retain fail-closed raw
    /// argument matching.
    #[serde(default)]
    pub outcome_equivalence_key: String,
    /// Native execution identity and settlement, independent of poll JSON.
    /// Missing legacy data cannot prove that another launch repaired it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub session_instance_key: String,
    #[serde(default)]
    pub session_settled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation_scope: Option<agent_contracts::ValidationScope>,
    /// Binds a retained witness to this exact native result; not authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_observation_digest: Option<agent_contracts::ContentDigest>,
    /// Typed retry domain and blocker identity captured from trusted output
    /// facts. These fields mirror the obligation ledger so both views use
    /// one resolution predicate. Legacy rows default to NonDeterministic and
    /// remain fail-closed until an operator or migration supplies typed
    /// evidence; display text is never promoted to identity authority.
    #[serde(default)]
    pub domain: ToolFailureDomain,
    #[serde(default)]
    pub scope_key: String,
    #[serde(default)]
    pub precondition: String,
    pub summary: String,
    pub turn: u64,
    /// Sealed output locator for inspecting this still-open incident after
    /// protocol compaction. It is evidence data, never retry authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_ref: Option<String>,
}

/// One speculative, revision-bound negative path observation.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct NegativeExecutionFact {
    pub tool_name: String,
    pub target: String,
    pub argument_digest: String,
    pub failure: ToolFailureClass,
    pub workspace_revision: u64,
    pub turn: u64,
}

/// Provenance lease for a verifier explicitly attributed by the trusted host
/// before dispatch. Workspace changes do not erase the source (they are why a
/// rerun becomes due); an anchor revision change does.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct VerificationSourceLease {
    pub tool_name: String,
    pub argument_digest: String,
    pub anchor_revision: u64,
}

/// Runtime combines host attribution with current task authority. The host
/// names what a call does; only Runtime can say which targets are task-rooted.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RuntimeExecutionAttribution {
    pub host: ToolExecutionAttribution,
    pub rooted_targets: Vec<String>,
    pub validation: Option<super::ValidationDispatchContext>,
}

impl RuntimeExecutionAttribution {
    pub fn target_is_rooted(&self, target: &str) -> bool {
        let target = agent_contracts::normalize_resource_path(target);
        self.rooted_targets.iter().any(|rooted| rooted == &target)
    }

    /// Return the exact host-attributed path for an observation/search
    /// result. This is the shared admission seam for speculative negative
    /// facts and their completion-debt disposition; the two ledgers must not
    /// classify the same output from different predicates.
    pub(super) fn observation_target(&self, output: &ToolOutput) -> Option<String> {
        if !matches!(
            self.host.purpose,
            ToolExecutionPurpose::Observe | ToolExecutionPurpose::Search
        ) {
            return None;
        }
        output
            .file_path()
            .map(agent_contracts::normalize_resource_path)
            .filter(|target| self.host.targets.iter().any(|known| known == target))
    }

    pub(super) fn speculative_negative_target(&self, output: &ToolOutput) -> Option<String> {
        if output.ok || output.failure_class() != Some(ToolFailureClass::PathNotFound) {
            return None;
        }
        self.observation_target(output)
            .filter(|target| !self.target_is_rooted(target))
    }

    pub fn reusable_verification(&self) -> bool {
        self.host.reusable_verification()
    }

    pub fn exact_verification_identity(&self) -> Option<&str> {
        self.host.exact_verification_identity()
    }

    pub fn verification_recipe(&self) -> Option<&agent_contracts::VerificationRecipeProvenance> {
        self.host.verification_recipe()
    }
}

/// Body-free transition emitted through [`FrontierObservation`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NegativeFactTransition {
    pub kind: NegativeFactEventKind,
    pub tool_name: String,
    pub target: String,
    pub failure: ToolFailureClass,
    pub workspace_revision: u64,
}

/// Body-free transition for an exact verification PASS receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationPassTransition {
    pub kind: VerificationPassEventKind,
    pub tool_name: String,
    pub argument_digest: String,
    pub verification_identity: String,
    pub anchor_revision: u64,
    pub directive_revision: u64,
    pub workspace_revision: u64,
}

pub(super) struct OperationIdentity {
    pub tool_name: String,
    pub target: String,
    pub argument_digest: String,
    pub outcome_equivalence_key: String,
    pub session_instance_key: String,
    pub session_settled: bool,
    pub validation_scope: Option<agent_contracts::ValidationScope>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FailureBlockerIdentity {
    domain: ToolFailureDomain,
    scope_key: String,
    precondition: String,
}

struct FailureResolutionEvidence<'a> {
    observation_ok: bool,
    incoming_failure: Option<FailureBlockerIdentity>,
    launch_ok: bool,
    launch_scope: String,
    mutated_paths: Vec<String>,
    /// Exact resource identities proved by this successful observation.
    /// Historical `Fresh` rows are deliberately excluded: an unrelated
    /// later tool call must not make a pre-failure cache entry look new.
    observed_resources: std::collections::HashMap<&'a str, &'a str>,
    verified_resources: &'a [String],
}

enum FailureResolution {
    Keep,
    Resolve,
}

impl ExecutionState {
    pub(crate) fn record_completion_commit_failure(&mut self, reason: &str) {
        let reason: String = reason.chars().take(MAX_TASK_ANCHOR_ITEM_CHARS).collect();
        let attempts = self
            .completion_commit_failure
            .as_ref()
            .map(|failure| failure.attempts.saturating_add(1))
            .unwrap_or(1);
        self.completion_commit_failure = Some(CompletionCommitFailure { reason, attempts });
    }

    pub(crate) fn clear_completion_commit_failure(&mut self) {
        self.completion_commit_failure = None;
    }

    /// New user directive: TurnIntent is replaced by the caller. Verification
    /// obligation is not wiped here — whether Verify is due this round is
    /// [`Self::verification_due_now`].
    pub fn on_user_turn(&mut self, message: &str) {
        self.on_user_directions_changed();
        self.directive_has_rooted_evidence = self.checked_files.iter().any(|row| {
            row.freshness == ResourceFreshness::Fresh
                && path_exactly_in_directive(message, &row.path)
        });
    }

    pub(crate) fn on_user_directions_changed(&mut self) {
        self.repair_focus = None;
        self.file_revalidation_cursor = None;
        self.directive_revision = self.directive_revision.saturating_add(1);
        self.research_handoff = None;
        // A fresh user directive is a new liveness episode. TaskContinuation
        // deliberately bypasses this method and therefore preserves an
        // in-flight repair across checkpoint/restore.
        self.completion_repair = None;
    }

    /// Persistent obligation: something still needs a verification, even if
    /// this round should not Prefer-verify. Derived from
    /// [`Self::validity`], not from independently toggled bools.
    pub fn has_unmet_obligation(&self) -> bool {
        matches!(
            self.validity(),
            VerificationState::Pending | VerificationState::Stale | VerificationState::Failed
        ) || self.last_evidence().is_some_and(|row| !row.ok)
    }

    /// How many failure-obligation rows are still open. The ledger only
    /// drains through typed resolution evidence, so any positive count
    /// blocks a successful completion gate.
    pub fn open_obligation_count(&self) -> usize {
        self.obligations.len().saturating_add(
            usize::try_from(self.failure_overflow.omitted_obligations).unwrap_or(usize::MAX),
        )
    }

    /// Number of unresolved failed-command identities, including the
    /// fail-closed omitted sentinel.
    pub fn unresolved_failed_command_count(&self) -> usize {
        self.failed_commands.len().saturating_add(
            usize::try_from(self.failure_overflow.omitted_failed_commands).unwrap_or(usize::MAX),
        )
    }

    pub(crate) fn failed_command_count_after_goal_proof(
        &self,
        verified_step: u64,
        retain_settled_probes: bool,
        outside_required_domains: impl Fn(&agent_contracts::VerificationRecipeProvenance) -> bool,
    ) -> usize {
        self.failed_commands
            .iter()
            .filter(|row| {
                let settled = row.native_completed_process
                    && row.failure_class == Some(ToolFailureClass::ProcessExit)
                    && row.domain == ToolFailureDomain::NonDeterministic
                    && row.validation_scope.is_none();
                if !settled {
                    return true;
                }
                let Some(witness) = row.native_observation_digest else {
                    return true;
                };
                match row.tool_name.as_str() {
                    "process.run" | "shell.exec" => {
                        !retain_settled_probes || row.turn > verified_step
                    }
                    "verify.run" => {
                        !self.read_only_recipe_witness_matches(witness, &outside_required_domains)
                    }
                    _ => true,
                }
            })
            .count()
            .saturating_add(
                usize::try_from(self.failure_overflow.omitted_failed_commands)
                    .unwrap_or(usize::MAX),
            )
    }

    /// Latest verification evidence, including epoch-stale rows.
    /// `workspace_revision` omits old PASS from the prompt view; validity
    /// still needs the last result.
    pub(crate) fn last_evidence(&self) -> Option<&VerificationFact> {
        self.verifications.last()
    }

    /// Derived validity. Stored `verification.state` is refreshed after
    /// mutations so checkpoints stay consistent with this function.
    pub fn validity(&self) -> VerificationState {
        if self.verification.failed_open || self.last_evidence().is_some_and(|ev| !ev.ok) {
            return VerificationState::Failed;
        }
        let Some(last) = self.last_evidence() else {
            return if self.verification.cause != VerificationCause::None
                || self.verification.required_for_completion
            {
                VerificationState::Pending
            } else {
                VerificationState::NotRun
            };
        };
        if self.verification.source_changed
            || self.unknown_blocks_current()
            || self.verification.cause == VerificationCause::SpecChanged
            || last.anchor_revision != self.verification.spec_revision
            || last
                .recipe_observation
                .as_deref()
                .is_some_and(|row| row.source_changed)
        {
            // The last row is bound to a different verification basis than
            // the current one. Authority movement is normally surfaced
            // through `SpecChanged`, but this binding check keeps every
            // consumer honest if the basis moves without that side effect.
            return VerificationState::Stale;
        }
        if last
            .recipe_observation
            .as_deref()
            .is_some_and(|row| row.source_inputs_unconfirmed())
        {
            return VerificationState::Pending;
        }
        VerificationState::Current
    }

    fn unknown_blocks_current(&self) -> bool {
        if !self.verification.unknown_pending {
            return false;
        }
        match &self.verification.coverage {
            VerificationCoverage::Resources(paths) if !paths.is_empty() => {
                !self.covered_resources_identity_confirmed(paths)
            }
            _ => true,
        }
    }

    pub(crate) fn verification_fact_basis_is_current(&self, fact: &VerificationFact) -> bool {
        fact.anchor_revision == self.verification.spec_revision
            && fact.directive_revision == self.directive_revision
            && fact.workspace_revision == self.workspace_revision
            && match fact.recipe_observation.as_ref() {
                Some(row) if row.source_read_only => {
                    !row.source_changed
                        && !row.source_inputs_unconfirmed()
                        && !self.has_pending_file_revalidation()
                }
                row => {
                    row.is_none_or(|row| {
                        !row.source_changed
                            && !row.source_inputs_unconfirmed()
                            && !self.has_pending_file_revalidation()
                    }) && !self.verification.source_changed
                        && !self.unknown_blocks_current()
                        && self.verification.cause != VerificationCause::SpecChanged
                }
            }
    }

    pub(crate) fn latest_recipe_fact(&self, recipe_id: &str) -> Option<&VerificationFact> {
        self.verifications
            .iter()
            .rev()
            .find(|fact| fact.recipe_id() == Some(recipe_id))
    }

    /// Native condition eligibility is shared by the dispatch preflight and
    /// the task projection. A live actor can also demand the current turn's
    /// invocation. Historical prerequisites only establish the old sequence.
    pub(crate) fn procedural_verification_exit(
        &self,
        fact: &VerificationFact,
        probes: &[VerificationProbe],
        turn: Option<agent_contracts::TurnId>,
        require_current: bool,
    ) -> Option<i32> {
        let observation = fact.recipe_observation.as_deref()?;
        let receipt = observation.procedural_receipt?;
        (fact.anchor_revision == self.verification.spec_revision
            && fact.directive_revision == self.directive_revision
            && probes.contains(&observation.probe)
            && turn.is_none_or(|turn| receipt.turn_id == turn)
            && fact.ok == (receipt.exit_code == 0)
            && (!require_current
                || (fact.workspace_revision == self.workspace_revision
                    && !observation.source_changed
                    && !observation.source_inputs_unconfirmed())))
        .then_some(receipt.exit_code)
    }

    /// Verify each distinct source inventory once for the current decision.
    pub(crate) fn recipe_source_scopes(
        &self,
        entering: bool,
    ) -> std::collections::HashSet<agent_contracts::VerificationSourceScope> {
        self.verifications
            .iter()
            .filter(|fact| {
                fact.workspace_revision == self.workspace_revision
                    && fact.directive_revision == self.directive_revision
                    && fact.anchor_revision == self.verification.spec_revision
            })
            .filter_map(|fact| fact.recipe_observation.as_deref())
            .filter(|row| {
                !row.source_changed
                    && (row.source_digest.is_some() || entering && row.source_read_only)
            })
            .map(|row| row.source_scope)
            .collect()
    }

    pub(crate) fn revalidate_recipe_sources(
        &mut self,
        scope: agent_contracts::VerificationSourceScope,
        current: Option<ContentDigest>,
    ) {
        for row in self
            .verifications
            .iter_mut()
            .filter_map(|fact| fact.recipe_observation.as_deref_mut())
        {
            if row.source_scope == scope
                && !row.source_changed
                && (row.source_digest.is_some() || row.source_read_only)
            {
                match (row.source_digest, current) {
                    (Some(observed), Some(digest)) => {
                        row.source_unconfirmed = false;
                        row.source_changed = observed != digest;
                    }
                    _ => row.source_unconfirmed = true,
                }
            }
        }
        self.refresh_validity();
    }

    fn is_latest_recipe_result(&self, fact: &VerificationFact) -> bool {
        fact.recipe_id().is_none_or(|id| {
            self.latest_recipe_fact(id)
                .is_some_and(|latest| std::ptr::eq(fact, latest))
        })
    }

    pub(super) fn recipe_failure_follow_up(
        &self,
        in_scope: impl Fn(&VerificationProbe) -> bool,
    ) -> Option<super::RecipeFailureFollowUp> {
        self.verifications
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, fact)| {
                let (observed, exit, digest) = fact.comparable_failure()?;
                if !in_scope(&observed.probe)
                    || fact.anchor_revision != self.verification.spec_revision
                    || fact.directive_revision != self.directive_revision
                    || !self.is_latest_recipe_result(fact)
                {
                    return None;
                }
                let excerpt = if fact.workspace_revision == self.workspace_revision {
                    if !self.verification_fact_basis_is_current(fact) {
                        return None;
                    }
                    Some(observed.failure_excerpt.clone()?)
                } else if fact.workspace_revision < self.workspace_revision {
                    None
                } else {
                    return None;
                };
                let mut witnesses = vec![observed.read_only_failure_witness.as_ref()?];
                let mut first_checked_world = fact.workspace_revision;
                // Only consecutive, independently captured results of this
                // recipe count. Reads and other recipes cannot hide a repeat.
                if excerpt.is_some() {
                    for prior in self.verifications[..index]
                        .iter()
                        .rev()
                        .filter(|row| row.recipe_id() == Some(observed.probe.recipe_id.as_str()))
                    {
                        let Some((observation, prior_exit, prior_digest)) =
                            prior.comparable_failure()
                        else {
                            break;
                        };
                        let Some(witness) = observation.read_only_failure_witness.as_ref() else {
                            break;
                        };
                        if prior.anchor_revision != fact.anchor_revision
                            || prior.directive_revision != fact.directive_revision
                            || prior.workspace_revision > first_checked_world
                            || observation.probe != observed.probe
                            || (prior_exit, prior_digest) != (exit, digest)
                            || witnesses.contains(&witness)
                        {
                            break;
                        }
                        witnesses.push(witness);
                        first_checked_world = prior.workspace_revision;
                    }
                }
                Some(super::RecipeFailureFollowUp {
                    recipe_id: observed.probe.recipe_id.clone(),
                    recipe_revision: observed.probe.recipe_revision.clone(),
                    observed_world: fact.workspace_revision,
                    current_world: self.workspace_revision,
                    excerpt,
                    artifact: fact.evidence_ref.clone()?,
                    matching_captures: witnesses.len(),
                    first_checked_world,
                })
            })
    }

    pub(crate) fn is_current_exact_evidence(&self, fact: &VerificationFact) -> bool {
        fact.ok
            && !fact.source_tool_name.is_empty()
            && !fact.verification_identity.is_empty()
            && self.verification_fact_basis_is_current(fact)
            && self.is_latest_recipe_result(fact)
            && fact.recipe_observation.as_ref().map_or_else(
                || self.validity() == VerificationState::Current,
                |row| {
                    row.exited
                        && row.reported_counts.map_or_else(
                            || {
                                !agent_contracts::SuiteEvidence::requires_counts(
                                    &row.probe.recipe_id,
                                    &row.probe.recipe_revision,
                                )
                            },
                            |counts| counts.executed > 0,
                        )
                },
            )
    }

    pub(super) fn covered_resources_identity_confirmed(&self, paths: &[String]) -> bool {
        !self.verification.source_changed
            && paths.iter().all(|path| {
                self.checked_files
                    .iter()
                    .any(|fact| fact.path == *path && fact.freshness == ResourceFreshness::Fresh)
            })
    }

    pub(super) fn refresh_validity(&mut self) {
        self.verification.state = self.validity();
    }

    /// Record the last actually offered completion-opportunity key. The
    /// key is body-free and hard-bounded; recording an offer never touches
    /// verification state.
    pub fn record_opportunity_offer(&mut self, key: String) {
        let mut key = key;
        if key.chars().count() > crate::opportunity::MAX_OPPORTUNITY_KEY_CHARS {
            key = key
                .chars()
                .take(crate::opportunity::MAX_OPPORTUNITY_KEY_CHARS)
                .collect();
        }
        self.last_offered_opportunity = Some(key);
    }

    /// Conservative user-turn signal that this instruction is asking to
    /// verify. Diagnostic-only: four frozen needles, not a dictionary.
    /// Reliable Verify triggers are typed failed verification, a persistent
    /// unmet obligation, the completion gate, or an explicit tool/user
    /// control signal. Do not grow this into
    /// verify/check/test/confirm/validate/ensure.
    pub fn turn_requests_verify(message: &str) -> bool {
        let lower = message.to_ascii_lowercase();
        lower.contains("run the tests")
            || lower.contains("run tests")
            || lower.contains("verify that")
            || lower.contains("check that tests")
    }

    pub(crate) fn turn_requests_complete(message: &str) -> bool {
        let lower = message.to_ascii_lowercase();
        lower.contains("task.complete")
            || lower.contains("complete the task")
            || lower.contains("mark this done")
    }

    /// Prefer verification tools only when an obligation is actually due
    /// for this turn. Epoch-stale PASS (Unknown `__pycache__`) is not due
    /// once identity revalidation has not shown a source change.
    /// Natural-language verify is a soft hint: it never creates an
    /// obligation and is ignored unless one already exists.
    pub fn verification_due_now(&self, turn_intent: &str) -> bool {
        if self.verification.failed_open || self.last_evidence().is_some_and(|row| !row.ok) {
            return true;
        }
        if !self.has_unmet_obligation() {
            return false;
        }
        if Self::turn_requests_complete(turn_intent) {
            return true;
        }
        if self.coverage_mentioned(turn_intent) {
            return true;
        }
        Self::turn_requests_verify(turn_intent)
    }

    fn coverage_mentioned(&self, turn_intent: &str) -> bool {
        match &self.verification.coverage {
            VerificationCoverage::Resources(paths) => paths
                .iter()
                .any(|path| path_mentioned_in_query(turn_intent, path)),
            VerificationCoverage::Workspace | VerificationCoverage::Unspecified => {
                self.verification.source_changed
                    && self
                        .checked_files
                        .iter()
                        .any(|fact| path_mentioned_in_query(turn_intent, &fact.path))
            }
        }
    }

    pub fn mark_spec_changed(&mut self) {
        if self.verification.state != VerificationState::Failed {
            self.verification.cause = VerificationCause::SpecChanged;
        }
        self.verification.coverage = VerificationCoverage::Workspace;
        self.refresh_validity();
    }

    pub(super) fn mark_source_changed(&mut self, path: &str) {
        self.verification.source_changed = true;
        // A later pass from another recipe may clear the workspace warning,
        // but cannot restore a receipt produced before the observed change.
        for fact in &mut self.verifications {
            if let Some(recipe) = fact.recipe_observation.as_mut() {
                recipe.source_changed = true;
            }
        }
        if !matches!(self.verification.state, VerificationState::Failed) {
            self.verification.cause = VerificationCause::SourceChanged;
        }
        self.add_coverage_path(path);
        self.refresh_validity();
    }

    fn add_coverage_path(&mut self, path: &str) {
        if matches!(self.verification.coverage, VerificationCoverage::Workspace) {
            return;
        }
        let path = bound_item(path);
        if path.is_empty() {
            return;
        }
        if let VerificationCoverage::Resources(paths) = &mut self.verification.coverage {
            if !paths.iter().any(|existing| existing == &path) {
                paths.push(path);
                if paths.len() > MAX_COVERAGE_PATHS {
                    let drop = paths.len() - MAX_COVERAGE_PATHS;
                    paths.drain(0..drop);
                }
            }
            return;
        }
        self.verification.coverage = VerificationCoverage::Resources(vec![path]);
    }

    pub fn has_failures(&self) -> bool {
        self.unresolved_failed_command_count() > 0
    }

    /// The verification identity of the latest positive, exactly-attributed
    /// PASS whose basis tuple still matches the current world: task
    /// verification basis, user directive and admitted workspace revision.
    /// This is the evidence side of the execution-ready join. Empty
    /// provenance fields are legacy/non-exact evidence and stay fail-closed.
    pub fn trusted_verification_identity(&self) -> Option<&str> {
        if self.validity() != VerificationState::Current {
            return None;
        }
        self.verifications
            .iter()
            .rev()
            .find(|fact| self.is_current_exact_evidence(fact))
            .map(|fact| fact.verification_identity.as_str())
    }

    /// Execution-local readiness layer of the settlement gate: a current
    /// trusted verification pass binds the full tuple (anchor basis,
    /// directive, workspace) and no obligation row or failed command is
    /// open. The actor still joins in-flight/cancel-cleanup state and the
    /// task-anchor gates on top of this; execution state alone never
    /// claims the whole task is settled.
    pub fn execution_ready(&self) -> bool {
        self.trusted_verification_identity().is_some()
            && self.open_obligation_count() == 0
            && self.unresolved_failed_command_count() == 0
    }

    /// Derived settlement label: an evidence-driven decision boundary, not a
    /// policy. Execution-local only: the strongest label this function can
    /// produce is `VerifiedCurrent` (the world is verified and no execution
    /// obligation is open). Whether that rises to `SettledCandidate` is the
    /// actor-owned task-aware join over the anchor epoch, open loops, next
    /// action and acceptance coverage; the pure execution view never names
    /// the whole task settled on its own. Provenance: the label is
    /// recomputed on demand from typed facts, never stored, so a checkpoint
    /// cannot carry a stale computed label.
    pub fn settlement(&self) -> agent_contracts::SettlementLabel {
        use agent_contracts::SettlementLabel;
        if self.trusted_verification_identity().is_none() {
            return if self.has_unmet_obligation() {
                SettlementLabel::VerificationDue
            } else {
                // No exact trusted receipt on this basis (legacy evidence,
                // directive moved, or a bare ok row): fail closed.
                SettlementLabel::Working
            };
        }
        if self.open_obligation_count() > 0 || self.has_failures() {
            SettlementLabel::Working
        } else {
            SettlementLabel::VerifiedCurrent
        }
    }

    pub fn fact_for(&self, path: &str) -> Option<&ResourceFact> {
        self.checked_files.iter().find(|row| row.path == path)
    }

    /// Whether existing Runtime facts already make this path a task
    /// precondition. Textual directive/anchor relevance is combined by the
    /// actor; this method owns only structured execution state.
    pub fn path_is_execution_rooted(&self, path: &str) -> bool {
        let path = agent_contracts::normalize_resource_path(path);
        if path.is_empty() {
            return false;
        }
        if self.checked_files.iter().any(|fact| fact.path == path) {
            return true;
        }
        if matches!(
            &self.verification.coverage,
            VerificationCoverage::Resources(paths) if paths.iter().any(|covered| covered == &path)
        ) {
            return true;
        }
        self.obligations.iter().any(|row| {
            row.scope_key == path
                || row
                    .precondition
                    .split_once('@')
                    .map(|(candidate, _)| candidate == path)
                    .unwrap_or(row.precondition == path)
        })
    }

    /// Source tools of live obligation rows, sorted and deduplicated. This
    /// is a derived view — membership exists exactly while its row does, so
    /// resolution, invalidation and the bounded drop path release the lease
    /// with no separate bookkeeping.
    pub fn obligation_source_tools(&self) -> Vec<String> {
        let mut tools: Vec<String> = self
            .obligations
            .iter()
            .filter(|row| !row.source_tool_name.is_empty())
            .map(|row| row.source_tool_name.clone())
            .collect();
        tools.sort();
        tools.dedup();
        tools
    }

    /// Exact verifier schemas remembered for the current verification basis.
    /// The caller decides whether verification is due; current verification
    /// does not keep schemas resident merely because a source exists.
    pub fn verification_source_tools(&self, verification_revision: u64) -> Vec<String> {
        let mut tools: Vec<String> = self
            .verification_sources
            .iter()
            .filter(|source| source.anchor_revision == verification_revision)
            .map(|source| source.tool_name.clone())
            .collect();
        tools.sort();
        tools.dedup();
        tools
    }

    /// Return a PASS only when the complete equivalence tuple is current:
    /// trusted tool+recipe, exact arguments, task anchor, user directive and
    /// admitted workspace world. There is no TTL or approximate match; any
    /// uncertainty falls through to normal dispatch.
    pub fn current_exact_verification_pass(
        &self,
        tool_name: &str,
        argument_digest: &str,
        verification_revision: u64,
        attribution: &RuntimeExecutionAttribution,
    ) -> Option<VerificationFact> {
        let verification_identity = attribution.exact_verification_identity()?;
        if self.verification.spec_revision != verification_revision {
            return None;
        }
        self.verifications
            .iter()
            .rev()
            .find(|fact| {
                fact.source_tool_name == tool_name
                    && fact.argument_digest == argument_digest
                    && fact.verification_identity == verification_identity
                    && self.is_current_exact_evidence(fact)
            })
            .cloned()
    }

    /// Return a failed exact-verifier attempt for this precise authority and
    /// world basis. Runtime uses this as a negative lease for its internal
    /// completion proof lane: repeating the same expensive recipe cannot
    /// produce new information until the directive, workspace or host recipe
    /// identity changes.
    pub fn current_exact_verification_failure(
        &self,
        tool_name: &str,
        argument_digest: &str,
        verification_revision: u64,
        attribution: &RuntimeExecutionAttribution,
    ) -> Option<VerificationFact> {
        let verification_identity = attribution.exact_verification_identity()?;
        self.verifications
            .iter()
            .rev()
            .find(|fact| {
                !fact.ok
                    && fact.anchor_revision == verification_revision
                    && fact.directive_revision == self.directive_revision
                    && fact.workspace_revision == self.workspace_revision
                    && fact.source_tool_name == tool_name
                    && fact.argument_digest == argument_digest
                    && fact.verification_identity == verification_identity
                    && self.is_latest_recipe_result(fact)
                    && fact
                        .recipe_observation
                        .as_ref()
                        .is_none_or(|row| !row.source_changed && !row.source_inputs_unconfirmed())
            })
            .cloned()
    }

    /// Domain-equivalent PASS lookup: the request and the recorded fact may
    /// come from different recipes, but only when the trusted pre-dispatch
    /// attribution proves both sides sit in one host-declared coverage class
    /// under the same declaration revision, share one class execution
    /// identity, and every exact-current world check still holds. Recipe
    /// class membership itself is judged against the current composition by
    /// the caller, which owns the table; any uncertainty returns `None`.
    pub fn current_domain_verification_pass(
        &self,
        verification_revision: u64,
        attribution: &RuntimeExecutionAttribution,
    ) -> Option<VerificationFact> {
        // The skipped dispatch must itself be exact-capable; a downgrade to
        // TaskScoped never rides a sibling's PASS.
        attribution.exact_verification_identity()?;
        let requested = attribution.verification_recipe()?;
        let domain = requested.coverage_domain.as_deref()?;
        if requested
            .domain_declaration_revision
            .is_none_or(|revision| revision == 0)
            || requested
                .domain_source_digest
                .parse::<agent_contracts::ContentDigest>()
                .is_err()
            || requested.class_identity_digest.is_empty()
        {
            return None;
        }
        if self.verification.spec_revision != verification_revision
            || self
                .latest_recipe_fact(&requested.recipe_id)
                .is_some_and(|fact| !fact.ok && self.verification_fact_basis_is_current(fact))
        {
            return None;
        }
        self.verifications
            .iter()
            .rev()
            .find(|fact| {
                self.is_current_exact_evidence(fact)
                    && fact.recipe_provenance.as_ref().is_some_and(|recorded| {
                        recorded.class_identity_digest == requested.class_identity_digest
                            && recorded.coverage_domain.as_deref() == Some(domain)
                            && recorded.domain_declaration_revision
                                == requested.domain_declaration_revision
                            && recorded.domain_source_digest == requested.domain_source_digest
                    })
            })
            .cloned()
    }

    /// Find a current speculative miss equivalent to this attributed call.
    /// Target identity, not arbitrary arguments, defines equivalence: line
    /// windows and search needles cannot make an absent path appear. The
    /// actor still performs a live Workspace absence check before reuse.
    pub fn current_negative_fact(
        &self,
        tool_name: &str,
        attribution: &RuntimeExecutionAttribution,
    ) -> Option<NegativeExecutionFact> {
        if !matches!(
            attribution.host.purpose,
            ToolExecutionPurpose::Observe | ToolExecutionPurpose::Search
        ) {
            return None;
        }
        attribution.host.targets.iter().find_map(|target| {
            if attribution.target_is_rooted(target) {
                return None;
            }
            self.negative_facts
                .iter()
                .find(|fact| {
                    fact.tool_name == tool_name
                        && fact.target == *target
                        && fact.failure == ToolFailureClass::PathNotFound
                        && fact.workspace_revision == self.workspace_revision
                })
                .cloned()
        })
    }

    /// Remove one negative fact after a live recheck disproves it. The
    /// transition is returned so the actor can journal the decision before
    /// dispatching the formerly-missing path.
    pub fn invalidate_negative_fact(
        &mut self,
        tool_name: &str,
        target: &str,
    ) -> Option<NegativeFactTransition> {
        let target = agent_contracts::normalize_resource_path(target);
        let index = self
            .negative_facts
            .iter()
            .position(|fact| fact.tool_name == tool_name && fact.target == target)?;
        let fact = self.negative_facts.remove(index);
        Some(NegativeFactTransition {
            kind: NegativeFactEventKind::Invalidated,
            tool_name: fact.tool_name,
            target: fact.target,
            failure: fact.failure,
            workspace_revision: self.workspace_revision,
        })
    }

    /// Current directive exact-mentions ∩ known, reusable file-body paths.
    /// Directory listings, mutation results and other metadata remain in the
    /// operational fact set but do not become foreground body requests.
    /// Recency first, capped. Runtime fills `ContextHints`; the engine must
    /// not re-parse TurnIntent.
    pub fn foreground_resources(&self, turn_intent: &str) -> Vec<ResourceKey> {
        let mut hits: Vec<&ResourceFact> = self
            .checked_files
            .iter()
            .filter(|row| row.freshness != ResourceFreshness::Missing)
            .filter(|row| {
                row.kind == ResourceFactKind::FileBody && row.provenance == ResourceProvenance::Read
            })
            .filter(|row| path_exactly_in_directive(turn_intent, &row.path))
            .collect();
        hits.sort_by(|a, b| b.turn.cmp(&a.turn).then_with(|| a.path.cmp(&b.path)));
        hits.truncate(MAX_FOREGROUND_RESOURCES);
        hits.into_iter()
            .map(|row| ResourceKey {
                path: row.path.clone(),
                revision: (!row.digest.is_empty()).then(|| row.digest.clone()),
            })
            .collect()
    }

    /// Unit-test helper: clone plus replay persistable `TurnFrame` results.
    /// Production uses `ActiveTurn.execution` (observed live, installed
    /// onto `TaskRecord.resume` after the TurnCompleted barrier).
    #[cfg(test)]
    pub(crate) fn project_from_turn(
        &self,
        turn: &TurnFrame,
        anchor_revision: u64,
        turn_number: u64,
    ) -> TaskProgressView {
        self.apply_open_turn(turn, anchor_revision, turn_number)
            .view()
    }

    #[cfg(test)]
    pub(crate) fn apply_open_turn(
        &self,
        turn: &TurnFrame,
        anchor_revision: u64,
        turn_number: u64,
    ) -> Self {
        let mut projected = self.clone();
        for step in &turn.steps {
            let TurnFrameStep::ToolResult {
                output,
                disposition,
                ..
            } = step
            else {
                continue;
            };
            if *disposition != ToolResultDisposition::PersistObservation {
                continue;
            }
            projected.observe_tool(output, anchor_revision, turn_number);
        }
        projected
    }

    pub fn view(&self) -> TaskProgressView {
        let failed_recipe = self.recipe_failure_follow_up(|_| true);
        self.view_for_working_set(&[], failed_recipe.as_ref(), None)
    }

    pub(crate) fn retire_progress_role_diagnostic(&mut self, key: &str) {
        if self
            .progress_role_diagnostic
            .as_ref()
            .is_some_and(|row| row.key == key)
        {
            self.progress_role_diagnostic = None;
        }
    }

    pub(crate) fn observe_progress_role_diagnostic(&mut self, output: &ToolOutput) {
        if output.tool_name == "task.manage"
            || output.failure_class() != Some(ToolFailureClass::SchemaMismatch)
            || output.metadata["executed"] != false
            || output.metadata["tool_role_repair"] != "task.manage"
            || !output
                .native_execution_facts()
                .is_some_and(|facts| facts.may_mutate_workspace() == Some(false))
        {
            return;
        }
        let Some(key) = output.metadata["role_repair_key"]
            .as_str()
            .filter(|key| key.len() == 64 && key.bytes().all(|byte| byte.is_ascii_hexdigit()))
        else {
            return;
        };
        let attempts = self
            .progress_role_diagnostic
            .as_ref()
            .filter(|row| row.key == key)
            .map_or(1, |row| row.attempts.saturating_add(1));
        self.progress_role_diagnostic = Some(ProgressRoleDiagnostic {
            key: key.to_owned(),
            attempts,
        });
    }

    /// Current directive/anchor scope changes presentation, never failure
    /// validity. Exact resource mentions are relevance, not resolution proof.
    pub(super) fn view_for_working_set(
        &self,
        working_set: &[&str],
        failed_recipe: Option<&super::RecipeFailureFollowUp>,
        scope: Option<&TaskVerificationView>,
    ) -> TaskProgressView {
        let mut failed_commands: Vec<String> = self
            .failed_commands
            .iter()
            // A current speculative miss has a more precise projection
            // below. Do not spend prompt budget on both the generic
            // failure row and its revision-bound known-absence identity.
            .filter(|failure| {
                !self.negative_facts.iter().any(|negative| {
                    negative.workspace_revision == self.workspace_revision
                        && negative.tool_name == failure.tool_name
                        && negative.target == failure.target
                })
            })
            .map(|row| {
                if row.target.is_empty() {
                    format!("{}:{} [observed_round={}; historical incident, not current-condition proof]", row.tool_name, row.summary, row.turn)
                } else {
                    format!("{} {}:{} [observed_round={}; historical incident, not current-condition proof]", row.tool_name, row.target, row.summary, row.turn)
                }
            })
            .chain(
                self.negative_facts
                    .iter()
                    .filter(|row| row.workspace_revision == self.workspace_revision)
                    .map(|row| {
                        format!(
                            "known_absent {} {}:{} @ world={}",
                            row.tool_name,
                            row.target,
                            row.failure.as_str(),
                            row.workspace_revision
                        )
                    }),
            )
            .collect();
        if self.failure_overflow.omitted_failed_commands > 0 {
            failed_commands.push(format!(
                "unresolved_failure_overflow omitted={} opened_directive_epoch={}",
                self.failure_overflow.omitted_failed_commands,
                self.failure_overflow.directive_revision
            ));
        }
        TaskProgressView {
            completion_repair_scope: None,
            validation_checks: Vec::new(),
            validation_association_overflow: self.validation_association_overflow,
            related_sources: Vec::new(),
            autonomous_execution: None,
            argument_repairs: self.argument_repairs.clone(),
            decision_state: (self.decision_state != agent_contracts::ExecutionDecisionView::default())
                .then(|| self.decision_state.clone()),
            validation_observations: self.validation_observations.clone(),
            task_notes: self.task_notes.views(self.directive_revision),
            repair_observation: self.repair_observation().cloned(),
            discovery_searches_used: None,
            process_sessions: None,
            argument_role_repair: self.progress_role_diagnostic.as_ref().map(|row| format!("ARGUMENT ROLE REPAIR: {} misrouted progress proposal(s). The prior tool could not update TaskAnchor; inspect/load task.manage, then submit the same progress fields with the current base_anchor_revision. Do not add unrelated file or context fields. This is advisory only, not business failure or completion debt.", row.attempts)),
            anchor_revision: self.anchor_revision,
            workspace_revision: self.workspace_revision,
            checked_files: self
                .checked_files
                .iter()
                .filter(|row| row.freshness == ResourceFreshness::Fresh)
                .map(|row| format!("{}@{}", row.path, row.digest))
                .collect(),
            missing_files: self
                .checked_files
                .iter()
                .filter(|row| row.freshness == ResourceFreshness::Missing)
                .map(|row| row.path.clone())
                .collect(),
            verifications: self
                .current_verifications()
                .map(|row| {
                    let interval = row.observation_window_ms
                        .map_or_else(|| "unknown".into(), |(start, end)| format!("{start}..{end}"));
                    format!("{}:{} [source_world={} observed_ms={} scope=recipe_only running_version=unknown continuous_coverage=unknown]",
                        if row.ok { "ok" } else { "fail" }, row.summary, row.workspace_revision, interval)
                })
                .collect(),
            verification_status: Some(agent_contracts::VerificationProgressView {
                state: match self.validity() {
                    VerificationState::NotRun => agent_contracts::VerificationProgressState::NotRun,
                    VerificationState::Pending => {
                        agent_contracts::VerificationProgressState::Pending
                    }
                    VerificationState::Current => {
                        agent_contracts::VerificationProgressState::Current
                    }
                    VerificationState::Stale => agent_contracts::VerificationProgressState::Stale,
                    VerificationState::Failed => agent_contracts::VerificationProgressState::Failed,
                },
                current_exact_pass: self.trusted_verification_identity().is_some(),
            }),
            task_verification: None,
            failed_commands,
            completion_commit_failure: self.completion_commit_failure.as_ref().map(|failure| {
                format!(
                    "task.complete terminal commit failed (attempt {}): {}",
                    failure.attempts, failure.reason
                )
            }),
            completion_repair: None,
            operational_evidence: self.evidence_rows(),
            unresolved_blockers: self.obligation_warnings_for_working_set(working_set),
            stall_warning: self.stall_warning_for_working_set(working_set, failed_recipe, scope),
            frontier_warning: self.frontier_warning(),
            delivery_warning: self.delivery_warning_for_working_set(working_set, scope),
            completion_opportunity: None,
            // The task-aware settlement fact is filled by the actor only
            // when the projection switch is on and the joined label rises
            // to `SettledCandidate`; execution state never projects it.
            settlement: None,
            decision_budget: None,
        }
    }

    /// Projection for the model frame. Warnings describe the *current*
    /// convergence state, so every new model request must see them until a
    /// real frontier advance resets that state. The legacy emission flags are
    /// retained for checkpoint compatibility but are no longer consumed here.
    #[cfg(test)]
    pub(crate) fn view_emitting(&mut self) -> TaskProgressView {
        self.view()
    }

    /// 类型化证据行，最新在前、有界。只含 key + 结果 + world 版本；
    /// Resource 有效性附带 path@digest 身份。无任何正文。投影前先按
    /// currentness 谓词过滤——过期证据不渲染。
    pub(crate) fn current_evidence_rows(&self) -> impl Iterator<Item = &ExecutionEvidence> {
        self.evidence
            .iter()
            .filter(|row| self.evidence_is_current(row))
    }

    pub(crate) fn evidence_summary(row: &ExecutionEvidence) -> String {
        match &row.validity {
            EvidenceValidity::Resource { digest, .. } if !digest.is_empty() => {
                format!(
                    "{}@{}: {} @ world={}",
                    row.key, digest, row.outcome, row.observed_world_revision
                )
            }
            _ => format!(
                "{}: {} @ world={}",
                row.key, row.outcome, row.observed_world_revision
            ),
        }
    }

    fn evidence_rows(&self) -> Vec<String> {
        self.current_evidence_rows()
            .take(6)
            .map(Self::evidence_summary)
            .collect()
    }

    /// 收敛 advisory：连续 [`FRONTIER_ADVISORY_THRESHOLD`] 个动作无可证明
    /// 前沿推进即触发。软提示：模型仍自主选择下一步。BR3：未追踪观察
    /// 期未结束时，提示必须如实表达"覆盖未知"，不得把首次阅读新区域
    /// 描述成重复已知内容。
    pub(super) fn frontier_warning(&self) -> Option<String> {
        if self.convergence.actions_since_frontier_advance < FRONTIER_ADVISORY_THRESHOLD
            || self.convergence.recent_deltas.last() == Some(&FrontierDelta::ExploratoryEvidence)
        {
            return None;
        }
        let recent = self
            .convergence
            .recent_deltas
            .iter()
            .map(|delta| delta.token())
            .collect::<Vec<_>>()
            .join(",");
        let advice = if self.convergence.untracked_observations > 0 {
            format!(
                "{} read(s) reached regions the local coverage summary cannot represent (coverage untracked): the runtime cannot prove whether their content was new or already known.",
                self.convergence.untracked_observations
            )
        } else {
            "Re-reading known state or repeating outcomes does not move the task.".to_string()
        };
        Some(format!(
            "EXECUTION FRONTIER UNCHANGED: {} action(s) without a provable frontier advance (recent deltas: {}). {} If the result is still open, consider what else would explain it and choose a check that would distinguish the possibilities. Use its result to advance the task.",
            self.convergence.actions_since_frontier_advance, recent, advice
        ))
    }

    /// 交付停滞 advisory：连续 [`DELIVERY_ADVISORY_THRESHOLD`] 个动作没有
    /// 产物变更、通过的验证或义务解除即触发。只读知识更新（含反复读到被
    /// 外部控制器改写的外部反馈文件）推进知识前沿，但不解除这里，否则
    /// "又读到一份新的监控快照"会无限推后任务级停滞（审查 5.2/§7）。
    /// 软提示：模型仍自主选择下一步；它不是验收，也不是权限来源。
    #[cfg(test)]
    pub(super) fn delivery_warning(&self) -> Option<String> {
        self.delivery_warning_for_working_set(&[], None)
    }

    fn delivery_warning_for_working_set(
        &self,
        working_set: &[&str],
        scope: Option<&TaskVerificationView>,
    ) -> Option<String> {
        if self.convergence.actions_since_delivery_advance < DELIVERY_ADVISORY_THRESHOLD {
            return None;
        }
        let unresolved_count = self.scoped_failed_command_count(scope);
        if unresolved_count == 0
            && self.open_obligation_count() == 0
            && !self.verification.unknown_pending
            && !self.failed_commands.is_empty()
        {
            return None;
        }
        if unresolved_count == 0
            && self.open_obligation_count() == 0
            && !self.verification.failed_open
            && !self.verification.unknown_pending
            && self.last_evidence().is_none_or(|row| row.ok)
        {
            // Knowledge gathering and final readback do not advance the
            // artifact counter. That is not evidence of a failed condition,
            // or a reason to manufacture another mutation/verification.
            return Some(format!(
                "EXECUTION ACTIVITY: {} action(s) without an artifact change or host verification receipt. Reads, including feedback snapshots, may advance knowledge. An ordinary final can report results and gaps. This count cannot establish task acceptance.",
                self.convergence.actions_since_delivery_advance
            ));
        }
        let (failure, target) = if scope.is_some_and(|scope| !scope.criteria.is_empty()) {
            self.failed_commands
                .iter()
                .enumerate()
                .filter(|(_, row)| !self.settled_exploratory_recipe_failure(row, scope))
                .max_by_key(|(index, row)| (row.turn, *index))
                .map(|(_, row)| row)
                .map_or((None, ""), |row| (row.failure_class, row.target.as_str()))
        } else {
            (self.stall.failure, self.stall.target.as_str())
        };
        let target = if target.is_empty() {
            "unknown target"
        } else {
            target
        };
        let blocker = failure.map_or("none recorded", |class| class.as_str());
        Some(format!(
            "EXECUTION DELIVERY STALL: {} action(s) without artifact or acceptance progress (unresolved failed operations: {}, last blocker: {} on {}). New observations, including updated feedback files, only update knowledge. Select a task-relevant condition below, change its preconditions or artifact, then repeat its check. For unavailable prerequisites, follow their handling advice; do not repeat an unchanged unavailable check just to clear this advisory. This advice adds no task requirements or completion waivers. An unrelated exit0 is not recovery. If an effect outcome is unknown, preserve the recovery fence and report the uncertainty instead of replaying it.\n{}",
            self.convergence.actions_since_delivery_advance,
            unresolved_count,
            blocker,
            target,
            self.recovery_advice(working_set, scope)
        ))
    }

    /// Repeated failures can be interleaved with new reads, which reset the
    /// consecutive signature without fixing its condition. Preserve a small
    /// exact-operation incident count and project actionable routes from the
    /// unresolved ledger. JSON data has no command bodies or raw argv/path.
    fn recovery_advice(
        &self,
        working_set: &[&str],
        scope: Option<&TaskVerificationView>,
    ) -> String {
        let mut unresolved = self
            .failed_commands
            .iter()
            .enumerate()
            .filter(|(_, row)| !self.settled_exploratory_recipe_failure(row, scope))
            .collect::<Vec<_>>();
        // Keep the current task incident actionable even when an older
        // diagnostic has a higher repeat count. Use the other bounded slot
        // for repetition, and keep unavailable optional prerequisites below
        // task failures. Projection order never settles a failure.
        let related = |row: &FailedCommandFact| {
            failure_resource_is_in_working_set(row.domain, &row.scope_key, working_set)
        };
        let has_related = unresolved.iter().any(|(_, row)| related(row));
        let latest = unresolved
            .iter()
            .filter(|(_, row)| !row.git_repository_unavailable)
            .filter(|(_, row)| !has_related || related(row))
            .max_by_key(|(index, row)| (row.turn, *index))
            .or_else(|| {
                unresolved
                    .iter()
                    .max_by_key(|(index, row)| (row.turn, *index))
            })
            .map(|(index, _)| *index);
        unresolved.sort_unstable_by_key(|(index, row)| {
            (
                row.git_repository_unavailable,
                !related(row),
                Some(*index) != latest,
                std::cmp::Reverse((row.attempts.max(1), *index)),
            )
        });
        let mut rows = Vec::new();
        let mut prerequisites = Vec::new();
        // Share the existing two-row budget. A missing prerequisite is not
        // itself a task requirement, but its failure remains authoritative
        // evidence and still needs the matching success to be reconciled.
        for (_, row) in unresolved.into_iter().take(2) {
            let route = match row.failure_class {
                Some(ToolFailureClass::StaleRevision) => "read_current_revision_then_correct_edit",
                Some(ToolFailureClass::MissingProjectMarker) => {
                    "locate_expected_project_not_invent_marker"
                }
                Some(
                    ToolFailureClass::CommandUnavailable | ToolFailureClass::ShellDialectMismatch,
                ) => "correct_executable_or_shell_precondition",
                Some(ToolFailureClass::InvalidRequest | ToolFailureClass::SchemaMismatch) => {
                    "correct_arguments_from_tool_constraints"
                }
                Some(
                    ToolFailureClass::Timeout
                    | ToolFailureClass::Io
                    | ToolFailureClass::Cancellation,
                ) => "inspect_failure_and_effect_outcome_before_any_retry",
                _ => "inspect_bounded_failure_output_fix_cause_then_repeat_same_check",
            };
            let mut advice = serde_json::json!({
                "tool": bound_evidence_text(&row.tool_name),
                "working_set_related": related(row),
                "failure_class": row.failure_class.map(ToolFailureClass::as_str),
                "operation_identity": advisory_operation_id(row),
                "attempts": row.attempts.max(1),
                "repetition_observed": row.attempts >= STALL_THRESHOLD,
                "retry_condition": route,
                "requires_same_check_success": row.domain == ToolFailureDomain::NonDeterministic,
                "resolution_requirement": match row.domain {
                    ToolFailureDomain::NonDeterministic => "matching_trusted_success",
                    ToolFailureDomain::ExecutableResolution => "successful_launch_of_matching_candidate_family",
                    ToolFailureDomain::EditTarget => "current_resource_identity_or_rooted_verification",
                    ToolFailureDomain::ResourcePath | ToolFailureDomain::ProjectMarker => "matching_resource_observation_or_known_mutation",
                },
            });
            if let Some(reference) = &row.evidence_ref {
                advice["inspect_evidence"] = serde_json::json!({
                    "tool": "artifact.read",
                    "arguments": {"reference": reference},
                    "is_current_verification": false,
                });
            }
            if row.git_repository_unavailable {
                advice["retry_condition"] = serde_json::json!(
                    "inspect_source_with_fs_tools_or_correct_repository_environment"
                );
                advice["prerequisite"] = serde_json::json!("repository_unavailable");
                advice["retry_after"] = serde_json::json!("repository_environment_changed");
                advice["alternatives"] = serde_json::json!(["fs.list", "fs.read"]);
                advice["handling"] = serde_json::json!(
                    "use_source_tools_unless_history_is_required; otherwise_report_or_correct_repository; never_invent_a_repository"
                );
                advice["adds_task_requirement"] = serde_json::json!(false);
                prerequisites.push(advice);
            } else {
                rows.push(advice);
            }
        }
        let shown = rows.len() + prerequisites.len();
        let mut advice = serde_json::json!({
            "execution_recovery_advice": {
                "suggestion_only": true,
                "world_revision": self.workspace_revision,
                "unresolved_conditions": rows,
                "unavailable_prerequisites": prerequisites,
                "omitted_conditions": self.scoped_failed_command_count(scope).saturating_sub(shown),
                "if_no_condition_is_known": "reconcile_request_with_available_evidence_then_work_or_final",
                "unknown_effects": "do_not_replay_without_core_recovery_authority",
            }
        });
        // Detailed task-failure routes keep their two-row priority. Preserve
        // a compact prerequisite fact as well, so those routes cannot erase
        // a known unavailable optional tool from every later model decision.
        let missing: std::collections::BTreeSet<_> = self
            .failed_commands
            .iter()
            .filter(|row| row.git_repository_unavailable)
            .map(|row| row.tool_name.as_str())
            .collect();
        if !missing.is_empty() {
            advice["execution_recovery_advice"]["missing_optional_prerequisite_tools"] =
                serde_json::json!(missing.into_iter().take(2).collect::<Vec<_>>());
        }
        advice.to_string()
    }

    /// 有界的确定性停滞提示。两个检测器共用：同签名重复与跨目标同类
    /// 聚类，先触发者生效。仅建议，模型仍自主选择。
    #[cfg(test)]
    pub(super) fn stall_warning(&self) -> Option<String> {
        self.view().stall_warning
    }

    fn stall_warning_for_working_set(
        &self,
        working_set: &[&str],
        failed_recipe: Option<&super::RecipeFailureFollowUp>,
        scope: Option<&TaskVerificationView>,
    ) -> Option<String> {
        if let Some(warning) =
            failed_recipe.and_then(super::RecipeFailureFollowUp::repetition_warning)
        {
            return Some(warning);
        }
        if self.stall.consecutive_no_progress >= STALL_THRESHOLD
            && self.stall.failure.is_some()
            && !self.settled_exploratory_recipe_target(
                &self.stall.tool,
                self.stall.failure,
                &self.stall.target,
                scope,
            )
        {
            let target = if self.stall.target.is_empty() {
                "unknown target"
            } else {
                &self.stall.target
            };
            let failure = self
                .stall
                .failure
                .map(|class| class.as_str().to_string())
                .unwrap_or_else(|| "no failure class".into());
            return Some(format!(
                "EXECUTION STALL: {} on {} repeated {} time(s) without world progress (last failure: {}). Which assumption could explain the repeated result? Choose an observation that could overturn it, or change the failed condition and verify the outcome. For unavailable prerequisites, follow their handling advice; do not repeat an unchanged unavailable check just to clear this advisory.\n{}",
                self.stall.tool,
                target,
                self.stall.consecutive_no_progress,
                failure,
                self.recovery_advice(working_set, scope)
            ));
        }
        if self.stall.consecutive_no_progress > 0
            && let Some(failure) = self.failure_cluster.failure
            && self.failure_cluster.tried_targets.len() >= STALL_CLUSTER_DISTINCT_TARGETS as usize
            && !self.failure_cluster.tried_targets.iter().all(|target| {
                self.settled_exploratory_recipe_target(
                    &self.failure_cluster.tool,
                    Some(failure),
                    target,
                    scope,
                )
            })
        {
            return Some(format!(
                "EXECUTION STALL: {} hit {} across {} different targets in a row without world progress. Locate the actual target or correct the shared precondition before retrying the matching check. For unavailable prerequisites, follow their handling advice; do not repeat an unchanged unavailable check just to clear this advisory.\n{}",
                self.failure_cluster.tool,
                failure.as_str(),
                self.failure_cluster.tried_targets.len(),
                self.recovery_advice(working_set, scope)
            ));
        }
        // A real unresolved failure cluster above retains priority over a
        // later successful observation. Only the no-failure case uses the
        // neutral route; restored counters remain visible without inventing
        // a failed precondition.
        if self.stall.consecutive_no_progress >= STALL_THRESHOLD {
            return self.repeated_read_warning().or_else(|| Some(format!(
                "REPEATED OBSERVATION: {} actions without a recorded frontier advance. This count establishes neither a failed check nor task acceptance.",
                self.stall.consecutive_no_progress
            )));
        }
        self.repeated_read_warning()
    }

    fn read_only_recipe_witness_matches(
        &self,
        witness: ContentDigest,
        matches: impl Fn(&agent_contracts::VerificationRecipeProvenance) -> bool,
    ) -> bool {
        self.verifications.iter().any(|fact| {
            !fact.ok
                && fact.recipe_observation.as_ref().is_some_and(|observation| {
                    observation.read_only_failure_witness == Some(witness)
                })
                && fact.recipe_provenance.as_ref().is_some_and(&matches)
        })
    }

    fn settled_exploratory_recipe_failure(
        &self,
        row: &FailedCommandFact,
        scope: Option<&TaskVerificationView>,
    ) -> bool {
        let Some(scope) = scope.filter(|scope| !scope.criteria.is_empty()) else {
            return false;
        };
        row.tool_name == "verify.run"
            && row.native_completed_process
            && row.failure_class == Some(ToolFailureClass::ProcessExit)
            && row.domain == ToolFailureDomain::NonDeterministic
            && row.validation_scope.is_none()
            && row.native_observation_digest.is_some_and(|witness| {
                self.read_only_recipe_witness_matches(witness, |provenance| {
                    provenance.coverage_domain.as_ref().is_some_and(|domain| {
                        scope
                            .criteria
                            .iter()
                            .all(|criterion| criterion.domain != *domain)
                    })
                })
            })
    }

    fn scoped_failed_command_count(&self, scope: Option<&TaskVerificationView>) -> usize {
        self.unresolved_failed_command_count().saturating_sub(
            self.failed_commands
                .iter()
                .filter(|row| self.settled_exploratory_recipe_failure(row, scope))
                .count(),
        )
    }

    fn settled_exploratory_recipe_target(
        &self,
        tool: &str,
        failure: Option<ToolFailureClass>,
        target: &str,
        scope: Option<&TaskVerificationView>,
    ) -> bool {
        if tool != "verify.run"
            || failure != Some(ToolFailureClass::ProcessExit)
            || self.failure_overflow.omitted_failed_commands != 0
            || scope.is_none_or(|scope| scope.criteria.is_empty())
        {
            return false;
        }
        // The display target locates possible incidents. Their sealed
        // observation digest establishes the read-only recipe and scope.
        let target = bound_item(target);
        let mut incidents = self
            .failed_commands
            .iter()
            .filter(|row| row.tool_name == tool && row.target == target);
        let outside = |row: &FailedCommandFact| self.settled_exploratory_recipe_failure(row, scope);
        incidents.next().is_some_and(outside) && incidents.all(outside)
    }

    fn repeated_read_warning(&self) -> Option<String> {
        if self.stall.consecutive_no_progress == 0
            || self.convergence.actions_since_frontier_advance < STALL_THRESHOLD
        {
            return None;
        }
        let row = self
            .evidence
            .iter()
            .filter(|row| {
                row.repeated_observations >= STALL_THRESHOLD
                    && row.turn == self.last_turn
                    && self.evidence_is_current(row)
                    && (row.key.starts_with("fs.read:") || row.key.starts_with("artifact.read:"))
            })
            .max_by_key(|row| row.repeated_observations)?;
        let target = match &row.validity {
            EvidenceValidity::Resource { path, .. } => path.as_str(),
            _ => row.evidence_ref.as_deref().unwrap_or(&row.key),
        };
        let encoded = serde_json::to_string(target).unwrap();
        let identity = if encoded.chars().count() <= 180 {
            encoded
        } else {
            format!(
                "omitted_identity_sha256={}",
                ContentDigest::sha256_bytes(target.as_bytes())
            )
        };
        Some(format!(
            "READ REVISIT: {} proven duplicate version/range observations across intervening calls; current_body_guaranteed=false; target={identity}. Reuse visible evidence or fetch a missing range. If the cause is still open, consider a competing explanation and a check that could distinguish it. Recheck changed versions and requested evidence. Repetition does not establish acceptance.",
            row.repeated_observations,
        ))
    }

    /// 收敛记账：可证明推进的 delta 清空停滞签名、失败聚类、无推进
    /// 债务与未追踪观察计数；其余 delta 只推进入环形缓冲并累计债务。
    /// 逐签名停滞与跨目标聚类只在重复行为（NoProgress /
    /// RedundantEvidence / EvidenceReconfirmed）下累计，Unknown 失效
    /// 不冒充停滞也不清账。BR3：未追踪观察（本地覆盖摘要装不下、
    /// 无法完整比较）计入无推进债务，但不得冒充"重复行为"——它
    /// 既不证明推进、也不证明重复。
    pub(super) fn update_convergence(
        &mut self,
        identity: &OperationIdentity,
        failure: Option<ToolFailureClass>,
        delta: FrontierDelta,
        evidence: ObservationEvidence,
        progress: FrontierProgress,
    ) {
        self.push_delta(delta);
        let delivered = matches!(progress, FrontierProgress::Delivery);
        if delta.advances_frontier() {
            self.stall = StallState::default();
            self.failure_cluster = FailureCluster::default();
            self.convergence.actions_since_frontier_advance = 0;
            self.convergence.untracked_observations = 0;
            // A provable advance ends the advisory period: the next
            // non-advancing run emits its hints again.
            self.stall_advice_emitted = false;
            self.frontier_advice_emitted = false;
            // 知识前沿推进不等于交付推进：只有产物变更/验证通过/义务解除
            // 清零交付债，其余推进轮同样记一笔未交付。
            self.convergence.actions_since_delivery_advance = if delivered {
                0
            } else {
                self.convergence
                    .actions_since_delivery_advance
                    .saturating_add(1)
            };
            return;
        }
        self.convergence.actions_since_frontier_advance = self
            .convergence
            .actions_since_frontier_advance
            .saturating_add(1);
        self.convergence.actions_since_delivery_advance = self
            .convergence
            .actions_since_delivery_advance
            .saturating_add(1);
        // 失败聚类：任何带失败类别的非推进轮都累计——包括未知足迹的
        // 失败运行，换拼写的连击躲不开聚类。
        if let Some(class) = failure {
            if self.failure_cluster.tool == identity.tool_name
                && self.failure_cluster.failure == Some(class)
            {
                if !self
                    .failure_cluster
                    .tried_targets
                    .iter()
                    .any(|target| target == &identity.target)
                    && self.failure_cluster.tried_targets.len() < 8
                {
                    self.failure_cluster
                        .tried_targets
                        .push(identity.target.clone());
                }
            } else {
                self.failure_cluster = FailureCluster {
                    tool: identity.tool_name.clone(),
                    failure: Some(class),
                    tried_targets: vec![identity.target.clone()],
                };
            }
        }
        // 逐签名停滞只在重复行为（NoProgress / redundant/reconfirmed
        // evidence）下累计；无失败的未知失效只记债务，不冒充停滞。
        if !matches!(
            delta,
            FrontierDelta::NoProgress
                | FrontierDelta::RedundantEvidence
                | FrontierDelta::EvidenceReconfirmed
        ) {
            return;
        }
        // BR3: an untracked observation cannot be compared against what the
        // local summary did not retain, so it never accumulates the
        // repeated-behavior signature. Its no-progress debt was already
        // counted above.
        if matches!(evidence, ObservationEvidence::UntrackedNovelty) {
            return;
        }
        if self.stall.tool != identity.tool_name
            || self.stall.target != identity.target
            || self.stall.failure != failure
        {
            self.stall = StallState {
                consecutive_no_progress: 0,
                tool: identity.tool_name.clone(),
                target: identity.target.clone(),
                failure,
            };
        }
        self.stall.consecutive_no_progress = self.stall.consecutive_no_progress.saturating_add(1);
    }

    fn push_delta(&mut self, delta: FrontierDelta) {
        self.convergence.recent_deltas.push(delta);
        let excess = self
            .convergence
            .recent_deltas
            .len()
            .saturating_sub(MAX_RECENT_DELTAS);
        if excess > 0 {
            self.convergence.recent_deltas.drain(0..excess);
        }
    }

    /// World movement marks version-bound evidence non-current. Rows stay in
    /// the same bounded table as semantic fingerprints so an identical
    /// observation can repair currentness without laundering itself into
    /// new evidence. Prompt projection still hides every non-current row.
    pub(super) fn invalidate_stale_evidence(&mut self) -> u64 {
        // 失效与投影共用同一个 currentness 谓词；
        // 先物化事实表快照，避免借用冲突。
        let revision = self.workspace_revision;
        let last_turn = self.last_turn;
        let fresh: std::collections::HashMap<&str, &str> = self
            .checked_files
            .iter()
            .filter(|fact| fact.freshness == ResourceFreshness::Fresh)
            .map(|fact| (fact.path.as_str(), fact.digest.as_str()))
            .collect();
        let mut invalidated = 0u64;
        for row in &mut self.evidence {
            let binding_current = match &row.validity {
                EvidenceValidity::WorkspaceRevision(at) => *at == revision,
                EvidenceValidity::Resource { path, digest } => fresh
                    .get(path.as_str())
                    .is_some_and(|current| *current == digest),
                EvidenceValidity::Turn => row.turn != 0 && row.turn == last_turn,
            };
            if row.current && !binding_current {
                row.current = false;
                invalidated = invalidated.saturating_add(1);
            }
        }
        if invalidated > 0 {
            self.convergence.evidence_revision = self
                .convergence
                .evidence_revision
                .saturating_add(invalidated);
        }
        invalidated
    }

    /// "这条证据现在还能证明为真吗"——唯一裁决点。
    /// WorkspaceRevision 绑定当前世界版本；Resource 要求事实表存在
    /// 同 path@digest 的 Fresh 行；Turn 要求仍是当轮。
    pub(super) fn evidence_is_current(&self, row: &ExecutionEvidence) -> bool {
        if !row.current {
            return false;
        }
        match &row.validity {
            EvidenceValidity::WorkspaceRevision(at) => *at == self.workspace_revision,
            EvidenceValidity::Resource { path, digest } => {
                self.fact_for(path).is_some_and(|fact| {
                    fact.freshness == ResourceFreshness::Fresh && fact.digest == *digest
                })
            }
            EvidenceValidity::Turn => row.turn != 0 && row.turn == self.last_turn,
        }
    }

    /// Any admitted workspace mutation invalidates absence claims. This is
    /// intentionally conservative: a write to a parent or a generated file
    /// can make a previously speculative path exist. Rows are tiny and
    /// bounded, so invalidation is exact and event-visible.
    pub(super) fn invalidate_negative_facts_for_world_change(
        &mut self,
    ) -> Vec<NegativeFactTransition> {
        self.negative_facts
            .drain(..)
            .map(|fact| NegativeFactTransition {
                kind: NegativeFactEventKind::Invalidated,
                tool_name: fact.tool_name,
                target: fact.target,
                failure: fact.failure,
                workspace_revision: self.workspace_revision,
            })
            .collect()
    }

    /// Apply one trusted path observation to the negative-fact table.
    /// Returns whether this miss is speculative and therefore must *not* open
    /// a task obligation, plus body-free lifecycle transitions.
    pub(super) fn observe_negative_fact(
        &mut self,
        output: &ToolOutput,
        argument_digest: &str,
        turn: u64,
        attribution: Option<&RuntimeExecutionAttribution>,
    ) -> (bool, Vec<NegativeFactTransition>) {
        let Some(attribution) = attribution else {
            return (false, Vec::new());
        };
        let Some(target) = attribution.observation_target(output) else {
            return (false, Vec::new());
        };
        let mut transitions = Vec::new();
        if output.ok {
            if let Some(index) = self
                .negative_facts
                .iter()
                .position(|fact| fact.tool_name == output.tool_name && fact.target == target)
            {
                let fact = self.negative_facts.remove(index);
                transitions.push(NegativeFactTransition {
                    kind: NegativeFactEventKind::Resolved,
                    tool_name: fact.tool_name,
                    target: fact.target,
                    failure: fact.failure,
                    workspace_revision: self.workspace_revision,
                });
            }
            return (false, transitions);
        }
        if output.failure_class() != Some(ToolFailureClass::PathNotFound) {
            return (false, transitions);
        }
        if attribution.target_is_rooted(&target) {
            if let Some(index) = self
                .negative_facts
                .iter()
                .position(|fact| fact.tool_name == output.tool_name && fact.target == target)
            {
                let fact = self.negative_facts.remove(index);
                transitions.push(NegativeFactTransition {
                    kind: NegativeFactEventKind::Promoted,
                    tool_name: fact.tool_name,
                    target: fact.target,
                    failure: fact.failure,
                    workspace_revision: self.workspace_revision,
                });
            }
            return (false, transitions);
        }

        let argument_digest = bound_item(argument_digest);
        if let Some(existing) = self
            .negative_facts
            .iter_mut()
            .find(|fact| fact.tool_name == output.tool_name && fact.target == target)
        {
            existing.argument_digest = argument_digest;
            existing.workspace_revision = self.workspace_revision;
            existing.turn = turn;
            return (true, transitions);
        }
        self.negative_facts.push(NegativeExecutionFact {
            tool_name: bound_item(&output.tool_name),
            target: target.clone(),
            argument_digest,
            failure: ToolFailureClass::PathNotFound,
            workspace_revision: self.workspace_revision,
            turn,
        });
        transitions.push(NegativeFactTransition {
            kind: NegativeFactEventKind::Recorded,
            tool_name: bound_item(&output.tool_name),
            target,
            failure: ToolFailureClass::PathNotFound,
            workspace_revision: self.workspace_revision,
        });
        (true, transitions)
    }

    /// Remember an exact trusted verifier for this task anchor. Producer
    /// metadata cannot reach this path; only pre-dispatch attribution can.
    pub(super) fn record_verification_source(
        &mut self,
        tool_name: &str,
        argument_digest: &str,
        attribution: Option<&RuntimeExecutionAttribution>,
    ) {
        if !attribution.is_some_and(RuntimeExecutionAttribution::reusable_verification) {
            return;
        }
        let tool_name = bound_item(tool_name);
        let argument_digest = bound_item(argument_digest);
        self.verification_sources
            .retain(|source| source.tool_name != tool_name);
        self.verification_sources.push(VerificationSourceLease {
            tool_name,
            argument_digest,
            anchor_revision: self.verification.spec_revision,
        });
    }

    /// lineage：由 typed 失效事实登记/累计义务。同 scope 的
    /// 行是同一个 blocker 的同一血统——同指纹累计 epoch 内尝试，异
    /// 指纹推进 epoch（PreconditionChanged ≠ Resolved）；不同 scope
    /// 是不同 blocker，互不取代。只有失败输出才开义务。
    pub(super) fn record_obligation(
        &mut self,
        output: &ToolOutput,
        identity: &OperationIdentity,
        speculative_negative: bool,
        events: &mut Vec<agent_contracts::ExecutionObligationEvent>,
    ) {
        if output.ok
            || speculative_negative
            || (output.may_mutate_workspace()
                && output
                    .failure_class()
                    .is_some_and(|class| class.proves_no_effect()))
        {
            // Keep instruction-only refusals as incidents in the result and
            // negative facts, consistently with push_failure. They neither
            // open completion debt nor manufacture a later Resolved event
            // when an unchanged file is read.
            return;
        }
        let Some(blocker) = failure_blocker_identity(output) else {
            return;
        };
        let FailureBlockerIdentity {
            domain,
            scope_key,
            precondition: fingerprint,
        } = blocker;
        let target = bound_evidence_text(&identity.target);
        if let Some(row) = self
            .obligations
            .iter_mut()
            .find(|row| row.domain == domain && row.scope_key == scope_key)
        {
            let kind = if row.precondition == fingerprint {
                row.attempts = row.attempts.saturating_add(1);
                agent_contracts::ObligationEventKind::Attempted
            } else {
                // 前置变化：epoch 推进、本 epoch 失败计数从这次失败起算；
                // 血统与累计账目保持——Runtime 不会忘掉这个方向浪费过多少次。
                row.epoch = row.epoch.saturating_add(1);
                row.precondition = fingerprint.clone();
                row.attempts = 1;
                agent_contracts::ObligationEventKind::PreconditionChanged
            };
            row.total_attempts = row.total_attempts.saturating_add(1);
            if !row.tried_targets.iter().any(|t| t == &target)
                && row.tried_targets.len() < MAX_OBLIGATION_TARGETS
            {
                row.tried_targets.push(target);
            }
            events.push(agent_contracts::ExecutionObligationEvent {
                kind,
                domain,
                scope_digest: scope_key,
                epoch: row.epoch,
                attempts_in_epoch: row.attempts,
                total_attempts: row.total_attempts,
            });
            return;
        }
        if self.obligations.len() >= MAX_OBLIGATIONS {
            if self.failure_overflow.is_empty() {
                self.failure_overflow.directive_revision = self.directive_revision;
            }
            self.failure_overflow.omitted_obligations =
                self.failure_overflow.omitted_obligations.saturating_add(1);
            // The obligation hot set and the recent incident working set
            // may omit different identities. Report this obligation here;
            // cap separately reports the incident that leaves its hot set.
            events.push(agent_contracts::ExecutionObligationEvent {
                kind: agent_contracts::ObligationEventKind::Overflowed,
                domain,
                scope_digest: scope_key,
                epoch: 0,
                attempts_in_epoch: 0,
                total_attempts: 1,
            });
            return;
        }
        self.obligations.push(ExecutionObligation {
            domain,
            scope_key,
            precondition: fingerprint.clone(),
            attempts: 1,
            epoch: 1,
            total_attempts: 1,
            tried_targets: vec![target],
            opened_at_evidence_revision: self.convergence.evidence_revision,
            source_tool_name: bound_evidence_text(&output.tool_name),
        });
        let row = self.obligations.last().expect("just pushed");
        events.push(agent_contracts::ExecutionObligationEvent {
            kind: agent_contracts::ObligationEventKind::Opened,
            domain,
            scope_digest: row.scope_key.clone(),
            epoch: row.epoch,
            attempts_in_epoch: row.attempts,
            total_attempts: row.total_attempts,
        });
    }

    /// Resolve both the live obligation ledger and its failed-command
    /// projection with one blocker-specific predicate. ExecutableResolution
    /// requires a successful launch in the exact normalized candidate-family
    /// scope. The fingerprint may move when installing that executable; the
    /// matched launch itself is the proof. EditTarget 以新
    /// digest 落地，或被明确覆盖同一 rooted resource 的可信当前验证
    /// supersede；ResourcePath 被 Known mutation 触碰或出现 Fresh 事实、
    /// ProjectMarker 被触碰——这些本身就是 blocker 消失的证明。验证只能
    /// 来自调用方传入的可信 pre-dispatch attribution，不能由 ToolOutput
    /// metadata 自行声明。
    pub(super) fn resolve_failure_blockers(
        &mut self,
        output: &ToolOutput,
        attribution: Option<&RuntimeExecutionAttribution>,
        events: &mut Vec<agent_contracts::ExecutionObligationEvent>,
    ) {
        let launch_ok = output.ok && is_command_tool(&output.tool_name);
        let launch_scope = if launch_ok {
            output
                .metadata
                .get("resolution_scope_key")
                .and_then(|value| value.as_str())
                .map(bound_evidence_text)
                .unwrap_or_default()
        } else {
            String::new()
        };
        let mutated_paths: Vec<String> = match output.mutation_footprint() {
            agent_contracts::MutationFootprint::Known(_) if output.ok => output
                .resource_touches()
                .into_iter()
                .map(|touch| touch.path)
                .collect(),
            _ => Vec::new(),
        };
        // Only the current successful output proves a resource observation
        // happened after the blocker. Consulting every historical Fresh row
        // would let an unrelated later success resolve a failure from an old
        // cached fact merely because that fact was still resident.
        let successful_touches = if output.ok {
            output.resource_touches()
        } else {
            Vec::new()
        };
        let observed_resources = successful_touches
            .iter()
            .map(|touch| {
                (
                    touch.path.as_str(),
                    touch.revision.as_deref().unwrap_or_default(),
                )
            })
            .collect();
        let verified_resources = if output.ok
            && attribution.is_some_and(RuntimeExecutionAttribution::reusable_verification)
        {
            attribution
                .map(|value| value.rooted_targets.as_slice())
                .unwrap_or_default()
        } else {
            &[]
        };
        let evidence = FailureResolutionEvidence {
            observation_ok: output.ok,
            incoming_failure: if output.ok {
                None
            } else {
                failure_blocker_identity(output)
            },
            launch_ok,
            launch_scope,
            mutated_paths,
            observed_resources,
            verified_resources,
        };

        let mut kept = Vec::with_capacity(self.obligations.len());
        for row in self.obligations.drain(..) {
            match failure_resolution(row.domain, &row.scope_key, &row.precondition, &evidence) {
                FailureResolution::Keep => kept.push(row),
                FailureResolution::Resolve => {
                    let total = row.effective_total();
                    events.push(agent_contracts::ExecutionObligationEvent {
                        kind: agent_contracts::ObligationEventKind::Resolved,
                        domain: row.domain,
                        scope_digest: row.scope_key,
                        epoch: row.epoch,
                        attempts_in_epoch: row.attempts,
                        total_attempts: total,
                    });
                }
            }
        }
        self.obligations = kept;

        let mut unresolved = Vec::with_capacity(self.failed_commands.len());
        for row in self.failed_commands.drain(..) {
            match failure_resolution(row.domain, &row.scope_key, &row.precondition, &evidence) {
                FailureResolution::Keep => unresolved.push(row),
                FailureResolution::Resolve => {}
            }
        }
        self.failed_commands = unresolved;
    }

    /// 有界的逐义务警告行（≤2 条）：与全局 advisory 正交，模型仍自主
    /// 选择解法，但"换名字再猜"不再能靠无关进展隐藏。
    fn obligation_warnings_for_working_set(&self, working_set: &[&str]) -> Vec<String> {
        let reserve_overflow = usize::from(self.failure_overflow.omitted_obligations > 0);
        let mut obligations = self.obligations.iter().enumerate().collect::<Vec<_>>();
        obligations.sort_by_key(|(index, row)| {
            (
                !failure_resource_is_in_working_set(row.domain, &row.scope_key, working_set),
                *index,
            )
        });
        let mut warnings: Vec<String> = obligations
            .into_iter()
            .map(|(_, row)| row)
            .take(2usize.saturating_sub(reserve_overflow))
            .map(|row| {
                format!(
                    "UNRESOLVED BLOCKER [{}] epoch={} attempts={} total={} targets={:?} precondition={} — change the preconditions (build/install/create the target), not more identical guesses",
                    row.domain.as_str(),
                    row.epoch,
                    row.attempts,
                    row.effective_total(),
                    row.tried_targets,
                    row.precondition
                )
            })
            .collect();
        if self.failure_overflow.omitted_obligations > 0 {
            warnings.push(format!(
                "UNRESOLVED BLOCKER OVERFLOW omitted={} opened_directive_epoch={} — exact identities remain in durable events; completion stays blocked unless an operator explicitly overrides it or starts a new task",
                self.failure_overflow.omitted_obligations,
                self.failure_overflow.directive_revision
            ));
        }
        warnings
    }

    /// Store successful observations in the bounded evidence table. A novel
    /// row advances the task frontier only when the current directive has no
    /// exact root yet or trusted Runtime attribution binds the observation to
    /// one; storage and task progress are deliberately separate. Key rules:
    /// - `git.status` / `git.diff` / `git.log`：key=工具名，
    ///   validity=`WorkspaceRevision(当前)`；
    /// - 其他带 path 的成功读：key=`工具:path`，
    ///   validity=`Resource{path,digest}`；
    /// - 成功命令运行（未知足迹）：key=`工具:参数摘要`，
    ///   validity=`WorkspaceRevision(当前)`。
    ///
    /// 同 key 同结果 digest 同参数：current 时是重复，dormant 时只是
    /// reconfirmation；只有语义结果或 coverage/参数改变才是新证据。
    pub(super) fn record_observation_evidence(
        &mut self,
        output: &ToolOutput,
        turn: u64,
        argument_digest: &str,
    ) -> ObservationEvidence {
        let target = output.operation_target().unwrap_or("").to_string();
        let is_git_read = matches!(
            output.tool_name.as_str(),
            "git.status" | "git.diff" | "git.log"
        );
        let touches = output.resource_touches();
        let sealed_artifact = (output.tool_name == "artifact.read"
            && output.native_execution_facts().is_some()
            && !argument_digest.is_empty()
            && !output.model_content.is_empty())
        .then_some(output.artifact_ref.as_deref())
        .flatten()
        .filter(|reference| ArtifactLocator::parse_sealed(reference).is_ok());
        let (key, validity) = if let Some(reference) = sealed_artifact {
            // The native reader checked the sealed locator and bytes. Keep
            // each exact page identity in the existing bounded evidence set;
            // neither a mutable draft nor arbitrary display text qualifies.
            let identity = format!("{reference}\0{argument_digest}");
            (
                format!(
                    "artifact.read:{}",
                    ContentDigest::sha256_bytes(identity.as_bytes())
                ),
                EvidenceValidity::Turn,
            )
        } else if is_git_read {
            (
                output.tool_name.clone(),
                EvidenceValidity::WorkspaceRevision(self.workspace_revision),
            )
        } else if let Some(touch) = touches.first() {
            let digest = touch.revision.clone().unwrap_or_default();
            (
                format!("{}:{}", output.tool_name, bound_item(&touch.path)),
                EvidenceValidity::Resource {
                    path: touch.path.clone(),
                    digest,
                },
            )
        } else if is_command_tool(&output.tool_name) && !target.is_empty() {
            (
                format!("{}:{}", output.tool_name, bound_item(&target)),
                EvidenceValidity::WorkspaceRevision(self.workspace_revision),
            )
        } else {
            return ObservationEvidence::None;
        };
        let outcome = bound_evidence_text(output.summary.trim());
        let outcome_digest = if sealed_artifact.is_some() {
            // A sealed whole-file digest does not prove that two bounded
            // reads exposed the same page. A changed output budget can reveal
            // more bytes for identical arguments; count only identical text.
            ContentDigest::sha256_bytes(output.model_content.as_bytes()).to_string()
        } else {
            observation_outcome_digest(output)
        };
        // Runtime 传入的真 ArgumentDigest（OperationCompletion 计算）；
        // 空串时退化为参数摘要，保持旧轨迹可用。
        let argument_digest = if argument_digest.is_empty() {
            bound_evidence_text(&target)
        } else {
            bound_evidence_text(argument_digest)
        };
        let coverage = observation_coverage_window(output, touches.first());
        if let Some(index) = self.evidence.iter().position(|row| row.key == key) {
            let existing = &mut self.evidence[index];
            let same_semantic = !existing.outcome_digest.is_empty()
                && existing.outcome_digest == outcome_digest
                && existing.argument_digest == argument_digest;
            let same_validity = existing.validity == validity;
            let coverage_known = coverage
                .as_ref()
                .is_some_and(|window| evidence_coverage_covers(&existing.coverage, window));
            // BR3: a not-covered window is only comparable while the bounded
            // ledger can represent it. Plain merge first; once the ledger is
            // full, a legal in-place coalescing (adjacent/overlapping windows
            // of one identity merge into their identical union) may still
            // represent the window without growing the set. Only when even
            // that fails is the observation untracked: the local summary ran
            // out of capacity, which is "cannot fully compare", never
            // "proven repeated".
            let mut coverage_untracked = false;
            let coverage_advanced = same_validity
                && !coverage_known
                && coverage.as_ref().is_some_and(|window| {
                    if merge_evidence_coverage(&mut existing.coverage, window) {
                        true
                    } else {
                        let consolidated =
                            consolidate_evidence_coverage(&mut existing.coverage, window);
                        coverage_untracked = !consolidated;
                        consolidated
                    }
                });
            // For ranged fs.read rows, the trusted path@revision plus the
            // already-covered interval is the semantic identity. Different
            // body digests are expected for disjoint windows and must not
            // make an A→B→A→B loop look like progress. Ledger saturation is
            // deliberately NOT part of this identity: exhausted local
            // capacity is not evidence about the world.
            let equivalent_observation = same_semantic || coverage_known;
            if same_validity
                && (coverage_known || sealed_artifact.is_some() && same_semantic)
                && !coverage_advanced
                && !coverage_untracked
            {
                existing.repeated_observations = existing.repeated_observations.saturating_add(1);
            } else {
                existing.repeated_observations = 0;
            }
            if equivalent_observation && existing.current && same_validity && !coverage_advanced {
                existing.turn = turn;
                // Access recency keeps a hot read cycle from being evicted
                // simply because its first observation was old. No cap grows.
                self.evidence[..=index].rotate_right(1);
                return ObservationEvidence::Repeated;
            }
            let reconfirmed = equivalent_observation && !existing.current && !coverage_advanced;
            existing.outcome = outcome;
            existing.outcome_digest = outcome_digest;
            existing.observed_world_revision = self.workspace_revision;
            existing.validity = validity;
            existing.argument_digest = argument_digest;
            if !same_validity {
                existing.coverage.clear();
                if let Some(window) = coverage.as_ref() {
                    existing.coverage.push(window.clone());
                }
            }
            existing.current = true;
            existing.turn = turn;
            existing.evidence_ref = output.artifact_ref.clone();
            self.evidence[..=index].rotate_right(1);
            self.bump_evidence_revision();
            if coverage_untracked {
                self.convergence.untracked_observations =
                    self.convergence.untracked_observations.saturating_add(1);
                return ObservationEvidence::UntrackedNovelty;
            }
            return if reconfirmed {
                ObservationEvidence::Reconfirmed
            } else {
                ObservationEvidence::Advanced
            };
        }
        self.evidence.insert(
            0,
            ExecutionEvidence {
                key,
                outcome,
                observed_world_revision: self.workspace_revision,
                validity,
                argument_digest,
                outcome_digest,
                repeated_observations: 0,
                current: true,
                turn,
                evidence_ref: output.artifact_ref.clone(),
                coverage: coverage.into_iter().collect(),
            },
        );
        if self.evidence.len() > MAX_EVIDENCE_ROWS {
            self.evidence.truncate(MAX_EVIDENCE_ROWS);
        }
        self.bump_evidence_revision();
        ObservationEvidence::Advanced
    }

    fn bump_evidence_revision(&mut self) {
        self.convergence.evidence_revision = self.convergence.evidence_revision.saturating_add(1);
    }

    pub(super) fn mark_facts_needs_revalidation(&mut self) {
        for fact in &mut self.checked_files {
            if fact.freshness != ResourceFreshness::Missing {
                fact.freshness = ResourceFreshness::NeedsRevalidation;
            }
        }
    }

    pub(crate) fn task_wrote(&self, path: &str, revision: &str) -> bool {
        self.task_written_versions
            .iter()
            .any(|key| key.path == path && key.revision.as_deref() == Some(revision))
    }

    pub(crate) fn remember_task_write(&mut self, output: &ToolOutput) {
        if !output.ok
            || !matches!(
                output.tool_name.as_str(),
                "fs.write" | "edit.replace" | "edit.append" | "edit.json" | "edit.patch"
            )
        {
            return;
        }
        let Some(facts) = output.native_execution_facts() else {
            return;
        };
        if facts.may_mutate_workspace() != Some(true) {
            return;
        }
        for touch in facts.resource_touches() {
            let key = ResourceKey {
                path: touch.path.clone(),
                revision: touch.revision.clone(),
            };
            if valid_written_version(&key) {
                self.task_written_versions.retain(|old| old != &key);
                self.task_written_versions.insert(0, key);
                self.task_written_versions.truncate(MAX_RESUME_FILES);
                self.document_origins
                    .retain(|row| self.task_written_versions.contains(&row.document));
            }
        }
    }

    /// Upsert one resource fact while keeping semantic change orthogonal to
    /// currentness repair.
    pub(super) fn upsert_file(
        &mut self,
        path: &str,
        digest: String,
        turn: u64,
        provenance: ResourceProvenance,
        kind: ResourceFactKind,
    ) -> ResourceObservation {
        let path = bound_item(path);
        let digest = bound_item(&digest);
        let digest_changed = self.checked_files.iter().any(|row| {
            row.path == path && !row.digest.is_empty() && !digest.is_empty() && row.digest != digest
        });
        if digest_changed {
            self.mark_source_changed(&path);
        }
        if let Some(existing) = self.checked_files.iter_mut().find(|row| row.path == path) {
            let semantic_changed = digest_changed || existing.digest != digest;
            let currentness_repaired =
                !semantic_changed && existing.freshness != ResourceFreshness::Fresh;
            existing.digest = digest;
            existing.turn = turn;
            existing.freshness = ResourceFreshness::Fresh;
            existing.provenance = provenance;
            existing.kind = kind;
            return if semantic_changed {
                ResourceObservation::Advanced
            } else if currentness_repaired {
                ResourceObservation::Reconfirmed
            } else {
                ResourceObservation::None
            };
        }
        self.checked_files.push(ResourceFact {
            path,
            digest,
            freshness: ResourceFreshness::Fresh,
            turn,
            provenance,
            kind,
        });
        ResourceObservation::Advanced
    }

    pub(super) fn push_failure(
        &mut self,
        output: &ToolOutput,
        identity: &OperationIdentity,
        summary: String,
        turn: u64,
    ) {
        let blocker = failure_blocker_identity(output);
        // Updating the same unresolved incident must not evict its original
        // bounded native witness, even if semantic defaults change raw JSON.
        let retained_witness = self
            .repair_observation()
            .map(super::repair::observation_digest)
            .filter(|digest| {
                self.failed_commands.iter().any(|row| {
                    same_operation(row, identity) && row.native_observation_digest == Some(*digest)
                })
            });
        let attempts = if !identity.session_instance_key.is_empty() {
            let (total, same_instance) = self
                .failed_commands
                .iter()
                .filter(|row| same_failure_slot(row, identity, blocker.as_ref()))
                .fold((0u32, false), |(total, same), row| {
                    (
                        total.saturating_add(row.attempts.max(1)),
                        same || row.session_instance_key == identity.session_instance_key,
                    )
                });
            total.saturating_add(u32::from(!same_instance)).max(1)
        } else {
            self.failed_commands
                .iter()
                .find(|row| same_failure_slot(row, identity, blocker.as_ref()))
                .filter(|row| {
                    row.failure_class == output.failure_class()
                        && blocker
                            .as_ref()
                            .is_none_or(|incoming| row.precondition == incoming.precondition)
                })
                .map_or(1, |row| row.attempts.max(1).saturating_add(1))
        };
        self.failed_commands
            .retain(|row| !same_failure_slot(row, identity, blocker.as_ref()));
        let blocker = blocker.unwrap_or(FailureBlockerIdentity {
            domain: ToolFailureDomain::NonDeterministic,
            scope_key: String::new(),
            precondition: String::new(),
        });
        self.failed_commands.push(FailedCommandFact {
            tool_name: bound_item(&identity.tool_name),
            native_completed_process: output.native_execution_facts().is_some_and(|facts| {
                facts.process_outcome().is_some_and(|process| {
                    process.state == agent_contracts::ExecutionProcessState::Exited
                        && process.exit_code.is_some_and(|code| code != 0)
                        && process.success == Some(false)
                        && !process.output_pending
                })
            }),
            failure_class: output.failure_class(),
            attempts,
            git_repository_unavailable: matches!(
                output.tool_name.as_str(),
                "git.status" | "git.diff"
            ) && output.failure_class()
                == Some(ToolFailureClass::ProcessExit)
                && output.metadata["git_precondition"]["kind"] == "repository_unavailable"
                && output.metadata["git_precondition"]["evidence"] == "host_git_rev_parse_c_locale",
            target: bound_item(&identity.target),
            argument_digest: bound_item(&identity.argument_digest),
            outcome_equivalence_key: bound_item(&identity.outcome_equivalence_key),
            session_instance_key: identity.session_instance_key.clone(),
            session_settled: identity.session_settled,
            validation_scope: identity.validation_scope.clone(),
            native_observation_digest: retained_witness.or_else(|| {
                self.validation_observations
                    .iter()
                    .find(|row| row.call_id == output.call_id)
                    .map(super::repair::observation_digest)
            }),
            domain: blocker.domain,
            scope_key: blocker.scope_key,
            precondition: blocker.precondition,
            summary: bound_item(&summary),
            turn,
            evidence_ref: output
                .artifact_ref
                .as_ref()
                .filter(|reference| ArtifactLocator::parse_sealed(reference).is_ok())
                .cloned(),
        });
    }

    pub(super) fn push_verification(
        &mut self,
        output: &ToolOutput,
        argument_digest: &str,
        attribution: Option<&RuntimeExecutionAttribution>,
        turn: u64,
    ) -> Option<VerificationPassTransition> {
        if output.tool_name == "verify.run"
            && let Some(facts) = output.native_execution_facts()
            && let Some(probe) = facts.verification_probe()
            && probe.recipe_id == "node.compare"
            && let Some(source) = facts.verification_source_digest()
            && facts.invocation().is_some_and(|i| {
                i.identity.call_id == output.call_id && i.identity.tool_name == output.tool_name
            })
            && facts.process_outcome().is_some_and(|p| {
                p.state == agent_contracts::ExecutionProcessState::Exited
                    && !p.output_pending
                    && p.success == Some(output.ok)
            })
            && !facts.comparison_cases().is_empty()
            && facts.comparison_cases().len() <= agent_contracts::MAX_COMPARISON_CASES
        {
            let history = self.comparisons.get_or_insert_with(Default::default);
            for case in facts.comparison_cases() {
                history.record(agent_contracts::ComparisonObservation {
                    case: case.clone(),
                    operation_id: facts.invocation().map(|i| i.identity.operation_id),
                    directive_revision: self.directive_revision,
                    recipe: probe.clone(),
                    workspace_revision: self.workspace_revision,
                    source,
                    baseline: if case.mode == "change" {
                        None
                    } else {
                        facts.comparison_baseline()
                    },
                    call_id: output.call_id.clone(),
                    artifact: output.artifact_ref.clone(),
                    reassessed_by: None,
                    previous_failure: None,
                });
            }
        }
        let verification_identity = attribution
            .and_then(RuntimeExecutionAttribution::exact_verification_identity)
            .map(bound_item)
            .unwrap_or_default();
        let source_tool_name = if verification_identity.is_empty() {
            String::new()
        } else {
            bound_item(&output.tool_name)
        };
        let argument_digest = if verification_identity.is_empty() {
            String::new()
        } else {
            bound_item(argument_digest)
        };
        // Store the verification basis, not the whole anchor revision, so
        // progress-only CAS does not invalidate a Current verifier.
        let basis = self.verification.spec_revision;
        let recipe_observation = if output.tool_name == "verify.run"
            && attribution.is_some_and(RuntimeExecutionAttribution::reusable_verification)
        {
            output.native_execution_facts().and_then(|facts| {
                let probe = facts.verification_probe()?.clone();
                facts.observation_window_ms()?;
                if output.metadata["executed"] == false {
                    return None;
                }
                let suite = agent_contracts::SuiteEvidence::for_recipe(
                    &probe.recipe_id,
                    &probe.recipe_revision,
                    &output.model_content,
                );
                let no_executed_tests = suite
                    .reported_counts
                    .is_some_and(|counts| counts.executed == 0);
                let exited = facts.process_outcome().is_some_and(|process| {
                    process.state == agent_contracts::ExecutionProcessState::Exited
                        && !process.output_pending
                        && process.exit_code.is_some_and(|code| {
                            process.success == Some(code == 0)
                                && ((code == 0) == output.ok || (no_executed_tests && !output.ok))
                        })
                });
                let read_only_failure_witness = if exited
                    && !output.ok
                    && facts.may_mutate_workspace() == Some(false)
                    && output.failure_class() == Some(ToolFailureClass::ProcessExit)
                {
                    self.validation_observations
                        .iter()
                        .rev()
                        .find(|row| row.call_id == output.call_id)
                        .map(super::repair::observation_digest)
                } else {
                    None
                };
                let comparable_failure_exit = if read_only_failure_witness.is_some()
                    && !verification_identity.is_empty()
                    && output.metadata["artifact_truncated"] == false
                    && output.metadata["pipes_drained"] == true
                    && output
                        .artifact_ref
                        .as_deref()
                        .and_then(process_capture_digest)
                        .is_some()
                {
                    facts.process_outcome()?.exit_code
                } else {
                    None
                };
                let failure_excerpt = comparable_failure_exit.and_then(|_| {
                    let text = output
                        .model_content
                        .split("\n\nFull output:")
                        .next()?
                        .trim();
                    (!text.is_empty())
                        .then(|| text.chars().take(MAX_FAILED_RECIPE_EXCERPT_CHARS).collect())
                });
                let mut row = VerificationRecipeObservation {
                    reported_counts: suite.reported_counts,
                    reported_selection: suite.reported_selection,
                    procedural_receipt: None,
                    probe,
                    purpose: facts.verification_purpose().map(str::to_string),
                    exited,
                    source_read_only: facts.may_mutate_workspace() == Some(false),
                    source_digest: facts.verification_source_digest(),
                    source_scope: facts.verification_source_scope(),
                    source_changed: false,
                    source_unconfirmed: false,
                    read_only_failure_witness,
                    comparable_failure_exit,
                    failure_excerpt,
                };
                if row.exited
                    && row.source_digest.is_some()
                    && row.has_conclusive_counts()
                    && output.metadata["pipes_drained"] == true
                    && output.metadata["artifact_truncated"] == false
                    && let Some(identity) = facts.invocation().map(|call| &call.identity)
                    && let Some(capture) = output
                        .artifact_ref
                        .as_deref()
                        .and_then(|reference| ArtifactLocator::parse_sealed(reference).ok())
                    && let Some(exit_code) = facts
                        .process_outcome()
                        .and_then(|process| process.exit_code)
                    && capture.owner() == "process"
                    && capture.run_id() == identity.run_id
                    && identity.tool_name == output.tool_name
                    && identity.call_id == output.call_id
                    && identity.task_id.is_some()
                    && identity.argument_digest
                        == agent_contracts::ArgumentDigest::from_json(
                            &serde_json::json!({"recipe_id": row.probe.recipe_id}),
                        )
                    && output.ok == (exit_code == 0)
                {
                    row.procedural_receipt = Some(ProceduralVerificationReceipt {
                        turn_id: identity.turn_id,
                        exit_code,
                    });
                }
                row.is_valid().then(|| Box::new(row))
            })
        } else {
            None
        };
        self.verifications.push(VerificationFact {
            summary: bound_item(&output.summary),
            ok: output.ok,
            turn,
            anchor_revision: basis,
            workspace_revision: self.workspace_revision,
            source_tool_name: source_tool_name.clone(),
            argument_digest: argument_digest.clone(),
            verification_identity: verification_identity.clone(),
            directive_revision: self.directive_revision,
            evidence_ref: output.artifact_ref.as_ref().map(|value| bound_item(value)),
            observation_window_ms: output
                .native_execution_facts()
                .and_then(|facts| facts.observation_window_ms()),
            recipe_provenance: attribution
                .and_then(|attribution| attribution.host.verification_recipe.clone()),
            recipe_observation,
        });
        (output.ok && !verification_identity.is_empty()).then_some(VerificationPassTransition {
            kind: VerificationPassEventKind::Recorded,
            tool_name: source_tool_name,
            argument_digest,
            verification_identity,
            anchor_revision: basis,
            directive_revision: self.directive_revision,
            workspace_revision: self.workspace_revision,
        })
    }

    pub(super) fn cap(&mut self, events: &mut Vec<agent_contracts::ExecutionObligationEvent>) {
        if self.checked_files.len() > MAX_RESUME_FILES {
            let drop = self.checked_files.len() - MAX_RESUME_FILES;
            self.checked_files.drain(0..drop);
        }
        if self.verifications.len() > MAX_VERIFICATION_FACTS {
            // W05: acceptance receipts resolve against the exact retained
            // PASS fact they name (`acceptance_receipt_fact` looks it up by
            // verifier identity). Draining the oldest rows first let a
            // repeated same-domain verification evict another domain's
            // only proof — a legal multi-domain task could then never
            // cover its criteria. Keep the latest fact per distinct
            // verifier identity, fill the remaining slots by recency, and
            // stay at the same bounded cap. A native recipe's latest result
            // also supersedes a prior result of that recipe across identities.
            fn key(fact: &VerificationFact) -> Option<(bool, &str)> {
                fact.recipe_id().map(|id| (true, id)).or_else(|| {
                    (!fact.verification_identity.is_empty())
                        .then_some((false, fact.verification_identity.as_str()))
                })
            }
            let total = self.verifications.len();
            let mut survivors = vec![false; total];
            let mut kept = 0usize;
            let mut seen = std::collections::HashSet::new();
            for (index, fact) in self.verifications.iter().enumerate().rev() {
                if kept >= MAX_VERIFICATION_FACTS {
                    break;
                }
                if !key(fact).is_some_and(|identity| seen.insert(identity)) {
                    continue;
                }
                survivors[index] = true;
                kept += 1;
            }
            for index in (0..total).rev() {
                if kept >= MAX_VERIFICATION_FACTS {
                    break;
                }
                if survivors[index] {
                    continue;
                }
                // Recency fill skips rows whose identity is already kept:
                // at most one retained proof per verifier identity.
                let fact = &self.verifications[index];
                if key(fact).is_some_and(|identity| seen.contains(&identity)) {
                    continue;
                }
                survivors[index] = true;
                kept += 1;
            }
            let mut next = Vec::with_capacity(kept);
            for (index, fact) in self.verifications.drain(..).enumerate() {
                if survivors[index] {
                    next.push(fact);
                }
            }
            self.verifications = next;
        }
        if self.failed_commands.len() > MAX_RESUME_FAILURES {
            // push_failure moves an updated incident to the end. Retain
            // that recent working set; dropping the suffix would discard
            // every new failure once the table fills. Older unresolved
            // debt still enters the conservative overflow sentinel below.
            let excess = self.failed_commands.len() - MAX_RESUME_FAILURES;
            let overflowed = self.failed_commands.drain(..excess).collect::<Vec<_>>();
            if self.failure_overflow.is_empty() {
                self.failure_overflow.directive_revision = self.directive_revision;
            }
            self.failure_overflow.omitted_failed_commands = self
                .failure_overflow
                .omitted_failed_commands
                .saturating_add(overflowed.len().min(u32::MAX as usize) as u32);
            for row in overflowed {
                events.push(agent_contracts::ExecutionObligationEvent {
                    kind: agent_contracts::ObligationEventKind::Overflowed,
                    domain: row.domain,
                    scope_digest: row.scope_key,
                    epoch: 0,
                    attempts_in_epoch: 0,
                    total_attempts: 1,
                });
            }
        }
        if self.negative_facts.len() > MAX_NEGATIVE_FACTS {
            let drop = self.negative_facts.len() - MAX_NEGATIVE_FACTS;
            self.negative_facts.drain(0..drop);
        }
        if self.verification_sources.len() > MAX_VERIFICATION_SOURCES {
            let drop = self.verification_sources.len() - MAX_VERIFICATION_SOURCES;
            self.verification_sources.drain(0..drop);
        }
    }

    pub(super) fn current_verifications(&self) -> impl Iterator<Item = &VerificationFact> {
        self.verifications.iter().filter(|row| {
            row.anchor_revision == self.verification.spec_revision
                && row.workspace_revision == self.workspace_revision
        })
    }
}

fn failure_resource_is_in_working_set(
    domain: ToolFailureDomain,
    scope_key: &str,
    working_set: &[&str],
) -> bool {
    matches!(
        domain,
        ToolFailureDomain::EditTarget
            | ToolFailureDomain::ResourcePath
            | ToolFailureDomain::ProjectMarker
    ) && agent_contracts::resource_path_has_exact_identity(scope_key)
        && working_set
            .iter()
            .any(|text| path_exactly_in_directive(text, scope_key))
}

fn failure_blocker_identity(output: &ToolOutput) -> Option<FailureBlockerIdentity> {
    // Use the output's typed class/domain decision rather than inferring
    // semantics from argv or summary text. Shell/process PathNotFound is an
    // executable-resolution blocker; resource tools use ResourcePath.
    let domain = output.failure_domain();
    if domain == ToolFailureDomain::NonDeterministic {
        return None;
    }
    let metadata_identity = |key: &str| {
        output
            .metadata
            .get(key)
            .and_then(|value| value.as_str())
            .map(bound_evidence_text)
            .unwrap_or_default()
    };
    let touches = output.resource_touches();
    let (scope_key, precondition) = match domain {
        ToolFailureDomain::ExecutableResolution => (
            metadata_identity("resolution_scope_key"),
            metadata_identity("resolution_fingerprint"),
        ),
        ToolFailureDomain::EditTarget | ToolFailureDomain::ResourcePath => {
            let touch = touches.first()?;
            let precondition = match (domain, touch.revision.as_deref()) {
                (ToolFailureDomain::EditTarget, Some(revision)) if !revision.is_empty() => {
                    bound_evidence_text(&format!("{}@{}", touch.path, revision))
                }
                _ => String::new(),
            };
            (bound_evidence_text(&touch.path), precondition)
        }
        // The trusted shell handler stamps the required marker separately;
        // the whole command is display text and must not become equivalence
        // authority.
        ToolFailureDomain::ProjectMarker => (metadata_identity("missing_marker"), String::new()),
        ToolFailureDomain::NonDeterministic => return None,
    };
    if scope_key.is_empty() && precondition.is_empty() {
        return None;
    }
    Some(FailureBlockerIdentity {
        domain,
        scope_key,
        precondition,
    })
}

fn failure_resolution(
    domain: ToolFailureDomain,
    scope_key: &str,
    precondition: &str,
    evidence: &FailureResolutionEvidence<'_>,
) -> FailureResolution {
    if evidence
        .incoming_failure
        .as_ref()
        .is_some_and(|incoming| incoming.domain == domain && incoming.scope_key == scope_key)
    {
        // This observation is another failed attempt in the same lineage,
        // never its resolution. record_obligation runs after this matcher
        // and will accumulate the attempt or advance the epoch.
        return FailureResolution::Keep;
    }
    match domain {
        ToolFailureDomain::ExecutableResolution => {
            if !evidence.launch_ok || scope_key != evidence.launch_scope {
                return FailureResolution::Keep;
            }
            FailureResolution::Resolve
        }
        ToolFailureDomain::EditTarget => {
            let path = if scope_key.is_empty() {
                precondition
                    .split_once('@')
                    .map(|(path, _)| path)
                    .unwrap_or(precondition)
            } else {
                scope_key
            };
            let old_revision = precondition
                .rsplit_once('@')
                .map(|(_, revision)| revision)
                .unwrap_or_default();
            let identity_moved = evidence.observation_ok
                && !old_revision.is_empty()
                && evidence
                    .observed_resources
                    .get(path)
                    .is_some_and(|digest| !digest.is_empty() && *digest != old_revision);
            let covered_by_verifier = evidence
                .verified_resources
                .iter()
                .any(|candidate| candidate == path);
            if !path.is_empty() && (identity_moved || covered_by_verifier) {
                FailureResolution::Resolve
            } else {
                FailureResolution::Keep
            }
        }
        ToolFailureDomain::ResourcePath => {
            if evidence
                .mutated_paths
                .iter()
                .any(|candidate| candidate == scope_key)
                || evidence.observed_resources.contains_key(scope_key)
            {
                FailureResolution::Resolve
            } else {
                FailureResolution::Keep
            }
        }
        ToolFailureDomain::ProjectMarker => {
            if evidence
                .mutated_paths
                .iter()
                .any(|candidate| candidate == scope_key)
                || evidence.observed_resources.contains_key(scope_key)
            {
                FailureResolution::Resolve
            } else {
                FailureResolution::Keep
            }
        }
        ToolFailureDomain::NonDeterministic => FailureResolution::Keep,
    }
}

fn same_failure_slot(
    row: &FailedCommandFact,
    operation: &OperationIdentity,
    blocker: Option<&FailureBlockerIdentity>,
) -> bool {
    blocker.is_some_and(|blocker| {
        blocker.domain != ToolFailureDomain::NonDeterministic
            && row.domain == blocker.domain
            && row.scope_key == blocker.scope_key
    }) || blocker.is_none() && same_operation(row, operation)
}

pub(super) fn operation_identity(
    output: &ToolOutput,
    argument_digest: &str,
    attribution: Option<&RuntimeExecutionAttribution>,
) -> OperationIdentity {
    let target = output.operation_target().unwrap_or("").to_string();
    let session = session_execution_identity(output);
    OperationIdentity {
        tool_name: output.tool_name.clone(),
        target,
        argument_digest: argument_digest.to_string(),
        outcome_equivalence_key: session
            .as_ref()
            .map(|(_, command, _)| command.clone())
            .or_else(|| {
                attribution
                    .and_then(|attribution| attribution.host.outcome_equivalence_key())
                    .map(str::to_owned)
            })
            .unwrap_or_default(),
        session_instance_key: session
            .as_ref()
            .map(|(instance, _, _)| instance.clone())
            .unwrap_or_default(),
        session_settled: session.as_ref().is_some_and(|(_, _, settled)| *settled),
        validation_scope: output
            .native_execution_facts()
            .and_then(|facts| facts.validation_scope().cloned()),
    }
}

/// Both keys come from native immutable launch facts, never poll arguments
/// or labels. Legacy receipts can prove only one execution instance; they
/// cannot prove equivalence of a later launch with an unknown environment.
fn session_execution_identity(output: &ToolOutput) -> Option<(String, String, bool)> {
    if output.tool_name != "process.session" {
        return None;
    }
    let facts = output.native_execution_facts()?;
    let invocation = facts.invocation()?;
    if invocation.identity.tool_name != "process.session" {
        return None;
    }
    let handle = facts.process_session_id()?;
    let instance_material = agent_contracts::jcs_serialize(&serde_json::json!({
        "schema": "session-instance/v1", "invocation": invocation, "session": handle,
    }))
    .ok()?;
    let instance = ContentDigest::sha256_bytes(instance_material.as_bytes()).to_string();
    let command = if let Some(key) = facts.process_launch_key() {
        let material = agent_contracts::jcs_serialize(&serde_json::json!({
            "schema": "session-command/v1", "task": invocation.identity.task_id, "launch": key,
        }))
        .ok()?;
        ContentDigest::sha256_bytes(material.as_bytes()).to_string()
    } else {
        instance.clone()
    };
    let settled = output.ok
        && facts.process_outcome().is_some_and(|process| {
            !process.output_pending
                && (process.state == agent_contracts::ExecutionProcessState::Stopped
                    || process.state == agent_contracts::ExecutionProcessState::Exited
                        && execution_result(output).is_some())
        });
    Some((instance, command, settled))
}

impl ExecutionState {
    pub(super) fn observe_session_terminal_once(&mut self, output: &ToolOutput) -> bool {
        let Some((instance, _, _)) = session_execution_identity(output) else {
            return false;
        };
        if let Some(index) = self
            .terminal_session_observations
            .iter()
            .position(|key| key == &instance)
        {
            let retained = self.terminal_session_observations.remove(index);
            self.terminal_session_observations.push(retained);
            return true;
        }
        let complete = output.ok
            && execution_result(output).is_some()
            && output
                .native_execution_facts()
                .and_then(|facts| facts.process_outcome().cloned())
                .is_some_and(|process| {
                    process.state == agent_contracts::ExecutionProcessState::Exited
                        && process.success.is_some()
                        && !process.output_pending
                });
        if complete {
            self.terminal_session_observations.push(instance);
            if self.terminal_session_observations.len()
                > agent_contracts::MAX_PROCESS_SESSION_OBSERVATIONS
            {
                self.terminal_session_observations.remove(0);
            }
        }
        false
    }
}

pub(super) fn same_operation(row: &FailedCommandFact, identity: &OperationIdentity) -> bool {
    if row.tool_name != identity.tool_name
        || !same_validation_subject(
            row.validation_scope.as_ref(),
            identity.validation_scope.as_ref(),
        )
    {
        return false;
    }
    if row.tool_name == "process.session" {
        if !row.session_instance_key.is_empty() && !identity.session_instance_key.is_empty() {
            if row.session_instance_key == identity.session_instance_key {
                return true;
            }
            if !row.session_settled || !identity.session_settled {
                return false;
            }
        } else {
            return !row.argument_digest.is_empty()
                && row.argument_digest == identity.argument_digest;
        }
    }
    if !row.outcome_equivalence_key.is_empty() && !identity.outcome_equivalence_key.is_empty() {
        return row.outcome_equivalence_key == identity.outcome_equivalence_key;
    }
    // Legacy/restored rows predate host semantic keys. Exact raw JSON remains
    // a safe compatibility identity when either side lacks a key; display
    // command text is never consulted.
    !row.argument_digest.is_empty()
        && !identity.argument_digest.is_empty()
        && row.argument_digest == identity.argument_digest
}

pub(super) fn valid_written_version(key: &ResourceKey) -> bool {
    agent_contracts::resource_path_has_exact_identity(&key.path)
        && agent_contracts::canonical_workspace_relative_path(&key.path).as_deref()
            == Some(key.path.as_str())
        && key
            .revision
            .as_deref()
            .is_some_and(|s| s.parse::<ContentDigest>().is_ok())
}

pub(crate) fn validate_execution_state(state: &ExecutionState) -> Result<(), String> {
    if let Some(baseline) = &state.workspace_baseline {
        baseline.validate(None)?;
    }
    super::read_views::validate(&state.investigations, None)?;
    if state.answered_reads.as_deref().is_some_and(|reads| {
        reads.source.input_id.0.is_nil()
            || reads.source.task_id.0.is_nil()
            || reads.source.revision == 0
            || reads.source.revision > state.directive_revision
            || reads.versions.is_empty()
            || reads.versions.len() > super::body_cache::MAX_CARRIED_READS
            || reads
                .versions
                .iter()
                .enumerate()
                .any(|(i, v)| reads.versions[..i].contains(v))
    }) {
        return Err("invalid historical read attribution".into());
    }
    if state.task_written_versions.len() > MAX_RESUME_FILES
        || state
            .task_written_versions
            .iter()
            .enumerate()
            .any(|(i, key)| {
                !valid_written_version(key) || state.task_written_versions[..i].contains(key)
            })
    {
        return Err("invalid task write origin".into());
    }
    state.validate_document_origins()?;
    if state
        .comparisons
        .as_deref()
        .is_some_and(|rows| !rows.is_bounded())
    {
        return Err("comparison history exceeds its bounds".into());
    }
    state.task_notes.validate(None)?;
    if state
        .research_handoff
        .as_ref()
        .is_some_and(|handoff| !handoff.is_bounded(state.directive_revision))
    {
        return Err("invalid retained research handoff".into());
    }
    if state.interpretation_basis.as_ref().is_some_and(|basis| {
        basis.windows.is_empty()
            || basis.windows.len() > MAX_INTERPRETATION_WINDOWS
            || basis.windows.iter().any(|window| {
                !window.complete
                    || !agent_contracts::resource_path_has_exact_identity(&window.path)
                    || window
                        .revision
                        .as_deref()
                        .is_none_or(|revision| revision.parse::<ContentDigest>().is_err())
                    || !window.covers_file
                        && !matches!((window.start_line, window.end_line),
                        (Some(start), Some(end)) if start > 0 && end >= start)
            })
    }) {
        return Err("invalid interpretation source windows".into());
    }
    if state.historical_evidence_reviews.len() > MAX_HISTORICAL_REVIEWS
        || state.historical_evidence_reviews.iter().any(|review| {
            review.directive_revision > state.directive_revision
                || review.excerpt.is_empty()
                || review.excerpt.chars().count()
                    > if review.source_windows.is_some() {
                        MAX_HISTORICAL_FILE_REVIEW_CHARS
                    } else {
                        MAX_HISTORICAL_REVIEW_CHARS
                    }
                || [&review.call_id, &review.recipe_id].iter().any(|id| {
                    id.is_empty()
                        || id.chars().count() > agent_contracts::MAX_TASK_ANCHOR_ITEM_CHARS
                })
                || !review.has_valid_source()
        })
    {
        return Err("historical evidence reviews are invalid or exceed their bounds".into());
    }
    if state.next_action_basis.as_ref().is_some_and(|basis| {
        basis.verifier.as_ref().is_some_and(|(id, _)| {
            id.is_empty() || id.chars().count() > agent_contracts::MAX_TASK_ANCHOR_ITEM_CHARS
        })
    }) {
        return Err("invalid next action verification identity".into());
    }
    if state.retained_searches.len() > MAX_RETAINED_SEARCHES
        || state
            .retained_searches
            .iter()
            .any(|row| !row.observation.is_bounded())
    {
        return Err("invalid retained search evidence".into());
    }
    if state.carried_reads.len() > super::body_cache::MAX_CARRIED_READS
        || state.carried_reads.iter().any(|read| !read.validate())
    {
        return Err("invalid carried read body reference".into());
    }
    if let Some(budget) = &state.autonomous_budget {
        budget.validate()?;
    }
    state.validate_runtime_instances()?;
    state.validate_repair_focus()?;
    state.validate_output_limit_recovery()?;
    if state.failed_commands.iter().any(|row| {
        row.validation_scope
            .as_ref()
            .is_some_and(|scope| !scope.is_bounded())
    }) {
        return Err("invalid failed-command validation scope".into());
    }
    if state.terminal_session_observations.len() > agent_contracts::MAX_PROCESS_SESSION_OBSERVATIONS
        || state
            .terminal_session_observations
            .iter()
            .any(|key| key.parse::<ContentDigest>().is_err())
        || state
            .terminal_session_observations
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len()
            != state.terminal_session_observations.len()
    {
        return Err("terminal session observation identities are invalid or exceed the cap".into());
    }
    if state.decision_state.unapplied_edits.len() > 4 {
        return Err("decision incident list exceeds its cap".into());
    }
    for row in state
        .decision_state
        .last_result
        .iter()
        .chain(state.decision_state.unapplied_edits.iter())
    {
        if row.call_id.chars().count() > MAX_TASK_ANCHOR_ITEM_CHARS
            || row.tool.chars().count() > MAX_TASK_ANCHOR_ITEM_CHARS
            || row.targets.len() > 2
            || row
                .targets
                .iter()
                .any(|s| s.chars().count() > MAX_TASK_ANCHOR_ITEM_CHARS)
            || row
                .evidence_ref
                .as_ref()
                .is_some_and(|s| s.chars().count() > MAX_TASK_ANCHOR_ITEM_CHARS)
        {
            return Err("decision observation exceeds its text bound".into());
        }
    }
    if state.checked_files.len() > MAX_RESUME_FILES
        || state
            .file_revalidation_cursor
            .as_ref()
            .is_some_and(|path| path.chars().count() > MAX_TASK_ANCHOR_ITEM_CHARS)
        || state.verifications.len() > MAX_VERIFICATION_FACTS
        || state.failed_commands.len() > MAX_RESUME_FAILURES
        || state.negative_facts.len() > MAX_NEGATIVE_FACTS
        || state.verification_sources.len() > MAX_VERIFICATION_SOURCES
        || state.validation_observations.len() > 4
    {
        return Err("resume list exceeds its cap".into());
    }
    if state
        .validation_observations
        .iter()
        .any(|row| !super::validation::validate_observation(row))
        || state.validation_check_observations.len() > agent_contracts::MAX_VALIDATION_CHECKS
        || state.validation_check_observations.iter().any(|row| {
            !agent_contracts::valid_validation_check_id(&row.id)
                || row
                    .definition
                    .parse::<agent_contracts::ArgumentDigest>()
                    .is_err()
                || !super::validation::validate_observation(&row.observation)
                || row.session_start_operation_id.is_some_and(|start| {
                    row.observation.tool_name != "process.session"
                        || row
                            .observation
                            .invocation
                            .as_ref()
                            .is_some_and(|invocation| invocation.identity.operation_id != start)
                })
                || row.basis.as_ref().is_some_and(|basis| {
                    !super::validation::validate_consumer_basis(state, &row.observation, basis)
                        || basis.runtime_target.as_ref().is_some_and(|target| {
                            !state.validate_runtime_basis(
                                &row.observation,
                                row.proposal.as_ref(),
                                target,
                            )
                        })
                        || basis.origin_world_revision > state.workspace_revision
                        || basis.invalidated.as_ref().is_some_and(|invalid| {
                            invalid.world_revision > state.workspace_revision
                                || invalid.world_revision < basis.origin_world_revision
                                || invalid.call_id.as_ref().is_some_and(|id| {
                                    id.chars().count() > agent_contracts::MAX_TASK_ANCHOR_ITEM_CHARS
                                })
                        })
                })
                || row.proposal.as_ref().is_some_and(|proposal| {
                    proposal.id != row.id
                        || agent_contracts::validation_check_definition(proposal) != row.definition
                        || !super::validation::validate_historical_proposal(proposal)
                })
                || row.unresolved.as_ref().is_some_and(|prior| {
                    prior
                        .definition
                        .parse::<agent_contracts::ArgumentDigest>()
                        .is_err()
                        || !super::validation::validate_observation(&prior.observation)
                        || prior.proposal.as_ref().is_some_and(|proposal| {
                            proposal.id != row.id
                                || agent_contracts::validation_check_definition(proposal)
                                    != prior.definition
                                || !super::validation::validate_historical_proposal(proposal)
                        })
                })
        })
        || state.argument_repairs.len() > agent_contracts::MAX_ARGUMENT_REPAIRS
        || state.argument_repairs.iter().any(|row| {
            row.attempts == 0
                || !row.repair.is_bounded()
                || row.tool.chars().count() > agent_contracts::MAX_TASK_ANCHOR_ITEM_CHARS
        })
    {
        return Err("invalid validation or argument-repair envelope".into());
    }
    if state
        .completion_commit_failure
        .as_ref()
        .is_some_and(|failure| {
            failure.reason.chars().count() > MAX_TASK_ANCHOR_ITEM_CHARS || failure.attempts == 0
        })
    {
        return Err("completion commit failure is invalid or exceeds its text bound".into());
    }
    if let Some(repair) = state.completion_repair.as_ref() {
        let plan_bytes = serde_json::to_vec(&repair.plan)
            .map_err(|_| "completion repair plan is not serializable")?
            .len();
        let fingerprint_invalid = !repair.blocker_fingerprint.is_empty()
            && repair
                .blocker_fingerprint
                .parse::<agent_contracts::ContentDigest>()
                .is_err();
        let counters_invalid = repair.refusal_count == 0
            || repair.refusal_count > crate::task::MAX_COMPLETION_REPAIR_REFUSALS
            || repair.same_blocker_refusals > repair.refusal_count
            || repair.no_progress_steps > crate::task::MAX_COMPLETION_REPAIR_STEPS;
        let terminal_unproved = repair.terminal
            && repair.same_blocker_refusals < crate::task::COMPLETION_REPAIR_TERMINAL_REFUSALS
            && repair.no_progress_steps < crate::task::COMPLETION_REPAIR_NO_PROGRESS_STEPS;
        if plan_bytes > MAX_COMPLETION_REPAIR_PLAN_BYTES
            || repair.text.chars().count() > crate::task::COMPLETION_REPAIR_VIEW_CHARS
            || fingerprint_invalid
            || counters_invalid
            || terminal_unproved
        {
            return Err("completion repair state is invalid or exceeds its bound".into());
        }
    }
    if state.failure_overflow.is_empty() {
        if state.failure_overflow.directive_revision != 0 {
            return Err("empty failure overflow carries an epoch".into());
        }
    } else if state.failure_overflow.directive_revision > state.directive_revision {
        return Err("failure overflow is inconsistent with its directive epoch".into());
    }
    // restore 契约不得假定 checkpoint 由当前 Runtime
    // 生成且未损坏——新增字段同样受界。
    if state.evidence.len() > MAX_EVIDENCE_ROWS
        || state.convergence.recent_deltas.len() > MAX_RECENT_DELTAS
        || state.failure_cluster.tried_targets.len() > 8
        || state.obligations.len() > MAX_OBLIGATIONS
    {
        return Err("execution frontier exceeds its cap".into());
    }
    for row in &state.evidence {
        if row.key.chars().count() > MAX_TASK_ANCHOR_ITEM_CHARS
            || row.outcome.chars().count() > MAX_TASK_ANCHOR_ITEM_CHARS
            || row.argument_digest.chars().count() > MAX_TASK_ANCHOR_ITEM_CHARS
            || row.outcome_digest.chars().count() > MAX_TASK_ANCHOR_ITEM_CHARS
            || row.coverage.len() > MAX_EVIDENCE_COVERAGE_WINDOWS
        {
            return Err("evidence row exceeds its text bound".into());
        }
        for window in &row.coverage {
            if window.path.chars().count() > agent_contracts::MAX_RESOURCE_PATH_CHARS
                || window
                    .revision
                    .as_ref()
                    .is_some_and(|revision| revision.chars().count() > MAX_TASK_ANCHOR_ITEM_CHARS)
            {
                return Err("evidence coverage exceeds its bound".into());
            }
        }
    }
    for row in &state.verifications {
        if row
            .observation_window_ms
            .is_some_and(|(start, end)| start == 0 || end < start)
            || row.summary.chars().count() > MAX_TASK_ANCHOR_ITEM_CHARS
            || row.source_tool_name.chars().count() > MAX_TASK_ANCHOR_ITEM_CHARS
            || row.argument_digest.chars().count() > MAX_TASK_ANCHOR_ITEM_CHARS
            || row.verification_identity.chars().count() > MAX_TASK_ANCHOR_ITEM_CHARS
            || !row.verification_identity.is_empty()
                && row
                    .verification_identity
                    .parse::<agent_contracts::ContentDigest>()
                    .is_err()
            || row
                .evidence_ref
                .as_ref()
                .is_some_and(|value| value.chars().count() > MAX_TASK_ANCHOR_ITEM_CHARS)
            || row.recipe_observation.as_ref().is_some_and(|observation| {
                !observation.is_valid()
                    || (row.ok && observation.read_only_failure_witness.is_some())
                    || (observation.comparable_failure_exit.is_some()
                        && row.comparable_failure().is_none())
            })
        {
            return Err("verification fact exceeds its text bound".into());
        }
    }
    if state.progress_role_diagnostic.as_ref().is_some_and(|row| {
        row.key.len() != 64 || !row.key.bytes().all(|byte| byte.is_ascii_hexdigit())
    }) {
        return Err("progress role diagnostic exceeds its identity bound".into());
    }
    for row in &state.failed_commands {
        if (!row.session_instance_key.is_empty()
            && (row.tool_name != "process.session"
                || row.session_instance_key.parse::<ContentDigest>().is_err()))
            || (row.session_settled && row.session_instance_key.is_empty())
        {
            return Err("session failure execution identity or settlement is invalid".into());
        }
        if row.git_repository_unavailable
            && (!matches!(row.tool_name.as_str(), "git.status" | "git.diff")
                || row.failure_class != Some(ToolFailureClass::ProcessExit))
        {
            return Err("Git recovery advice is inconsistent with its incident class".into());
        }
        if row.tool_name.chars().count() > MAX_TASK_ANCHOR_ITEM_CHARS
            || row.target.chars().count() > MAX_TASK_ANCHOR_ITEM_CHARS
            || row.argument_digest.chars().count() > MAX_TASK_ANCHOR_ITEM_CHARS
            || row.outcome_equivalence_key.chars().count() > MAX_TASK_ANCHOR_ITEM_CHARS
            || !row.outcome_equivalence_key.is_empty()
                && row
                    .outcome_equivalence_key
                    .parse::<agent_contracts::ContentDigest>()
                    .is_err()
            || row.scope_key.chars().count() > MAX_TASK_ANCHOR_ITEM_CHARS
            || row.precondition.chars().count() > MAX_TASK_ANCHOR_ITEM_CHARS
            || row.summary.chars().count() > MAX_TASK_ANCHOR_ITEM_CHARS
            || row
                .evidence_ref
                .as_ref()
                .is_some_and(|reference| ArtifactLocator::parse_sealed(reference).is_err())
        {
            return Err("failed command fact exceeds its text bound".into());
        }
    }
    for row in &state.negative_facts {
        if row.tool_name.chars().count() > MAX_TASK_ANCHOR_ITEM_CHARS
            || row.target.chars().count() > agent_contracts::MAX_RESOURCE_PATH_CHARS
            || row.argument_digest.chars().count() > MAX_TASK_ANCHOR_ITEM_CHARS
        {
            return Err("negative fact exceeds its text bound".into());
        }
    }
    for row in &state.verification_sources {
        if row.tool_name.chars().count() > MAX_TASK_ANCHOR_ITEM_CHARS
            || row.argument_digest.chars().count() > MAX_TASK_ANCHOR_ITEM_CHARS
        {
            return Err("verification source exceeds its text bound".into());
        }
    }
    Ok(())
}

pub(super) fn path_mentioned_in_query(query: &str, path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    let query = query.replace('\\', "/");
    if query.contains(path) {
        return true;
    }
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| query.contains(name))
}

pub(super) fn is_command_tool(name: &str) -> bool {
    name == "shell.exec"
        || name == "process.run"
        || name == "process.session"
        || name == "verify.run"
        || name.starts_with("git.")
}

/// Native execution truth, independent of successful observation transport.
/// Incomplete process observations cannot resolve execution/verification debt.
pub(super) fn execution_result(output: &ToolOutput) -> Option<bool> {
    let facts = output.native_execution_facts();
    let result = execution_outcome(
        output.ok,
        facts.as_ref().and_then(|facts| facts.process_outcome()),
    );
    if result == Some(true)
        && output.tool_name == "verify.run"
        && let Some(probe) = facts.as_ref().and_then(|facts| facts.verification_probe())
        // Keep Node's native exit outcome for the repair journal. Its typed
        // runner counts independently prevent an empty suite becoming proof.
        && agent_contracts::SuiteEvidence::read(&probe.recipe_id, &output.model_content)
        .reported_counts
        .is_some_and(|counts| counts.executed == 0)
    {
        return Some(false);
    }
    result
}

/// One result classifier for live incident admission and restored witnesses.
/// Interrupted execution is unsuccessful even when the lifecycle API worked;
/// running and undrained success establish neither failure nor repair.
pub(super) fn execution_outcome(
    api_ok: bool,
    process: Option<&agent_contracts::ExecutionProcessOutcome>,
) -> Option<bool> {
    if !api_ok {
        return Some(false);
    }
    let Some(process) = process else {
        return Some(true);
    };
    use agent_contracts::ExecutionProcessState;
    match process.state {
        ExecutionProcessState::Running => None,
        ExecutionProcessState::Exited if process.success == Some(false) => Some(false),
        ExecutionProcessState::Exited
            if process.success == Some(true)
                && process.exit_code == Some(0)
                && !process.output_pending =>
        {
            Some(true)
        }
        ExecutionProcessState::Exited => None,
        ExecutionProcessState::Stopped
        | ExecutionProcessState::TimedOut
        | ExecutionProcessState::Cancelled => Some(false),
    }
}

/// Display identity only: no parsing of command text and no reuse authority.
pub(super) fn advisory_operation_id(row: &FailedCommandFact) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    for value in [
        row.tool_name.as_str(),
        row.argument_digest.as_str(),
        row.outcome_equivalence_key.as_str(),
        row.scope_key.as_str(),
        row.target.as_str(),
    ] {
        hash.update((value.len() as u64).to_le_bytes());
        hash.update(value.as_bytes());
    }
    if let Some(scope) = &row.validation_scope {
        let material = serde_json::to_vec(scope).unwrap_or_default();
        hash.update((material.len() as u64).to_le_bytes());
        hash.update(material);
    }
    format!("{:x}", hash.finalize())
}

pub(super) fn same_validation_subject(
    a: Option<&agent_contracts::ValidationScope>,
    b: Option<&agent_contracts::ValidationScope>,
) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.phase == b.phase && a.target == b.target,
        _ => false,
    }
}

/// 证据文本的收紧界：outcome / 参数摘要不需要事实表级别的长度。
fn bound_evidence_text(text: &str) -> String {
    text.chars().take(EVIDENCE_TEXT_CHARS).collect()
}

fn process_capture_digest(reference: &str) -> Option<ContentDigest> {
    let locator = ArtifactLocator::parse_sealed(reference).ok()?;
    if locator.owner() == "process" {
        locator.digest()
    } else {
        None
    }
}

fn observation_outcome_digest(output: &ToolOutput) -> String {
    if let Some(digest) = output
        .artifact_ref
        .as_deref()
        .and_then(|reference| ArtifactLocator::parse_sealed(reference).ok())
        .and_then(|locator| locator.digest())
    {
        return digest.to_string();
    }
    let bytes = if output.model_content.is_empty() {
        output.summary.as_bytes()
    } else {
        output.model_content.as_bytes()
    };
    ContentDigest::sha256_bytes(bytes).to_string()
}

/// Turn the trusted fs.read metadata into a proof-carrying interval. Unknown
/// or clipped ranges deliberately contribute no coverage; they can still be
/// useful as semantic observations, but must not suppress a later read.
fn observation_coverage_window(
    output: &ToolOutput,
    touch: Option<&agent_contracts::ResourceTouch>,
) -> Option<FileBodyWindow> {
    if output.tool_name != "fs.read" {
        return None;
    }
    let touch = touch?;
    let start_line = output
        .metadata
        .get("start_line")
        .and_then(serde_json::Value::as_u64)
        .and_then(|line| u32::try_from(line).ok());
    let end_line = output
        .metadata
        .get("end_line")
        .and_then(serde_json::Value::as_u64)
        .and_then(|line| u32::try_from(line).ok());
    let covers_file = output
        .metadata
        .get("covers_file")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let clipped = output
        .metadata
        .get("truncated")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
        || output
            .metadata
            .get("window_truncated")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
    if clipped || start_line.is_none() && end_line.is_none() && !covers_file {
        return None;
    }
    Some(FileBodyWindow {
        path: touch.path.clone(),
        revision: touch.revision.clone(),
        start_line,
        end_line,
        covers_file,
        complete: true,
    })
}

/// Add one new interval to a semantic evidence row. The shared contract
/// coverage predicate handles overlap/adjacency and whole-file windows; the
/// cap keeps checkpoint growth bounded for repeated disjoint reads.
fn merge_evidence_coverage(existing: &mut Vec<FileBodyWindow>, window: &FileBodyWindow) -> bool {
    if evidence_coverage_covers(existing, window) {
        return false;
    }
    // Once the bounded coverage ledger is full, fail closed: do not claim a
    // new frontier that cannot be retained, otherwise the same unseen range
    // would advance every round forever. A later world/semantic change still
    // replaces the row and starts a fresh bounded ledger.
    if existing.len() >= MAX_EVIDENCE_COVERAGE_WINDOWS {
        return false;
    }
    existing.push(window.clone());
    true
}

/// BR3: represent `window` in a full coverage ledger WITHOUT growing the
/// entry count past the cap. The only legal transformation is lossless
/// coalescing: adjacent or overlapping bounded windows of the exact same
/// path@revision (complete capture, non-empty revision) merge into their
/// identical union, and one whole-file window subsumes its identity group.
/// The covered set is therefore identical before and after — no coverage is
/// fabricated. Returns `false` with the ledger unchanged when even the
/// coalesced ledger cannot represent the window; the caller must then
/// classify the observation as untracked novelty, never as a proven repeat.
fn consolidate_evidence_coverage(
    existing: &mut Vec<FileBodyWindow>,
    window: &FileBodyWindow,
) -> bool {
    debug_assert!(existing.len() >= MAX_EVIDENCE_COVERAGE_WINDOWS);
    fn merge_identity(candidate: &FileBodyWindow) -> Option<(String, String)> {
        if !candidate.complete {
            return None;
        }
        let revision = candidate
            .revision
            .as_deref()
            .map(str::trim)
            .filter(|revision| !revision.is_empty())?;
        Some((
            agent_contracts::normalize_resource_path(&candidate.path),
            revision.to_string(),
        ))
    }
    let Some(window_identity) = merge_identity(window) else {
        return false;
    };
    let mut group: Vec<(u32, u32)> = Vec::new();
    let mut kept: Vec<FileBodyWindow> = Vec::new();
    for candidate in existing.iter() {
        let joins = merge_identity(candidate).is_some_and(|other| other == window_identity);
        if joins && candidate.covers_file {
            // A stored whole-file window already covers every interval of
            // this identity, so the coverage predicate would have reported
            // the window known before consolidation. Defensive only.
            return true;
        }
        if joins
            && let (Some(start), Some(end)) = (candidate.start_line, candidate.end_line)
            && start <= end
        {
            group.push((start, end));
        } else {
            kept.push(candidate.clone());
        }
    }
    let new_range = if window.covers_file {
        if group.is_empty() {
            // Nothing of this identity to subsume: the entry count would
            // grow past the cap.
            return false;
        }
        None
    } else {
        match (window.start_line, window.end_line) {
            (Some(start), Some(end)) if start <= end => Some((start, end)),
            _ => return false,
        }
    };
    let mut intervals = group.clone();
    if let Some(range) = new_range {
        intervals.push(range);
    }
    intervals.sort_unstable();
    let mut merged: Vec<(u32, u32)> = Vec::new();
    for (start, end) in intervals {
        // Same adjacency rule as the contract coverage predicate; entries
        // are sorted, so the last interval is the only merge candidate.
        if merged
            .last()
            .is_some_and(|(prev_start, prev_end)| *prev_start <= start && prev_end + 1 >= start)
        {
            let (first, last) = merged.pop().expect("checked non-empty");
            merged.push((first, last.max(end)));
        } else {
            merged.push((start, end));
        }
    }
    let represented = if window.covers_file { 1 } else { merged.len() };
    if kept.len() + represented > MAX_EVIDENCE_COVERAGE_WINDOWS {
        return false;
    }
    *existing = kept;
    if window.covers_file {
        existing.push(window.clone());
    } else {
        for (start, end) in merged {
            existing.push(FileBodyWindow {
                path: window.path.clone(),
                revision: window.revision.clone(),
                start_line: Some(start),
                end_line: Some(end),
                covers_file: false,
                complete: true,
            });
        }
    }
    true
}

fn evidence_coverage_covers(existing: &[FileBodyWindow], window: &FileBodyWindow) -> bool {
    agent_contracts::visible_body_windows_cover(
        existing,
        &window.path,
        window.revision.as_deref(),
        window.start_line,
        window.end_line,
    ) || existing.iter().any(|current| current == window)
}

pub(super) fn bound_item(text: &str) -> String {
    text.chars().take(MAX_TASK_ANCHOR_ITEM_CHARS).collect()
}
