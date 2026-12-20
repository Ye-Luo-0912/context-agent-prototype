//! The model budget: how much of the *pack* window the context engine may
//! spend on the working set for one request.
//!
//! Send and pack are different numbers. The provider window is the send
//! guard (a SWE-bench tool-loop turn must still be transmittable). The
//! engine's working-set cap is the kernel pack budget, min'd against that
//! window so a tiny provider still binds:
//!
//! ```text
//! Send window (declared provider context_window, else kernel budget)
//!         - Output Reserve
//!         = Input budget           (runtime final send guard)
//!
//! Pack window = min(kernel context_budget_tokens, send window)
//! Send-only headroom = Send window - Pack window
//! Turn charge to pack = max(Turn Frame - Send-only headroom, 0)
//!
//! Pack window
//!         - Output Reserve
//!         - System Policy (includes Runtime Facts)
//!         - Runtime Focus Frame (TaskAnchor + TaskProgress + Current Focus)
//!         - Turn charge to pack
//!         - Active Tool Schemas
//!         = Context Frame Budget   (what the engine receives)
//! ```
//!
//! The engine then only sees "you have N tokens" — it never has to
//! understand the model request shape, and every layer is a hard
//! subtraction (the frame budget is the remaining slice, saturated at zero).
//! Append-only baselines may ignore the pack query and grow until the send
//! guard trims them.
//! The final send guard still prices the full turn frame: send-only headroom
//! prevents a duplicate pack charge, never an increase to the Context cap.

use agent_contracts::{
    CAPABILITY_INSPECT, CAPABILITY_LOAD, CAPABILITY_MANAGE, CAPABILITY_SEARCH, CAPABILITY_UNLOAD,
    CONTEXT_MANAGE, TURN_FRAME_KEEP_EXCHANGES, ToolSpec, TurnFrame, TurnFrameStep,
};
use serde::Serialize;

/// Reserve carved out of the context window when the provider does not
/// declare a `max_output_tokens`: the answer must always have room.
pub const DEFAULT_OUTPUT_RESERVE: usize = 1_024;

/// Deterministic cap on the *always-visible* tool schema cost of one model
/// round, applied at surface capture — the single safe point the budget,
/// the prompt and tool-call validation all read from, so pricing is honest
/// and the prompt cannot grow with every loaded capability. Control tools
/// and core builtin tools are never trimmed; optional tools (loaded builtin
/// and capability tools alike) are kept smallest-schema-first until the
/// cap, so the model keeps the widest surface that fits the bound. The
/// runtime's final budget guard stays as the backstop for the fixed layers
/// (system + turn + tools) that still overshoot a small provider window.
pub const MAX_TOOL_SURFACE_TOKENS: usize = 4096;

/// The runtime's own control tools are always visible regardless of what
/// the base catalog reports as loaded: they are how the model discovers
/// and changes the surface itself.
fn is_runtime_control(name: &str) -> bool {
    matches!(
        name,
        CAPABILITY_MANAGE
            | CONTEXT_MANAGE
            | CAPABILITY_SEARCH
            | CAPABILITY_LOAD
            | CAPABILITY_UNLOAD
            | CAPABILITY_INSPECT
    )
}

/// Bound one round's tool surface to [`MAX_TOOL_SURFACE_TOKENS`] schema
/// tokens. Deterministic: protected tools (runtime control + every schema
/// the dispatcher says may not be omitted) stay; the rest are kept in ascending schema
/// cost (name as the tie-break) until the cap, so the widest possible
/// surface survives within the bound. The output keeps the canonical
/// name-sorted order the dispatcher already uses.
pub fn bounded_tool_surface(
    specs: Vec<ToolSpec>,
    protected_tools: &std::collections::HashSet<String>,
) -> Vec<ToolSpec> {
    let mut always = Vec::new();
    let mut optional = Vec::new();
    for spec in specs {
        if protected_tools.contains(&spec.name) || is_runtime_control(&spec.name) {
            always.push(spec);
        } else {
            optional.push(spec);
        }
    }
    // Cheapest schemas first: under a token cap the model keeps the most
    // tools visible (a dozen small tools beat one huge one), deterministically.
    optional.sort_by(|a, b| {
        approx_layer_tokens(a)
            .cmp(&approx_layer_tokens(b))
            .then_with(|| a.name.cmp(&b.name))
    });
    let mut budget = MAX_TOOL_SURFACE_TOKENS.saturating_sub(approx_layer_tokens(&always));
    for spec in optional {
        let cost = approx_layer_tokens(&spec);
        if cost > budget {
            break;
        }
        always.push(spec);
        budget -= cost;
    }
    always.sort_by(|a, b| a.name.cmp(&b.name));
    always
}

