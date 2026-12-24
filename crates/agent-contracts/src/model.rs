use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[path = "model_budget.rs"]
mod budget;
#[path = "model_read_projection.rs"]
mod read_projection;
pub use budget::model_messages_prompt_tokens;
#[path = "model_budget_index.rs"]
mod budget_index;
pub use budget_index::TurnFrameBudgetIndex;

use crate::{
    AgentResult, CancellationToken, ScopeId, ToolCall, ToolOutput, ToolResultDisposition, ToolSpec,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModelRole {
    System,
    User,
    Assistant,
    Tool,
}

/// The runtime's current state projected as User data by the prompt layout.
pub const RUNTIME_STATE_MESSAGE_NAME: &str = "runtime_state";

/// A bounded, provider-scoped replay carrier, never task or effect authority.
/// Its opaque items are not memory instructions and must not be decoded by
/// Context. Checkpoints deliberately omit the volatile carrier on turn steps.
// Match the finite provider response envelope; prompt and live-memory
// budgets select retained exchanges instead of a small whole-group cutoff.
pub const MAX_MODEL_RESPONSE_STATE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_MODEL_RESPONSE_STATE_ITEMS: usize = 4096;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelResponseState {
    pub protocol: String,
    pub provider_key: String,
    pub items: Vec<Value>,
    /// Token planning estimate from a completed response's output usage.
    /// Ciphertext is not plaintext; this is not a fee receipt or authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub omitted_reason: Option<String>,
}

impl std::fmt::Debug for ModelResponseState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelResponseState")
            .field("protocol", &self.protocol)
            .field("items", &self.items.len())
            .field("phase", &self.phase)
            .field("omitted_reason", &self.omitted_reason)
            .finish_non_exhaustive()
    }
}

impl ModelResponseState {
    pub fn bounded(mut self) -> Self {
        if self.protocol.len() > 32 || self.provider_key.len() > 128 {
            self.protocol.clear();
            self.provider_key.clear();
            return self.omit("invalid_provider_identity");
        }
        if self
            .phase
            .as_deref()
            .is_some_and(|phase| !matches!(phase, "commentary" | "final_answer"))
        {
            self.phase = None;
            return self.omit("invalid_provider_phase");
        }
        if self
            .omitted_reason
            .as_ref()
            .is_some_and(|reason| reason.len() > 128)
        {
            return self.omit("invalid_omission_metadata");
        }
        if self.items.len() > MAX_MODEL_RESPONSE_STATE_ITEMS
            || serde_json::to_vec(&self.items)
                .map_or(true, |bytes| bytes.len() > MAX_MODEL_RESPONSE_STATE_BYTES)
        {
            self.items.clear();
            self.omitted_reason = Some("provider_items_exceeded_bound".into());
        }
        self
    }

    pub fn omit(mut self, reason: &str) -> Self {
        self.items.clear();
        self.estimated_input_tokens = None;
        self.omitted_reason = Some(reason.chars().take(128).collect());
        self
    }

    pub fn prompt_tokens(&self) -> usize {
        budget::response_state_prompt_tokens(self)
    }

    pub fn is_commentary(&self) -> bool {
        self.phase.as_deref() == Some("commentary")
    }

    pub fn needs_continuation(&self, public_text: &str) -> bool {
        self.is_commentary()
            || (public_text.trim().is_empty()
                && self.items.iter().any(|item| item["type"] == "reasoning")
                && !self.items.iter().any(|item| item["type"] == "message"))
    }
}

#[derive(PartialEq, Debug, Clone, Serialize, Deserialize)]
pub struct ModelMessage {
    pub role: ModelRole,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Assistant tool calls attached to this message (role == Assistant).
    /// Part of the runtime turn frame, never part of the long-term working set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    /// Which assistant tool call this result answers (role == Tool).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_state: Option<ModelResponseState>,
}

impl ModelMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: ModelRole::System,
            content: content.into(),
            name: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            response_state: None,
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: ModelRole::User,
            content: content.into(),
            name: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            response_state: None,
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: ModelRole::Assistant,
            content: content.into(),
            name: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            response_state: None,
        }
    }

    /// Assistant message that carries one or more tool calls (empty content).
    pub fn assistant_tool_calls(calls: Vec<ToolCall>) -> Self {
        Self {
            role: ModelRole::Assistant,
            content: String::new(),
            name: None,
            tool_calls: calls,
            tool_call_id: None,
            response_state: None,
        }
    }

    pub fn tool(name: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: ModelRole::Tool,
            content: content.into(),
            name: Some(name.into()),
            tool_calls: Vec::new(),
            tool_call_id: None,
            response_state: None,
        }
    }

    /// Tool result paired with the assistant call it answers.
    pub fn tool_result(
        call_id: impl Into<String>,
        name: impl Into<String>,
        content: impl Into<String>,
    ) -> Self {
        Self {
            role: ModelRole::Tool,
            content: content.into(),
            name: Some(name.into()),
            tool_calls: Vec::new(),
            tool_call_id: Some(call_id.into()),
            response_state: None,
        }
    }
}

/// One ordered step of the current turn's execution stack: either the
/// assistant's tool calls or the result that answers them.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum TurnFrameStep {
    AssistantToolCalls {
        calls: Vec<ToolCall>,
        #[serde(default)]
        content: String,
        // Opaque provider state is transient, scope-bound and not a cold
        // restore credential. Public commentary remains checkpointable.
        #[serde(skip)]
        response_state: Option<ModelResponseState>,
    },
    ToolResult {
        output: ToolOutput,
        /// The tool scope this result belongs to, opened by the runtime at
        /// tool start; the persisted observation is tagged with it.
        #[serde(default)]
        scope_id: Option<ScopeId>,
        /// Whether this result becomes a long-term observation at turn end.
        /// Context retrieval results are transient: they must not duplicate
        /// fetched evidence under a new item id.
        #[serde(default)]
        disposition: ToolResultDisposition,
        /// Typed host-trusted execution facts, captured from
        /// the dispatcher lane when the result landed. `None` marks frames
        /// that predate the channel — consumers fall back to the legacy
        /// metadata derivation for exactly those. Boxed to keep the enum
        /// variants within a word of each other.
        #[serde(default)]
        facts: Option<Box<crate::execution_facts::ToolExecutionFacts>>,
    },
}

/// The runtime-owned execution stack of one turn: the current user message
/// followed by every assistant tool call / tool result in order.
///
/// This is not long-term memory. It is held by the runtime and never scored,
/// garbage-collected or evicted while the turn is open; when the turn ends it
/// is dropped, and the observations it carried are persisted to the context
/// engine as the long-term record of the turn.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TurnFrame {
    pub user_message: String,
    pub steps: Vec<TurnFrameStep>,
}

impl TurnFrame {
    pub fn new(user_message: impl Into<String>) -> Self {
        Self {
            user_message: user_message.into(),
            steps: Vec::new(),
        }
    }

    pub fn push_tool_calls(&mut self, calls: Vec<ToolCall>) {
        if !calls.is_empty() {
            self.push_model_response(String::new(), calls, None);
        }
    }

    pub fn push_model_response(
        &mut self,
        content: String,
        calls: Vec<ToolCall>,
        response_state: Option<ModelResponseState>,
    ) {
        // Full output stays in the run evidence. Only bounded public text
        // enters the prompt; encrypted items are never character-truncated.
        let content = if content.chars().count() > 4_000 {
            format!(
                "{}\n[assistant commentary truncated]",
                content.chars().take(3_950).collect::<String>()
            )
        } else {
            content
        };
        // Keep at most six carriers in the live frame. Full tool/effect
        // receipts remain untouched; omission never asserts completion.
        let response_state = response_state.map(ModelResponseState::bounded);
        let mut retained = usize::from(
            response_state
                .as_ref()
                .is_some_and(|state| !state.items.is_empty()),
        );
        let mut live_bytes = response_state.as_ref().map_or(0, |state| {
            serde_json::to_vec(&state.items)
                .map_or(MAX_MODEL_RESPONSE_STATE_BYTES, |bytes| bytes.len())
        });
        for step in self.steps.iter_mut().rev() {
            if let TurnFrameStep::AssistantToolCalls {
                response_state: previous,
                ..
            } = step
                && previous
                    .as_ref()
                    .is_some_and(|state| !state.items.is_empty())
            {
                let bytes = previous.as_ref().map_or(0, |state| {
                    serde_json::to_vec(&state.items)
                        .map_or(MAX_MODEL_RESPONSE_STATE_BYTES, |bytes| bytes.len())
                });
                if retained >= TURN_FRAME_KEEP_EXCHANGES
                    || live_bytes.saturating_add(bytes) > MAX_MODEL_RESPONSE_STATE_BYTES
                {
                    *previous = previous
                        .take()
                        .map(|state| state.omit("older_live_exchange_state_omitted"));
                } else {
                    retained += 1;
                    live_bytes = live_bytes.saturating_add(bytes);
                }
            }
        }
        self.steps.push(TurnFrameStep::AssistantToolCalls {
            calls,
            content,
            response_state,
        });
    }

    pub fn push_tool_result(
        &mut self,
        output: ToolOutput,
        scope_id: Option<ScopeId>,
        facts: crate::execution_facts::ToolExecutionFacts,
    ) {
        self.push_tool_result_with(
            output,
            scope_id,
            ToolResultDisposition::PersistObservation,
            facts,
        );
    }

    /// Push a tool result with an explicit persist disposition: context
    /// retrieval results are `TransientNoPersist`.
    pub fn push_tool_result_with(
        &mut self,
        output: ToolOutput,
        scope_id: Option<ScopeId>,
        disposition: ToolResultDisposition,
        facts: crate::execution_facts::ToolExecutionFacts,
    ) {
        self.steps.push(TurnFrameStep::ToolResult {
            output,
            scope_id,
            disposition,
            facts: Some(Box::new(facts)),
        });
    }

    pub fn has_tool_steps(&self) -> bool {
        self.steps
            .iter()
            .any(|step| matches!(step, TurnFrameStep::AssistantToolCalls { .. }))
    }

