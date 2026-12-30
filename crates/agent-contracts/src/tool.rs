use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    AgentError, AgentResult, CancellationToken, ContextAction, ContextItemId, ContextKind,
    ContextScope, EffectId, RunId, TaskId, ToolOperationIdentity, TurnId,
};

/// Hard cap on the model-facing `model_content` of a tool result (chars).
/// Producers may choose smaller limits; none may make the model-facing
/// result larger. Matches the reference context engine's per-item ceiling.
pub const MAX_TOOL_MODEL_CONTENT_CHARS: usize = 16_000;

/// Hard cap on the `summary` field of a tool result (chars).
pub const MAX_TOOL_SUMMARY_CHARS: usize = 2_000;

/// Hard cap on the serialized size of the `metadata` field of a tool
/// result (bytes of JSON). Oversized metadata is replaced by a bounded
/// marker that keeps the decoded total honest.
pub const MAX_TOOL_METADATA_BYTES: usize = 8_000;

/// Decoded-total cap: the model-facing view (`summary` + `model_content` +
/// serialized `metadata`) must stay under this many chars even when each
/// field individually fits. The broker trims `model_content` first.
pub const MAX_TOOL_OUTPUT_TOTAL_CHARS: usize = 24_000;

/// `context.search` 的 limit 上限，在执行期强制（JSON schema 只负责声明
/// 同一个最大值；执行期才是权威）。
pub const CONTEXT_SEARCH_MAX_LIMIT: usize = 50;

/// `context.search` 自由文本查询的长度上限，在执行期强制：超长查询在
/// 到达引擎前按字符截断，模型永远无法用巨型查询字符串冲刷检索路径。
pub const CONTEXT_SEARCH_MAX_QUERY_CHARS: usize = 256;

/// A trusted output broker: bounds every model-facing field of a tool
/// output and spills oversized content to an artifact once, returning a
/// bounded preview plus a reference. The kernel applies it before a
/// `ToolOutcome` reaches the actor, so a producer that did not spill cannot
/// lose the truncated middle and no field can blow past its cap.
///
/// `budget` is the declaring tool's own model-content cap (`ToolSpec.
/// output_budget`): `Some(n)` bounds `model_content` at `n` chars (never
/// above the global cap), `None` falls back to the global cap. Producers
/// may choose smaller limits; none may make the model-facing result larger.
#[async_trait]
pub trait OutputBroker: Send + Sync {
    /// Task-local host storage identity; no model metadata can set it.
    fn workspace_scope_identity(&self) -> Option<String> {
        None
    }

    /// Bound `output` under the run's artifact store. `run_id` selects the
    /// artifact directory so spills land with the run's other artifacts.
    async fn bound(&self, run_id: RunId, budget: Option<usize>, output: ToolOutput) -> ToolOutput;
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
pub enum ToolRisk {
    #[default]
    ReadOnly,
    WorkspaceWrite,
    ProcessExecution,
    ExternalRequest,
}

impl ToolRisk {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::WorkspaceWrite => "workspace_write",
            Self::ProcessExecution => "process_execution",
            Self::ExternalRequest => "external_request",
        }
    }
}

/// One approved workspace write target: the canonical workspace-relative
/// path plus an approval-time byte estimate of what the call will write.
/// For `fs.write` / `edit.replace` the estimate is exact (the full new
/// content); for `edit.patch` it is the per-file hunk delta — the final
/// body size is unknown at approval time, so the estimate is a lower
/// bound on the real write and real-byte resource caps are enforced by
/// the workspace mutation itself (`MAX_FILE_BYTES`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceWriteBound {
    pub path: String,
    pub max_bytes: u64,
}

/// Hard cap on entries in one [`EffectIntent::WorkspaceWriteSet`]:
/// one multi-file operation may name at most this many targets
/// (matches `edit.patch`'s per-call file cap).
pub const MAX_WORKSPACE_WRITE_SET: usize = 16;

/// The normalized side effect one tool call intends to perform, derived from
/// a trusted [`crate::HostToolPolicy`] — never from the tool's self-declared
/// risk or argument names alone. Approval matches this concrete intent, and
/// the executor proves the actual effect fits it before commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum EffectIntent {
    /// A read-only call; nothing to authorize.
    ReadOnly,
    /// A write to the named project's advisory catalog.
    ProjectMemory(crate::ProjectMemoryWrite),
    /// A workspace write: the workspace-relative target path and a
    /// conservative byte estimate of the content being written.
    WorkspaceWrite { path: String, content_bytes: u64 },
    /// A multi-resource workspace write: every target of one operation,
    /// each with its own approval-time byte estimate (). A
    /// single-path intent never covers this variant — one approved file
    /// must not widen into the other files of the same call
    /// (`edit.patch` `files[]`). Capped at [`MAX_WORKSPACE_WRITE_SET`].
    WorkspaceWriteSet { writes: Vec<WorkspaceWriteBound> },
    /// Direct spawn with intact argument boundaries. Standing grants may
    /// match an argv prefix (`program` plus leading `argv` entries).
    ExecArgv { program: String, argv: Vec<String> },
    /// Shell is a language (`&&`, `|`, `$()`, PowerShell). Standing grants
    /// are an exact canonical-command digest, never a whitespace prefix.
    ShellExec {
        dialect: String,
        command_digest: String,
    },
    /// An outbound request. Some host bindings require a fresh decision
    /// (for example a request sending a workspace image).
    ExternalRequest {
        tool: String,
        target: String,
        per_call: bool,
    },
}

impl EffectIntent {
    /// The effect class the intent belongs to — the bridge to the legacy
    /// `ToolRisk` grant vocabulary until grants move to typed permissions.
    pub fn risk(&self) -> ToolRisk {
        match self {
            Self::ReadOnly => ToolRisk::ReadOnly,
            Self::WorkspaceWrite { .. }
            | Self::WorkspaceWriteSet { .. }
            | Self::ProjectMemory(_) => ToolRisk::WorkspaceWrite,
            Self::ExecArgv { .. } | Self::ShellExec { .. } => ToolRisk::ProcessExecution,
            Self::ExternalRequest { .. } => ToolRisk::ExternalRequest,
        }
    }

    /// Every canonical workspace path this intent approves, in one set.
    /// Empty for non-write intents. Used by the commit-time
    /// Actual ⊆ Approved check: an effect may only write paths the
    /// approved intent named.
    pub fn approved_workspace_paths(&self) -> Vec<String> {
        match self {
            Self::WorkspaceWrite { path, .. } => canonical_workspace_relative_path(path)
                .map(|path| vec![path])
                .unwrap_or_default(),
            Self::WorkspaceWriteSet { writes } => writes
                .iter()
                .filter_map(|bound| canonical_workspace_relative_path(&bound.path))
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Whether `actual` is the same class and inside this approved upper
    /// bound. Empty path / empty program / empty digest never covers.
    /// Workspace writes require an exact canonical relative path
    /// (`src/a.rs` ≠ `src/ab.rs`) and `actual.content_bytes <= approved`.
    /// ExecArgv matches program equality plus argv prefix with intact
    /// argument boundaries. ShellExec matches digest equality; an empty
    /// approved dialect matches any actual dialect of the same command.
    pub fn covers(&self, actual: &EffectIntent) -> bool {
        match (self, actual) {
            (Self::ReadOnly, Self::ReadOnly) => true,
            (Self::ProjectMemory(_), Self::ProjectMemory(_)) => self == actual,
            (Self::ExternalRequest { tool, target, .. }, Self::ExternalRequest { .. }) => {
                !tool.is_empty() && !target.is_empty() && self == actual
            }
            (
                Self::WorkspaceWrite {
                    path: approved,
                    content_bytes: max_bytes,
                },
                Self::WorkspaceWrite {
                    path,
                    content_bytes,
                },
            ) => {
                let Some(approved) = canonical_workspace_relative_path(approved) else {
                    return false;
                };
                let Some(path) = canonical_workspace_relative_path(path) else {
                    return false;
                };
                approved == path && *content_bytes <= *max_bytes
            }
            (
                Self::WorkspaceWriteSet {
                    writes: approved_writes,
                },
                Self::WorkspaceWriteSet { writes },
            ) => {
                // Per-entry coverage after canonicalization: same target
                // set, and each actual entry's bytes stay within the
                // approved entry's estimate. Any path that cannot be
                // canonicalized fails closed.
                write_set_covers(approved_writes, writes)
            }
            (
                Self::WorkspaceWriteSet {
                    writes: approved_writes,
                },
                Self::WorkspaceWrite {
                    path,
                    content_bytes,
                },
            ) => {
                // A multi-file approved bound still covers a single write
                // to one of its named files; the reverse direction (a
                // single approved path covering a set) is impossible.
                write_set_covers(
                    approved_writes,
                    &[WorkspaceWriteBound {
                        path: path.clone(),
                        max_bytes: *content_bytes,
                    }],
                )
            }
            (
                Self::ExecArgv {
                    program: approved_program,
                    argv: approved_argv,
                },
                Self::ExecArgv { program, argv },
            ) => {
                !approved_program.is_empty()
                    && approved_program == program
                    && argv.len() >= approved_argv.len()
                    && argv[..approved_argv.len()] == approved_argv[..]
            }
            (
                Self::ShellExec {
                    dialect: approved_dialect,
                    command_digest: approved_digest,
                },
                Self::ShellExec {
                    dialect,
                    command_digest,
                },
            ) => {
                !approved_digest.is_empty()
                    && approved_digest == command_digest
                    && (approved_dialect.is_empty() || approved_dialect == dialect)
            }
            _ => false,
        }
    }
}

/// Slash-normalized relative path with no `.` / `..` / prefix / root.
/// `None` means the path cannot be an approved workspace-write target.
/// Public so Core's commit-time Actual ⊆ Approved check canonicalizes
/// actual writes with exactly the same rules the approved intent used.
pub fn canonical_workspace_relative_path(path: &str) -> Option<String> {
    use std::path::{Component, Path};
    if path.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for component in Path::new(path).components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

/// Per-entry set coverage for write bounds: every actual target must be
/// one the approved set named (subset, not equality — approving three
/// files and writing one is safe; writing a fourth is not), and each
/// actual entry's bytes must stay within the matching approved entry's
/// estimate. Empty or uncanonicalizable sets fail closed.
fn write_set_covers(approved: &[WorkspaceWriteBound], actual: &[WorkspaceWriteBound]) -> bool {
    if approved.is_empty() || actual.is_empty() {
        return false;
    }
    actual.iter().all(|entry| {
        let Some(path) = canonical_workspace_relative_path(&entry.path) else {
            return false;
        };
        approved
            .iter()
            .find(|bound| canonical_workspace_relative_path(&bound.path).is_some_and(|p| p == path))
            .is_some_and(|bound| entry.max_bytes <= bound.max_bytes)
    })
}

/// Structured argv intent. `argv[0]` is the program; the rest is argv.
/// An empty program never covers a spawn.
pub fn exec_argv_intent(argv: &[String]) -> EffectIntent {
    match argv.split_first() {
        Some((program, rest)) if !program.is_empty() => EffectIntent::ExecArgv {
            program: program.clone(),
            argv: rest.to_vec(),
        },
        _ => EffectIntent::ExecArgv {
            program: String::new(),
            argv: Vec::new(),
        },
    }
}

/// Exact shell-command intent. The digest is RFC 8785 JCS + sha256 of
/// `{"command": <trimmed command>}` — not a whitespace token prefix.
pub fn shell_command_digest(command: &str) -> String {
    let command = command.trim();
    if command.is_empty() {
        return String::new();
    }
    crate::ArgumentDigest::from_json(&serde_json::json!({ "command": command })).to_string()
}

pub fn shell_exec_intent(dialect: &str, command: &str) -> EffectIntent {
    EffectIntent::ShellExec {
        dialect: dialect.trim().to_string(),
        command_digest: shell_command_digest(command),
    }
}

/// 实际 spawn 是否落在宿主推导的批准界限内；空批准界限永不覆盖任何
/// spawn。策略映射由调用方提供：内置名经它解析，未知名字塌缩为空的
/// 进程界限。
pub fn process_spawn_is_covered(
    policies: &dyn crate::HostToolPolicies,
    tool_name: &str,
    arguments: &Value,
    actual: &EffectIntent,
) -> bool {
    let spec = ToolSpec {
        name: tool_name.into(),
        description: String::new(),
        input_schema: serde_json::json!({"type": "object"}),
        risk: ToolRisk::ProcessExecution,
        output_budget: None,
        roles: Vec::new(),
    };
    policies
        .effect_intent(
            &ToolCall {
                id: String::new(),
                name: tool_name.into(),
                arguments: arguments.clone(),
            },
            &spec,
        )
        .covers(actual)
}

/// Semantic capability a catalog tool offers. Tool-surface policy maps an
/// execution need onto these roles, then resolves names from the catalog.
/// `shell.exec` is an escape hatch, not a verifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolSemanticRole {
    ReadResource,
    Search,
    InspectDiff,
    Verify,
    Mutate,
    EscapeHatch,
}

/// Runtime-facing purpose of one tool call, assigned by the trusted
/// dispatcher before execution. This is deliberately separate from
/// [`ToolSpec::roles`]: catalog roles are model/discovery metadata, while
/// execution attribution may authorize reuse of a world fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolExecutionPurpose {
    /// No trusted purpose was assigned. This is the fail-closed default for
    /// third-party dispatchers and dynamic capability tools.
    #[default]
    Unattributed,
    Observe,
    Search,
    Mutate,
    Verify,
    Control,
    /// Generic process/shell execution. Opaque execution never becomes a
    /// reusable verification merely because producer metadata says so.
    Opaque,
}

/// Whether a host-attributed verifier may be remembered for the current task
/// and whether one of its successful results may be reused. Runtime still
/// binds both modes to the task anchor; exact PASS reuse additionally requires
/// the same user directive, workspace revision, arguments and host-supplied
/// verification identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationReuse {
    #[default]
    None,
    /// Remember the verifier source, but always execute a requested call.
    TaskScoped,
    /// A successful result is deterministic for the complete identity named
    /// by [`ToolExecutionAttribution::verification_identity`]. Hosts must
    /// change that identity whenever the verification recipe, policy,
    /// execution profile or relevant environment changes.
    ExactCurrentWorld,
}

/// Pre-dispatch, host-trusted execution attribution. It contains only
/// bounded identities, never arguments, output bodies or producer metadata.
/// Runtime combines these targets with current task authority; the dispatcher
/// does not decide whether a target is relevant to a task.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ToolExecutionAttribution {
    pub purpose: ToolExecutionPurpose,
    #[serde(default)]
    pub targets: Vec<String>,
    /// Host-trusted identity of the effective operation whose successful
    /// outcome may reconcile an earlier failure. This is deliberately
    /// separate from `ArgumentDigest`: the latter binds the exact submitted
    /// JSON for authority/audit, while this digest is computed after the host
    /// applies semantic defaults (for example an omitted process cwd).
    /// Empty is fail-closed and preserves exact raw-argument matching.
    #[serde(default)]
    pub outcome_equivalence_key: String,
    #[serde(default)]
    pub verification_reuse: VerificationReuse,
    /// SHA-256 identity of host-owned verification recipe material plus every
    /// environment/policy input not already present in the call arguments.
    /// Runtime never needs the raw material. Empty is fail-closed and disables
    /// exact PASS reuse.
    #[serde(default)]
    pub verification_identity: String,
    /// Bounded provenance of the requested recipe, resolved from the single
    /// host recipe table before dispatch. Present only for exact verifiers;
    /// nothing here is model-authorable. `None` is fail-closed and keeps
    /// domain-equivalent PASS reuse disabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification_recipe: Option<VerificationRecipeProvenance>,
}

/// Host-declared identity of one exact verifier recipe plus its coverage
/// domain, if the host registered one. The domain source digest fences the
/// full canonical declaration even when a host accidentally reuses a
/// revision label.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationRecipeProvenance {
    pub recipe_id: String,
    pub recipe_revision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage_domain: Option<String>,
    /// Revision of the domain declaration in the table that produced this
    /// attribution; a meaning bump invalidates older facts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain_declaration_revision: Option<u64>,
    /// Stable SHA-256 digest of the complete canonical host declaration
    /// which introduced the coverage domain. A revision is only a monotonic
    /// label; this digest also fences accidental table recomposition under
    /// the same label. Empty legacy values fail closed at every reuse and
    /// completion boundary.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub domain_source_digest: String,
    /// SHA-256 over the execution profile shared by every member of the
    /// class (platform, architecture, resolved executable, inherited
    /// environment), excluding recipe-specific material. Empty fails
    /// closed: domain-equivalent reuse requires it on both sides.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub class_identity_digest: String,
}

/// Maximum host coverage declarations which may cross the dispatcher /
/// Runtime boundary. The concrete verifier catalog is allowed to use a
/// tighter cap.
pub const MAX_VERIFICATION_COVERAGE_DECLARATIONS: usize = 16;
/// Coverage-domain ids use the same bounded identity envelope as verifier
/// recipe ids.
pub const MAX_VERIFICATION_COVERAGE_DOMAIN_BYTES: usize = 96;

/// Bounded, implementation-agnostic projection of one current host-owned
/// verification coverage declaration.
///
/// Runtime persists this identity in acceptance criteria and receipts, then
/// compares it with a fresh dispatcher projection before accepting coverage.
/// It never needs the concrete recipe table or execution implementation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationCoverageDeclaration {
    pub domain_id: String,
    pub declaration_revision: u64,
    /// Lowercase hexadecimal SHA-256 over the canonical declaration source.
    #[serde(default)]
    pub source_digest: String,
}

impl VerificationCoverageDeclaration {
    /// Strict wire validation. Empty/defaulted legacy identity is never a
    /// current host declaration.
    pub fn is_valid(&self) -> bool {
        !self.domain_id.is_empty()
            && self.domain_id.len() <= MAX_VERIFICATION_COVERAGE_DOMAIN_BYTES
            && self.domain_id.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-')
            })
            && self.declaration_revision > 0
            && self.source_digest.parse::<crate::ContentDigest>().is_ok()
    }
}

impl ToolExecutionAttribution {
    /// Build a canonical bounded attribution. Target order is deterministic,
    /// slash-normalized and de-duplicated so it can safely cross Runtime
    /// boundaries without copying arbitrary call arguments.
    pub fn bounded(
        purpose: ToolExecutionPurpose,
        targets: impl IntoIterator<Item = String>,
        verification_reuse: VerificationReuse,
    ) -> Self {
        let mut targets: Vec<String> = targets
            .into_iter()
            .map(|target| crate::normalize_resource_path(&target))
            .filter(|target| !target.is_empty())
            .collect();
        targets.sort();
        targets.dedup();
        targets.truncate(crate::MAX_RESOURCE_TOUCHES);
        Self {
            purpose,
            targets,
            outcome_equivalence_key: String::new(),
            verification_reuse: if purpose == ToolExecutionPurpose::Verify {
                verification_reuse
            } else {
                VerificationReuse::None
            },
            verification_identity: String::new(),
            verification_recipe: None,
        }
    }

    /// Attach a semantic outcome-equivalence identity derived inside the
    /// trusted host from parsed/effective call inputs. Runtime receives only
    /// the digest, never the raw canonical material.
    pub fn with_outcome_equivalence_material(mut self, material: &str) -> Self {
        let material = material.trim();
        if !material.is_empty() {
            self.outcome_equivalence_key =
                crate::ContentDigest::sha256_bytes(material.as_bytes()).to_string();
        }
        self
    }

    /// A syntactically valid host-stamped equivalence key. Invalid restored
    /// values fail closed instead of participating in failure reconciliation.
    pub fn outcome_equivalence_key(&self) -> Option<&str> {
        self.outcome_equivalence_key
            .parse::<crate::ContentDigest>()
            .ok()
            .map(|_| self.outcome_equivalence_key.as_str())
    }

    /// Attach host-resolved recipe provenance. It sticks only for exact
    /// verifiers whose identity digest was also captured.
    pub fn with_verification_recipe(mut self, provenance: VerificationRecipeProvenance) -> Self {
        if self.purpose == ToolExecutionPurpose::Verify
            && self.verification_reuse == VerificationReuse::ExactCurrentWorld
            && self.exact_verification_identity().is_some()
        {
            self.verification_recipe = Some(provenance);
        }
        self
    }

    pub fn verification_recipe(&self) -> Option<&VerificationRecipeProvenance> {
        self.verification_recipe.as_ref()
    }

    /// Attach the complete host-side equivalence identity for an exact
    /// verifier. The identity is ignored for all other attribution modes.
    pub fn with_verification_identity_material(mut self, identity_material: &str) -> Self {
        if self.purpose == ToolExecutionPurpose::Verify
            && self.verification_reuse == VerificationReuse::ExactCurrentWorld
            && !identity_material.trim().is_empty()
        {
            self.verification_identity =
                crate::ContentDigest::sha256_bytes(identity_material.trim().as_bytes()).to_string();
        }
        self
    }

