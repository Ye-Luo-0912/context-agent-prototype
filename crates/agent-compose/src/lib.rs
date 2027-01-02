//! Reusable application/bootstrap composition: one stateless,
//! actor-free function turns a `ComposeConfig` into a `RuntimeInstance`
//! wired over the module host. The TUI, any future CLI and the evaluation
//! harness share the same host wiring — context/model/tool/approval
//! modules, the optional event/artifact modules, the
//! `CapabilityAwareDispatcher` and `RuntimeServices` derivation — so a
//! composition change is exercised everywhere it is used.
//!
//! This crate owns no state and runs no loop: `compose` is a pure async
//! function of its inputs (stateless), and it never drives the actor
//! (actor-free — the caller subscribes, starts and drives the returned
//! instance). Like `agent-tui` it is a composition root: it may import
//! every concrete implementation, and nothing below `agent-runtime` may
//! import it.

use std::path::Path;
use std::sync::Arc;

mod model_request_log;
pub use model_request_log::{DebugModelRequestTransport, with_debug_model_request_log};

use agent_contracts::{
    AgentResult, ApprovalGate, BoundedCompactor, ContextEngine, ModelTransport,
    RuntimeEventEnvelope, ToolDispatcher,
};
use agent_core::CoreAuthorityConfig;
use agent_runtime::research::{ResearchConfig, ResearchMode};
use agent_runtime::{
    ApprovalModule, ArtifactModule, AuthorityRecoveryServices, CapabilityAwareDispatcher,
    ContextModule, EventModule, ModelModule, ModuleHost, RuntimeCheckpoint, RuntimeHandle,
    RuntimeInstance, RuntimeServices, ToolModule,
};
use agent_storage::{FileEventJournal, FileOperationJournal};
use agent_workspace::Workspace;
use context_baselines::{AppendOnlyEngine, RollingConfig, RollingSummaryEngine};
use context_contextcore::{ContextServiceConfig, ServiceEngine, connect_engine};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use provider_openai::{
    ChatThinkingMode, JsonlRetryObserver, OpenAiConfig, OpenAiPromptCacheMode, OpenAiProtocol,
    OpenAiProvider, OpenAiServiceTier, ResponsesReasoningEffort, RetryingTransport,
};
use tokio::sync::broadcast;

mod cache_routing;
pub use cache_routing::runtime_cache_routing;
mod compactor;
pub mod delivery;
mod host_policies;
mod mock_model;
pub mod native_services;
pub mod operator_session;
pub mod operator_settings;
mod proof_verifier;
pub mod sessions;
mod system_policy;
pub use system_policy::SystemPolicy;

pub use host_policies::HostToolPolicyRegistry;
pub use proof_verifier::HostProofVerifier;

pub use compactor::ModelBackedCompactor;
pub use mock_model::MockModelTransport;

/// The context-engine policy, a composition-root choice shared by every
/// entry point (TUI / CLI / eval). `append`, `rolling` and `dynamic` are
/// in-process engines; `service` runs the process-boundary adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextPolicy {
    Append,
    Rolling,
    Dynamic,
    Service,
}

impl ContextPolicy {
    /// Parse a `--context=` CLI value; the error names the valid set.
    pub fn from_str_checked(value: &str) -> anyhow::Result<Self> {
        match value {
            "append" => Ok(Self::Append),
            "rolling" => Ok(Self::Rolling),
            "dynamic" => Ok(Self::Dynamic),
            "service" => Ok(Self::Service),
            other => anyhow::bail!(
                "unknown --context policy: {other} (expected append | rolling | dynamic | service)"
            ),
        }
    }

    /// The canonical CLI spelling of this policy.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Append => "append",
            Self::Rolling => "rolling",
            Self::Dynamic => "dynamic",
            Self::Service => "service",
        }
    }
}

/// Build the context engine for a policy. The external context store always
/// lives under the run's state directory — never guessed from the CWD, so a
/// run started from a crate directory does not scatter `.focus-agent`
/// folders around the tree.
///
/// `model` 非空时，rolling / dynamic 注入同一有界压缩器：B 折叠和 C 的
/// episode-rotation semantic distill 共用（`TaskCompleted` 直接写入
/// `CompletionRecord.summary`，不再二次 LLM）。`append` 和
/// 进程外 `service` 不注入（子进程引擎没有这条 in-process 注入缝）。
///
/// **CTX-4 产品 profile 决策（2026-09-12）**：生产默认保持
/// `ContextPolicy::Rolling`（宿主未指定时的选择），最低正确性义务由
/// baseline 引擎的 `required_claim_misses`（CORE-2：每个 PromptRequired
/// 如实报 Missing）＋runtime 的模型可读 required-miss 呈现（CTX-4）承担
/// ——不把「不支持必需正文投影」伪装成「全部已满足」。切换 Dynamic 是
/// 质量/产品决策，须先通过 CTX-4 的真实默认入口旅程验收；实验 baseline
/// （append/rolling）的可比语义保持不变。
///
/// **维护预算的适用引擎（如实区分「未接入」与「默认」，T5）**：同一份
/// `MaintenanceBudget` 在不同 policy 下生效的维度不同——
/// - `rolling`：预算完整生效。`max_calls_per_maintain` /
///   `max_tokens_per_maintain` / `compact_failure_backoff_maintains`
///   逐项进入 `RollingConfig`，约束每个 pass 的后续调用准入。
/// - `dynamic`：三项都进入 `SimpleContextConfig`。上次维护报告之后的
///   ingest 摘要调用共用一个窗口；本次维护报告结束窗口。有限 token
///   预算下，未知或带重试的用量下界也阻止后续准入。单次调用可超出
///   token 门槛；这些不是供应商计费硬上限或整任务总预算。
/// - `append` / `service`：不挂任何压缩器（service 的压缩在子进程内），
///   预算不约束任何调用。
///
/// 同源失败退避按匹配的摘要机会推进，改变任务/源正文会清除退避。
/// Dynamic 的原地恢复不能补回已消耗额度；冷启动仍建立新的维护窗口。
pub async fn build_context_engine(
    policy: ContextPolicy,
    state_dir: &Path,
    model: Option<Arc<dyn ModelTransport>>,
    maintenance_model: Option<Arc<dyn ModelTransport>>,
    budget: &MaintenanceBudget,
    maintenance_cache_key: Option<String>,
) -> anyhow::Result<Arc<dyn ContextEngine>> {
    // COST-4 (D02): the optional maintenance transport owns the compactor —
    // its timeout (and the request-level output cap) are the maintenance
    // call's own bounds instead of the main profile's. Absent, the main
    // model serves (the historical single-transport behavior).
    // COST-8: a ZERO budget (calls or tokens) means the compactor is not
    // attached at all — zero budget never sends, and the budget's count/
    // token/backoff values flow into the engine's own per-pass limits.
    let compactor = if budget.allows_calls() {
        maintenance_model.or(model).map(|model| {
            Arc::new(ModelBackedCompactor::new(model).with_cache_key(maintenance_cache_key))
                as Arc<dyn BoundedCompactor>
        })
    } else {
        None
    };
    match policy {
        ContextPolicy::Append => Ok(Arc::new(AppendOnlyEngine::new())),
        ContextPolicy::Rolling => {
            let engine = RollingSummaryEngine::with_config(RollingConfig {
                max_compactor_calls_per_maintain: budget.max_calls_per_maintain,
                max_compactor_tokens_per_maintain: budget.max_tokens_per_maintain,
                compact_failure_backoff_maintains: budget.compact_failure_backoff_maintains,
                ..RollingConfig::default()
            })
            .with_checkpoint_store(Arc::new(
                agent_workspace::ContextCheckpointFiles::open(state_dir.to_path_buf())?,
            ));
            Ok(Arc::new(match compactor {
                Some(compactor) => engine.with_compactor(compactor),
                None => engine,
            }))
        }
        ContextPolicy::Dynamic => {
            let engine = SimpleContextEngine::new(SimpleContextConfig {
                context_store_dir: Some(state_dir.join("context-store")),
                max_compactor_calls_per_maintain: budget.max_calls_per_maintain,
                max_compactor_tokens_per_maintain: budget.max_tokens_per_maintain,
                compact_failure_backoff_maintains: budget.compact_failure_backoff_maintains,
                ..SimpleContextConfig::default()
            });
            Ok(Arc::new(match compactor {
                Some(compactor) => engine.with_compactor(compactor),
                None => engine,
            }))
        }
        ContextPolicy::Service => connect_engine(&ContextServiceConfig {
            engine: ServiceEngine::Dynamic,
            // The service's context store must live under the workspace
            // state dir too — the child never guesses a CWD-relative path.
            store_dir: Some(state_dir.join("context-store")),
            ..ContextServiceConfig::default()
        })
        .await
        .map_err(anyhow::Error::from),
    }
}

/// Composition-root model selection: a real OpenAI-compatible provider when
/// `OPENAI_API_KEY` is set, otherwise the mock transport.
///
/// Optional overrides:
/// - `OPENAI_BASE_URL` (default `https://api.openai.com/v1`) — point at
///   DeepSeek (`https://api.deepseek.com/v1`), Qwen, Moonshot, GLM, ...
/// - `OPENAI_MODEL` (default `gpt-4o-mini`)
/// - `OPENAI_API_PROTOCOL` (`responses` by default; also explicit `auto` or `chat`)
/// - `OPENAI_SERVICE_TIER` (absent / `provider_default` omits the wire field;
///   `fast` or `priority` explicitly requests Fast mode on supported endpoints)
/// - `OPENAI_CONTEXT_WINDOW` (default 128000 declared send window)
///
/// The model a composition root selected from the process environment.
/// Demo mode is explicit (`AGENT_DEMO=1`); a missing provider key is a
/// configuration error, never a silent mock.
pub enum ModelSelection {
    /// The explicit demo transport (`AGENT_DEMO=1`).
    Mock(Arc<dyn ModelTransport>),
    /// A configured OpenAI-compatible provider transport, carrying the
    /// checked key-free serving identity.
    Provider(Arc<dyn ModelTransport>, ProviderProfile),
}

impl std::fmt::Debug for ModelSelection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            // The transport itself does not implement Debug; never print a
            // key or configuration detail.
            Self::Mock(_) => f.write_str("Mock"),
            Self::Provider(_, _) => f.write_str("Provider"),
        }
    }
}

/// The checked, key-free identity of the configured serving: exactly the
/// fields that change model behavior. The digest is stable across runs,
/// never contains the API key, and is safe to print, log, or persist.
#[derive(Debug, Clone)]
pub struct ProviderProfile {
    pub base_url: String,
    pub model: String,
    pub protocol: &'static str,
    pub context_window: usize,
    pub max_output_tokens: usize,
    /// Explicit allowance for the approximate pack counter and compatible
    /// gateway framing. Zero preserves the historical serving identity.
    pub input_budget_margin_percent: usize,
    pub retry_requires_reported_usage: bool,
    /// Explicit trusted-relay retry handshake. False keeps the ordinary
    /// provider classifier and historical/default serving identity.
    pub require_relay_retry_authorization: bool,
    pub trust_relay_stop_reasons: bool,
    pub cumulative_budget_feedback: bool,
    pub cache_capabilities: Option<agent_contracts::ModelCacheCapabilities>,
    pub sampling: provider_openai::SamplingPolicy,
    pub prompt_cache_mode: OpenAiPromptCacheMode,
    pub adaptive_cache: Option<provider_openai::OpenAiAdaptiveCacheConfig>,
    pub responses_reasoning_effort: ResponsesReasoningEffort,
    pub chat_thinking: ChatThinkingMode,
    pub gateway_session: provider_openai::GatewaySession,
    pub service_tier: OpenAiServiceTier,
}

impl ProviderProfile {
    /// SHA-256 over the canonical identity JSON. Two runs compare their
    /// operating points by comparing this string.
    pub fn digest(&self) -> String {
        use sha2::{Digest as _, Sha256};
        let mut identity = serde_json::json!({
            "schema": "provider-profile.v1",
            "base_url": self.base_url,
            "model": self.model,
            "protocol": self.protocol,
            "context_window": self.context_window,
            "max_output_tokens": self.max_output_tokens,
            "sampling": match self.sampling {
                provider_openai::SamplingPolicy::ProviderDefault => {
                    serde_json::json!("provider-default")
                }
                provider_openai::SamplingPolicy::Temperature(temperature) => {
                    serde_json::json!({ "temperature": temperature })
                }
            },
        });
        // Preserve historical/default serving identities. Only an explicit
        // change to wire caching adds a new identity dimension.
        if self.prompt_cache_mode != OpenAiPromptCacheMode::ProviderDefault {
            identity["prompt_cache_mode"] = serde_json::json!(self.prompt_cache_mode.as_str());
        }
        if let Some(config) = &self.adaptive_cache {
            identity["adaptive_cache"] = serde_json::json!(config);
        }
        if self.responses_reasoning_effort != ResponsesReasoningEffort::ProviderDefault {
            identity["responses_reasoning_effort"] =
                serde_json::json!(self.responses_reasoning_effort.as_str());
        }
        if self.chat_thinking != ChatThinkingMode::ProviderDefault {
            identity["chat_thinking"] = serde_json::json!(self.chat_thinking.as_str());
        }
        if self.gateway_session != provider_openai::GatewaySession::Disabled {
            identity["gateway_session"] = serde_json::json!(self.gateway_session.as_str());
        }
        if self.service_tier != OpenAiServiceTier::ProviderDefault {
            identity["service_tier"] = serde_json::json!(self.service_tier.as_str());
        }
        if self.input_budget_margin_percent > 0 {
            identity["input_budget_margin_percent"] =
                serde_json::json!(self.input_budget_margin_percent);
        }
        if self.retry_requires_reported_usage {
            identity["retry_requires_reported_usage"] = serde_json::json!(true);
        }
        if self.require_relay_retry_authorization {
            identity["require_relay_retry_authorization"] = serde_json::json!(true);
        }
        if self.trust_relay_stop_reasons {
            identity["trust_relay_stop_reasons"] = serde_json::json!(true);
        }
        if self.cumulative_budget_feedback {
            identity["cumulative_budget_feedback"] = serde_json::json!(true);
        }
        if let Some(profile) = self.cache_capabilities {
            identity["cache_capabilities"] = serde_json::json!(profile);
        }
        let digest = Sha256::digest(identity.to_string().as_bytes());
        let mut hex = String::with_capacity(digest.len() * 2);
        for byte in digest {
            hex.push_str(&format!("{byte:02x}"));
        }
        hex
    }

    /// One-line serving identity for a startup banner.
    pub fn banner(&self) -> String {
        let digest = self.digest();
        let mut banner = format!(
            "provider profile: {} @ {} protocol={} context_window={} max_output_tokens={} sampling={} prompt_cache={} responses_reasoning={} chat_thinking={} digest={}",
            self.model,
            self.base_url,
            self.protocol,
            self.context_window,
            self.max_output_tokens,
            self.sampling.description(),
            self.prompt_cache_mode.as_str(),
            self.responses_reasoning_effort.as_str(),
            self.chat_thinking.as_str(),
            &digest[..16],
        );
        if self.input_budget_margin_percent > 0 {
            let window = budgeted_context_window(
                self.context_window,
                self.max_output_tokens,
                self.input_budget_margin_percent,
            )
            .map(|value| value.to_string())
            .unwrap_or_else(|_| "invalid".into());
            banner.push_str(&format!(
                " input_budget_margin_percent={} send_budget_window={window}",
                self.input_budget_margin_percent
            ));
        }
        if self.service_tier != OpenAiServiceTier::ProviderDefault {
            banner.push_str(&format!(" service_tier={}", self.service_tier.as_str()));
        }
        if self.gateway_session != provider_openai::GatewaySession::Disabled {
            banner.push_str(&format!(
                " gateway_session={}",
                self.gateway_session.as_str()
            ));
        }
        if self.retry_requires_reported_usage {
            banner.push_str(" retry_requires_reported_usage=true");
        }
        if self.require_relay_retry_authorization {
            banner.push_str(" require_relay_retry_authorization=true");
        }
        if self.trust_relay_stop_reasons {
            banner.push_str(" trust_relay_stop_reasons=true");
        }
        if self.cumulative_budget_feedback {
            banner.push_str(" cumulative_budget_feedback=true");
        }
        if let Some(profile) = self.cache_capabilities {
            banner.push_str(&format!(
                " cache_capabilities={}",
                serde_json::to_string(&profile).expect("bounded capability declaration")
            ));
        }
        banner
    }
}