/// Remove the largest schema that the dispatcher explicitly classifies as
/// optional for this model round. This is deliberately a mutation of the
/// caller-owned snapshot only: catalog lifecycle and generation are outside
/// the function and therefore cannot be changed by provider token pressure.
#[cfg(test)]
pub(crate) fn omit_largest_optional_tool(
    specs: &mut Vec<ToolSpec>,
    may_omit: impl Fn(&str) -> bool,
) -> Option<ToolSpec> {
    let index = specs
        .iter()
        .enumerate()
        .filter(|(_, spec)| may_omit(&spec.name))
        .max_by(|(_, left), (_, right)| {
            approx_layer_tokens(*left)
                .cmp(&approx_layer_tokens(*right))
                .then_with(|| left.name.cmp(&right.name))
        })
        .map(|(index, _)| index)?;
    Some(specs.remove(index))
}

/// 发送侧窗口：已声明的 provider 窗口，否则回退到内核 pack budget。
/// `None` 时发送与打包共用内核值，保持未声明窗口的旧行为。
pub fn provider_send_window(provider_window: Option<usize>, kernel_budget: usize) -> usize {
    provider_window.unwrap_or(kernel_budget)
}

/// 引擎工作集窗口：不超过内核 pack cap，也不超过 provider 窗口。
/// 大窗口不能把 C 的 working set 撑到整段 send；小窗口仍能收紧 pack。
pub fn engine_pack_window(provider_window: Option<usize>, kernel_budget: usize) -> usize {
    match provider_window {
        Some(window) => kernel_budget.min(window),
        None => kernel_budget,
    }
}

/// One request's budget breakdown. `context_frame_budget` is what gets handed
/// to `ContextQuery::budget_tokens`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelBudget {
    pub context_window: usize,
    pub output_reserve: usize,
    pub system_policy_tokens: usize,
    pub runtime_focus_frame_tokens: usize,
    pub turn_frame_tokens: usize,
    pub active_tools_tokens: usize,
    pub context_frame_budget: usize,
}

impl ModelBudget {
    pub fn compute(
        context_window: usize,
        output_reserve: usize,
        system_policy_tokens: usize,
        runtime_focus_frame_tokens: usize,
        turn_frame_tokens: usize,
        active_tools_tokens: usize,
    ) -> Self {
        let context_frame_budget = context_window
            .saturating_sub(output_reserve)
            .saturating_sub(system_policy_tokens)
            .saturating_sub(runtime_focus_frame_tokens)
            .saturating_sub(turn_frame_tokens)
            .saturating_sub(active_tools_tokens);
        Self {
            context_window,
            output_reserve,
            system_policy_tokens,
            runtime_focus_frame_tokens,
            turn_frame_tokens,
            active_tools_tokens,
            context_frame_budget,
        }
    }
}

/// Token estimate for one serialized request layer (turn frame, tool
/// schemas): the JSON wire form is what the provider actually ingests, so it
/// is the honest measure of that layer's cost.
pub fn approx_layer_tokens(layer: &impl Serialize) -> usize {
    agent_contracts::tokens::approx_json_tokens(layer).unwrap_or(usize::MAX)
}

/// Public text and schemas keep the common byte estimator. A completed
/// provider's ciphertext carrier uses its reported output-token planning
/// estimate with a public-framing floor; unknown carriers price full bytes.
/// Ledger admission still reserves request bytes and settles actual usage.
pub fn model_message_tokens(messages: &[agent_contracts::ModelMessage]) -> usize {
    agent_contracts::model_messages_prompt_tokens(messages)
}