    pub fn reusable_verification(&self) -> bool {
        self.purpose == ToolExecutionPurpose::Verify
            && matches!(
                self.verification_reuse,
                VerificationReuse::TaskScoped | VerificationReuse::ExactCurrentWorld
            )
    }

    /// Exact PASS reuse is deliberately opt-in and fails closed for direct,
    /// unbounded struct construction or a missing host equivalence identity.
    pub fn exact_verification_identity(&self) -> Option<&str> {
        (self.purpose == ToolExecutionPurpose::Verify
            && self.verification_reuse == VerificationReuse::ExactCurrentWorld
            && !self.verification_identity.is_empty()
            && self
                .verification_identity
                .parse::<crate::ContentDigest>()
                .is_ok())
        .then_some(self.verification_identity.as_str())
    }
}

impl ToolSemanticRole {
    pub fn as_arg(self) -> &'static str {
        match self {
            Self::ReadResource => "read_resource",
            Self::Search => "search",
            Self::InspectDiff => "inspect_diff",
            Self::Verify => "verify",
            Self::Mutate => "mutate",
            Self::EscapeHatch => "escape_hatch",
        }
    }

    /// Parse a `capability.manage` search `role=` argument. Accepts the
    /// snake_case wire name; a few short aliases (`read`, `inspect`,
    /// `escape`) are allowed so the model does not have to guess the
    /// exact identifier.
    pub fn parse_arg(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "read_resource" | "read" => Some(Self::ReadResource),
            "search" => Some(Self::Search),
            "inspect_diff" | "inspect" => Some(Self::InspectDiff),
            "verify" => Some(Self::Verify),
            "mutate" => Some(Self::Mutate),
            "escape_hatch" | "escape" => Some(Self::EscapeHatch),
            _ => None,
        }
    }

    /// Parse an optional `capability.manage search` `role` argument.
    /// Empty/absent is `Ok(None)`. An unknown token is an error so the
    /// model sees a typed refusal instead of a silent unfiltered catalog.
    pub fn parse_search_arg(raw: Option<&str>) -> Result<Option<Self>, String> {
        let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        Self::parse_arg(raw).map(Some).ok_or_else(|| {
            format!(
                "unknown tool role '{raw}' (expected read_resource|search|inspect_diff|verify|mutate|escape_hatch)"
            )
        })
    }

    /// Name fallback for unstamped *legacy builtin* specs. Unknown
    /// external/plugin names have no role — the producer must declare.
    /// Do not default to [`Self::EscapeHatch`] and do not treat `fs.*` /
    /// `git.*` prefixes as a family.
    pub fn from_tool_name(name: &str) -> Option<Self> {
        match name {
            "fs.read" | "artifact.read" | "context.fetch" => Some(Self::ReadResource),
            "fs.list" | "search.grep" | "context.search" | "context.manage" | "code.symbols"
            | CAPABILITY_MANAGE | CAPABILITY_SEARCH => Some(Self::Search),
            "git.diff" | "git.status" | "git.log" | "code.diagnostics" => Some(Self::InspectDiff),
            "verify.run" => Some(Self::Verify),
            "fs.write" | "fs.mkdir" | "edit.replace" | "edit.patch" => Some(Self::Mutate),
            "shell.exec" | "process.run" | "process.session" => Some(Self::EscapeHatch),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub risk: ToolRisk,
    /// Declared model-content cap for this tool's results, in chars. A
    /// tool that produces verbose output declares a smaller budget so the
    /// broker spills sooner; `None` uses the global
    /// `MAX_TOOL_MODEL_CONTENT_CHARS`. Execution is authoritative — the
    /// broker enforces `min(budget, global)` regardless of the declared
    /// value, so a declaration can never exceed the hard cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_budget: Option<usize>,
    /// Semantic capabilities this tool offers. Empty means the catalog
    /// may apply [`ToolSemanticRole::from_tool_name`] for known legacy
    /// builtins; unknown names stay role-less until the producer stamps
    /// them. Policy never guesses plugin semantics from the tool name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<ToolSemanticRole>,
}

impl ToolSpec {
    /// Declared roles, or the legacy-builtin name fallback when the
    /// producer has not stamped any. Unknown names yield an empty set.
    pub fn effective_roles(&self) -> Vec<ToolSemanticRole> {
        if self.roles.is_empty() {
            ToolSemanticRole::from_tool_name(&self.name)
                .into_iter()
                .collect()
        } else {
            let mut roles = self.roles.clone();
            roles.sort();
            roles.dedup();
            roles
        }
    }

    pub fn has_role(&self, role: ToolSemanticRole) -> bool {
        self.effective_roles().contains(&role)
    }

    /// Catalog-discovery control plane (`capability.manage`), not a
    /// workspace grep.
    pub fn is_capability_search(&self) -> bool {
        matches!(self.name.as_str(), CAPABILITY_MANAGE | CAPABILITY_SEARCH)
    }

    /// Compact narrative purpose only. Root schema `description` carries
    /// producer-declared call semantics; property annotations carry units and
    /// identifier roles. Neither is expendable narrative or effect authority.
    pub fn compact_for_model_surface(mut self) -> Self {
        self.description =
            crate::discovery::truncate_chars(&self.description, MAX_TOOL_SURFACE_DESCRIPTION_CHARS);
        self
    }
}

#[derive(PartialEq, Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub arguments: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolOutput {
    pub call_id: String,
    pub tool_name: String,
    pub ok: bool,
    pub summary: String,
    /// Bounded content intended for the next model turn.
    pub model_content: String,
    /// Raw/large output should live here instead of in the prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_ref: Option<String>,
    #[serde(default)]
    pub metadata: Value,
}

impl ToolOutput {
    /// 工具在 `metadata.path` 上盖的工作区相对路径。ingest 只信任这个
    /// 结构化身份；`fs.read` 的 model_content 也会显示 JSON 转义后的路径，
    /// 但那只是给模型复制使用的有界展示，不是身份权威。
    pub fn file_path(&self) -> Option<&str> {
        self.metadata
            .get("path")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|path| !path.is_empty())
    }

    /// 工具在 `metadata.revision` 上盖的内容摘要。
    pub fn file_revision(&self) -> Option<&str> {
        self.metadata
            .get("revision")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|revision| !revision.is_empty())
    }

    /// Inclusive 1-indexed window actually returned by a ranged read.
    /// Missing, zero, or inverted bounds are unknown — never "the whole file".
    pub fn file_line_range(&self) -> Option<(u32, u32)> {
        let start = positive_u32_metadata(&self.metadata, "start_line")?;
        let end = positive_u32_metadata(&self.metadata, "end_line")?;
        (end >= start).then_some((start, end))
    }

    /// Command or argv the producer stamped, used to identity a failed
    /// operation without collapsing every `shell.exec` into one slot.
    pub fn operation_target(&self) -> Option<&str> {
        if let Some(path) = self.file_path() {
            return Some(path);
        }
        if let Some(path) = self
            .metadata
            .get("files")
            .and_then(|value| value.as_array())
            .and_then(|files| files.first())
            .and_then(|file| file.get("path"))
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|path| !path.is_empty())
        {
            return Some(path);
        }
        if let Some(command) = self
            .metadata
            .get("command")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|command| !command.is_empty())
        {
            return Some(command);
        }
        self.metadata
            .get("argv")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|argv| !argv.is_empty())
    }

    /// Explicit verification intent. Never inferred from the tool name or
    /// from command-line needles (`cargo test` is not automatically a
    /// verification, and a verification is not automatically non-mutating).
    pub fn is_verification(&self) -> bool {
        self.metadata
            .get("verification")
            .and_then(|value| value.as_bool())
            == Some(true)
            || self.metadata.get("intent").and_then(|value| value.as_str()) == Some("verify")
    }

    /// Conservative workspace-mutation upper bound. Prefer typed metadata
    /// (`mutates_workspace`, or `_runtime.effect_intent`); builtin names
    /// are a temporary fallback until every producer stamps the flag.
    /// Process execution is treated as may-mutate even when it looks like a
    /// test — verification and mutation are orthogonal.
    pub fn may_mutate_workspace(&self) -> bool {
        if let Some(flag) = self
            .metadata
            .get("mutates_workspace")
            .and_then(|value| value.as_bool())
        {
            return flag;
        }
        if let Some(intent) = self
            .metadata
            .get(RUNTIME_METADATA_KEY)
            .and_then(|value| value.get("effect_intent"))
            .and_then(|value| value.as_str())
        {
            return !matches!(intent, "read_only" | "ReadOnly");
        }
        matches!(
            self.tool_name.as_str(),
            "fs.write"
                | "fs.mkdir"
                | "edit.replace"
                | "edit.patch"
                | "shell.exec"
                | "process.run"
                | "process.session"
        ) || (self.tool_name.starts_with("git.")
            && !matches!(
                self.tool_name.as_str(),
                "git.status" | "git.diff" | "git.log"
            ))
    }

    /// 中轮 WorkingSetSignal 文本：路径单独一行，后面才是正文。
    /// Legacy helper. Heating must use [`Self::resource_touches`], not this
    /// string — stdout must not become hot entities.
    pub fn working_set_signal_text(&self) -> String {
        match self.file_path() {
            Some(path) => format!("{path}\n{}", self.model_content),
            None => self.model_content.clone(),
        }
    }

    /// Trusted structured resources this output touched. Paths come from
    /// `metadata.path` and `metadata.files[].path` only — never from
    /// `model_content` / stdout.
    pub fn resource_touches(&self) -> Vec<crate::ResourceTouch> {
        let mut touches = Vec::new();
        let mut push = |raw: &str, revision: Option<String>| {
            if touches.len() >= crate::MAX_RESOURCE_TOUCHES {
                return;
            }
            let path = crate::normalize_resource_path(raw);
            if path.is_empty()
                || touches
                    .iter()
                    .any(|touch: &crate::ResourceTouch| touch.path == path)
            {
                return;
            }
            touches.push(crate::ResourceTouch { path, revision });
        };
        if let Some(raw) = self.file_path() {
            push(raw, self.file_revision().map(str::to_owned));
        }
        if let Some(files) = self
            .metadata
            .get("files")
            .and_then(|value| value.as_array())
        {
            for file in files {
                let Some(raw) = file.get("path").and_then(|value| value.as_str()) else {
                    continue;
                };
                let revision = file
                    .get("revision")
                    .and_then(|value| value.as_str())
                    .map(str::trim)
                    .filter(|revision| !revision.is_empty())
                    .map(str::to_owned);
                push(raw, revision);
            }
        }
        touches
    }

    /// Handler-native typed execution facts, stamped at construction time
    /// under [`EXECUTION_FACTS_METADATA_KEY`]. Presence short-circuits the
    /// legacy derivation from producer-authority metadata keys; untrusted
    /// producer output loses the key in
    /// [`sanitize_untrusted_producer_output`] before any consumer runs.
    pub fn native_execution_facts(&self) -> Option<crate::execution_facts::ToolExecutionFacts> {
        let value = self.metadata.get(EXECUTION_FACTS_METADATA_KEY)?;
        serde_json::from_value(value.clone()).ok()
    }

    /// Stamp handler-native typed execution facts on this output. Values
    /// must be the handler's own execution truth; this is a trusted-lane
    /// API and mirrors nothing — derivation consumers prefer it verbatim.
    pub fn set_native_execution_facts(
        &mut self,
        facts: crate::execution_facts::ToolExecutionFacts,
    ) {
        let Ok(value) = serde_json::to_value(&facts) else {
            return;
        };
        match self.metadata.as_object_mut() {
            Some(object) => {
                object.insert(EXECUTION_FACTS_METADATA_KEY.into(), value);
            }
            None => {
                self.metadata = serde_json::json!({ EXECUTION_FACTS_METADATA_KEY: value });
            }
        }
    }

    /// Builder form of [`Self::set_native_execution_facts`] for literal
    /// construction sites.
    pub fn with_native_execution_facts(
        mut self,
        facts: crate::execution_facts::ToolExecutionFacts,
    ) -> Self {
        self.set_native_execution_facts(facts);
        self
    }

    /// Trusted failure class. Core writes it under `metadata._runtime`;
    /// top-level `failure_class` is accepted only as a producer hint or
    /// legacy trace.
    pub fn failure_class(&self) -> Option<ToolFailureClass> {
        self.metadata
            .get(RUNTIME_METADATA_KEY)
            .and_then(|value| value.get(TOOL_FAILURE_CLASS_KEY))
            .and_then(|value| value.as_str())
            .and_then(ToolFailureClass::parse)
            .or_else(|| {
                self.metadata
                    .get(TOOL_FAILURE_CLASS_KEY)
                    .and_then(|value| value.as_str())
                    .and_then(ToolFailureClass::parse)
            })
    }

    /// Successful observations with a stamped resource path may heat the
    /// working set. Shell/process stdout without a path must not.
    /// Failed execution results stay on the TurnFrame and must not.
    pub fn heats_working_set(&self) -> bool {
        self.ok && self.failure_class().is_none() && !self.resource_touches().is_empty()
    }

    /// Knowledge-plane mutation footprint. Authority still uses
    /// [`Self::may_mutate_workspace`]; this answers which known resource
    /// facts may have gone stale. A pathless may-mutate process is
    /// `Unknown`, not "every identity is dead".
    ///
    /// A deterministic refusal executed nothing: the mutation is
    /// `NotApplied`, so no fact went stale and the workspace revision
    /// must not advance (mutation outcome and observation
    /// are separate truths — the refusal's `path`+`revision` stamp is
    /// still a trusted observation).
    pub fn mutation_footprint(&self) -> crate::MutationFootprint {
        if !self.may_mutate_workspace() {
            return crate::MutationFootprint::None;
        }
        if !self.ok
            && self
                .failure_class()
                .is_some_and(|class| class.nothing_executed())
        {
            return crate::MutationFootprint::None;
        }
        let touches = self.resource_touches();
        if touches.is_empty() {
            crate::MutationFootprint::Unknown
        } else {
            crate::MutationFootprint::Known(touches)
        }
    }

    /// 失败域 = 类别 × 工具。process/shell 的 `PathNotFound` 是"程序没
    /// 找到"（ExecutableResolution），文件工具的同名类别是路径身份问题
    /// （ResourcePath）；其余按 [`ToolFailureClass::failure_domain`]。
    pub fn failure_domain(&self) -> ToolFailureDomain {
        let Some(class) = self.failure_class() else {
            return ToolFailureDomain::NonDeterministic;
        };
        if matches!(class, ToolFailureClass::PathNotFound)
            && matches!(
                self.tool_name.as_str(),
                "process.run" | "shell.exec" | "process.session" | "verify.run"
            )
        {
            return ToolFailureDomain::ExecutableResolution;
        }
        class.failure_domain()
    }
}

/// Metadata key for [`ToolFailureClass`]. Producers must not set `retryable`.
pub const TOOL_FAILURE_CLASS_KEY: &str = "failure_class";
/// Optional bounded corrective fact for the next model turn.
pub const TOOL_RECOVERY_HINT_KEY: &str = "recovery_hint";
/// Hard cap on `recovery_hint` characters.
pub const TOOL_RECOVERY_HINT_MAX_CHARS: usize = 256;
/// Core-owned diagnosis object. Producers cannot write this key; the output
/// authority strips it and writes the trusted copy.
/// Reserved metadata key carrying handler-native typed
/// [`crate::ToolExecutionFacts`]. Only operator-trusted handlers stamp it at
/// construction time; [`sanitize_untrusted_producer_output`] strips it from
/// untrusted producer output, so presence implies a trusted producer lane.
pub const EXECUTION_FACTS_METADATA_KEY: &str = "_execution_facts";

pub const RUNTIME_METADATA_KEY: &str = "_runtime";
const RESERVED_RUNTIME_METADATA_KEYS: &[&str] = &[
    RUNTIME_METADATA_KEY,
    EXECUTION_FACTS_METADATA_KEY,
    TOOL_FAILURE_CLASS_KEY,
    TOOL_RECOVERY_HINT_KEY,
    "retryable",
];

/// Trusted, model-facing cause of a tool refusal or failed execution.
///
/// The kernel/runtime projects this class. A producer must not mark its own
/// failure retryable or widen authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolFailureClass {
    ShellDialectMismatch,
    CommandUnavailable,
    MissingProjectMarker,
    /// The trusted handler refused the mutation at a revision
    /// compare-and-swap. The resource moved since the model read it, so a
    /// real reconciliation (fresh read, then re-edit) is still owed; the
    /// failure keeps its completion-debt semantics and lineage.
    StaleRevision,
    /// The trusted handler refused because no unique exact anchor matched.
    /// An attempt incident: the instruction was malformed, the target
    /// resource is untouched and needs no reconciliation.
    NoExactMatch,
    /// The trusted handler refused because the anchor matched more than one
    /// location. An attempt incident: the instruction was ambiguous, the
    /// target resource is untouched.
    AmbiguousMatch,
    /// A search tool found no match. Read-only by construction.
    NoSearchMatch,
    ProcessExit,
    VerificationFailure,
    Timeout,
    Cancellation,
    /// The trusted handler refused because the path resolves inside a hidden
    /// boundary. An attempt incident: nothing was read or written, and the
    /// boundary itself is not task work.
    HiddenPath,
    /// A path precondition failed. A missing parent or a missing task-rooted
    /// read target is a real resource reconciliation, so the failure keeps
    /// its completion-debt semantics (recoverable through the typed
    /// directory-recovery surface for writes). A trusted, unrooted
    /// observation/search miss may instead remain a revision-bound negative
    /// fact without becoming task debt.
    PathNotFound,
    /// Core rejected the call against the immutable model surface before
    /// approval or dispatch. It is an attempt incident, not evidence that task
    /// work or an effect remains unresolved.
    SurfaceUnavailable,
    /// Arguments do not match the tool's compiled round-surface schema
    /// (missing/extra fields, wrong type, out-of-bounds, unsupported shape).
    /// A typed no-dispatch result: never reaches approval or the effect
    /// journal and never opens completion debt.
    SchemaMismatch,
    InvalidRequest,
    /// The runtime refused to dispatch: this call is byte-identical to a
    /// deterministic refusal against unchanged file identities, so
    /// executing it again cannot produce a new result.
    DuplicateNoProgress,
    /// The approval gate denied (or failed to authorize) the call. A typed
    /// no-dispatch result: consumers must read this class instead of
    /// pattern-matching refusal prose in tool output text.
    ApprovalDenied,
    Io,
}

/// Stable evaluated-surface digest: SHA-256 over the sorted
/// `(name, canonical input schema)` pairs of a dispatcher's current model
/// surface. Order-independent and schema-shape-sensitive, so a persisted
/// digest detects any surface drift — a tool added, removed, or with a
/// changed input schema. Lives in contracts so every composition root
/// (conformance checks, eval manifests) shares one derivation.
pub fn surface_digest(specs: &[ToolSpec]) -> String {
    use sha2::{Digest, Sha256};
    let mut pairs: Vec<(&str, String)> = specs
        .iter()
        .map(|spec| {
            (
                spec.name.as_str(),
                serde_json::to_string(&spec.input_schema)
                    .expect("a ToolSpec input schema always serializes"),
            )
        })
        .collect();
    pairs.sort_unstable();
    let mut hasher = Sha256::new();
    for (name, schema) in pairs {
        hasher.update(name.as_bytes());
        hasher.update(b" ");
        hasher.update(schema.as_bytes());
        hasher.update(b" ");
    }
    format!("{:x}", hasher.finalize())
}