    /// Persistable tool results already on this turn. A structurally empty
    /// model stop after these is a real "I'm done"; the same empty 0/0
    /// before any such delta is a transport/parser hole.
    pub fn has_persistable_tool_delta(&self) -> bool {
        self.steps.iter().any(|step| {
            matches!(
                step,
                TurnFrameStep::ToolResult {
                    disposition: ToolResultDisposition::PersistObservation,
                    ..
                }
            )
        })
    }

    /// Deterministic turn checkpointing (the Protocol Working Set):
    /// split the frame into the retained tail and the number of older
    /// completed exchanges compacted away from the model-facing wire
    /// view. An exchange is one assistant tool-call group plus the
    /// results answering it; whole groups are dropped so the wire
    /// protocol keeps every tool call paired with its result. The
    /// trailing region is always retained in full — including an
    /// in-flight last group. The full frame stays untouched for audit
    /// and turn-end persistence; only the wire projection shrinks.
    pub fn checkpoint_tail(&self, keep: usize) -> (TurnFrame, usize) {
        let Some((retain_from, compacted)) = self.checkpoint_boundary(keep) else {
            return (self.clone(), 0);
        };
        let mut tail = TurnFrame::new(self.user_message.clone());
        tail.steps = self.steps[retain_from..].to_vec();
        (tail, compacted)
    }

    /// Model-facing checkpoint projection: the same retained protocol tail
    /// plus a tiny receipt index for persistable results that fell out of
    /// the tail. Receipts contain no tool body and do not claim currentness;
    /// they only prevent the generic count note from erasing which checks
    /// already completed.
    pub fn checkpoint(&self, keep: usize) -> (TurnFrame, TurnCheckpoint) {
        let Some((retain_from, compacted_exchanges)) = self.checkpoint_boundary(keep) else {
            return (self.clone(), TurnCheckpoint::default());
        };
        let mut tail = TurnFrame::new(self.user_message.clone());
        tail.steps = self.steps[retain_from..].to_vec();
        let receipts = checkpoint_receipts(&self.steps[..retain_from]);
        (
            tail,
            TurnCheckpoint {
                compacted_exchanges,
                receipts,
            },
        )
    }

    fn checkpoint_boundary(&self, keep: usize) -> Option<(usize, usize)> {
        let group_starts: Vec<usize> = self
            .steps
            .iter()
            .enumerate()
            .filter(|(_, step)| matches!(step, TurnFrameStep::AssistantToolCalls { .. }))
            .map(|(index, _)| index)
            .collect();
        let total = group_starts.len();
        if total <= keep {
            return None;
        }
        let retain_from = if keep == 0 {
            self.steps.len()
        } else {
            group_starts[total - keep]
        };
        Some((retain_from, total - keep))
    }

    /// The wire view for one model request: the retained tail plus the
    /// bounded checkpoint note when older exchanges were compacted.
    pub fn checkpointed_messages(&self, keep: usize) -> Vec<ModelMessage> {
        let Some((retain_from, compacted_exchanges)) = self.checkpoint_boundary(keep) else {
            return self.messages();
        };
        let mut messages = self.messages_from_steps(&self.steps[retain_from..]);
        if compacted_exchanges > 0 {
            let checkpoint = TurnCheckpoint {
                compacted_exchanges,
                receipts: checkpoint_receipts(&self.steps[..retain_from]),
            };
            messages.insert(
                1,
                ModelMessage::user(turn_checkpoint_note_with_receipts(&checkpoint)),
            );
        }
        messages
    }

    /// Render the stack as protocol messages: the user message first, then
    /// assistant(tool_calls) / tool(tool_call_id) pairs in execution order.
    pub fn messages(&self) -> Vec<ModelMessage> {
        self.messages_from_steps(&self.steps)
    }

    fn messages_from_steps(&self, steps: &[TurnFrameStep]) -> Vec<ModelMessage> {
        let mut messages = vec![ModelMessage::user(self.user_message.clone())];
        let mut reads = read_projection::ReadBodyProjection::new(steps);
        for step in steps {
            match step {
                TurnFrameStep::AssistantToolCalls {
                    calls,
                    content,
                    response_state,
                } => {
                    let mut message = ModelMessage::assistant_tool_calls(calls.clone());
                    message.content = content.clone();
                    message.response_state = response_state.clone();
                    messages.push(message);
                }
                TurnFrameStep::ToolResult { output, facts, .. } => {
                    let mut content = reads.content(output, facts.as_deref());
                    if let Some(projected) =
                        crate::lossless_listing_projection(output, facts.as_deref())
                    {
                        content = std::borrow::Cow::Owned(projected);
                    }
                    messages.push(ModelMessage::tool_result(
                        &output.call_id,
                        &output.tool_name,
                        content.as_ref(),
                    ));
                }
            }
        }
        messages
    }
}

/// How many completed tool exchanges of the current turn stay in the
/// model-facing protocol view. Older exchanges are compacted to a
/// bounded deterministic note; their reliable facts already live in
/// TASK PROGRESS, artifacts, and the run journal.
pub const TURN_FRAME_KEEP_EXCHANGES: usize = 6;

/// Maximum persistable outcome receipts retained in one checkpoint note.
/// This is an index, not a transcript: tool bodies and arguments stay out.
pub const MAX_TURN_CHECKPOINT_RECEIPTS: usize = 6;
/// Hard cap for one rendered receipt, including tool name and status.
pub const MAX_TURN_CHECKPOINT_RECEIPT_CHARS: usize = 96;
const MAX_TURN_CHECKPOINT_TOOL_NAME_CHARS: usize = 48;

/// 单轮最多回注的协议正文行数。与运行时当轮缓存的
/// 容量一致；回注内容只进 user-role 焦点层，不进 Context / 不持久。
pub const MAX_PROTOCOL_BODY_ROWS: usize = 4;

/// The original count-only checkpoint note. Kept as a stable public helper
/// for callers that do not carry a [`TurnCheckpoint`] receipt index.
pub fn turn_checkpoint_note(compacted_exchanges: usize) -> String {
    turn_checkpoint_note_with_receipts(&TurnCheckpoint {
        compacted_exchanges,
        receipts: Vec::new(),
    })
}

/// The bounded deterministic checkpoint note injected into the wire view
/// when older exchanges are compacted away. Rendering re-bounds every row
/// so older or externally deserialized checkpoints cannot inflate a prompt.
pub fn turn_checkpoint_note_with_receipts(checkpoint: &TurnCheckpoint) -> String {
    let mut note = format!(
        "TURN CHECKPOINT: {} earlier tool exchange(s) were compacted from this protocol view. Their reliable current facts are reflected in TASK PROGRESS; the full audit trail remains in the run journal. Do not assume the compacted exchanges are still pending.",
        checkpoint.compacted_exchanges
    );
    if !checkpoint.receipts.is_empty() {
        note.push_str("\nRECENT COMPACTED RECEIPTS (outcomes only; not bodies or currentness):");
        for receipt in checkpoint
            .receipts
            .iter()
            .take(MAX_TURN_CHECKPOINT_RECEIPTS)
        {
            note.push_str("\n- ");
            note.push_str(&bound_checkpoint_receipt(receipt));
        }
    }
    note
}

fn checkpoint_receipts(compacted_steps: &[TurnFrameStep]) -> Vec<String> {
    let mut newest_first = Vec::new();
    for step in compacted_steps.iter().rev() {
        let Some(receipt) = checkpoint_receipt(step) else {
            continue;
        };
        if !newest_first.contains(&receipt) {
            newest_first.push(receipt);
            if newest_first.len() >= MAX_TURN_CHECKPOINT_RECEIPTS {
                break;
            }
        }
    }
    newest_first.reverse();
    newest_first
}

fn checkpoint_receipt(step: &TurnFrameStep) -> Option<String> {
    let TurnFrameStep::ToolResult {
        output,
        disposition: ToolResultDisposition::PersistObservation,
        ..
    } = step
    else {
        return None;
    };
    let status = if output.ok { "ok" } else { "failed" };
    let tool_name = output
        .tool_name
        .chars()
        .take(MAX_TURN_CHECKPOINT_TOOL_NAME_CHARS)
        .collect::<String>();
    Some(bound_checkpoint_receipt(&format!(
        "{tool_name} {status}: {}",
        output.summary
    )))
}

fn bound_checkpoint_receipt(receipt: &str) -> String {
    let mut bounded = String::with_capacity(MAX_TURN_CHECKPOINT_RECEIPT_CHARS);
    let mut chars = 0;
    let mut pending_space = false;
    let mut truncated = false;
    for ch in receipt.chars() {
        if ch.is_whitespace() {
            pending_space = chars > 0;
            continue;
        }
        let needed = usize::from(pending_space) + 1;
        if chars + needed > MAX_TURN_CHECKPOINT_RECEIPT_CHARS {
            truncated = true;
            break;
        }
        if pending_space {
            bounded.push(' ');
            chars += 1;
            pending_space = false;
        }
        bounded.push(ch);
        chars += 1;
    }
    if truncated {
        if chars == MAX_TURN_CHECKPOINT_RECEIPT_CHARS {
            bounded.pop();
        }
        bounded.push('…');
    }
    bounded
}

/// Message placement and an explicit Runtime-observation role, never a
/// Context selection, authority or budget policy. Existing layouts retain
/// their historical roles and old serialized inputs retain their order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptLayout {
    #[default]
    Legacy,
    CurrentStateLast,
    /// Opt-in layout: retained protocol precedes changing Context observations.
    ProtocolBeforeContext,
    /// Opt-in: current Runtime observations are User data after the protocol.
    /// Fixed system policy retains its role; Core remains the authority.
    ProtocolBeforeContextData,
    /// The active user message follows observations on the first decision.
    /// As soon as tools have run, retain the original protocol sequence.
    ProtocolBeforeContextUserLast,
}

impl PromptLayout {
    pub fn protocol_first(self) -> bool {
        matches!(
            self,
            Self::ProtocolBeforeContext
                | Self::ProtocolBeforeContextData
                | Self::ProtocolBeforeContextUserLast
        )
    }
}

