use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::{AgentResult, CancellationToken, EffectIntent, ToolCall, ToolRisk, ToolSpec};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApprovalDecision {
    Allow,
    Deny,
}

/// A Core-owned explanation of a refusal. It records authority state at the
/// same decision that consumed or refused the effect; it never grants access.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum ApprovalDenialReason {
    GrantExhausted {
        grant_id: String,
        used: u32,
        max_runs: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalOutcome {
    pub decision: ApprovalDecision,
    pub denial: Option<ApprovalDenialReason>,
}

impl From<ApprovalDecision> for ApprovalOutcome {
    fn from(decision: ApprovalDecision) -> Self {
        Self {
            decision,
            denial: None,
        }
    }
}

/// Target scope of a standing grant: what the grant covers. At least one of
/// the scopes must be set (a grant with neither matches nothing and is
/// rejected at grant time).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantTarget {
    /// Workspace-relative path prefix (component-aware): a workspace write
    /// whose path is at or under this prefix is covered. `None` = no path
    /// scope.
    pub workspace_path_prefix: Option<String>,
    /// Structured argv prefix for `process.run` / session start: first
    /// element is the program, the rest are leading arguments. Argument
    /// boundaries are preserved. `None` = no exec grant.
    #[serde(default)]
    pub exec_argv_prefix: Option<Vec<String>>,
    /// Exact `shell.exec` command digest (`shell_command_digest`). Shell is
    /// a language; there is no command-prefix standing grant.
    #[serde(default)]
    pub shell_command_digest: Option<String>,
    /// Exact name of a host-bound outbound tool that permits standing grants.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_tool: Option<String>,
    /// Project catalog selected by the host when it opens a named session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_memory: Option<crate::ContentDigest>,
}

/// Bounded resource envelope of a standing grant. A `None` limit means the
/// grant does not constrain that dimension.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantConstraint {
    /// Byte cap on the content of a workspace write covered by the grant.
    pub max_content_bytes: Option<u64>,
    /// Run cap on process executions or outbound calls (consumed once
    /// per matched call).
    pub max_runs: Option<u32>,
}

/// A trusted, task-scoped standing grant: a narrow effect (`risk`) with a
/// target scope, a bounded resource constraint and an expiry. The model can
/// *use* a matching grant (the call is allowed without a per-call prompt)
/// but can never create, widen or extend one — grants are established by
/// the composition root / UI and only shrink (revocation, consumption,
/// expiry). An expired, revoked or exceeded grant silently stops matching,
/// and the call falls through to the underlying gate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandingGrant {
    pub id: String,
    pub risk: ToolRisk,
    pub target: GrantTarget,
    pub constraint: GrantConstraint,
    /// Expiry as epoch milliseconds; a grant at or past this instant is
    /// inert.
    pub expires_at_ms: u64,
}

/// Decides whether one tool call may run. The `cancel` token lets a
/// waiting gate (interactive prompt, standing-grant negotiation) abort when
/// the operation itself is cancelled — a cancelled turn must not leave a
/// pending approval request behind, and a gate that waits (up to a bounded
/// answer timeout) must stop waiting the moment its caller is gone.
#[async_trait]
pub trait ApprovalGate: Send + Sync {
    async fn authorize(
        &self,
        call: &ToolCall,
        spec: &ToolSpec,
        cancel: &CancellationToken,
    ) -> AgentResult<ApprovalDecision>;

    /// Existing gates keep their old answer. Gates owning a standing-grant
    /// book can override this to return an atomic, typed refusal reason.
    async fn authorize_detailed(
        &self,
        call: &ToolCall,
        spec: &ToolSpec,
        cancel: &CancellationToken,
    ) -> AgentResult<ApprovalOutcome> {
        self.authorize(call, spec, cancel).await.map(Into::into)
    }
}

/// The v2 perspective on one approval decision, computed *beside* the
/// legacy gate (shadow mode): what an intent-based `AuthorityGate` would
/// decide. The v2 policy is deny-by-default — only a live standing grant
/// whose target scope contains the derived effect intent allows the call —
/// so `Denied` is the normal answer for an ungranted write/process call,
/// and read-only calls need no grant at all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShadowVerdict {
    /// The derived intent falls inside a live standing grant (or is
    /// read-only and needs no grant).
    Granted { grant_id: String, reason: String },
    /// The derived intent matches no live grant; a v2 gate would refuse.
    Denied { reason: String },
}