impl ToolFailureClass {
    /// True when the typed refusal proves that the model's instruction was
    /// defective and the target resource is untouched: the trusted handler
    /// refused on instruction quality (a missing or ambiguous anchor, a
    /// hidden boundary) before any effect, and no resource reconciliation
    /// is owed. Such a refusal is an attempt incident — visible in the
    /// model-visible result and the bounded negative-fact table — and never
    /// opens completion debt. Refusals that signal a real resource state to
    /// reconcile (a moved revision, a missing path) and classes that spawn
    /// a process or end in an unknown state keep their debt semantics.
    pub const fn proves_no_effect(self) -> bool {
        matches!(
            self,
            Self::NoExactMatch | Self::AmbiguousMatch | Self::NoSearchMatch | Self::HiddenPath
        )
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ShellDialectMismatch => "shell_dialect_mismatch",
            Self::CommandUnavailable => "command_unavailable",
            Self::MissingProjectMarker => "missing_project_marker",
            Self::StaleRevision => "stale_revision",
            Self::NoExactMatch => "no_exact_match",
            Self::AmbiguousMatch => "ambiguous_match",
            Self::NoSearchMatch => "no_search_match",
            Self::ProcessExit => "process_exit",
            Self::VerificationFailure => "verification_failure",
            Self::Timeout => "timeout",
            Self::Cancellation => "cancellation",
            Self::HiddenPath => "hidden_path",
            Self::PathNotFound => "path_not_found",
            Self::SurfaceUnavailable => "surface_unavailable",
            Self::SchemaMismatch => "schema_mismatch",
            Self::InvalidRequest => "invalid_request",
            Self::DuplicateNoProgress => "duplicate_no_progress",
            Self::ApprovalDenied => "approval_denied",
            Self::Io => "io",
        }
    }

    pub const fn default_recovery_hint(self) -> &'static str {
        match self {
            Self::ShellDialectMismatch => {
                "Use the selected shell dialect named in the shell.exec schema."
            }
            Self::CommandUnavailable => {
                "The command is not available in this shell; pick another command or process.run."
            }
            Self::MissingProjectMarker => {
                "The expected project manifest is absent; do not invent one."
            }
            Self::StaleRevision => {
                "Re-read the file and retry with the current revision. Matching stays exact."
            }
            Self::NoExactMatch => {
                "Re-read and supply an exact unique anchor. Matching stays exact."
            }
            Self::AmbiguousMatch => {
                "Supply occurrence or a unique exact anchor. Matching stays exact."
            }
            Self::NoSearchMatch => "Broaden or change the query; do not invent missing files.",
            Self::ProcessExit => "Inspect the bounded output and fix the command or code.",
            Self::VerificationFailure => {
                "Hidden verification failed; inspect the remaining assertions."
            }
            Self::Timeout => "Narrow the command or raise the timeout within the schema cap.",
            Self::Cancellation => "The operation was cancelled; do not assume it finished.",
            Self::HiddenPath => "Use artifact.read or git.* instead of ordinary file tools.",
            Self::PathNotFound => {
                "Use a path that exists in the parent listing; do not invent manifests."
            }
            Self::SurfaceUnavailable => {
                "Discover or load the tool, then use only a schema present on the next captured surface."
            }
            Self::SchemaMismatch => {
                "Fix the arguments to match the tool schema exactly: keys, types, enums and bounds."
            }
            Self::InvalidRequest => "Fix the arguments against the tool schema.",
            Self::DuplicateNoProgress => {
                "This exact call already failed deterministically and the files are unchanged. Change the arguments, re-read the target, or finish with the current state."
            }
            Self::ApprovalDenied => {
                "The operator or policy denied this call. Request the grant or adjust the task; do not retry the same call."
            }
            Self::Io => "Retry only after checking the path and workspace confinement.",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "shell_dialect_mismatch" => Self::ShellDialectMismatch,
            "command_unavailable" => Self::CommandUnavailable,
            "missing_project_marker" => Self::MissingProjectMarker,
            "stale_revision" => Self::StaleRevision,
            "no_exact_match" => Self::NoExactMatch,
            "ambiguous_match" => Self::AmbiguousMatch,
            "no_search_match" => Self::NoSearchMatch,
            "process_exit" => Self::ProcessExit,
            "verification_failure" => Self::VerificationFailure,
            "timeout" => Self::Timeout,
            "cancellation" => Self::Cancellation,
            "hidden_path" => Self::HiddenPath,
            "path_not_found" => Self::PathNotFound,
            "surface_unavailable" => Self::SurfaceUnavailable,
            "schema_mismatch" => Self::SchemaMismatch,
            "invalid_request" => Self::InvalidRequest,
            "duplicate_no_progress" => Self::DuplicateNoProgress,
            "approval_denied" => Self::ApprovalDenied,
            "io" => Self::Io,
            _ => return None,
        })
    }

    /// Whether this failure class proves the tool never touched the
    /// world: the operation was refused before any side effect. Such a
    /// refusal is `NotApplied` — no fact went stale — while its stamped
    /// `path`+`revision` stays a trusted observation.
    /// Process/verification/timeout/cancellation/io classes may have
    /// partial side effects and stay conservative.
    pub const fn nothing_executed(self) -> bool {
        matches!(
            self,
            Self::ShellDialectMismatch
                | Self::CommandUnavailable
                | Self::MissingProjectMarker
                | Self::StaleRevision
                | Self::NoExactMatch
                | Self::AmbiguousMatch
                | Self::PathNotFound
                | Self::SurfaceUnavailable
                | Self::SchemaMismatch
                | Self::InvalidRequest
                | Self::HiddenPath
                | Self::DuplicateNoProgress
        )
    }

    /// FailureDomain：这条失败依赖哪组前置条件。与 [`ToolFailureClass`]
    /// （"错在哪"）正交——域回答"重试等价性取决于什么"。只有确定性域
    /// 才可能构成可证明等价的重试域；非确定域的重试天然可能产生不同
    /// 结果，只能软性压制，永不硬拒绝。
    pub const fn failure_domain(self) -> ToolFailureDomain {
        match self {
            Self::ShellDialectMismatch | Self::CommandUnavailable => {
                ToolFailureDomain::ExecutableResolution
            }
            Self::MissingProjectMarker => ToolFailureDomain::ProjectMarker,
            Self::StaleRevision => ToolFailureDomain::EditTarget,
            Self::NoExactMatch
            | Self::AmbiguousMatch
            | Self::NoSearchMatch
            | Self::HiddenPath
            | Self::PathNotFound => ToolFailureDomain::ResourcePath,
            Self::SurfaceUnavailable => ToolFailureDomain::NonDeterministic,
            Self::ProcessExit
            | Self::VerificationFailure
            | Self::Timeout
            | Self::Cancellation
            | Self::DuplicateNoProgress
            | Self::InvalidRequest
            | Self::SchemaMismatch
            | Self::ApprovalDenied
            | Self::Io => ToolFailureDomain::NonDeterministic,
        }
    }
}

/// 失败域枚举，见 [`ToolFailureClass::failure_domain`]。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolFailureDomain {
    /// 程序解析：argv0 × cwd × 环境。同参数 + 世界版本未推进时重试
    /// 可证等价（进程/外壳工具的 program-not-found 属于这里）。
    ExecutableResolution,
    /// 编辑目标身份：path@被拒revision。仅当该文件以新身份存在时解除。
    EditTarget,
    /// 资源路径身份：path@digest / 锚点匹配 / 搜索命中。
    ResourcePath,
    /// 项目标记缺失：manifest 级前置条件，模型不得自行补造。
    ProjectMarker,
    /// 时间、调度或退出码相关：不可证等价。
    #[default]
    NonDeterministic,
}

impl ToolFailureDomain {
    /// 与 serde wire 名一致的 snake_case 标识，用于 TASK PROGRESS 的
    /// 义务警告行与事件文本。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ExecutableResolution => "executable_resolution",
            Self::EditTarget => "edit_target",
            Self::ResourcePath => "resource_path",
            Self::ProjectMarker => "project_marker",
            Self::NonDeterministic => "non_deterministic",
        }
    }
}

/// 义务账目事件的类型。warning_surfaced 暂缺——警告行
/// 目前只渲染进 TASK PROGRESS，不经过观察管线，无法在此出账。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObligationEventKind {
    /// 失败输出首次开出一个 blocker 血统。
    #[default]
    Opened,
    /// 同血统同 epoch 的再次失败。
    Attempted,
    /// 前置指纹变化：epoch 推进，血统与累计账目保持。
    PreconditionChanged,
    /// blocker 特定的证明到达（如同指纹成功、目标以新身份落地）。
    Resolved,
    /// Legacy event from checkpoints/traces that discarded a row when the
    /// old ledger cap was exceeded. Current runtimes fail closed with
    /// [`Self::Overflowed`] instead.
    Dropped,
    /// An unresolved identity exceeded the checkpoint hot-set capacity. Its
    /// body-free identity remains in the durable event; checkpoint state
    /// carries a typed omitted-count sentinel that continues to block task
    /// completion unless explicit operator authority overrides it or a new
    /// task starts with fresh execution state.
    Overflowed,
}

/// 义务账本的一条有界账目（不含任何工具正文）。scope_digest 是跨
/// epoch 稳定的血统身份；epoch/attempts/total 支撑
/// max_attempts_per_epoch 与 max_total_attempts_per_lineage 指标。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ExecutionObligationEvent {
    pub kind: ObligationEventKind,
    pub domain: ToolFailureDomain,
    pub scope_digest: String,
    pub epoch: u32,
    pub attempts_in_epoch: u32,
    pub total_attempts: u32,
}

/// Insert `failure_class` and strip any producer-supplied `retryable` flag.
pub fn attach_failure_class(metadata: &mut Value, class: ToolFailureClass) {
    let object = match metadata {
        Value::Object(map) => map,
        _ => {
            *metadata = serde_json::json!({});
            metadata
                .as_object_mut()
                .expect("empty object is always an object")
        }
    };
    object.insert(
        TOOL_FAILURE_CLASS_KEY.into(),
        Value::String(class.as_str().into()),
    );
    object.remove("retryable");
    object
        .entry(TOOL_RECOVERY_HINT_KEY.to_string())
        .or_insert_with(|| Value::String(class.default_recovery_hint().into()));
    if let Some(Value::String(hint)) = object.get_mut(TOOL_RECOVERY_HINT_KEY) {
        let bounded: String = hint.chars().take(TOOL_RECOVERY_HINT_MAX_CHARS).collect();
        *hint = bounded;
    }
}

/// Bounded failed tool result with a trusted class. `ok` is always false.
pub fn tool_failure_output(
    call_id: impl Into<String>,
    tool_name: impl Into<String>,
    class: ToolFailureClass,
    summary: impl Into<String>,
    model_content: impl Into<String>,
    mut metadata: Value,
) -> ToolOutput {
    attach_failure_class(&mut metadata, class);
    ToolOutput {
        call_id: call_id.into(),
        tool_name: tool_name.into(),
        ok: false,
        summary: summary.into(),
        model_content: model_content.into(),
        artifact_ref: None,
        metadata,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeDiagnosis {
    pub class: ToolFailureClass,
    pub hint: String,
}

/// Strip producer `_runtime` / `failure_class` / `recovery_hint` / `retryable`
/// and return the Core-owned diagnosis to write back after output bounding.
pub fn take_runtime_diagnosis(output: &mut ToolOutput) -> Option<RuntimeDiagnosis> {
    // `_runtime` is Core-owned: ignore any producer copy. First-party tools
    // pass a typed class via the top-level producer hint.
    let producer_class = output
        .metadata
        .get(TOOL_FAILURE_CLASS_KEY)
        .and_then(|value| value.as_str())
        .and_then(ToolFailureClass::parse);
    let producer_hint = output
        .metadata
        .get(TOOL_RECOVERY_HINT_KEY)
        .and_then(|value| value.as_str())
        .map(|hint| {
            hint.chars()
                .take(TOOL_RECOVERY_HINT_MAX_CHARS)
                .collect::<String>()
        })
        .filter(|hint| !hint.is_empty());
    strip_reserved_runtime_metadata(&mut output.metadata);
    let class = producer_class.or_else(|| {
        if output.ok {
            None
        } else {
            Some(failure_class_from_message(&format!(
                "{}\n{}",
                output.summary, output.model_content
            )))
        }
    })?;
    Some(RuntimeDiagnosis {
        hint: producer_hint.unwrap_or_else(|| class.default_recovery_hint().to_string()),
        class,
    })
}

/// Write trusted `_runtime` and a model-visible header. Call after the
/// output broker has bounded producer fields.
pub fn apply_runtime_diagnosis(output: &mut ToolOutput, diagnosis: Option<RuntimeDiagnosis>) {
    let diagnosis = match diagnosis {
        Some(diagnosis) => diagnosis,
        None if !output.ok => {
            let class = failure_class_from_message(&format!(
                "{}\n{}",
                output.summary, output.model_content
            ));
            RuntimeDiagnosis {
                hint: class.default_recovery_hint().to_string(),
                class,
            }
        }
        None => return,
    };
    write_runtime_metadata(&mut output.metadata, diagnosis.class, &diagnosis.hint);
    prepend_runtime_failure_header(&mut output.model_content, diagnosis.class, &diagnosis.hint);
}

fn strip_reserved_runtime_metadata(metadata: &mut Value) {
    strip_metadata_keys(metadata, RESERVED_RUNTIME_METADATA_KEYS);
}

fn positive_u32_metadata(metadata: &Value, key: &str) -> Option<u32> {
    metadata
        .get(key)
        .and_then(Value::as_u64)
        .filter(|value| *value >= 1 && *value <= u64::from(u32::MAX))
        .map(|value| value as u32)
}

fn strip_metadata_keys(metadata: &mut Value, keys: &[&str]) {
    let Some(object) = metadata.as_object_mut() else {
        return;
    };
    for key in keys {
        object.remove(*key);
    }
}

/// Producer-stamped metadata 键：一旦保留，就会经由 [`ToolOutput`] 的
/// 访问器（`file_path` / `file_revision` / `file_line_range` /
/// `resource_touches` / `is_verification` / `may_mutate_workspace`）变成受信
/// Runtime 事实（ResourceFact、read window、Verification、WorkingSetSignal、
/// mutation 上界）。只有 operator-trusted 的 builtin host 允许盖章这些键。
pub const PRODUCER_AUTHORITY_METADATA_KEYS: &[&str] = &[
    "path",
    "revision",
    "files",
    "verification",
    "intent",
    "mutates_workspace",
    "start_line",
    "end_line",
    "covers_file",
];

/// 动态 Capability 输出的统一净化（fail-closed）：先剥
/// reserved 键（否则 [`take_runtime_diagnosis`] 会先读走 producer 自选
/// 的 failure_class，handler 原生事实键也在此列），再剥权威键。
/// untrusted producer 只留下
/// summary / model_content / artifact_ref 与无权威语义的自由键。
pub fn sanitize_untrusted_producer_output(output: &mut ToolOutput) {
    strip_metadata_keys(&mut output.metadata, RESERVED_RUNTIME_METADATA_KEYS);
    strip_metadata_keys(&mut output.metadata, PRODUCER_AUTHORITY_METADATA_KEYS);
}

fn write_runtime_metadata(metadata: &mut Value, class: ToolFailureClass, hint: &str) {
    let object = match metadata {
        Value::Object(map) => map,
        _ => {
            *metadata = serde_json::json!({});
            metadata
                .as_object_mut()
                .expect("empty object is always an object")
        }
    };
    let hint: String = hint.chars().take(TOOL_RECOVERY_HINT_MAX_CHARS).collect();
    object.insert(
        RUNTIME_METADATA_KEY.into(),
        serde_json::json!({
            TOOL_FAILURE_CLASS_KEY: class.as_str(),
            TOOL_RECOVERY_HINT_KEY: hint,
        }),
    );
}

fn prepend_runtime_failure_header(content: &mut String, class: ToolFailureClass, hint: &str) {
    if content.starts_with("runtime_failure:") {
        return;
    }
    let hint: String = hint.chars().take(TOOL_RECOVERY_HINT_MAX_CHARS).collect();
    let header = format!(
        "runtime_failure:\nclass={}\nhint={}\n\n",
        class.as_str(),
        hint
    );
    content.insert_str(0, &header);
}

/// Classify an [`AgentError`] that escaped as `Err` instead of a typed tool
/// result. Prefer returning [`tool_failure_output`] from tools so recovery
/// facts survive; this path is the kernel's last projection.
pub fn failure_class_from_agent_error(error: &crate::AgentError) -> ToolFailureClass {
    use crate::AgentError;
    match error {
        AgentError::Cancelled => ToolFailureClass::Cancellation,
        AgentError::InvalidRequest(message) => failure_class_from_message(message),
        AgentError::Io(_) => ToolFailureClass::Io,
        AgentError::Tool(message) => failure_class_from_message(message),
        _ => failure_class_from_message(&error.to_string()),
    }
}

/// True when a workspace/tool I/O string is a missing path.
///
/// Windows confined opens often display as `NTSTATUS 0xc0000034` /
/// `0xc000003a` without the words "not found".
pub fn message_looks_like_not_found(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    m.contains("not found")
        || m.contains("no such file")
        || m.contains("cannot find")
        || m.contains("os error 2")
        || m.contains("os error 3")
        || m.contains("ntstatus 0xc0000034")
        || m.contains("ntstatus 0xc000003a")
}

/// Best-effort classification from a free-text error. Used when a tool or
/// the kernel only has a string.
pub fn failure_class_from_message(message: &str) -> ToolFailureClass {
    let m = message.to_ascii_lowercase();
    // ApprovalDenied is an authoritative no-dispatch fact. Only Core's
    // approval verdict may stamp it; external stderr/prose cannot create it.
    if m.contains("cancelled") {
        ToolFailureClass::Cancellation
    } else if m.contains("timed out") || m.contains("timeout") {
        ToolFailureClass::Timeout
    } else if m.contains("base_revision") || m.contains("stale_revision") {
        ToolFailureClass::StaleRevision
    } else if m.contains("disambiguate") || m.contains("ambiguous") {
        ToolFailureClass::AmbiguousMatch
    } else if m.contains("appears 0") || m.contains("no_exact_match") || m.contains("no exact") {
        ToolFailureClass::NoExactMatch
    } else if m.contains("hidden_path") || (m.contains(".focus-agent") && m.contains("not allowed"))
    {
        ToolFailureClass::HiddenPath
    } else if message_looks_like_not_found(message) {
        ToolFailureClass::PathNotFound
    } else if m.contains("i/o error") || m.contains("io error") {
        ToolFailureClass::Io
    } else {
        ToolFailureClass::InvalidRequest
    }
}

/// What happens to a tool result after the turn: whether it becomes a new
/// long-term observation or stays transient.
///
/// Context retrieval (`context.search` / `context.inspect` / `context.fetch`)
/// is a transient store read: it must make evidence visible to the current
/// turn without duplicating it under a new observation id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ToolResultDisposition {
    /// Persist the result as a new `ToolObservation` (default).
    #[default]
    PersistObservation,
    /// The result is visible to the current turn only; it is not persisted
    /// as a new observation. Access stamps (last_access, GC epoch) are still
    /// recorded by the engine where the read happened.
    TransientNoPersist,
    /// The result is visible to the current turn only and is not persisted
    /// as a new observation — but the referenced item itself receives a
    /// lifecycle/access event (`context.admit`: the item re-enters the
    /// working set under its original id, one transition). Persisting the
    /// directive result would duplicate the admitted item under a new id,
    /// so the event *is* the record.
    AccessEventOnly,
}

/// Core-issued recovery identity attached only to a side-effecting dispatch.
///
/// This is evidence metadata, not an authority grant: committing still
/// requires the matching Core-held lease and current authority epoch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationEffectContext {
    pub identity: ToolOperationIdentity,
    pub effect_id: EffectId,
}

impl OperationEffectContext {
    pub fn validate(&self) -> Result<(), String> {
        self.identity.validate()?;
        if self.effect_id.0.is_nil() {
            return Err("operation effect context contains a nil effect id".into());
        }
        Ok(())
    }
}

/// Builtin tools that mutate the world inside a child before the operation
/// completes. They are an explicit non-transactional exception:
/// Core identity is required before spawn, spawn/exit is journaled,
/// cancellation kills the tree, and mutations already performed are never
/// rolled back. They must return [`ToolOutcome::Value`], never a prepared
/// effect.
pub fn is_non_transactional_process_tool(name: &str) -> bool {
    matches!(
        name,
        "shell.exec" | "process.run" | "process.session" | "verify.run"
    )
}

/// Process tools already mutate inside the child. Staging a prepared effect
/// would lie that Core can still roll the world back.
pub fn reject_staged_effect_for_process_tool(
    tool_name: &str,
    outcome: ToolOutcome,
) -> AgentResult<ToolOutcome> {
    if is_non_transactional_process_tool(tool_name)
        && matches!(outcome, ToolOutcome::PreparedEffect { .. })
    {
        return Err(AgentError::InvalidRequest(
            "non-transactional process tools cannot stage a prepared effect; child mutations are not rolled back".into(),
        ));
    }
    Ok(outcome)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolExecutionRequest {
    pub run_id: RunId,
    pub call: ToolCall,
    /// Stable identity for a side-effecting operation, issued and persisted
    /// by Core before dispatch. Read-only calls carry `None`.
    /// `shell.exec` / `process.run` / `process.session` / `verify.run` must carry `Some`
    /// ([`is_non_transactional_process_tool`]); a missing identity fails
    /// closed before spawn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect_context: Option<OperationEffectContext>,
    /// Cooperative cancellation handle for this execution (kill long-running
    /// processes, abort expensive searches). Not serialized.
    #[serde(skip)]
    pub cancel: CancellationToken,
}

impl ToolExecutionRequest {
    /// Validate all duplicated request identity before a dispatcher trusts it
    /// as recovery evidence. Tool risk remains policy-owned and is therefore
    /// intentionally not inferred here.
    pub fn validate(&self) -> Result<(), String> {
        let Some(context) = &self.effect_context else {
            if is_non_transactional_process_tool(&self.call.name) {
                return Err(
                    "non-transactional process tools require a Core-issued effect context".into(),
                );
            }
            return Ok(());
        };
        context.validate()?;
        if context.identity.run_id != self.run_id
            || context.identity.call_id != self.call.id
            || context.identity.tool_name != self.call.name
            || context.identity.argument_digest
                != crate::ArgumentDigest::from_json(&self.call.arguments)
        {
            return Err("operation effect context does not match the tool request".into());
        }
        Ok(())
    }
}

/// One canonical actual workspace write a prepared effect will perform:
/// the real relative path and the real byte count of the content being
/// written. A topology-only effect reports zero bytes for its exact path.
/// Unlike [`WorkspaceWriteBound::max_bytes`] this is not an estimate — it is
/// measured from what was actually staged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActualWorkspaceWrite {
    pub path: String,
    pub bytes: u64,
}