#[cfg(test)]
mod continuation_budget_tests {
    use super::*;
    #[test]
    fn ciphertext_planning_does_not_discount_public_arguments_and_unknown_prices_bytes() {
        let mut state = agent_contracts::ModelResponseState {
            protocol: "openai.responses.v1".into(),
            provider_key: "fixture".into(),
            items: vec![
                serde_json::json!({"type":"reasoning","encrypted_content":"x".repeat(405764),"summary":[]}),
            ],
            estimated_input_tokens: Some(26472),
            phase: None,
            omitted_reason: None,
        };
        let mut message = agent_contracts::ModelMessage::assistant("public");
        message.response_state = Some(state.clone());
        assert!(model_message_tokens(&[message.clone()]) < 30000);
        state.items.push(serde_json::json!({"type":"function_call","call_id":"call","name":"fixture","arguments":"y".repeat(120000)}));
        state.estimated_input_tokens = Some(1);
        assert!(state.prompt_tokens() > 30000);
        message
            .response_state
            .as_mut()
            .unwrap()
            .estimated_input_tokens = None;
        assert_eq!(
            model_message_tokens(&[message.clone()]),
            approx_layer_tokens(&[message])
        );
    }
}

/// Keep complete protocol exchanges while the provider's send window has
/// room beyond the Context pack window. This never borrows the Context
/// engine's existing allocation or changes the full audit frame.
pub fn retained_turn_exchanges(frame: &TurnFrame, send_only_headroom: usize) -> usize {
    let floor = TURN_FRAME_KEEP_EXCHANGES;
    if send_only_headroom == 0 {
        return floor;
    }
    let total = frame
        .steps
        .iter()
        .filter(|step| matches!(step, TurnFrameStep::AssistantToolCalls { .. }))
        .count();
    let baseline = model_message_tokens(&frame.checkpointed_messages(floor));
    let limit = baseline.saturating_add(send_only_headroom);
    let mut keep = floor;
    let mut index = None;
    let mut attempted_index = false;
    while keep < total {
        // Small windows stay cheap. Build once only after several candidates
        // fit, and never assume costs are monotone for binary search.
        if !attempted_index && keep >= floor + 8 && total.saturating_sub(keep) >= 8 {
            attempted_index = true;
            index = agent_contracts::TurnFrameBudgetIndex::new(frame);
        }
        let candidate = keep + 1;
        let cost = index
            .as_ref()
            .and_then(|index| index.token_cost(candidate))
            .unwrap_or_else(|| model_message_tokens(&frame.checkpointed_messages(candidate)));
        if cost > limit {
            break;
        }
        keep = candidate;
    }
    keep
}

/// Reserve optional exchange slots for append-only growth in the protocol-first
/// layout. Small windows retain the four-exchange segment; larger windows use
/// about one quarter of their optional capacity, capped at sixteen exchanges.
/// This uses only the already affordable send headroom:
/// the latest six exchanges, Context allocation and final send guard retain
/// their existing rules. Other layouts and opaque continuation keep the greedy
/// projection. No mutable cache state or provider-specific capability is needed.
pub fn retained_turn_exchanges_for_layout(
    frame: &TurnFrame,
    send_only_headroom: usize,
    layout: agent_contracts::PromptLayout,
) -> usize {
    let affordable = retained_turn_exchanges(frame, send_only_headroom);
    let keep = segmented_turn_exchanges_with_cap(frame, affordable, layout);
    if keep == affordable {
        return keep;
    }
    // Receipt notes and exact-read projections need not have monotone costs.
    // Price the actual candidate instead of assuming fewer groups cost less.
    let limit = model_message_tokens(&frame.checkpointed_messages(TURN_FRAME_KEEP_EXCHANGES))
        .saturating_add(send_only_headroom);
    if model_message_tokens(&frame.checkpointed_messages(keep)) <= limit {
        keep
    } else {
        affordable
    }
}

/// Try to keep the start of the current four-exchange segment when there
/// is spare space after Context has selected its bodies. No retained
/// exchange is removed. Opaque continuation keeps its original projection.
pub(crate) fn extend_protocol_segment(
    frame: &TurnFrame,
    keep: usize,
    layout: agent_contracts::PromptLayout,
) -> Option<usize> {
    if !layout.protocol_first()
        || keep < TURN_FRAME_KEEP_EXCHANGES
        || frame.steps.iter().any(|step| matches!(step,
            TurnFrameStep::AssistantToolCalls { response_state: Some(state), .. } if !state.items.is_empty()))
    {
        return None;
    }
    let exchanges = frame
        .steps
        .iter()
        .filter(|step| matches!(step, TurnFrameStep::AssistantToolCalls { .. }))
        .count();
    let extra = exchanges.saturating_sub(keep) % 4;
    (extra > 0).then_some(keep + extra)
}