fn budgeted_context_window(
    window: usize,
    output_reserve: usize,
    margin_percent: usize,
) -> anyhow::Result<usize> {
    anyhow::ensure!(
        margin_percent <= 50,
        "OPENAI_INPUT_BUDGET_MARGIN_PERCENT must be within 0..=50"
    );
    anyhow::ensure!(
        output_reserve <= u32::MAX as usize,
        "OPENAI_MAX_OUTPUT_TOKENS exceeds the request protocol's u32 range"
    );
    let input = window
        .checked_sub(output_reserve)
        .filter(|value| *value > 0)
        .ok_or_else(|| anyhow::anyhow!("context window must exceed the output reserve"))?;
    let keep = 100 - margin_percent;
    // Equivalent to floor(input * keep / 100), without multiplication overflow.
    let usable_input = (input / 100) * keep + (input % 100) * keep / 100;
    anyhow::ensure!(
        usable_input > 0,
        "input safety margin leaves no usable input budget"
    );
    Ok(output_reserve + usable_input)
}

fn protocol_name(protocol: OpenAiProtocol) -> &'static str {
    match protocol {
        OpenAiProtocol::Auto => "auto",
        OpenAiProtocol::Responses => "responses",
        OpenAiProtocol::ChatCompletions => "chat",
    }
}

/// Checked model configuration: `AGENT_DEMO=1` selects the demo mock
/// explicitly; otherwise `OPENAI_API_KEY` must be present and non-empty or
/// this is a startup error. The historical silent fallback to the mock on
/// a missing key hid unreproducible runs behind a fake model. Every other
/// provider variable is parsed strictly: an invalid value is a startup
/// error, never a silent default.
pub fn try_model_from_env() -> anyhow::Result<ModelSelection> {
    model_for_environment(SessionEnvironment::default())
}

fn model_for_environment(env: SessionEnvironment<'_>) -> anyhow::Result<ModelSelection> {
    let demo = env
        .var("AGENT_DEMO")
        .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let api_key = env
        .var("OPENAI_API_KEY")
        .ok()
        .filter(|key| !key.trim().is_empty());
    match (demo, api_key) {
        (true, _) => Ok(ModelSelection::Mock(Arc::new(MockModelTransport))),
        (false, None) => Err(anyhow::anyhow!(
            "no model configured: set OPENAI_API_KEY (plus OPENAI_BASE_URL / OPENAI_MODEL /              OPENAI_API_PROTOCOL as needed), or set AGENT_DEMO=1 for the explicit demo transport"
        )),
        (false, Some(api_key)) => {
            let (transport, profile) = provider_for_environment(env, api_key, None)?;
            Ok(ModelSelection::Provider(transport, profile))
        }
    }
}

/// COST-8: the product-facing MAINTENANCE budget — how much one execution
/// segment may spend on compaction and how it recovers from a failing
/// source. The budget lives in the composition root (env at the host/TUI/
/// CLI entries), flows into rolling/dynamic configs, and its effective
/// values are printed in the startup banner so a run's spending limits are
/// checkable, not folklore.
///
/// Boundaries, explicitly named: `max_calls_per_maintain` bounds one
/// maintain pass's serial compactor CALLS; `max_tokens_per_maintain` bounds
/// one pass's cumulative in+out tokens (observed/estimated; unknown rows
/// carry no numbers and stay covered by the call budget); neither claims a
/// whole-execution-segment cap — separate passes each spend up to the
/// budget again. `compact_failure_backoff_maintains` defers a FAILED fold
/// request for that many fold-eligible passes; changed folded content
/// invalidates the deferral immediately.
///
/// Applicability is engine-specific (see [`build_context_engine`]). Dynamic
/// includes episode calls in ingest since the previous report; a successful
/// maintain closes that window. Both engines may overshoot the token threshold
/// on one running call. Append/service attach no compactor here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaintenanceBudget {
    /// Compactor calls one maintain pass may make. `0` = never send.
    pub max_calls_per_maintain: usize,
    /// Cumulative in+out tokens one maintain pass may spend. `0` = never
    /// send.
    pub max_tokens_per_maintain: u64,
    /// Fold-eligible passes a failed fold request stays deferred.
    pub compact_failure_backoff_maintains: u32,
}

impl Default for MaintenanceBudget {
    fn default() -> Self {
        Self {
            max_calls_per_maintain: 4,
            // Unlimited by default — an explicit token budget stays opt-in,
            // and the default is NOT reported as "costs are capped".
            max_tokens_per_maintain: u64::MAX,
            compact_failure_backoff_maintains: 4,
        }
    }
}

impl MaintenanceBudget {
    /// Whether this budget lets any compactor call happen at all.
    pub fn allows_calls(&self) -> bool {
        self.max_calls_per_maintain > 0 && self.max_tokens_per_maintain > 0
    }

    /// The key-free, checkable one-line description for banners and
    /// run metadata.
    pub fn describe(&self) -> String {
        let tokens = if self.max_tokens_per_maintain == u64::MAX {
            "unbounded".to_string()
        } else {
            self.max_tokens_per_maintain.to_string()
        };
        format!(
            "maintenance admission: <= {} compactor call(s) per window; stop new calls at {tokens} observed/estimated token(s); failed sources back off {} matching opportunities",
            self.max_calls_per_maintain, self.compact_failure_backoff_maintains
        )
    }
}

/// F5: the shared strict parser for an operator-supplied model-round budget.
///
/// The budget counts MODEL decision rounds — the unit the kernel actually
/// enforces (`Failure { RoundBudget }`) — never tool calls: one round may make
/// several tool calls and still be one round. There is deliberately no
/// "unlimited" value; a long task gets an explicitly larger finite budget, so
/// an unbounded main loop can never be configured by accident. Every entry
/// point (TUI, host) parses through this one function so their CLIs cannot
/// drift into different validation rules.
pub fn parse_max_model_rounds(value: &str) -> anyhow::Result<usize> {
    let rounds: usize = value.trim().parse().map_err(|_| {
        anyhow::anyhow!("invalid max rounds {value:?}: expected a positive integer (model rounds)")
    })?;
    if rounds == 0 {
        anyhow::bail!("invalid max rounds 0: the budget must be at least 1 model round");
    }
    Ok(rounds)
}

/// F5: the maintenance transport's configured time bound, for reporting the
/// effective configuration. Reads the same variable
/// [`try_maintenance_transport_from_env`] acts on, so the reported value can
/// never disagree with the transport that was actually built.
pub fn maintenance_timeout_secs_from_env() -> anyhow::Result<Option<u64>> {
    maintenance_timeout_secs(SessionEnvironment::default())
}

fn maintenance_timeout_secs(env: SessionEnvironment<'_>) -> anyhow::Result<Option<u64>> {
    env.checked("MAINTENANCE_TIMEOUT_SECS", |raw| {
        raw.parse::<u64>()
            .map_err(|_| format!("must be an integer >= 1, got '{raw}'"))
    })
}

/// Reads the maintenance budget from the process environment. Unset
/// variables keep the defaults; a variable that fails to parse is a
/// startup error, never a silent fallback:
/// - `MAINTENANCE_MAX_CALLS_PER_MAINTAIN` (usize, 0 = disable compaction)
/// - `MAINTENANCE_MAX_TOKENS_PER_MAINTAIN` (u64, 0 = disable compaction)
/// - `MAINTENANCE_COMPACT_FAILURE_BACKOFF` (u32 passes, 0 = retry at once)
pub fn maintenance_budget_from_env() -> anyhow::Result<MaintenanceBudget> {
    maintenance_budget(SessionEnvironment::default())
}

fn maintenance_budget(env: SessionEnvironment<'_>) -> anyhow::Result<MaintenanceBudget> {
    let mut budget = MaintenanceBudget::default();
    if let Some(calls) = env.checked("MAINTENANCE_MAX_CALLS_PER_MAINTAIN", |raw| {
        raw.parse::<usize>()
            .map_err(|_| format!("must be a non-negative integer, got '{raw}'"))
    })? {
        budget.max_calls_per_maintain = calls;
    }
    if let Some(tokens) = env.checked("MAINTENANCE_MAX_TOKENS_PER_MAINTAIN", |raw| {
        raw.parse::<u64>()
            .map_err(|_| format!("must be a non-negative integer, got '{raw}'"))
    })? {
        budget.max_tokens_per_maintain = tokens;
    }
    if let Some(backoff) = env.checked("MAINTENANCE_COMPACT_FAILURE_BACKOFF", |raw| {
        raw.parse::<u32>()
            .map_err(|_| format!("must be a non-negative integer, got '{raw}'"))
    })? {
        budget.compact_failure_backoff_maintains = backoff;
    }
    Ok(budget)
}

/// COST-4 (D02): an OPTIONAL independent maintenance transport. When
/// `MAINTENANCE_TIMEOUT_SECS` is set (and provider credentials are present),
/// compaction calls run on their own transport with that timeout —
/// maintenance time is bounded by its own profile instead of the main
/// model's 120 s. The retry budget is inherited by design (bounded, and
/// model selection stays out until a semantic regression asks for it).
/// Demo mode never returns a transport: the mock does not bill.
pub fn try_maintenance_transport_from_env() -> anyhow::Result<Option<Arc<dyn ModelTransport>>> {
    maintenance_transport(SessionEnvironment::default())
}

fn maintenance_transport(
    env: SessionEnvironment<'_>,
) -> anyhow::Result<Option<Arc<dyn ModelTransport>>> {
    let timeout_secs = env.checked("MAINTENANCE_TIMEOUT_SECS", |raw| {
        raw.parse::<u64>()
            .map_err(|_| format!("must be an integer >= 1, got '{raw}'"))
    })?;
    let Some(timeout_secs) = timeout_secs else {
        return Ok(None);
    };
    if timeout_secs == 0 {
        return Err(anyhow::anyhow!("MAINTENANCE_TIMEOUT_SECS: must be >= 1"));
    }
    let demo = env
        .var("AGENT_DEMO")
        .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    if demo {
        return Ok(None);
    }
    let api_key = env
        .var("OPENAI_API_KEY")
        .ok()
        .filter(|key| !key.trim().is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "MAINTENANCE_TIMEOUT_SECS is set but no provider is configured: set OPENAI_API_KEY"
            )
        })?;
    let (transport, _profile) = provider_for_environment(
        env,
        api_key,
        Some(std::time::Duration::from_secs(timeout_secs)),
    )?;
    Ok(Some(transport))
}

/// Host process defaults with one explicit operator profile applied to
/// this composition. Concurrent sessions never mutate the process environment.
#[derive(Clone, Copy, Default)]
struct SessionEnvironment<'a> {
    overrides: Option<&'a std::collections::BTreeMap<String, String>>,
}

impl<'a> SessionEnvironment<'a> {
    fn new(values: &'a std::collections::BTreeMap<String, String>) -> Self {
        Self {
            overrides: Some(values),
        }
    }

    fn var(&self, name: &str) -> Result<String, std::env::VarError> {
        match self.overrides.and_then(|values| values.get(name)) {
            Some(value) => Ok(value.clone()),
            None => std::env::var(name),
        }
    }

    fn var_os(&self, name: &str) -> Option<std::ffi::OsString> {
        self.overrides
            .and_then(|values| values.get(name))
            .map(std::ffi::OsString::from)
            .or_else(|| std::env::var_os(name))
    }
    /// One optional environment string that must parse when present.
    fn checked<T>(
        &self,
        name: &str,
        parse: impl Fn(&str) -> Result<T, String>,
    ) -> anyhow::Result<Option<T>> {
        match self.var(name) {
            Err(_) => Ok(None),
            Ok(raw) if raw.trim().is_empty() => Err(anyhow::anyhow!(
                "{name} is set but empty; remove it or give it a value"
            )),
            Ok(raw) => parse(raw.trim())
                .map(Some)
                .map_err(|error| anyhow::anyhow!("{name}: {error}")),
        }
    }

    fn usize(&self, name: &str, default: usize, min: usize) -> anyhow::Result<usize> {
        Ok(self
            .checked(name, |raw| {
                raw.parse::<usize>()
                    .map_err(|_| format!("must be an integer >= {min}, got '{raw}'"))
            })?
            .map(|value| {
                if value < min {
                    Err(anyhow::anyhow!(
                        "{name}: must be an integer >= {min}, got {value}"
                    ))
                } else {
                    Ok(value)
                }
            })
            .transpose()?
            .unwrap_or(default))
    }
}

fn parse_buffered_retry_flag(raw: &str) -> Result<bool, String> {
    match raw {
        "0" => Ok(false),
        "1" => Ok(true),
        _ => Err("must be 0 or 1".into()),
    }
}

fn parse_transport_attempt_limit(raw: &str) -> Result<u32, String> {
    let attempts = raw
        .parse::<u32>()
        .map_err(|_| "must be an integer from 1 to 10000".to_string())?;
    if !(1..=10000).contains(&attempts) {
        return Err("must be an integer from 1 to 10000".into());
    }
    Ok(attempts)
}

fn parse_main_request_timeout(raw: &str) -> Result<std::time::Duration, String> {
    let seconds = raw
        .parse::<u64>()
        .map_err(|_| "must be an integer from 30 to 1860 seconds".to_string())?;
    if !(30..=1860).contains(&seconds) {
        return Err("must be an integer from 30 to 1860 seconds".into());
    }
    Ok(std::time::Duration::from_secs(seconds))
}