/// A side effect a tool prepared but did not yet apply.
///
/// The tool's *computation* (reading, diffing, staging a temp file) happens
/// inside execution; the *side-effect commit* is owned by the runtime. The
/// actor validates the operation against the generation fence and only then
/// calls `commit`; a stale operation (cancelled or superseded) must call
/// `rollback` so the staged effect never lands. This is what makes tool
/// cancellation safe: the actor can stop a stale mutation before it touches
/// the filesystem, the git index, an outbox or an external API.
#[async_trait::async_trait]
pub trait Effect: Send + Sync {
    /// Human-readable description for events and logs.
    fn describe(&self) -> String;
    /// Canonical actual workspace writes this effect will perform
    /// (Actual ⊆ Approved at commit). `None` (the default)
    /// means this effect cannot conservatively describe its targets, so
    /// the commit-time containment check is skipped for it; trusted
    /// builtin write effects report `Some`. Bytes are the *real* staged
    /// sizes, not approval-time estimates.
    fn actual_workspace_writes(&self) -> Option<Vec<ActualWorkspaceWrite>> {
        None
    }
    fn actual_project_memory_write(&self) -> Option<&crate::ProjectMemoryWrite> {
        None
    }
    /// Apply the prepared effect (atomic rename, outbox send, ...) and
    /// return the ACI v2 receipt: what happened to the world, how durably
    /// it is recorded, and the evidence reference. `NotApplied` leaves the
    /// world unchanged; `Applied` with `DurabilityFailed` means something
    /// landed but the operation is not durably complete (for example, a
    /// journal failure or a partial sequential composite) — the runtime
    /// must treat that as a degraded/recovery state, never as "nothing
    /// happened"; `Unknown` is for remote operations whose applied state
    /// can never be learned back.
    async fn commit(self: Box<Self>) -> EffectReceipt;
    /// Undo the preparation: the effect must not land.
    ///
    /// `Ok(())` is a settlement claim: every preparation owned by this
    /// effect has been cleaned up and every rollback record the effect
    /// requires has been durably confirmed. A cleanup, journal, or bounded
    /// execution failure must return [`AgentError::RecoveryRequired`]
    /// instead of pretending the preparation was rolled back.
    async fn rollback(self: Box<Self>, reason: &str) -> AgentResult<()>;
}

/// The durable acknowledgement settlement an effect broker persists across
/// the ACK/Core-terminal crash window. It preserves the receipt category so
/// recovery can never strengthen a weaker truth: an `Unknown` or
/// `Applied { durability: DurabilityFailed }` dispatch must not come back as
/// durable success. Unknown future variants are rejected by deserialization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EffectAckSettlement {
    NotApplied,
    Applied { durability: EffectDurability },
    Unknown,
}

impl EffectAckSettlement {
    /// A short human-readable label for logs and audit summaries.
    pub fn label(&self) -> &'static str {
        match self {
            Self::NotApplied => "not_applied",
            Self::Applied {
                durability: EffectDurability::Durable,
            } => "applied_durable",
            Self::Applied {
                durability: EffectDurability::DurabilityFailed(_),
            } => "applied_durability_failed",
            Self::Unknown => "unknown",
        }
    }
}

/// How durably an applied effect is recorded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum EffectDurability {
    /// Fully recorded; the world and the journal agree.
    Durable,
    /// The effect landed but the operation cannot be treated as durably
    /// complete. This includes a failed journal write and a sequential
    /// composite that stopped after an earlier sub-effect had already
    /// landed. Recovery is required.
    DurabilityFailed(String),
}

/// The outcome of committing a staged effect (ACI v2, compatibility order
/// step 5): what happened to the world, how durably it is recorded, and
/// the evidence reference. Single-effect `EffectCommitError` semantics are
/// preserved: `NotApplied` and `AppliedButDurabilityFailed` map one-to-one.
/// A sequential composite may also synthesize `DurabilityFailed` when it
/// cannot truthfully report `NotApplied` after an earlier child landed.
/// The receipt carries those states in one typed, serializable,
/// evidence-bearing shape.
/// Errors travel as message strings (receipts are result envelopes for
/// events and logs, not error objects).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum EffectReceipt {
    /// The effect did not land; there is nothing to recover.
    NotApplied { error: String },
    /// The effect landed. `evidence` is a stable change id / reference for
    /// review or recovery (e.g. the workspace mutation transaction id).
    Applied {
        durability: EffectDurability,
        evidence: Option<String>,
    },
    /// The terminal settlement is unknowable. This covers a remote operation
    /// whose applied result never returned and a local composite whose target
    /// was not applied but whose remaining prepared cleanup could not be
    /// confirmed. Never blindly retry without recovery/idempotency evidence.
    Unknown { error: String },
}

impl EffectReceipt {
    /// A short human-readable summary for logs and model-facing messages.
    pub fn summary(&self) -> String {
        match self {
            Self::NotApplied { error } => format!("effect not applied: {error}"),
            Self::Applied {
                durability: EffectDurability::Durable,
                ..
            } => "effect applied".to_string(),
            Self::Applied {
                durability: EffectDurability::DurabilityFailed(error),
                ..
            } => format!("effect applied but recovery is required: {error}"),
            Self::Unknown { error } => format!("effect terminal state unknown: {error}"),
        }
    }
}

impl From<EffectCommitError> for EffectReceipt {
    fn from(error: EffectCommitError) -> Self {
        match error {
            EffectCommitError::NotApplied(error) => Self::NotApplied {
                error: error.to_string(),
            },
            EffectCommitError::AppliedButDurabilityFailed(error) => Self::Applied {
                durability: EffectDurability::DurabilityFailed(error.to_string()),
                evidence: None,
            },
        }
    }
}

/// Several trusted, already-prepared effects committed in order as one
/// operation. Multi-file builtin edits use this today. Process wire effects
/// may reuse this composite only after the host has proved each child's
/// actual intent is covered by the approved invocation bound.
/// Each sub-effect is itself atomic; a mid-list failure stops the rest and
/// rolls back every unattempted preparation. Effects already committed stay
/// committed (they are separate atomic operations, not one transaction), so
/// the aggregate reports `Applied` plus `DurabilityFailed` whenever a later
/// `NotApplied`/`Unknown` receipt follows an earlier application. Evidence
/// references are aggregated under a hard bound for recovery.
#[async_trait::async_trait]
impl Effect for Vec<Box<dyn Effect>> {
    fn describe(&self) -> String {
        format!("composite of {} staged effects", self.len())
    }

    fn actual_workspace_writes(&self) -> Option<Vec<ActualWorkspaceWrite>> {
        // Aggregate children; one non-reporting child makes the whole
        // composite non-reporting (never guess a partial target set).
        let mut writes = Vec::new();
        for effect in self {
            writes.extend(effect.actual_workspace_writes()?);
        }
        Some(writes)
    }

    async fn commit(self: Box<Self>) -> EffectReceipt {
        let mut effects = (*self).into_iter();
        let mut evidence = CompositeEvidence::default();
        let mut applied_count = 0usize;
        while let Some(effect) = effects.next() {
            match effect.commit().await {
                EffectReceipt::Applied {
                    durability: EffectDurability::Durable,
                    evidence: Some(id),
                } => {
                    applied_count += 1;
                    evidence.push(id);
                }
                EffectReceipt::Applied {
                    durability: EffectDurability::Durable,
                    evidence: None,
                } => {
                    applied_count += 1;
                }
                EffectReceipt::Applied {
                    durability: EffectDurability::DurabilityFailed(error),
                    evidence: own,
                } => {
                    evidence.push_optional(own);
                    let rollback = rollback_remaining(
                        effects,
                        "composite commit stopped after an applied sub-effect required recovery",
                    )
                    .await;
                    let error = merge_rollback_failure(error, rollback.err());
                    return EffectReceipt::Applied {
                        durability: EffectDurability::DurabilityFailed(error),
                        evidence: Some(evidence.finish()),
                    };
                }
                EffectReceipt::NotApplied { error } => {
                    let rollback = rollback_remaining(
                        effects,
                        "composite commit stopped after a sub-effect was not applied",
                    )
                    .await;
                    if applied_count == 0 {
                        if let Err(rollback_error) = rollback {
                            return EffectReceipt::Unknown {
                                error: bounded_rollback_message(&format!(
                                    "composite effect was not applied, but remaining prepared-effect cleanup could not be confirmed: {rollback_error}; original refusal: {error}"
                                )),
                            };
                        }
                        return EffectReceipt::NotApplied {
                            error: bounded_rollback_message(&error),
                        };
                    }
                    let rollback_detail = rollback
                        .err()
                        .map(|rollback_error| {
                            format!("; remaining cleanup failed: {rollback_error}")
                        })
                        .unwrap_or_default();
                    return EffectReceipt::Applied {
                        durability: EffectDurability::DurabilityFailed(bounded_rollback_message(
                            &format!(
                                "composite partially applied: {applied_count} earlier sub-effect(s) \
                                 landed before a later sub-effect was not applied ({error}){rollback_detail}"
                            ),
                        )),
                        evidence: Some(evidence.finish()),
                    };
                }
                EffectReceipt::Unknown { error } => {
                    let rollback = rollback_remaining(
                        effects,
                        "composite commit stopped after a sub-effect returned an unknown state",
                    )
                    .await;
                    let rollback_detail = rollback
                        .err()
                        .map(|rollback_error| {
                            format!("; remaining cleanup failed: {rollback_error}")
                        })
                        .unwrap_or_default();
                    if applied_count == 0 {
                        return EffectReceipt::Unknown {
                            error: bounded_rollback_message(&format!("{error}{rollback_detail}")),
                        };
                    }
                    return EffectReceipt::Applied {
                        durability: EffectDurability::DurabilityFailed(bounded_rollback_message(
                            &format!(
                                "composite partially applied: {applied_count} earlier sub-effect(s) \
                                 definitely landed and a later sub-effect has unknown state ({error}){rollback_detail}"
                            ),
                        )),
                        evidence: Some(evidence.finish()),
                    };
                }
            }
        }
        EffectReceipt::Applied {
            durability: EffectDurability::Durable,
            evidence: Some(evidence.finish()),
        }
    }

    async fn rollback(self: Box<Self>, reason: &str) -> AgentResult<()> {
        rollback_all((*self).into_iter().rev(), reason).await
    }
}

const MAX_COMPOSITE_EVIDENCE_CHARS: usize = 2_000;
const COMPOSITE_EVIDENCE_TRUNCATED: &str = "...[evidence truncated]";

/// A child can supply an arbitrary evidence string. Keep the aggregate
/// receipt bounded even when a composite contains many children or a child
/// returns an unexpectedly large reference.
#[derive(Default)]
struct CompositeEvidence {
    value: String,
    chars: usize,
    truncated: bool,
}

impl CompositeEvidence {
    fn push_optional(&mut self, value: Option<String>) {
        if let Some(value) = value {
            self.push(value);
        }
    }

    fn push(&mut self, value: String) {
        if value.is_empty() || self.truncated {
            return;
        }
        if !self.value.is_empty() {
            if self.chars == MAX_COMPOSITE_EVIDENCE_CHARS {
                self.mark_truncated();
                return;
            }
            self.value.push(',');
            self.chars += 1;
        }
        for ch in value.chars() {
            if self.chars == MAX_COMPOSITE_EVIDENCE_CHARS {
                self.mark_truncated();
                return;
            }
            self.value.push(ch);
            self.chars += 1;
        }
    }

    fn mark_truncated(&mut self) {
        if self.truncated {
            return;
        }
        let marker_chars = COMPOSITE_EVIDENCE_TRUNCATED.chars().count();
        let retained_chars = MAX_COMPOSITE_EVIDENCE_CHARS.saturating_sub(marker_chars);
        while self.chars > retained_chars {
            self.value.pop();
            self.chars -= 1;
        }
        self.value.push_str(COMPOSITE_EVIDENCE_TRUNCATED);
        self.chars += marker_chars;
        self.truncated = true;
    }

    fn finish(self) -> String {
        self.value
    }
}

async fn rollback_remaining(
    effects: std::vec::IntoIter<Box<dyn Effect>>,
    reason: &str,
) -> AgentResult<()> {
    rollback_all(effects, reason).await
}

async fn rollback_all(
    effects: impl IntoIterator<Item = Box<dyn Effect>>,
    reason: &str,
) -> AgentResult<()> {
    let mut errors = String::new();
    let mut failed = 0usize;
    for effect in effects {
        if let Err(error) = effect.rollback(reason).await {
            failed = failed.saturating_add(1);
            append_bounded_rollback_error(&mut errors, &error.to_string());
        }
    }
    if failed == 0 {
        Ok(())
    } else {
        Err(AgentError::RecoveryRequired(bounded_rollback_message(
            &format!("{failed} prepared effect rollback(s) could not be confirmed: {errors}"),
        )))
    }
}

fn merge_rollback_failure(error: String, rollback: Option<AgentError>) -> String {
    match rollback {
        Some(rollback) => bounded_rollback_message(&format!(
            "{error}; remaining prepared-effect cleanup failed: {rollback}"
        )),
        None => bounded_rollback_message(&error),
    }
}

fn append_bounded_rollback_error(target: &mut String, error: &str) {
    if target.len() >= crate::MAX_OPERATION_DIAGNOSTIC_BYTES {
        return;
    }
    if !target.is_empty() {
        let separator = "; ";
        if target.len().saturating_add(separator.len()) > crate::MAX_OPERATION_DIAGNOSTIC_BYTES {
            return;
        }
        target.push_str(separator);
    }
    let remaining = crate::MAX_OPERATION_DIAGNOSTIC_BYTES.saturating_sub(target.len());
    let mut end = error.len().min(remaining);
    while !error.is_char_boundary(end) {
        end -= 1;
    }
    target.push_str(&error[..end]);
}

fn bounded_rollback_message(message: &str) -> String {
    let mut end = message.len().min(crate::MAX_OPERATION_DIAGNOSTIC_BYTES);
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    message[..end].to_string()
}

/// Why an effect commit failed. The distinction is load-bearing: after a
/// `NotApplied` failure the world is unchanged (tell the model "nothing
/// happened"); after `AppliedButDurabilityFailed` the side effect already
/// landed but its journal record could not be persisted — the runtime must
/// surface a degraded/recovery state instead of claiming the mutation never
/// happened.
#[derive(Debug)]
pub enum EffectCommitError {
    /// The effect did not land; there is nothing to recover.
    NotApplied(AgentError),
    /// The effect landed but its durability record (journal) failed. The
    /// filesystem and the journal now disagree.
    AppliedButDurabilityFailed(AgentError),
}

impl std::fmt::Display for EffectCommitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotApplied(error) => write!(f, "effect not applied: {error}"),
            Self::AppliedButDurabilityFailed(error) => {
                write!(f, "effect applied but its journal record failed: {error}")
            }
        }
    }
}

impl std::error::Error for EffectCommitError {}

/// A structured completion proposal the model attaches to its last tool
/// call (`task.complete`). The runtime validates it and commits it as the
/// active task's typed `CompletionRecord` at the turn's safe point — after
/// the turn commits, never mid-operation — through the same
/// commit transaction the `/done` path uses. Every field is bounded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompletionProposal {
    /// Bounded completion summary (becomes the CompletionRecord summary).
    pub summary: String,
    /// Bounded `artifact://` refs the completion produced, recorded on the
    /// CompletionRecord so the evidence stays attached to the outcome.
    #[serde(default)]
    pub artifacts: Vec<String>,
}

pub const RESEARCH_REQUEST_TOOL: &str = "research.request";
pub const MAX_RESEARCH_DECISIONS: usize = 5;
pub const MAX_RESEARCH_REQUEST_PATHS: usize = 8;
pub const MAX_RESEARCH_PATH_BYTES: usize = 180;
pub const MAX_RESEARCH_QUESTION_CHARS: usize = 400;

/// Parent-selected goal for a scoped read-only child. Collection stops
/// on observed lines. A challenge always needs a separate interpretation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResearchIntent {
    Collect,
    Challenge,
    /// Investigate a question without supplying a proposed conclusion.
    Independent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResearchReview {
    pub intent: ResearchIntent,
    /// Only an independent review may leave target selection to the child.
    /// An explicit list always has the original nonempty, exact semantics.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "provided_targets"
    )]
    pub targets: Vec<crate::GuideRange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hypothesis: Option<String>,
}

fn provided_targets<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Vec<crate::GuideRange>, D::Error> {
    let targets = Vec::<crate::GuideRange>::deserialize(d)?;
    if targets.is_empty() {
        return Err(serde::de::Error::custom(
            "omit targets for child selection or give a nonempty list",
        ));
    }
    Ok(targets)
}

impl ResearchReview {
    pub fn child_selects_targets(&self) -> bool {
        self.intent == ResearchIntent::Independent
            && self.targets.is_empty()
            && self.hypothesis.is_none()
    }

    fn validate(&self, paths: &[String], gaps_only: bool) -> Result<(), String> {
        if self.child_selects_targets() && (1..=4).contains(&paths.len()) && !gaps_only {
            return Ok(());
        }
        if !(1..=4).contains(&self.targets.len())
            || self.targets.len() != paths.len()
            || self.targets.iter().enumerate().any(|(i, r)| {
                !r.valid()
                    || r.end_line - r.start_line > 2
                    || !paths.contains(&r.path)
                    || self.targets[..i]
                        .iter()
                        .any(|previous| previous.path == r.path)
            })
        {
            return Err(if self.intent == ResearchIntent::Independent {
                "Independent review needs one target per file (up to four). Lines are inclusive: end_line must be between start_line and start_line + 2. Pick the decisive lines, not a whole long file. Omit gaps_only and hypothesis.".into()
            } else {
                "review needs one 1-3 line target per selected file, up to four files".into()
            });
        }
        match (&self.intent, &self.hypothesis) {
            (ResearchIntent::Collect, None) => Ok(()),
            (ResearchIntent::Independent, None) if !gaps_only => Ok(()),
            (ResearchIntent::Challenge, Some(s)) if !gaps_only && !s.trim().is_empty()
                && s.chars().count() <= 192 && !s.chars().any(char::is_control) => Ok(()),
            _ => Err("Only challenge takes a one-line hypothesis. Both challenge and independent require the full selected scope.".into()),
        }
    }
}

/// One read-only investigation proposed by the parent. The actor checks
/// these paths against the operator scope before any child can be admitted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResearchRequest {
    pub question: String,
    pub paths: Vec<String>,
    /// Optional provisional answer in the parent's original tool call.
    /// Never supplied as part of the independent child's objective.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_answer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_decisions: Option<usize>,
    /// Opt-in request to omit current, wholly visible parent pages.
    /// Omission preserves the independent investigation contract.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gaps_only: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<ResearchReview>,
}

impl ResearchRequest {
    pub fn collection_only(&self) -> bool {
        self.review
            .as_ref()
            .is_some_and(|r| r.intent == ResearchIntent::Collect)
    }

    pub fn validate(&self) -> Result<(), String> {
        if let Some(answer) = &self.parent_answer
            && (!self
                .review
                .as_ref()
                .is_some_and(|r| r.intent == ResearchIntent::Independent)
                || answer.trim().is_empty()
                || answer.chars().count() > 192
                || answer.chars().any(char::is_control))
        {
            return Err("parent_answer requires independent review and a one-line tentative answer of at most 192 characters".into());
        }
        if self.question.trim().is_empty()
            || self.question.chars().count() > MAX_RESEARCH_QUESTION_CHARS
            || self
                .question
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        {
            return Err("research.request needs a short nonempty question".into());
        }
        let minimum = if self.collection_only() { 1 } else { 2 };
        if self
            .max_decisions
            .is_some_and(|n| !(minimum..=MAX_RESEARCH_DECISIONS).contains(&n))
        {
            return Err(format!(
                "research.request max_decisions must be between {minimum} and 5"
            ));
        }
        if !(1..=MAX_RESEARCH_REQUEST_PATHS).contains(&self.paths.len())
            || self.paths.iter().enumerate().any(|(i, path)| {
                path.len() > MAX_RESEARCH_PATH_BYTES
                    || self.paths[..i].contains(path)
                    || !crate::resource_path_has_exact_identity(path)
                    || crate::canonical_workspace_relative_path(path).as_deref()
                        != Some(path.as_str())
            })
        {
            return Err("research.request needs 1 to 8 distinct exact relative file paths".into());
        }
        if let Some(review) = &self.review {
            review.validate(&self.paths, self.gaps_only == Some(true))?;
        }
        Ok(())
    }
}