/// A short-lived, Core-issued authority for one operation generation
/// (ACI v2 §6): minted at approval time, carried with the operation, and
/// validated again at effect-commit time. The commit path refuses a lease
/// whose operation generation no longer matches or whose expiry has
/// passed — the effect is rolled back, never applied — so an operation
/// that overran its authorization window cannot mutate the world. In
/// shadow mode the lease records the intent-derived grant (when the v2
/// shadow gate granted the call); enforcement of the generation/expiry
/// check is live today, and a future `AuthorityGate` reuses the same
/// shape unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthorityLease {
    pub lease_id: String,
    /// Exact logical operation this authority was minted for. A lease from
    /// a sibling operation in the same epoch is never interchangeable.
    pub operation_id: crate::OperationId,
    /// Digest of the validated semantic arguments approved for that
    /// operation. This prevents same-name/same-epoch lease substitution.
    pub argument_digest: crate::ArgumentDigest,
    /// Core-owned process-lifetime authority epoch the lease is valid for.
    /// Runtime requests monotonic advances, while Core independently checks
    /// the current value again before commit (stale epoch => rollback).
    pub operation_generation: u64,
    /// The approved concrete intent (upper bound).
    pub intent: EffectIntent,
    /// Which standing grant covered the decision, if any.
    pub grant_id: Option<String>,
    pub decision: ApprovalDecision,
    pub issued_at_ms: u64,
    pub expires_at_ms: u64,
    /// 授予本意图的宿主策略版本：由
    /// [`crate::HostToolPolicies::policy_revision`] 盖章，审计可回答
    /// "这条授权当时依据哪一版策略"。旧快照缺省为 None；强制校验
    /// （revision 失配即回滚）由版本化运行时准入线负责。
    #[serde(default)]
    pub policy_revision: Option<u64>,
    /// 签发时该工具准入绑定的撤销纪元：由
    /// [`crate::HostToolPolicies::binding_epoch`] 盖章。提交时当前纪元
    /// 与盖章值不同 => 绑定被显式撤销/重装，租约按绑定围栏。内置授权
    /// 与从未准入的工具为 None。
    #[serde(default)]
    pub binding_epoch: Option<u64>,
}

impl AuthorityLease {
    /// Whether the lease still authorizes at `now_ms` for `generation`:
    /// the operation generation must match and the lease must not have
    /// expired. This is the commit-time gate — a lease that fails it
    /// rolls the staged effect back instead of committing.
    pub fn valid_at(
        &self,
        now_ms: u64,
        generation: u64,
        operation_id: crate::OperationId,
        argument_digest: crate::ArgumentDigest,
    ) -> bool {
        self.operation_generation == generation
            && self.operation_id == operation_id
            && self.argument_digest == argument_digest
            && now_ms <= self.expires_at_ms
    }
}

/// The shadow authority seam (ACI v2 compatibility order step 4): an
/// intent-derived decision recorded beside the legacy `ApprovalGate`
/// without being enforced. The kernel runs both paths when a shadow gate is
/// configured and publishes the comparison, so the invariant trace —
/// granted/denied/reason — can be checked against the legacy path before
/// the v2 gate is ever enforced. The one hard invariant is that the shadow
/// gate never *grants* beyond the legacy gate: `Granted` in shadow must
/// imply `Allow` on the legacy path, otherwise the v2 policy has a
/// privilege-expansion bug.
#[async_trait]
pub trait IntentShadowGate: Send + Sync {
    async fn shadow_verdict(&self, call: &ToolCall, spec: &ToolSpec) -> ShadowVerdict;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EffectIntent;

    #[test]
    fn authority_lease_round_trips_and_validates_its_window() {
        let lease = AuthorityLease {
            lease_id: "lease-1".into(),
            operation_id: crate::OperationId::new(),
            argument_digest: crate::ArgumentDigest::sha256_bytes(b"args"),
            operation_generation: 7,
            intent: EffectIntent::WorkspaceWrite {
                path: "src/main.rs".into(),
                content_bytes: 42,
            },
            grant_id: Some("g-1".into()),
            decision: ApprovalDecision::Allow,
            issued_at_ms: 1_000,
            expires_at_ms: 2_000,
            policy_revision: Some(3),
            binding_epoch: Some(2),
        };

        // Serialization is the wire contract: the lease travels with the
        // operation and is journaled in audit events. The policy revision
        // stamp survives the round trip.
        let value = serde_json::to_value(&lease).unwrap();
        let back: AuthorityLease = serde_json::from_value(value).unwrap();
        assert_eq!(back, lease);
        assert_eq!(back.policy_revision, Some(3));

        // Current generation, inside the window: authorizes.
        assert!(lease.valid_at(1_500, 7, lease.operation_id, lease.argument_digest));
        // Boundary: at the expiry instant the lease still authorizes.
        assert!(lease.valid_at(2_000, 7, lease.operation_id, lease.argument_digest));
        // After expiry the lease refuses — commit must roll back.
        assert!(!lease.valid_at(2_001, 7, lease.operation_id, lease.argument_digest));
        // A different operation generation refuses even inside the window.
        assert!(!lease.valid_at(1_500, 8, lease.operation_id, lease.argument_digest));
        // A stale generation after expiry refuses on both axes.
        assert!(!lease.valid_at(3_000, 9, lease.operation_id, lease.argument_digest));
        assert!(!lease.valid_at(1_500, 7, crate::OperationId::new(), lease.argument_digest));
    }
}