/// COST-4 (D02): `timeout_override` lets the optional maintenance transport
/// carry its own time bound; the main-model path keeps the profile default.
fn provider_for_environment(
    env: SessionEnvironment<'_>,
    api_key: String,
    timeout_override: Option<std::time::Duration>,
) -> anyhow::Result<(Arc<dyn ModelTransport>, ProviderProfile)> {
    let base_url = env
        .var("OPENAI_BASE_URL")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "https://api.openai.com/v1".to_string());
    let model = env
        .var("OPENAI_MODEL")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "gpt-4o-mini".to_string());
    let protocol = env
        .checked("OPENAI_API_PROTOCOL", OpenAiProtocol::parse)?
        .unwrap_or(OpenAiProtocol::Responses);
    let service_tier = env
        .checked("OPENAI_SERVICE_TIER", OpenAiServiceTier::parse)?
        .unwrap_or_default();
    let prompt_cache_mode = env
        .checked("OPENAI_PROMPT_CACHE_MODE", OpenAiPromptCacheMode::parse)?
        .unwrap_or_default();
    prompt_cache_mode
        .validate_protocol(protocol)
        .map_err(anyhow::Error::msg)?;
    let adaptive_cache = env.checked("OPENAI_ADAPTIVE_CACHE_CONFIG", |raw| {
        if raw.len() > 4096 {
            return Err("configuration exceeds 4096 bytes".to_string());
        }
        let config: provider_openai::OpenAiAdaptiveCacheConfig = serde_json::from_str(raw)
            .map_err(|_| "must be a valid adaptive cache configuration JSON object".to_string())?;
        config.policy.validate()?;
        Ok(config)
    })?;
    let responses_reasoning_effort = env
        .checked(
            "OPENAI_RESPONSES_REASONING_EFFORT",
            ResponsesReasoningEffort::parse,
        )?
        .unwrap_or_default();
    responses_reasoning_effort
        .validate_protocol(protocol)
        .map_err(anyhow::Error::msg)?;
    let chat_thinking = env
        .checked("OPENAI_CHAT_THINKING", ChatThinkingMode::parse)?
        .unwrap_or_default();
    let gateway_session = env
        .checked(
            "OPENAI_GATEWAY_SESSION",
            provider_openai::GatewaySession::parse,
        )?
        .unwrap_or_default();
    chat_thinking
        .validate_protocol(protocol)
        .map_err(anyhow::Error::msg)?;
    let context_window = env.usize(
        "OPENAI_CONTEXT_WINDOW",
        provider_openai::DEFAULT_DECLARED_CONTEXT_WINDOW,
        1024,
    )?;
    let max_output_tokens = env.usize("OPENAI_MAX_OUTPUT_TOKENS", 4096, 1)?;
    let input_budget_margin_percent = env.usize("OPENAI_INPUT_BUDGET_MARGIN_PERCENT", 0, 0)?;
    let retry_requires_reported_usage = env
        .checked("OPENAI_RETRY_REQUIRE_USAGE", parse_buffered_retry_flag)?
        .unwrap_or(false);
    let require_relay_retry_authorization = env
        .checked(
            "OPENAI_REQUIRE_RELAY_RETRY_AUTHORIZATION",
            parse_buffered_retry_flag,
        )?
        .unwrap_or(false);
    let trust_relay_stop_reasons = env
        .checked("OPENAI_TRUST_RELAY_STOP_REASONS", parse_buffered_retry_flag)?
        .unwrap_or(false);
    let cumulative_budget_feedback = env
        .checked(
            "OPENAI_CUMULATIVE_BUDGET_FEEDBACK",
            parse_buffered_retry_flag,
        )?
        .unwrap_or(false);
    let cache_capabilities = env.checked("AGENT_MODEL_CACHE_PROFILE", |raw| {
        if raw.len() > 512 {
            return Err("cache profile exceeds 512 bytes".into());
        }
        serde_json::from_str::<agent_contracts::ModelCacheCapabilities>(raw)
            .map_err(|_| "cache profile must declare a valid mechanism and usage_reporting".into())
    })?;
    let send_budget_window = budgeted_context_window(
        context_window,
        max_output_tokens,
        input_budget_margin_percent,
    )?;
    let sampling = env
        .checked("OPENAI_TEMPERATURE", |raw| {
            let temperature: f32 = raw
                .parse()
                .map_err(|_| format!("must be a number between 0.0 and 2.0, got '{raw}'"))?;
            if !(0.0..=2.0).contains(&temperature) {
                return Err(format!(
                    "must be a number between 0.0 and 2.0, got {temperature}"
                ));
            }
            Ok(provider_openai::SamplingPolicy::Temperature(temperature))
        })?
        .unwrap_or_default();
    let profile = ProviderProfile {
        base_url: base_url.clone(),
        model: model.clone(),
        protocol: protocol_name(protocol),
        context_window,
        max_output_tokens,
        input_budget_margin_percent,
        retry_requires_reported_usage,
        require_relay_retry_authorization,
        trust_relay_stop_reasons,
        cumulative_budget_feedback,
        cache_capabilities,
        sampling,
        prompt_cache_mode,
        adaptive_cache: adaptive_cache.clone(),
        responses_reasoning_effort,
        chat_thinking,
        gateway_session,
        service_tier,
    };
    let request_timeout = match timeout_override {
        Some(timeout) => timeout,
        None => env
            .checked("OPENAI_REQUEST_TIMEOUT_SECS", parse_main_request_timeout)?
            .unwrap_or(std::time::Duration::from_secs(120)),
    };
    let provider = OpenAiProvider::new(OpenAiConfig {
        api_key,
        base_url,
        model,
        protocol,
        max_output_tokens: profile.max_output_tokens,
        timeout: request_timeout,
        send_stream_options: true,
        send_max_tokens: true,
        max_stream_bytes: provider_openai::DEFAULT_MAX_STREAM_BYTES,
        context_window: Some(send_budget_window),
        sampling: profile.sampling,
    })
    .with_prompt_cache_mode(prompt_cache_mode)
    .map_err(anyhow::Error::msg)?
    .with_responses_reasoning_effort(responses_reasoning_effort)
    .map_err(anyhow::Error::msg)?
    .with_chat_thinking(chat_thinking)
    .map_err(anyhow::Error::msg)?
    .with_gateway_session(gateway_session)
    .with_service_tier(service_tier)
    .with_relay_retry_authorization(require_relay_retry_authorization)
    .with_trusted_relay_stop_reasons(trust_relay_stop_reasons)
    .map_err(|error| anyhow::anyhow!("OPENAI_TRUST_RELAY_STOP_REASONS: {error}"))?
    .with_cumulative_budget_feedback(cumulative_budget_feedback)
    .map_err(anyhow::Error::msg)?
    .with_cache_capabilities(cache_capabilities)
    .map_err(anyhow::Error::msg)?;
    let provider = match adaptive_cache {
        Some(cache) => provider
            .with_adaptive_prompt_cache(cache)
            .map_err(anyhow::Error::msg)?,
        None => provider,
    };
    let directory = env
        .var_os("AGENT_DEBUG_MODEL_REQUEST_DIR")
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from);
    let provider = model_request_log::SharedModelTransport(with_debug_model_request_log(
        Arc::new(provider),
        directory,
    ));
    // A headless evaluation can buffer the complete response until it is
    // valid. That leaves no externally visible stream to replay after a
    // malformed tool call; interactive runs keep live deltas by default.
    let buffer_for_retry = env
        .checked("OPENAI_BUFFER_STREAM_FOR_RETRY", parse_buffered_retry_flag)?
        .unwrap_or(false);
    // The autonomous host derives this from its durable total-request budget;
    // interactive/default callers retain their historical three attempts.
    let retry_attempt_limit = env
        .checked("OPENAI_RETRY_ATTEMPT_LIMIT", parse_transport_attempt_limit)?
        .unwrap_or(3);
    let retry = if buffer_for_retry {
        RetryingTransport::new_buffering(
            provider,
            retry_attempt_limit,
            std::time::Duration::from_millis(500),
        )
    } else {
        RetryingTransport::new(
            provider,
            retry_attempt_limit,
            std::time::Duration::from_millis(500),
        )
    };
    let transport = Arc::new(
        retry
            .with_require_reported_usage_for_retry(retry_requires_reported_usage)
            .with_require_reported_usage_for_format_retry(
                retry_requires_reported_usage || require_relay_retry_authorization,
            )
            // Same retry-observability contract as the evaluation harness: set
            // `OPENAI_RETRY_METRICS_FILE` to persist typed incident/stage
            // records; without it the stderr retry line stays the only channel.
            .with_observer(Arc::new(JsonlRetryObserver::from_env())),
    );
    Ok((transport, profile))
}

/// Everything a composed run differs on. The composition root (TUI/CLI/
/// eval) selects the concrete pieces — engine, model, approval, tools —
/// and `compose` wires them into a runtime.
pub struct ComposeConfig {
    /// Opened workspace (owns the state dir and artifact confinement).
    pub workspace: Workspace,
    /// Key-free serving identity (`ProviderProfile::digest`) persisted
    /// into every checkpoint's run metadata. `None` for demo/mock or
    /// harness compositions that record the tuple in their own manifests.
    pub provider_profile_digest: Option<String>,
    /// N04: the composition root's stable cache-routing namespace. When
    /// present, every main-lane model request carries the derived per-task
    /// routing key; `None` keeps requests keyless.
    pub cache_routing: Option<agent_contracts::PromptCacheRouting>,
    /// Legacy flag, accepted for source compatibility. Host proof refresh
    /// always runs outside the actor; false no longer requests an inline
    /// verifier that would block status and cancellation.
    pub defer_proof_refresh: bool,
    /// Opt-in: compile the shadow Context Frame manifest each round and
    /// emit it as `ContextFrameShadow` diagnostics. Never changes model
    /// input; measurement only.
    pub shadow_context_frame: bool,
    /// The context engine, already selected by the caller.
    pub context_engine: Arc<dyn ContextEngine>,
    /// The model transport, already selected by the caller.
    pub model: Arc<dyn ModelTransport>,
    /// The approval gate, already selected by the caller.
    pub approval: Arc<dyn ApprovalGate>,
    /// The base tool dispatcher (the builtin surface).
    pub base_tools: Arc<dyn ToolDispatcher>,
    /// Wrap `base_tools` in a `CapabilityAwareDispatcher` over the host's
    /// capability registry (interactive mode). `false` uses `base_tools`
    /// as-is (harness mode).
    pub capability_aware: bool,
    /// Optional durable event journal -> `EventModule`.
    pub journal: Option<Arc<FileEventJournal>>,
    /// Optional artifact store -> `ArtifactModule`.
    pub artifact_store: Option<Arc<Workspace>>,
    /// Optional output broker (bounds every model-facing tool field and
    /// spills oversized content under the run's artifact directory).
    pub output_broker: Option<Arc<dyn agent_contracts::OutputBroker>>,
    /// Live eval 把内核 tool-loop 上限抬到与 harness 相同的共享 cap。
    /// `None` 保持 `CoreAuthorityConfig` 默认 16（TUI）。不要给 C 比 A 更高的上限。
    pub max_tool_rounds: Option<usize>,
    /// Ablation: omit TaskProgress from the Focus frame. Default true.
    pub project_task_progress: bool,
    /// Project the neutral settlement fact inside TaskProgress. Default
    /// false; it is independent from the product TaskProgress surface so an
    /// experiment cannot also alter Context maintenance inputs.
    pub project_settlement: bool,
    /// Enable the expensive same-state settlement counterfactual audit and
    /// common treatment-sized packing envelope. Default false for every
    /// product and ordinary evaluation composition; paired causal cells set
    /// the same true value in both arms.
    pub settlement_projection_diagnostics: bool,
    /// 完成机会候选开关（默认关）：派生 advisory 完成机会并
    /// 允许一次决策的 `task.complete` 租赁。晋级门通过前保持关。
    pub project_completion_opportunity: bool,
    /// 目录工具准入候选开关（默认关）：类型化缺失父目录失败不改变
    /// 模型表面，`fs.mkdir` 保持 catalog-cold 基线；开启时受信恢复源
    /// 为一次决策精确浮现宿主工具。隔离配对实时门是唯一晋级路径。
    pub recovery_surface: bool,
    /// 受信的宿主授权注册表。缺省只装内置表；插件工具没有条目就没有
    /// 授权，保持 fail-closed。同一来源接入内核配置与能力分发器。
    pub host_policies: Option<Arc<HostToolPolicyRegistry>>,
    /// 预留日志开关（默认关）：给出路径后，每个已批准效果跨持久
    /// 三相屏障，崩溃后启动对账可咨询经纪预留面。晋级语义不变。
    pub effect_reservation_journal: Option<std::path::PathBuf>,
    /// Host verification recipes shared with the `verify.run` tool surface.
    /// When present, `compose` can inject a host proof runner into the
    /// completion gate. Nothing executes unless `project_proof_refresh` is
    /// also enabled (default closed).
    pub verification_recipes: Option<Arc<tool_runtime::VerificationRecipes>>,
    /// Enable the composition-owned exact proof-refresh transaction (default
    /// false). Requires `verification_recipes`: a true flag without the table
    /// fails the composition closed instead of silently disabling.
    pub project_proof_refresh: bool,
    /// M17-B1: the caller's Unix host-death containment decision. The
    /// composition root injects the SAME policy into the host proof lane
    /// that the caller gave the tool dispatcher, so a plain dispatcher with
    /// containment armed never coexists with an unwired proof runner
    /// (F03). Only a binary whose `main` dispatches on
    /// `agent_process::watchdog::WATCHDOG_ENV` may set this.
    pub host_death_watchdog: bool,
    /// E1: MCP stdio servers to connect, discover and register as
    /// capabilities before the modules start. Each declaration is
    /// discovered once at startup (fail-closed: a server that cannot be
    /// reached fails the composition); its tools enter the on-demand
    /// capability catalog and are loaded per task like any other
    /// capability — never injected wholesale into a request.
    pub mcp_servers: Vec<agent_capability_process::McpServerDecl>,
    /// E1: the installed plugin catalog. Wired into the capability
    /// dispatcher so `capability.manage read_skill` can serve on-demand,
    /// bounded skill bodies. `None` (default) leaves skill reads refused.
    pub plugins: Option<Arc<agent_runtime::PluginRegistry>>,
}

impl ComposeConfig {
    /// The product composition baseline every product entry point (the
    /// platform host, the headless CLI) starts from, so two entry points
    /// cannot silently disagree about a product default: the frozen
    /// experiment projection switches at their off/baseline values
    /// (TaskProgress on, settlement/completion-opportunity/recovery-surface
    /// off — the paired-evaluation switches remain, grouped, for experiment
    /// arms to set explicitly), the proof-refresh transaction closed, and
    /// product plumbing on (capability-aware dispatch, host-death
    /// containment — keep the latter only in a binary whose `main`
    /// dispatches on `agent_process::watchdog::WATCHDOG_ENV`).
    ///
    /// Callers pass the composition-root decisions this function takes as
    /// parameters and then overwrite ONLY their entry-specific options
    /// (journals, round budget, provider identity, capability config), never
    /// the product defaults.
    #[must_use]
    pub fn product_baseline(
        workspace: Workspace,
        context_engine: Arc<dyn ContextEngine>,
        model: Arc<dyn ModelTransport>,
        approval: Arc<dyn ApprovalGate>,
        base_tools: Arc<dyn ToolDispatcher>,
    ) -> Self {
        Self {
            workspace,
            context_engine,
            model,
            approval,
            base_tools,
            provider_profile_digest: None,
            cache_routing: None,
            defer_proof_refresh: false,
            shadow_context_frame: false,
            capability_aware: true,
            journal: None,
            artifact_store: None,
            output_broker: None,
            max_tool_rounds: None,
            project_task_progress: true,
            project_settlement: false,
            settlement_projection_diagnostics: false,
            project_completion_opportunity: false,
            recovery_surface: false,
            host_policies: None,
            effect_reservation_journal: None,
            verification_recipes: None,
            project_proof_refresh: false,
            host_death_watchdog: true,
            mcp_servers: Vec::new(),
            plugins: None,
        }
    }
}

/// A composed runtime. Owns the workspace and the spawned `RuntimeInstance`
/// (not yet started — subscribe first, then `start`, so `RunStarted` is
/// observable, exactly like the hand-wired entry points). The caller drives
/// the actor through the handle; `shutdown` runs the full ordered teardown.
pub struct ComposedRuntime {
    pub workspace: Workspace,
    pub instance: RuntimeInstance,
}

impl ComposedRuntime {
    /// The actor handle (user messages, focus and task commands). Complete
    /// checkpoints are owned by `ComposedRuntime`/`RuntimeInstance`, because
    /// only they can include the host capability plane.
    pub fn handle(&self) -> &RuntimeHandle {
        self.instance.handle()
    }