pub const REVIEW_FILE_TOOL: &str = "review.file";
pub const COUNTEREXAMPLE_TOOL: &str = "review.counterexample";
pub const MAX_COUNTEREXAMPLE_PATHS: usize = 4;
pub const MAX_COUNTEREXAMPLE_CANDIDATES: usize = 12;
pub const MAX_COUNTEREXAMPLE_SOURCE_BYTES: usize = 2048;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CounterexampleRequest {
    pub claim: String,
    pub paths: Vec<String>,
    /// Names only. Selecting a file still needs a separate admitted read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<String>,
}

impl CounterexampleRequest {
    pub fn validate(&self) -> Result<(), String> {
        if self.claim.trim().is_empty() || self.claim.chars().count() > 400 {
            return Err("claim must contain 1..=400 characters".into());
        }
        if self.paths.is_empty()
            || self.paths.len() > MAX_COUNTEREXAMPLE_PATHS
            || self.paths.iter().enumerate().any(|(index, path)| {
                !crate::resource_path_has_exact_identity(path)
                    || crate::canonical_workspace_relative_path(path).as_deref()
                        != Some(path.as_str())
                    || self.paths[..index].contains(path)
            })
        {
            return Err(
                "supply one to four distinct, canonical workspace-relative file paths".into(),
            );
        }
        if self.candidates.len() > MAX_COUNTEREXAMPLE_CANDIDATES
            || (!self.candidates.is_empty() && self.paths.len() >= MAX_COUNTEREXAMPLE_PATHS)
            || self.candidates.iter().enumerate().any(|(index, path)| {
                !crate::resource_path_has_exact_identity(path)
                    || crate::canonical_workspace_relative_path(path).as_deref()
                        != Some(path.as_str())
                    || self.paths.contains(path)
                    || self.candidates[..index].contains(path)
            })
        {
            return Err(
                "use up to twelve distinct candidate paths and leave at least one review slot"
                    .into(),
            );
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CounterexampleSource {
    pub path: String,
    pub revision: crate::ContentDigest,
    pub text: String,
}

impl CounterexampleSource {
    pub fn window(&self) -> crate::FileBodyWindow {
        crate::FileBodyWindow {
            path: self.path.clone(),
            revision: Some(self.revision.to_string()),
            start_line: Some(1),
            end_line: Some(self.text.lines().count().max(1) as u32),
            covers_file: true,
            complete: true,
        }
    }
}

/// Native observations available to the scoped reviewer, separate from the
/// parent's tool result. Exact bytes are checked again before dispatch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CounterexampleObservation {
    pub request: CounterexampleRequest,
    pub sources: Vec<CounterexampleSource>,
}

impl CounterexampleObservation {
    pub fn validate(&self) -> Result<(), String> {
        self.request.validate()?;
        if self.sources.is_empty()
            || self.sources.len() > self.request.paths.len()
            || self.sources.iter().enumerate().any(|(index, source)| {
                !self.request.paths.contains(&source.path)
                    || self.sources[..index]
                        .iter()
                        .any(|prior| prior.path == source.path)
                    || source.text.len() > MAX_COUNTEREXAMPLE_SOURCE_BYTES
                    || crate::ContentDigest::sha256_bytes(source.text.as_bytes()) != source.revision
            })
        {
            return Err("counterexample source observations are incomplete or invalid".into());
        }
        Ok(())
    }
}

/// Request an independent reading of an existing observation in this turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileReviewRequest {
    pub path: String,
    pub question: String,
}

impl FileReviewRequest {
    pub fn validate(&self) -> Result<(), String> {
        if !crate::resource_path_has_exact_identity(&self.path)
            || crate::canonical_workspace_relative_path(&self.path).as_deref() != Some(&self.path)
        {
            return Err("review.file needs an exact workspace-relative path".into());
        }
        if self.question.trim().is_empty() || self.question.chars().count() > 400 {
            return Err("review.file question must contain 1..=400 characters".into());
        }
        Ok(())
    }
}

/// A directive a tool attaches to its output asking the runtime to change
/// runtime-owned state (a context `gc_hint` / `tag` / `lease` / `collect`,
/// or a structured task completion). Unlike a plain `ToolOutput` field —
/// which any tool, including a capability, could set — a `RuntimeDirective`
/// is a distinct `ToolOutcome` variant. The dispatcher only lets trusted
/// tools and capabilities holding `RUNTIME_CONTEXT_CONTROL` produce it, so
/// an arbitrary capability cannot forge runtime-control requests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RuntimeDirective {
    Context(ContextAction),
    /// Bind the admitted context.manage view arguments to earlier native
    /// reads in this turn. No context-store change or resource access.
    AdjustReadView,
    /// The model proposes completing the active task with a typed outcome.
    /// Executed at the turn's safe point (after the turn commits), so the
    /// completion never races an in-flight operation.
    CompleteTask(CompletionProposal),
    /// 模型通过 `task.manage` 提交的有界进度提案。在操作提交点同步执行：
    /// CAS 结果写回模型可见输出，过期修订当场可重试。结构上不携带
    /// goal/constraints 字段，用户权威边界不可能被此指令触碰。
    UpdateTaskProgress(TaskProgressProposal),
    TaskNotes(crate::TaskNoteRequest),
    RequestResearch(ResearchRequest),
    ReviewFile(FileReviewRequest),
    CounterexampleReview(CounterexampleObservation),
    ProjectMemory(crate::ProjectMemoryRequest),
    /// Model-reported continuation/yield intent. Runtime validates its exact
    /// active task/anchor and evidence references; it grants no authority.
    ReportExecutionDisposition {
        base_anchor_revision: u64,
        report: Box<crate::ExecutionDispositionReport>,
    },
}

/// 一次有界任务进度提案。只允许更新自治字段（当前理解、计划进度、
/// 开放回路、单一 next_action），全部为短文本与身份引用，永不携带文件
/// 正文、原始工具输出或转录摘录。`base_anchor_revision` 是对
/// `TaskAnchor.revision` 的 compare-and-swap 基准。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskProgressProposal {
    pub base_anchor_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_notes: Option<Vec<crate::TaskResumeNote>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation_checks: Option<Vec<crate::ValidationCheckProposal>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_interpretation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_progress: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_loops: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_action: Option<String>,
}

/// Permission a capability's manifest must declare to attach context
/// directives to its outputs. The dispatcher checks it before a directive
/// from a capability reaches the actor.
pub const RUNTIME_CONTEXT_CONTROL: &str = "runtime:context-control";

/// What a tool execution produced: either a plain bounded output (a value —
/// reads, searches, already-applied behavior like a spawned process), an
/// output plus a staged side effect the runtime must commit (or roll back)
/// after validating the operation is still current, an output plus a
/// runtime directive (context control) the actor executes at commit time,
/// or an output plus an engine query the runtime resolves against the
/// context engine (tools never touch the engine — invariant 3).
pub enum ToolOutcome {
    /// The execution produced only an output; there is nothing to commit.
    /// Non-transactional process tools (`shell.exec` / `process.run` /
    /// `process.session` / `verify.run`) must use this arm: the child may already have
    /// mutated the world.
    Value(ToolOutput),
    /// The computation finished and a side effect is staged. `output` is
    /// what the model sees after the runtime commits the effect.
    PreparedEffect {
        output: ToolOutput,
        effect: Box<dyn Effect>,
    },
    /// The computation finished and the tool asks the runtime to change
    /// runtime-owned state. Executed at operation-commit time, right after
    /// any staged effect, so "manual collect now" is actually now.
    RuntimeDirective {
        output: ToolOutput,
        directive: RuntimeDirective,
    },
    /// The computation finished and the tool asks the runtime to resolve a
    /// read-only query against the context engine (search/inspect/fetch
    /// over externalized refs). The placeholder `output` becomes the final
    /// tool output once the engine answers.
    EngineQuery {
        output: ToolOutput,
        query: EngineQuery,
    },
}

/// A read-only query the runtime resolves against the context engine. Only
/// builtin context tools produce these (a capability cannot emit an engine
/// query through `CapabilityOutcome`), and they carry no side effects — the
/// engine stamps access on fetch so recency ranking stays honest.
#[derive(Debug, Clone)]
pub enum EngineQuery {
    /// Deterministic search over externalized refs (entity/kind/scope/task
    /// /label filters + recency). `limit` caps the answer. `continuation` is
    /// the opaque token an earlier incomplete search's coverage named: the
    /// engine advances its cold-page window instead of re-serving the same
    /// pages. `None` starts from the freshest region.
    SearchExternal {
        query: String,
        kind: Option<ContextKind>,
        scope: Option<ContextScope>,
        task_id: Option<TaskId>,
        label: Option<String>,
        limit: usize,
        continuation: Option<String>,
    },
    /// Metadata of one externalized entry by item id (no store read).
    InspectExternal { item_id: ContextItemId },
    /// Full content of one externalized item, pulled back deliberately.
    FetchExternal { item_id: ContextItemId },
}

impl std::fmt::Debug for ToolOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ToolOutcome::Value(output) => f.debug_tuple("Value").field(output).finish(),
            ToolOutcome::PreparedEffect { output, .. } => f
                .debug_struct("PreparedEffect")
                .field("output", output)
                .field("effect", &"<staged effect>")
                .finish(),
            ToolOutcome::RuntimeDirective { output, directive } => f
                .debug_struct("RuntimeDirective")
                .field("output", output)
                .field("directive", directive)
                .finish(),
            ToolOutcome::EngineQuery { output, query } => f
                .debug_struct("EngineQuery")
                .field("output", output)
                .field("query", query)
                .finish(),
        }
    }
}

/// Maximum number of exact tool requirements one task may retain. This is a
/// runtime resource-policy bound, not a model-context packing hint.
pub const MAX_TASK_TOOL_REQUIREMENTS: usize = 32;
/// Defensive bounds for task-owned requirement metadata and event rows.
pub const MAX_TOOL_REQUIREMENT_NAME_CHARS: usize = 96;
pub const MAX_TOOL_REQUIREMENT_REASON_CHARS: usize = 160;
/// Defensive bounds for the actor-owned TaskAnchor contract.
/// Each free-text anchor field is capped; each list (constraints, criteria,
/// plan steps, open loops) and each typed root-claim list is capped in
/// length and per-entry size. An event row names at most this many changed
/// fields so the audit event stays bounded regardless of anchor size.
pub const MAX_TASK_ANCHOR_TEXT_CHARS: usize = 2_000;
pub const MAX_TASK_ANCHOR_LIST_ITEMS: usize = 32;
pub const MAX_TASK_ANCHOR_ITEM_CHARS: usize = 200;
pub const MAX_TASK_ANCHOR_CLAIMS: usize = 32;
pub const MAX_TASK_ANCHOR_CHANGED_FIELDS: usize = 8;
/// Defensive bounds for one typed CompletionRecord.
pub const MAX_COMPLETION_SUMMARY_CHARS: usize = 2_000;
pub const MAX_COMPLETION_REF_CHARS: usize = 256;
pub const MAX_COMPLETION_ARTIFACTS: usize = 32;
pub const MAX_TOOL_SURFACE_REPORT_SELECTED: usize = 32;
pub const MAX_TOOL_SURFACE_REPORT_OMITTED: usize = 32;
pub const MAX_TOOL_SURFACE_REPORT_BLOCKED: usize = 32;
/// UTF-8 byte cap for every tool name copied into a round-plan event row.
pub const MAX_TOOL_SURFACE_REPORT_NAME_BYTES: usize = 64;
/// Hard wire cap for one serialized round-surface report event. Covers the
/// worst-case fixed overhead of every row at all row/name maxima, including
/// the per-row `origin` provenance field.
pub const MAX_TOOL_SURFACE_REPORT_WIRE_BYTES: usize = 18 * 1024;

/// A task's demand for one exact tool id. This is orthogonal to catalog
/// lifecycle and authority: it neither enables a capability nor grants an
/// approval/effect permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolSurfaceDemand {
    KeepReady,
    PreferSurface,
    MustSurface,
}

impl ToolSurfaceDemand {
    /// Explicit priority for conflict resolution and deterministic reports.
    pub const fn rank(self) -> u8 {
        match self {
            Self::KeepReady => 1,
            Self::PreferSurface => 2,
            Self::MustSurface => 3,
        }
    }
}

/// One exact, bounded task-owned tool requirement. `reason` is explanatory
/// metadata only; it never enters a provider request or changes authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSurfaceRequirement {
    pub tool_name: String,
    pub demand: ToolSurfaceDemand,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolSurfaceOmissionReason {
    KeepReady,
    SchemaBudget,
    ProviderInputBudget,
    Unavailable,
    /// A typed completion refusal applies to durable closure only. Other
    /// tools keep their original requirements and authorization boundaries.
    CompletionAuthorityUnavailable,
    /// Runtime entered a bounded completion-repair finalization decision.
    /// This is a text-only model round, so no action schema is offered.
    CompletionFinalization,
    /// The actor reserved the last configured decision for an honest final
    /// response. This says nothing about durable task acceptance.
    DecisionBudgetFinalization,
    /// This read-only investigation has one confirmed provider request
    /// left. This does not mean the task's own decision budget is exhausted.
    ProviderBudgetFinalization,
    /// Repeated calls need a standing grant that Core says is exhausted.
    AuthorityExhaustedFinalization,
    /// Reply to an explicit request to report an already observed test run.
    SuiteObservationReply,
}

impl ToolSurfaceOmissionReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::KeepReady => "kept ready outside the prompt",
            Self::SchemaBudget => "round schema budget",
            Self::ProviderInputBudget => "provider input budget",
            Self::Unavailable => "not available at the safe point",
            Self::CompletionAuthorityUnavailable => "durable closure authority unavailable",
            Self::CompletionFinalization => "completion repair finalization",
            Self::DecisionBudgetFinalization => "decision budget finalization",
            Self::ProviderBudgetFinalization => "last provider request for a read-only reply",
            Self::AuthorityExhaustedFinalization => "exhausted grant finalization",
            Self::SuiteObservationReply => "test run observation reply",
        }
    }
}

/// Why a MustSurface requirement prevented a model request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolSurfaceBlockReason {
    Unavailable,
    SchemaBudget,
    ProviderInputBudget,
}

/// Which authority put one tool into the round surface. Rows with the same
/// `demand` can now answer whether they entered because of Task intent, a
/// fail-closed dispatcher/core policy, an ordinary catalog load, or a
/// trusted runtime-derived recovery signal. `Unknown` marks rows predating
/// per-row provenance (old journal events), so no legacy row ever pretends
/// to know its source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolSurfaceOrigin {
    /// Legacy row without provenance information.
    #[default]
    Unknown,
    /// Task-owned requirement (task requirement revision / reason ref).
    TaskRequirement,
    /// Fail-closed dispatcher/core policy (`may_omit` returned false).
    DispatcherRequired,
    /// Loaded optional from the catalog (e.g. `capability.load`).
    CatalogLoadedOptional,
    /// Trusted runtime-derived recovery: a typed tool result proved the
    /// next decision needs this exact host-owned tool (for example a
    /// `parent_path_not_found` refusal surfaces `fs.mkdir` for one
    /// decision). The model cannot mint this origin.
    RecoverySurface,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSurfaceSelection {
    pub tool_name: String,
    pub demand: ToolSurfaceDemand,
    /// Which authority put this tool into consideration.
    #[serde(default)]
    pub origin: ToolSurfaceOrigin,
    pub approx_tokens: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSurfaceOmission {
    pub tool_name: String,
    pub demand: ToolSurfaceDemand,
    /// Which authority put this tool into consideration.
    #[serde(default)]
    pub origin: ToolSurfaceOrigin,
    pub reason: ToolSurfaceOmissionReason,
    pub approx_tokens: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSurfaceBlock {
    pub tool_name: String,
    pub demand: ToolSurfaceDemand,
    pub reason: ToolSurfaceBlockReason,
}

/// Exact source revisions used to derive one round surface. Optional fields
/// stay `None` until the corresponding policy plane exists; zero never
/// pretends to be a real Task/Focus/policy revision.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSurfaceSourceRevisions {
    pub builtin_catalog_generation: u64,
    pub capability_catalog_generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_requirement_revision: Option<u64>,
    /// TaskAnchor revision the derived roots came from. None when no task
    /// is active (focus-only rounds have no anchor plane).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_policy_revision: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolSurfacePlanStatus {
    Ready,
    Unsatisfiable { reason: ToolSurfaceBlockReason },
}

/// Outcome of the single optional index lookup for the current directive.
/// A timeout is not a negative answer. These host facts never enter the prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryIndexOutcome {
    NoCatalog,
    NoMatch,
    Match,
    TimedOut,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryLeadPacking {
    NotProposed,
    DidNotFit,
    Included,
}

/// Correlate with ModelStarted and context consumption before attributing
/// a model choice. Availability of a schema grants no write authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryDiscoveryReport {
    pub index: MemoryIndexOutcome,
    pub lookup_micros: u64,
    pub deadline_ms: u32,
    pub alternate_matched: bool,
    pub search_on_surface: bool,
    pub lead: MemoryLeadPacking,
}
/// Bounded, schema-free audit record for one round's surface decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSurfacePlanReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_discovery: Option<MemoryDiscoveryReport>,
    pub turn_id: TurnId,
    pub model_round: usize,
    pub surface_revision: u64,
    pub source_revisions: ToolSurfaceSourceRevisions,
    pub status: ToolSurfacePlanStatus,
    pub selected: Vec<ToolSurfaceSelection>,
    pub selected_total: usize,
    pub omitted: Vec<ToolSurfaceOmission>,
    pub omitted_total: usize,
    pub blocked: Vec<ToolSurfaceBlock>,
    pub blocked_total: usize,
    pub selected_schema_tokens: usize,
    pub mandatory_schema_tokens: usize,
    pub estimated_input_tokens: usize,
    pub input_budget_tokens: usize,
}

/// One immutable view of the tool surface captured at a runtime safe point.
/// A model round publishes exactly one final snapshot and uses it for the
/// budget, prompt and tool-call validation. `generation` remains a legacy
/// catalog display value; `surface_revision` is the unique round identity and
/// `source_revisions` preserves the non-colliding source generations.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ToolSurfaceSnapshot {
    pub specs: Vec<ToolSpec>,
    pub generation: u64,
    #[serde(default)]
    pub surface_revision: u64,
    #[serde(default)]
    pub source_revisions: ToolSurfaceSourceRevisions,
    /// Bounded host-only decisions used for precise call rejection. Valid
    /// tool names remain exact up to `MAX_TOOL_REQUIREMENT_NAME_CHARS`; the
    /// tighter event-display cap is applied only when constructing
    /// `ToolSurfacePlanReport`. Full diagnostics never enter the prompt.
    #[serde(default)]
    pub omissions: Vec<ToolSurfaceOmission>,
    #[serde(default)]
    pub omitted_total: usize,
    /// Compiled bounded argument profiles, one per surfaced spec, produced
    /// once per surface revision. Core validates arguments against these
    /// before approval or dispatch. Production snapshots never list a spec
    /// without a profile (the surface builder drops un-compiled tools);
    /// legacy snapshots that predate schema validation carry none and keep
    /// the previous behavior.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub schema_profiles: std::collections::BTreeMap<String, crate::schema_profile::SchemaProfile>,
    /// Tool names whose input schema failed to compile. Those tools are not
    /// admitted to the model surface: the schema gate refuses rather than
    /// silently skipping validation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub schema_rejected: Vec<String>,
    /// Runtime-owned definitions exposed with this immutable model surface.
    /// They bind validation references, never tool or completion authority.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub validation_definitions: std::collections::BTreeMap<String, String>,
}

/// The unified tool/capability lifecycle shared by the builtin catalog and
/// dynamic capabilities. `Available` entries are known but not on the model
/// surface; `Loaded` entries are offered to the model; `Active` is executing
/// right now; `Warm`/`Unloaded` are the idle-cooling steps of the builtin
/// catalog. Disabled/quarantined states map onto `Unloaded` in the current
/// runtime — the maturity ladder (`CapabilityStatus`) carries that policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolLifecycle {
    /// Known to the catalog but not offered to the model.
    Available,
    /// In the active set: its schema is exposed to the model.
    Loaded,
    /// Executing a call right now.
    Active,
    /// Idle; kept only for a fast reload.
    Warm,
    /// Removed from the model surface by the GC or an explicit unload.
    Unloaded,
}

impl ToolLifecycle {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Available => "available",
            Self::Loaded => "loaded",
            Self::Active => "active",
            Self::Warm => "warm",
            Self::Unloaded => "unloaded",
        }
    }

    /// Whether the tool's schema is part of the model surface right now.
    pub fn in_surface(self) -> bool {
        matches!(self, Self::Loaded | Self::Active)
    }
}

/// Maximum number of released tool names copied into one lease-reconciliation
/// event. The counters remain exact when the sample is truncated. This is a
/// wire/observability bound, never a policy limit on how many tools may be
/// rooted or reconciled.
pub const MAX_TOOL_LEASE_REPORT_NAMES: usize = 16;