/// The logical model-input layers assembled by the runtime for one request:
///
/// ```text
/// System Policy        - standing instructions for every request
/// Context Frame        - the long-term working set, from ContextEngine::materialize
/// Turn Frame           - the current turn's execution stack, owned by the runtime
/// Current State        - tool catalog plus the current Focus/TaskAnchor/TaskProgress
/// Active Tool Schemas  - tool definitions for this request (ModelRequest.tools)
/// ```
///
/// Layers are kept separate so the context engine never has to understand the
/// execution protocol, and the runtime never has to score long-term memory.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelInput {
    #[serde(default)]
    pub layout: PromptLayout,
    /// Static instruction prefix; message roles are preserved. Runtime may
    /// append validated original user directions here as User, never System.
    pub system_policy: Vec<ModelMessage>,
    /// Runtime-owned changing observations/policy (currently the tool
    /// catalog). Each message retains its original role and complete text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub current_state_frame: Vec<ModelMessage>,
    pub focus_frame: Option<String>,
    pub context_frame: Vec<ModelMessage>,
    pub turn_frame: TurnFrame,
    pub tool_schemas: Vec<ToolSpec>,
    /// Deterministic turn checkpointing: when present, `turn_frame` is
    /// already the retained tail and this many older completed
    /// exchanges were compacted out of the wire view (audit and
    /// turn-end persistence still see the full frame).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_checkpoint: Option<TurnCheckpoint>,
    /// C3/R1 (KV-cache layout): when present, names the declared reusable
    /// evidence prefix explicitly — `system_policy` plus `base + epoch`
    /// `context_frame` messages (CurrentStateLast). The volatile projections
    /// after it (foreground, required misses, external, restored) live
    /// beyond the declared prefix, so their per-round changes never move it.
    /// `base + epoch` must not exceed `context_frame.len()`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_split: Option<EvidenceSplit>,
}

/// C3/R1: the declared split of a `ModelInput`'s context frame into the
/// reusable evidence prefix and the volatile projection tail. `base`
/// context messages open the declared prefix (stable across rounds) and
/// `epoch` more complete the current epoch's evidence, so cache
/// breakpoints can be pinned at the end of each segment without pinning
/// the volatile tail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EvidenceSplit {
    pub base: usize,
    pub epoch: usize,
}

/// How many completed exchanges a model input's turn frame compacted
/// away. `Default` is meaningful: an absent checkpoint is the
/// nothing-compacted case for pre-checkpoint traces.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TurnCheckpoint {
    pub compacted_exchanges: usize,
    /// Latest persistable outcomes from the compacted prefix. Each row is
    /// bounded and contains no raw tool body or arguments.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub receipts: Vec<String>,
}

/// Schema-free checkpoint accounting carried by `ModelStarted`. The event
/// records only counts; receipt text remains in the ephemeral model input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct TurnCheckpointStats {
    pub compacted_exchanges: u64,
    pub receipt_count: u64,
}

impl From<&TurnCheckpoint> for TurnCheckpointStats {
    fn from(checkpoint: &TurnCheckpoint) -> Self {
        Self {
            compacted_exchanges: checkpoint.compacted_exchanges as u64,
            receipt_count: checkpoint.receipts.len().min(MAX_TURN_CHECKPOINT_RECEIPTS) as u64,
        }
    }
}

impl ModelInput {
    /// Borrow retained response-state carriers for aggregate diagnostics.
    /// Layer order is irrelevant to these counts and byte totals.
    pub fn response_state_carriers(&self) -> impl Iterator<Item = &ModelResponseState> {
        self.system_policy
            .iter()
            .chain(&self.context_frame)
            .chain(&self.current_state_frame)
            .filter_map(|message| message.response_state.as_ref())
            .chain(self.turn_frame.steps.iter().filter_map(|step| match step {
                TurnFrameStep::AssistantToolCalls { response_state, .. } => response_state.as_ref(),
                TurnFrameStep::ToolResult { .. } => None,
            }))
    }

    /// Convert the final packed input into a request and bind one reusable
    /// prefix. Call only after packing/coverage checks, never on an earlier
    /// selection. Legacy stops before its changing state; CurrentStateLast
    /// can also include the actual retained evidence. The turn is excluded.
    pub fn into_request(self, metadata: Value, cancel: CancellationToken) -> ModelRequest {
        // Task-owned user sources may append to this prefix between turns.
        // Keep the static fallback at the standing system policy; the full
        // user prefix remains covered by the extended evidence/protocol proof.
        let policy_end = self
            .system_policy
            .iter()
            .take_while(|message| message.role == ModelRole::System)
            .count();
        let (messages, protocol_end, turn_message_range) = self.flatten_messages();
        if let Some(protocol_end) = protocol_end {
            let mut request = ModelRequest {
                messages,
                turn_message_range: Some(turn_message_range),
                tools: self.tool_schemas,
                metadata,
                cancel,
                cache_write_policy: Some(CacheWritePolicy::ExplicitOnly),
                ..Default::default()
            };
            request.bind_protocol_reuse_boundary(policy_end, protocol_end);
            return request;
        }
        // C3/R1: a declared evidence split names the reusable prefix
        // precisely — system policy plus the base and epoch evidence
        // messages — instead of the whole context frame; the volatile
        // projections beyond it (foreground, misses, external, restored)
        // then never move the declared prefix when they change.
        //
        // N06: the declared counts are PUBLIC and deserializable, so they
        // are validated against the layer they index BEFORE any slicing —
        // checked arithmetic, and base+epoch may not exceed the context
        // frame they name. An illegal declaration abandons the cache hint
        // entirely (prefix falls back to the stable system policy, no
        // breakpoints): the messages stay complete and unchanged, the turn
        // region is never claimed stable, and an invalid hint is not
        // rewarded with the legacy whole-frame prefix.
        let (declared_len, declared_split) = if self.layout == PromptLayout::CurrentStateLast {
            match self.evidence_split {
                Some(split) => {
                    let epoch_end = split
                        .base
                        .checked_add(split.epoch)
                        .filter(|end| *end <= self.context_frame.len());
                    match epoch_end {
                        Some(end) => (self.system_policy.len() + end, true),
                        None => (self.system_policy.len(), false),
                    }
                }
                // N05: `None` is the LEGACY serialized-input compatibility
                // shape only — the whole context frame stays reusable, the
                // historical behavior. New assembler output always declares
                // an explicit split (Some{0,0} for an empty stable set), so
                // an empty selection is never confused with an old format.
                None => (self.system_policy.len() + self.context_frame.len(), false),
            }
        } else {
            (self.system_policy.len(), false)
        };
        let prefix_len = messages[..declared_len]
            .iter()
            .rposition(|message| !message.content.is_empty())
            .map_or(0, |index| index + 1);
        // C3/R1: name the explicit breakpoint endpoints — B0 at the end of
        // the stable policy, B1 at the end of the declared epoch evidence —
        // as 0-based message indexes under the same last-non-empty rule.
        let cache_breakpoints = if declared_split {
            let mut breakpoints = Vec::new();
            if let Some(index) = messages[..policy_end]
                .iter()
                .rposition(|message| !message.content.is_empty())
            {
                breakpoints.push(index);
            }
            if prefix_len > 0 {
                let end = prefix_len - 1;
                if breakpoints.last() != Some(&end) {
                    breakpoints.push(end);
                }
            }
            breakpoints
        } else {
            Vec::new()
        };
        let mut request = ModelRequest {
            messages,
            turn_message_range: Some(turn_message_range),
            tools: self.tool_schemas,
            metadata,
            cancel,
            max_output_tokens: None,
            // C1/C2 (R2/R3): the caller fills these on the returned request
            // when its lane/endpoint combination calls for them; packing
            // never invents a routing key or a write policy.
            prompt_cache_key: None,
            cache_write_policy: None,
            cache_breakpoints,
            ..Default::default()
        };
        request.bind_prompt_reuse_boundary(prefix_len);
        request
    }

    /// The wire turn-frame view: the retained tail plus the bounded
    /// checkpoint note when older exchanges were compacted.
    pub fn turn_frame_wire_messages(&self) -> Vec<ModelMessage> {
        let mut messages = self.turn_frame.messages();
        if let Some(checkpoint) = self.turn_checkpoint.as_ref()
            && checkpoint.compacted_exchanges > 0
        {
            messages.insert(
                1,
                ModelMessage::user(turn_checkpoint_note_with_receipts(checkpoint)),
            );
        }
        messages
    }

    /// Flatten while preserving selected-item order and every tool
    /// call/result pair. Exact repeated read bodies share one request-local
    /// representation; original receipts and their identities remain intact.
    /// CurrentStateLast places
    /// the current catalog and Focus after the complete retained protocol
    /// stack, so progress updates do not rewrite the preceding evidence.
    /// Existing layouts preserve roles. ProtocolBeforeContextData explicitly
    /// renders only the current Runtime snapshot as User data. Legacy is
    /// also used when decoding inputs that predate these layouts.
    pub fn into_messages(&self) -> Vec<ModelMessage> {
        self.flatten_messages().0
    }

    /// Return the retained protocol boundary and the local turn-message
    /// span from the same rendering that produces the request.
    fn flatten_messages(&self) -> (Vec<ModelMessage>, Option<usize>, std::ops::Range<usize>) {
        let mut messages = Vec::new();
        messages.extend(self.system_policy.iter().cloned());
        if self.layout == PromptLayout::ProtocolBeforeContextUserLast
            && self.turn_frame.steps.is_empty()
            && self.turn_checkpoint.is_none()
            && !self.turn_frame.user_message.is_empty()
        {
            let prefix_end = messages.len();
            messages.extend(self.context_frame.iter().cloned());
            self.append_current_state(&mut messages);
            let turn_start = messages.len();
            messages.push(ModelMessage::user(self.turn_frame.user_message.clone()));
            let turn_end = messages.len();
            return (messages, Some(prefix_end), turn_start..turn_end);
        }
        if self.layout.protocol_first() {
            let turn_start = messages.len();
            messages.extend(self.turn_frame.messages());
            let protocol_end = messages.len();
            if let Some(checkpoint) = self.turn_checkpoint.as_ref()
                && checkpoint.compacted_exchanges > 0
            {
                messages.push(ModelMessage::user(turn_checkpoint_note_with_receipts(
                    checkpoint,
                )));
            }
            messages.extend(self.context_frame.iter().cloned());
            self.append_current_state(&mut messages);
            return (messages, Some(protocol_end), turn_start..protocol_end);
        }
        if self.layout == PromptLayout::Legacy {
            self.append_current_state(&mut messages);
        }
        messages.extend(self.context_frame.iter().cloned());
        let turn_start = messages.len();
        messages.extend(self.turn_frame_wire_messages());
        let turn_end = messages.len();
        if self.layout == PromptLayout::CurrentStateLast {
            self.append_current_state(&mut messages);
        }
        (messages, None, turn_start..turn_end)
    }