    /// Capture actor/context/capability state plus the durable Core authority
    /// prefix marker. Operation truth remains in the authority WAL.
    pub async fn checkpoint(&self) -> AgentResult<RuntimeCheckpoint> {
        self.instance.checkpoint().await
    }

    /// Subscribe to runtime events. Call before `start` to see `RunStarted`.
    pub fn subscribe(&self) -> broadcast::Receiver<RuntimeEventEnvelope> {
        self.instance.handle().subscribe()
    }

    /// Full ordered shutdown (actor -> host -> join), aggregating errors.
    pub async fn shutdown(self) -> AgentResult<()> {
        self.instance.shutdown().await
    }
}

/// Wire the module host (context/model/tool/approval + optional event/
/// artifact modules), derive the kernel services from the typed registry,
/// and spawn the runtime actor over them. Stateless: a pure function of
/// `config`; the actor is spawned but not started, so the caller can
/// subscribe to events before `start`.
/// Resolve the prompt layout from the explicit host setting.
///
/// The default is cache-first: the retained protocol (system policy, goal,
/// turn history) is an append-only prefix, while Context observations change
/// on nearly every round. Placing them after the protocol keeps the reusable
/// prefix growing instead of pinned below the provider's cache threshold.
/// Measured on one workspace and task: 0% cached input under
/// `CurrentStateLast` vs 54.9% under `ProtocolBeforeContext`.
pub fn prompt_layout_from_env() -> anyhow::Result<agent_contracts::PromptLayout> {
    prompt_layout(SessionEnvironment::default())
}

fn prompt_layout(env: SessionEnvironment<'_>) -> anyhow::Result<agent_contracts::PromptLayout> {
    Ok(env.checked("AGENT_PROMPT_LAYOUT", |value| match value {
        "legacy" => Ok(agent_contracts::PromptLayout::Legacy),
        "current_state_last" => Ok(agent_contracts::PromptLayout::CurrentStateLast),
        "protocol_before_context" => Ok(agent_contracts::PromptLayout::ProtocolBeforeContext),
        "protocol_before_context_data" => Ok(agent_contracts::PromptLayout::ProtocolBeforeContextData),
        "protocol_before_context_user_last" => Ok(agent_contracts::PromptLayout::ProtocolBeforeContextUserLast),
        _ => Err("must be legacy, current_state_last, protocol_before_context, protocol_before_context_data, or protocol_before_context_user_last".to_string()),
    })?
    .unwrap_or(agent_contracts::PromptLayout::ProtocolBeforeContextUserLast))
}

pub async fn compose(config: ComposeConfig) -> anyhow::Result<ComposedRuntime> {
    compose_with_system_policy(config, SystemPolicy::default()).await
}

pub async fn compose_with_system_policy(
    config: ComposeConfig,
    system_policy: SystemPolicy,
) -> anyhow::Result<ComposedRuntime> {
    compose_session_with_receipt_projection(config, system_policy, false).await
}

pub async fn compose_session_with_receipt_projection(
    config: ComposeConfig,
    system_policy: SystemPolicy,
    compact_receipts: bool,
) -> anyhow::Result<ComposedRuntime> {
    compose_runtime(
        config,
        prompt_layout_from_env()?,
        system_policy,
        compact_receipts,
        SessionEnvironment::default(),
    )
    .await
}

/// Use an explicit message layout, including the historical layout for
/// endpoint compatibility or a behavior comparison. Context and authority
/// configuration remain exactly those supplied in `config`.
pub async fn compose_with_prompt_layout(
    config: ComposeConfig,
    prompt_layout: agent_contracts::PromptLayout,
) -> anyhow::Result<ComposedRuntime> {
    compose_with_prompt_layout_features(config, prompt_layout, &std::collections::BTreeMap::new())
        .await
}

/// Evaluation compositions may supply bounded feature values without
/// mutating the process environment. Product entry points continue to use
/// the validated operator environment.
pub async fn compose_with_prompt_layout_features(
    config: ComposeConfig,
    prompt_layout: agent_contracts::PromptLayout,
    feature_values: &std::collections::BTreeMap<String, String>,
) -> anyhow::Result<ComposedRuntime> {
    compose_runtime(
        config,
        prompt_layout,
        SystemPolicy::default(),
        false,
        SessionEnvironment::new(feature_values),
    )
    .await
}

fn model_research_dispatch(env: SessionEnvironment<'_>) -> anyhow::Result<bool> {
    match env.var_os("FOCUS_AGENT_RESEARCH_DISPATCH").as_deref() {
        None => Ok(false),
        Some(value) if value == "automatic" => Ok(false),
        Some(value) if value == "model" => {
            anyhow::ensure!(
                env.var_os("FOCUS_AGENT_RESEARCH_MODE").is_some(),
                "model research dispatch requires FOCUS_AGENT_RESEARCH_MODE and FOCUS_AGENT_RESEARCH_PATHS"
            );
            Ok(true)
        }
        _ => anyhow::bail!("FOCUS_AGENT_RESEARCH_DISPATCH expects automatic or model"),
    }
}

fn research_from_environment(
    env: SessionEnvironment<'_>,
) -> anyhow::Result<Option<ResearchConfig>> {
    let by_model = model_research_dispatch(env)?;
    let Some(mode) = env.var_os("FOCUS_AGENT_RESEARCH_MODE") else {
        return Ok(None);
    };
    let mode = match mode.to_str() {
        Some("sequential") => ResearchMode::Sequential,
        Some("dynamic") => ResearchMode::Dynamic,
        _ => anyhow::bail!("FOCUS_AGENT_RESEARCH_MODE expects sequential or dynamic"),
    };
    let paths = env.var("FOCUS_AGENT_RESEARCH_PATHS").map_err(|error| {
        anyhow::anyhow!("FOCUS_AGENT_RESEARCH_PATHS requires a JSON array: {error}")
    })?;
    let paths: Vec<String> = serde_json::from_str(&paths).map_err(|error| {
        anyhow::anyhow!("FOCUS_AGENT_RESEARCH_PATHS requires a JSON array: {error}")
    })?;
    let research = ResearchConfig::new(mode, paths)?.with_model_dispatch(by_model);
    Ok(Some(match mode {
        ResearchMode::Sequential => research,
        ResearchMode::Dynamic => research.with_dynamic_engine_factory(Arc::new(|| {
            Arc::new(SimpleContextEngine::new(SimpleContextConfig::default()))
        })),
    }))
}