/// Schema-lifecycle work performed at one runtime decision boundary.
///
/// A dispatcher examines only optional tools that are currently on the model
/// surface. Exact runtime roots and explicit host-persistent loads keep their
/// schemas loaded; every other optional schema moves to `Warm` (off-surface
/// but immediately reloadable). Core/always-loaded tools and active calls are
/// not candidates. The report is body-free and bounded so the runtime can
/// explain the transition without copying schemas or tool output into the
/// event stream.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolLeaseReconcileReport {
    pub examined_loaded_optional: usize,
    pub retained_by_root: usize,
    #[serde(default)]
    pub retained_by_persistent_source: usize,
    pub released_to_warm: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub released_tools: Vec<String>,
    #[serde(default)]
    pub released_tools_truncated: usize,
}

impl ToolLeaseReconcileReport {
    pub fn record_retained(&mut self) {
        self.examined_loaded_optional = self.examined_loaded_optional.saturating_add(1);
        self.retained_by_root = self.retained_by_root.saturating_add(1);
    }

    pub fn record_retained_persistent(&mut self) {
        self.examined_loaded_optional = self.examined_loaded_optional.saturating_add(1);
        self.retained_by_persistent_source = self.retained_by_persistent_source.saturating_add(1);
    }

    pub fn record_released(&mut self, tool_name: &str) {
        self.examined_loaded_optional = self.examined_loaded_optional.saturating_add(1);
        self.released_to_warm = self.released_to_warm.saturating_add(1);
        if self.released_tools.len() < MAX_TOOL_LEASE_REPORT_NAMES {
            self.released_tools.push(crate::discovery::truncate_chars(
                tool_name,
                MAX_TOOL_REQUIREMENT_NAME_CHARS,
            ));
        } else {
            self.released_tools_truncated = self.released_tools_truncated.saturating_add(1);
        }
    }

    /// Merge independent catalog partitions into one deterministic report.
    /// Names are sorted after merging; exact totals do not depend on the
    /// bounded sample.
    pub fn merge(&mut self, other: Self) {
        self.examined_loaded_optional = self
            .examined_loaded_optional
            .saturating_add(other.examined_loaded_optional);
        self.retained_by_root = self.retained_by_root.saturating_add(other.retained_by_root);
        self.retained_by_persistent_source = self
            .retained_by_persistent_source
            .saturating_add(other.retained_by_persistent_source);
        self.released_to_warm = self.released_to_warm.saturating_add(other.released_to_warm);
        self.released_tools_truncated = self
            .released_tools_truncated
            .saturating_add(other.released_tools_truncated);
        self.released_tools.extend(other.released_tools);
        self.released_tools.sort();
        if self.released_tools.len() > MAX_TOOL_LEASE_REPORT_NAMES {
            self.released_tools_truncated = self
                .released_tools_truncated
                .saturating_add(self.released_tools.len() - MAX_TOOL_LEASE_REPORT_NAMES);
            self.released_tools.truncate(MAX_TOOL_LEASE_REPORT_NAMES);
        }
    }
}

/// One row of the unified tool catalog (the discovery surface shared by
/// `capability.search` / `capability.inspect`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCatalogEntry {
    pub name: String,
    pub state: ToolLifecycle,
    /// Who owns the tool: `builtin` or the capability id (e.g. `ext:github`).
    pub owner: String,
    pub description: String,
    /// Declared risk class; searchable via the provider-owned catalog index.
    #[serde(default)]
    pub risk: ToolRisk,
    /// Semantic roles for role-aware catalog search. Empty falls back to
    /// [`ToolSemanticRole::from_tool_name`] for known builtins.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<ToolSemanticRole>,
}

impl ToolCatalogEntry {
    pub fn effective_roles(&self) -> Vec<ToolSemanticRole> {
        if self.roles.is_empty() {
            ToolSemanticRole::from_tool_name(&self.name)
                .into_iter()
                .collect()
        } else {
            let mut roles = self.roles.clone();
            roles.sort();
            roles.dedup();
            roles
        }
    }

    pub fn has_role(&self, role: ToolSemanticRole) -> bool {
        self.effective_roles().contains(&role)
    }
}

/// Always-visible control tools of the unified catalog: the model can
/// discover and change the active set no matter what else is loaded.
pub const CAPABILITY_SEARCH: &str = "capability.search";
pub const CAPABILITY_LOAD: &str = "capability.load";
pub const CAPABILITY_UNLOAD: &str = "capability.unload";
pub const CAPABILITY_INSPECT: &str = "capability.inspect";

/// The merged control surface: one `capability.manage` entry point (op =
/// search/inspect/load/unload) and one `context.manage` entry point (op =
/// tag/lease/collect/search/inspect/fetch/admit/derive) keep the
/// always-visible schema count small. `gc_hint` is not model-facing:
/// collection stays engine-owned.
pub const CAPABILITY_MANAGE: &str = "capability.manage";
pub const CONTEXT_MANAGE: &str = "context.manage";

/// `capability.search` paging bounds. A large catalog (hundreds of
/// capabilities) must never become context pollution: the model-facing
/// page is capped, and the full listing spills to an artifact.
pub const CAPABILITY_SEARCH_DEFAULT_LIMIT: usize = 20;
pub const CAPABILITY_SEARCH_MAX_LIMIT: usize = 50;

/// Model-facing catalog index (names of tools not on this round's
/// schema surface). Full schemas still require `capability.manage` load.
pub const MAX_TOOL_CATALOG_INDEX_ROWS: usize = 24;
pub const MAX_TOOL_CATALOG_INDEX_SUMMARY_CHARS: usize = 64;
pub const MAX_TOOL_CATALOG_INDEX_CHARS: usize = 1536;
/// Truncate each tool description on the round surface (not inspect).
pub const MAX_TOOL_SURFACE_DESCRIPTION_CHARS: usize = 96;

#[async_trait]
pub trait ToolDispatcher: Send + Sync {
    /// Ordered host teardown. Success requires owned resources to be
    /// confirmed stopped and durably settled, not just a Drop signal.
    async fn shutdown(&self) -> AgentResult<()> {
        Ok(())
    }

    /// Host construction identity for task-local workspace routes. It is not
    /// a ToolSpec/model grant. Unknown adapters cannot claim an isolated route.
    fn workspace_scope_identity(&self) -> Option<String> {
        None
    }

    /// The current tool surface. MUST be pure: a model round reads it for
    /// the budget, the prompt and tool-call validation, so the surface has
    /// to stay stable within a round.
    fn specs(&self) -> Vec<ToolSpec>;

    /// Capture the tool surface for one model round. The runtime calls this
    /// once per round, right after `gc()`, and threads the snapshot through
    /// budget, prompt and validation so the model always sees — and the
    /// runtime always validates against — the same surface.
    fn snapshot(&self) -> ToolSurfaceSnapshot {
        ToolSurfaceSnapshot {
            specs: self.specs(),
            generation: 0,
            source_revisions: ToolSurfaceSourceRevisions::default(),
            ..ToolSurfaceSnapshot::default()
        }
    }

    /// Whether this tool's schema may be omitted from one model round when
    /// the provider's final input budget is smaller than the captured tool
    /// surface. This is a pure classification query: omitting a schema from
    /// a round must not unload the tool or otherwise change catalog state.
    ///
    /// The default is fail-closed because a dispatcher that cannot
    /// distinguish its core/required tools from optional tools must never
    /// let token pressure silently hide one of them.
    fn may_omit_from_round(&self, _name: &str) -> bool {
        false
    }

    /// Explicit lifecycle maintenance safe point, called by the runtime
    /// once per model round. Dispatchers with mutable tool lifecycles
    /// (idle aging, unloading) run their GC here — never inside `specs()`.
    ///
    /// `roots` names the tools the runtime must not age out: the active
    /// task's tool-demand set (TaskAnchor-driven tool roots). A root tool
    /// may still be unloaded explicitly; roots only protect against the
    /// silent idle path. The default ignores roots.
    fn gc(&self, _roots: &[String]) {}

    /// Reconcile model-surface leases at a runtime-owned decision boundary.
    /// Unlike `gc`, this does not advance an idle clock and has no numeric
    /// expiry: an optional schema stays visible exactly while a typed source
    /// roots it. Released schemas become `Warm`, so the catalog remains
    /// discoverable and model autonomy is preserved. Dispatchers without a
    /// mutable catalog keep the compatibility no-op.
    fn reconcile_leases(&self, _roots: &[String]) -> ToolLeaseReconcileReport {
        ToolLeaseReconcileReport::default()
    }

    /// 当前已加载 schema 的字节总量（表面压力度量）。默认 0：无生命
    /// 周期状态的 dispatcher 无压力。统一表面驻留规划用它把 builtin
    /// 与 capability 两侧放进同一个压力预算。
    fn loaded_surface_bytes(&self) -> usize {
        0
    }

    /// Unified discovery surface: every known tool (builtin and dynamic
    /// capability) with its lifecycle state and owner, for
    /// `capability.search` / `capability.inspect`. Default: no rows, so
    /// dispatchers without a catalog keep working unchanged.
    fn catalog(&self) -> Vec<ToolCatalogEntry> {
        Vec::new()
    }

    /// Host/operator load: put a tool on the model surface until an explicit
    /// unload. Implementations with source-aware leases treat this as a
    /// persistent source; it is still only schema residency and grants no
    /// execution authority. Default: unsupported.
    fn load_tool(&self, name: &str) -> AgentResult<()> {
        Err(AgentError::InvalidRequest(format!(
            "this tool provider does not support loading '{name}'"
        )))
    }

    /// Runtime lease load: make a tool visible while runtime-owned typed
    /// roots (task requirement, active call, result delivery) need it. The
    /// next lease reconciliation may cool it when all such roots disappear.
    /// Providers without source tracking fall back to the legacy load path.
    fn load_tool_for_lease(&self, name: &str) -> AgentResult<()> {
        self.load_tool(name)
    }

    /// Unified `capability.unload`: remove a tool from the model surface.
    fn unload_tool(&self, name: &str) -> AgentResult<()> {
        Err(AgentError::InvalidRequest(format!(
            "this tool provider does not support unloading '{name}'"
        )))
    }

    /// Unified `capability.inspect`: the full spec of one tool, if known.
    fn inspect_tool(&self, _name: &str) -> Option<ToolSpec> {
        None
    }

    /// Assign a trusted purpose and bounded resource targets before a call is
    /// dispatched. The fail-closed default carries no attribution. In
    /// particular, Runtime must never derive reusable verification from a
    /// producer's `ToolOutput.metadata` or from an arbitrary shell command.
    fn execution_attribution(&self, _call: &ToolCall) -> ToolExecutionAttribution {
        ToolExecutionAttribution::default()
    }

    /// Typed host-trusted [`ToolExecutionFacts`] for one settled result
    ///. The default is empty facts: dynamic capabilities are
    /// untrusted producers and their authority keys are stripped before
    /// Core reads them, so they have no facts to contribute. Operator-
    /// trusted hosts override this to translate their OWN stamped outputs
    /// at one sanctioned point inside the trust boundary — consumers
    /// downstream read facts and never re-parse producer metadata.
    ///
    /// This is a transitional derivation seam: when every trusted handler
    /// constructs facts directly from its execution knowledge, the
    /// translation inside hosts disappears without a consumer-side change.
    fn execution_facts(&self, _output: &ToolOutput) -> crate::execution_facts::ToolExecutionFacts {
        crate::execution_facts::ToolExecutionFacts::empty()
    }

    /// Pure, nonblocking host handle inventory. Unknown providers return
    /// None, never a fabricated empty set. Does not poll, drain, signal or
    /// launch children; only authorized tool calls update observations.
    fn process_sessions(&self, _task_id: crate::TaskId) -> Option<crate::ProcessSessionInventory> {
        None
    }

    /// Whether the host's current recipe table declares these two exact
    /// verifier recipes — identified by (recipe id, recipe revision) — as
    /// one equivalence class for coverage-domain PASS reuse. The default is
    /// fail-closed: a dispatcher without a recipe table never declares
    /// equivalence and every verification dispatches.
    fn verification_equivalent(&self, _left: (&str, &str), _right: (&str, &str)) -> bool {
        false
    }

    /// Current host-owned coverage declarations, projected without concrete
    /// recipes. The default is fail-closed. Implementations must return at
    /// most [`MAX_VERIFICATION_COVERAGE_DECLARATIONS`] unique, valid rows in
    /// ascending domain-id order; Runtime defensively revalidates the slice.
    fn verification_coverage_declarations(&self) -> Vec<VerificationCoverageDeclaration> {
        Vec::new()
    }

    /// Immutable native recipe identities available on this host. None
    /// indicates a dispatcher that does not expose the catalog.
    fn verification_recipe_probes(&self) -> Option<Vec<crate::VerificationProbe>> {
        None
    }

    async fn execute(&self, request: ToolExecutionRequest) -> AgentResult<ToolOutcome>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_line_range_rejects_missing_zero_and_inverted_bounds() {
        let output = |metadata: serde_json::Value| ToolOutput {
            call_id: "c".into(),
            tool_name: "fs.read".into(),
            ok: true,
            summary: "ok".into(),
            model_content: String::new(),
            artifact_ref: None,
            metadata,
        };
        assert_eq!(
            output(serde_json::json!({"start_line": 1, "end_line": 100})).file_line_range(),
            Some((1, 100))
        );
        assert_eq!(
            output(serde_json::json!({"start_line": 1})).file_line_range(),
            None
        );
        assert_eq!(
            output(serde_json::json!({"start_line": 0, "end_line": 10})).file_line_range(),
            None
        );
        assert_eq!(
            output(serde_json::json!({"start_line": 20, "end_line": 10})).file_line_range(),
            None
        );
    }

    #[test]
    fn proves_no_effect_covers_exactly_the_instruction_quality_refusals() {
        for class in [
            ToolFailureClass::NoExactMatch,
            ToolFailureClass::AmbiguousMatch,
            ToolFailureClass::NoSearchMatch,
            ToolFailureClass::HiddenPath,
        ] {
            assert!(
                class.proves_no_effect(),
                "{:?} judges instruction quality only",
                class
            );
        }
        for class in [
            ToolFailureClass::StaleRevision,
            ToolFailureClass::PathNotFound,
            ToolFailureClass::ProcessExit,
            ToolFailureClass::VerificationFailure,
            ToolFailureClass::Timeout,
            ToolFailureClass::Cancellation,
            ToolFailureClass::Io,
            ToolFailureClass::InvalidRequest,
            ToolFailureClass::ShellDialectMismatch,
            ToolFailureClass::CommandUnavailable,
            ToolFailureClass::MissingProjectMarker,
            ToolFailureClass::SurfaceUnavailable,
            ToolFailureClass::SchemaMismatch,
            ToolFailureClass::DuplicateNoProgress,
        ] {
            assert!(
                !class.proves_no_effect(),
                "{:?} owes a reconciliation or has unknown effects",
                class
            );
        }
        // The admitted set stays parseable end to end.
        for class in [
            ToolFailureClass::NoExactMatch,
            ToolFailureClass::AmbiguousMatch,
            ToolFailureClass::NoSearchMatch,
            ToolFailureClass::HiddenPath,
        ] {
            assert_eq!(ToolFailureClass::parse(class.as_str()), Some(class));
        }
    }

    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// 进程相关的宿主映射镜像 tool-runtime 的内置项：契约层没有内置
    /// 表，覆盖测试在本地装这三条绑定。
    use crate::host_policy::HostToolPolicies as _;
    struct ProcessPolicies;

    impl crate::HostToolPolicies for ProcessPolicies {
        fn policy_for(&self, tool_name: &str) -> Option<&crate::HostToolPolicy> {
            static POLICIES: std::sync::LazyLock<Vec<crate::HostToolPolicy>> =
                std::sync::LazyLock::new(|| {
                    vec![
                        crate::HostToolPolicy {
                            tool_name: "process.run".into(),
                            binding: crate::HostEffectBinding::ExecArgv {
                                argv_arg: "argv".into(),
                            },
                        },
                        crate::HostToolPolicy {
                            tool_name: "shell.exec".into(),
                            binding: crate::HostEffectBinding::ShellExec {
                                command_arg: "command".into(),
                                dialect_arg: "dialect".into(),
                            },
                        },
                        crate::HostToolPolicy {
                            tool_name: "process.session".into(),
                            binding: crate::HostEffectBinding::SessionExec {
                                argv_arg: "argv".into(),
                                action_arg: "action".into(),
                            },
                        },
                    ]
                });
            POLICIES.iter().find(|policy| policy.tool_name == tool_name)
        }
    }

    fn derive_effect_intent(call: &ToolCall, spec: &ToolSpec) -> EffectIntent {
        ProcessPolicies.effect_intent(call, spec)
    }

    fn process_spawn_is_covered(tool_name: &str, arguments: &Value, actual: &EffectIntent) -> bool {
        crate::process_spawn_is_covered(&ProcessPolicies, tool_name, arguments, actual)
    }

    #[test]
    fn effect_intent_round_trips_and_maps_to_risk() {
        for intent in [
            EffectIntent::ReadOnly,
            EffectIntent::WorkspaceWrite {
                path: "src/main.rs".into(),
                content_bytes: 42,
            },
            EffectIntent::ExecArgv {
                program: "cargo".into(),
                argv: vec!["test".into()],
            },
            EffectIntent::ShellExec {
                dialect: "sh".into(),
                command_digest: shell_command_digest("cargo test"),
            },
        ] {
            let value = serde_json::to_value(&intent).unwrap();
            let back: EffectIntent = serde_json::from_value(value).unwrap();
            assert_eq!(back, intent);
        }
        assert_eq!(EffectIntent::ReadOnly.risk(), ToolRisk::ReadOnly);
        assert_eq!(
            EffectIntent::WorkspaceWrite {
                path: "x".into(),
                content_bytes: 1
            }
            .risk(),
            ToolRisk::WorkspaceWrite
        );
        assert_eq!(
            EffectIntent::ExecArgv {
                program: "x".into(),
                argv: Vec::new(),
            }
            .risk(),
            ToolRisk::ProcessExecution
        );
        assert_eq!(
            EffectIntent::ShellExec {
                dialect: String::new(),
                command_digest: shell_command_digest("x"),
            }
            .risk(),
            ToolRisk::ProcessExecution
        );
    }

    #[test]
    fn effect_ack_settlement_round_trips_typed_and_rejects_unknown_kinds() {
        let cases = [
            (
                EffectAckSettlement::NotApplied,
                serde_json::json!({"kind": "not_applied"}),
            ),
            (
                EffectAckSettlement::Applied {
                    durability: EffectDurability::Durable,
                },
                serde_json::json!({"kind": "applied", "durability": "Durable"}),
            ),
            (
                EffectAckSettlement::Applied {
                    durability: EffectDurability::DurabilityFailed("lost write".into()),
                },
                serde_json::json!({
                    "kind": "applied",
                    "durability": {"DurabilityFailed": "lost write"}
                }),
            ),
            (
                EffectAckSettlement::Unknown,
                serde_json::json!({"kind": "unknown"}),
            ),
        ];
        for (settlement, expected) in cases {
            let value = serde_json::to_value(&settlement).unwrap();
            assert_eq!(value, expected, "typed settlement wire shape");
            let back: EffectAckSettlement = serde_json::from_value(value).unwrap();
            assert_eq!(back, settlement);
        }
        // 未记录的 future kind 必须被拒绝，绝不能静默接受或折叠。
        let error = serde_json::from_value::<EffectAckSettlement>(serde_json::json!({
            "kind": "future_settlement"
        }))
        .unwrap_err();
        assert!(error.to_string().contains("future_settlement"), "{error}");
        // 破旧布尔帧也不再静默解码：新日志只接受 typed settlement。
        let error =
            serde_json::from_value::<EffectAckSettlement>(serde_json::json!(true)).unwrap_err();
        assert!(error.to_string().contains("invalid type"), "{error}");
    }

    #[test]
    fn compact_for_model_surface_preserves_call_semantics() {
        let spec = ToolSpec {
            name: "edit.patch".into(),
            description: "x".repeat(200),
            input_schema: serde_json::json!({
                "type": "object",
                "description": "root",
                "properties": {
                    "path": {"type": "string", "description": "target"}
                }
            }),
            risk: ToolRisk::WorkspaceWrite,
            output_budget: None,
            roles: Vec::new(),
        }
        .compact_for_model_surface();
        assert!(spec.description.chars().count() <= MAX_TOOL_SURFACE_DESCRIPTION_CHARS);
        assert_eq!(spec.input_schema["description"], "root");
        assert_eq!(
            spec.input_schema["properties"]["path"]["description"],
            "target"
        );
        assert_eq!(spec.input_schema["properties"]["path"]["type"], "string");
    }