    fn append_current_state(&self, messages: &mut Vec<ModelMessage>) {
        messages.extend(self.current_state_frame.iter().cloned());
        if let Some(focus) = &self.focus_frame {
            // Focus may contain model proposals, user text and observations.
            // Layout only controls placement and the optional wire name.
            let mut message = ModelMessage::user(focus);
            if self.layout == PromptLayout::ProtocolBeforeContextData {
                message.name = Some(RUNTIME_STATE_MESSAGE_NAME.into());
            }
            messages.push(message);
        }
    }
}

/// Per-request prompt-layer token accounting. Sums across `ModelStarted`
/// events tell whether C grew because of historical context or because
/// TaskProgress / Focus itself got longer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct PromptLayerCosts {
    pub system_tokens: u64,
    pub runtime_facts_tokens: u64,
    pub task_anchor_tokens: u64,
    pub task_progress_tokens: u64,
    pub current_focus_tokens: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub current_state_tokens: u64,
    /// Selected working-set context. Restored protocol bodies are recorded
    /// separately (`restored_protocol_tokens`), so growth in one layer is
    /// not attributed to the other.
    pub historical_context_tokens: u64,
    /// Token cost of rehydrated protocol bodies the checkpoint spilled
    /// (`RESTORED TURN BODIES`). Older events without the field decode as
    /// zero and keep their historical accounting unchanged.
    #[serde(default)]
    pub restored_protocol_tokens: u64,
    pub turn_frame_tokens: u64,
    pub tool_schema_tokens: u64,
    /// Bounded TOOL CATALOG index (names not on this round's schema surface).
    #[serde(default)]
    pub tool_catalog_index_tokens: u64,
}

fn is_zero_u64(value: &u64) -> bool {
    *value == 0
}

impl PromptLayerCosts {
    pub fn saturating_add(self, other: Self) -> Self {
        Self {
            system_tokens: self.system_tokens.saturating_add(other.system_tokens),
            runtime_facts_tokens: self
                .runtime_facts_tokens
                .saturating_add(other.runtime_facts_tokens),
            task_anchor_tokens: self
                .task_anchor_tokens
                .saturating_add(other.task_anchor_tokens),
            task_progress_tokens: self
                .task_progress_tokens
                .saturating_add(other.task_progress_tokens),
            current_focus_tokens: self
                .current_focus_tokens
                .saturating_add(other.current_focus_tokens),
            current_state_tokens: self
                .current_state_tokens
                .saturating_add(other.current_state_tokens),
            historical_context_tokens: self
                .historical_context_tokens
                .saturating_add(other.historical_context_tokens),
            restored_protocol_tokens: self
                .restored_protocol_tokens
                .saturating_add(other.restored_protocol_tokens),
            turn_frame_tokens: self
                .turn_frame_tokens
                .saturating_add(other.turn_frame_tokens),
            tool_schema_tokens: self
                .tool_schema_tokens
                .saturating_add(other.tool_schema_tokens),
            tool_catalog_index_tokens: self
                .tool_catalog_index_tokens
                .saturating_add(other.tool_catalog_index_tokens),
        }
    }
}

/// Provider capability declaration. The kernel/UI can branch on this without
/// vendor-specific knowledge.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelCapabilities {
    pub streaming: bool,
    pub tool_calls: bool,
    pub max_output_tokens: usize,
    /// The provider's declared context window in tokens. When absent the
    /// runtime falls back to its configured budget — the context engine only
    /// ever sees the derived context-frame share either way.
    #[serde(default)]
    pub context_window: Option<usize>,
}

/// A bounded chunk of a streaming model response, normalized by the provider
/// adapter. The kernel forwards these to live UI subscribers; the final
/// `ModelOutput` remains the source of truth for the model turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ModelChunk {
    TextDelta {
        delta: String,
    },
    ToolCallDelta {
        call_id: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        arguments_delta: String,
    },
    /// A bounded progress marker emitted between retryable provider
    /// attempts. It carries no model content and is never prompt history.
    Retrying {
        attempt: u32,
        delay_ms: u64,
    },
    Done,
}

/// Receives streaming chunks. Implementations must be cheap: this runs on the
/// model hot path.
#[async_trait]
pub trait ModelEventSink: Send + Sync {
    /// Whether successfully delivering this chunk creates externally visible
    /// state that makes replaying the model request unsafe. The default is
    /// fail-closed because an arbitrary sink may publish every chunk.
    ///
    /// A sink may return `false` for protocol-internal chunks that it consumes
    /// without exposing them. Retry wrappers use this signal only to decide
    /// whether a failed attempt can be discarded and reissued; it never makes
    /// a published text delta rewindable.
    fn creates_replay_barrier(&self, _chunk: &ModelChunk) -> bool {
        true
    }

    async fn on_chunk(&self, chunk: ModelChunk) -> AgentResult<()>;
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelRequest {
    /// In-process provenance of the rendered current turn. Its first
    /// message is the active user input. This does not enter the wire,
    /// prompt cache identity, or serialized requests.
    #[serde(skip)]
    pub turn_message_range: Option<std::ops::Range<usize>>,
    /// Runtime-owned diagnostic lane. It never changes the supplier payload,
    /// request admission, cache policy or accounting, and survives retry clones.
    #[serde(skip)]
    pub cache_diagnostics: Option<crate::CacheRequestDiagnostics>,
    /// Runtime-owned physical request accounting, shared across retry clones.
    #[serde(skip)]
    pub attempt_observer: Option<std::sync::Arc<dyn crate::ModelAttemptObserver>>,
    /// Task-owned optimization state, never serialized into prompts or logs.
    #[serde(skip)]
    pub cache_session: Option<crate::PromptCacheSession>,
    /// Frozen once outside transport retry loops. Not a restore artifact.
    #[serde(skip)]
    pub prepared_cache: Option<std::sync::Arc<crate::PreparedPromptCache>>,
    /// Retry wrappers raise this BEFORE preparing the request. Zero means one.
    #[serde(skip)]
    pub cache_attempt_limit: u32,
    pub messages: Vec<ModelMessage>,
    pub tools: Vec<ToolSpec>,
    #[serde(default)]
    pub metadata: Value,
    /// COST-4 (D02): an optional per-request output ceiling. A caller with a
    /// bounded-output contract (the compactor's 512-char cap) states it on
    /// the request so the provider stops generating at the bound instead of
    /// the transport's profile default — generation cost is limited, not
    /// merely truncated afterwards. Honored only where the transport
    /// negotiates a max-output field (`send_max_tokens`); `None` keeps the
    /// profile behavior byte-for-byte.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    /// C1 (R2): the stable prompt-cache routing key for this call's
    /// isolation domain. The transport writes it on the wire only for
    /// profiles whose explicit cache capability is confirmed at
    /// configuration time; unknown endpoints never receive the field.
    /// Callers keep it stable across the rounds of one persistent task
    /// (including cold restorations of the same task identity) and never
    /// derive it per-round.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_cache_key: Option<String>,
    /// C2 (R3): this call's expected provider cache-write policy. `None`
    /// keeps the historical per-endpoint behavior byte-for-byte. The
    /// policy states a caller-side expectation, not an endpoint
    /// capability switch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_policy: Option<CacheWritePolicy>,
    /// C3 (R1): explicit cache-breakpoint endpoints as 0-based message
    /// indexes into `messages` (ascending, deduplicated, at most two:
    /// B0 = end of the stable policy, B1 = end of the declared epoch
    /// evidence). Empty when the input declared no evidence split — the
    /// transport then falls back to the prompt-reuse-boundary hint.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cache_breakpoints: Vec<usize>,
    /// Cooperative cancellation handle for this request. Not serialized.
    #[serde(skip)]
    pub cancel: CancellationToken,
}

/// C2 (R3): the caller's declared cache-write expectation for this
/// request. This is a caller-side contract, not an endpoint capability:
/// transports honor it only on profiles whose explicit-cache capability
/// is already confirmed at configuration time, and unknown endpoints
/// keep their historical payloads regardless.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheWritePolicy {
    /// The endpoint is confirmed explicit-only: when no valid reuse
    /// boundary exists for this call, the transport must send the
    /// no-write shape (explicit mode with zero breakpoints) instead of
    /// letting the provider implicitly cache a one-shot suffix.
    ExplicitOnly,
}

/// One model round's token counters. COST-6 (R2-10): the cache buckets are
/// the provider's own observations with endpoint-defined containment —
/// `input_tokens` is the provider's total and the cache buckets typically
/// partition or subset it, but the relation is per endpoint/protocol and is
/// never repaired or re-derived here: no counter is filled by arithmetic on
/// the others, and an unreported counter stays `None` (never an invented
/// zero). Summing `input_tokens` with any cache bucket double-counts.
#[derive(PartialEq, Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelUsage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    /// Provider-reported prompt tokens served from a prefix cache
    /// (`input_tokens_details.cached_tokens` for Responses,
    /// `prompt_tokens_details.cached_tokens` for Chat Completions, with the
    /// DeepSeek top-level `prompt_cache_hit_tokens` as fallback).
    /// `None` when the provider did not report them.
    #[serde(default)]
    pub cached_input_tokens: Option<u64>,
    /// COST-2 (E05.4): provider-reported prompt tokens WRITTEN to the
    /// prefix cache, filled only from an EXPLICIT provider write counter
    /// (`input_tokens_details.cache_write_tokens` /
    /// `prompt_tokens_details.cache_write_tokens`). A cache miss is not a
    /// write: the uncached input is reported separately. `None` when the
    /// provider does not report one — the uncached remainder of the input
    /// stays derivable as `input_tokens - cached_input_tokens` and must
    /// never be invented here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_input_tokens: Option<u64>,
    /// Provider-reported, mutually exclusive write buckets. Missing is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens_by_ttl: Option<Box<CacheWriteTokensByTtl>>,
    /// Conflicting provider aliases or buckets. Raw counts remain available,
    /// but must not train the optional cache cost controller.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cache_accounting_invalid: bool,
    /// First conflicting provider read-alias pair, kept verbatim as a
    /// bounded diagnostic witness even when attempts are aggregated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_conflict: Option<Box<CacheReadConflict>>,
    /// COST-6 (R2-10): provider-reported input tokens that MISSED the
    /// prefix cache (DeepSeek's top-level `prompt_cache_miss_tokens`). This
    /// is the uncached part of the input — a read-side observation, not
    /// evidence of a cache write and not billed as one. `None` when the
    /// provider did not report it. Events emitted before COST-6 may carry a
    /// DeepSeek miss count in `cache_write_input_tokens`; those historical
    /// records are preserved as-is and must not be silently re-read as
    /// trusted write costs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_miss_input_tokens: Option<u64>,
    /// Physical admissions when `attempt_accounting` is present. Legacy
    /// transports report their own attempt counts and use 0 for an
    /// unspecified count. For legacy retries, reported tokens are a lower bound.
    #[serde(default)]
    pub attempts: u32,
    /// `attempts.saturating_sub(1)` when known.
    #[serde(default)]
    pub retries: u32,
    /// Receipts for this logical round's physical provider requests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_accounting: Option<Box<crate::ModelAttemptAccounting>>,
    /// Main-lane interval measured by Runtime around the transport call.
    /// It includes adapter work and retries. Token counts stay independent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_timing: Option<Box<ModelTransportTiming>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelTransportTiming {
    pub elapsed_ms: u64,
    /// First text or tool payload delta observed by the sink.
    pub first_payload_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CacheReadConflict {
    pub details_cached_tokens: u64,
    pub prompt_cache_hit_tokens: u64,
}