async fn compose_runtime(
    config: ComposeConfig,
    prompt_layout: agent_contracts::PromptLayout,
    system_policy: SystemPolicy,
    compact_receipts: bool,
    env: SessionEnvironment<'_>,
) -> anyhow::Result<ComposedRuntime> {
    let research = research_from_environment(env)?;
    let ComposeConfig {
        provider_profile_digest: provider_profile_digest_in,
        cache_routing: cache_routing_in,
        defer_proof_refresh,
        shadow_context_frame,
        workspace,
        context_engine,
        model,
        approval,
        base_tools,
        capability_aware,
        journal,
        artifact_store,
        output_broker,
        max_tool_rounds,
        project_task_progress,
        project_settlement,
        settlement_projection_diagnostics,
        project_completion_opportunity,
        recovery_surface,
        host_policies,
        effect_reservation_journal,
        verification_recipes,
        project_proof_refresh,
        host_death_watchdog,
        mcp_servers,
        plugins,
    } = config;

    // 授权映射是组合根的决定：内置表加运维准入的插件绑定，内核与
    // 分发器共用一份。
    let host_policies = host_policies.unwrap_or_else(|| {
        Arc::new(HostToolPolicyRegistry::with_builtins().bind_project_memory(&workspace))
    });

    // Claim BEFORE reconciliation: a second host must not kill the first
    // live host's managed children just because it sees the same ledger.
    if let Some(binding) = workspace.task_binding()
        && (base_tools.workspace_scope_identity().as_deref()
            != Some(binding.fingerprint().as_str())
            || output_broker.as_ref().is_some_and(|broker| {
                broker.workspace_scope_identity().as_deref() != Some(binding.fingerprint().as_str())
            })
            || artifact_store.as_ref().is_some_and(|store| {
                store
                    .task_binding()
                    .is_none_or(|actual| actual.fingerprint() != binding.fingerprint())
            }))
    {
        return Err(anyhow::anyhow!(
            "isolated runtime tools and artifact store must use the allocated task workspace"
        ));
    }
    let task_runtime_lease = workspace.claim_task_runtime()?;
    let mut host = ModuleHost::new();
    // PROCESS-01 / M17-B1: before anything starts, reconcile the host-child
    // supervision ledger — a crashed prior run may have left a verifier or
    // command process alive. The reconciliation is typed: an unreadable or
    // corrupt ledger, a row without a usable identity, or a kill whose exit
    // could not be confirmed all refuse startup instead of being conflated
    // with "no pending children". The host decides the blocked-recovery
    // posture; cleanup success is only ever reported after confirmation.
    let supervision_outcome = tool_runtime::supervision::reconcile_children(workspace.state_dir())
        .map_err(|error| {
            anyhow::anyhow!(
                "supervision ledger at {} could not be reconciled: {error}; \
                 cannot prove no host child was left behind, refusing to reuse this workspace \
                 (resolve the ledger manually before starting)",
                tool_runtime::supervision::ledger_path(workspace.state_dir()).display()
            )
        })?;
    if !supervision_outcome.is_clean() {
        return Err(anyhow::anyhow!(
            "supervision ledger holds unresolved host-child records \
             (unverified: {:?}, unconfirmed: {:?}); resolve these processes manually, then \
             clear their rows from {} before reusing this workspace",
            supervision_outcome.unverified,
            supervision_outcome.unconfirmed,
            tool_runtime::supervision::ledger_path(workspace.state_dir()).display()
        ));
    }
    host.add_module(Arc::new(ContextModule::new(context_engine)))?;
    host.add_module(Arc::new(ModelModule::new(model)))?;
    // The capability registry is the host's: capabilities registered against
    // it (even mid-run) are picked up by the tool provider on the next
    // model request. The dispatcher must see it before the ToolModule is
    // added.
    let capability_registry = host.capability_registry();
    // E1: connect, discover and register every configured MCP server before
    // any module starts — a server that cannot be reached fails the
    // composition (the operator explicitly configured it), and discovery
    // only establishes the static manifest: the server child is reaped and
    // re-spawned lazily on first invoke. Tools enter the on-demand catalog
    // (loaded per task, never injected wholesale); risk derives from the
    // DECLARED permissions, never from the server's self-description.
    for decl in &mcp_servers {
        let risk = if decl
            .permissions
            .iter()
            .any(|p| p == agent_contracts::WORKSPACE_WRITE)
        {
            agent_contracts::ToolRisk::WorkspaceWrite
        } else {
            agent_contracts::ToolRisk::ReadOnly
        };
        let adapter = agent_capability_process::McpCapabilityAdapter::connect(
            decl.clone(),
            risk,
            agent_capability_process::DEFAULT_MCP_REQUEST_TIMEOUT,
            agent_capability_process::DEFAULT_MCP_MAX_FRAME_BYTES,
        )
        .await
        .map_err(|error| anyhow::anyhow!("MCP server '{}' discovery failed: {error}", decl.id))?;
        capability_registry
            .register(Arc::new(adapter))
            .map_err(|error| {
                anyhow::anyhow!("MCP capability '{}' registration failed: {error}", decl.id)
            })?;
        // The operator's explicit configuration IS the enabling act:
        // experimental-status capabilities register disabled (fail-closed),
        // and a configured server must be usable without a second manual
        // step.
        capability_registry
            .set_activation(&decl.id, agent_contracts::CapabilityActivation::Enabled)
            .await
            .map_err(|error| {
                anyhow::anyhow!("MCP capability '{}' could not be enabled: {error}", decl.id)
            })?;
    }
    let tools: Arc<dyn ToolDispatcher> = if capability_aware {
        let mut dispatcher = CapabilityAwareDispatcher::with_workspace(
            base_tools,
            capability_registry,
            // Capabilities that declare workspace/artifact permissions
            // receive confined handles into the same workspace the builtin
            // tools use.
            Some(Arc::new(workspace.clone())),
        )
        .with_host_policies(host_policies.clone());
        // E1: the plugin catalog backs on-demand skill body reads.
        if let Some(plugins) = plugins.as_ref() {
            dispatcher = dispatcher.with_plugin_registry(plugins.clone());
        }
        Arc::new(dispatcher)
    } else {
        base_tools
    };
    host.add_module(Arc::new(ToolModule::new(tools)))?;
    host.add_module(Arc::new(ApprovalModule::new(approval)))?;
    if let Some(journal) = journal {
        host.add_module(Arc::new(EventModule::new(journal)))?;
    }
    // Keep a handle for the runtime services: an artifact store means the
    // runtime's automatic safe-point writes have a real envelope store.
    // Without it the actor-side checkpoint writes fail "no checkpoint store
    // configured", durable resume checkpoints never land, and continuation
    // is fenced after every mutating turn.
    let artifact_store_for_services = artifact_store.clone();
    if let Some(artifact_store) = artifact_store {
        host.add_module(Arc::new(ArtifactModule::new(artifact_store)))?;
    }

    // All fallible preparation runs before any module starts, so a
    // preparation failure can never leave a serving child or a half-built
    // runtime behind: the host is started only after the journal, broker,
    // authority and service set are fully constructed.
    let operation_journal = Arc::new(
        FileOperationJournal::open(
            workspace
                .state_dir()
                .join("authority")
                .join("operations.jsonl"),
        )?
        .0,
    );
    let system_policy_pin = system_policy.checkpoint_pin();
    let mut authority = CoreAuthorityConfig {
        system_prompt: system_policy.into_prompt(),
        output_broker,
        host_policies: Some(host_policies),
        ..CoreAuthorityConfig::default()
    };
    if let Some(max_tool_rounds) = max_tool_rounds {
        authority.max_tool_rounds = max_tool_rounds;
    }
    // 预留日志开关（默认关）：开启后每个已批准效果跨持久三相屏障，
    // 崩溃后启动对账可咨询经纪预留面；关闭时保持内联行为不变。
    if let Some(journal_path) = effect_reservation_journal {
        let journaled = agent_core::JournaledEffectBroker::open(
            Arc::new(agent_core::LocalEffectBroker),
            &journal_path,
        )?;
        authority.effect_broker = Some(Arc::new(journaled));
    }
    let answer_review = env.var("FOCUS_AGENT_ANSWER_REVIEW");
    let mut services = RuntimeServices::from_registry_with_operation_journal(
        host.registry(),
        authority,
        AuthorityRecoveryServices::new(operation_journal, Some(Arc::new(workspace.clone()))),
    )?;
    let runtime_workspace = Arc::new(workspace.clone());
    services =
        services.with_claimed_task_workspace(runtime_workspace.clone(), task_runtime_lease)?;
    services.set_state_file_publisher(agent_storage::publish_synced_file);
    services.set_system_policy_pin(system_policy_pin);
    services =
        services.with_context_pressure_policy(agent_runtime::ContextPressurePolicy::default())?;
    services = services.with_project_task_progress(project_task_progress);
    if let Some(value) = env.var_os("FOCUS_AGENT_WORKSPACE_CHANGES") {
        let scopes=value.to_str().filter(|s|s.len()<=2048)
            .and_then(|s|serde_json::from_str::<Vec<String>>(s).ok())
            .ok_or_else(||anyhow::anyhow!("FOCUS_AGENT_WORKSPACE_CHANGES expects a bounded JSON array of relative directories"))?;
        services = services.with_workspace_watch(scopes)?;
    }
    services = services
        .with_prompt_layout(prompt_layout)
        .with_handoff_reserve(
            env.var_os("FOCUS_AGENT_HANDOFF_RESERVE").as_deref() == Some(std::ffi::OsStr::new("1")),
        )
        .with_independent_handoff(
            env.var_os("FOCUS_AGENT_INDEPENDENT_HANDOFF").as_deref()
                == Some(std::ffi::OsStr::new("1")),
        )
        .with_handoff_choice(
            env.var_os("FOCUS_AGENT_HANDOFF_CHOICE").as_deref() == Some(std::ffi::OsStr::new("1")),
        )
        .with_decision_basis(env.var("FOCUS_AGENT_DECISION_BASIS").as_deref() == Ok("1"))
        .with_delivery_receipts(
            env.var("FOCUS_AGENT_DELIVERY_RECEIPTS").as_deref() == Ok("1")
                || env.var("FOCUS_AGENT_MEMORY_AUTONOMY").as_deref() == Ok("1"),
        )
        .with_verified_file_context(env.var("FOCUS_AGENT_VERIFIED_FILES").as_deref() == Ok("1"))
        .with_decision_checks(env.var("FOCUS_AGENT_DECISION_CHECKS").as_deref() == Ok("1"))
        .with_goal_outcomes(env.var("FOCUS_AGENT_GOAL_OUTCOMES").as_deref() == Ok("1"))
        .with_project_basis(env.var("FOCUS_AGENT_PROJECT_BASIS").as_deref() == Ok("1"))
        .with_direction_history(env.var("FOCUS_AGENT_DIRECTION_HISTORY").as_deref() == Ok("1"))
        .with_committed_reply_history(
            env.var("FOCUS_AGENT_DIRECTION_HISTORY").as_deref() == Ok("replies"),
        )
        .with_context_blocks(
            env.var("FOCUS_AGENT_CONTEXT_BLOCKS").as_deref() == Ok("1"),
            env.var("FOCUS_AGENT_CONTEXT_CHOICES").as_deref() == Ok("1"),
        )
        .with_dense_input(env.var("FOCUS_AGENT_DENSE_INPUT").as_deref() == Ok("1"))
        .with_read_focus(
            env.var("FOCUS_AGENT_NATURAL_FOCUS").as_deref() == Ok("1"),
            env.var("FOCUS_AGENT_READ_VIEW").as_deref() == Ok("1"),
        )
        .with_read_together(env.var("FOCUS_AGENT_READ_TOGETHER").as_deref() == Ok("1"))
        .with_read_balance(env.var("FOCUS_AGENT_READ_BALANCE").as_deref() == Ok("1"))
        .with_held_reads(env.var("FOCUS_AGENT_READ_BALANCE").as_deref() == Ok("hold"))
        .with_read_review(
            env.var("FOCUS_AGENT_BATCH_GAPS").as_deref() == Ok("1"),
            answer_review.as_deref() == Ok("1"),
            answer_review.as_deref() == Ok("independent"),
        )
        .with_peer_review(answer_review.as_deref() == Ok("peer"))
        .with_field_review(answer_review.as_deref() == Ok("resolve"))
        .with_field_derivation(answer_review.as_deref() == Ok("derive"))
        .with_grounded_fields(answer_review.as_deref() == Ok("grounded"))
        .with_evidence_links(
            answer_review.as_deref() == Ok("linked"),
            answer_review.as_deref() == Ok("challenge"),
        )
        .with_reconciliation(answer_review.as_deref() == Ok("reconcile"))
        .with_review_followup(answer_review.as_deref() == Ok("follow"))
        .with_decision_notes(env.var("FOCUS_AGENT_DECISION_NOTES").as_deref() == Ok("1"))
        .with_investigation_lessons(
            env.var("FOCUS_AGENT_DECISION_NOTES").as_deref() == Ok("investigate"),
        )
        .with_inquiry(env.var("FOCUS_AGENT_DECISION_NOTES").as_deref() == Ok("inquiry"))
        .with_learning(env.var("FOCUS_AGENT_DECISION_NOTES").as_deref() == Ok("learn"))
        .with_transfer(env.var("FOCUS_AGENT_DECISION_NOTES").as_deref() == Ok("transfer"))
        .with_adaptive_guides(env.var("FOCUS_AGENT_DECISION_NOTES").as_deref() == Ok("adaptive"))
        .with_deliberate_guides(
            env.var("FOCUS_AGENT_DECISION_NOTES").as_deref() == Ok("deliberate"),
        )
        .with_learning_review(env.var("FOCUS_AGENT_LEARNING_REVIEW").as_deref() == Ok("1"))
        .with_search_continuity(match env.var("FOCUS_AGENT_SEARCH_CONTINUITY").as_deref() {
            Ok("requested") => agent_contracts::SearchContinuity::Requested,
            Ok("automatic") => agent_contracts::SearchContinuity::Automatic,
            _ => agent_contracts::SearchContinuity::Off,
        })
        .with_effort_guidance(match env.var("FOCUS_AGENT_EFFORT_GUIDANCE").as_deref() {
            Ok("adaptive") => agent_contracts::EffortGuidance::Adaptive,
            Ok("detailed") => agent_contracts::EffortGuidance::Detailed,
            _ => agent_contracts::EffortGuidance::Off,
        })
        .with_rule_candidates(env.var("FOCUS_AGENT_DECISION_NOTES").as_deref() == Ok("candidate"))
        .with_verification_notes(env.var("FOCUS_AGENT_VERIFICATION_NOTES").as_deref() == Ok("1"))
        .with_delayed_notes(env.var("FOCUS_AGENT_VERIFICATION_NOTES").as_deref() == Ok("reuse"))
        .with_note_reassessment(env.var("FOCUS_AGENT_VERIFICATION_NOTES").as_deref() == Ok("adapt"))
        .with_investigation_views(env.var("FOCUS_AGENT_INVESTIGATION_VIEWS").as_deref() == Ok("1"))
        .with_view_evidence(env.var("FOCUS_AGENT_VIEW_EVIDENCE").as_deref() == Ok("1"))
        .with_question_context(env.var("FOCUS_AGENT_QUESTION_CONTEXT").as_deref() == Ok("1"))
        .with_hypothesis_context(matches!(
            env.var("FOCUS_AGENT_HYPOTHESIS_CONTEXT").as_deref(),
            Ok("1" | "investigate" | "reference" | "pull" | "paired")
        ))
        .with_prior_reply_mode(match env.var("FOCUS_AGENT_HYPOTHESIS_CONTEXT").as_deref() {
            Ok("investigate") => Some(agent_contracts::PriorReplyMode::Full),
            Ok("reference") => Some(agent_contracts::PriorReplyMode::Reference),
            Ok("pull" | "paired") => Some(agent_contracts::PriorReplyMode::OnDemand),
            _ => None,
        })
        .with_workspace_reply_pairing(
            env.var("FOCUS_AGENT_HYPOTHESIS_CONTEXT").as_deref() == Ok("paired"),
        )
        .with_delivery_state(env.var("FOCUS_AGENT_DELIVERY_STATE").as_deref() == Ok("1"))
        .with_search_scope(env.var("FOCUS_AGENT_SEARCH_SCOPE").as_deref() == Ok("1"))
        .with_rejected_note_history(
            match env.var("FOCUS_AGENT_REJECTED_NOTE_HISTORY").as_deref() {
                Ok("deduplicate") => agent_runtime::RejectedNoteHistory::Deduplicate,
                Ok("changes") => agent_runtime::RejectedNoteHistory::Changes,
                _ => agent_runtime::RejectedNoteHistory::Full,
            },
        )
        .with_decision_review(match env.var("FOCUS_AGENT_DECISION_REVIEW").as_deref() {
            Ok("solo") => agent_runtime::DecisionReview::Solo,
            Ok("shared") => agent_runtime::DecisionReview::Shared,
            Ok("blind") => agent_runtime::DecisionReview::Blind,
            Ok("choice") => agent_runtime::DecisionReview::Choice,
            _ => agent_runtime::DecisionReview::Off,
        })
        .with_compact_background_reads(
            env.var_os("FOCUS_AGENT_COMPACT_BACKGROUND_READS")
                .as_deref()
                == Some(std::ffi::OsStr::new("1")),
        )
        .with_compact_verification_receipts(compact_receipts);
    services = services.with_project_settlement(project_settlement);
    services = services.with_settlement_projection_diagnostics(settlement_projection_diagnostics);
    services = services.with_project_completion_opportunity(project_completion_opportunity);
    services = services.with_recovery_surface(recovery_surface);
    if let Some(digest) = provider_profile_digest_in {
        services.set_provider_profile_digest(digest);
    }
    if let Some(routing) = cache_routing_in {
        services.set_cache_routing(routing);
    }
    services = services.with_defer_proof_refresh(defer_proof_refresh);
    services = services.with_shadow_context_frame(shadow_context_frame);
    services = services
        .with_evidence_review(
            env.var_os("FOCUS_AGENT_EVIDENCE_REVIEW").as_deref() == Some(std::ffi::OsStr::new("1")),
        )
        .with_file_review(
            env.var_os("FOCUS_AGENT_FILE_REVIEW").as_deref() == Some(std::ffi::OsStr::new("1")),
        )
        .with_counterexample_review(matches!(
            env.var("FOCUS_AGENT_COUNTEREXAMPLE").as_deref(),
            Ok("1" | "explore")
        ))
        .with_project_recall(
            env.var_os("FOCUS_AGENT_PROJECT_RECALL").as_deref() == Some(std::ffi::OsStr::new("1"))
                || env.var("FOCUS_AGENT_MEMORY_AUTONOMY").as_deref() == Ok("1"),
        )
        .with_memory_autonomy(
            env.var_os("FOCUS_AGENT_MEMORY_AUTONOMY").as_deref() == Some(std::ffi::OsStr::new("1")),
        )
        .with_reply_source_refresh(
            env.var_os("FOCUS_AGENT_REPLY_SOURCE_REFRESH").as_deref()
                == Some(std::ffi::OsStr::new("1")),
        )
        .with_reply_search_refresh(
            env.var_os("FOCUS_AGENT_REPLY_SEARCH_REFRESH").as_deref()
                == Some(std::ffi::OsStr::new("1")),
        );
    if let Some(research) = research {
        services = services.with_research(research, runtime_workspace)?;
    }
    if let Some(artifact_store) = artifact_store_for_services {
        services = services.with_artifact_workspace(artifact_store);
    }
    // A recipe table always installs the read-only domain resolver so a
    // model-facing repair can name an exact recipe on cold start. The switch
    // controls only Runtime's optional automatic execution of that recipe.
    // Enabling execution without a table remains a fail-closed boot error.
    match verification_recipes {
        Some(recipes) if !recipes.is_empty() => {
            // M17-B1: the host proof lane receives the same supervision
            // policy the caller gave the tool dispatcher — one decision,
            // both process lanes (F03).
            let runner = tool_runtime::RecipeProofRunner::new(workspace.clone(), recipes)
                .ok_or_else(|| anyhow::anyhow!("verification recipes register no host policy"))?
                .with_host_death_watchdog(host_death_watchdog);
            services = services.with_proof_verifier(Arc::new(HostProofVerifier::new(runner)));
            if project_proof_refresh {
                services = services.with_project_proof_refresh(true);
            }
        }
        Some(_) | None if project_proof_refresh => {
            return Err(anyhow::anyhow!(
                "project proof refresh requires host verification recipes"
            ));
        }
        _ => {}
    }

    // Everything fallible is constructed; only the module start transaction
    // and the startup store reconcile remain, and both are rolled back
    // closed when they fail.
    host.start().await?;
    // N01: the composition root reconciles before the actor exists and
    // before any restore installed recovery ownership — no retained-
    // checkpoint enumeration has run, so the root set is not complete and
    // this pass must defer every deletion (rebuild-only convergence).
    if let Err(error) = host
        .registry()
        .context_service()?
        .reconcile_store_protecting(&[], false)
        .await
    {
        // The store reconcile races nothing yet (the actor is not spawned),
        // but it is the last post-start seam: stop every started module
        // before reporting the failure so no serving child survives.
        let stop_error = host.stop().await.err();
        let message = match stop_error {
            Some(stop_error) => format!(
                "startup store reconcile failed: {error}; module stop also failed: {stop_error}"
            ),
            None => format!("startup store reconcile failed: {error}"),
        };
        return Err(anyhow::anyhow!(message));
    }

    let instance = RuntimeInstance::spawn(host, services);
    Ok(ComposedRuntime {
        workspace,
        instance,
    })
}

#[cfg(test)]
mod tests {
    mod research_choice;

    use super::*;
    use agent_contracts::{
        ApprovalGate, ContextEngine, ContextIngress, ContextMaintenanceTrigger, ModelRequest,
        ModelTransport, ToolDispatcher,
    };
    use agent_core::PolicyApprovalGate;
    use agent_runtime::ProofVerifier;
    use context_simple::{SimpleContextConfig, SimpleContextEngine};
    use tool_runtime::{BuiltinToolDispatcher, VerificationRecipe, VerificationRecipes};

    #[test]
    fn buffered_retry_is_an_explicit_headless_opt_in() {
        assert_eq!(parse_buffered_retry_flag("0"), Ok(false));
        assert_eq!(parse_buffered_retry_flag("1"), Ok(true));
        assert!(parse_buffered_retry_flag("yes").is_err());
        assert!(parse_buffered_retry_flag("").is_err());
    }

    #[test]
    fn transport_attempt_limit_accepts_the_run_budget_without_a_three_attempt_cap() {
        assert_eq!(parse_transport_attempt_limit("460"), Ok(460));
        assert_eq!(parse_transport_attempt_limit("1"), Ok(1));
        for invalid in ["0", "10001", "-1", "true", "3.5"] {
            assert!(parse_transport_attempt_limit(invalid).is_err());
        }
    }

    #[test]
    fn main_request_timeout_has_a_finite_validated_override() {
        assert_eq!(
            parse_main_request_timeout("600"),
            Ok(std::time::Duration::from_secs(600))
        );
        assert_eq!(
            parse_main_request_timeout("660"),
            Ok(std::time::Duration::from_secs(660))
        );
        assert_eq!(
            parse_main_request_timeout("1860"),
            Ok(std::time::Duration::from_secs(1860))
        );
        for invalid in ["0", "29", "1861", "unbounded"] {
            assert!(parse_main_request_timeout(invalid).is_err());
        }
    }

    fn host_echo_recipe() -> VerificationRecipe {
        #[cfg(windows)]
        let argv = vec![
            "cmd".into(),
            "/C".into(),
            "echo".into(),
            "host-proof".into(),
        ];
        #[cfg(not(windows))]
        let argv = vec!["echo".into(), "host-proof".into()];
        VerificationRecipe::new("host.echo", "Echo host proof marker", "v1", argv)
            .unwrap()
            .with_exact_current_world_reuse()
    }