/// Align an already established retention cap. This proposes a projection,
/// not a budget decision: callers must price it in their actual envelope.
/// The fixed-request guard can tighten the initial headroom cap, so it must
/// retain segmentation at that later boundary as well.
fn has_opaque_response_state(state: &agent_contracts::ModelResponseState) -> bool {
    state.items.iter().any(|item| {
        !matches!(item["type"].as_str(), Some("message" | "function_call"))
            || item.get("encrypted").is_some()
            || item.get("encrypted_content").is_some()
    })
}

pub(crate) fn segmented_turn_exchanges_with_cap(
    frame: &TurnFrame,
    affordable: usize,
    layout: agent_contracts::PromptLayout,
) -> usize {
    let floor = TURN_FRAME_KEEP_EXCHANGES;
    if !layout.protocol_first()
        || affordable <= floor
        || frame.steps.iter().any(|step| {
            matches!(step,
            TurnFrameStep::AssistantToolCalls { response_state: Some(state), .. }
                if has_opaque_response_state(state))
        })
    {
        return affordable;
    }
    let total = frame
        .steps
        .iter()
        .filter(|step| matches!(step, TurnFrameStep::AssistantToolCalls { .. }))
        .count();
    if affordable >= total {
        return affordable;
    }
    let optional_capacity = affordable - floor + 1;
    let segment = optional_capacity
        .div_ceil(4)
        .clamp(4, 16)
        .min(optional_capacity);
    let omitted = total - affordable;
    let extra = (segment - omitted % segment) % segment;
    total
        .saturating_sub(omitted.saturating_add(extra))
        .max(floor)
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::ModelMessage;

    #[test]
    fn serialization_failure_is_not_free_input_capacity() {
        struct Broken;
        impl serde::Serialize for Broken {
            fn serialize<S: serde::Serializer>(&self, _serializer: S) -> Result<S::Ok, S::Error> {
                Err(serde::ser::Error::custom(
                    "injected budget serialization failure",
                ))
            }
        }
        let cost = approx_layer_tokens(&Broken);
        assert_eq!(cost, usize::MAX);
        assert_eq!(
            ModelBudget::compute(8192, 512, 0, 0, 0, cost).context_frame_budget,
            0
        );
    }

    fn linear_retention(frame: &TurnFrame, headroom: usize) -> usize {
        if headroom == 0 {
            return TURN_FRAME_KEEP_EXCHANGES;
        }
        let total = frame
            .steps
            .iter()
            .filter(|step| matches!(step, TurnFrameStep::AssistantToolCalls { .. }))
            .count();
        let limit = model_message_tokens(&frame.checkpointed_messages(TURN_FRAME_KEEP_EXCHANGES))
            .saturating_add(headroom);
        let mut keep = TURN_FRAME_KEEP_EXCHANGES;
        while keep < total {
            if model_message_tokens(&frame.checkpointed_messages(keep + 1)) > limit {
                break;
            }
            keep += 1;
        }
        keep
    }

    #[test]
    fn indexed_selection_matches_linear_first_failure_for_long_histories() {
        for variable in [false, true] {
            for groups in [24, 48, 96] {
                let frame = history(groups, variable);
                for headroom in [100, 1200, 8192, 100000] {
                    assert_eq!(
                        retained_turn_exchanges(&frame, headroom),
                        linear_retention(&frame, headroom)
                    );
                }
            }
        }
    }

    #[test]
    fn indexed_selection_does_not_binary_search_past_a_nonmonotone_receipt_boundary() {
        let mut frame = TurnFrame::new("work");
        for _ in 0..22 {
            frame.push_model_response(String::new(), Vec::new(), None);
        }
        let baseline = model_message_tokens(&frame.checkpointed_messages(6));
        let limit = model_message_tokens(&frame.checkpointed_messages(14));
        assert!(model_message_tokens(&frame.checkpointed_messages(15)) > limit);
        assert!(model_message_tokens(&frame.checkpointed_messages(22)) <= limit);
        assert_eq!(retained_turn_exchanges(&frame, limit - baseline), 14);
        assert_eq!(
            retained_turn_exchanges(&frame, limit - baseline),
            linear_retention(&frame, limit - baseline)
        );
    }

    fn history(groups: usize, variable: bool) -> TurnFrame {
        let mut frame = TurnFrame::new("preserve latest observations and current instructions");
        for index in 0..groups {
            let id = format!("read-{index:03}");
            frame.push_tool_calls(vec![agent_contracts::ToolCall {
                id: id.clone(),
                name: "fixture.read".into(),
                arguments: serde_json::json!({"index":index}),
            }]);
            frame.push_tool_result(
                agent_contracts::ToolOutput {
                    call_id: id,
                    tool_name: "fixture.read".into(),
                    ok: true,
                    summary: "read".into(),
                    model_content: format!(
                        "value-{index:03}: {}",
                        "evidence ".repeat(if variable { 40 + index % 5 * 60 } else { 140 })
                    ),
                    artifact_ref: None,
                    metadata: serde_json::json!({}),
                },
                None,
                agent_contracts::ToolExecutionFacts::empty(),
            );
        }
        frame
    }

    #[test]
    fn segmented_history_preserves_complete_recent_groups_and_original_headroom() {
        use agent_contracts::PromptLayout;
        for variable in [false, true] {
            for groups in 0..40 {
                let frame = history(groups, variable);
                let original = serde_json::to_vec(&frame).unwrap();
                for headroom in [0, 100, 500, 1200, 2500, 8192] {
                    let greedy = retained_turn_exchanges(&frame, headroom);
                    let keep = retained_turn_exchanges_for_layout(
                        &frame,
                        headroom,
                        PromptLayout::ProtocolBeforeContext,
                    );
                    assert!((TURN_FRAME_KEEP_EXCHANGES..=greedy).contains(&keep));
                    let baseline = model_message_tokens(
                        &frame.checkpointed_messages(TURN_FRAME_KEEP_EXCHANGES),
                    );
                    assert!(
                        model_message_tokens(&frame.checkpointed_messages(keep))
                            <= baseline + headroom
                    );
                    let (tail, checkpoint) = frame.checkpoint(keep);
                    assert_eq!(checkpoint.compacted_exchanges, groups.saturating_sub(keep));
                    assert_eq!(tail.steps.len(), groups.min(keep) * 2);
                    for group in groups.saturating_sub(6)..groups {
                        assert!(
                            tail.messages()
                                .iter()
                                .any(|message| message.tool_call_id.as_deref()
                                    == Some(format!("read-{group:03}").as_str()))
                        );
                    }
                    assert_eq!(serde_json::to_vec(&frame).unwrap(), original);
                    for layout in [PromptLayout::Legacy, PromptLayout::CurrentStateLast] {
                        assert_eq!(
                            retained_turn_exchanges_for_layout(&frame, headroom, layout),
                            greedy
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn segmented_history_reduces_boundary_changes_when_capacity_is_saturated() {
        use agent_contracts::PromptLayout;
        let mut boundaries = [Vec::new(), Vec::new()];
        let mut costs = [0usize; 2];
        for groups in 9..=24 {
            let frame = history(groups, false);
            for (arm, keep) in [
                retained_turn_exchanges(&frame, 1200),
                retained_turn_exchanges_for_layout(
                    &frame,
                    1200,
                    PromptLayout::ProtocolBeforeContext,
                ),
            ]
            .into_iter()
            .enumerate()
            {
                boundaries[arm].push(groups.saturating_sub(keep));
                costs[arm] += model_message_tokens(&frame.checkpointed_messages(keep));
            }
        }
        let changes =
            |values: &[usize]| values.windows(2).filter(|pair| pair[0] != pair[1]).count();
        assert!(
            changes(&boundaries[1]) < changes(&boundaries[0]),
            "{boundaries:?}"
        );
        assert!(costs[1] < costs[0], "{costs:?}");
    }

    #[test]
    fn long_history_amortizes_prefix_rotation_without_borrowing_context_capacity() {
        use agent_contracts::PromptLayout;
        let mut first_calls = Vec::new();
        for groups in 80..144 {
            let frame = history(groups, false);
            let keep = retained_turn_exchanges_for_layout(
                &frame,
                16_000,
                PromptLayout::ProtocolBeforeContext,
            );
            let wire = frame.checkpointed_messages(keep);
            let first = wire
                .iter()
                .find_map(|message| message.tool_calls.first())
                .unwrap();
            first_calls.push(first.id.clone());
            let floor = frame.checkpointed_messages(TURN_FRAME_KEEP_EXCHANGES);
            assert!(model_message_tokens(&wire) <= model_message_tokens(&floor) + 16_000);
            for group in groups - TURN_FRAME_KEEP_EXCHANGES..groups {
                assert!(wire.iter().any(|message| message.tool_call_id.as_deref()
                    == Some(format!("read-{group:03}").as_str())));
            }
        }
        let rotations = first_calls
            .windows(2)
            .filter(|pair| pair[0] != pair[1])
            .count();
        eprintln!(
            "long_history rounds=64 prefix_rotations={rotations} latest_groups=6 headroom=16000"
        );
        assert!(
            rotations <= 11,
            "a 64-round saturated history should rotate its reusable protocol prefix at most 11 times; actual={rotations}"
        );
    }

    #[test]
    fn segmented_history_keeps_opaque_continuation_on_existing_projection() {
        let mut frame = history(18, false);
        if let TurnFrameStep::AssistantToolCalls { response_state, .. } = &mut frame.steps[32] {
            *response_state = Some(agent_contracts::ModelResponseState {
                protocol: "opaque-fixture".into(),
                provider_key: "scope".into(),
                items: vec![serde_json::json!({"encrypted":"opaque"})],
                estimated_input_tokens: None,
                phase: None,
                omitted_reason: None,
            });
        }
        assert_eq!(
            retained_turn_exchanges_for_layout(
                &frame,
                1200,
                agent_contracts::PromptLayout::ProtocolBeforeContext
            ),
            retained_turn_exchanges(&frame, 1200)
        );
    }

    #[test]
    fn segmented_history_applies_to_public_responses_replay_items() {
        use agent_contracts::PromptLayout;
        let mut boundaries = [Vec::new(), Vec::new()];
        for groups in 9..=24 {
            let mut frame = history(groups, false);
            for (index, step) in frame.steps.iter_mut().enumerate() {
                if let TurnFrameStep::AssistantToolCalls {
                    calls,
                    response_state,
                    ..
                } = step
                {
                    *response_state = Some(agent_contracts::ModelResponseState {
                        protocol: "openai.responses.v1".into(),
                        provider_key: "scope".into(),
                        items: vec![
                            serde_json::json!({
                                "id": format!("msg-{index}"),
                                "type": "message",
                                "role": "assistant",
                                "phase": "commentary",
                                "content": [{"type": "output_text", "text": "reading"}]
                            }),
                            serde_json::json!({
                                "id": format!("fc-{index}"),
                                "type": "function_call",
                                "call_id": calls[0].id,
                                "name": "fixture_read",
                                "arguments": calls[0].arguments.to_string(),
                            }),
                        ],
                        estimated_input_tokens: None,
                        phase: Some("commentary".into()),
                        omitted_reason: None,
                    });
                }
            }
            for (arm, keep) in [
                retained_turn_exchanges(&frame, 1200),
                retained_turn_exchanges_for_layout(
                    &frame,
                    1200,
                    PromptLayout::ProtocolBeforeContext,
                ),
            ]
            .into_iter()
            .enumerate()
            {
                boundaries[arm].push(groups.saturating_sub(keep));
            }
        }
        let changes =
            |values: &[usize]| values.windows(2).filter(|pair| pair[0] != pair[1]).count();
        assert!(
            changes(&boundaries[1]) < changes(&boundaries[0]),
            "public Responses replay should retain segmented append-only prefix stability: {boundaries:?}"
        );
    }

    #[test]
    fn spare_send_window_keeps_more_complete_exchanges_without_spending_context_budget() {
        let mut frame = TurnFrame::new("work on several files");
        for index in 0..12 {
            let id = format!("call-{index}");
            frame.push_tool_calls(vec![agent_contracts::ToolCall {
                id: id.clone(),
                name: "fs.read".into(),
                arguments: serde_json::json!({"path": format!("api/module-{index}.py")}),
            }]);
            frame.push_tool_result(
                agent_contracts::ToolOutput {
                    call_id: id,
                    tool_name: "fs.read".into(),
                    ok: true,
                    summary: "read".into(),
                    model_content: format!("small source {index}"),
                    artifact_ref: None,
                    metadata: serde_json::json!({}),
                },
                None,
                agent_contracts::ToolExecutionFacts::empty(),
            );
        }
        assert_eq!(retained_turn_exchanges(&frame, 0), 6);
        assert_eq!(retained_turn_exchanges(&frame, 8192), 12);
        let (wire, checkpoint) = frame.checkpoint(retained_turn_exchanges(&frame, 8192));
        assert_eq!(wire.steps.len(), frame.steps.len());
        assert_eq!(checkpoint.compacted_exchanges, 0);
        assert_eq!(frame.steps.len(), 24, "audit history remains intact");

        frame.push_tool_calls(vec![agent_contracts::ToolCall {
            id: "large".into(),
            name: "fs.read".into(),
            arguments: serde_json::json!({"path":"api/large.py"}),
        }]);
        frame.push_tool_result(
            agent_contracts::ToolOutput {
                call_id: "large".into(),
                tool_name: "fs.read".into(),
                ok: true,
                summary: "large read".into(),
                model_content: "x".repeat(12000),
                artifact_ref: None,
                metadata: serde_json::json!({}),
            },
            None,
            agent_contracts::ToolExecutionFacts::empty(),
        );
        // Put the large result immediately before the six most recent
        // exchanges: it is the first optional group the selector considers.
        let result = frame.steps.pop().unwrap();
        let call = frame.steps.pop().unwrap();
        frame.steps.splice(12..12, [call, result]);
        let limited = retained_turn_exchanges(&frame, 200);
        assert_eq!(limited, 6, "one large body cannot overrun a small headroom");
    }

    #[test]
    fn budget_subtracts_every_layer_from_the_window() {
        let budget = ModelBudget::compute(30_000, 2_000, 1_500, 400, 800, 300);
        assert_eq!(
            budget.context_frame_budget,
            30_000 - 2_000 - 1_500 - 400 - 800 - 300
        );
        assert_eq!(budget.context_window, 30_000);
    }

    #[test]
    fn budget_saturates_at_zero() {
        let budget = ModelBudget::compute(1_000, 2_000, 1_500, 400, 800, 300);
        assert_eq!(budget.context_frame_budget, 0);
    }

    #[test]
    fn layer_tokens_follow_the_wire_form() {
        let messages = vec![
            ModelMessage::user("hello world"),
            ModelMessage::tool_result("c1", "fs.read", "one two three"),
        ];
        let estimated = approx_layer_tokens(&messages);
        assert!(estimated > 0, "a non-empty layer must cost something");
    }

    #[test]
    fn empty_layer_costs_at_most_the_wire_overhead() {
        let messages: Vec<ModelMessage> = Vec::new();
        // `[]` serializes to two bytes; the estimator rounds up to one token.
        assert!(approx_layer_tokens(&messages) <= 1);
    }

    #[test]
    fn surface_bound_never_trims_core_or_control_tools() {
        use agent_contracts::{ToolRisk, ToolSemanticRole, ToolSpec};
        use serde_json::json;

        let core: std::collections::HashSet<String> =
            ["fs.read".into(), "context.manage".into()].into();
        let mut specs = vec![
            ToolSpec {
                name: "fs.read".into(),
                description: "read a file".into(),
                input_schema: json!({"type": "object"}),
                risk: ToolRisk::ReadOnly,
                output_budget: None,
                roles: vec![ToolSemanticRole::ReadResource],
            },
            ToolSpec {
                name: CONTEXT_MANAGE.into(),
                description: "runtime control".into(),
                input_schema: json!({"type": "object"}),
                risk: ToolRisk::ReadOnly,
                output_budget: None,
                roles: vec![ToolSemanticRole::Search],
            },
        ];
        // A wall of optional tools far above the cap.
        for i in 0..100 {
            specs.push(ToolSpec {
                name: format!("cap.ext.tool_{i:02}"),
                description: "x".repeat(200),
                input_schema: json!({"type": "object", "properties": {"p": {"type": "string"}}}),
                risk: ToolRisk::ReadOnly,
                output_budget: None,
                roles: Vec::new(),
            });
        }
        let bounded = bounded_tool_surface(specs, &core);
        assert!(
            bounded.iter().any(|s| s.name == "fs.read"),
            "core tools are never trimmed"
        );
        assert!(
            bounded.iter().any(|s| s.name == CONTEXT_MANAGE),
            "control tools are never trimmed"
        );
        let total = bounded.iter().map(approx_layer_tokens).sum::<usize>();
        assert!(
            total <= MAX_TOOL_SURFACE_TOKENS,
            "the bounded surface stays under the cap: {total}"
        );
        assert!(bounded.len() < 102, "the optional wall was trimmed");
    }

    #[test]
    fn surface_bound_is_deterministic_and_smallest_first() {
        use agent_contracts::{ToolRisk, ToolSpec};
        use serde_json::json;

        let core = std::collections::HashSet::new();
        let make = |name: &str, schema: serde_json::Value| ToolSpec {
            name: name.into(),
            description: "d".into(),
            input_schema: schema,
            risk: ToolRisk::ReadOnly,
            output_budget: None,
            roles: Vec::new(),
        };
        // A big-schema tool and many small ones: smallest-schema-first keeps
        // the most tools visible under the cap, and the result is stable.
        let mut specs = vec![
            make(
                "z.big",
                json!({"type": "object", "properties": {"p": {"type": "string", "description": "x".repeat(20_000)}}}),
            ),
            make("a.small", json!({"type": "object"})),
            make("b.small", json!({"type": "object"})),
        ];
        specs.sort_by(|a, b| a.name.cmp(&b.name));
        let first = bounded_tool_surface(specs.clone(), &core);
        let second = bounded_tool_surface(specs, &core);
        let names = |v: &[ToolSpec]| v.iter().map(|s| s.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&first), names(&second), "the policy is deterministic");
        assert!(
            first.iter().any(|s| s.name == "a.small"),
            "the smallest tool survives"
        );
        assert!(
            first.iter().all(|s| s.name != "z.big"),
            "the huge schema is trimmed first"
        );
        let names: Vec<&str> = first.iter().map(|s| s.name.as_str()).collect();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted, "the surface keeps its canonical order");
    }

    #[test]
    fn final_guard_omits_only_the_largest_explicit_optional_schema() {
        use agent_contracts::{ToolRisk, ToolSpec};
        use serde_json::json;

        let make = |name: &str, description: &str| ToolSpec {
            name: name.into(),
            description: description.into(),
            input_schema: json!({"type": "object"}),
            risk: ToolRisk::ReadOnly,
            output_budget: None,
            roles: Vec::new(),
        };
        let mut specs = vec![
            make("core.read", "mandatory"),
            make("optional.small", "small"),
            make("optional.large", &"x".repeat(2_000)),
        ];

        let omitted = omit_largest_optional_tool(&mut specs, |name| name.starts_with("optional."))
            .expect("one optional schema must be omitted");

        assert_eq!(omitted.name, "optional.large");
        assert!(specs.iter().any(|spec| spec.name == "core.read"));
        assert!(specs.iter().any(|spec| spec.name == "optional.small"));
        assert!(specs.iter().all(|spec| spec.name != "optional.large"));
    }

    #[test]
    fn final_guard_cannot_omit_mandatory_schemas() {
        use agent_contracts::{ToolRisk, ToolSpec};
        use serde_json::json;

        let mut specs = vec![ToolSpec {
            name: "core.read".into(),
            description: "mandatory".into(),
            input_schema: json!({"type": "object"}),
            risk: ToolRisk::ReadOnly,
            output_budget: None,
            roles: Vec::new(),
        }];
        assert!(omit_largest_optional_tool(&mut specs, |_| false).is_none());
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].name, "core.read");
    }

    #[test]
    fn pack_window_is_kernel_cap_min_provider() {
        assert_eq!(engine_pack_window(None, 24_000), 24_000);
        assert_eq!(engine_pack_window(Some(128_000), 24_000), 24_000);
        assert_eq!(engine_pack_window(Some(1_000), 24_000), 1_000);
        assert_eq!(provider_send_window(None, 24_000), 24_000);
        assert_eq!(provider_send_window(Some(128_000), 24_000), 128_000);
        assert_eq!(provider_send_window(Some(1_000), 24_000), 1_000);
    }
}