impl CacheReadConflict {
    pub fn from_aliases(details: Option<u64>, top_level: Option<u64>) -> Option<Box<Self>> {
        match (details, top_level) {
            (Some(details), Some(top_level)) if details != top_level => Some(Box::new(Self {
                details_cached_tokens: details,
                prompt_cache_hit_tokens: top_level,
            })),
            _ => None,
        }
    }
}

/// The evidence identity of one model-call role's token record (CORE-4):
/// every accounting row must say where its numbers came from, because the
/// three classes aggregate differently and none may masquerade as another.
/// Unknown is never zero — a lost usage is still a real cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageIdentity {
    /// Exact evidence: the counters come from the provider's own report,
    /// or the role made no model call at all so zero is a fact.
    #[default]
    Observed,
    /// At least partly derived by the runtime (bounded approximation over
    /// rendered text). Never presented as provider-reported.
    Estimated,
    /// Incomplete evidence (aborted round, usage-less failure, or an
    /// incomplete attempt ledger). A tracked summary can carry the
    /// reported portion as a lower bound. Missing counters remain unknown.
    Unknown,
}

/// Optional detailed cache billing. Boxing this cold extension keeps the
/// ubiquitous usage/error envelopes small when a provider omits it.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CacheWriteTokensByTtl {
    pub ttl_30m_tokens: Option<u64>,
    pub ttl_12h_tokens: Option<u64>,
}

impl ModelUsage {
    /// The evidence identity of one provider round: both counters reported
    /// means observed; any missing counter means unknown (the reported
    /// side stays a lower bound, never a complete bill).
    pub fn usage_identity(&self) -> UsageIdentity {
        if self
            .attempt_accounting
            .as_ref()
            .is_some_and(|trace| !trace.complete())
        {
            return UsageIdentity::Unknown;
        }
        match (self.input_tokens, self.output_tokens) {
            (Some(_), Some(_)) => UsageIdentity::Observed,
            _ => UsageIdentity::Unknown,
        }
    }

    pub fn covers_dispatch(&self) -> bool {
        self.usage_identity() == UsageIdentity::Observed
            && self
                .attempt_accounting
                .as_ref()
                .map_or(self.attempts <= 1 && self.retries == 0, |trace| {
                    trace.admitted == self.attempts
                })
    }

    /// Sum only reported counters. Fields absent from both operands stay
    /// absent, and the first cache conflict stays available for diagnosis.
    pub fn add_reported(&mut self, addition: &Self) {
        fn add(target: &mut Option<u64>, source: Option<u64>) {
            if let Some(source) = source {
                *target = Some(target.unwrap_or(0).saturating_add(source));
            }
        }
        self.cache_accounting_invalid |=
            addition.cache_accounting_invalid || addition.cache_read_conflict.is_some();
        if self.cache_read_conflict.is_none() {
            self.cache_read_conflict = addition.cache_read_conflict.clone();
        }
        add(&mut self.input_tokens, addition.input_tokens);
        add(&mut self.output_tokens, addition.output_tokens);
        add(&mut self.cached_input_tokens, addition.cached_input_tokens);
        add(
            &mut self.cache_write_input_tokens,
            addition.cache_write_input_tokens,
        );
        if let Some(added) = &addition.cache_write_tokens_by_ttl {
            let target = self
                .cache_write_tokens_by_ttl
                .get_or_insert_with(Default::default);
            add(&mut target.ttl_30m_tokens, added.ttl_30m_tokens);
            add(&mut target.ttl_12h_tokens, added.ttl_12h_tokens);
        }
        add(
            &mut self.cache_miss_input_tokens,
            addition.cache_miss_input_tokens,
        );
    }

    /// COST-7 (R3-12): true when the provider reported at least one
    /// counter — the minimum for a failure to travel wrapped in
    /// [`crate::AgentError::FailedWithUsage`]. An empty envelope is not
    /// evidence.
    pub fn has_any_reported(&self) -> bool {
        self.input_tokens.is_some()
            || self.output_tokens.is_some()
            || self.cached_input_tokens.is_some()
            || self.cache_write_input_tokens.is_some()
            || self
                .cache_write_tokens_by_ttl
                .as_ref()
                .is_some_and(|ttl| ttl.ttl_30m_tokens.is_some() || ttl.ttl_12h_tokens.is_some())
            || self.cache_miss_input_tokens.is_some()
    }
}

/// Which call lane a usage row belongs to (COST-7, R2-11): the main model
/// rounds and the compactor's maintenance calls are different cost centers,
/// so a row that only says "unknown" must still say WHERE the unknown cost
/// sits. Legacy rows default to the main lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelCallRole {
    /// The task's main model rounds.
    #[default]
    Main,
    /// A bounded compaction/maintenance call (compressor, distiller) —
    /// possibly on the independent maintenance transport.
    Maintenance,
    EvidenceReview,
}

/// Whether a model round is a usable completion or a transport/parser hole.
/// An empty assistant with no tool calls is only an anomaly when usage is
/// also missing (`0/0`); a billed empty stop is a real "I'm done".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelCompletionValidity {
    Meaningful,
    StructurallyEmpty,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelOutput {
    pub content: String,
    #[serde(default)]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default)]
    pub usage: ModelUsage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_state: Option<ModelResponseState>,
}

/// Hard safety bound for one provider-produced parallel tool batch. This
/// limits the actor queue, TurnFrame and result-delivery root set; it is not a
/// convergence target and never tells the model how many calls it should use.
pub const MAX_MODEL_TOOL_CALLS_PER_ROUND: usize = 32;

impl ModelOutput {
    pub fn completion_validity(&self) -> ModelCompletionValidity {
        completion_validity(&self.content, &self.tool_calls, &self.usage)
    }
}

/// `content` empty, no tool calls, and both usage counters absent or zero.
pub fn completion_validity(
    content: &str,
    tool_calls: &[ToolCall],
    usage: &ModelUsage,
) -> ModelCompletionValidity {
    let input = usage.input_tokens.unwrap_or(0);
    let output = usage.output_tokens.unwrap_or(0);
    if content.trim().is_empty() && tool_calls.is_empty() && input == 0 && output == 0 {
        ModelCompletionValidity::StructurallyEmpty
    } else {
        ModelCompletionValidity::Meaningful
    }
}

#[async_trait]
pub trait ModelTransport: Send + Sync {
    fn capabilities(&self) -> ModelCapabilities;

    /// Exact spelling used by this transport for an already selected tool.
    /// Presentation only. Admission and tool identity keep the canonical ID.
    /// This accessor must not perform I/O or change the request.
    fn model_tool_name(&self, canonical: &str) -> String {
        canonical.to_owned()
    }

    /// Optional configured cache behavior, independent of model aliases.
    fn cache_capabilities(&self) -> Option<crate::ModelCacheCapabilities> {
        None
    }

    /// Optional read-only ledger snapshot under the transport's configured
    /// trust policy. This accessor performs no network I/O or model call.
    fn cumulative_budget_feedback(&self) -> Option<crate::CumulativeBudgetFeedback> {
        None
    }
    /// A read-only refresh at a closeout boundary. The default never performs I/O.
    async fn refresh_closeout_budget(
        &self,
        _cancel: &CancellationToken,
    ) -> Option<crate::CumulativeBudgetFeedback> {
        self.cumulative_budget_feedback()
    }

    /// Optional synchronous, network-free preparation outside retry loops.
    /// It cannot grant tool authority or change the task's required content.
    fn prepare_request(&self, _request: &mut ModelRequest) -> AgentResult<()> {
        Ok(())
    }

    /// Size of the exact, deterministic outbound streaming body before it
    /// reaches a transparent relay. No network call or cache preparation.
    fn closeout_request_body_bytes(&self, _request: &ModelRequest) -> Option<usize> {
        None
    }

    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput>;