    fn compose_config(
        workspace: Workspace,
        recipes: Option<Arc<VerificationRecipes>>,
        refresh: bool,
    ) -> ComposeConfig {
        let engine: Arc<dyn ContextEngine> =
            Arc::new(SimpleContextEngine::new(SimpleContextConfig::default()));
        let model: Arc<dyn ModelTransport> = Arc::new(MockModelTransport);
        let approval: Arc<dyn ApprovalGate> = Arc::new(PolicyApprovalGate::permissive());
        let base_tools: Arc<dyn ToolDispatcher> =
            Arc::new(BuiltinToolDispatcher::new(workspace.clone()).unwrap());
        ComposeConfig {
            provider_profile_digest: None,
            cache_routing: None,
            defer_proof_refresh: false,
            shadow_context_frame: false,
            workspace,
            context_engine: engine,
            model,
            approval,
            base_tools,
            capability_aware: false,
            journal: None,
            artifact_store: None,
            output_broker: None,
            max_tool_rounds: None,
            project_task_progress: true,
            project_settlement: false,
            settlement_projection_diagnostics: false,
            project_completion_opportunity: false,
            recovery_surface: false,
            host_policies: None,
            effect_reservation_journal: None,
            verification_recipes: recipes,
            project_proof_refresh: refresh,
            // Test composition: no watchdog dispatch in this executable.
            host_death_watchdog: false,
            // Harness/eval compositions register no external capabilities by default.
            mcp_servers: Vec::new(),
            plugins: None,
        }
    }

    async fn run_smoke(config: ComposeConfig) {
        let composed = compose(config).await.unwrap();
        composed.instance.start().await.unwrap();
        composed.shutdown().await.unwrap();
    }

    /// T5 characterization: the shared product baseline pins the values the
    /// host and headless entries used to spell out literally, so the
    /// constructor cannot silently drift from the historical product
    /// configuration.
    #[tokio::test]
    async fn product_baseline_pins_the_historical_product_values() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let engine: Arc<dyn ContextEngine> =
            Arc::new(SimpleContextEngine::new(SimpleContextConfig::default()));
        let model: Arc<dyn ModelTransport> = Arc::new(MockModelTransport);
        let approval: Arc<dyn ApprovalGate> = Arc::new(PolicyApprovalGate::permissive());
        let base_tools: Arc<dyn ToolDispatcher> =
            Arc::new(BuiltinToolDispatcher::new(workspace.clone()).unwrap());
        let config =
            ComposeConfig::product_baseline(workspace, engine, model, approval, base_tools);
        // Product plumbing on.
        assert!(config.capability_aware);
        assert!(config.host_death_watchdog);
        // Frozen experiment projection baseline: TaskProgress on, every
        // projection/ablation switch off.
        assert!(config.project_task_progress);
        assert!(!config.project_settlement);
        assert!(!config.settlement_projection_diagnostics);
        assert!(!config.project_completion_opportunity);
        assert!(!config.recovery_surface);
        // Proof refresh closed; measurement switches off.
        assert!(!config.defer_proof_refresh);
        assert!(!config.shadow_context_frame);
        assert!(!config.project_proof_refresh);
        // Entry-specific options start unset; the entries fill them.
        assert!(config.provider_profile_digest.is_none());
        assert!(config.cache_routing.is_none());
        assert!(config.journal.is_none());
        assert!(config.artifact_store.is_none());
        assert!(config.output_broker.is_none());
        assert!(config.max_tool_rounds.is_none());
        assert!(config.host_policies.is_none());
        assert!(config.effect_reservation_journal.is_none());
        assert!(config.verification_recipes.is_none());
        assert!(config.mcp_servers.is_empty());
        assert!(config.plugins.is_none());
    }

    /// The shared product baseline composes end to end with only
    /// entry-specific overrides applied on top — the shape the host and
    /// headless CLI entries use.
    #[tokio::test]
    async fn product_baseline_with_entry_overrides_composes() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let engine: Arc<dyn ContextEngine> =
            Arc::new(SimpleContextEngine::new(SimpleContextConfig::default()));
        let model: Arc<dyn ModelTransport> = Arc::new(MockModelTransport);
        let approval: Arc<dyn ApprovalGate> = Arc::new(PolicyApprovalGate::permissive());
        let base_tools: Arc<dyn ToolDispatcher> =
            Arc::new(BuiltinToolDispatcher::new(workspace.clone()).unwrap());
        let mut config =
            ComposeConfig::product_baseline(workspace, engine, model, approval, base_tools);
        // Entry-specific differences only (the host's shape).
        config.max_tool_rounds = Some(8);
        run_smoke(config).await;
    }

    /// The default composition injects no host verifier and keeps the
    /// proof-refresh switch off: existing compositions are unchanged.
    #[tokio::test]
    async fn default_composition_keeps_proof_refresh_closed() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        run_smoke(compose_config(workspace, None, false)).await;
    }

    /// Enabling the switch without the recipe table fails the composition
    /// closed; a silently disabled gate is worse than a refused boot.
    #[tokio::test]
    async fn enabled_refresh_without_recipes_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let error = match compose(compose_config(workspace, None, true)).await {
            Ok(_) => panic!("composition with refresh but no recipes must fail closed"),
            Err(error) => error,
        };
        assert!(
            error.to_string().contains("verification recipes"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn empty_recipe_table_without_refresh_composes() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let recipes = Arc::new(VerificationRecipes::new(Vec::new()).unwrap());
        run_smoke(compose_config(workspace, Some(recipes), false)).await;
    }

    #[tokio::test]
    async fn empty_recipe_table_with_refresh_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let recipes = Arc::new(VerificationRecipes::new(Vec::new()).unwrap());
        let error = match compose(compose_config(workspace, Some(recipes), true)).await {
            Ok(_) => panic!("empty recipe table must not enable proof refresh"),
            Err(error) => error,
        };
        assert!(
            error.to_string().contains("verification recipes"),
            "{error}"
        );
    }

    /// A recipe table injects the route resolver even with automatic refresh
    /// disabled; enabling refresh changes execution policy, not discovery.
    #[tokio::test]
    async fn disabled_refresh_with_recipes_still_composes_the_route_resolver() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let recipes = Arc::new(VerificationRecipes::new(vec![host_echo_recipe()]).unwrap());
        run_smoke(compose_config(workspace, Some(recipes), false)).await;
    }

    /// With the recipe table present the enabled composition boots and
    /// injects the host executor; the model tool surface is unchanged.
    #[tokio::test]
    async fn enabled_refresh_with_recipes_composes() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let recipes = Arc::new(VerificationRecipes::new(vec![host_echo_recipe()]).unwrap());
        run_smoke(compose_config(workspace, Some(recipes), true)).await;
    }

    /// The adapter maps one host proof run onto the runtime verifier
    /// contract: outcome and identity pass through unchanged.
    #[tokio::test]
    async fn host_proof_verifier_maps_runner_outcome() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let recipes = Arc::new(VerificationRecipes::new(vec![host_echo_recipe()]).unwrap());
        let runner = tool_runtime::RecipeProofRunner::new(workspace, recipes).unwrap();
        let verifier = HostProofVerifier::new(runner);
        let outcome = verifier
            .verify_exact(agent_runtime::ProofVerifierRequest {
                run_id: agent_contracts::RunId::new(),
                task_id: agent_contracts::TaskId::new(),
                recipe_id: "host.echo".into(),
                verification_revision: 1,
                directive_revision: 1,
                workspace_revision: 1,
                cancel: agent_contracts::CancellationToken::new(),
            })
            .await
            .unwrap();
        assert!(outcome.ok, "{}", outcome.summary);
        assert!(!outcome.verification_identity.is_empty());
        assert_eq!(outcome.verification_identity.len(), 64);
    }

    /// A context engine that fails the startup store reconcile — the single
    /// post-start seam in `compose` — so a test can prove the rollback guard
    /// stops every module instead of handing out a half-built runtime.
    struct ReconcileFaultEngine {
        inner: Arc<SimpleContextEngine>,
    }

    #[async_trait::async_trait]
    impl ContextEngine for ReconcileFaultEngine {
        async fn ingest(&self, ingress: agent_contracts::ContextIngress) -> AgentResult<()> {
            self.inner.ingest(ingress).await
        }
        async fn maintain(
            &self,
            trigger: agent_contracts::ContextMaintenanceTrigger,
        ) -> AgentResult<agent_contracts::ContextMaintenanceReport> {
            self.inner.maintain(trigger).await
        }
        async fn materialize(
            &self,
            query: agent_contracts::ContextQuery,
        ) -> AgentResult<agent_contracts::MaterializedContext> {
            self.inner.materialize(query).await
        }
        async fn open_scope(
            &self,
            kind: agent_contracts::ScopeKind,
            parent: Option<agent_contracts::ScopeId>,
        ) -> AgentResult<agent_contracts::ScopeId> {
            self.inner.open_scope(kind, parent).await
        }
        async fn close_scope(
            &self,
            scope_id: agent_contracts::ScopeId,
        ) -> AgentResult<Vec<agent_contracts::ContextStateTransition>> {
            self.inner.close_scope(scope_id).await
        }
        async fn diagnostics(&self) -> AgentResult<agent_contracts::ContextDiagnostics> {
            self.inner.diagnostics().await
        }
        async fn inspect(
            &self,
            limit: usize,
        ) -> AgentResult<Vec<agent_contracts::ContextItemSummary>> {
            self.inner.inspect(limit).await
        }
        async fn checkpoint(&self) -> AgentResult<serde_json::Value> {
            self.inner.checkpoint().await
        }
        async fn restore(&self, data: serde_json::Value) -> AgentResult<()> {
            self.inner.restore(data).await
        }
        async fn reconcile_store(&self) -> AgentResult<agent_contracts::StoreReconcileReport> {
            Err(agent_contracts::AgentError::Internal(
                "simulated startup store reconcile failure".into(),
            ))
        }
        // N01: the composition root's startup seam is the protecting call
        // (restore ownership is not installed yet); the fault fires there.
        async fn reconcile_store_protecting(
            &self,
            _protected: &[agent_contracts::ContextItemId],
            _roots_complete: bool,
        ) -> AgentResult<agent_contracts::StoreReconcileReport> {
            Err(agent_contracts::AgentError::Internal(
                "simulated startup store reconcile failure".into(),
            ))
        }
    }

    /// The only post-start seam rolls every started module back and returns
    /// an error: a failed composition never yields an instance.
    #[tokio::test]
    async fn failed_post_start_seam_rolls_back_and_leaves_no_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let mut config = compose_config(workspace, None, false);
        config.context_engine = Arc::new(ReconcileFaultEngine {
            inner: Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
        });
        let error = match compose(config).await {
            Ok(_) => panic!("a failed startup reconcile must fail the composition"),
            Err(error) => error,
        };
        assert!(
            error.to_string().contains("startup store reconcile failed"),
            "{error}"
        );
    }

    /// Every fallible preparation step runs before the host starts, so a
    /// journal that cannot be opened locks the composition down without any
    /// module reaching the serving state.
    #[tokio::test]
    async fn locked_effect_journal_fails_before_any_module_starts() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let journal_path = dir.path().join("journal").join("effect-reservations.jsonl");
        // Hold the exclusive journal lock so the composition's own open must
        // fail closed before any module starts.
        let _holder = agent_core::ReservationJournal::open(&journal_path).unwrap();
        let mut config = compose_config(workspace, None, false);
        config.effect_reservation_journal = Some(journal_path);
        let error = match compose(config).await {
            Ok(_) => panic!("a locked effect journal must fail the composition"),
            Err(error) => error,
        };
        assert!(!error.to_string().is_empty());
    }
    /// COST-4 (D02): the OPTIONAL maintenance transport OWNS the compactor —
    /// a folding pass goes to the maintenance model (which fails here), and
    /// the main model is never asked. The failed call still lands in the
    /// report as an Unknown-identity compaction (COST-1 accounting).
    #[tokio::test]
    async fn the_maintenance_transport_owns_the_compactor() {
        struct FailingMaintenance;
        #[async_trait::async_trait]
        impl ModelTransport for FailingMaintenance {
            fn capabilities(&self) -> agent_contracts::ModelCapabilities {
                agent_contracts::ModelCapabilities::default()
            }
            async fn complete(
                &self,
                _request: ModelRequest,
            ) -> agent_contracts::AgentResult<agent_contracts::ModelOutput> {
                Err(agent_contracts::AgentError::Model(
                    "maintenance transport down".into(),
                ))
            }
        }
        struct CountingMain {
            calls: std::sync::Arc<std::sync::Mutex<u32>>,
        }
        #[async_trait::async_trait]
        impl ModelTransport for CountingMain {
            fn capabilities(&self) -> agent_contracts::ModelCapabilities {
                agent_contracts::ModelCapabilities::default()
            }
            async fn complete(
                &self,
                _request: ModelRequest,
            ) -> agent_contracts::AgentResult<agent_contracts::ModelOutput> {
                *self.calls.lock().unwrap() += 1;
                Ok(agent_contracts::ModelOutput {
                    content: "main model should never compress".into(),
                    tool_calls: Vec::new(),
                    usage: agent_contracts::ModelUsage::default(),
                    response_state: None,
                })
            }
        }

        let main_calls = std::sync::Arc::new(std::sync::Mutex::new(0u32));
        let main = Arc::new(CountingMain {
            calls: Arc::clone(&main_calls),
        });
        let work = tempfile::tempdir().unwrap();
        let engine = build_context_engine(
            ContextPolicy::Rolling,
            work.path(),
            Some(main),
            Some(Arc::new(FailingMaintenance)),
            &MaintenanceBudget::default(),
            None,
        )
        .await
        .unwrap();
        // Cross the rolling fold threshold (default: 9,000 summary tokens
        // with an 8,000 verbatim tail) so the next maintain runs the
        // compactor.
        for index in 0..40 {
            engine
                .ingest(ContextIngress::AssistantMessage {
                    content: format!("history record {index}: {}", "detail ".repeat(140)),
                })
                .await
                .unwrap();
        }
        let report = engine
            .maintain(ContextMaintenanceTrigger::AfterModel)
            .await
            .unwrap();

        let failed = report
            .compactions
            .first()
            .expect("the failed compactor call must be accounted");
        assert_eq!(
            failed.usage_identity,
            agent_contracts::UsageIdentity::Unknown,
            "the maintenance transport's failed call is accounted as unknown"
        );
        assert_eq!(
            *main_calls.lock().unwrap(),
            0,
            "the main model must never be asked to compress"
        );
    }
}

#[cfg(test)]
mod maintenance_budget_tests {
    use super::*;

    /// Env mutations are process-global; serialize them.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// COST-8: the product config reaches the engine's per-pass limits —
    /// a budget's count/token/backoff values become the rolling config, and
    /// a zero budget attaches no compactor at all (zero never sends).
    #[tokio::test]
    async fn the_maintenance_budget_flows_into_the_engine_config() {
        // Zero budget: the compactor is NOT attached — the model would
        // never be asked to compress, whatever the history pressure. The
        // model panics if the budget ever leaked a call through.
        struct ZeroBudgetModel;
        #[async_trait::async_trait]
        impl ModelTransport for ZeroBudgetModel {
            fn capabilities(&self) -> agent_contracts::ModelCapabilities {
                agent_contracts::ModelCapabilities::default()
            }
            async fn complete(
                &self,
                _request: agent_contracts::ModelRequest,
            ) -> AgentResult<agent_contracts::ModelOutput> {
                panic!("a zero maintenance budget must never reach the model");
            }
        }
        // The budget description is checkable, one line, key-free.
        let budget = MaintenanceBudget {
            max_calls_per_maintain: 1,
            max_tokens_per_maintain: 100,
            compact_failure_backoff_maintains: 2,
        };
        assert_eq!(
            budget.describe(),
            "maintenance admission: <= 1 compactor call(s) per window; stop new calls at 100 observed/estimated token(s); failed sources back off 2 matching opportunities"
        );

        let zero = MaintenanceBudget {
            max_calls_per_maintain: 0,
            ..budget
        };
        assert!(!zero.allows_calls());
        let work = tempfile::tempdir().unwrap();
        let engine = build_context_engine(
            ContextPolicy::Rolling,
            work.path(),
            Some(Arc::new(ZeroBudgetModel)),
            None,
            &zero,
            None,
        )
        .await
        .unwrap();
        // The engine still works as a plain rolling engine without a
        // compactor.
        engine
            .ingest(agent_contracts::ContextIngress::AssistantMessage {
                content: "plain record".into(),
            })
            .await
            .unwrap();
        engine
            .maintain(agent_contracts::ContextMaintenanceTrigger::AfterModel)
            .await
            .unwrap();
    }