    #[test]
    fn approved_workspace_write_covers_the_same_canonical_path_only() {
        // The canonical form is separator-independent only where the
        // platform treats `\` and `/` as the same separator (Windows);
        // on POSIX `\` is an ordinary filename character. Use the native
        // separator so the approved path is the same canonical file.
        let approved = EffectIntent::WorkspaceWrite {
            path: format!("src{}util.py", std::path::MAIN_SEPARATOR),
            content_bytes: 32,
        };
        assert!(approved.covers(&EffectIntent::WorkspaceWrite {
            path: "src/util.py".into(),
            content_bytes: 32,
        }));
        assert!(approved.covers(&EffectIntent::WorkspaceWrite {
            path: "src/util.py".into(),
            content_bytes: 8,
        }));
        #[cfg(not(windows))]
        {
            // A literal backslash names a different file on POSIX: the
            // slash form must not cover it (fail closed).
            let posix_backslash = EffectIntent::WorkspaceWrite {
                path: r"src\util.py".into(),
                content_bytes: 32,
            };
            assert!(!posix_backslash.covers(&EffectIntent::WorkspaceWrite {
                path: "src/util.py".into(),
                content_bytes: 32,
            }));
        }
        assert!(!approved.covers(&EffectIntent::WorkspaceWrite {
            path: "src/utils.py".into(),
            content_bytes: 8,
        }));
        assert!(!approved.covers(&EffectIntent::WorkspaceWrite {
            path: "src/util.py".into(),
            content_bytes: 33,
        }));
        assert!(!approved.covers(&exec_argv_intent(&["echo".into(), "hi".into()])));
        assert!(
            !EffectIntent::WorkspaceWrite {
                path: String::new(),
                content_bytes: 32,
            }
            .covers(&EffectIntent::WorkspaceWrite {
                path: "src/util.py".into(),
                content_bytes: 1,
            })
        );
        assert!(!exec_argv_intent(&["cargo".into(), "test".into()]).covers(
            &EffectIntent::WorkspaceWrite {
                path: "src/lib.rs".into(),
                content_bytes: 1,
            }
        ));
    }

    #[test]
    fn write_set_intent_covers_only_the_exact_set() {
        let approved = EffectIntent::WorkspaceWriteSet {
            writes: vec![
                WorkspaceWriteBound {
                    path: "src/a.rs".into(),
                    max_bytes: 60,
                },
                WorkspaceWriteBound {
                    path: "src/b.rs".into(),
                    max_bytes: 40,
                },
            ],
        };
        let bound = |path: &str, max_bytes: u64| WorkspaceWriteBound {
            path: path.into(),
            max_bytes,
        };
        // Same set — order-insensitive — each entry within its bound.
        assert!(approved.covers(&EffectIntent::WorkspaceWriteSet {
            writes: vec![bound("src/b.rs", 40), bound("src/a.rs", 60)],
        }));
        // Subset is covered: approving two files and writing one is safe
        // (the danger is the reverse — writing files outside the set).
        assert!(approved.covers(&EffectIntent::WorkspaceWriteSet {
            writes: vec![bound("src/a.rs", 60)],
        }));
        // A different second file is never covered ().
        assert!(!approved.covers(&EffectIntent::WorkspaceWriteSet {
            writes: vec![bound("src/a.rs", 1), bound("secret/b.rs", 1)],
        }));
        // One entry over its per-entry bound is not covered, even when
        // the other entries are small.
        assert!(!approved.covers(&EffectIntent::WorkspaceWriteSet {
            writes: vec![bound("src/a.rs", 61), bound("src/b.rs", 1)],
        }));
        // A single write to one member file stays covered within that
        // entry's bound.
        assert!(approved.covers(&EffectIntent::WorkspaceWrite {
            path: "src/b.rs".into(),
            content_bytes: 40,
        }));
        assert!(!approved.covers(&EffectIntent::WorkspaceWrite {
            path: "src/b.rs".into(),
            content_bytes: 41,
        }));
        // The reverse direction can never hold: one approved path must
        // not widen into a multi-file set.
        assert!(
            !EffectIntent::WorkspaceWrite {
                path: "src/a.rs".into(),
                content_bytes: 100,
            }
            .covers(&EffectIntent::WorkspaceWriteSet {
                writes: vec![bound("src/a.rs", 1), bound("src/b.rs", 1)],
            })
        );
        // An uncanonicalizable member fails closed.
        assert!(
            !EffectIntent::WorkspaceWriteSet {
                writes: vec![bound("src/a.rs", 1), bound("../escape", 1)],
            }
            .covers(&EffectIntent::WorkspaceWriteSet {
                writes: vec![bound("src/a.rs", 1), bound("../escape", 1)],
            })
        );
    }

    #[test]
    fn approved_workspace_paths_and_actual_reporting() {
        // The commit-time Actual ⊆ Approved seam: the intent exposes its
        // canonical path set; a reporting effect exposes real writes.
        let set = EffectIntent::WorkspaceWriteSet {
            writes: vec![
                WorkspaceWriteBound {
                    path: format!("src{}a.rs", std::path::MAIN_SEPARATOR),
                    max_bytes: 10,
                },
                WorkspaceWriteBound {
                    path: "src/b.rs".into(),
                    max_bytes: 10,
                },
            ],
        };
        let mut paths = set.approved_workspace_paths();
        paths.sort();
        assert_eq!(paths, vec!["src/a.rs".to_string(), "src/b.rs".to_string()]);
        assert_eq!(
            EffectIntent::WorkspaceWrite {
                path: "src/a.rs".into(),
                content_bytes: 5,
            }
            .approved_workspace_paths(),
            vec!["src/a.rs".to_string()]
        );
        assert!(EffectIntent::ReadOnly.approved_workspace_paths().is_empty());
        // Uncanonicalizable paths drop out; an intent that cannot name a
        // single canonical path approves nothing.
        assert!(
            EffectIntent::WorkspaceWrite {
                path: "../escape".into(),
                content_bytes: 5,
            }
            .approved_workspace_paths()
            .is_empty()
        );
    }

    fn process_spec(name: &str) -> ToolSpec {
        ToolSpec {
            name: name.into(),
            description: "p".into(),
            input_schema: serde_json::json!({"type": "object"}),
            risk: ToolRisk::ProcessExecution,
            output_budget: None,
            roles: vec![ToolSemanticRole::EscapeHatch],
        }
    }

    #[test]
    fn process_run_intent_comes_from_argv_not_an_unused_command_field() {
        let call = ToolCall {
            id: "c".into(),
            name: "process.run".into(),
            arguments: serde_json::json!({
                "command": "cargo test",
                "argv": ["echo", "hi"]
            }),
        };
        assert_eq!(
            derive_effect_intent(&call, &process_spec("process.run")),
            exec_argv_intent(&["echo".into(), "hi".into()])
        );
        assert!(process_spawn_is_covered(
            "process.run",
            &call.arguments,
            &exec_argv_intent(&["echo".into(), "hi".into()])
        ));
        assert!(!process_spawn_is_covered(
            "process.run",
            &call.arguments,
            &exec_argv_intent(&["cargo".into(), "test".into()])
        ));
        // Joining argv and splitting on whitespace used to make
        // `["git", "status && evil"]` look like `git status && evil`.
        let joined_trap = ToolCall {
            id: "c".into(),
            name: "process.run".into(),
            arguments: serde_json::json!({"argv": ["git", "status && something-dangerous"]}),
        };
        let grant = exec_argv_intent(&["git".into(), "status".into()]);
        let actual = derive_effect_intent(&joined_trap, &process_spec("process.run"));
        assert!(
            !grant.covers(&actual),
            "argument boundaries must survive: {actual:?}"
        );
        assert!(grant.covers(&exec_argv_intent(&[
            "git".into(),
            "status".into(),
            "--porcelain".into()
        ])));
    }

    #[test]
    fn shell_exec_intent_is_exact_digest_not_a_command_prefix() {
        let call = ToolCall {
            id: "c".into(),
            name: "shell.exec".into(),
            arguments: serde_json::json!({
                "command": "cargo test",
                "argv": ["rm", "-rf", "."]
            }),
        };
        assert_eq!(
            derive_effect_intent(&call, &process_spec("shell.exec")),
            shell_exec_intent("", "cargo test")
        );
        assert!(process_spawn_is_covered(
            "shell.exec",
            &call.arguments,
            &shell_exec_intent("sh", "cargo test")
        ));
        assert!(
            !process_spawn_is_covered(
                "shell.exec",
                &call.arguments,
                &shell_exec_intent("sh", "cargo test --all")
            ),
            "shell standing/spawn coverage is exact command, not a prefix"
        );
        assert!(!process_spawn_is_covered(
            "shell.exec",
            &call.arguments,
            &shell_exec_intent("sh", "rm -rf .")
        ));
        assert!(
            !shell_exec_intent("", "git status")
                .covers(&shell_exec_intent("", "git status && something-dangerous")),
            "shell && must not inherit a prefix grant"
        );
    }

    #[test]
    fn process_session_start_intent_comes_from_argv() {
        let call = ToolCall {
            id: "c".into(),
            name: "process.session".into(),
            arguments: serde_json::json!({
                "action": "start",
                "command": "rm -rf .",
                "argv": ["python", "-m", "http.server"]
            }),
        };
        assert_eq!(
            derive_effect_intent(&call, &process_spec("process.session")),
            exec_argv_intent(&["python".into(), "-m".into(), "http.server".into()])
        );
        assert!(process_spawn_is_covered(
            "process.session",
            &call.arguments,
            &exec_argv_intent(&[
                "python".into(),
                "-m".into(),
                "http.server".into(),
                "--bind".into(),
                "127.0.0.1".into()
            ])
        ));
        assert!(!process_spawn_is_covered(
            "process.session",
            &call.arguments,
            &exec_argv_intent(&["rm".into(), "-rf".into(), ".".into()])
        ));
    }

    #[test]
    fn process_session_poll_and_stop_are_not_a_new_process_run() {
        for action in ["poll", "stop"] {
            let call = ToolCall {
                id: "c".into(),
                name: "process.session".into(),
                arguments: serde_json::json!({
                    "action": action,
                    "session_id": "s1",
                    "argv": ["cargo", "test"]
                }),
            };
            assert_eq!(
                derive_effect_intent(&call, &process_spec("process.session")),
                EffectIntent::ReadOnly,
                "{action} must ignore a leftover argv and not look like a new spawn"
            );
        }

        let unknown = ToolCall {
            id: "c".into(),
            name: "process.session".into(),
            arguments: serde_json::json!({"action": "exec", "argv": ["cargo", "test"]}),
        };
        assert_eq!(
            derive_effect_intent(&unknown, &process_spec("process.session")),
            exec_argv_intent(&[])
        );
    }

    #[test]
    fn unknown_process_tool_does_not_bind_command_or_argv() {
        let arguments = serde_json::json!({
            "command": "echo safe",
            "argv": ["rm", "-rf", "."]
        });
        assert!(!process_spawn_is_covered(
            "plugin.process",
            &arguments,
            &exec_argv_intent(&["rm".into(), "-rf".into(), ".".into()])
        ));
    }

    #[test]
    fn verification_is_typed_metadata_not_a_command_needle() {
        let cargo = ToolOutput {
            call_id: "c".into(),
            tool_name: "shell.exec".into(),
            ok: true,
            summary: "ok".into(),
            model_content: "ok".into(),
            artifact_ref: None,
            metadata: serde_json::json!({"command": "cargo test"}),
        };
        assert!(!cargo.is_verification());
        assert!(cargo.may_mutate_workspace());
        assert_eq!(
            cargo.mutation_footprint(),
            crate::MutationFootprint::Unknown
        );
        let mut typed = cargo.clone();
        typed.metadata = serde_json::json!({"command": "cargo test", "verification": true});
        assert!(typed.is_verification());
        assert!(typed.may_mutate_workspace());
        let mut opt_out = cargo;
        opt_out.metadata = serde_json::json!({"command": "ls", "mutates_workspace": false});
        assert!(!opt_out.may_mutate_workspace());
        assert_eq!(opt_out.mutation_footprint(), crate::MutationFootprint::None);
    }

    #[test]
    fn execution_attribution_is_bounded_and_verification_fails_closed() {
        let targets = (0..(crate::MAX_RESOURCE_TOUCHES + 4))
            .map(|index| format!(r"src\part-{index}.rs"))
            .chain(["src/part-0.rs".to_string()]);
        let observe = ToolExecutionAttribution::bounded(
            ToolExecutionPurpose::Observe,
            targets,
            VerificationReuse::TaskScoped,
        );
        assert_eq!(observe.targets.len(), crate::MAX_RESOURCE_TOUCHES);
        assert!(observe.targets.iter().all(|path| !path.contains('\\')));
        assert_eq!(observe.verification_reuse, VerificationReuse::None);
        assert!(!observe.reusable_verification());

        let verify = ToolExecutionAttribution::bounded(
            ToolExecutionPurpose::Verify,
            Vec::<String>::new(),
            VerificationReuse::TaskScoped,
        );
        assert!(verify.reusable_verification());
        assert!(verify.exact_verification_identity().is_none());

        let exact_without_identity = ToolExecutionAttribution::bounded(
            ToolExecutionPurpose::Verify,
            Vec::<String>::new(),
            VerificationReuse::ExactCurrentWorld,
        );
        assert!(exact_without_identity.reusable_verification());
        assert!(
            exact_without_identity
                .exact_verification_identity()
                .is_none()
        );

        let exact = exact_without_identity.with_verification_identity_material("host-policy:v3");
        let expected = crate::ContentDigest::sha256_bytes(b"host-policy:v3").to_string();
        assert_eq!(exact.exact_verification_identity(), Some(expected.as_str()));

        let provenance = VerificationRecipeProvenance {
            recipe_id: "rust.workspace".into(),
            recipe_revision: "cargo-workspace-v1".into(),
            coverage_domain: Some("workspace-tests".into()),
            domain_declaration_revision: Some(2),
            domain_source_digest: crate::ContentDigest::sha256_bytes(b"domain-v2").to_string(),
            class_identity_digest: "class-digest".into(),
        };
        // Without a captured identity the provenance is dropped fail-closed.
        assert!(
            ToolExecutionAttribution::bounded(
                ToolExecutionPurpose::Verify,
                Vec::<String>::new(),
                VerificationReuse::ExactCurrentWorld,
            )
            .with_verification_recipe(provenance.clone())
            .verification_recipe()
            .is_none()
        );
        let carried = exact.with_verification_recipe(provenance);
        let resolved = carried.verification_recipe().unwrap();
        assert_eq!(resolved.recipe_id, "rust.workspace");
        assert_eq!(resolved.domain_declaration_revision, Some(2));

        // Task-scoped verifiers never carry recipe provenance.
        let task_scoped = ToolExecutionAttribution::bounded(
            ToolExecutionPurpose::Verify,
            Vec::<String>::new(),
            VerificationReuse::TaskScoped,
        )
        .with_verification_recipe(VerificationRecipeProvenance {
            recipe_id: "r".into(),
            recipe_revision: "rev".into(),
            coverage_domain: None,
            domain_declaration_revision: None,
            domain_source_digest: String::new(),
            class_identity_digest: String::new(),
        });
        assert!(task_scoped.verification_recipe().is_none());
    }

    #[test]
    fn shell_is_an_escape_hatch_not_a_verifier() {
        assert_eq!(
            ToolSemanticRole::from_tool_name("shell.exec"),
            Some(ToolSemanticRole::EscapeHatch)
        );
        assert_eq!(
            ToolSemanticRole::from_tool_name("git.diff"),
            Some(ToolSemanticRole::InspectDiff)
        );
        assert_eq!(
            ToolSemanticRole::from_tool_name("fs.read"),
            Some(ToolSemanticRole::ReadResource)
        );
        assert_eq!(ToolSemanticRole::from_tool_name("fs.delete"), None);
        assert_eq!(ToolSemanticRole::from_tool_name("plugin.generated"), None);
        assert_eq!(
            ToolSemanticRole::parse_arg("mutate"),
            Some(ToolSemanticRole::Mutate)
        );
        assert_eq!(
            ToolSemanticRole::parse_arg("read"),
            Some(ToolSemanticRole::ReadResource)
        );
        assert_eq!(ToolSemanticRole::parse_arg("planner"), None);
        let stamped = ToolSpec {
            name: "tests.run".into(),
            roles: vec![ToolSemanticRole::Verify],
            ..ToolSpec::default()
        };
        assert!(stamped.has_role(ToolSemanticRole::Verify));
        assert!(!stamped.has_role(ToolSemanticRole::EscapeHatch));
        let unstamped = ToolSpec {
            name: "shell.exec".into(),
            ..ToolSpec::default()
        };
        assert!(unstamped.has_role(ToolSemanticRole::EscapeHatch));
        assert!(!unstamped.has_role(ToolSemanticRole::Verify));
        assert!(
            ToolSpec {
                name: "fs.delete".into(),
                ..ToolSpec::default()
            }
            .effective_roles()
            .is_empty(),
            "unknown fs.* names are not ReadResource"
        );
        assert!(
            ToolSpec {
                name: "plugin.generated".into(),
                ..ToolSpec::default()
            }
            .effective_roles()
            .is_empty(),
            "plugins must declare roles; they are not an escape hatch"
        );
        assert!(
            ToolSpec {
                name: crate::CAPABILITY_MANAGE.into(),
                ..ToolSpec::default()
            }
            .is_capability_search()
        );
    }

    #[test]
    fn failure_class_is_trusted_and_strips_retryable() {
        let mut metadata = serde_json::json!({"retryable": true, "path": "lib.rs"});
        attach_failure_class(&mut metadata, ToolFailureClass::StaleRevision);
        assert_eq!(metadata["failure_class"], "stale_revision");
        assert!(metadata.get("retryable").is_none());
        let output = tool_failure_output(
            "c1",
            "edit.replace",
            ToolFailureClass::NoExactMatch,
            "refused",
            "no exact match",
            serde_json::json!({"retryable": true}),
        );
        assert!(!output.ok);
        assert_eq!(output.failure_class(), Some(ToolFailureClass::NoExactMatch));
        assert!(output.metadata.get("retryable").is_none());
        let mut projected = output.clone();
        let diagnosis = take_runtime_diagnosis(&mut projected);
        apply_runtime_diagnosis(&mut projected, diagnosis);
        assert!(projected.metadata.get("failure_class").is_none());
        assert_eq!(
            projected.failure_class(),
            Some(ToolFailureClass::NoExactMatch)
        );
        assert!(projected.model_content.starts_with("runtime_failure:"));
        assert_eq!(
            projected.metadata["_runtime"]["failure_class"],
            "no_exact_match"
        );
        let mut forged = ToolOutput {
            call_id: "c2".into(),
            tool_name: "shell.exec".into(),
            ok: false,
            summary: "failed".into(),
            model_content: "command failed".into(),
            artifact_ref: None,
            metadata: serde_json::json!({
                "_runtime": {"failure_class": "timeout", "retryable": true},
                "failure_class": "command_unavailable",
                "recovery_hint": "use pwsh",
                "retryable": true,
                "shell_dialect": "pwsh"
            }),
        };
        let diagnosis = take_runtime_diagnosis(&mut forged);
        apply_runtime_diagnosis(&mut forged, diagnosis);
        assert!(forged.metadata.get("retryable").is_none());
        assert_eq!(
            forged.failure_class(),
            Some(ToolFailureClass::CommandUnavailable)
        );
        assert_eq!(forged.metadata["shell_dialect"], "pwsh");
        assert!(!forged.heats_working_set());
        let with_path = ToolOutput {
            call_id: "c3".into(),
            tool_name: "fs.read".into(),
            ok: true,
            summary: "read".into(),
            model_content: "     1 | fn main() {}".into(),
            artifact_ref: None,
            metadata: serde_json::json!({"path": "src\\foo.rs", "revision": "abc"}),
        };
        assert!(with_path.heats_working_set());
        let touches = with_path.resource_touches();
        assert_eq!(touches.len(), 1);
        assert_eq!(touches[0].path, "src/foo.rs");
        assert_eq!(touches[0].revision.as_deref(), Some("abc"));
        let stdout_only = ToolOutput {
            call_id: "c4".into(),
            tool_name: "shell.exec".into(),
            ok: true,
            summary: "ok".into(),
            model_content: "compiled AuthService.rs and CacheStore.rs".into(),
            artifact_ref: None,
            metadata: serde_json::json!({}),
        };
        assert!(
            !stdout_only.heats_working_set(),
            "stdout without a stamped path must not heat"
        );
        assert!(stdout_only.resource_touches().is_empty());
        let patch = ToolOutput {
            call_id: "c5".into(),
            tool_name: "edit.patch".into(),
            ok: true,
            summary: "applied".into(),
            model_content: "patch applied: 2 file(s)".into(),
            artifact_ref: None,
            metadata: serde_json::json!({
                "files": [
                    {"path": "src\\a.rs", "revision": "aa"},
                    {"path": "src/b.rs", "revision": "bb"}
                ]
            }),
        };
        let patch_touches = patch.resource_touches();
        assert!(patch.heats_working_set());
        assert_eq!(patch_touches.len(), 2);
        assert_eq!(patch_touches[0].path, "src/a.rs");
        assert_eq!(patch_touches[0].revision.as_deref(), Some("aa"));
        assert_eq!(patch_touches[1].path, "src/b.rs");
        assert_eq!(patch_touches[1].revision.as_deref(), Some("bb"));
    }