    /// Stream the response into `sink` and return the final assembled output.
    ///
    /// The default implementation bridges a non-streaming `complete` into a
    /// single delta, so every transport can be used with the streaming kernel
    /// loop. Streaming-capable providers override this to emit real deltas.
    async fn complete_stream(
        &self,
        request: ModelRequest,
        sink: &dyn ModelEventSink,
    ) -> AgentResult<ModelOutput> {
        let output = self.complete(request).await?;
        if !output.content.is_empty() {
            sink.on_chunk(ModelChunk::TextDelta {
                delta: output.content.clone(),
            })
            .await?;
        }
        for call in &output.tool_calls {
            sink.on_chunk(ModelChunk::ToolCallDelta {
                call_id: call.id.clone(),
                name: Some(call.name.clone()),
                arguments_delta: call.arguments.to_string(),
            })
            .await?;
        }
        sink.on_chunk(ModelChunk::Done).await?;
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn protocol_first_puts_the_goal_ahead_of_changing_evidence() {
        let input = |layout| ModelInput {
            layout,
            system_policy: vec![ModelMessage::system("POLICY")],
            context_frame: vec![ModelMessage::user("EVIDENCE")],
            turn_frame: TurnFrame::new("GOAL"),
            ..Default::default()
        };
        let order = |layout| {
            let messages = input(layout).into_messages();
            let goal = messages
                .iter()
                .position(|message| message.content == "GOAL")
                .expect("goal is always rendered");
            let evidence = messages
                .iter()
                .position(|message| message.content == "EVIDENCE")
                .expect("evidence is always rendered");
            (goal, evidence)
        };
        let (goal, evidence) = order(PromptLayout::ProtocolBeforeContext);
        assert!(
            goal < evidence,
            "protocol-first must keep the goal and turn history in the append-only prefix"
        );
        let (goal, evidence) = order(PromptLayout::CurrentStateLast);
        assert!(
            evidence < goal,
            "the historical layout keeps its original evidence-before-goal order"
        );
    }

    #[test]
    fn borrowed_response_state_diagnostics_match_every_layout() {
        for layout in [
            PromptLayout::Legacy,
            PromptLayout::CurrentStateLast,
            PromptLayout::ProtocolBeforeContext,
        ] {
            let carrier = |label: &str| {
                let mut message = ModelMessage::user(label);
                let mut state = local_state();
                state.provider_key = label.into();
                message.response_state = Some(state);
                message
            };
            let mut turn = TurnFrame::new("current directive");
            turn.push_model_response("prior model response".into(), vec![], Some(local_state()));
            turn.push_tool_calls(vec![ToolCall {
                id: "read".into(),
                name: "fs.read".into(),
                arguments: json!({"path":"large.txt"}),
            }]);
            turn.push_tool_result(
                ToolOutput {
                    call_id: "read".into(),
                    tool_name: "fs.read".into(),
                    ok: true,
                    summary: "read".into(),
                    model_content: "body without provider state".repeat(1000),
                    artifact_ref: None,
                    metadata: json!({"response_state":{"untrusted":"ordinary tool data"}}),
                },
                None,
                crate::ToolExecutionFacts::empty(),
            );
            let mut omitted = carrier("current state");
            omitted.response_state.as_mut().unwrap().items.clear();
            omitted.response_state.as_mut().unwrap().omitted_reason =
                Some("fixture_omission".into());
            let input = ModelInput {
                layout,
                system_policy: vec![carrier("policy")],
                context_frame: vec![carrier("context")],
                current_state_frame: vec![omitted],
                turn_frame: turn,
                focus_frame: Some("current focus".into()),
                turn_checkpoint: Some(TurnCheckpoint {
                    compacted_exchanges: 4,
                    receipts: vec!["receipt".into()],
                }),
                ..Default::default()
            };
            let before = input.into_messages();
            let mut expected = before
                .iter()
                .filter_map(|message| message.response_state.as_ref())
                .map(|state| serde_json::to_string(state).unwrap())
                .collect::<Vec<_>>();
            let mut observed = input
                .response_state_carriers()
                .map(|state| serde_json::to_string(state).unwrap())
                .collect::<Vec<_>>();
            expected.sort();
            observed.sort();
            assert_eq!(observed, expected);
            assert_eq!(observed.len(), 4);
            assert_eq!(input.into_messages(), before);
        }
    }

    fn local_state() -> ModelResponseState {
        ModelResponseState {
            protocol: "openai.responses.v1".into(),
            provider_key: "local-profile".into(),
            estimated_input_tokens: None,
            items: vec![
                json!({"type":"reasoning","encrypted_content":"private-fixture","summary":[]}),
            ],
            phase: Some("commentary".into()),
            omitted_reason: None,
        }
    }

    #[test]
    fn continuation_is_bounded_redacted_and_does_not_survive_cold_checkpoint() {
        let mut turn = TurnFrame::new("local operator goal");
        turn.push_model_response(
            "public explanation".into(),
            vec![tool_call("continuation-call")],
            Some(local_state()),
        );
        assert!(!format!("{:?}", turn).contains("private-fixture"));
        let saved = serde_json::to_string(&turn).unwrap();
        assert!(!saved.contains("private-fixture") && !saved.contains("local-profile"));
        let restored: TurnFrame = serde_json::from_str(&saved).unwrap();
        let messages = restored.messages();
        assert_eq!(messages[1].content, "public explanation");
        assert_eq!(messages[1].tool_calls[0].id, "continuation-call");
        assert!(messages[1].response_state.is_none());
        let old: TurnFrame = serde_json::from_value(
            json!({"user_message":"old","steps":[{"AssistantToolCalls":{"calls":[]}}]}),
        )
        .unwrap();
        assert!(old.messages()[1].content.is_empty());
        let mut huge = local_state();
        huge.items[0]["encrypted_content"] = json!("x".repeat(MAX_MODEL_RESPONSE_STATE_BYTES + 1));
        let bounded = huge.bounded();
        assert!(bounded.items.is_empty());
        assert_eq!(
            bounded.omitted_reason.as_deref(),
            Some("provider_items_exceeded_bound")
        );
        assert!(bounded.is_commentary());
    }

    #[test]
    fn older_live_continuation_omission_is_explicit_and_keeps_public_calls() {
        let mut turn = TurnFrame::new("goal");
        for index in 0..10 {
            turn.push_model_response(
                format!("public-{index}"),
                vec![tool_call(&format!("call-{index}"))],
                Some(local_state()),
            );
        }
        let messages = turn.messages();
        assert_eq!(
            messages
                .iter()
                .filter(|message| message
                    .response_state
                    .as_ref()
                    .is_some_and(|state| !state.items.is_empty()))
                .count(),
            TURN_FRAME_KEEP_EXCHANGES
        );
        assert_eq!(messages[1].content, "public-0");
        assert_eq!(messages[1].tool_calls[0].id, "call-0");
        assert_eq!(
            messages[1]
                .response_state
                .as_ref()
                .unwrap()
                .omitted_reason
                .as_deref(),
            Some("older_live_exchange_state_omitted")
        );
    }

    fn tool_call(id: &str) -> ToolCall {
        ToolCall {
            id: id.into(),
            name: "fs.read".into(),
            arguments: json!({"path": "src/main.rs"}),
        }
    }

    #[test]
    fn turn_frame_renders_protocol_order() {
        let mut turn = TurnFrame::new("list the files");
        turn.push_tool_calls(vec![tool_call("call-1")]);
        turn.push_tool_result(
            ToolOutput {
                call_id: "call-1".into(),
                tool_name: "fs.read".into(),
                ok: true,
                summary: "read".into(),
                model_content: "fn main() {}".into(),
                artifact_ref: None,
                metadata: json!({}),
            },
            None,
            crate::ToolExecutionFacts::empty(),
        );

        let messages = turn.messages();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0].role, ModelRole::User);
        assert_eq!(messages[0].content, "list the files");

        assert_eq!(messages[1].role, ModelRole::Assistant);
        assert!(messages[1].content.is_empty());
        assert_eq!(messages[1].tool_calls.len(), 1);
        assert_eq!(messages[1].tool_calls[0].id, "call-1");