    /// COST-8: budget env variables parse strictly — unset keeps defaults,
    /// an invalid value is a startup error, never a silent fallback.
    #[test]
    fn maintenance_budget_env_parses_strictly() {
        let _guard = ENV_LOCK.lock().unwrap();
        let keys = [
            "MAINTENANCE_MAX_CALLS_PER_MAINTAIN",
            "MAINTENANCE_MAX_TOKENS_PER_MAINTAIN",
            "MAINTENANCE_COMPACT_FAILURE_BACKOFF",
        ];
        let mut saved = Vec::new();
        for key in keys {
            saved.push((key, std::env::var(key).ok()));
            unsafe { std::env::remove_var(key) };
        }
        // Unset: the defaults (and the default is NOT a claimed cap).
        let budget = maintenance_budget_from_env().unwrap();
        assert_eq!(budget, MaintenanceBudget::default());
        assert!(budget.describe().contains("unbounded"));

        // Explicit values parse.
        unsafe { std::env::set_var("MAINTENANCE_MAX_CALLS_PER_MAINTAIN", "2") };
        unsafe { std::env::set_var("MAINTENANCE_MAX_TOKENS_PER_MAINTAIN", "5000") };
        unsafe { std::env::set_var("MAINTENANCE_COMPACT_FAILURE_BACKOFF", "1") };
        let budget = maintenance_budget_from_env().unwrap();
        assert_eq!(budget.max_calls_per_maintain, 2);
        assert_eq!(budget.max_tokens_per_maintain, 5000);
        assert_eq!(budget.compact_failure_backoff_maintains, 1);

        // Invalid values fail closed.
        unsafe { std::env::set_var("MAINTENANCE_MAX_CALLS_PER_MAINTAIN", "two") };
        assert!(maintenance_budget_from_env().is_err());
        unsafe { std::env::set_var("MAINTENANCE_MAX_CALLS_PER_MAINTAIN", "2") };
        unsafe { std::env::set_var("MAINTENANCE_MAX_TOKENS_PER_MAINTAIN", "-1") };
        assert!(maintenance_budget_from_env().is_err());

        for (key, value) in saved {
            match value {
                Some(value) => unsafe { std::env::set_var(key, value) },
                None => unsafe { std::env::remove_var(key) },
            }
        }
    }
}

#[cfg(test)]
mod model_selection_tests {
    use super::*;

    #[test]
    fn adaptive_cache_environment_is_explicit_strict_and_profile_bound() {
        let _env = ENV_LOCK.lock().unwrap();
        let _guard = EnvGuard::new(&[
            "OPENAI_API_KEY",
            "AGENT_DEMO",
            "OPENAI_API_PROTOCOL",
            "OPENAI_PROMPT_CACHE_MODE",
            "OPENAI_ADAPTIVE_CACHE_CONFIG",
            "OPENAI_CONTEXT_WINDOW",
            "OPENAI_MAX_OUTPUT_TOKENS",
            "OPENAI_RESPONSES_REASONING_EFFORT",
            "OPENAI_CHAT_THINKING",
        ]);
        let config = serde_json::json!({"routing_key_confirmed":false,"policy":{
            "read_rate_ppm":50000,"write_rate_ppm":1250000,"hit_probability_lower_ppm":500000,
            "input_ceiling_tokens":20000,"task_premium_budget_microunits":1000000000000_u64,
            "min_prefix_bytes":1024,"max_prefix_bytes":1000000}});
        unsafe {
            std::env::set_var("OPENAI_API_KEY", "fixture-key");
            std::env::set_var("OPENAI_API_PROTOCOL", "responses");
            std::env::set_var("OPENAI_CONTEXT_WINDOW", "20000");
            std::env::set_var("OPENAI_MAX_OUTPUT_TOKENS", "512");
            std::env::set_var("OPENAI_ADAPTIVE_CACHE_CONFIG", config.to_string());
        }
        assert!(
            try_model_from_env()
                .unwrap_err()
                .to_string()
                .contains("confirmed responses_explicit")
        );
        unsafe {
            std::env::set_var("OPENAI_PROMPT_CACHE_MODE", "responses_explicit");
        }
        let ModelSelection::Provider(_, profile) = try_model_from_env().unwrap() else {
            panic!("provider expected");
        };
        assert!(profile.adaptive_cache.is_some());
        let mut legacy = profile.clone();
        legacy.adaptive_cache = None;
        assert_ne!(profile.digest(), legacy.digest());
        let mut bad = config;
        bad["invented_field"] = serde_json::json!(true);
        unsafe {
            std::env::set_var("OPENAI_ADAPTIVE_CACHE_CONFIG", bad.to_string());
        }
        assert!(
            try_model_from_env()
                .unwrap_err()
                .to_string()
                .contains("OPENAI_ADAPTIVE_CACHE_CONFIG")
        );
    }

    /// Env mutations are process-global; serialize every selection test.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct EnvGuard {
        saved: Vec<(&'static str, Option<String>)>,
    }

    impl EnvGuard {
        fn new(keys: &[&'static str]) -> Self {
            let saved = keys
                .iter()
                .map(|key| (*key, std::env::var(key).ok()))
                .collect();
            for key in keys {
                // Test-only, serialized under ENV_LOCK: the process is
                // single-threaded with respect to these keys.
                unsafe { std::env::remove_var(key) };
            }
            EnvGuard { saved }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for (key, value) in self.saved.drain(..) {
                match value {
                    Some(value) => unsafe { std::env::set_var(key, value) },
                    None => unsafe { std::env::remove_var(key) },
                }
            }
        }
    }

    #[test]
    fn cache_first_layout_is_the_default_when_the_host_sets_nothing() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _guard = EnvGuard::new(&["AGENT_PROMPT_LAYOUT"]);
        assert_eq!(
            prompt_layout_from_env().unwrap(),
            agent_contracts::PromptLayout::ProtocolBeforeContextUserLast,
            "an unset layout prioritizes the new directive and preserves later tool exchanges"
        );
    }