    #[test]
    fn deterministic_refusal_has_no_mutation_footprint() {
        // a refusal executed nothing, so no known fact went
        // stale — while its trusted path+revision stamp remains a usable
        // observation.
        let refused = tool_failure_output(
            "c1",
            "edit.replace",
            ToolFailureClass::StaleRevision,
            "refused",
            "stale_revision",
            serde_json::json!({"path": "src/a.rs", "revision": "rev2"}),
        );
        assert_eq!(refused.mutation_footprint(), crate::MutationFootprint::None);

        // A failed process may have partial side effects: Unknown.
        let crashed = tool_failure_output(
            "c2",
            "shell.exec",
            ToolFailureClass::ProcessExit,
            "failed",
            "exit 1",
            serde_json::json!({"command": "cargo test"}),
        );
        assert_eq!(
            crashed.mutation_footprint(),
            crate::MutationFootprint::Unknown
        );

        // A successful write keeps its Known footprint.
        let applied = ToolOutput {
            call_id: "c3".into(),
            tool_name: "fs.write".into(),
            ok: true,
            summary: "wrote".into(),
            model_content: "wrote".into(),
            artifact_ref: None,
            metadata: serde_json::json!({"path": "src/a.rs", "revision": "rev3"}),
        };
        assert_eq!(
            applied.mutation_footprint(),
            crate::MutationFootprint::Known(vec![crate::ResourceTouch {
                path: "src/a.rs".into(),
                revision: Some("rev3".into()),
            }])
        );
    }

    #[test]
    fn untrusted_error_prose_cannot_mint_an_approval_verdict() {
        for prose in ["tool denied by approval policy", "approval check failed"] {
            let mut output = tool_failure_output(
                "call",
                "external.tool",
                ToolFailureClass::ApprovalDenied,
                prose,
                prose,
                serde_json::json!({"executed": false}),
            );
            sanitize_untrusted_producer_output(&mut output);
            let diagnosis = take_runtime_diagnosis(&mut output);
            apply_runtime_diagnosis(&mut output, diagnosis);
            assert_ne!(
                output.failure_class(),
                Some(ToolFailureClass::ApprovalDenied)
            );
        }
    }

    #[test]
    fn failure_class_from_message_covers_core_cases() {
        assert_eq!(
            failure_class_from_message("cancelled"),
            ToolFailureClass::Cancellation
        );
        assert_eq!(
            failure_class_from_message("command timed out"),
            ToolFailureClass::Timeout
        );
        assert_eq!(
            failure_class_from_message("base_revision mismatch"),
            ToolFailureClass::StaleRevision
        );
        assert_eq!(
            failure_class_from_message(
                "tool 'shell.exec' was not exposed on model surface revision 7"
            ),
            ToolFailureClass::InvalidRequest,
            "only Core may mint the typed pre-dispatch surface incident"
        );
        assert_eq!(
            failure_class_from_message("open dir C:\\tmp\\src: NTSTATUS 0xc0000034"),
            ToolFailureClass::PathNotFound
        );
        assert_eq!(
            failure_class_from_message("open file: not found (NTSTATUS 0xc000003a)"),
            ToolFailureClass::PathNotFound
        );
    }

    #[test]
    fn operation_effect_context_must_match_the_dispatch_request() {
        let run_id = RunId::new();
        let call = ToolCall {
            id: "call-1".into(),
            name: "fs.write".into(),
            arguments: serde_json::json!({"path": "src/lib.rs", "content": "x"}),
        };
        let context = OperationEffectContext {
            identity: ToolOperationIdentity {
                run_id,
                task_id: None,
                turn_id: TurnId::new(),
                scope_id: None,
                operation_id: crate::OperationId::new(),
                generation: 1,
                call_id: call.id.clone(),
                tool_name: call.name.clone(),
                argument_digest: crate::ArgumentDigest::from_json(&call.arguments),
            },
            effect_id: EffectId::new(),
        };
        let request = ToolExecutionRequest {
            run_id,
            call: call.clone(),
            effect_context: Some(context.clone()),
            cancel: CancellationToken::new(),
        };
        assert!(request.validate().is_ok());

        let mut mismatched = request.clone();
        mismatched.call.arguments = serde_json::json!({"path": "src/lib.rs", "content": "y"});
        assert_eq!(
            mismatched.validate().unwrap_err(),
            "operation effect context does not match the tool request"
        );

        let mut nil_effect = context;
        nil_effect.effect_id = EffectId(uuid::Uuid::nil());
        assert_eq!(
            nil_effect.validate().unwrap_err(),
            "operation effect context contains a nil effect id"
        );
    }

    #[test]
    fn non_transactional_process_tools_are_the_named_builtins() {
        assert!(is_non_transactional_process_tool("shell.exec"));
        assert!(is_non_transactional_process_tool("process.run"));
        assert!(is_non_transactional_process_tool("process.session"));
        assert!(is_non_transactional_process_tool("verify.run"));
        assert!(!is_non_transactional_process_tool("fs.write"));
        assert!(!is_non_transactional_process_tool("git.status"));
        assert!(!is_non_transactional_process_tool("capability.manage"));
    }

    #[test]
    fn process_tool_requests_require_core_effect_identity() {
        let cases = [
            ("shell.exec", serde_json::json!({"command": "echo hi"})),
            ("process.run", serde_json::json!({"argv": ["echo", "hi"]})),
            (
                "verify.run",
                serde_json::json!({"recipe_id": "project.test"}),
            ),
            (
                "process.session",
                serde_json::json!({"action": "start", "argv": ["sleep", "1"]}),
            ),
            (
                "process.session",
                serde_json::json!({"action": "poll", "session_id": "s1"}),
            ),
            (
                "process.session",
                serde_json::json!({"action": "stop", "session_id": "s1"}),
            ),
        ];
        for (name, arguments) in cases {
            let request = ToolExecutionRequest {
                run_id: RunId::new(),
                call: ToolCall {
                    id: "call-1".into(),
                    name: name.into(),
                    arguments,
                },
                effect_context: None,
                cancel: CancellationToken::new(),
            };
            assert_eq!(
                request.validate().unwrap_err(),
                "non-transactional process tools require a Core-issued effect context",
                "{name} still requires Core-issued effect identity at dispatch"
            );
        }
    }

    #[test]
    fn process_tools_cannot_disguise_child_mutations_as_prepared_effects() {
        let output = ToolOutput {
            call_id: "c".into(),
            tool_name: "shell.exec".into(),
            ok: true,
            summary: "ran".into(),
            model_content: "ran".into(),
            artifact_ref: None,
            metadata: serde_json::json!({}),
        };
        let value =
            reject_staged_effect_for_process_tool("shell.exec", ToolOutcome::Value(output.clone()))
                .unwrap();
        assert!(matches!(value, ToolOutcome::Value(_)));

        let staged = reject_staged_effect_for_process_tool(
            "shell.exec",
            ToolOutcome::PreparedEffect {
                output,
                effect: Box::new(Vec::<Box<dyn Effect>>::new()),
            },
        )
        .unwrap_err();
        assert!(
            staged
                .to_string()
                .contains("cannot stage a prepared effect"),
            "{staged}"
        );
    }

    #[test]
    fn legacy_serialized_tool_request_defaults_to_no_effect_context() {
        let request: ToolExecutionRequest = serde_json::from_value(serde_json::json!({
            "run_id": RunId::new(),
            "call": {"id": "call-1", "name": "fs.read", "arguments": {}}
        }))
        .unwrap();
        assert!(request.effect_context.is_none());
        assert!(request.validate().is_ok());
    }

    /// Records whether it was committed or rolled back, optionally failing
    /// its own commit — the observable trace for the composite semantics.
    #[derive(Clone, Copy)]
    enum RecordingCommit {
        Durable,
        NotApplied,
        DurabilityFailed,
        Unknown,
    }

    struct RecordingEffect {
        label: String,
        commits: Arc<AtomicUsize>,
        rollbacks: Arc<AtomicUsize>,
        result: RecordingCommit,
    }

    #[async_trait::async_trait]
    impl Effect for RecordingEffect {
        fn describe(&self) -> String {
            self.label.clone()
        }
        async fn commit(self: Box<Self>) -> EffectReceipt {
            self.commits.fetch_add(1, Ordering::SeqCst);
            match self.result {
                RecordingCommit::Durable => EffectReceipt::Applied {
                    durability: EffectDurability::Durable,
                    evidence: Some(self.label),
                },
                RecordingCommit::NotApplied => EffectReceipt::NotApplied {
                    error: "boom".into(),
                },
                RecordingCommit::DurabilityFailed => EffectReceipt::Applied {
                    durability: EffectDurability::DurabilityFailed("journal unavailable".into()),
                    evidence: Some(self.label),
                },
                RecordingCommit::Unknown => EffectReceipt::Unknown {
                    error: "timeout".into(),
                },
            }
        }
        async fn rollback(self: Box<Self>, _reason: &str) -> AgentResult<()> {
            self.rollbacks.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    struct FailingRollbackEffect {
        rollbacks: Arc<AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl Effect for FailingRollbackEffect {
        fn describe(&self) -> String {
            "failing rollback effect".into()
        }

        async fn commit(self: Box<Self>) -> EffectReceipt {
            panic!("failing rollback fixture must not commit")
        }

        async fn rollback(self: Box<Self>, _reason: &str) -> AgentResult<()> {
            self.rollbacks.fetch_add(1, Ordering::SeqCst);
            Err(AgentError::RecoveryRequired(
                "simulated rollback failure".into(),
            ))
        }
    }

    fn composite(effects: Vec<Box<dyn Effect>>) -> Box<dyn Effect> {
        Box::new(effects)
    }

    #[tokio::test]
    async fn composite_effect_commits_every_sub_effect_in_order() {
        let commits = Arc::new(AtomicUsize::new(0));
        let rollbacks = Arc::new(AtomicUsize::new(0));
        let effect = composite(vec![
            Box::new(RecordingEffect {
                label: "a".into(),
                commits: commits.clone(),
                rollbacks: rollbacks.clone(),
                result: RecordingCommit::Durable,
            }),
            Box::new(RecordingEffect {
                label: "b".into(),
                commits: commits.clone(),
                rollbacks: rollbacks.clone(),
                result: RecordingCommit::Durable,
            }),
            Box::new(RecordingEffect {
                label: "c".into(),
                commits: commits.clone(),
                rollbacks: rollbacks.clone(),
                result: RecordingCommit::Durable,
            }),
        ]);
        let receipt = effect.commit().await;
        assert!(
            matches!(
                &receipt,
                EffectReceipt::Applied {
                    durability: EffectDurability::Durable,
                    evidence,
                } if evidence.as_deref() == Some("a,b,c")
            ),
            "all three sub-effects commit and their evidence is aggregated: {receipt:?}"
        );
        assert_eq!(commits.load(Ordering::SeqCst), 3);
        assert_eq!(rollbacks.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn composite_effect_reports_partial_application_and_cleans_the_remainder() {
        // Once `a` lands, `b` cannot make the aggregate claim that nothing
        // happened. `c` must not commit and its preparation must be cleaned.
        let ca = Arc::new(AtomicUsize::new(0));
        let cb = Arc::new(AtomicUsize::new(0));
        let cc = Arc::new(AtomicUsize::new(0));
        let rollbacks = Arc::new(AtomicUsize::new(0));
        let effect = composite(vec![
            Box::new(RecordingEffect {
                label: "a".into(),
                commits: ca.clone(),
                rollbacks: rollbacks.clone(),
                result: RecordingCommit::Durable,
            }),
            Box::new(RecordingEffect {
                label: "b".into(),
                commits: cb.clone(),
                rollbacks: rollbacks.clone(),
                result: RecordingCommit::NotApplied,
            }),
            Box::new(RecordingEffect {
                label: "c".into(),
                commits: cc.clone(),
                rollbacks: rollbacks.clone(),
                result: RecordingCommit::Durable,
            }),
        ]);
        let receipt = effect.commit().await;
        match receipt {
            EffectReceipt::Applied {
                durability: EffectDurability::DurabilityFailed(error),
                evidence,
            } => {
                assert!(error.contains("composite partially applied"));
                assert_eq!(evidence.as_deref(), Some("a"));
            }
            other => panic!("the composite must report the application truth: {other:?}"),
        }
        assert_eq!(ca.load(Ordering::SeqCst), 1, "'a' committed first");
        assert_eq!(cb.load(Ordering::SeqCst), 1, "'b' attempted and failed");
        assert_eq!(
            cc.load(Ordering::SeqCst),
            0,
            "'c' must never run after the failure"
        );
        assert_eq!(
            rollbacks.load(Ordering::SeqCst),
            1,
            "the unattempted 'c' preparation must be cleaned"
        );
    }

    #[tokio::test]
    async fn composite_effect_preserves_not_applied_when_nothing_landed() {
        let first_commits = Arc::new(AtomicUsize::new(0));
        let later_commits = Arc::new(AtomicUsize::new(0));
        let rollbacks = Arc::new(AtomicUsize::new(0));
        let effect = composite(vec![
            Box::new(RecordingEffect {
                label: "a".into(),
                commits: first_commits.clone(),
                rollbacks: rollbacks.clone(),
                result: RecordingCommit::NotApplied,
            }),
            Box::new(RecordingEffect {
                label: "b".into(),
                commits: later_commits.clone(),
                rollbacks: rollbacks.clone(),
                result: RecordingCommit::Durable,
            }),
        ]);

        assert!(matches!(
            effect.commit().await,
            EffectReceipt::NotApplied { error } if error == "boom"
        ));
        assert_eq!(first_commits.load(Ordering::SeqCst), 1);
        assert_eq!(later_commits.load(Ordering::SeqCst), 0);
        assert_eq!(rollbacks.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn composite_effect_preserves_unknown_when_nothing_definitely_landed() {
        let commits = Arc::new(AtomicUsize::new(0));
        let rollbacks = Arc::new(AtomicUsize::new(0));
        let effect = composite(vec![
            Box::new(RecordingEffect {
                label: "a".into(),
                commits: commits.clone(),
                rollbacks: rollbacks.clone(),
                result: RecordingCommit::Unknown,
            }),
            Box::new(RecordingEffect {
                label: "b".into(),
                commits: commits.clone(),
                rollbacks: rollbacks.clone(),
                result: RecordingCommit::Durable,
            }),
        ]);

        assert!(matches!(
            effect.commit().await,
            EffectReceipt::Unknown { error } if error == "timeout"
        ));
        assert_eq!(commits.load(Ordering::SeqCst), 1);
        assert_eq!(rollbacks.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn composite_effect_reports_definite_partial_application_before_unknown() {
        let commits = Arc::new(AtomicUsize::new(0));
        let rollbacks = Arc::new(AtomicUsize::new(0));
        let effect = composite(vec![
            Box::new(RecordingEffect {
                label: "a".into(),
                commits: commits.clone(),
                rollbacks: rollbacks.clone(),
                result: RecordingCommit::Durable,
            }),
            Box::new(RecordingEffect {
                label: "b".into(),
                commits: commits.clone(),
                rollbacks: rollbacks.clone(),
                result: RecordingCommit::Unknown,
            }),
            Box::new(RecordingEffect {
                label: "c".into(),
                commits: commits.clone(),
                rollbacks: rollbacks.clone(),
                result: RecordingCommit::Durable,
            }),
        ]);

        assert!(matches!(
            effect.commit().await,
            EffectReceipt::Applied {
                durability: EffectDurability::DurabilityFailed(error),
                evidence: Some(evidence),
            } if error.contains("definitely landed") && evidence == "a"
        ));
        assert_eq!(commits.load(Ordering::SeqCst), 2);
        assert_eq!(rollbacks.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn composite_effect_aggregates_evidence_for_a_durability_failure() {
        let commits = Arc::new(AtomicUsize::new(0));
        let rollbacks = Arc::new(AtomicUsize::new(0));
        let effect = composite(vec![
            Box::new(RecordingEffect {
                label: "a".into(),
                commits: commits.clone(),
                rollbacks: rollbacks.clone(),
                result: RecordingCommit::Durable,
            }),
            Box::new(RecordingEffect {
                label: "b".into(),
                commits: commits.clone(),
                rollbacks: rollbacks.clone(),
                result: RecordingCommit::DurabilityFailed,
            }),
            Box::new(RecordingEffect {
                label: "c".into(),
                commits: commits.clone(),
                rollbacks: rollbacks.clone(),
                result: RecordingCommit::Durable,
            }),
        ]);

        assert!(matches!(
            effect.commit().await,
            EffectReceipt::Applied {
                durability: EffectDurability::DurabilityFailed(error),
                evidence: Some(evidence),
            } if error == "journal unavailable" && evidence == "a,b"
        ));
        assert_eq!(commits.load(Ordering::SeqCst), 2);
        assert_eq!(rollbacks.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn composite_effect_bounds_aggregated_evidence() {
        let commits = Arc::new(AtomicUsize::new(0));
        let rollbacks = Arc::new(AtomicUsize::new(0));
        let effect = composite(vec![Box::new(RecordingEffect {
            label: "界".repeat(MAX_COMPOSITE_EVIDENCE_CHARS + 10),
            commits,
            rollbacks,
            result: RecordingCommit::Durable,
        })]);

        let EffectReceipt::Applied {
            evidence: Some(evidence),
            ..
        } = effect.commit().await
        else {
            panic!("a durable child must produce an applied aggregate");
        };
        assert_eq!(evidence.chars().count(), MAX_COMPOSITE_EVIDENCE_CHARS);
        assert!(evidence.ends_with(COMPOSITE_EVIDENCE_TRUNCATED));
    }

    #[tokio::test]
    async fn composite_effect_rolls_back_every_sub_effect() {
        let commits = Arc::new(AtomicUsize::new(0));
        let rollbacks = Arc::new(AtomicUsize::new(0));
        let effect = composite(vec![
            Box::new(RecordingEffect {
                label: "a".into(),
                commits: commits.clone(),
                rollbacks: rollbacks.clone(),
                result: RecordingCommit::Durable,
            }),
            Box::new(RecordingEffect {
                label: "b".into(),
                commits: commits.clone(),
                rollbacks: rollbacks.clone(),
                result: RecordingCommit::Durable,
            }),
        ]);
        effect.rollback("superseded").await.unwrap();
        assert_eq!(commits.load(Ordering::SeqCst), 0);
        assert_eq!(rollbacks.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn composite_rollback_attempts_every_child_and_propagates_failure() {
        let commits = Arc::new(AtomicUsize::new(0));
        let rollbacks = Arc::new(AtomicUsize::new(0));
        let effect = composite(vec![
            Box::new(RecordingEffect {
                label: "a".into(),
                commits: commits.clone(),
                rollbacks: rollbacks.clone(),
                result: RecordingCommit::Durable,
            }),
            Box::new(FailingRollbackEffect {
                rollbacks: rollbacks.clone(),
            }),
            Box::new(RecordingEffect {
                label: "c".into(),
                commits,
                rollbacks: rollbacks.clone(),
                result: RecordingCommit::Durable,
            }),
        ]);

        let error = effect.rollback("superseded").await.unwrap_err();
        assert!(
            matches!(error, AgentError::RecoveryRequired(message) if message.contains("simulated rollback failure"))
        );
        assert_eq!(rollbacks.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn composite_not_applied_with_unsettled_remainder_is_unknown() {
        let commits = Arc::new(AtomicUsize::new(0));
        let rollbacks = Arc::new(AtomicUsize::new(0));
        let receipt = composite(vec![
            Box::new(RecordingEffect {
                label: "first".into(),
                commits,
                rollbacks: rollbacks.clone(),
                result: RecordingCommit::NotApplied,
            }),
            Box::new(FailingRollbackEffect {
                rollbacks: rollbacks.clone(),
            }),
        ])
        .commit()
        .await;

        assert!(matches!(
            receipt,
            EffectReceipt::Unknown { error }
                if error.contains("remaining prepared-effect cleanup")
                    && error.contains("simulated rollback failure")
        ));
        assert_eq!(rollbacks.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn lease_report_keeps_exact_totals_with_a_bounded_sorted_sample() {
        let mut left = ToolLeaseReconcileReport::default();
        for index in (0..MAX_TOOL_LEASE_REPORT_NAMES + 3).rev() {
            left.record_released(&format!("tool.{index:02}"));
        }
        let mut right = ToolLeaseReconcileReport::default();
        right.record_retained();
        right.record_retained_persistent();
        right.record_released("aaa.first");
        left.merge(right);

        assert_eq!(
            left.examined_loaded_optional,
            MAX_TOOL_LEASE_REPORT_NAMES + 6
        );
        assert_eq!(left.retained_by_root, 1);
        assert_eq!(left.retained_by_persistent_source, 1);
        assert_eq!(left.released_to_warm, MAX_TOOL_LEASE_REPORT_NAMES + 4);
        assert_eq!(left.released_tools.len(), MAX_TOOL_LEASE_REPORT_NAMES);
        assert_eq!(
            left.released_tools_truncated,
            left.released_to_warm - left.released_tools.len()
        );
        assert!(
            left.released_tools
                .windows(2)
                .all(|pair| pair[0] <= pair[1])
        );
        assert_eq!(left.released_tools[0], "aaa.first");
    }
}