        assert_eq!(messages[2].role, ModelRole::Tool);
        assert_eq!(messages[2].tool_call_id.as_deref(), Some("call-1"));
        assert_eq!(messages[2].content, "fn main() {}");
    }

    #[test]
    fn model_input_flattens_five_layers_in_order() {
        let mut turn = TurnFrame::new("continue");
        turn.push_tool_calls(vec![tool_call("c2")]);
        turn.push_tool_result(
            ToolOutput {
                call_id: "c2".into(),
                tool_name: "fs.read".into(),
                ok: true,
                summary: "read".into(),
                model_content: "content".into(),
                artifact_ref: None,
                metadata: json!({}),
            },
            None,
            crate::ToolExecutionFacts::empty(),
        );
        let input = ModelInput {
            layout: PromptLayout::Legacy,
            system_policy: vec![ModelMessage::system("policy")],
            current_state_frame: Vec::new(),
            focus_frame: Some("goal text".into()),
            context_frame: vec![ModelMessage::user("SELECTED WORKING CONTEXT")],
            turn_frame: turn,
            tool_schemas: Vec::new(),
            turn_checkpoint: None,
            evidence_split: None,
        };

        let messages = input.into_messages();
        assert_eq!(
            messages
                .iter()
                .map(|m| (m.role, m.content.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (ModelRole::System, "policy"),
                (ModelRole::User, "goal text"),
                (ModelRole::User, "SELECTED WORKING CONTEXT"),
                (ModelRole::User, "continue"),
                (ModelRole::Assistant, ""),
                (ModelRole::Tool, "content"),
            ]
        );
    }

    #[test]
    fn current_state_last_preserves_complete_tool_groups_and_legacy_decoding() {
        let mut input = ModelInput {
            layout: PromptLayout::CurrentStateLast,
            system_policy: vec![ModelMessage::system("policy")],
            current_state_frame: vec![ModelMessage::system("catalog")],
            focus_frame: Some("current focus".into()),
            context_frame: vec![ModelMessage::user("evidence")],
            turn_frame: framed_turn(2),
            ..Default::default()
        };
        let current = input.into_messages();
        assert_eq!(current[0].content, "policy");
        assert_eq!(current[1].content, "evidence");
        assert_eq!(current[current.len() - 2].content, "catalog");
        assert_eq!(current.last().unwrap().content, "current focus");
        assert_eq!(current.last().unwrap().role, ModelRole::User);
        for pair in current[3..7].chunks_exact(2) {
            assert_eq!(pair[0].role, ModelRole::Assistant);
            assert_eq!(pair[1].role, ModelRole::Tool);
            assert_eq!(
                Some(&pair[0].tool_calls[0].id),
                pair[1].tool_call_id.as_ref()
            );
        }

        // Old records had the catalog inside system_policy and no layout
        // marker. Decoding retains the historical order with focus as data.
        input
            .system_policy
            .push(input.current_state_frame.remove(0));
        let mut legacy_json = serde_json::to_value(&input).unwrap();
        legacy_json.as_object_mut().unwrap().remove("layout");
        legacy_json
            .as_object_mut()
            .unwrap()
            .remove("current_state_frame");
        let legacy: ModelInput = serde_json::from_value(legacy_json).unwrap();
        assert_eq!(legacy.layout, PromptLayout::Legacy);
        let legacy = legacy.into_messages();
        assert_eq!(legacy[0].content, "policy");
        assert_eq!(legacy[1].content, "catalog");
        assert_eq!(legacy[2].content, "current focus");
        assert_eq!(legacy[2].role, ModelRole::User);
        assert_eq!(legacy[3].content, "evidence");
        assert_eq!(legacy.last().unwrap().role, ModelRole::Tool);
    }

    /// A frame with `groups` complete exchanges (call + result pairs).
    fn framed_turn(groups: usize) -> TurnFrame {
        let mut turn = TurnFrame::new("fix the bug");
        for index in 0..groups {
            let id = format!("call-{index}");
            turn.push_tool_calls(vec![tool_call(&id)]);
            turn.push_tool_result(
                ToolOutput {
                    call_id: id,
                    tool_name: "fs.read".into(),
                    ok: true,
                    summary: "read".into(),
                    model_content: format!("content {index}"),
                    artifact_ref: None,
                    metadata: json!({}),
                },
                None,
                crate::ToolExecutionFacts::empty(),
            );
        }
        turn
    }

    #[test]
    fn checkpoint_tail_keeps_the_last_exchanges_and_counts_the_rest() {
        let turn = framed_turn(10);
        let (tail, compacted) = turn.checkpoint_tail(6);
        assert_eq!(compacted, 4);
        assert_eq!(tail.user_message, "fix the bug");
        // Six exchanges remain: 6 calls + 6 results.
        assert_eq!(tail.steps.len(), 12);
        // The retained tail starts at exchange 4, not 0.
        match &tail.steps[0] {
            TurnFrameStep::AssistantToolCalls { calls, .. } => {
                assert_eq!(calls[0].id, "call-4");
            }
            other => panic!("tail must start with an assistant tool-call group: {other:?}"),
        }
        // The source frame is untouched (audit/persistence view).
        assert_eq!(turn.steps.len(), 20);

        // At or below the keep threshold nothing is compacted.
        let (same, compacted) = framed_turn(6).checkpoint_tail(6);
        assert_eq!(compacted, 0);
        assert_eq!(same.steps.len(), 12);

        // `keep = 0` is a valid fully compacted wire projection.
        let (empty, compacted) = framed_turn(2).checkpoint_tail(0);
        assert_eq!(compacted, 2);
        assert!(empty.steps.is_empty());
    }

    #[test]
    fn checkpoint_receipts_are_bounded_and_exclude_transient_or_raw_data() {
        let mut turn = TurnFrame::new("finish the task");
        for index in 0..9 {
            let call_id = format!("call-{index}");
            let tool_name = format!("tool.check_{index}");
            turn.push_tool_calls(vec![ToolCall {
                id: call_id.clone(),
                name: tool_name.clone(),
                arguments: json!({"secret_argument": format!("path-secret-{index}")}),
            }]);
            let disposition = if index == 2 {
                ToolResultDisposition::TransientNoPersist
            } else {
                ToolResultDisposition::PersistObservation
            };
            turn.push_tool_result_with(
                ToolOutput {
                    call_id,
                    tool_name,
                    ok: index != 6,
                    summary: if index == 7 {
                        format!("checked {index} {}", "x".repeat(200))
                    } else {
                        format!("checked\nitem {index}")
                    },
                    model_content: format!("raw-body-secret-{index}"),
                    artifact_ref: None,
                    metadata: json!({}),
                },
                None,
                disposition,
                crate::ToolExecutionFacts::empty(),
            );
        }

        let (tail, checkpoint) = turn.checkpoint(1);
        assert_eq!(checkpoint.compacted_exchanges, 8);
        assert_eq!(tail.steps.len(), 2);
        assert_eq!(checkpoint.receipts.len(), MAX_TURN_CHECKPOINT_RECEIPTS);
        assert!(checkpoint.receipts[0].starts_with("tool.check_1 ok:"));
        assert!(checkpoint.receipts[5].starts_with("tool.check_7 ok:"));
        assert!(
            checkpoint
                .receipts
                .iter()
                .any(|receipt| receipt.starts_with("tool.check_6 failed:"))
        );
        assert!(
            checkpoint
                .receipts
                .iter()
                .all(|receipt| receipt.chars().count() <= MAX_TURN_CHECKPOINT_RECEIPT_CHARS)
        );

        let note = turn_checkpoint_note_with_receipts(&checkpoint);
        assert!(!note.contains("tool.check_2"), "transient reads stay out");
        assert!(!note.contains("raw-body-secret"), "tool bodies stay out");
        assert!(!note.contains("path-secret"), "tool arguments stay out");
        assert!(!note.contains("\nitem"), "receipt rows are single-line");
    }

    #[test]
    fn checkpoint_note_rebounds_deserialized_receipts() {
        let checkpoint = TurnCheckpoint {
            compacted_exchanges: 99,
            receipts: (0..10)
                .map(|index| format!("row {index}\n{}", "x".repeat(200)))
                .collect(),
        };
        let note = turn_checkpoint_note_with_receipts(&checkpoint);
        let rows: Vec<&str> = note.lines().filter(|line| line.starts_with("- ")).collect();
        assert_eq!(rows.len(), MAX_TURN_CHECKPOINT_RECEIPTS);
        assert!(rows.iter().all(|row| {
            row.trim_start_matches("- ").chars().count() <= MAX_TURN_CHECKPOINT_RECEIPT_CHARS
        }));
        assert_eq!(turn_checkpoint_note(3).lines().count(), 1);
    }

    #[test]
    fn checkpointed_wire_view_pairs_every_tool_call_with_its_result() {
        let turn = framed_turn(9);
        let messages = turn.checkpointed_messages(6);
        // user message + checkpoint note + 6 × (assistant + tool).
        assert_eq!(messages.len(), 2 + 12);
        assert_eq!(messages[0].content, "fix the bug");
        assert!(
            messages[1]
                .content
                .starts_with("TURN CHECKPOINT: 3 earlier"),
            "the bounded note must render right after the directive: {}",
            messages[1].content
        );
        // Protocol invariant: every assistant tool call keeps its result.
        let mut open_calls: Vec<String> = Vec::new();
        for message in &messages {
            match message.role {
                ModelRole::Assistant => {
                    open_calls.extend(message.tool_calls.iter().map(|c| c.id.clone()))
                }
                ModelRole::Tool => {
                    let id = message
                        .tool_call_id
                        .clone()
                        .expect("tool result carries its call id");
                    assert!(
                        open_calls.contains(&id),
                        "result {id} must answer a retained call"
                    );
                    open_calls.retain(|open| open != &id);
                }
                _ => {}
            }
        }
        assert!(
            open_calls.is_empty(),
            "no retained call may lose its result: {open_calls:?}"
        );
    }

    #[test]
    fn model_input_wire_view_renders_the_checkpoint_note() {
        let full = framed_turn(8);
        let (tail, compacted) = full.checkpoint_tail(TURN_FRAME_KEEP_EXCHANGES);
        assert_eq!(compacted, 2);
        let input = ModelInput {
            layout: PromptLayout::Legacy,
            system_policy: Vec::new(),
            current_state_frame: Vec::new(),
            focus_frame: None,
            context_frame: Vec::new(),
            turn_frame: tail,
            tool_schemas: Vec::new(),
            turn_checkpoint: Some(TurnCheckpoint {
                compacted_exchanges: compacted,
                receipts: Vec::new(),
            }),
            evidence_split: None,
        };
        let messages = input.turn_frame_wire_messages();
        assert_eq!(messages.len(), 1 + 1 + 12);
        assert!(
            messages[1]
                .content
                .starts_with("TURN CHECKPOINT: 2 earlier")
        );
        // An input without a checkpoint renders the plain frame.
        let plain = ModelInput {
            turn_frame: framed_turn(2),
            turn_checkpoint: None,
            ..Default::default()
        };
        assert_eq!(plain.turn_frame_wire_messages().len(), 5);
    }

    /// N06 (red-first): an ILLEGAL declared split (unchecked overflow or a
    /// count past the layer it indexes) must not panic, must not change the
    /// messages, and must not be rewarded with the legacy whole-frame
    /// prefix — the cache hint is abandoned, never silently extended over
    /// the volatile turn region.
    #[test]
    fn illegal_evidence_splits_are_rejected_without_panicking() {
        let build = |split: EvidenceSplit| {
            let input = ModelInput {
                layout: PromptLayout::CurrentStateLast,
                system_policy: vec![
                    ModelMessage::system("policy"),
                    ModelMessage::system("facts"),
                ],
                context_frame: vec![
                    ModelMessage::user("epoch evidence"),
                    ModelMessage::user("volatile foreground"),
                ],
                evidence_split: Some(split),
                ..ModelInput::default()
            };
            input.into_request(serde_json::Value::Null, CancellationToken::new())
        };

        for split in [
            // Overflow: base + epoch does not fit usize.
            EvidenceSplit {
                base: usize::MAX,
                epoch: 1,
            },
            // Past the indexed layer.
            EvidenceSplit { base: 3, epoch: 0 },
            EvidenceSplit { base: 0, epoch: 3 },
        ] {
            let request = build(split);
            assert!(
                request.cache_breakpoints.is_empty(),
                "an illegal split abandons the cache hint: {split:?}"
            );
            // Any surviving boundary hint may only claim the stable system
            // policy — never the volatile frame the illegal split pointed
            // at.
            if let Some(boundary) = request.prompt_reuse_boundary() {
                assert!(
                    boundary.message_count() <= 2,
                    "no prefix hint may claim the volatile frame: {split:?}"
                );
            }
        }

        // The messages themselves stay complete and unchanged through every
        // rejected declaration.
        let reference = ModelInput {
            layout: PromptLayout::CurrentStateLast,
            system_policy: vec![
                ModelMessage::system("policy"),
                ModelMessage::system("facts"),
            ],
            context_frame: vec![
                ModelMessage::user("epoch evidence"),
                ModelMessage::user("volatile foreground"),
            ],
            ..ModelInput::default()
        };
        let expected: Vec<_> = reference
            .into_messages()
            .into_iter()
            .map(|message| (message.role, message.content.clone()))
            .collect();
        for split in [
            EvidenceSplit {
                base: usize::MAX,
                epoch: 1,
            },
            EvidenceSplit { base: 3, epoch: 0 },
        ] {
            let request = build(split);
            let actual: Vec<_> = request
                .messages
                .iter()
                .map(|message| (message.role, message.content.clone()))
                .collect();
            assert_eq!(actual, expected, "messages unchanged for {split:?}");
        }
    }

    /// N06: a split that names EXACTLY the whole context frame is legal —
    /// the declared prefix covers system policy plus both frame messages,
    /// and the breakpoint list names the validated boundary.
    #[test]
    fn an_exact_boundary_split_stays_valid() {
        let input = ModelInput {
            layout: PromptLayout::CurrentStateLast,
            system_policy: vec![
                ModelMessage::system("policy"),
                ModelMessage::system("facts"),
            ],
            context_frame: vec![ModelMessage::user("epoch evidence")],
            evidence_split: Some(EvidenceSplit { base: 0, epoch: 1 }),
            ..ModelInput::default()
        };
        let request = input.into_request(serde_json::Value::Null, CancellationToken::new());
        // Breakpoints name last-non-empty message indexes: B0 ends the
        // system policy (index 1), B1 ends the declared prefix (index 2).
        assert_eq!(request.cache_breakpoints, vec![1, 2]);
        let boundary = request
            .prompt_reuse_boundary()
            .expect("the exact boundary binds a real prefix");
        assert_eq!(boundary.message_count(), 3);
    }

    #[test]
    fn message_serde_roundtrips_and_old_format_parses() {
        let message = ModelMessage::tool_result("call-9", "fs.read", "ok");
        let json = serde_json::to_string(&message).unwrap();
        let parsed: ModelMessage = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.tool_call_id.as_deref(), Some("call-9"));

        // A message serialized before tool frames existed still parses.
        // ModelRole derives PascalCase wire names (e.g. "User", not "user").
        let old = r#"{"role":"User","content":"hello"}"#;
        let parsed: ModelMessage = serde_json::from_str(old).unwrap();
        assert_eq!(parsed.role, ModelRole::User);
        assert!(parsed.tool_calls.is_empty());
        assert!(parsed.tool_call_id.is_none());

        // Checkpoints written before receipt indexes existed remain valid.
        let checkpoint: TurnCheckpoint =
            serde_json::from_str(r#"{"compacted_exchanges":3}"#).unwrap();
        assert_eq!(checkpoint.compacted_exchanges, 3);
        assert!(checkpoint.receipts.is_empty());
    }

    /// C1/C2/C3 (KV-cache audit): the request fields are additive — a
    /// request with none of them set serializes byte-identical to the
    /// historical shape, and old payloads without the fields parse.
    #[test]
    fn cache_fields_are_additive_and_old_payloads_parse() {
        let plain =
            ModelInput::default().into_request(serde_json::Value::Null, CancellationToken::new());
        let json = serde_json::to_string(&plain).unwrap();
        assert!(
            !json.contains("prompt_cache_key")
                && !json.contains("cache_write_policy")
                && !json.contains("cache_breakpoints"),
            "unset cache fields must not appear on the wire: {json}"
        );
        let reparsed: ModelRequest = serde_json::from_str(&json).unwrap();
        assert!(reparsed.prompt_cache_key.is_none());
        assert!(reparsed.cache_write_policy.is_none());
        assert!(reparsed.cache_breakpoints.is_empty());

        // An old payload that predates every cache field still parses.
        let old: ModelRequest = serde_json::from_str(
            r#"{"messages":[{"role":"User","content":"hi"}],"tools":[],"metadata":null}"#,
        )
        .unwrap();
        assert!(old.prompt_cache_key.is_none() && old.messages.len() == 1);

        // Set fields round-trip with their snake_case wire names.
        let mut keyed = plain;
        keyed.prompt_cache_key = Some("domain|task".into());
        keyed.cache_write_policy = Some(CacheWritePolicy::ExplicitOnly);
        keyed.cache_breakpoints = vec![0, 3];
        let keyed_json = serde_json::to_string(&keyed).unwrap();
        assert!(keyed_json.contains(r#""prompt_cache_key":"domain|task""#));
        assert!(keyed_json.contains(r#""cache_write_policy":"explicit_only""#));
        assert!(keyed_json.contains(r#""cache_breakpoints":[0,3]"#));
        let round: ModelRequest = serde_json::from_str(&keyed_json).unwrap();
        assert_eq!(round.prompt_cache_key, keyed.prompt_cache_key);
        assert_eq!(round.cache_write_policy, keyed.cache_write_policy);
        assert_eq!(round.cache_breakpoints, keyed.cache_breakpoints);
    }

    #[test]
    fn empty_zero_usage_is_structurally_empty() {
        let usage = ModelUsage::default();
        assert_eq!(
            completion_validity("", &[], &usage),
            ModelCompletionValidity::StructurallyEmpty
        );
        let billed = ModelUsage {
            input_tokens: Some(12),
            output_tokens: Some(0),
            cached_input_tokens: Some(4),
            cache_write_input_tokens: None,
            attempts: 1,
            retries: 0,
            ..Default::default()
        };
        assert_eq!(
            completion_validity("", &[], &billed),
            ModelCompletionValidity::Meaningful
        );
        assert_eq!(
            completion_validity("ok", &[], &usage),
            ModelCompletionValidity::Meaningful
        );
        assert_eq!(
            completion_validity("", &[tool_call("c1")], &usage),
            ModelCompletionValidity::Meaningful
        );
    }

    #[test]
    fn restored_protocol_tokens_default_zero_and_round_trip() {
        // Older events without the layer keep zero and unchanged accounting.
        let legacy: PromptLayerCosts =
            serde_json::from_str(r#"{"system_tokens":1,"runtime_facts_tokens":1,"task_anchor_tokens":1,"task_progress_tokens":1,"current_focus_tokens":1,"historical_context_tokens":40,"turn_frame_tokens":1,"tool_schema_tokens":1}"#)
                .expect("legacy prompt layers decode");
        assert_eq!(legacy.restored_protocol_tokens, 0);
        assert_eq!(legacy.historical_context_tokens, 40);

        let current = PromptLayerCosts {
            system_tokens: 1,
            runtime_facts_tokens: 1,
            task_anchor_tokens: 1,
            task_progress_tokens: 1,
            current_focus_tokens: 1,
            current_state_tokens: 15,
            historical_context_tokens: 30,
            restored_protocol_tokens: 10,
            turn_frame_tokens: 1,
            tool_schema_tokens: 1,
            tool_catalog_index_tokens: 0,
        };
        let wire = serde_json::to_value(current).unwrap();
        assert_eq!(wire["current_state_tokens"], 15);
        assert_eq!(wire["restored_protocol_tokens"], 10);
        let back: PromptLayerCosts = serde_json::from_value(wire).unwrap();
        assert_eq!(back, current);

        let summed = current.saturating_add(current);
        assert_eq!(summed.historical_context_tokens, 60);
        assert_eq!(summed.restored_protocol_tokens, 20);
    }
    /// CORE-4: the evidence identity of a round derives from the report.
    #[test]
    fn usage_identity_follows_the_provider_report() {
        let full = ModelUsage {
            input_tokens: Some(10),
            output_tokens: Some(2),
            cached_input_tokens: None,
            cache_write_input_tokens: None,
            attempts: 1,
            retries: 0,
            ..Default::default()
        };
        assert_eq!(full.usage_identity(), UsageIdentity::Observed);
        // A missing counter means unknown even when the other side is
        // reported: the bill is incomplete, never fully observed.
        let partial = ModelUsage {
            input_tokens: Some(10),
            output_tokens: None,
            ..full.clone()
        };
        assert_eq!(partial.usage_identity(), UsageIdentity::Unknown);
        let none = ModelUsage::default();
        assert_eq!(none.usage_identity(), UsageIdentity::Unknown);
    }

    /// CORE-4: legacy ModelUsed JSON (pre-identity) decodes with the
    /// honest `unknown` default — old zeros must not read as observed
    /// consumption.
    #[test]
    fn legacy_model_used_events_default_to_unknown_identity() {
        let legacy = r#"{"type":"model_used","input_tokens":900,"output_tokens":30,
            "cached_input_tokens":100,"attempts":1,"retries":0}"#;
        let event: crate::RuntimeEvent = serde_json::from_str(legacy).unwrap();
        let crate::RuntimeEvent::ModelUsed {
            usage_identity,
            usage,
            input_tokens,
            ..
        } = event
        else {
            panic!("wrong variant");
        };
        assert_eq!(usage_identity, UsageIdentity::Unknown);
        assert!(usage.is_none(), "legacy rows carry no typed report");
        assert_eq!(input_tokens, 900);
    }

    /// COST-6 (R2-10): a `ModelUsage` written before the miss field existed
    /// decodes with `cache_miss_input_tokens = None` (not zero), and the
    /// unreported cache buckets stay off the wire so historical bytes stay
    /// byte-stable.
    #[test]
    fn legacy_usage_json_decodes_with_an_unreported_miss_counter() {
        let legacy = r#"{"input_tokens":100,"output_tokens":5,"cached_input_tokens":80}"#;
        let usage: ModelUsage = serde_json::from_str(legacy).unwrap();
        assert_eq!(usage.cached_input_tokens, Some(80));
        assert_eq!(usage.cache_write_input_tokens, None);
        assert_eq!(usage.cache_miss_input_tokens, None);

        let wire = serde_json::to_string(&usage).unwrap();
        assert!(
            !wire.contains("cache_miss_input_tokens"),
            "an unreported miss counter must not appear on the wire: {wire}"
        );
        assert!(
            !wire.contains("cache_write_input_tokens"),
            "an unreported write counter must not appear on the wire: {wire}"
        );

        let full = ModelUsage {
            cache_write_input_tokens: Some(10),
            cache_miss_input_tokens: Some(20),
            ..usage
        };
        let wire = serde_json::to_value(full).unwrap();
        assert_eq!(wire["cache_write_input_tokens"], 10);
        assert_eq!(wire["cache_miss_input_tokens"], 20);
    }
}