    #[test]
    fn every_layout_name_maps_to_its_layout_and_unknown_names_fail_closed() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _guard = EnvGuard::new(&["AGENT_PROMPT_LAYOUT"]);
        for (name, expected) in [
            ("legacy", agent_contracts::PromptLayout::Legacy),
            (
                "current_state_last",
                agent_contracts::PromptLayout::CurrentStateLast,
            ),
            (
                "protocol_before_context",
                agent_contracts::PromptLayout::ProtocolBeforeContext,
            ),
            (
                "protocol_before_context_data",
                agent_contracts::PromptLayout::ProtocolBeforeContextData,
            ),
            (
                "protocol_before_context_user_last",
                agent_contracts::PromptLayout::ProtocolBeforeContextUserLast,
            ),
        ] {
            // Test-only, serialized under ENV_LOCK.
            unsafe { std::env::set_var("AGENT_PROMPT_LAYOUT", name) };
            assert_eq!(prompt_layout_from_env().unwrap(), expected, "{name}");
        }
        unsafe { std::env::set_var("AGENT_PROMPT_LAYOUT", "cache_first_typo") };
        assert!(
            prompt_layout_from_env().is_err(),
            "an unknown layout must fail closed"
        );
    }

    #[test]
    fn relay_retry_authorization_is_checked_as_an_explicit_host_setting() {
        let _env = ENV_LOCK.lock().unwrap();
        let _guard = EnvGuard::new(&[
            "OPENAI_API_KEY",
            "AGENT_DEMO",
            "OPENAI_API_PROTOCOL",
            "OPENAI_PROMPT_CACHE_MODE",
            "OPENAI_RESPONSES_REASONING_EFFORT",
            "OPENAI_CHAT_THINKING",
            "OPENAI_REQUIRE_RELAY_RETRY_AUTHORIZATION",
        ]);
        unsafe {
            std::env::set_var("OPENAI_API_KEY", "local-fixture-only");
            std::env::set_var("OPENAI_API_PROTOCOL", "responses");
            std::env::set_var("OPENAI_REQUIRE_RELAY_RETRY_AUTHORIZATION", "yes");
        }
        let error = try_model_from_env().unwrap_err().to_string();
        assert!(
            error.contains("OPENAI_REQUIRE_RELAY_RETRY_AUTHORIZATION"),
            "{error}"
        );
        for value in ["0", "1"] {
            unsafe { std::env::set_var("OPENAI_REQUIRE_RELAY_RETRY_AUTHORIZATION", value) };
            let ModelSelection::Provider(_, profile) = try_model_from_env().unwrap() else {
                panic!("provider expected");
            };
            assert_eq!(profile.require_relay_retry_authorization, value == "1");
        }
    }

    #[test]
    fn a_missing_key_without_explicit_demo_is_a_configuration_error() {
        let _env = ENV_LOCK.lock().unwrap();
        let _guard = EnvGuard::new(&["OPENAI_API_KEY", "AGENT_DEMO"]);
        let error = try_model_from_env().unwrap_err().to_string();
        assert!(error.contains("no model configured"), "{error}");
        assert!(error.contains("AGENT_DEMO=1"), "{error}");
    }

    #[test]
    fn demo_mode_is_explicit_and_wins_over_an_absent_key() {
        let _env = ENV_LOCK.lock().unwrap();
        let _guard = EnvGuard::new(&["OPENAI_API_KEY", "AGENT_DEMO"]);
        unsafe { std::env::set_var("AGENT_DEMO", "1") };
        assert!(matches!(
            try_model_from_env().unwrap(),
            ModelSelection::Mock(_)
        ));
    }

    #[test]
    fn a_present_key_selects_the_provider_transport() {
        let _env = ENV_LOCK.lock().unwrap();
        let _guard = EnvGuard::new(&["OPENAI_API_KEY", "AGENT_DEMO", "OPENAI_API_PROTOCOL"]);
        unsafe { std::env::set_var("OPENAI_API_KEY", "sk-test") };
        let ModelSelection::Provider(_, profile) = try_model_from_env().unwrap() else {
            panic!("provider expected");
        };
        assert_eq!(profile.protocol, "responses");
    }

    #[test]
    fn explicit_chat_thinking_disable_reaches_every_http_tool_round() {
        use agent_contracts::{ModelMessage, ModelRequest, ToolRisk, ToolSpec};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let _env = ENV_LOCK.lock().unwrap();
        let _guard = EnvGuard::new(&[
            "OPENAI_API_KEY",
            "AGENT_DEMO",
            "OPENAI_BASE_URL",
            "OPENAI_MODEL",
            "OPENAI_API_PROTOCOL",
            "OPENAI_CONTEXT_WINDOW",
            "OPENAI_MAX_OUTPUT_TOKENS",
            "OPENAI_TEMPERATURE",
            "OPENAI_PROMPT_CACHE_MODE",
            "OPENAI_RESPONSES_REASONING_EFFORT",
            "OPENAI_CHAT_THINKING",
            "NO_PROXY",
        ]);
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                    .await
                    .unwrap();
                let address = listener.local_addr().unwrap();
                let server = tokio::spawn(async move {
                    let mut requests = Vec::new();
                    for round in 0..2 {
                        let (mut socket, _) = tokio::time::timeout(
                            std::time::Duration::from_secs(10),
                            listener.accept(),
                        )
                        .await
                        .unwrap()
                        .unwrap();
                        let mut bytes = Vec::new();
                        let body = loop {
                            let mut chunk = [0u8; 4096];
                            let read = socket.read(&mut chunk).await.unwrap();
                            assert!(read > 0);
                            bytes.extend_from_slice(&chunk[..read]);
                            assert!(bytes.len() <= 64 * 1024);
                            let Some(start) = bytes.windows(4).position(|part| part == b"\r\n\r\n")
                            else {
                                continue;
                            };
                            let headers = std::str::from_utf8(&bytes[..start]).unwrap();
                            assert!(headers.starts_with("POST /v1/chat/completions "));
                            let length = headers.lines().find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                name.eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse::<usize>().unwrap())
                            }).unwrap();
                            let start = start + 4;
                            if bytes.len() >= start + length {
                                break serde_json::from_slice::<serde_json::Value>(
                                    &bytes[start..start + length],
                                ).unwrap();
                            }
                        };
                        requests.push(body);
                        let delta = if round == 0 {
                            serde_json::json!({"tool_calls":[{"index":0,"id":"read-1","type":"function","function":{"name":"fs_read","arguments":"{\"path\":\"note.txt\"}"}}]})
                        } else {
                            serde_json::json!({"content":"checked the tool result"})
                        };
                        let event = serde_json::json!({
                            "choices":[{"index":0,"delta":delta,"finish_reason":if round == 0 {"tool_calls"} else {"stop"}}],
                            "usage":{"prompt_tokens":100 + round,"completion_tokens":12,"prompt_cache_hit_tokens":0,"prompt_cache_miss_tokens":100 + round}
                        });
                        let sse = format!("data: {event}\n\ndata: [DONE]\n\n");
                        let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}", sse.len());
                        socket.write_all(response.as_bytes()).await.unwrap();
                    }
                    requests
                });
                unsafe {
                    std::env::set_var("OPENAI_API_KEY", "local-fixture-only");
                    std::env::set_var("OPENAI_BASE_URL", format!("http://{address}/v1"));
                    std::env::set_var("OPENAI_MODEL", "deepseek-flash");
                    std::env::set_var("OPENAI_API_PROTOCOL", "chat");
                    std::env::set_var("OPENAI_CHAT_THINKING", "disabled");
                    std::env::set_var("OPENAI_MAX_OUTPUT_TOKENS", "8192");
                    std::env::set_var("NO_PROXY", "127.0.0.1,localhost");
                }
                let ModelSelection::Provider(model, profile) = try_model_from_env().unwrap() else {
                    panic!("the configured provider must be used");
                };
                assert_eq!(profile.chat_thinking, ChatThinkingMode::Disabled);
                assert!(profile.banner().contains("chat_thinking=disabled"));
                let mut request = ModelRequest {
                    messages: vec![ModelMessage::user("read note.txt and summarize it")],
                    tools: vec![ToolSpec {
                        name: "fs.read".into(),
                        description: "Read a local note".into(),
                        input_schema: serde_json::json!({"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}),
                        risk: ToolRisk::ReadOnly,
                        output_budget: None,
                        roles: Vec::new(),
                    }],
                    ..Default::default()
                };
                let first = model.complete(request.clone()).await.unwrap();
                assert_eq!(first.tool_calls.len(), 1);
                assert_eq!(first.tool_calls[0].name, "fs.read");
                assert_eq!(first.usage.input_tokens, Some(100));
                request.messages.push(ModelMessage::assistant_tool_calls(first.tool_calls));
                request.messages.push(ModelMessage::tool_result("read-1", "fs.read", "fixture note"));
                let second = model.complete(request).await.unwrap();
                assert_eq!(second.content, "checked the tool result");
                assert_eq!(second.usage.input_tokens, Some(101));
                for body in server.await.unwrap() {
                    assert_eq!(body["thinking"], serde_json::json!({"type":"disabled"}));
                    assert_eq!(body["max_tokens"], 8192);
                    assert!(body.get("reasoning").is_none());
                    assert!(body.get("reasoning_effort").is_none());
                }
            });
    }

    #[test]
    fn explicit_chat_thinking_is_checked_before_runtime_construction() {
        let _env = ENV_LOCK.lock().unwrap();
        let _guard = EnvGuard::new(&[
            "OPENAI_API_KEY",
            "AGENT_DEMO",
            "OPENAI_API_PROTOCOL",
            "OPENAI_PROMPT_CACHE_MODE",
            "OPENAI_RESPONSES_REASONING_EFFORT",
            "OPENAI_CHAT_THINKING",
        ]);
        unsafe { std::env::set_var("OPENAI_API_KEY", "local-fixture-only") };
        for setting in ["enabled", "none", "typo"] {
            unsafe { std::env::set_var("OPENAI_CHAT_THINKING", setting) };
            assert!(
                try_model_from_env()
                    .unwrap_err()
                    .to_string()
                    .contains("OPENAI_CHAT_THINKING")
            );
        }
        unsafe { std::env::set_var("OPENAI_CHAT_THINKING", "disabled") };
        for protocol in ["auto", "responses"] {
            unsafe { std::env::set_var("OPENAI_API_PROTOCOL", protocol) };
            assert!(
                try_model_from_env()
                    .unwrap_err()
                    .to_string()
                    .contains("requires OPENAI_API_PROTOCOL=chat")
            );
        }
        unsafe { std::env::set_var("OPENAI_API_PROTOCOL", "chat") };
        let ModelSelection::Provider(_, profile) = try_model_from_env().unwrap() else {
            panic!("provider expected");
        };
        assert_eq!(profile.chat_thinking, ChatThinkingMode::Disabled);
    }

    #[test]
    fn invalid_provider_values_are_startup_errors_never_silent_defaults() {
        let _env = ENV_LOCK.lock().unwrap();
        let keys = [
            "OPENAI_API_KEY",
            "AGENT_DEMO",
            "OPENAI_API_PROTOCOL",
            "OPENAI_CONTEXT_WINDOW",
            "OPENAI_MAX_OUTPUT_TOKENS",
            "OPENAI_TEMPERATURE",
            "OPENAI_PROMPT_CACHE_MODE",
            "OPENAI_RESPONSES_REASONING_EFFORT",
            "OPENAI_CHAT_THINKING",
        ];
        // Protocol: the historical silent path turned any garbage into Auto.
        let _guard = EnvGuard::new(&keys);
        unsafe { std::env::set_var("OPENAI_API_KEY", "sk-test") };
        unsafe { std::env::set_var("OPENAI_API_PROTOCOL", "grapefruit") };
        let error = try_model_from_env().unwrap_err().to_string();
        assert!(error.contains("OPENAI_API_PROTOCOL"), "{error}");

        // Context window: no silent 128k fallback on a typo.
        unsafe { std::env::remove_var("OPENAI_API_PROTOCOL") };
        unsafe { std::env::set_var("OPENAI_CONTEXT_WINDOW", "12o800") };
        let error = try_model_from_env().unwrap_err().to_string();
        assert!(error.contains("OPENAI_CONTEXT_WINDOW"), "{error}");

        // Temperature: out of range is refused, in range is pinned.
        unsafe { std::env::remove_var("OPENAI_CONTEXT_WINDOW") };
        unsafe { std::env::set_var("OPENAI_TEMPERATURE", "9.5") };
        let error = try_model_from_env().unwrap_err().to_string();
        assert!(error.contains("OPENAI_TEMPERATURE"), "{error}");
        unsafe { std::env::set_var("OPENAI_TEMPERATURE", "0.2") };
        match try_model_from_env().unwrap() {
            ModelSelection::Provider(_, profile) => {
                assert_eq!(
                    profile.sampling,
                    provider_openai::SamplingPolicy::Temperature(0.2)
                );
                assert!(profile.banner().contains("temperature=0.2"));
                assert!(profile.banner().contains("digest="));
            }
            other => panic!("expected a provider selection, got {other:?}"),
        }
        unsafe { std::env::set_var("OPENAI_RESPONSES_REASONING_EFFORT", "bogus") };
        assert!(
            try_model_from_env()
                .unwrap_err()
                .to_string()
                .contains("OPENAI_RESPONSES_REASONING_EFFORT")
        );
        unsafe { std::env::set_var("OPENAI_RESPONSES_REASONING_EFFORT", "none") };
        unsafe { std::env::set_var("OPENAI_API_PROTOCOL", "responses") };
        let ModelSelection::Provider(_, profile) = try_model_from_env().unwrap() else {
            panic!("provider expected");
        };
        assert_eq!(
            profile.responses_reasoning_effort,
            ResponsesReasoningEffort::None
        );
    }

    #[test]
    fn the_profile_digest_separates_sampling_operating_points() {
        let base = ProviderProfile {
            base_url: "https://example.com/v1".into(),
            model: "m".into(),
            protocol: "responses",
            context_window: 128_000,
            max_output_tokens: 4096,
            input_budget_margin_percent: 0,
            retry_requires_reported_usage: false,
            require_relay_retry_authorization: false,
            trust_relay_stop_reasons: false,
            cumulative_budget_feedback: false,
            cache_capabilities: None,
            sampling: provider_openai::SamplingPolicy::ProviderDefault,
            prompt_cache_mode: OpenAiPromptCacheMode::ProviderDefault,
            adaptive_cache: None,
            responses_reasoning_effort: ResponsesReasoningEffort::ProviderDefault,
            chat_thinking: ChatThinkingMode::ProviderDefault,
            gateway_session: provider_openai::GatewaySession::Disabled,
            service_tier: OpenAiServiceTier::ProviderDefault,
        };
        let pinned = ProviderProfile {
            sampling: provider_openai::SamplingPolicy::Temperature(0.0),
            ..base.clone()
        };
        let fast = ProviderProfile {
            service_tier: OpenAiServiceTier::Priority,
            ..base.clone()
        };
        assert_ne!(base.digest(), fast.digest());
        assert!(!base.banner().contains("service_tier="));
        assert!(fast.banner().contains("service_tier=priority"));
        assert_ne!(base.digest(), pinned.digest());
        let feedback = ProviderProfile {
            cumulative_budget_feedback: true,
            ..base.clone()
        };
        assert_ne!(base.digest(), feedback.digest());
        let cache = ProviderProfile {
            cache_capabilities: Some(agent_contracts::ModelCacheCapabilities {
                mechanism: agent_contracts::CacheMechanism::AutomaticPrefix,
                usage_reporting: agent_contracts::CacheUsageReporting::Read,
            }),
            ..base.clone()
        };
        assert_ne!(base.digest(), cache.digest());
        assert!(cache.banner().contains("automatic_prefix"));
        assert!(
            feedback
                .banner()
                .contains("cumulative_budget_feedback=true")
        );
        let guarded = ProviderProfile {
            input_budget_margin_percent: 20,
            ..base.clone()
        };
        assert_ne!(base.digest(), guarded.digest());
        assert!(guarded.banner().contains("input_budget_margin_percent=20"));
        let relay = ProviderProfile {
            require_relay_retry_authorization: true,
            ..base.clone()
        };
        assert_ne!(base.digest(), relay.digest());
        assert!(
            relay
                .banner()
                .contains("require_relay_retry_authorization=true")
        );
        assert_eq!(base.digest(), base.clone().digest());
        // The digest never carries the key material because the profile
        // struct has no key field.
        assert!(!base.digest().is_empty());
        let explicit = ProviderProfile {
            prompt_cache_mode: OpenAiPromptCacheMode::ResponsesExplicit,
            ..base.clone()
        };
        assert_ne!(base.digest(), explicit.digest());
        assert!(
            explicit
                .banner()
                .contains("prompt_cache=responses_explicit")
        );
        let non_thinking = ProviderProfile {
            responses_reasoning_effort: ResponsesReasoningEffort::None,
            ..base.clone()
        };
        assert_ne!(base.digest(), non_thinking.digest());
        assert!(non_thinking.banner().contains("responses_reasoning=none"));
        // This identity predates ChatThinkingMode. The default must not
        // silently invalidate existing serving profiles or resume identities.
        let historical = serde_json::json!({
            "schema":"provider-profile.v1", "base_url":"https://example.com/v1",
            "model":"m", "protocol":"responses", "context_window":128000,
            "max_output_tokens":4096, "sampling":"provider-default"
        });
        use sha2::{Digest as _, Sha256};
        assert_eq!(
            base.digest(),
            format!("{:x}", Sha256::digest(historical.to_string()))
        );
        let chat_default = ProviderProfile {
            protocol: "chat",
            ..base
        };
        let chat_disabled = ProviderProfile {
            chat_thinking: ChatThinkingMode::Disabled,
            ..chat_default.clone()
        };
        assert_ne!(chat_default.digest(), chat_disabled.digest());
        assert!(chat_disabled.banner().contains("chat_thinking=disabled"));
        let session = ProviderProfile {
            gateway_session: provider_openai::GatewaySession::Magpie,
            ..chat_default.clone()
        };
        assert_ne!(chat_default.digest(), session.digest());
        assert!(session.banner().contains("gateway_session=magpie"));
        assert!(!chat_default.banner().contains("gateway_session="));
    }

    #[test]
    fn explicit_service_tier_is_read_by_the_production_composition_root() {
        let _env = ENV_LOCK.lock().unwrap();
        let _guard = EnvGuard::new(&["OPENAI_API_KEY", "OPENAI_SERVICE_TIER", "AGENT_DEMO"]);
        unsafe { std::env::set_var("OPENAI_API_KEY", "local-fixture-only") };
        for (raw, expected) in [
            ("provider_default", OpenAiServiceTier::ProviderDefault),
            ("fast", OpenAiServiceTier::Fast),
            ("priority", OpenAiServiceTier::Priority),
        ] {
            unsafe { std::env::set_var("OPENAI_SERVICE_TIER", raw) };
            let ModelSelection::Provider(_, profile) = try_model_from_env().unwrap() else {
                panic!("must select provider")
            };
            assert_eq!(profile.service_tier, expected);
        }
        unsafe { std::env::set_var("OPENAI_SERVICE_TIER", "1.5") };
        assert!(
            try_model_from_env()
                .err()
                .unwrap()
                .to_string()
                .contains("OPENAI_SERVICE_TIER")
        );
    }

    #[test]
    fn output_budget_validation_is_independent_of_input_margin() {
        for (window, output, margin) in [(1024, 1024, 0), (1024, 2048, 0), (1024, 1023, 50)] {
            assert!(budgeted_context_window(window, output, margin).is_err());
        }
        if usize::BITS > 32 {
            assert!(
                budgeted_context_window(usize::MAX, (u64::from(u32::MAX) + 1) as usize, 0).is_err()
            );
        }
    }

    #[test]
    fn input_budget_margin_preserves_output_room_and_rejects_invalid_policy() {
        assert_eq!(budgeted_context_window(65536, 16384, 0).unwrap(), 65536);
        assert_eq!(budgeted_context_window(65536, 16384, 20).unwrap(), 55705);
        assert_eq!(
            budgeted_context_window(65536, 16384, 20).unwrap() - 16384,
            39321
        );
        assert!(budgeted_context_window(65536, 16384, 51).is_err());
        assert!(budgeted_context_window(1024, 1024, 20).is_err());
        assert!(budgeted_context_window(usize::MAX, 1, 20).unwrap() < usize::MAX);
    }

    #[test]
    fn configured_input_margin_reaches_transport_capabilities_and_identity() {
        let _env = ENV_LOCK.lock().unwrap();
        let _guard = EnvGuard::new(&[
            "AGENT_DEMO",
            "OPENAI_API_KEY",
            "OPENAI_CONTEXT_WINDOW",
            "OPENAI_MAX_OUTPUT_TOKENS",
            "OPENAI_INPUT_BUDGET_MARGIN_PERCENT",
        ]);
        unsafe {
            std::env::remove_var("AGENT_DEMO");
            std::env::set_var("OPENAI_API_KEY", "local-test-only");
            std::env::set_var("OPENAI_CONTEXT_WINDOW", "65536");
            std::env::set_var("OPENAI_MAX_OUTPUT_TOKENS", "16384");
            std::env::set_var("OPENAI_INPUT_BUDGET_MARGIN_PERCENT", "30");
        }
        let ModelSelection::Provider(transport, profile) = try_model_from_env().unwrap() else {
            panic!("configured provider expected")
        };
        assert_eq!(profile.context_window, 65536);
        assert_eq!(profile.input_budget_margin_percent, 30);
        assert_eq!(transport.capabilities().context_window, Some(50790));
        assert!(profile.banner().contains("send_budget_window=50790"));
        unsafe { std::env::set_var("OPENAI_INPUT_BUDGET_MARGIN_PERCENT", "51") };
        assert!(try_model_from_env().is_err());
    }

    #[test]
    fn explicit_cache_configuration_is_checked_before_runtime_construction() {
        let _env = ENV_LOCK.lock().unwrap();
        let _guard = EnvGuard::new(&[
            "OPENAI_API_KEY",
            "AGENT_DEMO",
            "OPENAI_API_PROTOCOL",
            "OPENAI_PROMPT_CACHE_MODE",
            "OPENAI_TEMPERATURE",
            "OPENAI_CONTEXT_WINDOW",
            "OPENAI_MAX_OUTPUT_TOKENS",
        ]);
        unsafe { std::env::set_var("OPENAI_API_KEY", "sk-test") };
        unsafe { std::env::set_var("OPENAI_PROMPT_CACHE_MODE", "typo") };
        assert!(
            try_model_from_env()
                .unwrap_err()
                .to_string()
                .contains("OPENAI_PROMPT_CACHE_MODE")
        );
        unsafe { std::env::set_var("OPENAI_PROMPT_CACHE_MODE", "responses_explicit") };
        for protocol in ["auto", "chat"] {
            unsafe { std::env::set_var("OPENAI_API_PROTOCOL", protocol) };
            assert!(
                try_model_from_env()
                    .unwrap_err()
                    .to_string()
                    .contains("requires OPENAI_API_PROTOCOL=responses")
            );
        }
        unsafe { std::env::set_var("OPENAI_API_PROTOCOL", "responses") };
        let ModelSelection::Provider(_, profile) = try_model_from_env().unwrap() else {
            panic!("provider expected");
        };
        assert_eq!(
            profile.prompt_cache_mode,
            OpenAiPromptCacheMode::ResponsesExplicit
        );
        unsafe { std::env::set_var("OPENAI_PROMPT_CACHE_MODE", "chat_keyed") };
        for protocol in ["auto", "responses"] {
            unsafe { std::env::set_var("OPENAI_API_PROTOCOL", protocol) };
            assert!(
                try_model_from_env()
                    .unwrap_err()
                    .to_string()
                    .contains("requires OPENAI_API_PROTOCOL=chat")
            );
        }
        unsafe { std::env::set_var("OPENAI_API_PROTOCOL", "chat") };
        let ModelSelection::Provider(_, keyed) = try_model_from_env().unwrap() else {
            panic!("provider expected");
        };
        assert_eq!(keyed.prompt_cache_mode, OpenAiPromptCacheMode::ChatKeyed);
        assert!(keyed.banner().contains("chat_keyed"));
        let mut ordinary = keyed.clone();
        ordinary.prompt_cache_mode = OpenAiPromptCacheMode::ProviderDefault;
        assert_ne!(ordinary.digest(), keyed.digest());
    }
}
