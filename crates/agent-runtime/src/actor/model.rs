use super::*;

use crate::task::COMPLETION_REPAIR_VIEW_CHARS;
use agent_contracts::ModelMessage;

mod background_reads;
mod continuation;
mod decision_sources;
mod project_basis;
mod reply_evidence;
mod resume_notes;
mod search_continuity;
mod search_scope;
mod suite_sequence;
pub(super) use decision_sources::decision_records;

pub(super) use reply_evidence::{
    ReplyEvidence, continuation_file_paths, opts_out_of_source_refresh,
};

#[cfg(test)]
#[path = "note_projection_tests.rs"]
mod note_projection_tests;

/// A local return value, consumed immediately by the same actor. Drop the
/// packing future before polling a checkpoint, a refusal or an isolated
/// review. Boxing that future alone does not release its active poll frame.
enum AfterMaterialization {
    Done,
    PreparationFailed(&'static str, AgentError),
    Abort,
    Refused(RuntimeFailureClass),
    Stop(agent_contracts::AutonomousStopReason),
    Review(Box<super::evidence_review::ReviewPacket>),
}

struct DeferredTaskNotes {
    message: ModelMessage,
    revisions: Vec<crate::prompt::ProjectedNoteRevision>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct SuiteReplyBasis {
    call_id: String,
    source_digest: ContentDigest,
    source_scope: agent_contracts::VerificationSourceScope,
    prerequisite: Option<(String, ContentDigest)>,
}

impl SuiteReplyBasis {
    pub(super) fn source_scope(&self) -> agent_contracts::VerificationSourceScope {
        self.source_scope
    }
}

pub(super) struct AccountedModelDispatch {
    pub input: ModelInput,
    pub metadata: serde_json::Value,
    pub operation_id: OperationId,
    pub turn_id: TurnId,
    pub generation: u64,
    pub cancel: CancellationToken,
    pub context_ack: Option<ContextConsumptionAck>,
    pub isolated: Option<IsolatedModel>,
}

#[derive(Clone, Copy)]
pub(super) enum IsolatedModel {
    EvidenceReview(u32),
    ReadOnlyResearch(u32),
}

impl IsolatedModel {
    pub(super) fn lane(self) -> &'static str {
        match self {
            Self::EvidenceReview(_) => "evidence-review",
            Self::ReadOnlyResearch(_) => "read-only-research",
        }
    }

    fn output_cap(self) -> u32 {
        match self {
            Self::EvidenceReview(cap) | Self::ReadOnlyResearch(cap) => cap,
        }
    }

    fn time_limit_error(self) -> AgentError {
        let message = match self {
            Self::EvidenceReview(_) => "independent evidence review exceeded its time budget",
            Self::ReadOnlyResearch(_) => "read-only research exceeded its time budget",
        };
        AgentError::InvalidRequest(message.into())
    }
}

#[cfg(test)]
#[path = "final_pack_body_tests.rs"]
mod final_pack_body_tests;

fn related_foreground_resources(
    progress: Option<&TaskProgressView>,
    fallback: Vec<ResourceKey>,
) -> Vec<ResourceKey> {
    let mut sources = progress
        .map(|view| view.related_sources.clone())
        .unwrap_or_default();
    for source in fallback {
        if !sources.iter().any(|old| old.path == source.path) {
            sources.push(source);
        }
    }
    sources.truncate(agent_contracts::MAX_FOREGROUND_RESOURCES);
    sources
}

fn is_required_context_body(materialized: &MaterializedContext, item: &MaterializedItem) -> bool {
    item.retention == ContextRetention::Pinned
        || materialized.required_item_ids.contains(&item.item_id)
}

/// Keep foreground and required evidence. Hide unrelated optional file
/// background on the decision immediately following a scoped source refresh.
fn focus_context_on_refreshed_reply(directive: &str, materialized: &mut MaterializedContext) {
    let related = |path: &str| agent_contracts::path_exactly_in_directive(directive, path);
    let mut omitted = HashSet::new();
    materialized.items.retain(|item| {
        if item.retention == ContextRetention::Pinned
            || materialized.required_item_ids.contains(&item.item_id)
            || item.file_path.as_deref().is_none_or(related)
        {
            return true;
        }
        omitted.insert(item.item_id);
        false
    });
    let mut removed_tokens = 0;
    materialized.selected.retain(|row| {
        if omitted.contains(&row.item_id)
            && !materialized
                .foreground
                .iter()
                .any(|item| item.item_id == row.item_id)
        {
            removed_tokens += row.approx_tokens;
            false
        } else {
            true
        }
    });
    materialized.approx_tokens = materialized.approx_tokens.saturating_sub(removed_tokens);
    materialized.external = agent_contracts::ContextMapView::new(
        materialized
            .external
            .iter()
            .filter(|entry| {
                entry.retention == ContextRetention::Pinned
                    || materialized.required_item_ids.contains(&entry.item_id)
                    || entry.file_path.as_deref().is_none_or(related)
            })
            .cloned()
            .collect(),
    );
}

fn selected_body_tokens(materialized: &MaterializedContext, item: &MaterializedItem) -> usize {
    materialized
        .selected
        .iter()
        .find(|selection| selection.item_id == item.item_id)
        .map_or_else(
            || approx_tokens(&item.content),
            |selection| selection.approx_tokens,
        )
}

/// T1 (R1): one trim candidate of the final packing layer. The view spans
/// every droppable partition — selected working-set bodies, foreground
/// bodies and omitable optional schemas — so required-vs-optional priority
/// is decided once against the whole frame instead of by whichever
/// partition a sequential loop happened to be draining.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FinalPackPartition {
    SelectedBody,
    ForegroundBody,
    OptionalSchema,
}

struct FinalPackCandidate {
    partition: FinalPackPartition,
    /// Index inside the source partition (`items` / `foreground`). The
    /// schema partition keeps its plan-owned omission order, so its index
    /// is always 0.
    index: usize,
    /// Identity of the candidate (item id or tool name), for diagnostics.
    #[allow(dead_code)]
    identity: String,
    required: bool,
    approx_size: usize,
}

/// Drop priority, compared with `max`: optional content anywhere before
/// required content; within the same class the partition rank keeps the
/// historical order (selected bodies, then foreground bodies, then optional
/// schemas), and the largest estimated content goes first. Ties fall back
/// to the later index, matching the previous per-list `max_by_key`
/// behaviour.
fn final_pack_candidate_key(candidate: &FinalPackCandidate) -> (u8, u8, usize, usize) {
    let rank = match candidate.partition {
        FinalPackPartition::SelectedBody => 0,
        FinalPackPartition::ForegroundBody => 1,
        FinalPackPartition::OptionalSchema => 2,
    };
    (
        u8::from(!candidate.required),
        u8::MAX - rank,
        candidate.approx_size,
        candidate.index,
    )
}

/// A soft reservation for the requested maintenance controls may only
/// displace optional prior assistant messages. User inputs, task notes,
/// observations, foreground items and schemas are never candidates here.
fn list_history_candidate(
    context: &MaterializedContext,
    is_required: impl Fn(&MaterializedItem) -> bool,
) -> Option<FinalPackCandidate> {
    context
        .items
        .iter()
        .enumerate()
        .filter(|(_, item)| {
            item.kind == agent_contracts::ContextKind::AssistantMessage
                && item.file_path.is_none()
                && !is_required_context_body(context, item)
                && !is_required(item)
        })
        .map(|(index, item)| FinalPackCandidate {
            partition: FinalPackPartition::SelectedBody,
            index,
            identity: item.item_id.to_string(),
            required: false,
            approx_size: selected_body_tokens(context, item),
        })
        .max_by_key(final_pack_candidate_key)
}

/// The next drop of the unified final-pack view. `optional_schema_candidate`
/// is the plan's own peek at what `omit_largest_for_provider_budget` would
/// remove (never a mandatory schema); bodies come from the materialized
/// frame. Returns `None` only when nothing droppable remains, after which a
/// still-overshooting request is refused, never sent.
fn largest_final_pack_candidate(
    materialized: &MaterializedContext,
    optional_schema_candidate: Option<(String, usize)>,
    request_body_windows: &[agent_contracts::FileBodyWindow],
) -> Option<FinalPackCandidate> {
    let mut best: Option<FinalPackCandidate> = None;
    let consider = |candidate: FinalPackCandidate, best: &mut Option<FinalPackCandidate>| {
        let better = best.as_ref().is_none_or(|current| {
            final_pack_candidate_key(&candidate) > final_pack_candidate_key(current)
        });
        if better {
            *best = Some(candidate);
        }
    };
    for (index, item) in materialized.items.iter().enumerate() {
        consider(
            FinalPackCandidate {
                partition: FinalPackPartition::SelectedBody,
                index,
                identity: item.item_id.to_string(),
                required: is_required_context_body(materialized, item)
                    && !crate::prompt::omit_selected_file_body(item, request_body_windows),
                approx_size: selected_body_tokens(materialized, item),
            },
            &mut best,
        );
    }
    for (index, item) in materialized.foreground.iter().enumerate() {
        consider(
            FinalPackCandidate {
                partition: FinalPackPartition::ForegroundBody,
                index,
                identity: item.item_id.to_string(),
                required: is_required_context_body(materialized, item)
                    && !crate::prompt::omit_selected_file_body(item, request_body_windows),
                approx_size: approx_tokens(&item.content),
            },
            &mut best,
        );
    }
    if let Some((name, approx_size)) = optional_schema_candidate {
        consider(
            FinalPackCandidate {
                partition: FinalPackPartition::OptionalSchema,
                index: 0,
                identity: name,
                required: false,
                approx_size,
            },
            &mut best,
        );
    }
    best
}

fn final_pack_window_covers(candidate: &MaterializedItem, dropped: &MaterializedItem) -> bool {
    // A file window covers file evidence, never the additional semantics of
    // an Error, partial observation, note or edit receipt.
    if !crate::prompt::complete_file_body_item(candidate)
        || !crate::prompt::complete_file_body_item(dropped)
    {
        return false;
    }
    // W02: a remaining copy proves the dropped body is still visible only
    // under the R09 interval rule — same path and revision, and the
    // candidate's window contains the dropped record's interval. The old
    // `path@revision` string match also let two complementary windows of
    // one revision hide each other (dropping L1–100 while L101–200 stayed
    // was counted as "still visible").
    let Some(path) = dropped
        .file_path
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
    else {
        return false;
    };
    let Some(revision) = dropped
        .file_revision
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
    else {
        // Without a revision there is no interval truth: no coverage proof.
        return false;
    };
    // Check the candidate's own identity before interpreting its range.
    // Copying the dropped identity onto an unrelated candidate would let
    // the same line numbers in any file masquerade as coverage.
    if candidate.partial_body
        || candidate.file_path.as_deref().map(str::trim) != Some(path)
        || candidate.file_revision.as_deref().map(str::trim) != Some(revision)
    {
        return false;
    }
    let covers_file = match (candidate.file_start_line, candidate.file_end_line) {
        (Some(_), Some(_)) => false,
        (None, None) => true,
        // An incomplete range cannot certify a whole-file body.
        _ => return false,
    };
    let window = agent_contracts::FileBodyWindow {
        path: path.to_string(),
        revision: Some(revision.to_string()),
        start_line: candidate.file_start_line,
        end_line: candidate.file_end_line,
        covers_file,
        // F01: the candidate here is the body that actually reached the
        // final request, so its declared range is the range the model saw.
        complete: true,
    };
    agent_contracts::visible_body_windows_cover(
        &[window],
        path,
        Some(revision),
        dropped.file_start_line,
        dropped.file_end_line,
    )
}

/// Records the budget exclusion of one removed body. `required` is the
/// classification captured BEFORE the frame was mutated (see the pack-start
/// snapshot in `continue_model_operation_after_materialize`). Returns
/// `true` when a REQUIRED miss was appended: the caller must then also drop
/// the id from `required_item_ids`, because the final materialization
/// validation demands that every still-listed required identity is
/// physically present in the frame — the miss itself now carries the
/// identity of the body that could not fit (T1/R1 honest degradation).
fn record_final_pack_drop(
    materialized: &mut MaterializedContext,
    dropped: &MaterializedItem,
    required: bool,
    active_anchor_revision: u64,
    request_body_windows: &[agent_contracts::FileBodyWindow],
) -> bool {
    // The same body may legitimately live in both the selected and the
    // foreground layer (a resource that was both scored and explicitly
    // requested). Removing one copy is not a miss while another copy of
    // the same body stays in the final frame; recording a
    // `BudgetExcluded` entry for it would misclassify a body that remains
    // visible to the model. Retained protocol and actually restored bodies
    // are equally valid file-body proof. These windows come from the same
    // assembly generation that final packing is pricing.
    let still_visible = materialized
        .items
        .iter()
        .chain(materialized.foreground.iter())
        .any(|item| {
            // The same source may have multiple, differently clipped
            // projections. Only an exact complete projection is a copy;
            // rendering metadata must match too: it controls body omission,
            // receipt projection and the evidence's semantic header.
            (item.item_id == dropped.item_id
                && item.kind == dropped.kind
                && item.scope == dropped.scope
                && item.source == dropped.source
                && item.semantic == dropped.semantic
                && item.content == dropped.content
                && item.file_path == dropped.file_path
                && item.file_revision == dropped.file_revision
                && item.file_start_line == dropped.file_start_line
                && item.file_end_line == dropped.file_end_line
                && !item.partial_body)
                || final_pack_window_covers(item, dropped)
        });
    if still_visible || crate::prompt::omit_selected_file_body(dropped, request_body_windows) {
        return false;
    }
    let miss = ContextMaterializationMiss {
        identity: ContextMaterializationIdentity::new(
            format!("context://run/{}", dropped.item_id),
            Some(dropped.item_id),
            "runtime:final_pack",
            active_anchor_revision,
        ),
        reason: ContextMaterializationMissReason::BudgetExcluded,
    };
    if required {
        materialized.required_misses.push(miss);
    } else {
        materialized.optional_misses.push(miss);
    }
    required
}

fn settlement_progress_views(
    base: &Option<TaskProgressView>,
    candidate: bool,
    project_settlement: bool,
    diagnostics: bool,
) -> (Option<TaskProgressView>, Option<TaskProgressView>) {
    let mut actual = base.clone();
    if candidate
        && project_settlement
        && let Some(progress) = actual.as_mut()
    {
        progress.settlement = Some(crate::task::SETTLED_CANDIDATE_PROMPT_LINE.to_string());
    }
    let treatment = if diagnostics {
        let mut treatment = base.clone();
        if candidate && let Some(progress) = treatment.as_mut() {
            progress.settlement = Some(crate::task::SETTLED_CANDIDATE_PROMPT_LINE.to_string());
        }
        treatment
    } else {
        None
    };
    (treatment, actual)
}

fn settlement_packing_projects(
    candidate: bool,
    project_settlement: bool,
    diagnostics: bool,
) -> bool {
    candidate && (project_settlement || diagnostics)
}

fn settlement_audit_enabled(candidate: bool, diagnostics: bool) -> bool {
    candidate && diagnostics
}

fn settlement_packing_requires_counterfactual(
    candidate: bool,
    project_settlement: bool,
    diagnostics: bool,
) -> bool {
    candidate && diagnostics && !project_settlement
}

fn latest_completion_gate_was_refused(frame: &TurnFrame) -> bool {
    frame.steps.iter().rev().find_map(|step| {
        let TurnFrameStep::ToolResult { output, .. } = step else {
            return None;
        };
        (output.tool_name == "task.complete").then(|| {
            !output.ok
                && output
                    .metadata
                    .get("refused")
                    .and_then(|value| value.as_str())
                    == Some("completion_gate")
        })
    }) == Some(true)
}

fn model_request_metadata(
    run_id: RunId,
    context_selected: usize,
    context_approx_tokens: usize,
    model_round: usize,
    surface_revision: u64,
    settlement_projection_audit: Option<serde_json::Value>,
) -> serde_json::Value {
    let mut metadata = serde_json::json!({
        "run_id": run_id.to_string(),
        "context_selected": context_selected,
        "context_approx_tokens": context_approx_tokens,
        "model_round": model_round,
        "tool_surface_revision": surface_revision,
    });
    if let Some(audit) = settlement_projection_audit {
        metadata
            .as_object_mut()
            .expect("request metadata is an object")
            .insert("settlement_projection_audit".into(), audit);
    }
    metadata
}

/// EXEC-1: the prepared round locals the post-materialization tail
/// consumes. Parked with the actor while the spawned materialization
/// runs; destructured back to the original names so the tail reads
/// exactly as it did when it ran inline.
pub(super) struct ModelRoundPlan {
    // If the configured ledger was awaited before choosing child modes,
    // never repeat that I/O on a later pack of this same parent decision.
    early_budget_refresh: bool,
    memory_opportunity: Option<Box<super::task_notes::verified::Opportunity>>,
    memory_watch: Option<Box<super::project_memory::watch::Offer>>,
    prior_reply_to: Option<ContentDigest>,
    prior_reply_mode: Option<agent_contracts::PriorReplyMode>,
    pub(super) turn_id: TurnId,
    pub(super) model_round: usize,
    pub(super) turn_frame: TurnFrame,
    pub(super) retained_turn_exchanges: usize,
    /// Local non-consuming preview passes, never provider/tool retries.
    pub(super) budget_repack_passes: u8,
    /// Optional token packing target derived from actual wire admission.
    run_input_pack_target: Option<usize>,
    pub(super) runtime_focus: Option<agent_contracts::FocusState>,
    pub(super) task_view: Option<agent_contracts::TaskAnchorView>,
    pub(super) base_progress_view: Option<agent_contracts::TaskProgressView>,
    pub(super) settlement_candidate: bool,
    pub(super) project_settlement: bool,
    pub(super) settlement_projection_diagnostics: bool,
    pub(super) materialize_started: std::time::Instant,
    pub(super) output_reserve: usize,
    pub(super) send_window: usize,
    pub(super) surface_plan: RoundSurfacePlan,
    pub(super) proof_surface_available: bool,
}

const MAX_BUDGET_REPACK_PASSES: u8 = 3;

struct RunInputRoom {
    remaining: usize,
    overhead: usize,
    body_bytes: usize,
}

impl RunInputRoom {
    /// The relay charges its declared overhead once for the whole wire body.
    fn available_body_bytes(&self) -> usize {
        self.remaining.saturating_sub(self.overhead)
    }

    fn admits(&self, body_bytes: usize) -> bool {
        body_bytes.saturating_add(self.overhead) <= self.remaining
    }

    fn review_detail_limit(&self, with_scope: usize, with_detail: usize) -> Option<usize> {
        let price = with_scope.checked_sub(self.body_bytes)?;
        let cap = self.available_body_bytes().checked_sub(price)?;
        (cap >= with_scope && cap < with_detail).then_some(cap)
    }
}

/// Bounded retry of preparation only. Whole settled exchanges already
/// have their observations in Context/artifacts; the full audit TurnFrame
/// and user directive stay unchanged. Refuse to compact malformed/in-flight
/// groups, and never turn a preview retry into effect replay.
fn next_budget_repack_keep(frame: &TurnFrame, keep: usize, passes: u8) -> Option<usize> {
    if passes >= MAX_BUDGET_REPACK_PASSES {
        return None;
    }
    let starts: Vec<_> = frame
        .steps
        .iter()
        .enumerate()
        .filter_map(|(i, step)| {
            matches!(step, TurnFrameStep::AssistantToolCalls { .. }).then_some(i)
        })
        .collect();
    let effective = keep.min(starts.len());
    if effective == 0 {
        return None;
    }
    for (group, &start) in starts.iter().enumerate() {
        let TurnFrameStep::AssistantToolCalls { calls, .. } = &frame.steps[start] else {
            unreachable!()
        };
        let end = starts.get(group + 1).copied().unwrap_or(frame.steps.len());
        let expected: HashSet<_> = calls.iter().map(|call| call.id.as_str()).collect();
        let results: Vec<_> = frame.steps[start + 1..end]
            .iter()
            .filter_map(|step| match step {
                TurnFrameStep::ToolResult { output, .. } => Some(output.call_id.as_str()),
                _ => None,
            })
            .collect();
        if expected.len() != calls.len()
            || results.len() != calls.len()
            || results.into_iter().collect::<HashSet<_>>() != expected
        {
            return None;
        }
    }
    Some(match passes {
        0 => effective - 1,
        1 => effective / 2,
        _ => 0,
    })
}

/// When a readback follows verification, try keeping the checks together
/// with the readbacks before falling back to the latest exchange. The
/// ordinary window can otherwise halve a large write history twice and
/// then lose all the readbacks. This only ranks complete protocol groups.
fn next_wire_repack_keep(
    frame: &TurnFrame,
    keep: usize,
    passes: u8,
    autonomous: bool,
) -> Option<usize> {
    let next = next_budget_repack_keep(frame, keep, passes)?;
    let mut groups = frame
        .steps
        .iter()
        .rev()
        .filter_map(|step| match step {
            TurnFrameStep::AssistantToolCalls { calls, .. } => Some(calls),
            _ => None,
        })
        .take(keep)
        .peekable();
    let mut reads = 0;
    while groups
        .next_if(|calls| !calls.is_empty() && calls.iter().all(|c| c.name == "fs.read"))
        .is_some()
    {
        reads += 1;
    }
    if reads > 0 && passes == 1 {
        let checks = groups
            .take_while(|calls| !calls.is_empty() && calls.iter().all(|c| c.name == "verify.run"))
            .count();
        if checks > 0 {
            return Some(reads + checks);
        }
    }
    Some(if !autonomous || reads > 0 {
        next.max(1)
    } else {
        next
    })
}

/// The conservative input-token estimate of one assembled request: the wire
/// form of the final message list plus the wire form of its tool schemas.
/// Ciphertext continuation is planned using completed-response estimates;
/// public bytes/schemas retain the shared estimator. This is not billing.
#[cfg(test)]
pub(super) fn assembled_input_total(input: &ModelInput) -> usize {
    pack_estimate(input, false)
}

pub(super) fn pack_estimate(input: &ModelInput, block_pricing: bool) -> usize {
    let messages = input.into_messages();
    let usual = crate::budget::model_message_tokens(&messages)
        .saturating_add(approx_layer_tokens(&input.tool_schemas));
    if block_pricing {
        usual.saturating_add(crate::prompt::context_blocks::density_reserve(&messages))
    } else {
        usual
    }
}

/// One assembled view and the counts for its current contents.
struct FinalPackView {
    input: ModelInput,
    block_pricing: bool,
    body_cache_stats: crate::prompt::ProtocolBodyAssemblyStats,
    total: usize,
}

impl FinalPackView {
    #[cfg(test)]
    fn new(input: ModelInput, body_cache_stats: crate::prompt::ProtocolBodyAssemblyStats) -> Self {
        Self::priced(input, body_cache_stats, false)
    }

    fn priced(
        input: ModelInput,
        body_cache_stats: crate::prompt::ProtocolBodyAssemblyStats,
        block_pricing: bool,
    ) -> Self {
        let total = pack_estimate(&input, block_pricing);
        Self {
            input,
            block_pricing,
            body_cache_stats,
            total,
        }
    }

    fn cost(&self) -> usize {
        pack_estimate(&self.input, self.block_pricing)
    }
}

struct FinalPackInputs {
    actual: FinalPackView,
    counterfactual: Option<FinalPackView>,
}

struct PricedStateNote {
    message: ModelMessage,
    body_bytes: Option<usize>,
}

struct VerifiedCloseoutReceipt {
    reference: String,
    body: Option<String>,
    recipe_id: String,
    revision: String,
    workspace_revision: u64,
    source_digest: ContentDigest,
    source_scope: agent_contracts::VerificationSourceScope,
    current_call: Option<String>,
    suite_counts: Option<agent_contracts::SuiteCounts>,
    reported: Option<agent_contracts::ReportedValidation>,
}

/// Carry a recent Core decision alongside the current observed receipt. A
/// later read or a different tool spelling does not settle an earlier refusal.
fn closeout_refusal(
    frame: &TurnFrame,
    last_result: Option<&agent_contracts::DecisionResultView>,
    workspace_revision: u64,
) -> Option<String> {
    use agent_contracts::{ApprovalRefusalKind, ToolFailureClass};

    const ADVICE: &str = "Repeating the same effect through another tool or path requires fresh authorization. If a requirement is still open, use an authorized observation that answers it, or ask for the needed permission.";
    let valid_tool =
        |tool: &str| !tool.is_empty() && tool.len() <= 64 && !tool.chars().any(char::is_control);

    let results = frame.steps.iter().rev().filter_map(|step| {
        if let TurnFrameStep::ToolResult { output, facts, .. } = step {
            Some((output, facts.as_deref()))
        } else {
            None
        }
    });
    for (output, facts) in results.take(8) {
        let Some(facts) = facts else { continue };
        if facts.may_mutate_workspace() == Some(true) {
            return None;
        }
        if output.ok
            || facts.may_mutate_workspace() != Some(false)
            || !valid_tool(&output.tool_name)
            || !facts
                .failure_diagnosis()
                .is_some_and(|reason| reason.class == ToolFailureClass::ApprovalDenied)
        {
            continue;
        }
        let Some(refusal) = facts.approval_refusal() else {
            continue;
        };
        let tool = serde_json::json!(output.tool_name);
        let target = refusal
            .write_target
            .as_ref()
            .filter(|path| path.len() <= 100 && !path.chars().any(char::is_control))
            .map_or_else(String::new, |path| {
                format!(" for {}", serde_json::json!(path))
            });
        let decision = match refusal.kind {
            ApprovalRefusalKind::PolicyDenied => "was refused",
            ApprovalRefusalKind::CheckFailed => "could not be authorized",
        };
        return Some(format!(
            "Recent call to {tool}{target} {decision} before dispatch. {ADVICE}"
        ));
    }
    // A fresh TurnFrame has no prior tool receipts after cold continuation.
    // The checkpoint carries the typed decision result, but its target set
    // describes observations, so it cannot provide a refusal's target.
    let result = last_result.filter(|row| {
        row.failure == Some(ToolFailureClass::ApprovalDenied)
            && !row.ok
            && row.observed_world == workspace_revision
            && valid_tool(&row.tool)
    })?;
    let tool = serde_json::json!(result.tool);
    Some(format!(
        "The last retained call to {tool} received an approval refusal. {ADVICE}"
    ))
}

fn runner_has_full_execution(
    recipe_id: &str,
    revision: &str,
    counts: Option<agent_contracts::SuiteCounts>,
) -> bool {
    counts.map_or_else(
        || {
            !matches!(recipe_id, "python.unittest" | "cmake.ctest")
                && !agent_contracts::SuiteEvidence::requires_counts(recipe_id, revision)
        },
        |counts| counts.executed > 0 && counts.executed == counts.collected && counts.skipped == 0,
    )
}

fn reported_validation_is_complete(report: Option<&agent_contracts::ReportedValidation>) -> bool {
    report.is_none_or(|row| !row.invalid && row.failed == 0 && row.unknown == 0)
}

fn current_closeout_report<'a>(
    execution: &'a crate::execution::ExecutionState,
    fact: &crate::execution::VerificationFact,
) -> Option<&'a agent_contracts::ReportedValidation> {
    let reference = fact.evidence_ref.as_deref()?;
    let window = fact.observation_window_ms?;
    execution
        .validation_observations
        .iter()
        .rev()
        .find(|row| {
            row.host_verification
                && row.ok
                && row.tool_name == "verify.run"
                && row.output_ref.as_deref() == Some(reference)
                && row.observation_window_ms == window
        })
        .and_then(|row| row.reported.as_ref())
}

fn closeout_fact_supports_delivery(
    execution: &crate::execution::ExecutionState,
    fact: &crate::execution::VerificationFact,
) -> bool {
    fact.recipe_observation
        .as_deref()
        .is_some_and(|observation| {
            runner_has_full_execution(
                &observation.probe.recipe_id,
                &observation.probe.recipe_revision,
                observation.reported_counts,
            ) && reported_validation_is_complete(current_closeout_report(execution, fact))
        })
}

fn closeout_result<'a>(
    step: &'a TurnFrameStep,
    fact: &crate::execution::VerificationFact,
) -> Option<&'a ToolOutput> {
    let TurnFrameStep::ToolResult { output, facts, .. } = step else {
        return None;
    };
    let observed = fact.recipe_observation.as_deref()?;
    let facts = facts.as_deref()?;
    (output.ok
        && output.tool_name == "verify.run"
        && output.artifact_ref == fact.evidence_ref
        && facts.verification_probe() == Some(&observed.probe)
        && facts.observation_window_ms().is_some()
        && facts.observation_window_ms() == fact.observation_window_ms)
        .then_some(output)
}

/// Match a complete report-only directive against any registered recipe probe.
/// Additional clauses, corrections and requests to repair/verify behavior keep
/// the ordinary execution path.
fn requested_report_recipe<'a>(
    directive: &str,
    probes: &'a [agent_contracts::VerificationProbe],
) -> Option<&'a str> {
    let directive = directive
        .trim()
        .trim_end_matches(['.', '。', '!', '！', '?', '？'])
        .trim_end();
    let lowered = directive.to_ascii_lowercase();
    let offset = ["please ", "请"]
        .into_iter()
        .find_map(|prefix| lowered.starts_with(prefix).then_some(prefix.len()))
        .unwrap_or(0);
    let body = directive[offset..].trim_start();
    let body_lower = body.to_ascii_lowercase();
    let run_len = ["run ", "execute ", "verify with ", "运行", "执行", "验证"]
        .into_iter()
        .find_map(|prefix| body_lower.starts_with(prefix).then_some(prefix.len()))?;
    let after_run = body[run_len..].trim_start();
    let quote = after_run
        .chars()
        .next()
        .filter(|c| matches!(c, '`' | '"' | '\''));
    let unquoted = quote.map_or(after_run, |c| &after_run[c.len_utf8()..]);
    let (recipe_id, suffix) = probes.iter().find_map(|probe| {
        let id = probe.recipe_id.as_str();
        let rest = unquoted.strip_prefix(id)?;
        if let Some(q) = quote {
            Some((id, rest.strip_prefix(q)?))
        } else {
            let continues =
                |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/' | ':');
            (!rest.chars().next().is_some_and(continues)).then_some((id, rest))
        }
    })?;
    let normalized_suffix = suffix
        .trim_start_matches([',', '，', ' ', '\t'])
        .trim_end()
        .to_ascii_lowercase();
    matches!(
        normalized_suffix.as_str(),
        "and report the verified result"
            | "and report the verified results"
            | "and report what actually ran"
            | "and report what ran"
            | "and report the results"
            | "and report the result"
            | "and tell me how many tests ran"
            | "and tell me how many tests actually ran"
            | "and tell me the test results"
            | "并报告验证结果"
            | "并报告实际运行情况"
            | "并报告运行结果"
            | "并报告实际执行情况"
            | "并告诉我实际跑了多少个测试"
            | "告诉我执行了多少测试"
            | "然后告诉我跑了几个测试"
    )
    .then_some(recipe_id)
}

impl VerifiedCloseoutReceipt {
    fn supports_direct_delivery(&self) -> bool {
        runner_has_full_execution(&self.recipe_id, &self.revision, self.suite_counts)
            && reported_validation_is_complete(self.reported.as_ref())
    }

    fn message(&self, packed_turn: Option<&TurnFrame>, text_only: bool) -> ModelMessage {
        let reference = &self.reference;
        let body = packed_turn.and(self.body.as_deref()).map(str::trim_end);
        let retained_call = self.current_call.as_deref().filter(|call| {
            let (Some(turn), Some(body)) = (packed_turn, body) else {
                return false;
            };
            let mut results = turn.steps.iter().filter_map(|step| match step {
                TurnFrameStep::ToolResult { output, .. } if output.call_id == *call => Some(output),
                _ => None,
            });
            let Some(output) = results.next() else {
                return false;
            };
            if results.next().is_some()
                || !output.ok
                || output.tool_name != "verify.run"
                || output.artifact_ref.as_ref() != Some(reference)
                || !turn.steps.iter().any(|step| {
                    matches!(step, TurnFrameStep::AssistantToolCalls { calls, .. }
                    if calls.iter().any(|entry| entry.id == *call && entry.name == "verify.run"))
                })
            {
                return false;
            }
            let sealed_output = output.model_content.trim_end();
            let receipt_suffix = format!("\n\nFull output: {reference}");
            // The native process formatter can normalize CRLF in the
            // exposed tool message. Require every line in the sealed body.
            sealed_output
                .strip_suffix(&receipt_suffix)
                .unwrap_or(sealed_output)
                .trim_end()
                .lines()
                .eq(body.lines())
        });
        let runner_counts = self.suite_counts.map_or_else(String::new, |counts| {
            format!("Runner-reported tests {counts}.\n")
        });
        let output = if let Some(call_id) = retained_call {
            format!(
                "The verified output is already in tool result {}.",
                serde_json::json!(call_id)
            )
        } else if let Some(body) = body {
            format!("Observed read-only verification output:\n{body}")
        } else {
            let mut summary = String::new();
            if let Some(counts) = &self.reported {
                summary.push_str(&format!(
                    "Runner-reported counts passed={} failed={} unknown={}.\n",
                    counts.passed, counts.failed, counts.unknown
                ));
            }
            summary.push_str(if text_only {
                "Full output omitted from this receipt."
            } else {
                "Read the sealed process capture with artifact.read if the answer needs values from its output."
            });
            summary
        };
        let recipe_id = serde_json::json!(&self.recipe_id);
        let revision = serde_json::json!(&self.revision);
        let ids = serde_json::json!(self.current_call.iter().collect::<Vec<_>>());
        let basis = serde_json::json!({
            "call_id": self.current_call, "source_digest": self.source_digest,
            "source_scope": self.source_scope,
        });
        let next = if text_only && self.supports_direct_delivery() {
            "Report observed results and any gaps.".to_owned()
        } else if text_only {
            "Test coverage is partial or unconfirmed.".to_owned()
        } else if self.supports_direct_delivery() {
            format!(
                "Report the observed values and units and any gaps. In task.manage use an execution_disposition object (kind ready_for_review, evidence_call_ids {ids}).",
            )
        } else {
            "Test coverage is partial or unconfirmed. Use the reported counts for the observed result and check any uncovered requirement before claiming complete verification.".to_owned()
        };
        ModelMessage::user(format!(
            "CURRENT VERIFIED RECEIPT ({reference}). Recipe {recipe_id} @ {revision} completed on current workspace revision {} (read-only, exit code 0).\nVerified basis {basis}\n{runner_counts}{output}\n{next} A source edit requires verification on the new version.",
            self.workspace_revision,
        ))
    }
}

impl FinalPackInputs {
    /// The conservative total the final budget check prices: the diagnostic
    /// packing probe when one exists, otherwise the actual request.
    fn packed_total(&self) -> usize {
        self.counterfactual
            .as_ref()
            .map_or(self.actual.total, |view| view.total)
    }

    fn restored_body_count(&self) -> usize {
        let actual = self.actual.body_cache_stats.restored;
        self.counterfactual
            .as_ref()
            .map_or(actual, |view| actual.max(view.body_cache_stats.restored)) as usize
    }

    fn views_mut(&mut self) -> impl Iterator<Item = &mut FinalPackView> {
        std::iter::once(&mut self.actual).chain(self.counterfactual.iter_mut())
    }

    fn append_message_if_fits(
        &mut self,
        message: &agent_contracts::ModelMessage,
        limit: usize,
        frame: fn(&mut ModelInput) -> &mut Vec<agent_contracts::ModelMessage>,
    ) -> bool {
        let original_totals = [
            Some(self.actual.total),
            self.counterfactual.as_ref().map(|view| view.total),
        ];
        for view in self.views_mut() {
            frame(&mut view.input).push(message.clone());
            view.total = view.cost();
        }
        if self.actual.total <= limit && self.packed_total() <= limit {
            return true;
        }
        for (view, total) in self.views_mut().zip(original_totals.into_iter().flatten()) {
            frame(&mut view.input).pop();
            view.total = total;
        }
        false
    }

    /// Cost details never displace the underlying advice. Both versions
    /// are checked against the same local and transport limits.
    fn price_decision(
        &mut self,
        actor: &RuntimeActor,
        note: ModelMessage,
        limit: usize,
        wire: Option<&RunInputRoom>,
    ) -> Option<PricedStateNote> {
        let left = limit.saturating_sub(self.actual.total.max(self.packed_total()));
        let mut price = |v| self.price_state_note(v, limit, wire, |i| actor.closeout_body_bytes(i));
        actor
            .cost_context(&note, left)
            .and_then(&mut price)
            .or_else(|| price(note))
    }
    /// Price an optional addition to the already chosen parent context.
    /// Probes never change the context committed to either diagnostic arm.
    fn price_state_note(
        &mut self,
        message: ModelMessage,
        limit: usize,
        wire: Option<&RunInputRoom>,
        wire_bytes: impl FnOnce(&ModelInput) -> Option<usize>,
    ) -> Option<PricedStateNote> {
        let remaining = limit.checked_sub(self.actual.total.max(self.packed_total()))?;
        if wire.is_some_and(|room| !room.admits(room.body_bytes)) {
            return None;
        }
        // A standalone message includes its own array framing and rounding.
        // For close fits, price it together with the existing messages.
        let one = std::slice::from_ref(&message);
        let mut standalone = crate::budget::model_message_tokens(one);
        // The fast check needs the same dense-text allowance as the final
        // pack. Otherwise a hex identifier in a cue can pass this quote
        // and fail on append, after the cheaper fallback was skipped.
        if self.actual.block_pricing
            || self
                .counterfactual
                .as_ref()
                .is_some_and(|v| v.block_pricing)
        {
            standalone =
                standalone.saturating_add(crate::prompt::context_blocks::density_reserve(one));
        }
        if standalone > remaining {
            // The plaintext alone already excludes large candidates. The
            // note is an ordinary public user message with additional JSON framing.
            if agent_contracts::tokens::approx_tokens(&message.content) > remaining {
                return None;
            }
            for view in self.views_mut() {
                view.input.current_state_frame.push(message.clone());
                let cost = view.cost();
                view.input.current_state_frame.pop();
                if cost > limit {
                    return None;
                }
            }
        }
        let body_bytes = if let Some(room) = wire {
            self.actual.input.current_state_frame.push(message.clone());
            let bytes = wire_bytes(&self.actual.input);
            self.actual.input.current_state_frame.pop();
            Some(bytes.filter(|&n| room.admits(n))?)
        } else {
            None
        };
        Some(PricedStateNote {
            message,
            body_bytes,
        })
    }

    /// The estimate for an enriched lead includes the final tool names and
    /// the transport's byte overhead. If it misses either budget, try the
    /// original navigation options with no claim of seeing a strategy.
    fn append_discovery(
        &mut self,
        message: ModelMessage,
        advice: Option<project_memory::RouteAdvice>,
        limit: usize,
        wire: &mut Option<RunInputRoom>,
        measure: impl Fn(&ModelInput) -> Option<usize>,
    ) -> (
        bool,
        Option<crate::execution::task_notes::guide_outcomes::results::Strategy>,
    ) {
        let lead = message.name.as_deref() == Some("project_memory_lead");
        let priced = self.price_state_note(message, limit, wire.as_ref(), &measure);
        if self.append_priced_state_note(priced, limit, wire.as_mut()) {
            return (lead, advice.filter(|_| lead).and_then(|a| a.strategy));
        }
        let Some(info) = advice.filter(|a| lead && a.original.len() <= 768) else {
            return (false, None);
        };
        let mut basic = ModelMessage::user(info.original);
        basic.name = Some("project_memory_lead".into());
        let priced = self.price_state_note(basic, limit, wire.as_ref(), measure);
        (
            self.append_priced_state_note(priced, limit, wire.as_mut()),
            None,
        )
    }

    /// Give the selected questions priority over related results. A failed
    /// quote restores both the original exchange and the exact token charge.
    fn replace_draft_for_review(
        &mut self,
        at: usize,
        options: Vec<ModelMessage>,
        limit: usize,
        wire: &mut Option<RunInputRoom>,
        measure: impl Fn(&ModelInput) -> Option<usize>,
    ) -> bool {
        if self.counterfactual.is_some()
            || !matches!(self.actual.input.turn_frame.steps.get(at),
            Some(TurnFrameStep::AssistantToolCalls{calls,response_state:None,..}) if calls.is_empty())
        {
            return false;
        }
        let total = self.actual.total;
        let draft = self.actual.input.turn_frame.steps.remove(at);
        self.actual.total = self.actual.cost();
        for note in options {
            let priced = self.price_state_note(note, limit, wire.as_ref(), &measure);
            if self.append_priced_state_note(priced, limit, wire.as_mut()) {
                return true;
            }
        }
        self.actual.input.turn_frame.steps.insert(at, draft);
        self.actual.total = total;
        false
    }

    fn append_priced_state_note(
        &mut self,
        selected: Option<PricedStateNote>,
        limit: usize,
        wire: Option<&mut RunInputRoom>,
    ) -> bool {
        let Some(note) = selected else { return false };
        if !self
            .append_message_if_fits(&note.message, limit, |input| &mut input.current_state_frame)
        {
            return false;
        }
        if let (Some(room), Some(bytes)) = (wire, note.body_bytes) {
            room.body_bytes = bytes;
        }
        true
    }

    // These optional messages have assembler-owned slots and cannot affect
    // selection, file coverage, or the tool surface. Reprice the complete
    // views after editing the slots, without assembling either view again.
    fn limit_external_refs(
        &mut self,
        entries: &[agent_contracts::ExternalizedContext],
        keep: usize,
    ) {
        for view in self.views_mut() {
            view.body_cache_stats
                .limit_external_refs(&mut view.input, entries, keep);
            view.total = view.cost();
        }
    }

    fn omit_read_feedback(&mut self) {
        for view in self.views_mut() {
            view.body_cache_stats.omit_read_feedback(&mut view.input);
            view.total = view.cost();
        }
    }

    fn take_task_notes(&mut self) -> Option<DeferredTaskNotes> {
        let mut actual = None;
        for (index, view) in self.views_mut().enumerate() {
            if view.body_cache_stats.task_notes_context_index.is_none() {
                continue;
            }
            let revisions = std::mem::take(&mut view.body_cache_stats.projected_note_revisions);
            if let Some(message) = view.body_cache_stats.take_task_notes(&mut view.input) {
                view.total = view.cost();
                if index == 0 {
                    actual = Some(DeferredTaskNotes { message, revisions });
                }
            }
        }
        actual
    }

    fn restore_task_notes(
        &mut self,
        notes: DeferredTaskNotes,
        limit: usize,
    ) -> Option<ModelMessage> {
        if !self.append_message_if_fits(&notes.message, limit, |input| &mut input.context_frame) {
            return None;
        }
        for view in self.views_mut() {
            view.body_cache_stats.task_notes_context_index =
                view.input.context_frame.len().checked_sub(1);
            view.body_cache_stats
                .projected_note_revisions
                .clone_from(&notes.revisions);
        }
        Some(notes.message)
    }

    fn fit_continuation_window(&mut self, budget: usize) {
        let mut omitted = 0usize;
        // Only the wire projection changes. Whole oldest reasoning items
        // yield after history/repacking; public messages, calls and results
        // are never rewritten. Both diagnostic arms get identical removals.
        while self.packed_total() > budget {
            let candidate = self
                .actual
                .input
                .turn_frame
                .steps
                .iter()
                .enumerate()
                .find_map(|(index, step)| {
                    if let agent_contracts::TurnFrameStep::AssistantToolCalls {
                        response_state: Some(state),
                        ..
                    } = step
                    {
                        let count = state
                            .items
                            .iter()
                            .filter(|item| item["type"] == "reasoning")
                            .count();
                        if count > 0 {
                            return Some((index, count.div_ceil(2)));
                        }
                    }
                    None
                });
            let Some((index, count)) = candidate else {
                break;
            };
            for view in self.views_mut() {
                if let agent_contracts::TurnFrameStep::AssistantToolCalls {
                    response_state: Some(state),
                    ..
                } = &mut view.input.turn_frame.steps[index]
                {
                    let mut removed = 0;
                    state.items.retain(|item| {
                        if item["type"] == "reasoning" && removed < count {
                            removed += 1;
                            false
                        } else {
                            true
                        }
                    });
                    state.estimated_input_tokens = None;
                    state.omitted_reason = Some("input_budget_partial_reasoning".into());
                }
                view.total = view.cost();
            }
            omitted += count;
        }
        if omitted > 0 {
            let note = agent_contracts::ModelMessage::user(format!(
                "PROVIDER CONTINUATION WINDOW: {omitted} oldest reasoning items omitted for the current input window. Public commentary, tool call/result pairs and operator requirements remain; omission is not completion or retry authority."
            ));
            for view in self.views_mut() {
                view.input.current_state_frame.push(note.clone());
                view.total = view.cost();
            }
        }
    }
}

/// BR4: one explicit decision — may this round start although a task
/// MustSurface requirement cannot be satisfied? Ordinary execution rounds
/// refuse fail-closed. A text-only finalization round (completion-repair
/// terminal or budget text finalization) carries no tool execution
/// obligations: its schemas and mandatory set are already empty, it must
/// not send tools, and the missing requirement names a tool this round
/// will never call — so it never blocks the reserved answer.
fn refuses_for_unavailable_must(
    text_only: Option<crate::surface::TextOnlyFinalizationReason>,
    unavailable_must: &[ToolSurfaceRequirement],
) -> bool {
    text_only.is_none() && !unavailable_must.is_empty()
}
impl RuntimeActor {
    /// Prepare + spawn one model round: close the consumed tool frames,
    /// maintenance, materialize, assemble, then the model call as an
    /// operation.
    pub(super) fn spawn_model_operation<'a>(
        &'a mut self,
        op_tx: &'a mpsc::Sender<OperationCompletion>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        Box::pin(self.spawn_model_operation_inner(op_tx))
    }

    async fn spawn_model_operation_inner(&mut self, op_tx: &mpsc::Sender<OperationCompletion>) {
        // EXEC-7 (R2-08): a deferred explicit collect parks here — the round
        // assembles after the pass lands, so the eviction the model asked
        // for is in place before the next decision. This is the one funnel
        // every next-model-round path goes through, including the deferred
        // resumes.
        if let Some(turn) = self.state.turn.as_mut()
            && turn.deferred_context_collect
            && self.state.usage_audit_failures.is_empty()
            && !self.state.usage_audit_overflow
        {
            turn.deferred_context_collect = false;
            self.begin_explicit_collect().await;
            return;
        }
        // The previous round's tool frames end here: the model request below
        // consumes their results (they ride in the turn frame).
        if let Err(error) = self.close_tool_frames().await {
            // Ordinary round cleanup is best-effort and observable. The
            // model can continue from the bounded turn frame; cancellation
            // uses the strict path below and refuses to acknowledge success.
            let _ = self
                .core
                .emit_event(RuntimeEvent::Error {
                    message: crate::output::bound_error_message(error.to_string()),
                })
                .await;
        }

        if !self.state.usage_audit_failures.is_empty() || self.state.usage_audit_overflow {
            self.fail_round_preparation(
                "usage_audit_model_admission",
                AgentError::RecoveryRequired(
                    "model admission waits for unresolved usage audit writes".into(),
                ),
            )
            .await;
            return;
        }
        if self.autonomous_enabled() && self.stop_autonomous_admission_if_needed(false).await {
            return;
        }
        // Advance the decision-round counter. The
        // remaining round inputs are re-read by the maintenance continuation
        // once the fence passes.
        let Some(turn) = self.state.turn.as_mut() else {
            return;
        };
        turn.model_round += 1;
        if let Err(error) = self.reserve_autonomous_decision().await {
            self.fail_round_preparation("autonomous_decision_budget", error)
                .await;
            return;
        }

        self.spawn_maintenance(maintenance::MaintenanceContinuation::BeforeModel, op_tx);
    }

    /// Round preparation after before-model maintenance landed (W04): the
    /// report is in hand, the generation fence has passed, and the tail
    /// runs to the spawned model operation exactly as the inline path did.
    pub(super) async fn continue_model_operation_after_maintenance(
        &mut self,
        op_tx: &mpsc::Sender<OperationCompletion>,
        report: AgentResult<ContextMaintenanceReport>,
    ) {
        let has_external_context = match report {
            Ok(report) => {
                let has_external_context =
                    crate::execution::catalog_has_external_context(&report.diagnostics);
                if let Err(error) = self
                    .emit_context_maintained(ContextMaintenanceTrigger::BeforeModel, report)
                    .await
                {
                    // The maintenance state change landed but its audit
                    // event did not: fence the turn instead of letting the
                    // state silently outrun its journal event.
                    self.fail_round_preparation("before_model_maintained_event", error)
                        .await;
                    return;
                }
                has_external_context
            }
            Err(error) => {
                // BeforeModel maintenance may have partially applied: the
                // engine state can no longer be trusted without recovery.
                self.fail_round_preparation("before_model_maintain", error)
                    .await;
                return;
            }
        };

        self.begin_resource_revalidation(has_external_context, op_tx)
            .await;
    }

    pub(super) fn continue_model_operation_after_revalidation<'a>(
        &'a mut self,
        op_tx: &'a mpsc::Sender<OperationCompletion>,
        has_external_context: bool,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        Box::pin(
            self.continue_model_operation_after_revalidation_inner(op_tx, has_external_context),
        )
    }

    async fn continue_model_operation_after_revalidation_inner(
        &mut self,
        op_tx: &mpsc::Sender<OperationCompletion>,
        has_external_context: bool,
    ) {
        if Box::pin(self.maybe_dispatch_research(None, op_tx)).await {
            return;
        }
        if self.services.question_context()
            && let Some(turn) = self.state.turn.as_mut()
        {
            super::view_evidence::prepare_question(turn);
        }
        let (turn_id, model_round, current_input, mut turn_frame) = {
            let Some(turn) = self.state.turn.as_ref() else {
                return;
            };
            (
                turn.turn_id,
                turn.model_round,
                turn.turn_frame.user_message.clone(),
                {
                    let mut frame = turn.turn_frame.clone();
                    if self.services.deliberate_guides() {
                        super::project_memory::project_tool_arguments(&mut frame);
                    }
                    let selected = self
                        .services
                        .range_views()
                        .then(|| super::read_view::selected_ranges(turn))
                        .flatten();
                    turn.reply_evidence.label_unconfirmed_file_reads(
                        &mut frame,
                        &turn.execution,
                        selected
                            .as_ref()
                            .map(|(_, v)| v.as_slice())
                            .unwrap_or_default(),
                    );
                    if self.services.memory_autonomy {
                        super::project_memory::project_memory_pages(
                            &mut frame,
                            self.services.transfer(),
                        );
                    }
                    frame
                },
            )
        };

        self.capture_round_snapshot(&current_input, has_external_context);
        let snapshot = self.round_snapshot().cloned();

        // Build roots before either lifecycle mechanism mutates the surface.
        // They come from exact task requirements, typed execution needs, the
        // current directive's explicit-load cohort, pending explicit loads
        // and the preceding model batch whose results this request will
        // consume. No free-text action plan or fixed lease duration
        // participates.
        let lease_catalog = self.services.tool_specs();
        let task_roots = self.tool_lease_roots(&lease_catalog, &[], true, true);

        // Tool lifecycle GC remains the bounded pressure/idle backstop. The
        // same source roots protect required, directive-cohort, pending-load
        // and result-delivery tools; task demand can restore schema readiness
        // but never grants authority.
        // It runs before lease reconciliation so a newly released schema
        // finishes this decision boundary at Warm rather than immediately
        // crossing the older Warm->Unloaded idle threshold.
        self.services.tool_gc(&task_roots);

        // A newly applied directive is a hard semantic boundary for
        // ephemeral model-load/result-delivery leases. Reconcile once here
        // so an aborted old turn or restored loaded snapshot cannot leak
        // optional schemas into the new directive. Typed/task roots survive;
        // everything else makes a Loaded->Warm transition and remains
        // exactly reloadable.
        if self.is_first_parent_decision(model_round) {
            let report = self.services.tool_reconcile_leases(&task_roots);
            if report.examined_loaded_optional > 0
                && let Err(error) = self
                    .core
                    .emit_event(RuntimeEvent::ToolLeasesReconciled {
                        turn_id,
                        model_round,
                        boundary: ToolLeaseBoundary::DirectiveStart,
                        report,
                    })
                    .await
            {
                // The surface transition already landed. Without its journal
                // record the next model request would observe an unaudited
                // catalog state, so fence instead of continuing.
                self.fail_round_preparation("tool_leases_reconciled_event", error)
                    .await;
                return;
            }
        }

        let offer_project_recall = self.offer_project_recall(model_round, &current_input).await;
        let active_task = self
            .state
            .task_id
            .and_then(|task_id| self.state.tasks.get(task_id));
        let mut prior_reply_mode = self.services.prior_reply_mode;
        let prior_reply_to = self.state.turn.as_ref().and_then(|turn| {
            let task = active_task?;
            crate::execution::task_notes::hypotheses::prior_reply_to(
                self.services.hypothesis_context,
                self.services.prior_reply_mode.is_some(),
                &task.directive_history,
                &turn.prior_user_directives,
                &turn_frame,
            )
            .or_else(|| {
                if !self.services.committed_reply_history
                    || !self.services.hypothesis_context
                    || prior_reply_mode != Some(agent_contracts::PriorReplyMode::OnDemand)
                {
                    return None;
                }
                let key = crate::execution::task_notes::hypotheses::reply_locator(
                    &task.directive_history,
                    &turn.prior_user_directives,
                    &current_input,
                )?;
                // Only an explicitly paired first request may show this
                // historical body. The case ID and the committed source
                // match above, never the file name, select the exchange.
                prior_reply_mode = Some(
                    if self.services.pair_workspace_reply
                        && turn
                            .workspace_observation
                            .as_ref()
                            .is_some_and(|v| v.for_round(model_round))
                    {
                        agent_contracts::PriorReplyMode::Full
                    } else {
                        agent_contracts::PriorReplyMode::Reference
                    },
                );
                Some(key)
            })
        });
        if self.services.pair_workspace_reply
            && prior_reply_to.is_some()
            && self
                .state
                .turn
                .as_ref()
                .and_then(|turn| turn.workspace_observation.as_ref())
                .is_some_and(|observation| observation.for_round(model_round))
        {
            // The paired projection supplies a status fact. Keep the body
            // address-only until the model explicitly fetches it.
            prior_reply_mode = Some(agent_contracts::PriorReplyMode::Reference);
        }
        let need_evidence = snapshot
            .as_ref()
            .map(|snap| snap.needs.evidence_needed || snap.needs.open_loop_needs_evidence)
            .unwrap_or(has_external_context);
        let verification_due = self
            .round_verification()
            .map(|projection| projection.due)
            .unwrap_or(false);
        let turn_intent = self
            .state
            .turn
            .as_ref()
            .map(|turn| turn.turn_frame.user_message.as_str())
            .filter(|intent| !intent.is_empty());
        let completion_requested =
            turn_intent.is_some_and(crate::execution::ExecutionState::turn_requests_complete);
        let completion_repair_due = self.state.turn.as_ref().is_some_and(|turn| {
            latest_completion_gate_was_refused(&turn.turn_frame)
                || turn.execution.completion_repair.is_some()
        });
        let completion_repair_readiness = completion_repair_due
            .then(|| self.completion_readiness(CompletionIntent::ModelProposal, None));
        let completion_repair_blockers = completion_repair_readiness
            .as_ref()
            .map(CompletionReadiness::applicable_blockers)
            .unwrap_or_default();
        let completion_closure_only =
            completion_repair_readiness
                .as_ref()
                .is_some_and(|readiness| {
                    readiness.repair_scope() == crate::task::CompletionRepairScope::DurableClosure
                });
        let completion_repair_terminal = completion_repair_readiness
            .as_ref()
            .and_then(|readiness| {
                self.state
                    .turn
                    .as_ref()
                    .and_then(|turn| turn.execution.completion_repair.as_ref())
                    .filter(|record| record.finalizes_turn(readiness))
            })
            .is_some();
        let has_failures = snapshot
            .as_ref()
            .map(|snap| snap.needs.unresolved_failure)
            .unwrap_or(false);
        let (task_requirement_revision, mut requirements) = active_task
            .map(|task| {
                (
                    Some(task.tool_requirements.revision),
                    task.tool_requirements.entries.clone(),
                )
            })
            .unwrap_or((None, Vec::new()));
        if self.autonomous_enabled() {
            requirements.push(ToolSurfaceRequirement {
                tool_name: "task.manage".into(),
                demand: ToolSurfaceDemand::MustSurface,
                reason: "explicit autonomous execution needs typed disposition reporting".into(),
            });
        }
        // Ending a model turn is implicit; closing the durable task is a
        // separate lifecycle transition. `task.complete` is always present
        // in the v5 catalog: this requirement only prefers it on the
        // surface when the current directive explicitly requests closure,
        // so ordinary work does not accidentally erase task affinity.
        if completion_requested && !completion_repair_due {
            requirements.push(ToolSurfaceRequirement {
                tool_name: "task.complete".into(),
                demand: ToolSurfaceDemand::PreferSurface,
                reason: "current user directive explicitly requests task closure".into(),
            });
        }
        // A refused completion starts a bounded repair episode. Re-derive the
        // current stage every decision and prefer only its resolver; a repair
        // helper may never abort the round if loading or packing it fails.
        if completion_repair_due
            && !completion_repair_terminal
            && !completion_repair_blockers
                .iter()
                .any(|blocker| blocker.requires_operator_repair())
        {
            let catalog = self.services.tool_catalog();
            let progress_blocked = completion_repair_blockers.iter().any(|blocker| {
                matches!(
                    blocker,
                    CompletionBlocker::OpenLoops { .. } | CompletionBlocker::NextActionPending
                )
            });
            let execution_blocked = completion_repair_blockers.iter().any(|blocker| {
                matches!(
                    blocker,
                    CompletionBlocker::ExecutionObligations { .. }
                        | CompletionBlocker::FailedCommands { .. }
                )
            });
            let proof_blocked = completion_repair_blockers.iter().any(|blocker| {
                matches!(
                    blocker,
                    CompletionBlocker::VerificationNotCurrent
                        | CompletionBlocker::AcceptanceUncovered { .. }
                )
            });
            let resolver = if progress_blocked {
                Some((
                    "task.manage",
                    "completion repair: update only resolved open loops/next action",
                ))
            } else if execution_blocked {
                None // obligation source tools are already rooted by ExecutionState
            } else if proof_blocked
                && completion_repair_readiness
                    .as_ref()
                    // Surface planning must use the host-owned route: asking
                    // the model-surface resolver whether verify.run was on the
                    // previous captured surface creates a cold-start cycle in
                    // which the tool can never be loaded.
                    .and_then(|readiness| self.runtime_completion_proof_route(readiness))
                    .is_some()
            {
                Some((
                    "verify.run",
                    "completion repair: refresh the exact host verifier after workspace calls",
                ))
            } else {
                None
            };
            if let Some((tool_name, reason)) = resolver
                && catalog.iter().any(|entry| entry.name == tool_name)
            {
                requirements.push(ToolSurfaceRequirement {
                    tool_name: tool_name.into(),
                    demand: ToolSurfaceDemand::PreferSurface,
                    reason: reason.into(),
                });
            }
            if !progress_blocked
                && !execution_blocked
                && !proof_blocked
                && completion_repair_blockers.is_empty()
            {
                requirements.push(ToolSurfaceRequirement {
                    tool_name: "task.complete".into(),
                    demand: ToolSurfaceDemand::PreferSurface,
                    reason: "completion repair: current blockers are resolved".into(),
                });
            }
        }
        // Advisory completion-opportunity lease (default off): while a
        // derived lease is outstanding, this ONE decision
        // sees `task.complete` preferred on its surface. The model still
        // chooses; the lease dies with the decision.
        if self
            .state
            .turn
            .as_ref()
            .is_some_and(|turn| turn.opportunity_lease.is_some())
        {
            requirements.push(crate::opportunity::opportunity_surface_requirement());
        }
        // A trusted `parent_path_not_found` from the previous batch proved
        // the recovery contract requires topology mutation. Prefer the exact
        // host-owned `fs.mkdir` for ONE decision (explicit provenance, never
        // a model self-load); unrelated missing reads never set this state.
        if let Some(request) = self
            .state
            .turn
            .as_ref()
            .and_then(|turn| turn.recovery_surface_request.as_ref())
        {
            requirements.push(ToolSurfaceRequirement {
                tool_name: request.tool_name.clone(),
                demand: ToolSurfaceDemand::PreferSurface,
                reason: "typed recovery: missing parent requires directory creation".into(),
            });
        }
        // Verification is source-affine once a trusted verifier has
        // produced a reusable result for this exact task anchor. Keep that
        // concrete schema available first; the semantic-role fallback below
        // is used only when the source is absent from the current catalog.
        let verification_source_tools = if verification_due {
            active_task
                .and_then(|task| {
                    self.state.turn.as_ref().map(|turn| {
                        turn.execution
                            .verification_source_tools(task.anchor.verification_revision)
                    })
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        requirements.extend(verification_source_tools.iter().map(|tool_name| {
            ToolSurfaceRequirement {
                tool_name: tool_name.clone(),
                demand: ToolSurfaceDemand::PreferSurface,
                reason: "trusted verifier source for current task anchor".into(),
            }
        }));

        let offer_view = self.services.context_blocks
            && self.services.read_view
            && (super::read_view::available(&turn_frame.steps)
                || (self.services.named_views()
                    && self
                        .state
                        .turn
                        .as_ref()
                        .is_some_and(|t| !t.execution.investigations.is_empty())));
        let offer_reply = prior_reply_to.is_some()
            && self.services.prior_reply_mode == Some(agent_contracts::PriorReplyMode::OnDemand);
        if (offer_view || offer_reply)
            && !requirements.iter().any(|r| r.tool_name == CONTEXT_MANAGE)
        {
            requirements.push(ToolSurfaceRequirement {
                tool_name: CONTEXT_MANAGE.into(),
                demand: ToolSurfaceDemand::PreferSurface,
                reason: if offer_view {
                    "adjust earlier read windows"
                } else {
                    "related historical reply available for lookup"
                }
                .into(),
            });
        }
        let early_budget_refresh = self.services.deliberate_guides()
            && (self.services.research().is_some_and(|c| c.model_dispatch)
                || self.opening_method_check().is_some())
            && self
                .services
                .model_transport()
                .cumulative_budget_feedback()
                .is_some_and(|f| {
                    f.sanitized().state == agent_contracts::CumulativeBudgetState::Awaiting
                })
            && self.closeout_body_bytes(&ModelInput::default()).is_some();
        if early_budget_refresh {
            // Use the usual closeout refresh here so opening method
            // choices and research scopes see the same settled budget as
            // final pricing. This also covers a parent without a child.
            let _ = self.refresh_budget().await;
        }
        let research_slots = self.research_offer();
        let offer_research = research_slots.is_some()
            && self
                .services
                .tools()
                .inspect_tool(agent_contracts::RESEARCH_REQUEST_TOOL)
                .is_some();
        if offer_research {
            requirements.push(ToolSurfaceRequirement {
                tool_name: agent_contracts::RESEARCH_REQUEST_TOOL.into(),
                demand: ToolSurfaceDemand::PreferSurface,
                reason: "optional independent read-only investigation".into(),
            });
        }
        if self.offer_counterexample_review() {
            requirements.push(ToolSurfaceRequirement {
                tool_name: agent_contracts::COUNTEREXAMPLE_TOOL.into(),
                demand: ToolSurfaceDemand::PreferSurface,
                reason: "optional scoped counterexample investigation".into(),
            });
        }
        if offer_project_recall {
            requirements.push(ToolSurfaceRequirement {
                tool_name: agent_contracts::PROJECT_MEMORY_TOOL.into(),
                demand: ToolSurfaceDemand::PreferSurface,
                reason: "related published observations available for lookup".into(),
            });
        }
        if self.offer_symbol_search()
            && !requirements.iter().any(|r| r.tool_name == "search.grep")
            && self
                .services
                .tools()
                .inspect_tool("search.grep")
                .is_some_and(|s| s.risk == agent_contracts::ToolRisk::ReadOnly)
        {
            requirements.push(ToolSurfaceRequirement {
                tool_name: "search.grep".into(),
                demand: ToolSurfaceDemand::PreferSurface,
                reason: "locate a named source symbol".into(),
            });
        }
        if let Some(tool) = self.startup_tool()
            && !requirements.iter().any(|r| r.tool_name == tool)
            && self
                .services
                .tools()
                .inspect_tool(tool)
                .is_some_and(|s| s.risk == agent_contracts::ToolRisk::ReadOnly)
        {
            requirements.push(ToolSurfaceRequirement {
                tool_name: tool.into(),
                demand: ToolSurfaceDemand::PreferSurface,
                reason: "inspect an explicit entry or recover a failed first read".into(),
            });
        }
        if self.offer_correction_memory() {
            for name in ["task.notes", agent_contracts::PROJECT_MEMORY_TOOL] {
                if !requirements.iter().any(|r| r.tool_name == name)
                    && self.services.tools().inspect_tool(name).is_some()
                {
                    requirements.push(ToolSurfaceRequirement {
                        tool_name: name.into(),
                        demand: ToolSurfaceDemand::PreferSurface,
                        reason: "optional reuse of an observed change".into(),
                    });
                }
            }
        }
        let memory_watch = Box::pin(self.prepare_memory_watch()).await;
        if let Some(watch) = &memory_watch {
            for name in watch.tools() {
                if !requirements.iter().any(|r| r.tool_name == name) {
                    requirements.push(ToolSurfaceRequirement {
                        tool_name: name.into(),
                        demand: ToolSurfaceDemand::PreferSurface,
                        reason: "optional reassessment of a watched source".into(),
                    });
                }
            }
        }
        let memory_opportunity = self.memory_autonomy_opportunity();
        if (self.investigation_pages().is_some()
            || self.services.transfer()
                && self.services.range_views()
                && self.state.turn.as_ref().is_some_and(|t| {
                    !t.project_recall.lesson_seen
                        && super::project_memory::guide::selected(t).is_some()
                }))
            && !requirements.iter().any(|r| r.tool_name == "task.notes")
        {
            requirements.push(ToolSurfaceRequirement {
                tool_name: "task.notes".into(),
                demand: ToolSurfaceDemand::PreferSurface,
                reason: "optional source-bound investigation lesson".into(),
            });
        }
        if let Some(offer) = &memory_opportunity {
            for name in [
                "capability.manage",
                "task.notes",
                agent_contracts::PROJECT_MEMORY_TOOL,
            ] {
                if offer.task_only && name == agent_contracts::PROJECT_MEMORY_TOOL {
                    continue;
                }
                if !requirements.iter().any(|r| r.tool_name == name) {
                    requirements.push(ToolSurfaceRequirement {
                        tool_name: name.into(),
                        // Load eagerly, but never turn optional learning into a
                        // reason to refuse the user's primary request.
                        demand: ToolSurfaceDemand::PreferSurface,
                        reason: "optional durable lesson after verified source observation".into(),
                    });
                }
            }
        }
        if self.offer_file_review() {
            requirements.push(ToolSurfaceRequirement {
                tool_name: agent_contracts::REVIEW_FILE_TOOL.into(),
                demand: ToolSurfaceDemand::PreferSurface,
                reason: "independent review can reuse an admitted file window".into(),
            });
        }

        // Reload only requirements that GC actually moved off-surface. The
        // final snapshot below is authoritative, so a refused load is
        // represented as Unavailable without leaking provider error text.
        let mut visible_names: HashSet<String> = self
            .services
            .tool_specs()
            .into_iter()
            .map(|spec| spec.name)
            .collect();
        visible_names.extend(
            self.services
                .tool_catalog()
                .into_iter()
                .filter(|entry| entry.state.in_surface())
                .map(|entry| entry.name),
        );
        let revisit_search = self.can_continue_search(&visible_names, &requirements)
            && self.services.tool_load_for_lease("search.grep").is_ok();
        for requirement in &requirements {
            if !visible_names.contains(&requirement.tool_name) {
                let _ = self.services.tool_load_for_lease(&requirement.tool_name);
            }
        }
        // Item 24: `context.manage` is catalog-only until NeedEvidence.
        // Load it before the candidate snapshot so policy can PreferSurface it.
        if need_evidence && !visible_names.contains(CONTEXT_MANAGE) {
            let _ = self.services.tool_load_for_lease(CONTEXT_MANAGE);
        }

        // Dispatcher snapshot is the complete currently-loaded candidate
        // set. Runtime owns the sole bounded projection so Task MustSurface
        // can never disappear inside a provider adapter before policy sees it.
        let mut candidates = self.services.tool_snapshot();
        if self.services.memory_autonomy
            && let Some(spec) = candidates
                .specs
                .iter_mut()
                .find(|s| s.name == "task.manage")
            && let Some(properties) = spec
                .input_schema
                .get_mut("properties")
                .and_then(serde_json::Value::as_object_mut)
        {
            properties.insert("resume_notes".into(),serde_json::json!({
                "type":"array","minItems":1,"maxItems":agent_contracts::MAX_RESUME_NOTES,
                "description":"Optional with next_action. Select current task notes in reading order for the next continuation. New next_action replaces this list.",
                "items":{"type":"object","additionalProperties":false,"required":["id","revision"],"properties":{
                    "id":{"type":"string","minLength":1,"maxLength":64,"pattern":"^[A-Za-z0-9_-]+$"},
                    "revision":{"type":"integer","minimum":1}
                }}
            }));
        }
        if !offer_research {
            candidates
                .specs
                .retain(|spec| spec.name != agent_contracts::RESEARCH_REQUEST_TOOL);
        } else if self.services.adaptive_guides()
            && let Some(spec) = candidates
                .specs
                .iter_mut()
                .find(|s| s.name == agent_contracts::RESEARCH_REQUEST_TOOL)
        {
            spec.input_schema["properties"]["gaps_only"] = serde_json::json!({
                "type":"boolean","description":"True to delegate only missing files. Current whole parent pages are skipped. Omit for independent review of all chosen paths."
            });
            if self.services.deliberate_guides() {
                crate::research::review::offer(spec, research_slots == Some(1));
            }
        }
        if self.services.memory_autonomy
            && let Some(spec) = candidates.specs.iter_mut().find(|s| s.name == "task.notes")
            && let Some(properties) = spec.input_schema.get_mut("properties")
            && let Some(ops) = properties
                .get_mut("op")
                .and_then(|op| op.get_mut("enum"))
                .and_then(serde_json::Value::as_array_mut)
        {
            ops.push(serde_json::json!("attention"));
            if self.services.inquiry() {
                ops.push(serde_json::json!("plan"));
            }
            if self.services.deliberate_guides() {
                ops.push(serde_json::json!("assess_guide"));
                if self.checkpoint_store().is_some() {
                    ops.push(serde_json::json!("manage_learning"));
                }
            }
            if self.services.decision_notes() {
                ops.push(serde_json::json!("decision"));
            }
            let receipt = memory_opportunity
                .as_ref()
                .is_some_and(|o| o.proposal.is_some());
            if receipt
                || self.services.learning()
                || self.services.rule_candidates()
                    && self
                        .state
                        .turn
                        .as_ref()
                        .is_some_and(|t| t.evidence_review.has_candidate())
            {
                ops.push(serde_json::json!("retain"));
                let description = if self.services.learning() {
                    "Use retain alone with the exact current candidate token and a new id to keep the offered lesson or receipt locally. No publication."
                } else if receipt {
                    "Retain the offered verification_candidate locally with candidate and a new id. Use alone."
                } else {
                    "Only for retain. Copy unverified_candidate and choose a new task-local id. Optional attention. No publication."
                };
                properties["candidate"] = serde_json::json!({
                    "type":"string","minLength":32,"maxLength":32,
                    "description":description
                });
            }
            if self.services.decision_notes() {
                properties["applies_when"] = serde_json::json!({
                    "type":"string","minLength":1,"maxLength":agent_contracts::MAX_TASK_NOTE_TEXT,
                    "description":"For op=decision only. Save a useful rule with id, expected_revision, text, applies_when, rejected and evidence_paths from whole files visible now. Use single lines, up to 400 characters including labels. Task-local."
                });
                properties["rejected"] = serde_json::json!({
                    "type":"string","minLength":1,"maxLength":agent_contracts::MAX_TASK_NOTE_TEXT,
                    "description":"For decision only. The alternative ruled out by the sources."
                });
            }
            if self.services.deliberate_guides() {
                if self.checkpoint_store().is_some() {
                    properties["action"] = serde_json::json!({
                        "type":"string","enum":["local","pause","resume","forget"],
                        "description":"manage_learning alone after list. Use a guide_learning candidate."
                    });
                    if self.offer_trial_actions()
                        && let Some(actions) = properties["action"]["enum"].as_array_mut()
                    {
                        actions.extend(
                            crate::execution::task_notes::guide_outcomes::trials::ACTIONS
                                .map(|a| serde_json::json!(a)),
                        );
                        actions.extend(
                            self.read_trial_actions()
                                .into_iter()
                                .map(|a| serde_json::json!(a)),
                        );
                    }
                    self.add_method_surface(properties);
                    properties["id"]["description"] = serde_json::json!(
                        "Stable note ID. List by ID to recheck sources or omit for summaries."
                    );
                    properties["expected_revision"]["description"] = serde_json::json!(
                        "0 for creation, current revision for replacement. On list, selects an exact revision by ID."
                    );
                    properties["applies_when"]["description"] = serde_json::json!(
                        "decision only. Give id, expected_revision, text, applies_when, rejected and evidence_paths from visible whole files. Single lines, 400 characters total with labels."
                    );
                }
                properties["candidate"]["description"] = serde_json::json!(
                    "Call alone. Copy id and candidate from lesson_candidate.retain. For assessment use its own token."
                );
                if self.guide_reply_surface() {
                    properties["reply"] = serde_json::json!({
                        "type":"string","minLength":1,"maxLength":agent_contracts::MAX_TOOL_MODEL_CONTENT_CHARS,
                        "description": if self.offer_trial_draft() {
                            "Optional on guide retain or manage_learning when the row names reply_with. Ordinary answer reviewed only after local save."
                        } else {
                            "Optional on guide retain only. Your ordinary answer for review after local save."
                        }
                    });
                }
                properties["verdict"] = serde_json::json!({
                    "type":"string","enum":["useful","defer","retire","reset"],
                    "description":"assess_guide for this task and version. List to reset. No publication or deletion."
                });
            }
            if self.services.inquiry() {
                properties["plan"] = if self.services.transfer() {
                    super::task_notes::inquiry::transfer_schema()
                } else {
                    super::task_notes::inquiry::schema()
                };
            }
            properties["attention"] = serde_json::json!({
                "type":"string","enum":["focus","background","watch","auto"],
                "description":"Optional on put. Change via op=attention with id and expected_revision. Focus prefers one note, background defers it, watch flags changes to bound files, auto resets. Task only."
            });
        }
        if offer_view
            && let Some(spec) = candidates
                .specs
                .iter_mut()
                .find(|spec| spec.name == CONTEXT_MANAGE)
        {
            super::read_view::offer(
                spec,
                self.services.named_views(),
                self.services.resource_version_oracle().is_some(),
                self.mixed_read_view(),
                self.services.view_evidence() && self.checkpoint_store().is_some(),
            );
            if let Some(turn) = self.state.turn.as_ref() {
                super::read_view::offer_plan(turn, spec);
            }
        }
        if self.services.read_together()
            && let Some(turn) = self.state.turn.as_ref()
            && let Some(spec) = candidates
                .specs
                .iter_mut()
                .find(|spec| spec.name == "fs.read")
        {
            super::read_view::offer_on_read(
                turn,
                spec,
                &self.services,
                self.checkpoint_store().is_some(),
            );
        }
        if self.services.deliberate_guides()
            && let Some(spec) = candidates.specs.iter_mut().find(|s| s.name == "fs.read")
        {
            self.offer_method_fit(spec);
            self.offer_search_preference(spec);
        }
        if self.services.deliberate_guides()
            && let Some(spec) = candidates
                .specs
                .iter_mut()
                .find(|s| s.name == "search.grep")
        {
            self.offer_method_exception(spec);
        }
        if self.services.context_choices
            && let Some(spec) = candidates
                .specs
                .iter_mut()
                .find(|spec| spec.name == "fs.read")
            && let Some(props) = spec
                .input_schema
                .get_mut("properties")
                .and_then(|v| v.as_object_mut())
        {
            props.insert("context".into(), serde_json::json!({
                "type":"string","enum":["auto","focus","background"],
                "description":"Optional priority for restoring this exact read after context rolls. Focus prefers the body, background prefers a reference. Does not change file access."
            }));
            if self.mixed_read_view() && self.services.effort_profile().is_some() {
                props["context"]["description"] = serde_json::json!(
                    "Optional priority. With selected ranges, background can replace a seen page by a reference later. This may shorten the shared prefix. Keep key inputs in focus."
                );
            }
            if self.services.follow_fields {
                props.insert("review_fields".into(),serde_json::json!({
                    "type":"array","maxItems":8,"items":{"type":"integer","minimum":1,"maximum":8},
                    "description":"Optional on a single reread of a reviewed source. Keep only listed open difference numbers in order, [] drops the comparison. Omit to keep open fields for up to two rereads."
                }));
            }
        }
        // Keep the operation contract stable across decisions. The first
        // description line survives provider-side schema shortening.
        if self.services.decision_checks {
            for spec in &mut candidates.specs {
                match spec.name.as_str() {
                    agent_contracts::PROJECT_MEMORY_TOOL => {
                        if spec.input_schema["properties"]
                            .get("evidence_paths")
                            .is_some()
                        {
                            continue;
                        }
                        spec.description =
                            "Publish shares or replaces this task note's project version. Withdraw removes it from search."
                                .into();
                        spec.input_schema["properties"]["op"]["description"] = serde_json::json!(
                            "search: query. publish / withdraw: task.notes id + expected_revision and permission. Claims are advisory."
                        );
                        spec.input_schema["properties"]["query"]["description"] =
                            serde_json::json!("For search only.");
                    }
                    "task.notes" => {
                        spec.description = format!(
                            "Task-local put: id, kind, text, expected_revision (0 to create), up to {} sources. List for validity.",
                            agent_contracts::MAX_TASK_NOTE_SOURCES
                        );
                        spec.input_schema["properties"]["text"]["description"] = serde_json::json!(
                            "A lesson can describe its conditions and counterexamples. Sharing via project.memory is separate."
                        );
                    }
                    _ => {}
                }
            }
        }
        if self.services.decision_review == crate::DecisionReview::Choice
            && self.decision_review_context()
            && self.offer_pair_choice()
        {
            for spec in &mut candidates.specs {
                if !matches!(spec.name.as_str(), "fs.write" | "fs.read") {
                    continue;
                }
                let Some(fields) = spec.input_schema["properties"].as_object_mut() else {
                    continue;
                };
                fields.insert("review_decision".into(),serde_json::json!({
                "type":"string","enum":["shared","blind"],
                "description":"Optional second opinion on one task draft. Shared includes the draft, blind uses the original records only. Costs one decision if admitted."
            }));
            }
        }
        // Keep argument definitions independent of decision count. The
        // current-state frame describes the slot; dispatch checks it again.
        // Tool selection, authorization and text-only finalization still apply.
        if self.handoff_choice_context() {
            for spec in &mut candidates.specs {
                let (key, description) = match spec.name.as_str() {
                    "fs.read" => (
                        "review_handoff",
                        "Optional second opinion on changed records from this or an earlier read this turn. Costs one decision when available.",
                    ),
                    "fs.write" if self.offer_pair_choice() => (
                        "review_pair",
                        "Optional check of two documents written together. Compares readback excerpts. Costs one decision when available.",
                    ),
                    _ => continue,
                };
                if let Some(properties) = spec
                    .input_schema
                    .get_mut("properties")
                    .and_then(serde_json::Value::as_object_mut)
                {
                    properties.insert(
                        key.into(),
                        serde_json::json!({"type":"boolean","description":description}),
                    );
                }
            }
        }
        if self.services.file_review
            && let Some(properties) = candidates
                .specs
                .iter_mut()
                .find(|spec| spec.name == "fs.read")
                .and_then(|spec| spec.input_schema.get_mut("properties"))
                .and_then(serde_json::Value::as_object_mut)
        {
            properties.insert("review_question".into(), serde_json::json!({
                "type": "string", "minLength": 1, "maxLength": 400,
                "description": "Optional question for a separate read-only reviewer of this file window. Useful when another interpretation could change your decision. One review per turn when budget allows."
            }));
        }
        if self.autonomous_enabled() {
            for spec in &mut candidates.specs {
                if spec.name == "task.manage"
                    && let Some(properties) = spec
                        .input_schema
                        .get_mut("properties")
                        .and_then(serde_json::Value::as_object_mut)
                {
                    properties.insert(
                        "execution_disposition".into(),
                        agent_contracts::ExecutionDispositionReport::input_schema(),
                    );
                    properties.insert(
                        "final_answer".into(),
                        agent_contracts::ExecutionDispositionReport::final_answer_schema(),
                    );
                }
            }
        }
        crate::surface::bind_validation_references(
            &mut candidates,
            active_task
                .map(|task| task.anchor.validation_checks.as_slice())
                .unwrap_or_default(),
        );
        // Only a new, optional lease requested by this turn can wait
        // outside the normal fit. Never park a dispatcher, host or
        // task-requested tool to make room for something else.
        let deferred_search =
            if revisit_search && self.services.tool_may_omit_from_round("search.grep") {
                candidates
                    .specs
                    .iter()
                    .position(|v| v.name == "search.grep")
                    .map(|at| candidates.specs.remove(at))
            } else {
                None
            };
        let candidate_names: HashSet<String> = candidates
            .specs
            .iter()
            .map(|spec| spec.name.clone())
            .collect();
        let exact_verifier_available = verification_source_tools
            .iter()
            .any(|tool_name| candidate_names.contains(tool_name));

        // Derive typed tool roots from execution need → catalog roles
        // (not hard-coded tool names), then merge them into the explicit
        // requirement set. Derivation is a pure function of the safe-point
        // state and only names tools that exist in the candidate catalog;
        // the explicit task-owned set stays the authority (higher demand
        // ranks win).
        let anchor = active_task.map(|task| &task.anchor);
        let active_tool = self.state.active_tool.as_deref();
        requirements.extend(crate::policy::derive_task_roots(
            crate::policy::TaskRootInput {
                anchor,
                focus_goal: active_task.map(|task| task.goal.as_str()),
                active_tool,
                catalog: &candidates.specs,
                verification_due: verification_due && !exact_verifier_available,
                turn_intent,
                has_failures,
                has_external_context,
            },
        ));
        if anchor.is_some_and(|anchor| !anchor.validation_checks.is_empty()) {
            requirements.push(ToolSurfaceRequirement {
                tool_name: "task.manage".into(),
                demand: ToolSurfaceDemand::PreferSurface,
                reason: "maintain registered validation references".into(),
            });
        }

        // Unsatisfiable MustSurface requirements stay typed as requirements
        // until the refusal decision, so a text-only finalization round can
        // waive them into the audit omissions without losing information.
        let mut unavailable_must: Vec<ToolSurfaceRequirement> = Vec::new();
        let mut unavailable_optional = Vec::new();
        for requirement in &requirements {
            if !candidate_names.contains(requirement.tool_name.as_str()) {
                if requirement.demand == ToolSurfaceDemand::MustSurface {
                    unavailable_must.push(requirement.clone());
                } else {
                    unavailable_optional.push(requirement.clone());
                }
            }
        }

        // A catalog load awaiting its exact call gets the first optional
        // fit, before task preferences. Loaded remains distinct from Selected;
        // this changes neither task requirements nor Core permission/effects.
        let pending_loads = self
            .state
            .turn
            .as_ref()
            .map(|turn| turn.pending_loaded_tools.as_slice())
            .unwrap_or_default();
        use crate::surface::TextOnlyFinalizationReason;
        let text_only = if completion_repair_terminal {
            Some(TextOnlyFinalizationReason::CompletionRepairTerminal)
        } else if self.state.turn.as_ref().is_some_and(|turn| {
            turn.exhausted_grant_denials
                .values()
                .any(|count| *count >= MAX_REPEATED_EXHAUSTED_GRANT_DENIALS)
        }) {
            Some(TextOnlyFinalizationReason::AuthorityGrantExhausted)
        } else if crate::prompt::budget_text_only(agent_contracts::ModelDecisionBudget {
            current_round: model_round,
            max_rounds: self.decision_round_limit(),
        }) {
            Some(TextOnlyFinalizationReason::DecisionBudgetExhausted)
        } else if self.requested_suite_observation().is_some()
            || self.requested_suite_sequence().is_some()
        {
            Some(TextOnlyFinalizationReason::SuiteObservationReply)
        } else if !completion_requested
            && !verification_due
            && unavailable_must.is_empty()
            && self.last_investigation_request()
        {
            Some(TextOnlyFinalizationReason::LastProviderRequest)
        } else {
            None
        };
        let unavailable_closure = completion_closure_only && text_only.is_none();
        let mut surface_plan = RoundSurfacePlan::build_for_decision(
            candidates,
            &requirements,
            pending_loads,
            unavailable_closure,
            |name| self.services.tool_may_omit_from_round(name),
        );
        // The recovery-derived requirement enters as a task-style demand;
        // relabel its provenance so report rows answer "why" truthfully.
        if let Some(request) = self
            .state
            .turn
            .as_ref()
            .and_then(|turn| turn.recovery_surface_request.as_ref())
        {
            surface_plan.mark_recovery_tools(&std::collections::HashSet::from([request
                .tool_name
                .clone()]));
        }
        // One-decision source lifetime: the recovery request is consumed by
        // this surface and cannot re-arm the next decision, whether or not
        // the model calls the tool.
        if let Some(turn) = self.state.turn.as_mut() {
            turn.recovery_surface_request = None;
        }
        // The text-only mode is applied BEFORE the MustSurface gate consults
        // it (BR4): an ordinary execution round fail-closes on a missing
        // required tool, but a text-only finalization round carries no tool
        // execution obligations at all, so the reserved answer must not be
        // blocked by a tool this round will never call.
        match text_only {
            Some(TextOnlyFinalizationReason::CompletionRepairTerminal) => {
                surface_plan.force_completion_finalization()
            }
            Some(TextOnlyFinalizationReason::AuthorityGrantExhausted) => {
                surface_plan.force_authority_finalization()
            }
            Some(TextOnlyFinalizationReason::DecisionBudgetExhausted) => {
                surface_plan.force_budget_finalization()
            }
            Some(TextOnlyFinalizationReason::LastProviderRequest) => {
                surface_plan.force_provider_reply()
            }
            Some(TextOnlyFinalizationReason::SuiteObservationReply) => {
                surface_plan.force_suite_observation_reply()
            }
            None => {}
        }
        if unavailable_closure {
            // One unavailable closure schema cannot block all other work.
            // This does not clear the durable task requirement or waive any
            // unrelated MustSurface tool's availability/approval boundary.
            unavailable_must.retain(|requirement| requirement.tool_name != "task.complete");
            unavailable_optional.retain(|requirement| requirement.tool_name != "task.complete");
        }
        surface_plan
            .source_revisions_mut()
            .task_requirement_revision = task_requirement_revision;
        surface_plan.source_revisions_mut().anchor_revision = anchor.map(|a| a.revision);
        surface_plan.source_revisions_mut().focus_revision =
            self.state.task_id.map(|_| self.state.focus_revision);
        surface_plan
            .source_revisions_mut()
            .execution_policy_revision =
            crate::policy::derive_execution_policy_revision(active_tool);
        for requirement in &unavailable_optional {
            surface_plan.add_unavailable(requirement);
        }
        // BR4: a text-only finalization round waives its unsatisfiable
        // MustSurface requirements instead of refusing; the waived rows stay
        // visible in the audit report rather than vanishing silently.
        if surface_plan.text_only_finalization().is_some() {
            for requirement in &unavailable_must {
                surface_plan.add_unavailable(requirement);
            }
        }

        // BR4: the refusal decision reads the explicit text-only mode from
        // the plan. Ordinary execution rounds stay fail-closed; both
        // text-only finalization reasons (completion-repair terminal and
        // budget text finalization) carry no tool execution obligations
        // and must not be blocked by a required tool they will never call.
        if refuses_for_unavailable_must(surface_plan.text_only_finalization(), &unavailable_must) {
            let surface_revision = match self.issue_surface_revision() {
                Ok(revision) => revision,
                Err(error) => {
                    self.fail_round_preparation("surface_revision", error).await;
                    return;
                }
            };
            let blocked = unavailable_must
                .iter()
                .map(|requirement| ToolSurfaceBlock {
                    tool_name: requirement.tool_name.clone(),
                    demand: requirement.demand,
                    reason: ToolSurfaceBlockReason::Unavailable,
                })
                .collect();
            let report = surface_plan.unsatisfiable_report(
                SurfaceReportContext {
                    turn_id,
                    model_round,
                    surface_revision,
                    estimated_input_tokens: 0,
                    input_budget_tokens: 0,
                },
                ToolSurfaceBlockReason::Unavailable,
                blocked,
            );
            if let Err(error) = self
                .core
                .emit_event(RuntimeEvent::ToolSurfacePlanned { report })
                .await
            {
                // The refusal decision itself could not be journaled: the
                // audit trail must not lose why this round never started.
                self.fail_round_preparation("tool_surface_planned_event", error)
                    .await;
                return;
            }
            // Deliberate refusal, not a fault: settle the applied input and
            // publish a typed failed-turn terminal without fencing.
            let message =
                "the active task requires a tool that is unavailable; refusing to start the model round"
                    .to_string();
            let _ = self
                .core
                .emit_event(RuntimeEvent::Error {
                    message: message.clone(),
                })
                .await;
            self.settle_failed_turn(RuntimeFailureClass::Runtime, false)
                .await;
            return;
        }

        // Compile the bounded schema profiles before anything downstream
        // consumes the plan: the assembled request, the budget checks, the
        // Ready report and the execution snapshot must all describe the
        // same final surface, so the model is never shown a tool that
        // Core's execution surface would reject. A schema-rejected
        // MustSurface requirement is an explicit unsatisfiable refusal,
        // never a silently dropped tool.
        let schema_blocked = surface_plan.compile_schema_profiles();
        if let Some(search) = deferred_search
            && let Some(previous) = self
                .state
                .turn
                .as_ref()
                .and_then(|t| t.tool_surface.as_ref())
        {
            surface_plan.defer_search(search, &previous.specs);
        }
        if !schema_blocked.is_empty() {
            let rejected_names = schema_blocked
                .iter()
                .map(|block| block.tool_name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let surface_revision = match self.issue_surface_revision() {
                Ok(revision) => revision,
                Err(error) => {
                    self.fail_round_preparation("surface_revision", error).await;
                    return;
                }
            };
            let report = surface_plan.unsatisfiable_report(
                SurfaceReportContext {
                    turn_id,
                    model_round,
                    surface_revision,
                    estimated_input_tokens: 0,
                    input_budget_tokens: 0,
                },
                ToolSurfaceBlockReason::Unavailable,
                schema_blocked,
            );
            if let Err(error) = self
                .core
                .emit_event(RuntimeEvent::ToolSurfacePlanned { report })
                .await
            {
                // The refusal decision itself could not be journaled: the
                // audit trail must not lose why this round never started.
                self.fail_round_preparation("tool_surface_planned_event", error)
                    .await;
                return;
            }
            // Deliberate refusal, not a fault: settle the applied input and
            // publish a typed failed-turn terminal without fencing.
            let message = crate::output::bound_error_message(format!(
                "the active task requires a tool whose input schema was rejected by schema compilation ({}); refusing to start the model round",
                rejected_names
            ));
            let _ = self
                .core
                .emit_event(RuntimeEvent::Error {
                    message: message.clone(),
                })
                .await;
            self.settle_failed_turn(RuntimeFailureClass::Runtime, false)
                .await;
            return;
        }

        if surface_plan.mandatory_schema_tokens() > MAX_TOOL_SURFACE_TOKENS {
            let surface_revision = match self.issue_surface_revision() {
                Ok(revision) => revision,
                Err(error) => {
                    self.fail_round_preparation("surface_revision", error).await;
                    return;
                }
            };
            let blocked = surface_plan.mandatory_blocks(ToolSurfaceBlockReason::SchemaBudget);
            let report = surface_plan.unsatisfiable_report(
                SurfaceReportContext {
                    turn_id,
                    model_round,
                    surface_revision,
                    estimated_input_tokens: surface_plan.mandatory_schema_tokens(),
                    input_budget_tokens: MAX_TOOL_SURFACE_TOKENS,
                },
                ToolSurfaceBlockReason::SchemaBudget,
                blocked,
            );
            if let Err(error) = self
                .core
                .emit_event(RuntimeEvent::ToolSurfacePlanned { report })
                .await
            {
                // The refusal decision itself could not be journaled: the
                // audit trail must not lose why this round never started.
                self.fail_round_preparation("tool_surface_planned_event", error)
                    .await;
                return;
            }
            // Deliberate refusal, not a fault: settle the applied input and
            // publish a typed failed-turn terminal without fencing.
            let message = format!(
                "mandatory tool schemas exceed the per-round schema budget ({} > {} tokens); refusing to start the model round",
                surface_plan.mandatory_schema_tokens(),
                MAX_TOOL_SURFACE_TOKENS
            );
            let _ = self
                .core
                .emit_event(RuntimeEvent::Error {
                    message: message.clone(),
                })
                .await;
            self.settle_failed_turn(RuntimeFailureClass::InputBudget, false)
                .await;
            return;
        }

        // 发送窗口与打包窗口分离：SWE-bench 工具轮的 turn frame 必须
        // 能发出去；C 的 working set 仍按内核 pack cap 收。未声明
        // provider 窗口时两者都回退到内核 budget（旧行为）。
        // Token 计量的是确定性 checkpointing 之后真正上线的协议视图
        // （保留尾部 + 有界 checkpoint 注记），与装配器一致。
        let capabilities = self.services.model_capabilities();
        let active_tools_tokens = approx_layer_tokens(&surface_plan.specs());
        let kernel_budget = self.services.context_budget_tokens();
        let send_window = provider_send_window(capabilities.context_window, kernel_budget);
        let pack_window = engine_pack_window(capabilities.context_window, kernel_budget);
        // The output reserve is a hard subtraction: the answer must always
        // have room, and rendering overhead must never eat into it.
        let output_reserve = if capabilities.max_output_tokens > 0 {
            capabilities.max_output_tokens
        } else {
            DEFAULT_OUTPUT_RESERVE
        };
        let proof_surface_available = surface_plan
            .specs()
            .iter()
            .any(|spec| spec.name == "verify.run");
        let (runtime_focus, task_view, base_progress_view, settlement_candidate) = self
            .runtime_prompt_focus(&turn_frame, proof_surface_available)
            .await;
        let project_settlement = self.services.project_settlement();
        let settlement_projection_diagnostics = self.services.settlement_projection_diagnostics();
        // Product requests are budgeted against the arm they actually send.
        // Only an explicitly paired causal diagnostic uses the common,
        // treatment-sized envelope needed to prevent a one-line treatment
        // from indirectly changing context or tool selection.
        let mut budget_progress_view = base_progress_view.clone();
        // Note claims can use spare send capacity. The source-check status
        // is priced separately and survives when the claims are set aside.
        if settlement_packing_projects(
            settlement_candidate,
            project_settlement,
            settlement_projection_diagnostics,
        ) && let Some(progress) = budget_progress_view.as_mut()
        {
            progress.settlement = Some(crate::task::SETTLED_CANDIDATE_PROMPT_LINE.to_string());
        }
        let runtime_focus_frame_tokens = crate::prompt::focus_frame_tokens_with_input(
            runtime_focus.as_ref(),
            task_view.as_ref(),
            budget_progress_view.as_ref(),
            &turn_frame.user_message,
        )
        .saturating_add(
            self.model_output_preparation_note(budget_progress_view.as_ref())
                .map_or(0, |note| crate::budget::model_message_tokens(&[note])),
        );
        // Start with the extra complete exchanges that the provider's send
        // headroom can carry. Before asking Context to materialize, price the
        // actual request with an empty Context frame and the same progress,
        // protocol-body cache and tool surface the final assembler will use.
        // A large recent tool result can exceed the send window even when
        // the Context frame is empty; in that case checkpoint whole older
        // exchanges until the fixed request fits. Doing this *before* the
        // Context query keeps its visible-body hints aligned with the final
        // turn projection instead of silently invalidating them afterward.
        let mut retained_turn_exchanges = crate::budget::retained_turn_exchanges_for_layout(
            &turn_frame,
            send_window.saturating_sub(pack_window),
            self.services.prompt_layout(),
        );
        let input_budget = send_window.saturating_sub(output_reserve);
        let headroom_retention = retained_turn_exchanges;
        while retained_turn_exchanges > 0 {
            let (minimal_input, _) = self.assemble_model_input(
                &self.assembler,
                runtime_focus.as_ref(),
                task_view.as_ref(),
                budget_progress_view.as_ref(),
                &MaterializedContext::default(),
                &turn_frame,
                retained_turn_exchanges,
                surface_plan.specs().to_vec(),
                false,
                false,
                0,
                0,
            );
            if pack_estimate(&minimal_input, self.services.price_dense_input()) <= input_budget {
                break;
            }
            if retained_turn_exchanges==1 && turn_frame.steps.iter().rev().any(|step| {
                matches!(step, agent_contracts::TurnFrameStep::AssistantToolCalls {response_state:Some(state),..} if state.items.iter().any(|item| item["type"]=="reasoning"))
            }) {
                // Final packing can compact opaque items without erasing the
                // latest call/result exchange and its public explanation.
                break;
            }
            retained_turn_exchanges -= 1;
        }
        if retained_turn_exchanges < headroom_retention {
            let segmented = crate::budget::segmented_turn_exchanges_with_cap(
                &turn_frame,
                retained_turn_exchanges,
                self.services.prompt_layout(),
            );
            if segmented < retained_turn_exchanges {
                // The guard's tighter envelope owns this selection. Price
                // the full proposal: checkpoint receipts/body-cache views
                // need not get cheaper merely because fewer groups remain.
                let (candidate, _) = self.assemble_model_input(
                    &self.assembler,
                    runtime_focus.as_ref(),
                    task_view.as_ref(),
                    budget_progress_view.as_ref(),
                    &MaterializedContext::default(),
                    &turn_frame,
                    segmented,
                    surface_plan.specs().to_vec(),
                    false,
                    false,
                    0,
                    0,
                );
                if pack_estimate(&candidate, self.services.price_dense_input()) <= input_budget {
                    retained_turn_exchanges = segmented;
                }
            }
        }
        if self.services.range_views() {
            self.project_ranges(&mut turn_frame);
        }
        // Only shorten old text after a previous packed request actually
        // rolled. The first retained prefix can keep growing unchanged.
        if let Some(turn) = self
            .state
            .turn
            .as_ref()
            .filter(|turn| turn.background_roll_seen)
        {
            self.compact_background_read_history(turn, &mut turn_frame);
        }
        let turn_frame_tokens = crate::budget::model_message_tokens(
            &turn_frame.checkpointed_messages(retained_turn_exchanges),
        );
        // Complete exchanges retained in the provider-only send headroom are
        // paid by that headroom, not charged to Context's smaller pack window.
        // The final assembler still checks the full request against the
        // provider send limit using the actual (unreduced) turn frame.
        let turn_frame_tokens_charged_to_pack =
            turn_frame_tokens.saturating_sub(send_window.saturating_sub(pack_window));
        let model_budget = ModelBudget::compute(
            pack_window,
            output_reserve,
            self.assembler.system_prompt_tokens(),
            runtime_focus_frame_tokens,
            turn_frame_tokens_charged_to_pack,
            active_tools_tokens,
        );
        let materialize_started = std::time::Instant::now();
        // 当前活跃任务锚的根声明投影：PromptRequired 的声明会强制条目进帧。
        // TaskAnchorView 和 Focus 由 PromptAssembler 从 TaskManager 取，
        // 不再经引擎 materialize 回传。hints.task 仍投影给引擎内部使用。
        let anchor_roots = self
            .state
            .tasks
            .active()
            .and_then(|task_id| self.state.tasks.get(task_id))
            .map(|task| crate::task::anchor_root_claims(&task.anchor))
            .unwrap_or_default();
        let foreground_resources = related_foreground_resources(
            base_progress_view.as_ref(),
            self.foreground_resource_hints(&turn_frame, &current_input),
        );
        let retained_context =
            crate::prompt::retained_context_projections(&turn_frame, retained_turn_exchanges);
        // Optional read feedback may use leftover send space after the
        // evidence is materialized. It must never reduce the engine's
        // allocation and exclude a required body before final packing.
        let context_budget = model_budget.context_frame_budget;
        let query = ContextQuery {
            current_input: current_input.clone(),
            budget_tokens: context_budget,
            hints: ContextHints {
                prior_reply_to,
                prior_reply_mode,
                max_selected_items: Some(CONTEXT_CONSUMPTION_ACK_ITEM_CAP),
                anchor_roots,
                task: task_view.as_ref().map(TaskAnchorView::context_hint),
                checked_files: base_progress_view
                    .as_ref()
                    .map(|view| view.checked_files.clone())
                    .unwrap_or_default(),
                visible_body_identities: retained_context.identities,
                visible_body_windows: retained_context.windows,
                user_text_projection_costs: crate::prompt::user_text_projection_costs(
                    task_view.as_ref(),
                    &turn_frame,
                ),
                receipt_projection_costs: retained_context.receipt_costs,
                foreground_resources,
                foreground_token_limit: None,
            },
        };
        let plan = ModelRoundPlan {
            early_budget_refresh,
            memory_opportunity,
            memory_watch,
            prior_reply_to,
            prior_reply_mode,
            turn_id,
            model_round,
            turn_frame,
            retained_turn_exchanges,
            budget_repack_passes: 0,
            run_input_pack_target: None,
            runtime_focus,
            task_view,
            base_progress_view,
            settlement_candidate,
            project_settlement,
            settlement_projection_diagnostics,
            materialize_started,
            output_reserve,
            send_window,
            surface_plan,
            proof_surface_available,
        };
        // The engine preview runs in the existing operation lane with its
        // own preparation deadline. Cancel/Stop remain responsive while the
        // plan is parked; only its fenced completion can resume this tail.
        // The query is cloned here — the Actor plans, fences and commits.
        self.spawn_materialization(query, plan, op_tx);
    }

    /// Consume the fenced preview without re-entering the command loop.
    /// The admission checks still run exactly where each debit is observed.
    pub(super) async fn continue_model_operation_after_materialize(
        &mut self,
        plan: ModelRoundPlan,
        foreground_budget: usize,
        result: AgentResult<MaterializedContext>,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) {
        let next = self
            .boxed_materialized_round(plan, foreground_budget, result, op_tx)
            .await;
        match next {
            AfterMaterialization::Done => {}
            AfterMaterialization::PreparationFailed(phase, error) => {
                self.fail_round_preparation(phase, error).await;
            }
            AfterMaterialization::Abort => self.settle_aborted_turn().await,
            AfterMaterialization::Refused(class) => self.settle_failed_turn(class, false).await,
            AfterMaterialization::Stop(reason) => self.stop_autonomous_admission(reason).await,
            AfterMaterialization::Review(packet) => {
                if !self.yield_to_steering(0, op_tx).await {
                    self.dispatch_evidence_review(*packet, op_tx).await;
                }
            }
        }
    }

    fn boxed_materialized_round<'a>(
        &'a mut self,
        plan: ModelRoundPlan,
        foreground_budget: usize,
        result: AgentResult<MaterializedContext>,
        op_tx: &'a mpsc::Sender<OperationCompletion>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = AfterMaterialization> + Send + 'a>>
    {
        Box::pin(self.prepare_materialized_round(plan, foreground_budget, result, op_tx))
    }

    async fn prepare_materialized_round(
        &mut self,
        plan: ModelRoundPlan,
        foreground_budget: usize,
        result: AgentResult<MaterializedContext>,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) -> AfterMaterialization {
        let materialized = match result {
            Ok(materialized) => materialized,
            Err(error) => {
                // Materialize advances engine clocks and may run through the
                // process adapter: a failure here leaves the engine state
                // unprovable, so fence instead of retrying blind.
                return AfterMaterialization::PreparationFailed("context_materialize", error);
            }
        };
        if self.yield_to_steering(0, op_tx).await {
            return AfterMaterialization::Done;
        }
        if let Err(error) = materialized.validate_materialization_for_budget(foreground_budget) {
            // Concrete and test context engines share this in-process trust
            // boundary. Reject an oversized, malformed or unowned frame
            // before it can be cloned into the durable event stream or sent
            // to the provider.
            return AfterMaterialization::PreparationFailed("context_materialization", error);
        }
        let verified_closeout = if materialized.required_misses.is_empty()
            && let Some(progress) = plan
                .base_progress_view
                .as_ref()
                .filter(|progress| crate::prompt::ordinary_receipt_can_be_foregrounded(progress))
        {
            let receipt = self.verified_closeout_receipt(progress).await;
            if self.yield_to_steering(0, op_tx).await {
                return AfterMaterialization::Done;
            }
            receipt
        } else {
            None
        };
        let ModelRoundPlan {
            early_budget_refresh,
            memory_opportunity,
            memory_watch,
            prior_reply_to,
            prior_reply_mode,
            turn_id,
            model_round,
            turn_frame,
            mut retained_turn_exchanges,
            budget_repack_passes,
            run_input_pack_target,
            runtime_focus,
            task_view,
            mut base_progress_view,
            settlement_candidate,
            project_settlement,
            settlement_projection_diagnostics,
            materialize_started,
            output_reserve,
            send_window,
            mut surface_plan,
            proof_surface_available,
        } = plan;
        let materialize_ms = materialize_started.elapsed().as_millis() as u64;
        // Runtime final guard: the engine priced the working-set content,
        // but the assembler's rendering overhead (section headers, per-item
        // frame labels) is the runtime's share. The assembled request must
        // fit the *send* input budget — the provider window minus the
        // output reserve — because the answer must always have room. Trim
        // the context frame until it fits; if the fixed layers alone
        // (system + turn + tools) still overshoot, omit optional schemas
        // from this round snapshot; a request whose mandatory fixed layers
        // still do not fit is a hard error, never a lifecycle mutation or
        // silently over-budget send.
        let max_input_budget = send_window.saturating_sub(output_reserve);
        let mut materialized = materialized;
        if self
            .state
            .turn
            .as_ref()
            .is_some_and(|turn| turn.reply_evidence.just_refreshed_source(&turn_frame))
        {
            focus_context_on_refreshed_reply(&turn_frame.user_message, &mut materialized);
        }
        let background_reference_ids =
            self.compact_optional_background_context(&turn_frame, &mut materialized);
        // A miss discovered by this exact final materialization invalidates
        // the pre-materialization settlement observation for the request
        // being prepared. Packing may still reserve the line, but neither
        // arm claims the task is settled until all required bodies landed.
        let candidate_before_materialization = settlement_candidate;
        let mut settlement_candidate =
            settlement_candidate && materialized.required_misses.is_empty();
        let (mut treatment_progress_view, mut progress_view) = settlement_progress_views(
            &base_progress_view,
            settlement_candidate,
            project_settlement,
            settlement_projection_diagnostics,
        );
        let mut packing_progress_view = if settlement_projection_diagnostics {
            treatment_progress_view.clone()
        } else {
            progress_view.clone()
        };
        let active_anchor_revision = self
            .state
            .tasks
            .active()
            .and_then(|task_id| self.state.tasks.get(task_id))
            .map(|task| task.anchor.revision)
            .unwrap_or_default();
        // T1 (R1): required-body classification is snapshotted once against
        // the frame AS MATERIALIZED, so a candidate's class does not depend
        // on which copies earlier packing iterations already removed (two
        // projections of one required id stay required until one of them is
        // recorded as the miss).
        let pack_required_item_ids = materialized.required_item_ids.clone();
        let is_pack_required = |item: &MaterializedItem| {
            item.retention == ContextRetention::Pinned
                || pack_required_item_ids.contains(&item.item_id)
        };
        // T1 (R2): the packing counterfactual follows the live candidate
        // fact, and the single recompute step below re-reads it after every
        // mutation, so the counts can never outlive the projection state
        // they were derived from.
        let mut external_refs_kept = materialized.external.len();
        let mut restored_body_limit = agent_contracts::MAX_VISIBLE_BODY_WINDOWS;
        let mut include_read_feedback = crate::prompt::fs_read_feedback_tokens_for_request_keep(
            &turn_frame,
            retained_turn_exchanges,
            progress_view.as_ref(),
        ) > 0;
        let mut final_inputs = self.reassemble_final_pack_inputs(
            runtime_focus.as_ref(),
            task_view.as_ref(),
            progress_view.as_ref(),
            packing_progress_view.as_ref(),
            &materialized,
            &turn_frame,
            retained_turn_exchanges,
            surface_plan.specs().to_vec(),
            include_read_feedback,
            true,
            external_refs_kept,
            restored_body_limit,
            settlement_packing_requires_counterfactual(
                settlement_candidate,
                project_settlement,
                settlement_projection_diagnostics,
            ),
        );
        // Use spare capacity only after the Context preview. Keeping a
        // small earlier exchange can preserve the wire prefix for the next
        // few requests. The selected Context bodies, all recent exchanges,
        // and the final admission checks still apply.
        if budget_repack_passes == 0
            && materialized.required_misses.is_empty()
            && verified_closeout.is_none()
            && let Some(extended_keep) = crate::budget::extend_protocol_segment(
                &turn_frame,
                retained_turn_exchanges,
                self.services.prompt_layout(),
            )
        {
            let extended = self.reassemble_final_pack_inputs(
                runtime_focus.as_ref(),
                task_view.as_ref(),
                progress_view.as_ref(),
                packing_progress_view.as_ref(),
                &materialized,
                &turn_frame,
                extended_keep,
                surface_plan.specs().to_vec(),
                include_read_feedback,
                true,
                external_refs_kept,
                restored_body_limit,
                settlement_packing_requires_counterfactual(
                    settlement_candidate,
                    project_settlement,
                    settlement_projection_diagnostics,
                ),
            );
            // Bound additional input even when the provider window is large.
            let old_total = final_inputs.actual.total.max(final_inputs.packed_total());
            let extended_total = extended.actual.total.max(extended.packed_total());
            if extended_total <= max_input_budget.min(old_total.saturating_add(384)) {
                retained_turn_exchanges = extended_keep;
                final_inputs = extended;
            }
        }
        // COST-3 (D04): the tracked totals are derived ONCE per assembly and
        // tracked inside `final_inputs` — the loop below never re-serializes
        // the message list outside the recompute step, and `approx_tokens`
        // remains the engine's own heuristic while the final refusal keeps
        // its conservative margin.
        let mut packed_now = final_inputs.packed_total();
        let evidence_review = Box::pin(self.refreshed_evidence_review_report()).await;
        let complete_limits = evidence_review
            .as_ref()
            .and_then(|review| review.complete_limits_note());
        let limits_tokens = complete_limits.as_ref().map_or(0, |note| {
            crate::budget::model_message_tokens(std::slice::from_ref(note))
        });
        // Reserve the compact verified note only when it can support direct
        // delivery. Required evidence still has the full provider budget.
        let text_delivery = surface_plan.text_only_finalization().is_some();
        let compact_closeout = verified_closeout
            .as_ref()
            .map(|receipt| receipt.message(None, text_delivery));
        let reserve_current_receipt = verified_closeout
            .as_ref()
            .is_some_and(VerifiedCloseoutReceipt::supports_direct_delivery)
            && materialized.required_misses.is_empty()
            && progress_view
                .as_ref()
                .is_some_and(crate::prompt::ordinary_receipt_can_be_foregrounded);
        // Prefer an observed project claim with its provenance to optional
        // repetition. Never displace a required body or an execution receipt
        // merely to fit this view. Reprice the final version below.
        let block_reserve = final_inputs
            .actual
            .body_cache_stats
            .project_preview
            .as_deref()
            .map_or(0, |(_, text)| {
                let msg = crate::prompt::context_blocks::as_message(text.clone());
                let layer = std::slice::from_ref(&msg);
                crate::budget::model_message_tokens(layer)
                    .saturating_add(crate::prompt::context_blocks::density_reserve(layer))
                    .saturating_add(8)
            });
        let ordinary_target = if reserve_current_receipt {
            // Trim optional context to make room for a compact receipt.
            // A required body still outranks this reservation.
            let receipt_tokens = compact_closeout.as_ref().map_or(0, |receipt| {
                crate::budget::model_message_tokens(std::slice::from_ref(receipt))
            });
            max_input_budget.saturating_sub(receipt_tokens)
        } else {
            max_input_budget
        }
        .saturating_sub(limits_tokens)
        .saturating_sub(block_reserve)
        .min(run_input_pack_target.unwrap_or(usize::MAX));
        let repacking_for_wire = run_input_pack_target.is_some();
        // An explicit maintenance request should still be usable after
        // many turns. Only spend space from optional history and references.
        // Do not replace a closeout receipt, read, schema or required item.
        let list_space = if !reserve_current_receipt
            && !repacking_for_wire
            && materialized.required_misses.is_empty()
            && !self.round_verification().is_some_and(|p| p.due)
        {
            let space = self.method_list_space(surface_plan.specs(), max_input_budget);
            // A requested plan can need a compact gap warning after the
            // first read. Like a listing it may displace optional history
            // and references only. Never reserve its full file bodies.
            if self.state.turn.as_ref().is_some_and(|t| {
                t.view_usage.pending_plan.is_some()
                    && t.view_usage.selection_revision == Some(t.execution.directive_revision)
                    && super::read_view::plan_receipt_due(t)
            }) {
                space.max((max_input_budget / 16).min(208))
            } else {
                space
            }
        } else {
            0
        };
        let packing_target = ordinary_target.min(max_input_budget.saturating_sub(list_space));
        // Keep the interval obligations even after their duplicate descriptors
        // leave the frame. Trimming restoration later must preserve the exact
        // coverage that justified those removals.
        let covered_required_windows: std::collections::BTreeSet<_> =
            if packed_now > packing_target && final_inputs.restored_body_count() > 0 {
                let windows = &final_inputs.actual.body_cache_stats.file_body_windows;
                materialized
                    .items
                    .iter()
                    .chain(&materialized.foreground)
                    .filter(|item| {
                        (is_pack_required(item)
                            || (self.services.price_dense_input()
                                && is_required_context_body(&materialized, item)))
                            && crate::prompt::omit_selected_file_body(item, windows)
                    })
                    .filter_map(|item| {
                        Some((
                            item.file_path.clone()?,
                            item.file_revision.clone()?,
                            item.file_start_line,
                            item.file_end_line,
                        ))
                    })
                    .collect()
            } else {
                Default::default()
            };
        let deferred_notes = if packed_now > ordinary_target {
            final_inputs.take_task_notes()
        } else {
            None
        };
        let include_task_note_claims = deferred_notes.is_none();
        if !include_task_note_claims {
            packed_now = final_inputs.packed_total();
        }
        let may_trim_external_refs = reserve_current_receipt
            || run_input_pack_target.is_some()
            || next_budget_repack_keep(&turn_frame, retained_turn_exchanges, budget_repack_passes)
                .is_none();
        let mut may_trim_restored_bodies = true;
        while packed_now > packing_target {
            let hard_pressure = packed_now > max_input_budget;
            // Navigation is optional exposure, not stored-body ownership.
            // Keep the engine-ranked prefix before displacing required evidence.
            let only_for_list = packed_now <= ordinary_target;
            if (only_for_list || may_trim_external_refs) && external_refs_kept > 0 {
                external_refs_kept -= 1;
                final_inputs
                    .limit_external_refs(materialized.external.as_slice(), external_refs_kept);
                packed_now = final_inputs.packed_total();
                continue;
            }
            let candidate = if only_for_list {
                let Some(history) = list_history_candidate(&materialized, is_pack_required) else {
                    break;
                };
                Some(history)
            } else {
                largest_final_pack_candidate(
                    &materialized,
                    (hard_pressure || repacking_for_wire)
                        .then(|| surface_plan.peek_provider_budget_omission_candidate())
                        .flatten(),
                    &final_inputs.actual.body_cache_stats.file_body_windows,
                )
            };
            let before_schema = self.services.price_dense_input()
                && candidate
                    .as_ref()
                    .is_some_and(|c| c.partition == FinalPackPartition::OptionalSchema);
            if (hard_pressure || repacking_for_wire || block_reserve > 0)
                && may_trim_restored_bodies
                && (before_schema || candidate.as_ref().is_none_or(|row| row.required))
                && let Some(smaller) = final_inputs.restored_body_count().checked_sub(1)
            {
                let reduced = self.reassemble_final_pack_inputs(
                    runtime_focus.as_ref(),
                    task_view.as_ref(),
                    progress_view.as_ref(),
                    packing_progress_view.as_ref(),
                    &materialized,
                    &turn_frame,
                    retained_turn_exchanges,
                    surface_plan.specs().to_vec(),
                    include_read_feedback,
                    include_task_note_claims,
                    external_refs_kept,
                    smaller,
                    settlement_packing_requires_counterfactual(
                        settlement_candidate,
                        project_settlement,
                        settlement_projection_diagnostics,
                    ),
                );
                if covered_required_windows
                    .iter()
                    .all(|(path, revision, start, end)| {
                        agent_contracts::visible_body_windows_cover(
                            &reduced.actual.body_cache_stats.file_body_windows,
                            path,
                            Some(revision),
                            *start,
                            *end,
                        )
                    })
                {
                    restored_body_limit = smaller;
                    final_inputs = reduced;
                    packed_now = final_inputs.packed_total();
                    continue;
                }
                may_trim_restored_bodies = false;
            }
            // Remove optional redundant/history content before actionable
            // read feedback. Required evidence still outranks advice.
            if include_read_feedback && candidate.as_ref().is_none_or(|row| row.required) {
                include_read_feedback = false;
                final_inputs.omit_read_feedback();
                packed_now = final_inputs.packed_total();
                continue;
            }
            // T1 (R1): ONE candidate view across selected bodies, foreground
            // bodies and omitable optional schemas. Optional content
            // anywhere goes before required content, so the partition
            // execution order can no longer sacrifice a required body while
            // another partition still holds a droppable optional candidate.
            // When only required candidates remain, the hard provider
            // budget still wins, but each removal becomes an explicit
            // `BudgetExcluded` miss — never a silent loss and never
            // fabricated coverage. A remainder whose mandatory layers still
            // overshoot is refused after the loop, never sent.
            let Some(candidate) = candidate else {
                break;
            };
            if !hard_pressure && candidate.required {
                break;
            }
            match candidate.partition {
                FinalPackPartition::SelectedBody => {
                    let dropped = materialized.items.remove(candidate.index);
                    let dropped_tokens = selected_body_tokens(&materialized, &dropped);
                    // S2a: whether a required miss was recorded (no covering
                    // evidence) or the obligation was picked up by a covering
                    // record, the physical record is gone from `items` — the
                    // dropped id can no longer be required to be physically
                    // present.
                    materialized
                        .required_item_ids
                        .retain(|item_id| *item_id != dropped.item_id);
                    if record_final_pack_drop(
                        &mut materialized,
                        &dropped,
                        is_pack_required(&dropped),
                        active_anchor_revision,
                        &final_inputs.actual.body_cache_stats.file_body_windows,
                    ) {
                        // A required miss was appended (no covering evidence).
                    }
                    materialized
                        .selected
                        .retain(|selection| selection.item_id != dropped.item_id);
                    materialized.approx_tokens =
                        materialized.approx_tokens.saturating_sub(dropped_tokens);
                }
                FinalPackPartition::ForegroundBody => {
                    let dropped = materialized.foreground.remove(candidate.index);
                    // S2a: same rule as SelectedBody — the physical record
                    // is gone, so the dropped id leaves required_item_ids
                    // whether a miss was recorded or coverage satisfied the
                    // obligation.
                    materialized
                        .required_item_ids
                        .retain(|item_id| *item_id != dropped.item_id);
                    if record_final_pack_drop(
                        &mut materialized,
                        &dropped,
                        is_pack_required(&dropped),
                        active_anchor_revision,
                        &final_inputs.actual.body_cache_stats.file_body_windows,
                    ) {
                        // A required miss was appended.
                    }
                    materialized.approx_tokens = materialized
                        .approx_tokens
                        .saturating_sub(approx_tokens(&dropped.content));
                }
                FinalPackPartition::OptionalSchema => {
                    // Round-local omission of exactly the peeked candidate.
                    // Provider token pressure must never unload a catalog
                    // entry, bump its generation or make a later,
                    // larger-budget round forget the tool; the trimmed
                    // snapshot remains the one source for prompt assembly,
                    // accounting and tool-call validation in this round.
                    let omitted = surface_plan.omit_largest_for_provider_budget();
                    debug_assert!(
                        omitted.is_some(),
                        "the peered schema candidate {} vanished",
                        candidate.identity
                    );
                    let final_proof_surface_available = surface_plan
                        .specs()
                        .iter()
                        .any(|spec| spec.name == "verify.run");
                    if final_proof_surface_available != proof_surface_available {
                        self.project_completion_repair(
                            &mut base_progress_view,
                            final_proof_surface_available,
                        );
                        (treatment_progress_view, progress_view) = settlement_progress_views(
                            &base_progress_view,
                            settlement_candidate,
                            project_settlement,
                            settlement_projection_diagnostics,
                        );
                        packing_progress_view = if settlement_projection_diagnostics {
                            treatment_progress_view.clone()
                        } else {
                            progress_view.clone()
                        };
                    }
                }
            }
            final_inputs = self.reassemble_final_pack_inputs(
                runtime_focus.as_ref(),
                task_view.as_ref(),
                progress_view.as_ref(),
                packing_progress_view.as_ref(),
                &materialized,
                &turn_frame,
                retained_turn_exchanges,
                surface_plan.specs().to_vec(),
                include_read_feedback,
                include_task_note_claims,
                external_refs_kept,
                restored_body_limit,
                settlement_packing_requires_counterfactual(
                    settlement_candidate,
                    project_settlement,
                    settlement_projection_diagnostics,
                ),
            );
            packed_now = final_inputs.packed_total();
        }

        // Runtime trimming itself may have displaced a required body and
        // appended `BudgetExcluded`. Revoke the projected fact on the exact
        // request being sent. Once the candidate is revoked there is no
        // treatment exposure to compare, so a diagnostic off-arm probe is
        // dropped as well instead of retaining a second large input.
        // T1 (R2): the revoked projection changes the published request, so
        // the SAME recompute step rebuilds it together with every count —
        // the previous code left `input_total`/`packing_total` at their
        // pre-revocation values here.
        if settlement_candidate && !materialized.required_misses.is_empty() {
            settlement_candidate = false;
            (treatment_progress_view, progress_view) = settlement_progress_views(
                &base_progress_view,
                false,
                project_settlement,
                settlement_projection_diagnostics,
            );
            packing_progress_view = if settlement_projection_diagnostics {
                treatment_progress_view.clone()
            } else {
                progress_view.clone()
            };
            final_inputs = self.reassemble_final_pack_inputs(
                runtime_focus.as_ref(),
                task_view.as_ref(),
                progress_view.as_ref(),
                packing_progress_view.as_ref(),
                &materialized,
                &turn_frame,
                retained_turn_exchanges,
                surface_plan.specs().to_vec(),
                include_read_feedback,
                include_task_note_claims,
                external_refs_kept,
                restored_body_limit,
                settlement_packing_requires_counterfactual(
                    settlement_candidate,
                    project_settlement,
                    settlement_projection_diagnostics,
                ),
            );
        }
        let mut seed_refill = false;
        // Try a bounded alternative only after pricing the ordinary pack.
        // Keep the latest batch intact. Older pure reads may be restored as
        // exact pages if this adds coverage without losing any existing page.
        if self.services.read_balance()
            && budget_repack_passes == 0
            && final_inputs.counterfactual.is_none()
            && !settlement_candidate
            && !settlement_projection_diagnostics
            && materialized.required_misses.is_empty()
            && deferred_notes.is_none()
            && verified_closeout.is_none()
            && evidence_review.is_none()
            && retained_turn_exchanges > 0
            && final_inputs.actual.input.turn_checkpoint.is_some()
            && let Some(turn) = self.state.turn.as_ref()
            && let Some(reads) = super::read_view::ReadCheck::refill(turn)
        {
            let original = &final_inputs.actual.body_cache_stats.file_body_windows;
            let missing = reads.missing(turn, original);
            let tail = &final_inputs.actual.input.turn_frame;
            let holding = super::read_view::ReadCheck::held(turn).is_some();
            if !missing.is_empty()
                && let Some(keep) = super::read_view::refill::keep_tail(tail, holding)
            {
                let assembler = self.assembler.clone().with_read_balance(true);
                let mut alternative = turn_frame.clone();
                let excerpts =
                    self.refill_excerpts(turn, &mut alternative, original, &missing, keep);
                for limit in (1..=8.min(original.len() + missing.len())).rev() {
                    let (input, stats) = self.assemble_model_input(
                        &assembler,
                        runtime_focus.as_ref(),
                        task_view.as_ref(),
                        progress_view.as_ref(),
                        &materialized,
                        &alternative,
                        keep,
                        surface_plan.specs().to_vec(),
                        include_read_feedback,
                        include_task_note_claims,
                        external_refs_kept,
                        limit,
                    );
                    if !super::read_view::refill::improves(
                        original,
                        &stats.file_body_windows,
                        &missing,
                        &excerpts,
                    ) {
                        continue;
                    }
                    let candidate =
                        FinalPackView::priced(input, stats, self.services.price_dense_input());
                    if candidate.total <= packing_target {
                        final_inputs.actual = candidate;
                        retained_turn_exchanges = keep;
                        seed_refill = self.services.hold_reads && !holding;
                        break;
                    }
                }
            }
        }
        // The empty-frame estimate preceding materialization cannot price
        // an engine's auxiliary catalog, required-miss notices, or changed
        // body restoration. If that actual frame still does not fit, shrink
        // only complete settled protocol exchanges and ask Context again.
        // Old visible-body hints are no longer true after changing keep.
        // Keep the latest public protocol exchange when only its opaque
        // continuation exceeds the window; do not compact the whole exchange
        // to zero before trying whole-item continuation compaction.
        if final_inputs.packed_total() > max_input_budget {
            final_inputs.fit_continuation_window(max_input_budget.saturating_sub(96));
        }
        let required_budget_miss = materialized
            .required_misses
            .iter()
            .any(|miss| miss.reason == ContextMaterializationMissReason::BudgetExcluded);
        if (final_inputs.packed_total() > max_input_budget || required_budget_miss)
            && let Some(next_keep) =
                next_budget_repack_keep(&turn_frame, retained_turn_exchanges, budget_repack_passes)
        {
            let next_pass = budget_repack_passes + 1;
            if let Err(error) = self.core.emit_warning(format!(
                "model round {model_round} input preparation repack {next_pass}/{MAX_BUDGET_REPACK_PASSES}: protocol keep setting {retained_turn_exchanges} -> {next_keep}, complete settled exchanges only; no model or tool retry"
            )).await {
                return AfterMaterialization::PreparationFailed("input_budget_repack_event",error);
            }
            let proof_surface_available = surface_plan
                .specs()
                .iter()
                .any(|spec| spec.name == "verify.run");
            let next_plan = ModelRoundPlan {
                early_budget_refresh,
                memory_opportunity,
                memory_watch,
                prior_reply_to,
                prior_reply_mode,
                turn_id,
                model_round,
                turn_frame,
                retained_turn_exchanges: next_keep,
                budget_repack_passes: next_pass,
                run_input_pack_target,
                runtime_focus,
                task_view,
                base_progress_view,
                settlement_candidate: candidate_before_materialization,
                project_settlement,
                settlement_projection_diagnostics,
                materialize_started,
                output_reserve,
                send_window,
                surface_plan,
                proof_surface_available,
            };
            let query = self.repacked_context_query(&next_plan);
            self.spawn_materialization(query, next_plan, op_tx);
            return AfterMaterialization::Done;
        }
        let late_state_start = final_inputs.actual.input.current_state_frame.len();
        let review_receipt = evidence_review
            .as_ref()
            .and_then(|review| review.current_receipt())
            .map(str::to_owned);
        let mut closeout_reference = None;
        if evidence_review
            .as_ref()
            .is_none_or(|review| review.source_current())
            && materialized.required_misses.is_empty()
            && progress_view
                .as_ref()
                .is_some_and(crate::prompt::ordinary_receipt_can_be_foregrounded)
            && let Some(receipt) = verified_closeout
        {
            let note = receipt.message(
                (!repacking_for_wire).then_some(&final_inputs.actual.input.turn_frame),
                text_delivery,
            );
            let included = final_inputs.append_message_if_fits(&note, max_input_budget, |input| {
                &mut input.current_state_frame
            });
            if included
                || compact_closeout.as_ref().is_some_and(|compact| {
                    final_inputs.append_message_if_fits(compact, max_input_budget, |input| {
                        &mut input.current_state_frame
                    })
                })
            {
                closeout_reference = Some(receipt.reference);
            }
        }
        // Packing may have removed a large optional body after temporarily
        // setting the note projection aside. Reuse only spare space in the
        // final frame, without displacing any retained evidence.
        let restored_notes =
            deferred_notes.and_then(|notes| final_inputs.restore_task_notes(notes, packing_target));
        if let Some(note) = self
            .state
            .turn
            .as_ref()
            .and_then(|turn| turn.round_snapshot.as_ref())
            .and_then(|snapshot| snapshot.failed_recipe.as_ref())
            .and_then(|failure| {
                crate::prompt::recipe_failure_note(failure, &final_inputs.actual.input)
            })
        {
            final_inputs.append_message_if_fits(&note, max_input_budget, |input| {
                &mut input.current_state_frame
            });
        }
        // Reserve the parent's packed evidence before optional review and
        // discovery. A trusted wire quote also covers escaping and overhead.
        // The local repack target only sizes optional context. Price the
        // handoff against the provider window and the actual remaining wire budget.
        let extra_note_limit = max_input_budget;
        let compact_review_parent = self.uses_compact_review_parent()
            && reserve_current_receipt
            && review_receipt.is_some()
            && self.report_only_directive().is_some()
            && !self.unresolved_procedural_verification();
        if compact_review_parent {
            for view in final_inputs.views_mut() {
                if super::evidence_review::compact_review_parent_schema(&mut view.input) {
                    view.total = view.cost();
                }
            }
        }
        let mut wire =
            Box::pin(self.closeout_wire_room(&final_inputs.actual.input, early_budget_refresh))
                .await;
        let evidence_review = evidence_review.filter(|review| {
            review.matches_parent(
                &final_inputs.actual.input,
                &final_inputs.actual.body_cache_stats.file_body_windows,
            )
        });
        let has_review = evidence_review.is_some();
        let review_source_current = evidence_review
            .as_ref()
            .is_some_and(|review| review.source_current());
        let mut price_review = |note| {
            final_inputs.price_state_note(note, extra_note_limit, wire.as_ref(), |input| {
                self.closeout_body_bytes(input)
            })
        };
        let mut complete_report = evidence_review
            .as_ref()
            .and_then(|review| review.fit_preserving_limits(&mut price_review));
        // At the shared input boundary, optional detail in the first
        // receipt review can make the next, limits-only review look too
        // expensive. Leave the measured wire cost of one scope note free.
        // Never discard the complete limits or relax actual admission.
        if let (Some(room), Some(review), Some(note), Some(bytes)) = (
            wire.as_ref(),
            evidence_review.as_ref(),
            complete_limits.as_ref(),
            complete_report.as_ref().and_then(|r| r.body_bytes),
        ) && review.current_receipt().is_some()
            && self
                .state
                .turn
                .as_ref()
                .is_some_and(|t| !t.autonomous_review_pending)
            && self
                .state
                .task_id
                .and_then(|id| self.state.autonomous_budgets.get(&id))
                .is_some_and(|b| {
                    b.reviews_used < b.review_limit
                        && b.decisions_used < self.decision_round_limit()
                })
            && let Some(scope) = price_review(note.clone()).and_then(|r| r.body_bytes)
            && let Some(max_detail) = room.review_detail_limit(scope, bytes)
            && let Some(compact) = review.fit_preserving_limits(|m| {
                price_review(m).filter(|r| r.body_bytes.is_some_and(|n| n <= max_detail))
            })
        {
            complete_report = Some(compact);
        }
        let limits_need_room = complete_report.is_none() && complete_limits.is_some();
        let retry_for_limits = limits_need_room && wire.is_some() && budget_repack_passes == 0;
        let review_scope_complete = complete_report.is_some() && complete_limits.is_some();
        let report = complete_report.or_else(|| {
            (!retry_for_limits)
                .then(|| evidence_review.as_ref()?.fit(price_review))
                .flatten()
        });
        let file_review_handoff = evidence_review
            .as_ref()
            .zip(report.as_ref())
            .and_then(|(review, note)| review.file_review_handoff(turn_id, &note.message));
        let review_included =
            final_inputs.append_priced_state_note(report, extra_note_limit, wire.as_mut());
        if self.services.link_fields
            && review_included
            && review_source_current
            && let Some(links) = self
                .state
                .turn
                .as_ref()
                .and_then(|turn| turn.evidence_review.field_links())
        {
            let priced =
                final_inputs.price_state_note(links, extra_note_limit, wire.as_ref(), |input| {
                    self.closeout_body_bytes(input)
                });
            final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut());
        }
        let mut candidate_included = false;
        if self.services.derive_fields
            && review_included
            && let Some(review) = evidence_review.as_ref()
            && let Some((calculation, candidate)) =
                self.derivation_notes(review, &final_inputs.actual.input)
        {
            let priced = final_inputs.price_state_note(
                calculation,
                extra_note_limit,
                wire.as_ref(),
                |input| self.closeout_body_bytes(input),
            );
            if final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut())
                && let Some(note) = candidate
            {
                let priced =
                    final_inputs.price_state_note(note, extra_note_limit, wire.as_ref(), |input| {
                        self.closeout_body_bytes(input)
                    });
                candidate_included =
                    final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut());
            }
        }
        // Keep operator-selected file names out of the system and tool prefix.
        if let Some(decisions) = self.research_offer()
            && surface_plan
                .specs()
                .iter()
                .any(|s| s.name == agent_contracts::RESEARCH_REQUEST_TOOL)
            && let Some(config) = self.services.research()
        {
            let name = agent_contracts::RESEARCH_REQUEST_TOOL;
            let tool = if self.services.deliberate_guides() {
                self.services.model_transport().model_tool_name(name)
            } else {
                name.to_owned()
            };
            let extended = self
                .services
                .transfer()
                .then(|| {
                    config.comparison_scope(
                        decisions,
                        &tool,
                        self.services
                            .deliberate_guides()
                            .then(|| self.parent_reserve()),
                        &final_inputs.actual.body_cache_stats.file_body_windows,
                        self.independent_repair(),
                    )
                })
                .flatten();
            let mut price = |note| {
                final_inputs.price_state_note(note, extra_note_limit, wire.as_ref(), |input| {
                    self.closeout_body_bytes(input)
                })
            };
            let scope = extended
                .and_then(&mut price)
                .or_else(|| price(config.scope_message(decisions, &tool)));
            final_inputs.append_priced_state_note(scope, extra_note_limit, wire.as_mut());
        }
        // Research competes only for the room left by current parent evidence.
        // Reprice each projection on every repack, including trusted byte limits.
        let mut checked_findings = None;
        let mut research_progress = None;
        let mut research_review = None;
        let mut admitted_quotes = None;
        let mut child_report_complete = None;
        let mut cited_answers = None;
        let mut independent_findings = false;
        let (research_included, research_findings) = if let Some(packet) =
            Box::pin(self.current_research_report()).await
        {
            let mut price = |message| {
                final_inputs.price_state_note(message, extra_note_limit, wire.as_ref(), |input| {
                    self.closeout_body_bytes(input)
                })
            };
            let primary = price(packet.report);
            // A final report has a coverage-only fallback. A decision- or
            // output-limited child supplies coverage alone.
            let findings = primary.is_some() && packet.compact.is_some();
            let full_scope = primary.is_some();
            let selected = primary.or_else(|| packet.compact.and_then(price));
            let included =
                final_inputs.append_priced_state_note(selected, extra_note_limit, wire.as_mut());
            if included && (findings || packet.findings.as_ref().is_some_and(|f| f.coverage_only)) {
                checked_findings = packet.findings;
            }
            if included && full_scope && self.services.transfer() {
                research_progress = packet.progress;
                research_review = packet.review;
            }
            (included, included && findings)
        } else {
            (false, false)
        };
        // A stop or refusal is independent of a successful verification.
        // Only project the retained decision on a genuine task continuation.
        if closeout_reference.is_some()
            && let Some(turn) = self.state.turn.as_ref()
        {
            let retained = turn
                .applied_input
                .as_ref()
                .filter(|input| input.kind == agent_contracts::InputKind::TaskContinuation)
                .and(progress_view.as_ref())
                .and_then(|p| p.decision_state.as_ref())
                .and_then(|decision| decision.last_result.as_ref());
            if let Some(text) =
                closeout_refusal(&turn_frame, retained, turn.execution.workspace_revision)
            {
                let priced = final_inputs.price_state_note(
                    ModelMessage::user(text),
                    extra_note_limit,
                    wire.as_ref(),
                    |input| self.closeout_body_bytes(input),
                );
                final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut());
            }
        }
        if let Some(preview) = final_inputs.actual.body_cache_stats.project_preview.take() {
            let (call_id, text) = *preview;
            let priced = final_inputs.price_state_note(
                crate::prompt::context_blocks::as_message(text),
                extra_note_limit,
                wire.as_ref(),
                |input| self.closeout_body_bytes(input),
            );
            if final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut()) {
                final_inputs.actual.body_cache_stats.restored_project_call = Some(call_id);
            }
        }
        let mut lead_proposed = false;
        let mut lead_shown = false;
        let mut strategy = None;
        if let Some((notice, proposed)) = self
            .startup_hint(
                &final_inputs.actual.input,
                &final_inputs.actual.body_cache_stats.file_body_windows,
            )
            .map(|m| (m, None))
            .or_else(|| {
                self.project_memory_observation_notice(model_round, &final_inputs.actual.input)
            })
            .or_else(|| {
                self.symbol_search_hint(&final_inputs.actual.input)
                    .map(|m| (m, None))
            })
        {
            lead_proposed = notice.name.as_deref() == Some("project_memory_lead");
            (lead_shown, strategy) = final_inputs.append_discovery(
                notice,
                proposed,
                extra_note_limit,
                &mut wire,
                |input| self.closeout_body_bytes(input),
            );
        }
        if let Some(notice) = self.project_memory_continuation_notice(surface_plan.specs()) {
            let notice =
                final_inputs.price_state_note(notice, extra_note_limit, wire.as_ref(), |input| {
                    self.closeout_body_bytes(input)
                });
            final_inputs.append_priced_state_note(notice, extra_note_limit, wire.as_mut());
        }
        if model_round == 1
            && final_inputs.packed_total() < max_input_budget
            && let Some(hint) = self
                .project_memory_discovery_hint(&turn_frame.user_message, surface_plan.specs())
                .await
        {
            let hint =
                final_inputs.price_state_note(hint, extra_note_limit, wire.as_ref(), |input| {
                    self.closeout_body_bytes(input)
                });
            final_inputs.append_priced_state_note(hint, extra_note_limit, wire.as_mut());
        }
        // The final file windows and restored note identities are now fixed.
        // Share the delivery guard's selection with the parent before optional
        // learning. Subsequent state notes never create file coverage.
        let mut reply_sources = self.current_reply_sources(
            &final_inputs.actual.input,
            &materialized,
            &final_inputs.actual.body_cache_stats,
        );
        let reply_receipts = self.current_reply_receipts(
            &final_inputs.actual.input,
            closeout_reference.as_deref(),
            review_receipt.as_deref().filter(|_| review_included),
            final_inputs
                .actual
                .body_cache_stats
                .continuation_receipt
                .as_deref(),
        );
        if let Some(window) =
            self.delivery_window(&final_inputs.actual.input, &reply_sources, &reply_receipts)
        {
            let priced =
                final_inputs.price_state_note(window, extra_note_limit, wire.as_ref(), |input| {
                    self.closeout_body_bytes(input)
                });
            final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut());
        }
        if materialized.required_misses.is_empty()
            && self.services.inquiry()
            && !self.services.learning()
            && let Some((calculation, dependency)) =
                Box::pin(self.recalled_calculation(&final_inputs.actual.input)).await
        {
            let priced = final_inputs.price_state_note(
                calculation,
                extra_note_limit,
                wire.as_ref(),
                |input| self.closeout_body_bytes(input),
            );
            if final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut()) {
                reply_sources.bind_note_status(dependency);
            }
        }
        if let Some((question, dependency)) = self.inquiry_progress(
            &final_inputs.actual.body_cache_stats.file_body_windows,
            research_included,
            research_findings,
            final_inputs
                .actual
                .input
                .tool_schemas
                .iter()
                .any(|s| s.name == agent_contracts::RESEARCH_REQUEST_TOOL),
        ) {
            let priced =
                final_inputs.price_state_note(question, extra_note_limit, wire.as_ref(), |input| {
                    self.closeout_body_bytes(input)
                });
            if final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut()) {
                reply_sources.bind_note_status(dependency);
            }
        }
        if let Some(handoff) = self.handoff_message(&final_inputs.actual.body_cache_stats) {
            let priced =
                final_inputs.price_state_note(handoff, extra_note_limit, wire.as_ref(), |input| {
                    self.closeout_body_bytes(input)
                });
            if final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut()) {
                self.bind_handoff_status(&mut reply_sources);
            }
        }
        let watch_shown = memory_watch.as_deref().and_then(|watch| {
            let (key, notice) = watch.message(
                &final_inputs.actual.input,
                &final_inputs.actual.body_cache_stats.file_body_windows,
            )?;
            let priced =
                final_inputs.price_state_note(notice, extra_note_limit, wire.as_ref(), |input| {
                    self.closeout_body_bytes(input)
                });
            final_inputs
                .append_priced_state_note(priced, extra_note_limit, wire.as_mut())
                .then_some(key)
        });
        let memory_included = if let Some(opportunity) = memory_opportunity.as_deref()
            && (if opportunity.proposal.is_some() {
                final_inputs
                    .actual
                    .input
                    .tool_schemas
                    .iter()
                    .any(super::task_notes::verified::offered)
            } else if opportunity.task_only {
                final_inputs
                    .actual
                    .input
                    .tool_schemas
                    .iter()
                    .any(|spec| spec.name == "task.notes")
            } else {
                ["task.notes", agent_contracts::PROJECT_MEMORY_TOOL]
                    .iter()
                    .all(|name| {
                        final_inputs
                            .actual
                            .input
                            .tool_schemas
                            .iter()
                            .any(|spec| spec.name == *name)
                    })
            }) {
            let opportunity = final_inputs.price_state_note(
                opportunity.message.clone(),
                extra_note_limit,
                wire.as_ref(),
                |input| self.closeout_body_bytes(input),
            );
            final_inputs.append_priced_state_note(opportunity, extra_note_limit, wire.as_mut())
        } else {
            false
        };
        let mut decision_versions = None;
        let mut lesson_included = false;
        let mut checked_review = false;
        let mut offered_lesson = false;
        let mut learning = None;
        let mut controls = None;
        if self.services.learning() && materialized.required_misses.is_empty() {
            if let Some(card) = research_review {
                let priced = final_inputs.price_state_note(
                    card.message,
                    extra_note_limit,
                    wire.as_ref(),
                    |input| self.closeout_body_bytes(input),
                );
                if final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut())
                    && let Some(turn) = &self.state.turn
                {
                    independent_findings = card.includes_claims;
                    cited_answers = card.answers;
                    child_report_complete = card.complete_report;
                    admitted_quotes = Some(card.quoted);
                    reply_sources.bind_research_revisions(turn.research.delegated_revisions());
                }
            }
            if let Some(findings) = checked_findings.as_ref().filter(|f| !f.coverage_only) {
                let recheck = if self.services.adaptive_guides()
                    && final_inputs
                        .actual
                        .input
                        .tool_schemas
                        .iter()
                        .any(|s| s.name == "fs.read")
                {
                    findings.with_recheck(&final_inputs.actual.body_cache_stats.file_body_windows)
                } else {
                    None
                };
                // A navigation hint must never displace the checked citations.
                let included = recheck
                    .into_iter()
                    .chain(std::iter::once_with(|| findings.message.clone()))
                    .any(|msg| {
                        let priced = final_inputs.price_state_note(
                            msg,
                            extra_note_limit,
                            wire.as_ref(),
                            |input| self.closeout_body_bytes(input),
                        );
                        final_inputs.append_priced_state_note(
                            priced,
                            extra_note_limit,
                            wire.as_mut(),
                        )
                    });
                if !included {
                    checked_findings = None;
                }
            }
            if let Some(mut advice) = Box::pin(self.learning_advice(
                &final_inputs.actual.input,
                &final_inputs.actual.body_cache_stats.file_body_windows,
                checked_findings.as_ref(),
                !memory_included && !candidate_included,
            ))
            .await
            {
                let has_review = advice.review.is_some();
                if let Some(review) = advice.review.take() {
                    let priced = final_inputs.price_state_note(
                        review,
                        extra_note_limit,
                        wire.as_ref(),
                        |input| self.closeout_body_bytes(input),
                    );
                    checked_review = final_inputs.append_priced_state_note(
                        priced,
                        extra_note_limit,
                        wire.as_mut(),
                    );
                    if checked_review {
                        if let Some(dependency) = advice.dependency.take() {
                            reply_sources.bind_note_status(dependency);
                        }
                        for window in std::mem::take(&mut advice.source_windows) {
                            reply_sources.add_file(window);
                        }
                        if checked_findings.as_ref().is_some_and(|f| f.coverage_only)
                            && let Some(turn) = &self.state.turn
                        {
                            reply_sources
                                .bind_research_revisions(turn.research.delegated_revisions());
                        }
                    }
                }
                if (!has_review || checked_review)
                    && let Some(msg) = advice.candidate.as_ref().and_then(|c| {
                        c.message(&final_inputs.actual.input.tool_schemas, &self.services)
                    })
                {
                    let priced = final_inputs.price_state_note(
                        msg,
                        extra_note_limit,
                        wire.as_ref(),
                        |input| self.closeout_body_bytes(input),
                    );
                    offered_lesson = final_inputs.append_priced_state_note(
                        priced,
                        extra_note_limit,
                        wire.as_mut(),
                    );
                }
                if checked_review && let Some(extra) = advice.take_alternative() {
                    let bytes = extra.content.len();
                    let priced = final_inputs.price_state_note(
                        extra,
                        extra_note_limit,
                        wire.as_ref(),
                        |input| self.closeout_body_bytes(input),
                    );
                    if final_inputs.append_priced_state_note(
                        priced,
                        extra_note_limit,
                        wire.as_mut(),
                    ) {
                        advice.included_alternative(bytes);
                    }
                }
                learning = Some(advice);
            }
            if let Some((message, mut offer)) = self.guide_controls(&final_inputs.actual.input) {
                let priced = final_inputs.price_state_note(
                    message,
                    extra_note_limit,
                    wire.as_ref(),
                    |input| self.closeout_body_bytes(input),
                );
                if final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut()) {
                    controls = Some(offer);
                } else if let Some(message) = offer.without_trials() {
                    let basic = final_inputs.price_state_note(
                        message,
                        extra_note_limit,
                        wire.as_ref(),
                        |input| self.closeout_body_bytes(input),
                    );
                    if final_inputs.append_priced_state_note(basic, extra_note_limit, wire.as_mut())
                    {
                        controls = Some(offer);
                    }
                }
            }
            if let Some(offer) = controls.as_mut()
                && let Some(message) =
                    Box::pin(self.method_listing(&final_inputs.actual.input, offer)).await
            {
                let priced = final_inputs.price_state_note(
                    message.clone(),
                    extra_note_limit,
                    wire.as_ref(),
                    |input| self.closeout_body_bytes(input),
                );
                // Bind only the exact card that made it into the packet.
                if !final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut())
                    && let Some(shorter) = offer.concise_methods(message)
                {
                    let priced = final_inputs.price_state_note(
                        shorter,
                        extra_note_limit,
                        wire.as_ref(),
                        |input| self.closeout_body_bytes(input),
                    );
                    final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut());
                }
            }
            // Expose cost only in spare space after the actual handoff,
            // evidence and conflict check. Recompute on every parent pack.
            if research_included
                && let Some(msg) = self.research_effort(research_findings || independent_findings)
            {
                let priced =
                    final_inputs.price_state_note(msg, extra_note_limit, wire.as_ref(), |input| {
                        self.closeout_body_bytes(input)
                    });
                final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut());
            }
            if admitted_quotes.as_deref().is_some_and(|quoted| {
                self.state
                    .turn
                    .as_ref()
                    .is_some_and(|t| t.research.fully_quoted_collection(quoted))
            }) {
                // The handoff already carries the complete window set. Do
                // not present a whole-file gap for a satisfied line request.
                research_progress = None;
            }
            if let Some(msg) = research_progress
                .and_then(|p| p.message(&final_inputs.actual.body_cache_stats.file_body_windows))
            {
                let priced =
                    final_inputs.price_state_note(msg, extra_note_limit, wire.as_ref(), |input| {
                        self.closeout_body_bytes(input)
                    });
                if final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut())
                    && let Some(turn) = &self.state.turn
                {
                    reply_sources.bind_research_revisions(turn.research.delegated_revisions());
                }
            }
        }
        if !memory_included
            && !offered_lesson
            && !checked_review
            && materialized.required_misses.is_empty()
            && let Some(lesson) = self.investigation_lesson(
                &final_inputs.actual.input,
                &final_inputs.actual.body_cache_stats.file_body_windows,
            )
        {
            let priced =
                final_inputs.price_state_note(lesson, extra_note_limit, wire.as_ref(), |input| {
                    self.closeout_body_bytes(input)
                });
            lesson_included =
                final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut());
        }
        if self.services.handoff_reserve
            && let Some(turn) = self.state.turn.as_ref()
            && let Some(projection) = decision_sources::project(
                self,
                turn,
                &final_inputs.actual.body_cache_stats,
                &final_inputs.actual.input,
                file_review_handoff.as_ref().filter(|_| review_included),
            )
        {
            // Price the optional question last. A tight request still gets
            // the original attribution and delivery comparison unchanged.
            let priced = final_inputs.price_state_note(
                projection.note,
                extra_note_limit,
                wire.as_ref(),
                |input| self.closeout_body_bytes(input),
            );
            if final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut())
                && let Some(basis) = projection.basis
                && let Some(note) = basis.checked_message(self).await
            {
                let priced =
                    final_inputs.price_state_note(note, extra_note_limit, wire.as_ref(), |input| {
                        self.closeout_body_bytes(input)
                    });
                if final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut()) {
                    decision_versions = Some(basis.versions);
                }
            }
        }
        let mut search_addition = None;
        if self.services.search_scope
            && let Some(scope) = Box::pin(self.search_scope_note(
                &final_inputs.actual.input,
                &final_inputs.actual.body_cache_stats.file_body_windows,
            ))
            .await
        {
            let priced = final_inputs.price_state_note(
                scope.message,
                extra_note_limit,
                wire.as_ref(),
                |input| self.closeout_body_bytes(input),
            );
            if final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut()) {
                search_addition = scope.addition;
            }
        }
        if self.services.delivery_state
            && let Some(note) = self.delivery_state_note(&final_inputs.actual.input)
        {
            let priced =
                final_inputs.price_state_note(note, extra_note_limit, wire.as_ref(), |input| {
                    self.closeout_body_bytes(input)
                });
            final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut());
        }
        if let Some(note) = self.delivery_receipt_note(
            &final_inputs.actual.body_cache_stats,
            &final_inputs.actual.input,
        ) {
            let priced =
                final_inputs.price_state_note(note, extra_note_limit, wire.as_ref(), |input| {
                    self.closeout_body_bytes(input)
                });
            final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut());
        }
        if self.services.decision_checks
            && let Some(receipt) = self
                .state
                .turn
                .as_ref()
                .and_then(super::note_outcomes::outcome)
        {
            let priced = final_inputs.price_state_note(
                receipt.message(),
                extra_note_limit,
                wire.as_ref(),
                |input| self.closeout_body_bytes(input),
            );
            final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut());
        }
        if self.services.goal_outcomes
            && let (Some(turn), Some(progress)) = (self.state.turn.as_ref(), progress_view.as_ref())
            && let Some(message) = super::note_outcomes::goal::project(
                turn,
                progress,
                &final_inputs.actual.body_cache_stats,
                &final_inputs.actual.input,
            )
        {
            let priced =
                final_inputs.price_state_note(message, extra_note_limit, wire.as_ref(), |input| {
                    self.closeout_body_bytes(input)
                });
            final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut());
        }
        if self.services.project_basis
            && let Some(active) = self.state.tasks.active()
            && let Some(message) = project_basis::project(
                active,
                &final_inputs.actual.input.turn_frame.steps,
                &final_inputs.actual.body_cache_stats.file_body_windows,
            )
        {
            let priced =
                final_inputs.price_state_note(message, extra_note_limit, wire.as_ref(), |input| {
                    self.closeout_body_bytes(input)
                });
            final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut());
        }
        if self.services.context_blocks
            && let Some(message) = crate::prompt::context_blocks::rolled_absence(
                &turn_frame,
                &final_inputs.actual.input,
            )
        {
            let priced =
                final_inputs.price_state_note(message, extra_note_limit, wire.as_ref(), |input| {
                    self.closeout_body_bytes(input)
                });
            final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut());
        }
        // Add a disjoint interval only after checking the actual packet
        // still contains the primary selection. Pricing cannot evict a
        // required page. Presence of a preference alone earns no window.
        let mut extra_read = None;
        if self.services.read_together()
            && self.services.context_choices
            && self.services.effort_profile().is_some()
            && let Some(turn) = self.state.turn.as_ref()
            && final_inputs.actual.body_cache_stats.file_body_windows.len()
                < agent_contracts::MAX_VISIBLE_BODY_WINDOWS
            && let Some((message, window)) = super::read_view::selected_excerpt(
                turn,
                &final_inputs.actual.body_cache_stats.file_body_windows,
            )
        {
            let priced =
                final_inputs.price_state_note(message, extra_note_limit, wire.as_ref(), |input| {
                    self.closeout_body_bytes(input)
                });
            if final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut()) {
                for view in final_inputs.views_mut() {
                    view.body_cache_stats.file_body_windows.push(window.clone());
                }
                extra_read = Some(window);
            }
        }
        if self.services.range_views()
            && let Some(turn) = self.state.turn.as_ref()
            && let Some(message) = super::read_view::range_gaps(
                turn,
                &final_inputs.actual.body_cache_stats.file_body_windows,
            )
        {
            let priced =
                final_inputs.price_state_note(message, extra_note_limit, wire.as_ref(), |input| {
                    self.closeout_body_bytes(input)
                });
            final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut());
        }
        let mut read_hint_included = false;
        if self.services.read_together()
            && let Some(turn) = self.state.turn.as_ref()
            && let Some((message, hint, fallback)) = super::read_view::read_note(
                turn,
                &final_inputs.actual.input,
                &final_inputs.actual.body_cache_stats.file_body_windows,
                self.services.effort_profile().is_some() && self.services.context_choices,
                || !turn.autonomous_review_pending && self.trial_room().is_some_and(|r| r.0 > 0),
            )
        {
            for option in std::iter::once(message).chain(fallback) {
                let priced = final_inputs.price_state_note(
                    option,
                    extra_note_limit,
                    wire.as_ref(),
                    |input| self.closeout_body_bytes(input),
                );
                if final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut()) {
                    read_hint_included = hint;
                    break;
                }
            }
        }
        let mut mapped_reads = false;
        let mut recalled_lines = Vec::new();
        let mut opened_fields = None;
        let mut continued_focus = false;
        if (self.services.batch_gaps || self.services.answer_review)
            && self.services.resource_version_oracle().is_some()
            && let Some(turn) = self.state.turn.as_ref()
            && let Some(reads) = super::read_view::ReadCheck::collect(
                turn,
                self.services.batch_gaps,
                self.services.answer_review,
            )
        {
            // Only modify this temporary, already packed request. Restore
            // the draft and its exact charge if the review note cannot fit.
            let can_reframe = (self.services.independent_recalculation
                || self.services.reconcile_fields)
                && final_inputs.counterfactual.is_none()
                && materialized.required_misses.is_empty()
                && reads.independent(
                    turn,
                    &final_inputs.actual.input,
                    &final_inputs.actual.body_cache_stats.file_body_windows,
                );
            let independent = can_reframe && self.services.independent_recalculation;
            let reopened = (can_reframe
                && self.services.reconcile_fields
                && review_included
                && review_source_current)
                .then(|| {
                    turn.evidence_review
                        .reopened_draft(&final_inputs.actual.input)
                })
                .flatten();
            // A projected draft must travel with its review. If neither
            // size fits, restore the original exchange and price normally.
            'review: for projection in reopened.as_ref().map(Some).into_iter().chain([None]) {
                let original_total = final_inputs.actual.total;
                let held = if independent || projection.is_some() {
                    let draft = final_inputs.actual.input.turn_frame.steps.pop();
                    final_inputs.actual.total = final_inputs.actual.cost();
                    draft
                } else {
                    None
                };
                for compact in [false, true] {
                    let Some(message) = reads.message(
                        turn,
                        &final_inputs.actual.input,
                        &final_inputs.actual.body_cache_stats.file_body_windows,
                        compact,
                        independent,
                        projection,
                    ) else {
                        continue;
                    };
                    let priced = final_inputs.price_state_note(
                        message,
                        extra_note_limit,
                        wire.as_ref(),
                        |input| self.closeout_body_bytes(input),
                    );
                    if final_inputs.append_priced_state_note(
                        priced,
                        extra_note_limit,
                        wire.as_mut(),
                    ) {
                        mapped_reads = !compact && reads.complete_map();
                        if self.services.follow_fields {
                            opened_fields = projection.map(|(_, ids)| ids.clone());
                        }
                        break 'review;
                    }
                }
                if let Some(draft) = held {
                    final_inputs.actual.input.turn_frame.steps.push(draft);
                    final_inputs.actual.total = original_total;
                }
            }
        }
        if self.services.follow_fields
            && !has_review
            && final_inputs.counterfactual.is_none()
            && materialized.required_misses.is_empty()
            && let Some((at, alternatives, windows)) = Box::pin(self.review_followup(
                &final_inputs.actual.input,
                &final_inputs.actual.body_cache_stats.file_body_windows,
            ))
            .await
            && final_inputs.replace_draft_for_review(
                at,
                alternatives,
                extra_note_limit,
                &mut wire,
                |input| self.closeout_body_bytes(input),
            )
        {
            continued_focus = true;
            for w in windows {
                reply_sources.add_file(w);
            }
        }
        if self.services.decision_notes()
            && !self.services.derive_fields
            && review_included
            && let Some(review) = evidence_review.as_ref()
            && let Some(note) = self.decision_note_hint(review, &final_inputs.actual.input)
        {
            let priced =
                final_inputs.price_state_note(note, extra_note_limit, wire.as_ref(), |input| {
                    self.closeout_body_bytes(input)
                });
            final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut());
        }
        let mut indexed_choice = false;
        if self.services.context_blocks
            && !mapped_reads
            && let Some(message) = crate::prompt::context_blocks::index(
                &turn_frame,
                &final_inputs.actual.input,
                &final_inputs.actual.body_cache_stats.file_body_windows,
            )
        {
            if !read_hint_included
                && let Some(choice) = self.indexed_read_choice(
                    &message,
                    &final_inputs.actual.input,
                    &final_inputs.actual.body_cache_stats.file_body_windows,
                )
            {
                let priced = final_inputs.price_state_note(
                    choice,
                    extra_note_limit,
                    wire.as_ref(),
                    |input| self.closeout_body_bytes(input),
                );
                indexed_choice =
                    final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut());
            }
            if !indexed_choice {
                let priced = final_inputs.price_state_note(
                    message,
                    extra_note_limit,
                    wire.as_ref(),
                    |input| self.closeout_body_bytes(input),
                );
                final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut());
            }
        }
        if self.services.named_views()
            && let Some(turn) = self.state.turn.as_ref()
            && let Some(message) = super::read_view::directory(
                turn,
                &final_inputs.actual.body_cache_stats.file_body_windows,
                self.services.view_evidence(),
            )
        {
            let priced =
                final_inputs.price_state_note(message, extra_note_limit, wire.as_ref(), |input| {
                    self.closeout_body_bytes(input)
                });
            final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut());
        }
        if let Some(message) = self
            .state
            .turn
            .as_ref()
            .and_then(|turn| turn.workspace_observation.as_deref())
            .and_then(|observation| observation.message(model_round))
        {
            let priced =
                final_inputs.price_state_note(message, extra_note_limit, wire.as_ref(), |input| {
                    self.closeout_body_bytes(input)
                });
            final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut());
        }
        if let Some(message) = self.prior_read_activity().and_then(|a| a.message()) {
            let priced =
                final_inputs.price_state_note(message, extra_note_limit, wire.as_ref(), |input| {
                    self.closeout_body_bytes(input)
                });
            final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut());
        }
        if materialized.required_misses.is_empty()
            && !self.round_verification().is_some_and(|p| p.due)
            && let Some(advice) = self
                .evidence_pace(
                    &final_inputs.actual.input,
                    &final_inputs.actual.body_cache_stats.file_body_windows,
                    admitted_quotes.as_deref(),
                )
                .or_else(|| {
                    if mapped_reads
                        || continued_focus
                        || admitted_quotes.is_some()
                        || review_included
                    {
                        return None;
                    }
                    self.reviewed_lines(
                        &final_inputs.actual.input,
                        &final_inputs.actual.body_cache_stats.file_body_windows,
                    )
                })
        {
            let first = advice.note.name.as_deref() == Some("evidence_pace");
            let priced =
                final_inputs.price_decision(self, advice.note, extra_note_limit, wire.as_ref());
            if final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut()) {
                reply_sources.bind_excerpt_revisions(
                    advice
                        .sources
                        .iter()
                        .filter_map(|w| Some((w.path.clone(), w.revision.clone()?))),
                );
                if first {
                    recalled_lines = advice.sources;
                }
            } else if let Some(fallback) = advice.fallback {
                let cheaper = final_inputs.price_state_note(
                    fallback,
                    extra_note_limit,
                    wire.as_ref(),
                    |input| self.closeout_body_bytes(input),
                );
                final_inputs.append_priced_state_note(cheaper, extra_note_limit, wire.as_mut());
            }
        }
        let mut method_signal = None;
        if lead_shown
            && let Some(strategy) = strategy
            && let Some((notice, signal)) =
                self.working_method(&final_inputs.actual.input, strategy)
        {
            let priced =
                final_inputs.price_state_note(notice, extra_note_limit, wire.as_ref(), |input| {
                    self.closeout_body_bytes(input)
                });
            if final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut()) {
                method_signal = signal;
            }
        }
        if self.services.deliberate_guides()
            && let Some(notice) = self.method_attention(&final_inputs.actual.input)
        {
            let priced =
                final_inputs.price_state_note(notice, extra_note_limit, wire.as_ref(), |input| {
                    self.closeout_body_bytes(input)
                });
            final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut());
        }
        // Price optional reflection only after the actual checked handoff
        // and any actionable coverage gaps. No extra decision is scheduled.
        let mut first_comparison = false;
        if let Some(quoted) = admitted_quotes.as_deref()
            && let Some(message) = self.parent_comparison(&final_inputs.actual.input, quoted)
        {
            let priced =
                final_inputs.price_state_note(message, extra_note_limit, wire.as_ref(), |input| {
                    self.closeout_body_bytes(input)
                });
            first_comparison =
                final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut());
        }
        let mut compared = None;
        if let Some(answers) = cited_answers.as_ref()
            && let Some((message, stamp)) =
                self.compare_research_fields(&final_inputs.actual.input, answers, first_comparison)
        {
            let priced =
                final_inputs.price_state_note(message, extra_note_limit, wire.as_ref(), |input| {
                    self.closeout_body_bytes(input)
                });
            if final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut()) {
                compared = stamp;
            }
        }
        // A late, priced description of this parent's actual evidence.
        // It cannot buy a tool, reserve a child, or change completion.
        if self.services.deliberate_guides()
            && !settlement_projection_diagnostics
            && materialized.required_misses.is_empty()
            && let Some(status) = self.investigation_status(
                &final_inputs.actual.input,
                &final_inputs.actual.body_cache_stats.file_body_windows,
                task_view.as_ref(),
                progress_view.as_ref(),
                admitted_quotes
                    .as_deref()
                    .map(|q| (q, child_report_complete)),
                method_signal.as_deref(),
            )
        {
            let priced = final_inputs.price_decision(self, status, extra_note_limit, wire.as_ref());
            final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut());
        }
        // Give all evidence, closeout options and actual gaps first claim
        // on space. One optional selection never forces another read.
        if self.services.context_choices
            && !settlement_projection_diagnostics
            && materialized.required_misses.is_empty()
            && !self.round_verification().is_some_and(|p| p.due)
            && !read_hint_included
            && !indexed_choice
            && admitted_quotes.is_none()
            && let Some(plan) = self.read_plan(
                &final_inputs.actual.input,
                &final_inputs.actual.body_cache_stats.file_body_windows,
                extra_note_limit
                    .saturating_sub(final_inputs.actual.total.max(final_inputs.packed_total())),
            )
        {
            let priced =
                final_inputs.price_state_note(plan, extra_note_limit, wire.as_ref(), |i| {
                    self.closeout_body_bytes(i)
                });
            final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut());
        }
        if let Some(room) = wire.as_ref() {
            let body_bytes = room.body_bytes;
            let reservation = body_bytes.saturating_add(room.overhead);
            let fits = room.admits(body_bytes);
            if (!fits || retry_for_limits)
                && room.available_body_bytes() > 0
                && budget_repack_passes < MAX_BUDGET_REPACK_PASSES
            {
                let limit_bytes = if retry_for_limits {
                    let note = complete_limits.as_ref().expect("missing complete review");
                    let mut measured = final_inputs.actual.input.clone();
                    measured.current_state_frame.push(note.clone());
                    self.closeout_body_bytes(&measured)
                        .map_or(0, |total| total.saturating_sub(body_bytes))
                } else {
                    0
                };
                let target_bytes = room.available_body_bytes().saturating_sub(limit_bytes);
                // First make space for the joint handoff with the same
                // native file and verification exchanges still in the view.
                let next_keep = (!retry_for_limits)
                    .then(|| {
                        next_wire_repack_keep(
                            &turn_frame,
                            retained_turn_exchanges,
                            budget_repack_passes,
                            self.autonomous_enabled(),
                        )
                    })
                    .flatten();
                let packed_tokens = final_inputs.actual.total;
                let next_pass = budget_repack_passes + 1;
                let target_tokens = if next_pass == MAX_BUDGET_REPACK_PASSES {
                    // Context can fill a smaller protocol tail again, and wire
                    // bytes need not track token estimates. The last preview
                    // tests the required layers after omitting optional items.
                    0
                } else {
                    packed_tokens
                        .saturating_mul(target_bytes)
                        .checked_div(body_bytes)
                        .unwrap_or_default()
                        .min(run_input_pack_target.unwrap_or(usize::MAX))
                };
                let can_trim =
                    run_input_pack_target.is_none_or(|previous| target_tokens < previous);
                if next_keep.is_some() || can_trim {
                    if let Err(error) = self.core.emit_warning(format!(
                        "cumulative input repack {next_pass}/{MAX_BUDGET_REPACK_PASSES}: {reservation} reserved units for this wire body, {} remaining; target body {target_bytes} bytes",
                        room.remaining,
                    )).await {
                        return AfterMaterialization::PreparationFailed("run_input_repack_event", error);
                    }
                    let proof_surface_available = surface_plan
                        .specs()
                        .iter()
                        .any(|spec| spec.name == "verify.run");
                    let next_plan = ModelRoundPlan {
                        early_budget_refresh,
                        memory_opportunity,
                        memory_watch,
                        prior_reply_to,
                        prior_reply_mode,
                        turn_id,
                        model_round,
                        turn_frame,
                        retained_turn_exchanges: next_keep.unwrap_or(retained_turn_exchanges),
                        budget_repack_passes: next_pass,
                        run_input_pack_target: Some(target_tokens),
                        runtime_focus,
                        task_view,
                        base_progress_view,
                        settlement_candidate: candidate_before_materialization,
                        project_settlement,
                        settlement_projection_diagnostics,
                        materialize_started,
                        output_reserve,
                        send_window,
                        surface_plan,
                        proof_surface_available,
                    };
                    let query = self.repacked_context_query(&next_plan);
                    self.spawn_materialization(query, next_plan, op_tx);
                    return AfterMaterialization::Done;
                }
            }
            if !fits {
                let _ = self.core.emit_event(RuntimeEvent::Failure {
                    class: RuntimeFailureClass::RunInputBudget,
                    retryable: false,
                    message: format!("cumulative input cannot admit this request after bounded packing: {reservation} reserved units, {} remaining", room.remaining),
                }).await;
                return AfterMaterialization::Refused(RuntimeFailureClass::RunInputBudget);
            }
        }
        if self
            .state
            .turn
            .as_ref()
            .is_some_and(|t| t.research.requested())
        {
            if !materialized.required_misses.is_empty() {
                self.stop_research(agent_contracts::ResearchStopReason::ContextPreparationFailed)
                    .await;
            } else if Box::pin(self.maybe_dispatch_research(
                Some((&final_inputs.actual.input, extra_note_limit)),
                op_tx,
            ))
            .await
            {
                return AfterMaterialization::Done;
            }
        }
        let mut research_status_shown = false;
        if !research_included
            && let Some(note) = self
                .state
                .turn
                .as_ref()
                .and_then(|turn| turn.research.missing_report_notice())
        {
            let priced =
                final_inputs.price_state_note(note, extra_note_limit, wire.as_ref(), |input| {
                    self.closeout_body_bytes(input)
                });
            research_status_shown =
                final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut());
        }
        // Quote the wire-repacked parent and its minimum advisory only after
        // bounded wire repacking succeeds, so oversized pre-repack frames never
        // poison `skipped_call` or bypass cumulative budget admission.
        if self.services.derive_fields
            && review_included
            && review_source_current
            && materialized.required_misses.is_empty()
            && final_inputs.counterfactual.is_none()
            && let Some(review) = evidence_review.as_ref()
            && let Some(result) = self.derivation_packet(
                review,
                &final_inputs.actual.input,
                &final_inputs.actual.body_cache_stats,
                extra_note_limit,
            )
        {
            match result {
                Ok(packet) => {
                    return AfterMaterialization::Review(Box::new(packet));
                }
                Err(reason) => {
                    let _ = self
                        .core
                        .emit_warning(format!("Independent calculation skipped: {reason}"))
                        .await;
                }
            }
        }
        if materialized.required_misses.is_empty()
            && let Some(review) = Box::pin(self.prepare_evidence_review(
                &final_inputs.actual.input,
                &final_inputs.actual.body_cache_stats,
                extra_note_limit,
                reserve_current_receipt
                    && self.report_only_directive().is_some()
                    && !self.unresolved_procedural_verification(),
            ))
            .await
        {
            return AfterMaterialization::Review(Box::new(review));
        }
        if let Some(note) = self.file_review_notice() {
            let priced =
                final_inputs.price_state_note(note, extra_note_limit, wire.as_ref(), |input| {
                    self.closeout_body_bytes(input)
                });
            final_inputs.append_priced_state_note(priced, extra_note_limit, wire.as_mut());
        }
        if self.services.search_continuity()
            && !settlement_projection_diagnostics
            && materialized.required_misses.is_empty()
            && !reserve_current_receipt
            && run_input_pack_target.is_none()
            && !compact_review_parent
        {
            self.finish_read_surface(
                &mut surface_plan,
                &mut final_inputs,
                wire.as_ref(),
                extra_note_limit,
            );
        }
        // COST-3 (D04): the destructured totals ARE the final derivation —
        // no extra message re-serialization for the accounting read, and no
        // branch-local counts that can drift from the published request.
        let FinalPackView {
            input,
            body_cache_stats,
            total: estimated_input_tokens,
            ..
        } = final_inputs.actual;
        let (packing_input, packing_total) = final_inputs
            .counterfactual
            .map(|view| (view.input, view.total))
            .unzip();
        let packing_input_tokens = packing_total.unwrap_or(estimated_input_tokens);

        if let Err(error) = materialized.validate_materialization_for_budget(foreground_budget) {
            return AfterMaterialization::PreparationFailed("final_context_materialization", error);
        }
        // 正文恢复账目出账（增量）。eligible 是最终
        // 组装的真实 checkpoint demand；失效/超限计数是自上一条账目
        // 以来的累计，drain 后归零。
        // 只记账不设障：事件失败不影响本轮准备。
        if has_review && !review_included {
            let _ = self
                .core
                .emit_warning(
                    "Evidence review omitted from the parent request: input_budget".into(),
                )
                .await;
        }
        if let Some(turn) = self.state.turn.as_mut() {
            let deltas = turn.protocol_bodies.drain_deltas();
            let _ = self
                .core
                .emit_event(RuntimeEvent::ProtocolBodyCacheStats {
                    eligible: body_cache_stats.eligible,
                    hit: body_cache_stats.restored,
                    miss: body_cache_stats
                        .eligible
                        .saturating_sub(body_cache_stats.restored),
                    invalidated: deltas.invalidated,
                    suspended: deltas.suspended,
                    oversize: deltas.oversize,
                    restored_body_tokens: body_cache_stats.restored_body_tokens,
                    read_feedback: body_cache_stats.read_feedback,
                })
                .await;
        }
        let surface_revision = match self.issue_surface_revision() {
            Ok(revision) => revision,
            Err(error) => {
                return AfterMaterialization::PreparationFailed("surface_revision", error);
            }
        };

        // ContextPrepared now describes the final packed frame, not the
        // engine's larger preview before runtime rendering overhead was paid.
        let selected = materialized
            .selected
            .iter()
            .cloned()
            .map(|mut selection| {
                if let Some(tokens) = body_cache_stats.referenced_replies.get(&selection.item_id) {
                    selection.approx_tokens = *tokens;
                    selection.reason =
                        "Earlier assistant reply rendered as a fetchable reference".into();
                }
                selection
            })
            .collect();
        if let Err(error) = self
            .core
            .emit_event(RuntimeEvent::ContextPrepared {
                diagnostics: materialized.diagnostics.clone(),
                selected,
                materialize_ms,
            })
            .await
        {
            // The consumption ack below references this preview; without
            // the durable ContextPrepared record the round must not start.
            return AfterMaterialization::PreparationFailed("context_prepared_event", error);
        }
        if (!materialized.required_misses.is_empty() || !materialized.optional_misses.is_empty())
            && let Err(error) = self
                .core
                .emit_event(RuntimeEvent::ContextDegraded {
                    turn_id,
                    model_round,
                    materialization_id: materialized.materialization_id,
                    required_misses: materialized.required_misses.clone(),
                    optional_misses: materialized.optional_misses.clone(),
                })
                .await
        {
            return AfterMaterialization::PreparationFailed("context_degraded_event", error);
        }

        if packing_input_tokens > max_input_budget {
            let blocked =
                surface_plan.mandatory_blocks(ToolSurfaceBlockReason::ProviderInputBudget);
            let report = surface_plan.unsatisfiable_report(
                SurfaceReportContext {
                    turn_id,
                    model_round,
                    surface_revision,
                    estimated_input_tokens,
                    input_budget_tokens: max_input_budget,
                },
                ToolSurfaceBlockReason::ProviderInputBudget,
                blocked,
            );
            if let Err(error) = self
                .core
                .emit_event(RuntimeEvent::ToolSurfacePlanned { report })
                .await
            {
                // The refusal decision itself could not be journaled: the
                // audit trail must not lose why this round never started.
                return AfterMaterialization::PreparationFailed(
                    "tool_surface_planned_event",
                    error,
                );
            }
            // Deliberate refusal, not a fault: settle the applied input and
            // publish the typed terminal after the budget diagnostic.
            let message = format!(
                "model input exceeds the provider window after bounded protocol repacking and optional context/schema omission for this round ({packing_input_tokens} > {max_input_budget} conservatively packed input tokens); refusing to send"
            );
            let _ = self
                .core
                .emit_event(RuntimeEvent::Failure {
                    class: RuntimeFailureClass::InputBudget,
                    retryable: false,
                    message: message.clone(),
                })
                .await;
            return AfterMaterialization::Refused(RuntimeFailureClass::InputBudget);
        }

        // Live causal proof from this exact runtime state and final packed
        // surface. Both counterfactuals reuse the same materialized bodies,
        // TurnFrame and schemas; the shared comparator removes only the
        // declared settlement line. The proof rides request metadata for an
        // observational eval transport and is not part of provider messages
        // or tool schemas.
        let settlement_projection_audit = if settlement_audit_enabled(
            settlement_candidate,
            settlement_projection_diagnostics,
        ) {
            // Reuse the actual request and (for the diagnostic off arm) the
            // treatment-sized packing probe. The on arm constructs only its
            // missing baseline counterfactual. Diagnostics therefore prove
            // both shapes without assembling either shape twice.
            let mut baseline_counterfactual;
            let (baseline_input, treatment_input) = if project_settlement {
                baseline_counterfactual = self
                    .assemble_model_input(
                        &self.assembler,
                        runtime_focus.as_ref(),
                        task_view.as_ref(),
                        base_progress_view.as_ref(),
                        &materialized,
                        &turn_frame,
                        retained_turn_exchanges,
                        surface_plan.specs().to_vec(),
                        include_read_feedback,
                        include_task_note_claims,
                        external_refs_kept,
                        restored_body_limit,
                    )
                    .0;
                // Mirror the final receipt, reviewer excerpt and discovery
                // decisions without replacing independently assembled state.
                baseline_counterfactual
                    .current_state_frame
                    .extend_from_slice(&input.current_state_frame[late_state_start..]);
                baseline_counterfactual.context_frame.extend(restored_notes);
                if compact_review_parent {
                    super::evidence_review::compact_review_parent_schema(
                        &mut baseline_counterfactual,
                    );
                }
                (&baseline_counterfactual, &input)
            } else {
                let Some(treatment_input) = packing_input.as_ref() else {
                    return AfterMaterialization::PreparationFailed(
                        "settlement_projection_audit",
                        AgentError::Internal(
                            "diagnostic off-arm lost its treatment packing input".into(),
                        ),
                    );
                };
                (&input, treatment_input)
            };
            match crate::prompt::compare_settlement_projection(baseline_input, treatment_input) {
                Ok(audit) if audit.passed => match serde_json::to_value(audit) {
                    Ok(value) => Some(value),
                    Err(error) => {
                        return AfterMaterialization::PreparationFailed(
                            "settlement_projection_audit",
                            AgentError::Internal(format!(
                                "settlement projection audit serialization failed: {error}"
                            )),
                        );
                    }
                },
                Ok(audit) => {
                    return AfterMaterialization::PreparationFailed(
                        "settlement_projection_audit",
                        AgentError::Internal(format!(
                            "settlement treatment changed more than its declared fact (occurrences={})",
                            audit.settlement_occurrences
                        )),
                    );
                }
                Err(error) => {
                    return AfterMaterialization::PreparationFailed(
                        "settlement_projection_audit",
                        error,
                    );
                }
            }
        } else {
            None
        };

        if !self.state.usage_audit_failures.is_empty() || self.state.usage_audit_overflow {
            return AfterMaterialization::PreparationFailed(
                "usage_audit_model_dispatch",
                AgentError::RecoveryRequired(
                    "model dispatch waits for unresolved usage audit writes".into(),
                ),
            );
        }
        // Context maintenance and materialization may settle provider usage
        // after the decision was reserved. Recheck the live source before
        // installing or announcing a main model operation, keeping that debit.
        if let Some(reason) = self.autonomous_admission_stop_reason(true) {
            return AfterMaterialization::Stop(reason);
        }

        let mut report = surface_plan.ready_report(SurfaceReportContext {
            turn_id,
            model_round,
            surface_revision,
            estimated_input_tokens,
            input_budget_tokens: max_input_budget,
        });
        report.memory_discovery = self
            .state
            .turn
            .as_ref()
            .and_then(|t| t.discovery_report(model_round, &input, lead_proposed, lead_shown));
        let model_finalization = surface_plan.text_only_finalization();
        // A budget finalization round can carry the same evidence as a
        // suite-only round. Bind the answer to what was put on the wire.
        let suite_reply_basis = input
            .tool_schemas
            .is_empty()
            .then(|| self.current_suite_reply_basis())
            .flatten();
        if let Some(window) = extra_read {
            reply_sources.add_file(window);
        }
        if let Some(addition) = search_addition {
            reply_sources.attach_search_addition(addition);
        }
        if review_included && let Some(review) = &evidence_review {
            for window in review.current_files() {
                reply_sources.add_file(window);
            }
        }
        if research_findings && let Some(turn) = &self.state.turn {
            reply_sources.bind_research_revisions(turn.research.delegated_revisions());
        }
        if let (Some(key), Some(watch), Some(turn)) =
            (&watch_shown, &memory_watch, &self.state.turn)
            && let Some(status) = watch.checked_status(&turn.execution.task_notes)
        {
            reply_sources.bind_watch_status(status, &watch.changed, &watch.missing, key.reviewed);
        }
        if research_included
            && let Err(error) = Box::pin(self.retain_selected_research_handoff()).await
        {
            return AfterMaterialization::PreparationFailed("research_handoff_checkpoint", error);
        }
        let tool_surface = surface_plan.into_snapshot(surface_revision);
        let operation_id = OperationId::new();
        if let Err(error) = self
            .admit_durable_autonomous_dispatch(turn_id, operation_id)
            .await
        {
            return AfterMaterialization::PreparationFailed("autonomous_dispatch_budget", error);
        }
        if let Some(reason) = self.autonomous_admission_stop_reason(true) {
            return AfterMaterialization::Stop(reason);
        }
        let context_ack = ContextConsumptionAck {
            turn_id,
            operation_id,
            model_round,
            materialization_id: materialized.materialization_id,
            item_ids: materialized
                .items
                .iter()
                .filter(|item| !body_cache_stats.referenced_replies.contains_key(&item.item_id)
                    && !background_reference_ids.contains(&item.item_id))
                .map(|item| item.item_id)
                .collect(),
            external_item_ids: materialized
                .external
                .iter()
                .take(body_cache_stats.external_refs_kept)
                .map(|entry| entry.item_id)
                .collect(),
            // Foreground bodies the prompt rendered this round: the model
            // saw them, so consumption observability must record them
            // (weak signal only; engines must not change residency).
            foreground_item_ids: materialized
                .foreground
                .iter()
                .map(|item| item.item_id)
                .collect(),
            file_body_windows: body_cache_stats.file_body_windows.iter().filter(|window| {
                window.complete && agent_contracts::resource_path_has_exact_identity(&window.path) && window.path.len() <= 1024
                    && window.revision.as_ref().is_some_and(|revision| !revision.is_empty() && revision.len() <= 256)
                    && (window.covers_file || matches!((window.start_line, window.end_line), (Some(start), Some(end)) if start > 0 && end >= start))
            }).cloned().collect(),
        };
        if let Err(error) = context_ack.validate() {
            return AfterMaterialization::PreparationFailed("model_dispatch_context", error);
        }
        let generation = self.state.generation;
        let cancel = CancellationToken::new();
        let directive = self.state.tasks.active().and_then(|id| {
            let task = self.state.tasks.get(id)?;
            let input = &task.current_directive.as_ref()?.input;
            Some(agent_contracts::DirectiveSource {
                task_id: id,
                input_id: input.input_id?,
                revision: task.resume.directive_revision,
                digest: input.digest.as_deref()?.parse().ok()?,
            })
        });

        // Publish exactly once, after final packing succeeds. The provider
        // request and every later tool-call validation in this round now
        // share this immutable, round-local snapshot; failed trial packing
        // never becomes turn state.
        let Some(turn) = self.state.turn.as_mut() else {
            return AfterMaterialization::Done;
        };
        if self.services.compact_background_reads {
            let exchanges = |frame: &TurnFrame| {
                frame
                    .steps
                    .iter()
                    .filter(|step| matches!(step, TurnFrameStep::AssistantToolCalls { .. }))
                    .count()
            };
            turn.background_roll_seen |= exchanges(&input.turn_frame) < exchanges(&turn.turn_frame);
        }
        if self.services.follow_fields {
            turn.pack_review_focus(
                self.state.task_id,
                operation_id,
                opened_fields,
                continued_focus,
            );
        }
        if self.services.effort_profile().is_some()
            && self.services.context_choices
            && self.services.read_view
        {
            turn.stage_background(operation_id, &input);
        }
        turn.stage_controls(&input, operation_id, controls);
        turn.stage_recall(operation_id, recalled_lines);
        turn.project_recall.maintenance_offered |= memory_included;
        if self.services.deliberate_guides()
            && let Some(owner) = self.state.task_id
        {
            turn.stage_route(
                owner,
                operation_id,
                &input,
                project_memory::RouteLead {
                    shown: lead_shown,
                    effort_profile: self.services.effort_profile().map(|(_, p)| p),
                    complete_independent: research_included
                        && independent_findings
                        && child_report_complete == Some(true),
                    strategy,
                    method: method_signal,
                },
                self.services.verification_recipe_probes(),
            );
            turn.research.stage_excerpts(
                operation_id,
                turn.execution.directive_revision,
                research_included,
                admitted_quotes.as_deref(),
                research_status_shown,
                compared
                    .map(super::research::ComparisonBasis::Provisional)
                    .or_else(|| {
                        cited_answers
                            .as_ref()?
                            .draft_basis
                            .map(super::research::ComparisonBasis::Complete)
                    }),
            );
        }
        if self.services.transfer()
            && (self.services.range_views() || self.services.adaptive_guides())
        {
            turn.stage_guide_reads(operation_id, &input);
        }
        if self.services.learning() {
            turn.stage_learning(
                operation_id,
                learning.unwrap_or_default(),
                &input,
                checked_review,
                offered_lesson,
            );
        }
        turn.project_recall.lesson_pending = lesson_included.then_some(operation_id);
        turn.project_recall.verification_offer = memory_opportunity
            .filter(|_| memory_included)
            .and_then(|o| o.proposal)
            .map(|p| super::task_notes::verified::Staged::new(p, operation_id));
        if candidate_included {
            turn.evidence_review.offered_candidate(operation_id);
        }
        if let Some(key) = watch_shown {
            turn.project_recall.watches_shown.push(key);
        }
        if indexed_choice {
            turn.view_usage.pressure.indexed_revision = Some(turn.execution.directive_revision);
        }
        if self.services.read_together() {
            turn.view_usage
                .pressure
                .dispatched(&tool_surface.specs, read_hint_included);
        }
        if self.services.hold_reads {
            super::read_view::ReadCheck::dispatch_refill(turn, seed_refill.then_some(operation_id));
        }
        turn.tool_surface = Some(tool_surface);
        turn.model_finalization = model_finalization;
        turn.suite_reply_basis = suite_reply_basis;
        if self.services.view_evidence() {
            super::view_evidence::dispatched(turn, &body_cache_stats.file_body_windows);
        }
        turn.reply_evidence.bind_decision_inputs(
            decision_versions,
            &body_cache_stats,
            &turn.execution,
            &mut reply_sources,
        );
        turn.reply_evidence.carry_write_search(
            &mut reply_sources,
            &input.turn_frame,
            turn.execution.directive_revision,
        );
        turn.reply_evidence
            .set_sources(reply_sources, turn.autonomous_review_pending);
        turn.reply_evidence
            .set_receipts(reply_receipts, turn.autonomous_review_pending);
        turn.op = Some(InFlightOp {
            operation_id,
            turn_id,
            generation,
            kind: OpKind::Model,
            scope_id: None,
            tool_identity: None,
            cancel: cancel.clone(),
            abort: None,
        });

        if let Err(error) = self
            .core
            .emit_event(RuntimeEvent::ToolSurfacePlanned { report })
            .await
        {
            return AfterMaterialization::PreparationFailed("tool_surface_planned_event", error);
        }
        if let Err(error) = self
            .core
            .emit_event(RuntimeEvent::ModelDispatchRecordedV1 {
                context: Box::new(context_ack.clone()),
                directive,
            })
            .await
        {
            return AfterMaterialization::PreparationFailed("model_dispatch_evidence", error);
        }
        if self.services.shadow_context_frame() {
            let manifest = crate::frame::compile_shadow_frame(&crate::frame::ShadowFrameInputs {
                run_id: self.core.run_id(),
                task_id: self.state.tasks.active(),
                anchor: task_view.as_ref(),
                materialized: &materialized,
                unresolved_ack_debts: self.state.unresolved_ack_debts.len(),
            })
            .event_payload();
            let _ = self
                .core
                .emit_event(RuntimeEvent::ContextFrameShadow { manifest })
                .await;
        }
        if let Err(error) = self
            .core
            .emit_event(RuntimeEvent::ModelStarted {
                turn_id,
                operation_id,
                generation,
                surface_revision,
                model_round,
                turn_checkpoint: input
                    .turn_checkpoint
                    .as_ref()
                    .map(agent_contracts::TurnCheckpointStats::from)
                    .unwrap_or_default(),
                prompt_layers: crate::prompt::prompt_layer_costs_from_input(
                    &self.assembler,
                    runtime_focus.as_ref(),
                    task_view.as_ref(),
                    progress_view.as_ref(),
                    &input,
                    body_cache_stats,
                ),
            })
            .await
        {
            // The operation is already installed in the turn; without the
            // durable ModelStarted the live stream and every later event
            // lose their envelope cursor. Fence instead of sending.
            return AfterMaterialization::PreparationFailed("model_started_event", error);
        }

        if let Err(error) = self.record_prepared_input(operation_id).await {
            self.require_effect_recovery(format!("could not record prepared input: {error}"))
                .await;
            return AfterMaterialization::Abort;
        }
        // Completion proposals from this operation are evaluated against
        // exactly the final packed frame whose start event is now durable.
        self.record_context_requirement_observation(materialized.required_misses.total());

        let task_id = self.state.task_id;
        let mut request_metadata = model_request_metadata(
            self.core.run_id(),
            materialized.selected.len(),
            materialized.approx_tokens,
            model_round,
            surface_revision,
            settlement_projection_audit,
        );
        // Application-side accounting only; this field is not prompt text
        // or a provider-specific cache-control parameter.
        request_metadata["prompt_layout"] = serde_json::json!(input.layout);
        request_metadata["task_id"] = serde_json::json!(task_id);
        request_metadata["turn_id"] = serde_json::json!(turn_id);
        request_metadata["operation_id"] = serde_json::json!(operation_id);
        request_metadata["generation"] = serde_json::json!(generation);
        if review_included
            && review_source_current
            && let Some(child) = self.mark_packed_evidence_review(
                operation_id,
                wire.as_ref()
                    .filter(|_| review_scope_complete)
                    .map(|room| room.body_bytes.saturating_add(room.overhead) as u64),
                file_review_handoff,
            )
        {
            request_metadata["evidence_review_operation_id"] = serde_json::json!(child);
            tracing::debug!(%operation_id, %child, "packed evidence review for parent request");
        }
        if self
            .state
            .turn
            .as_ref()
            .is_some_and(|turn| turn.execution.requests_serial_recovery_tools())
        {
            request_metadata["runtime_serial_tool_recovery"] = serde_json::json!(true);
        }
        request_metadata["context_materialization_id"] =
            serde_json::json!(materialized.materialization_id);
        // Safe diagnostics only. Private item bodies stay on the opt-in
        // request-log lane; they are already priced by final message packing.
        let states = input.response_state_carriers().collect::<Vec<_>>();
        request_metadata["provider_continuation"] = serde_json::json!({
            "carriers":states.len(),
            "items":states.iter().map(|state| state.items.len()).sum::<usize>(),
            "serialized_item_bytes":states.iter().map(|state| serde_json::to_vec(&state.items).map_or(0,|bytes| bytes.len())).sum::<usize>(),
            "omitted_carriers":states.iter().filter(|state| state.omitted_reason.is_some()).count(),
        });
        self.spawn_accounted_model_request(
            AccountedModelDispatch {
                input,
                metadata: request_metadata,
                operation_id,
                turn_id,
                generation,
                cancel,
                context_ack: Some(context_ack),
                isolated: None,
            },
            op_tx,
        );
        AfterMaterialization::Done
    }

    pub(super) async fn dispatch_isolated_model(
        &mut self,
        operation_id: OperationId,
        input: ModelInput,
        isolated: IsolatedModel,
        mut metadata: serde_json::Value,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) {
        let Some(turn) = self.state.turn.as_ref() else {
            return;
        };
        let turn_id = turn.turn_id;
        let model_round = turn.model_round;
        let generation = self.state.generation;
        if let Err(error) = self
            .admit_durable_autonomous_dispatch(turn_id, operation_id)
            .await
        {
            self.fail_round_preparation("isolated_model_dispatch_budget", error)
                .await;
            return;
        }
        if self.stop_autonomous_admission_if_needed(true).await {
            return;
        }
        let cancel = CancellationToken::new();
        let Some(turn) = self.state.turn.as_mut() else {
            return;
        };
        turn.op = Some(InFlightOp {
            operation_id,
            turn_id,
            generation,
            kind: OpKind::Model,
            scope_id: None,
            tool_identity: None,
            cancel: cancel.clone(),
            abort: None,
        });
        if let Err(error) = self
            .core
            .emit_event(RuntimeEvent::ModelStarted {
                turn_id,
                operation_id,
                generation,
                surface_revision: 0,
                model_round,
                turn_checkpoint: Default::default(),
                prompt_layers: crate::prompt::prompt_layer_costs_from_input(
                    &self.assembler,
                    None,
                    None,
                    None,
                    &input,
                    Default::default(),
                ),
            })
            .await
        {
            self.fail_round_preparation("isolated_model_started", error)
                .await;
            return;
        }
        metadata["runtime_model_role"] = serde_json::json!(isolated.lane());
        metadata["task_id"] = serde_json::json!(self.state.task_id);
        metadata["turn_id"] = serde_json::json!(turn_id);
        metadata["operation_id"] = serde_json::json!(operation_id);
        metadata["generation"] = serde_json::json!(generation);
        self.spawn_accounted_model_request(
            AccountedModelDispatch {
                input,
                metadata,
                operation_id,
                turn_id,
                generation,
                cancel,
                context_ack: None,
                isolated: Some(isolated),
            },
            op_tx,
        );
    }

    fn spawn_accounted_model_request(
        &mut self,
        dispatch: AccountedModelDispatch,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) {
        let AccountedModelDispatch {
            input,
            metadata,
            operation_id,
            turn_id,
            generation,
            cancel,
            context_ack,
            isolated,
        } = dispatch;
        let core = self.core.clone();
        // Keep detached transports independent of tool dispatch and workspace locks.
        let model = self.services.model_transport();
        let mut sink = LiveSink::new(
            core.event_sender(),
            core.event_sequence(),
            core.run_id(),
            turn_id,
            operation_id,
            generation,
        );
        let (lane, model_role) = if let Some(isolated) = isolated {
            sink = sink.silence();
            (
                isolated.lane(),
                match isolated {
                    IsolatedModel::EvidenceReview(_) => {
                        agent_contracts::ModelCallRole::EvidenceReview
                    }
                    IsolatedModel::ReadOnlyResearch(_) => agent_contracts::ModelCallRole::Main,
                },
            )
        } else {
            ("main", agent_contracts::ModelCallRole::Main)
        };
        let op_tx = op_tx.clone();
        let run_id = core.run_id();
        let attempt_core = Arc::downgrade(&core);
        let task_id = self.state.task_id;
        let scope_id = self.state.scope_id;
        // N04: the composition root's stable routing namespace names this
        // task on the main lane. The key is an opaque routing string —
        // stable across the rounds and restores of one task, different
        // across isolation domains — never a per-round identity or a
        // request digest. Keyless compositions keep the historical payload.
        let cache_routing = self.services.cache_routing().cloned();
        let cache_session = (isolated.is_none() && input.layout.protocol_first())
            .then(|| {
                task_id
                    .and_then(|id| self.state.tasks.get(id))
                    .map(|task| task.cache_session.clone())
            })
            .flatten();
        // EvidenceReview sends an isolated single-shot reviewer prompt on its
        // own lane; keep Main's cache diagnostics focused on the Main lane so
        // reviewer calls never overwrite Main's last wire fingerprint or cause
        // false prefix-drift counts.
        let cache_diagnostics = isolated.is_none().then(|| {
            self.state
                .cache_diagnostics
                .begin_operation(operation_id, task_id, generation)
        });
        let parent_deadline = self.active_execution_deadline();
        let isolated_deadline = isolated
            .map(|_| tokio::time::Instant::now() + Duration::from_secs(45))
            .filter(|local| parent_deadline.is_none_or(|parent| *local < parent));
        let deadline = isolated_deadline.or(parent_deadline);
        tokio::spawn(async move {
            let mut request = input.into_request(metadata, cancel.clone());
            request.max_output_tokens = isolated.map(IsolatedModel::output_cap);
            let attempts = Arc::new(super::model_attempt::AttemptJournal::new(
                attempt_core,
                operation_id,
                task_id,
                turn_id,
                generation,
            ));
            request.attempt_observer = Some(attempts.clone());
            request.cache_diagnostics = cache_diagnostics;
            request.cache_session = cache_session;
            if request.cache_session.is_some() {
                request.metadata["cache_lane"] = serde_json::json!(lane);
            }
            if let Some(routing) = cache_routing.as_ref() {
                let task = task_id
                    .map(|id| id.to_string())
                    .unwrap_or_else(|| "unassigned".to_string());
                request.prompt_cache_key = Some(routing.key_for(&task, lane));
            }
            sink.begin_transport();
            let result = tokio::select! {
                biased;
                _ = autonomy::wait_execution_deadline(deadline) => {
                    cancel.cancel();
                    if let Some(isolated) = isolated.filter(|_| isolated_deadline.is_some()) {
                        Err(isolated.time_limit_error())
                    } else {
                        Err(AgentError::Cancelled)
                    }
                }
                result = model.complete_stream(request, &sink) => result,
            };
            let timing = sink.transport_timing();
            let attempt_report = attempts.report().await;
            let timed_usage = |usage: Option<agent_contracts::ModelUsage>| {
                let mut usage = attempt_report.usage.clone().or_else(|| {
                    usage.map(|mut usage| {
                        usage.attempt_accounting = None;
                        usage
                    })
                })?;
                usage.runtime_timing = Some(Box::new(timing));
                Some(usage)
            };
            let malformed_model_tool_call = result.as_ref().is_err_and(|error| {
                matches!(
                    error.failure_source(),
                    AgentError::ModelProtocol {
                        kind: agent_contracts::ModelProtocolErrorKind::MalformedToolCall,
                        ..
                    }
                )
            });
            let outcome = match result {
                Ok(output) => OperationOutcome::ModelOutput {
                    content: output.content,
                    tool_calls: output.tool_calls,
                    usage: timed_usage(Some(output.usage))
                        .expect("model output has a usage envelope"),
                    response_state: output.response_state,
                },
                // W4 (V7): a cancellation stays a cancellation whether or
                // not the transport wrapped it with already-settled usage —
                // matched through `failure_source` BEFORE the failure arm,
                // so the usage envelope can never reclassify it. The known
                // counters ride the outcome orthogonally; `None` keeps the
                // historical unknown semantics.
                Err(error) if matches!(error.failure_source(), AgentError::Cancelled) => {
                    OperationOutcome::Cancelled {
                        known_usage: timed_usage(error.reported_usage().cloned()),
                    }
                }
                Err(error) => {
                    let (class, retryable) = Self::classify_model_failure(&error);
                    OperationOutcome::Failed {
                        class,
                        retryable,
                        message: crate::output::bound_error_message(error.to_string()),
                        // COST-7 (R3-12): usage the provider already
                        // reported for the failed attempt travels with the
                        // outcome instead of degrading to unknown.
                        usage: timed_usage(error.reported_usage().cloned()),
                    }
                }
            };
            let _ = op_tx
                .send(OperationCompletion {
                    operation: OperationResult {
                        run_id,
                        turn_id,
                        task_id,
                        scope_id,
                        operation_id,
                        generation,
                        outcome,
                    },
                    kind: OpKind::Model,
                    model_role: Some(model_role),
                    malformed_model_tool_call,
                    effect: None,
                    lease: None,
                    effect_id: None,
                    argument_digest: None,
                    attribution: None,
                    verification_call: None,
                    tool_identity: None,
                    value_completion_pending: false,
                    recovery_required: attempt_report.fault,
                    directive: None,
                    disposition: ToolResultDisposition::PersistObservation,
                    context_ack,
                    maintenance: None,
                    materialization: None,
                    gc: None,
                    task_note_write: None,
                })
                .await;
        });
    }

    fn classify_model_failure(error: &AgentError) -> (RuntimeFailureClass, bool) {
        // COST-7 (R3-12): classification looks through the usage wrapper so
        // a wrapped transport/limit failure keeps its class and retryability.
        match error.failure_source() {
            AgentError::Transport { retryable, .. } => {
                (RuntimeFailureClass::ProviderTransport, *retryable)
            }
            AgentError::TransportRetryAfter { .. } => {
                (RuntimeFailureClass::ProviderTransport, true)
            }
            AgentError::ModelTransport {
                problem, retryable, ..
            } => {
                let class = match problem {
                    agent_contracts::ModelTransportProblem::Timeout => {
                        RuntimeFailureClass::ProviderTimeout
                    }
                    agent_contracts::ModelTransportProblem::IncompleteStream => {
                        RuntimeFailureClass::ProviderIncompleteStream
                    }
                };
                (class, *retryable)
            }
            AgentError::ModelOutputLimit { .. } => (RuntimeFailureClass::ModelOutputLimit, false),
            AgentError::ModelAdmissionRefused { limit } => {
                use agent_contracts::ModelAdmissionLimit;

                let class = match limit {
                    ModelAdmissionLimit::Input => RuntimeFailureClass::RunInputBudget,
                    ModelAdmissionLimit::Output => RuntimeFailureClass::RunOutputBudget,
                    ModelAdmissionLimit::Requests => RuntimeFailureClass::RunRequestBudget,
                    ModelAdmissionLimit::Cost => RuntimeFailureClass::RunCostBudget,
                    ModelAdmissionLimit::Budget => RuntimeFailureClass::RunBudget,
                };
                (class, false)
            }
            AgentError::ModelProtocol { .. } => (RuntimeFailureClass::ModelOutputFormat, false),
            AgentError::Model(_) => (RuntimeFailureClass::Model, false),
            _ => (RuntimeFailureClass::Runtime, false),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn assemble_model_input(
        &self,
        assembler: &crate::prompt::PromptAssembler,
        focus: Option<&FocusState>,
        task: Option<&TaskAnchorView>,
        progress: Option<&TaskProgressView>,
        history: &MaterializedContext,
        turn_frame: &TurnFrame,
        retained_turn_exchanges: usize,
        tools: Vec<ToolSpec>,
        include_read_feedback: bool,
        include_task_note_claims: bool,
        external_refs_kept: usize,
        restored_body_limit: usize,
    ) -> (ModelInput, crate::prompt::ProtocolBodyAssemblyStats) {
        // 当轮正文缓存的可回注行交给组装器。休眠
        // 条目只有在事实表里同 path@digest 重新 Fresh（BeforeModel 重
        // 验证通过）时才恢复资格；是否回注由组装器再核对 checkpoint
        // 截断 + Fresh 事实一致。
        let suite_observation = tools
            .is_empty()
            .then(|| self.requested_suite_observation())
            .flatten();
        let suite_sequence = (tools.is_empty() && suite_observation.is_none())
            .then(|| self.requested_suite_sequence())
            .flatten();
        let prompt_progress = if suite_observation.is_some() || suite_sequence.is_some() {
            None
        } else {
            progress
        };
        let prepared_notes = self.state.turn.as_ref().and_then(|turn| {
            let earlier = turn
                .earlier_named_task_notes
                .iter()
                .filter(|note| note.directive_revision == turn.execution.directive_revision)
                .collect::<Vec<_>>();
            let mut notes = crate::prompt::task_notes_message(
                prompt_progress,
                &turn_frame.user_message,
                turn.reply_evidence.source_refresh_path(),
                &earlier,
                Some((
                    &turn.execution.task_notes,
                    turn.execution.directive_revision,
                )),
            )?;
            if self.services.handoff_reserve
                && self.services.independent_handoff
                && self.autonomous_enabled()
                && include_task_note_claims
                && tools.iter().any(|t| t.name == "context.manage")
                && let (Some(anchor), Some(progress)) = (task, prompt_progress)
            {
                notes.select_handoff_sources(
                    &turn.execution,
                    anchor,
                    progress,
                    &turn_frame.user_message,
                );
            }
            Some(notes)
        });
        let protocol_bodies = self.eligible_protocol_bodies();
        // Use the same closing choices for pricing, repacks and dispatch.
        // Only offer an ordinary reply on the eligible inspection surface.
        let inspection;
        let assembler = if self.guide_reply_surface()
            && tools.iter().any(super::task_notes::offers_guide_reply)
        {
            inspection = assembler.clone().with_guide_reply();
            &inspection
        } else {
            assembler
        };
        let (mut input, mut stats) = assembler.assemble_with_protocol_body_limit(
            focus,
            task,
            prompt_progress,
            history,
            turn_frame,
            tools,
            &protocol_bodies,
            retained_turn_exchanges,
            restored_body_limit,
            prepared_notes,
            self.state.turn.as_ref().map(|turn| &turn.execution),
        );
        // Only the outgoing checkpoint tail. Both request pricing and
        // repacking go through here, so references cannot outlive a body.
        super::note_outcomes::history::project(
            &mut input.turn_frame,
            self.services.rejected_note_history,
        );
        if !include_read_feedback {
            stats.omit_read_feedback(&mut input);
        }
        if !include_task_note_claims {
            let _ = stats.take_task_notes(&mut input);
        }
        if external_refs_kept < history.external.len() {
            stats.limit_external_refs(&mut input, history.external.as_slice(), external_refs_kept);
        }
        if let Some((recipe, output, counts, _, _)) = suite_observation {
            let coverage = if counts.has_inconclusive() {
                "TODO and cancelled statuses do not establish callback execution or an individual pass."
            } else if counts.executed == 0 {
                "Zero tests executed. Describe the absence of verification coverage."
            } else {
                "Describe only the tests and result observed in this run."
            };
            input.current_state_frame.push(ModelMessage::user(format!(
                "REQUESTED TEST RUN OBSERVED. {recipe}, call {}, process exit code 0. Runner counts {counts}. {coverage} Answer the user's request for the run result now in plain text. Cite counts and leave any further work as a separate request.",
                serde_json::json!(output.call_id),
            )));
        } else if let Some(sequence) = suite_sequence {
            input.current_state_frame.push(sequence.message());
        } else if let Some(note) = self.model_output_preparation_note(progress) {
            input.current_state_frame.push(note);
        }
        let indirect_unconfirmed_now =
            self.indirect_source_unconfirmed_now(&input, history, &stats);
        if let Some(note) = self.state.turn.as_ref().and_then(|turn| {
            turn.reply_evidence.recovery_note(
                &turn.execution,
                &stats.file_body_windows,
                &turn.turn_frame,
                &input.turn_frame,
                indirect_unconfirmed_now,
            )
        }) {
            input.current_state_frame.push(note);
        }
        if let Some((note, receipt)) = self.continuation_evidence_note(turn_frame, &stats) {
            input.current_state_frame.push(note);
            stats.continuation_receipt = receipt;
        }
        if let Some(note) =
            self.retained_file_review_notice(&turn_frame.user_message, &stats.file_body_windows)
        {
            input.current_state_frame.push(note);
        }
        if let Some(note) = self.historical_evidence_review_note(&turn_frame.user_message) {
            input.current_state_frame.push(note);
        }
        if self.services.prompt_layout()
            == agent_contracts::PromptLayout::ProtocolBeforeContextUserLast
            && self
                .state
                .turn
                .as_ref()
                .is_some_and(|turn| turn.reply_evidence.just_refreshed_source(&input.turn_frame))
            && turn_frame.user_message.len() <= 1024
        {
            let focus = input.focus_frame.get_or_insert_default();
            if let Some(TurnFrameStep::ToolResult {
                output,
                facts: Some(facts),
                ..
            }) = input.turn_frame.steps.last()
                && output.model_content.len() <= 384
                && let [touch] = facts.resource_touches()
                && agent_contracts::file_read_window_from_output(output, touch)
                    .is_some_and(|window| window.complete)
            {
                focus.push_str("\n\nRefreshed file observation (tool data)\n");
                focus.push_str(&output.model_content);
            }
            focus.push_str("\n\nCurrent user request\n");
            focus.push_str(&turn_frame.user_message);
        }
        (input, stats)
    }

    /// A settled report-only request does not create a coverage PASS or
    /// grant reuse in a later turn. Bind it to the live recipe and invocation.
    pub(super) fn current_suite_reply_basis(&self) -> Option<SuiteReplyBasis> {
        if let Some((_, output, _, source_digest, source_scope)) =
            self.requested_suite_observation()
        {
            return Some(SuiteReplyBasis {
                call_id: output.call_id.clone(),
                source_digest,
                source_scope,
                prerequisite: None,
            });
        }
        self.requested_suite_sequence()
            .map(|sequence| sequence.basis())
    }

    pub(super) fn report_only_directive(&self) -> Option<&str> {
        let task = self.state.tasks.get(self.state.task_id?)?;
        let turn = self.state.turn.as_ref()?;
        if !self.autonomous_enabled()
            || self.state.autonomous_require_verified_completion
            || task.anchor.completion_policy
                != crate::task::TaskCompletionPolicy::OperatorClosureOnly
            || !task.anchor.acceptance_criteria.is_empty()
            || !task.anchor.validation_checks.is_empty()
            || !task.anchor.open_loops.is_empty()
            || !task.anchor.working_refs.is_empty()
        {
            return None;
        }
        Some(turn.verification_directives(task).0)
    }

    fn requested_suite_observation(
        &self,
    ) -> Option<(
        &str,
        &ToolOutput,
        agent_contracts::SuiteCounts,
        ContentDigest,
        agent_contracts::VerificationSourceScope,
    )> {
        use agent_contracts::{ExecutionProcessState, SuiteEvidence};
        let probes = self.services.verification_recipe_probes()?;
        let recipe = requested_report_recipe(self.report_only_directive()?, probes)?;
        let turn = self.state.turn.as_ref()?;
        let fact = turn.execution.latest_recipe_fact(recipe)?;
        let observed = fact.recipe_observation.as_deref()?;
        let digest = observed.source_digest?;
        let counts = observed.reported_counts?;
        // A fresh, sealed run can answer what it actually did even while a
        // separate unknown-effect or coverage obligation keeps the workspace
        // from being accepted. This recovery applies only to the original
        // report-only request, after the receipt below has been checked.
        let current_report_basis = turn.execution.verification_fact_basis_is_current(fact)
            || (turn.reply_evidence.recovering_suite()
                && fact.anchor_revision == turn.execution.verification.spec_revision
                && fact.directive_revision == turn.execution.directive_revision
                && fact.workspace_revision == turn.execution.workspace_revision
                && !observed.source_changed
                && !observed.source_unconfirmed);
        if !fact.ok
            || !observed.exited
            || !counts.is_fully_classified()
            || (recipe == "python.unittest" && (counts.executed == 0 || counts.skipped != 0))
            || !SuiteEvidence::requires_counts(
                &observed.probe.recipe_id,
                &observed.probe.recipe_revision,
            )
            || !self
                .services
                .verification_recipe_probes()?
                .contains(&observed.probe)
            || !current_report_basis
        {
            return None;
        }
        turn.turn_frame.steps.iter().rev().find_map(|step| {
            let output = closeout_result(step, fact)?;
            let TurnFrameStep::ToolResult {
                facts: Some(facts), ..
            } = step
            else {
                return None;
            };
            let invocation = &facts.invocation()?.identity;
            let process = facts.process_outcome()?;
            let capture = ArtifactLocator::parse_sealed(output.artifact_ref.as_deref()?).ok()?;
            (invocation.run_id == self.core.run_id()
                && invocation.task_id == self.state.task_id
                && invocation.turn_id == turn.turn_id
                && invocation.call_id == output.call_id
                && facts.verification_source_digest() == Some(digest)
                && facts.verification_source_scope() == observed.source_scope
                && process.state == ExecutionProcessState::Exited
                && process.exit_code == Some(0)
                && process.success == Some(true)
                && !process.output_pending
                && capture.owner() == "process"
                && capture.run_id() == invocation.run_id
                && output.metadata["pipes_drained"] == true
                && output.metadata["artifact_truncated"] == false)
                .then_some((recipe, output, counts, digest, observed.source_scope))
        })
    }

    fn current_verified_closeout_fact(
        &self,
        progress: &TaskProgressView,
    ) -> Option<&crate::execution::VerificationFact> {
        let row = crate::prompt::ordinary_current_receipt_recipe(progress)?;
        let turn = self.state.turn.as_ref()?;
        let fact = turn.execution.latest_recipe_fact(&row.recipe_id)?;
        let observation = fact.recipe_observation.as_deref()?;
        let source_digest = observation.source_digest?;
        if !fact.ok
            || fact.evidence_ref.is_none()
            || !observation.exited
            || !observation.source_read_only
            || observation.probe.recipe_revision != row.revision
            || !turn.execution.verification_fact_basis_is_current(fact)
        {
            return None;
        }
        // A task-scoped recipe may report what it just executed without
        // granting permission to reuse that PASS in another turn.
        let current_turn_execution = turn.turn_frame.steps.iter().rev().any(|step| {
            closeout_result(step, fact).is_some()
                && matches!(step, TurnFrameStep::ToolResult { facts: Some(facts), .. }
                    if facts.verification_source_digest() == Some(source_digest)
                        && facts.invocation().is_some_and(|invocation|
                            invocation.identity.run_id == self.core.run_id()
                                && invocation.identity.turn_id == turn.turn_id
                                && invocation.identity.task_id.is_some()
                                && invocation.identity.task_id == self.state.task_id))
        });
        (current_turn_execution
            || (row.current_exact_pass && turn.execution.is_current_exact_evidence(fact)))
        .then_some(fact)
    }

    /// Only a reopened sealed body can supply the verified closeout note.
    async fn verified_closeout_receipt(
        &self,
        progress: &TaskProgressView,
    ) -> Option<VerifiedCloseoutReceipt> {
        use agent_contracts::ArtifactLocator;

        const MAX_RECEIPT_BYTES: usize = 2048;
        let turn = self.state.turn.as_ref()?;
        let fact = self.current_verified_closeout_fact(progress)?;
        let observation = fact.recipe_observation.as_deref()?;
        let recipe = &observation.probe;
        let reference = fact.evidence_ref.as_deref()?;
        let locator = ArtifactLocator::parse_sealed(reference).ok()?;
        if locator.owner() != "process" {
            return None;
        }
        let workspace = self.services.artifact_workspace()?;
        let run_id = self.core.run_id();
        // Reopen a bounded complete capture. A retained exact tool result
        // can carry the body for this request without a second copy.
        let (bytes, size) = tokio::time::timeout(
            std::time::Duration::from_millis(150),
            workspace.read_sealed_artifact_prefix_for_run(reference, run_id, MAX_RECEIPT_BYTES),
        )
        .await
        .ok()?
        .ok()?;
        let body = if bytes.len() as u64 == size {
            String::from_utf8(bytes)
                .ok()
                .filter(|body| !body.trim().is_empty())
        } else {
            None
        };
        let current_call = turn
            .turn_frame
            .steps
            .iter()
            .rev()
            .find_map(|step| closeout_result(step, fact).map(|output| output.call_id.clone()));
        let reported = current_closeout_report(&turn.execution, fact).cloned();
        Some(VerifiedCloseoutReceipt {
            reference: reference.to_owned(),
            body,
            recipe_id: recipe.recipe_id.clone(),
            revision: recipe.recipe_revision.clone(),
            workspace_revision: fact.workspace_revision,
            source_digest: observation.source_digest?,
            source_scope: observation.source_scope,
            current_call,
            suite_counts: observation.reported_counts,
            reported,
        })
    }

    fn model_output_preparation_note(
        &self,
        progress: Option<&TaskProgressView>,
    ) -> Option<agent_contracts::ModelMessage> {
        let execution = &self.state.turn.as_ref()?.execution;
        let cap = self.services.model_capabilities().max_output_tokens;
        let receipt_supports_delivery = progress
            .and_then(|progress| self.current_verified_closeout_fact(progress))
            .is_some_and(|fact| closeout_fact_supports_delivery(execution, fact));
        let compact_closeout = receipt_supports_delivery
            && progress.is_some_and(crate::prompt::ordinary_receipt_can_be_foregrounded)
            && execution.model_output_recovery.is_some();
        let report_chars = (cap > 0
            && receipt_supports_delivery
            && (compact_closeout
                || progress.is_some_and(crate::prompt::recipe_report_can_be_considered)))
        .then_some((cap / 4).clamp(64, 2048));
        let text_only = progress
            .and_then(|view| view.decision_budget)
            .is_some_and(crate::prompt::budget_text_only);
        let recovery = execution.output_limit_recovery_note(report_chars, text_only).or_else(|| {
            (compact_closeout && !text_only).then(|| {
                "CURRENT SOURCE VERIFIED. If this covers the current request, give a short final answer with the result and required references. If a requirement still needs work, choose the next tool to check or complete it.".to_owned()
            })
        });
        let ready_receipt = receipt_supports_delivery
            && progress.is_some_and(crate::prompt::ordinary_receipt_can_be_foregrounded);
        let planning = if self.autonomous_enabled() && cap > 0 && !compact_closeout {
            let chars = (cap / 4).clamp(64, 2048);
            Some(if text_only {
                format!(
                    "MODEL OUTPUT BUDGET max_tokens={cap} target_new_text_chars={chars} (planning estimate)."
                )
            } else if ready_receipt {
                format!(
                    "MODEL OUTPUT BUDGET max_tokens={cap} target_new_text_chars={chars} per decision. Tool arguments and answer text share the limit."
                )
            } else {
                format!(
                    "MODEL OUTPUT BUDGET max_tokens={cap} target_new_text_chars={chars} per decision. Tool JSON and response text share the output cap. For long code or reports, persist small complete parts with revision-checked edits; carry the returned revision and preserve prior content. The character target is conservative planning guidance, not a tokenizer guarantee. Clipped arguments never execute. Existing permissions and total budgets still apply."
                )
            })
        } else {
            None
        };
        let transport=execution.autonomous_budget.as_ref()
            .filter(|budget|budget.transport_recoveries_used>0)
            .map(|budget|format!("MODEL TRANSPORT RECOVERY used={}/{}. A previous pure model response failed before acceptance. Its partial calls were discarded; prior accepted observations remain. Make a fresh decision for the original task. Existing decision/deadline/token limits and all unknown usage reservations remain charged. This note grants no effect permission.",budget.transport_recoveries_used,self.state.autonomous_transport_recovery_limit));
        let probe_policy=self.state.retain_settled_probe_failures.then(||"HOST GOAL COMPLETION POLICY: after current trusted verification covers every declared goal criterion, native known-exited unlinked exploratory failures may remain as history. Linked validation failures, unknown/pending work, obligations and Core recovery fences still block. Keep verification current and finish through task.complete; this policy grants no effects.".to_owned());
        let closeout = self.closeout_budget_note();
        let probe_policy = probe_policy.map(|policy| if text_only {
            "HOST GOAL COMPLETION POLICY: existing obligations and recovery fences apply. A text reply grants no effects and does not close the task.".to_owned()
        } else { policy });
        let notes = [planning, recovery, transport, probe_policy, closeout]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        (!notes.is_empty()).then(|| agent_contracts::ModelMessage::user(notes.join("\n")))
    }

    pub(super) fn closeout_body_bytes(&self, input: &ModelInput) -> Option<usize> {
        let serial_tools = self
            .state
            .turn
            .as_ref()
            .is_some_and(|turn| turn.execution.requests_serial_recovery_tools());
        let mut request = input.clone().into_request(
            serde_json::json!({"runtime_serial_tool_recovery": serial_tools}),
            CancellationToken::new(),
        );
        if let Some(routing) = self.services.cache_routing() {
            let task = self
                .state
                .task_id
                .map(|id| id.to_string())
                .unwrap_or_else(|| "unassigned".to_string());
            request.prompt_cache_key = Some(routing.key_for(&task, "main"));
        }
        self.services
            .model_transport()
            .closeout_request_body_bytes(&request)
    }

    async fn refresh_budget(&self) -> Option<agent_contracts::CumulativeBudgetFeedback> {
        let transport = self.services.model_transport();
        let cancel = CancellationToken::new();
        let fresh = tokio::time::timeout(
            Duration::from_millis(220),
            transport.refresh_closeout_budget(&cancel),
        )
        .await;
        cancel.cancel();
        Some(fresh.ok()??.sanitized())
    }

    async fn closeout_wire_room(
        &self,
        input: &ModelInput,
        early_refresh: bool,
    ) -> Option<RunInputRoom> {
        // An explicitly configured relay applies the same input reservation
        // to ordinary and autonomous replies. Both a trusted ledger and a
        // deterministic transport quote are required for local repacking.
        let transport = self.services.model_transport();
        let mut feedback = transport.cumulative_budget_feedback()?.sanitized();
        if feedback.state == agent_contracts::CumulativeBudgetState::Unavailable {
            return None;
        }
        if feedback.state == agent_contracts::CumulativeBudgetState::Current {
            feedback
                .snapshot
                .as_ref()?
                .input_reservation_overhead_bytes?;
        }
        // Other protocols keep their ordinary feedback cycle.
        let body_bytes = self.closeout_body_bytes(input)?;
        if feedback.state == agent_contracts::CumulativeBudgetState::Awaiting && !early_refresh {
            feedback = self.refresh_budget().await?;
        }
        if feedback.state != agent_contracts::CumulativeBudgetState::Current {
            return None;
        }
        let snapshot = feedback.snapshot?;
        let remaining = snapshot.input_remaining()?;
        // Autonomous exhaustion has its own stop and accounting path. For
        // ordinary turns a confirmed zero input allowance still has to reach
        // the local refusal guard, including when all input is reserved.
        if snapshot.exhausted() && (self.autonomous_enabled() || remaining != 0) {
            return None;
        }
        Some(RunInputRoom {
            remaining: usize::try_from(remaining).unwrap_or(usize::MAX),
            overhead: usize::try_from(snapshot.input_reservation_overhead_bytes?).ok()?,
            body_bytes,
        })
    }

    fn closeout_budget_note(&self) -> Option<String> {
        let feedback = self
            .services
            .model_transport()
            .cumulative_budget_feedback()?
            .sanitized();
        if feedback.state != agent_contracts::CumulativeBudgetState::Current {
            return None;
        }
        let snapshot = feedback.snapshot?;
        let remaining = snapshot.remaining_forwards();
        if remaining == 1 && self.last_investigation_request() {
            if self.received_read_only_handoff()
                && self.state.turn.as_ref().is_some_and(|turn| {
                    !turn
                        .research
                        .excerpts_received(turn.execution.directive_revision)
                })
            {
                return Some("RUN BUDGET CLOSEOUT remaining_requests=1. No complete set of independent excerpts is confirmed. Give the supported result from current sources and name the gap. No more tools. This reply does not close the durable task.".into());
            }
            return Some("RUN BUDGET CLOSEOUT remaining_requests=1. Give the supported answer now. State exactly what could not be verified. This reply does not close the durable task.".into());
        }
        let headroom = agent_contracts::CLOSEOUT_REQUEST_HEADROOM;
        let low = remaining <= headroom
            || snapshot.input_remaining().is_some_and(|tokens| {
                tokens
                    <= snapshot
                        .observed_input_reservation_peak
                        .saturating_mul(headroom)
            })
            || snapshot.output_remaining().is_some_and(|tokens| {
                tokens
                    <= snapshot
                        .observed_output_reservation_peak
                        .saturating_mul(headroom)
            });
        low.then(|| {
            format!(
                "RUN BUDGET CLOSEOUT remaining_requests={remaining} remaining_input_tokens={} remaining_output_tokens={}. Deliver with the current receipt when it covers the request. Check only concrete gaps or changed inputs. Report remaining gaps.",
                snapshot.input_remaining().map_or_else(|| "unreported".into(), |value| value.to_string()),
                snapshot.output_remaining().map_or_else(|| "unreported".into(), |value| value.to_string()),
            )
        })
    }

    pub(super) fn sync_model_output_recovery(&mut self) {
        let state = self
            .state
            .turn
            .as_ref()
            .and_then(|turn| turn.execution.model_output_recovery.clone());
        if let Some(state) = state
            && let Some(task) = self
                .state
                .task_id
                .and_then(|id| self.state.tasks.get_mut(id))
            && task.resume.model_output_recovery.as_ref() != Some(&state)
        {
            // Usage/recovery spending survives cancellation even when no
            // tool observation was committed in this turn.
            task.resume.model_output_recovery = Some(state);
            self.accrue_checkpoint_debt(
                crate::checkpoint::CheckpointDebtReason::ModelOutputRecoveryChanged,
            );
        }
    }

    /// T1 (R2): the single recompute exit of final packing. Assembles the
    /// actual request input and — when the current projection mode calls
    /// for it — the diagnostic packing probe, then derives every count from
    /// those assemblies. The trimming loop and the settlement-projection
    /// revocation both go through here, so `estimated_input_tokens` and the
    /// budget check can only ever describe the request that is published.
    ///
    /// T1 抽取方案（本片完成计数单一出口；完整纯函数化按下述边界落地，
    /// 不另起第二套待办）：把「候选构建 → 统一裁剪 → 投影修订 → 最终
    /// 消息与工具表面 → 覆盖/计数/缓存计划 → 一次发布」收敛为一个纯决策
    /// 函数 `plan_final_publish(input: FinalPackDecisionInput) ->
    /// FinalPackDecision`，Actor 只保留调度、身份与提交。所需输入全部
    /// 值语义：已验证的 `MaterializedContext`、`RoundSurfacePlan` 快照、
    /// 三个投影视图（base/actual/packing）、预算（send_window、
    /// output_reserve）、`active_anchor_revision` 与组装所需的只读目录/
    /// 协议正文行。输出即 [`FinalPackInputs`] 加 `required_item_ids` 的
    /// 终态与 `proof_surface_available` 变化。两处 `&self` 依赖按现有
    /// 签名直接搬进输入结构即可纯化：`assemble_model_input`（只读
    /// assembler + 目录 + 协议正文行）与 `project_completion_repair`
    /// （只读 readiness 投影）。回归保护：现有 final-pack /
    /// settlement / input_bounds 三组反例保持红→绿等价，报告计数与
    /// 线上请求逐字节相等由
    /// `settlement_projection_revocation_republishes_counts_from_the_final_request`
    /// 钉住。
    #[allow(clippy::too_many_arguments)]
    fn reassemble_final_pack_inputs(
        &self,
        runtime_focus: Option<&FocusState>,
        task_view: Option<&TaskAnchorView>,
        progress_view: Option<&TaskProgressView>,
        packing_progress_view: Option<&TaskProgressView>,
        materialized: &MaterializedContext,
        turn_frame: &TurnFrame,
        retained_turn_exchanges: usize,
        tool_specs: Vec<ToolSpec>,
        include_read_feedback: bool,
        include_task_note_claims: bool,
        external_refs_kept: usize,
        restored_body_limit: usize,
        assemble_counterfactual: bool,
    ) -> FinalPackInputs {
        let counterfactual_specs = assemble_counterfactual.then(|| tool_specs.clone());
        let (input, body_cache_stats) = self.assemble_model_input(
            &self.assembler,
            runtime_focus,
            task_view,
            progress_view,
            materialized,
            turn_frame,
            retained_turn_exchanges,
            tool_specs,
            include_read_feedback,
            include_task_note_claims,
            external_refs_kept,
            restored_body_limit,
        );
        let actual =
            FinalPackView::priced(input, body_cache_stats, self.services.price_dense_input());
        let counterfactual = counterfactual_specs.map(|specs| {
            let (input, stats) = self.assemble_model_input(
                &self.assembler,
                runtime_focus,
                task_view,
                packing_progress_view,
                materialized,
                turn_frame,
                retained_turn_exchanges,
                specs,
                include_read_feedback,
                include_task_note_claims,
                external_refs_kept,
                restored_body_limit,
            );
            FinalPackView::priced(input, stats, self.services.price_dense_input())
        });
        FinalPackInputs {
            actual,
            counterfactual,
        }
    }

    /// Same task/decision, new preview. Context receives the budget and
    /// exact visibility of this smaller protocol tail, so a descriptor from
    /// the discarded preview cannot substitute for a now-missing body.
    fn repacked_context_query(&self, plan: &ModelRoundPlan) -> ContextQuery {
        let mut progress = plan.base_progress_view.clone();
        if settlement_packing_projects(
            plan.settlement_candidate,
            plan.project_settlement,
            plan.settlement_projection_diagnostics,
        ) && let Some(progress) = progress.as_mut()
        {
            progress.settlement = Some(crate::task::SETTLED_CANDIDATE_PROMPT_LINE.to_string());
        }
        let pack_window = engine_pack_window(
            Some(plan.send_window),
            self.services.context_budget_tokens(),
        );
        let charged_turn = crate::budget::model_message_tokens(
            &plan
                .turn_frame
                .checkpointed_messages(plan.retained_turn_exchanges),
        )
        .saturating_sub(plan.send_window.saturating_sub(pack_window));
        let budget = ModelBudget::compute(
            pack_window,
            plan.output_reserve,
            self.assembler.system_prompt_tokens(),
            crate::prompt::focus_frame_tokens_with_input(
                plan.runtime_focus.as_ref(),
                plan.task_view.as_ref(),
                progress.as_ref(),
                &plan.turn_frame.user_message,
            ),
            charged_turn,
            approx_layer_tokens(&plan.surface_plan.specs()),
        );
        let retained_context = crate::prompt::retained_context_projections(
            &plan.turn_frame,
            plan.retained_turn_exchanges,
        );
        let current_input = plan.turn_frame.user_message.clone();
        ContextQuery {
            current_input: current_input.clone(),
            budget_tokens: budget.context_frame_budget,
            hints: ContextHints {
                prior_reply_to: plan.prior_reply_to,
                prior_reply_mode: plan.prior_reply_mode,
                max_selected_items: Some(CONTEXT_CONSUMPTION_ACK_ITEM_CAP),
                anchor_roots: self
                    .state
                    .tasks
                    .active()
                    .and_then(|id| self.state.tasks.get(id))
                    .map(|task| crate::task::anchor_root_claims(&task.anchor))
                    .unwrap_or_default(),
                task: plan.task_view.as_ref().map(TaskAnchorView::context_hint),
                checked_files: plan
                    .base_progress_view
                    .as_ref()
                    .map(|view| view.checked_files.clone())
                    .unwrap_or_default(),
                visible_body_identities: retained_context.identities,
                visible_body_windows: retained_context.windows,
                receipt_projection_costs: retained_context.receipt_costs,
                user_text_projection_costs: crate::prompt::user_text_projection_costs(
                    plan.task_view.as_ref(),
                    &plan.turn_frame,
                ),
                foreground_resources: related_foreground_resources(
                    plan.base_progress_view.as_ref(),
                    self.foreground_resource_hints(&plan.turn_frame, &current_input),
                ),
                foreground_token_limit: None,
            },
        }
    }

    /// Re-injectable protocol bodies with their real exposed windows. The
    /// rows are the assembler's own row type, so the coverage each row can
    /// prove travels with it instead of being re-derived (F01).
    fn eligible_protocol_bodies(&self) -> Vec<crate::prompt::ProtocolBodyRow> {
        self.state
            .turn
            .as_ref()
            .map(|turn| {
                let fresh_identities: Vec<(String, String)> = turn
                    .execution
                    .checked_files
                    .iter()
                    .filter(|fact| fact.freshness == agent_contracts::ResourceFreshness::Fresh)
                    .map(|fact| (fact.path.clone(), fact.digest.clone()))
                    .collect();
                let mut rows = turn.protocol_bodies.eligible_rows(&fresh_identities);
                if self.services.named_views() {
                    let evidence = self.services.view_evidence();
                    let active = super::view_evidence::selection(turn, evidence);
                    let focused = |w: &agent_contracts::FileBodyWindow| {
                        active.is_some_and(|v| v.view.focus.contains(w))
                    };
                    // A switch only folds optional carry, never a live read or
                    // independently requested evidence. Keep the sealed source.
                    rows.retain(|row| {
                        !row.carried
                            || row
                                .window
                                .as_ref()
                                .is_none_or(|w| !turn.investigation_only.contains(w) || focused(w))
                    });
                    rows.sort_by_key(|row| !row.window.as_ref().is_some_and(focused));
                    if evidence && let Some(view) = active {
                        super::view_evidence::project_rows(turn, view, &mut rows);
                    }
                }
                rows
            })
            .unwrap_or_default()
    }

    /// Exact schema roots for one safe point. This is a projection of
    /// existing authority/facts plus explicit model calls; it never chooses
    /// an action, command or argument for the model.
    pub(super) fn tool_lease_roots(
        &self,
        catalog: &[ToolSpec],
        decision_calls: &[ToolCall],
        include_turn_leases: bool,
        include_active_tool: bool,
    ) -> Vec<String> {
        let active_task = self
            .state
            .task_id
            .and_then(|task_id| self.state.tasks.get(task_id));
        let snapshot = self.round_snapshot();
        let mut roots: Vec<String> = active_task
            .map(|task| {
                task.tool_requirements
                    .entries
                    .iter()
                    .map(|requirement| requirement.tool_name.clone())
                    .collect()
            })
            .unwrap_or_default();
        if self.autonomous_enabled() && !roots.iter().any(|name| name == "task.manage") {
            roots.push("task.manage".into());
        }

        let verification_due = snapshot
            .map(|round| round.verification.due)
            .unwrap_or(false);
        let verification_source_tools: Vec<String> = if verification_due {
            active_task
                .and_then(|task| {
                    self.state.turn.as_ref().map(|turn| {
                        turn.execution
                            .verification_source_tools(task.anchor.verification_revision)
                    })
                })
                .unwrap_or_default()
                .into_iter()
                .filter(|tool_name| catalog.iter().any(|spec| spec.name == *tool_name))
                .collect()
        } else {
            Vec::new()
        };
        roots.extend(verification_source_tools.iter().cloned());

        let derived = crate::policy::derive_task_roots(crate::policy::TaskRootInput {
            anchor: active_task.map(|task| &task.anchor),
            focus_goal: active_task.map(|task| task.goal.as_str()),
            active_tool: include_active_tool
                .then_some(self.state.active_tool.as_deref())
                .flatten(),
            catalog,
            verification_due: verification_due && verification_source_tools.is_empty(),
            turn_intent: self
                .state
                .turn
                .as_ref()
                .map(|turn| turn.turn_frame.user_message.as_str())
                .filter(|intent| !intent.is_empty()),
            has_failures: snapshot
                .map(|round| round.needs.unresolved_failure)
                .unwrap_or(false),
            has_external_context: snapshot
                .map(|round| round.needs.evidence_needed)
                .unwrap_or(false),
        });
        roots.extend(derived.into_iter().map(|requirement| requirement.tool_name));

        if snapshot
            .and_then(|round| round.progress.process_sessions.as_ref())
            .is_some_and(|inventory| inventory.incomplete || !inventory.sessions.is_empty())
        {
            // A managed handle roots its control schema, not execution
            // permission. Exited handles may still need an explicit drain/stop.
            roots.push("process.session".into());
        }

        if snapshot.is_some_and(|round| {
            round.needs.evidence_needed || round.needs.open_loop_needs_evidence
        }) {
            roots.push(CONTEXT_MANAGE.to_string());
        }
        if let Some(turn) = self.state.turn.as_ref() {
            // Unresolved obligations keep their exact source tool surfaced
            // independently of the short-lived load/result lease switch:
            // the ledger recorded a trusted association when the row opened,
            // and this derived view releases it exactly when the row dies.
            let obligation_source_tools = turn.execution.obligation_source_tools();
            roots.extend(obligation_source_tools.iter().cloned());
            // Explicit loads are a bounded continuity source for the active
            // directive. Unlike the one-decision result lease, this root must
            // also participate in the reconciliation call that deliberately
            // excludes short-lived turn leases; otherwise an intervening
            // fs.read/edit would evict a capability the model explicitly
            // loaded for the current work loop.
            roots.extend(
                turn.directive_loaded_tools
                    .iter()
                    .take(MAX_DIRECTIVE_LOADED_TOOLS)
                    .cloned(),
            );
            if include_turn_leases {
                roots.extend(turn.pending_loaded_tools.iter().cloned());
                roots.extend(turn.result_delivery_tools.iter().cloned());
            }
        }
        roots.extend(decision_calls.iter().map(|call| call.name.clone()));
        roots.sort();
        roots.dedup();
        roots
    }

    /// Settle optional schema leases after one successful model decision.
    /// The decision consumes the previous result-delivery lease. A pending
    /// explicit load is consumed only when that exact tool is called, so
    /// sequential loads form a task-local cohort instead of evicting each
    /// other at adjacent decisions. The directive cohort additionally keeps
    /// explicitly loaded tools available across non-empty decisions; an empty
    /// decision ends the turn and releases that cohort plus every unused
    /// pending load. Reconciliation happens before dispatch, while the actor
    /// is at a surface-safe boundary.
    pub(super) async fn reconcile_model_decision_leases(
        &mut self,
        calls: &[ToolCall],
    ) -> AgentResult<()> {
        let Some((turn_id, model_round, catalog)) = self.state.turn.as_ref().map(|turn| {
            (
                turn.turn_id,
                turn.model_round,
                turn.tool_surface
                    .as_ref()
                    .map(|surface| surface.specs.clone())
                    .unwrap_or_default(),
            )
        }) else {
            return Ok(());
        };
        // An empty decision is the terminal edge of this directive. Release
        // the continuity cohort before computing roots so the catalog can
        // cool explicitly loaded optional schemas at the same safe point;
        // non-empty decisions keep the cohort alive for the next action.
        if calls.is_empty()
            && let Some(turn) = self.state.turn.as_mut()
        {
            turn.directive_loaded_tools.clear();
        }
        let pending_loaded_tools = self
            .state
            .turn
            .as_ref()
            .map(|turn| {
                if calls.is_empty() {
                    Vec::new()
                } else {
                    turn.pending_loaded_tools
                        .iter()
                        .filter(|name| {
                            !calls.iter().any(|call| call.name.as_str() == name.as_str())
                        })
                        .cloned()
                        .collect::<Vec<_>>()
                }
            })
            .unwrap_or_default();
        let mut roots = self.tool_lease_roots(&catalog, calls, false, false);
        roots.extend(pending_loaded_tools.iter().cloned());
        roots.sort();
        roots.dedup();
        let report = self.services.tool_reconcile_leases(&roots);
        if report.examined_loaded_optional > 0 {
            self.core
                .emit_event(RuntimeEvent::ToolLeasesReconciled {
                    turn_id,
                    model_round,
                    boundary: ToolLeaseBoundary::ModelDecision,
                    report,
                })
                .await?;
        }

        let mut delivery: Vec<String> = calls.iter().map(|call| call.name.clone()).collect();
        delivery.sort();
        delivery.dedup();
        if let Some(turn) = self.state.turn.as_mut() {
            turn.pending_loaded_tools = pending_loaded_tools;
            turn.result_delivery_tools = delivery;
        }
        // The model decision just consumed the prior active tool's result.
        // New calls establish their own active identity when dispatched.
        self.state.active_tool = None;
        Ok(())
    }

    fn capture_round_snapshot(&mut self, current_input: &str, has_external_context: bool) {
        let max_rounds = self.decision_round_limit();
        let autonomous_view = self.autonomous_view();
        let task = self
            .state
            .task_id
            .and_then(|task_id| self.state.tasks.get(task_id))
            .filter(|task| task.status != crate::task::TaskStatus::Completed);
        let (focus_goal, anchor) = match task {
            Some(task) if task.status != crate::task::TaskStatus::Completed => {
                (Some(task.goal.clone()), Some(task.anchor.clone()))
            }
            _ => (None, None),
        };
        let Some(turn) = self.state.turn.as_mut() else {
            return;
        };
        let task_verification = task.and_then(|task| {
            let (directive, prior) = turn.verification_directives(task);
            crate::task::project_task_verification(
                task,
                &turn.execution,
                self.services.verification_coverage_declarations(),
                directive,
                prior,
                self.services.verification_recipe_probes(),
                Some(turn.turn_id),
            )
        });
        let mut snapshot = crate::execution::RoundExecutionSnapshot::capture(
            &mut turn.execution,
            current_input,
            focus_goal.as_deref(),
            anchor.as_ref(),
            has_external_context,
            task_verification,
        );
        snapshot.progress.decision_budget = Some(agent_contracts::ModelDecisionBudget {
            current_round: turn.model_round,
            max_rounds,
        });
        snapshot.progress.autonomous_execution = autonomous_view;
        snapshot.progress.discovery_searches_used =
            Some(self.state.discovery_budget.queries_this_turn());
        snapshot.progress.process_sessions = self
            .state
            .task_id
            .and_then(|task_id| self.services.tools().process_sessions(task_id))
            .map(|mut inventory| {
                let task_id = self.state.task_id.expect("inventory is task scoped");
                let before = inventory.sessions.len();
                inventory.sessions.retain(|row| {
                    row.task_id == Some(task_id)
                        && row
                            .session_id
                            .parse::<agent_contracts::ContextItemId>()
                            .is_ok()
                        && row.start_arguments_digest.len() == 64
                        && row
                            .start_arguments_digest
                            .bytes()
                            .all(|byte| byte.is_ascii_hexdigit())
                });
                inventory.incomplete |= before != inventory.sessions.len();
                if inventory.sessions.len() > agent_contracts::MAX_PROCESS_SESSION_OBSERVATIONS {
                    inventory.incomplete = true;
                    inventory
                        .sessions
                        .truncate(agent_contracts::MAX_PROCESS_SESSION_OBSERVATIONS);
                }
                inventory
            });
        turn.execution
            .reconcile_runtime_inventory(snapshot.progress.process_sessions.as_ref());
        turn.round_snapshot = Some(snapshot);
    }

    pub(super) fn round_snapshot(&self) -> Option<&crate::execution::RoundExecutionSnapshot> {
        self.state
            .turn
            .as_ref()
            .and_then(|turn| turn.round_snapshot.as_ref())
    }

    fn round_verification(&self) -> Option<&crate::execution::VerificationProjection> {
        self.round_snapshot().map(|snapshot| &snapshot.verification)
    }

    fn foreground_resource_hints(
        &self,
        _turn_frame: &TurnFrame,
        current_input: &str,
    ) -> Vec<ResourceKey> {
        if let Some(snapshot) = self.round_snapshot() {
            return snapshot.foreground_resources.clone();
        }
        let Some(turn) = self.state.turn.as_ref() else {
            let Some(task_id) = self.state.task_id else {
                return Vec::new();
            };
            let Some(task) = self.state.tasks.get(task_id) else {
                return Vec::new();
            };
            return task.resume.foreground_resources(current_input);
        };
        turn.execution.foreground_resources(current_input)
    }

    async fn runtime_prompt_focus(
        &self,
        turn_frame: &TurnFrame,
        proof_surface_available: bool,
    ) -> (
        Option<FocusState>,
        Option<TaskAnchorView>,
        Option<TaskProgressView>,
        bool,
    ) {
        let Some(task_id) = self.state.task_id else {
            return (None, None, None, false);
        };
        let Some(task) = self.state.tasks.get(task_id) else {
            return (None, None, None, false);
        };
        let mut focus = FocusState::for_task(task_id, task.goal.clone());
        if !turn_frame.user_message.is_empty() {
            focus.current_query = turn_frame.user_message.clone();
        }
        let mut progress = if self.services.project_task_progress() {
            if let Some(snapshot) = self.round_snapshot() {
                Some(snapshot.progress.clone())
            } else if let Some(turn) = self.state.turn.as_ref() {
                Some(turn.execution.view())
            } else {
                Some(task.resume.view())
            }
        } else {
            None
        };
        if let Some(progress) = progress.as_mut() {
            let execution = self
                .state
                .turn
                .as_ref()
                .map(|turn| &turn.execution)
                .unwrap_or(&task.resume);
            if self.round_snapshot().is_none() {
                let (directive, prior) = self
                    .state
                    .turn
                    .as_ref()
                    .map_or(("", &[][..]), |turn| turn.verification_directives(task));
                progress.task_verification = crate::task::project_task_verification(
                    task,
                    execution,
                    self.services.verification_coverage_declarations(),
                    directive,
                    prior,
                    self.services.verification_recipe_probes(),
                    self.state.turn.as_ref().map(|turn| turn.turn_id),
                );
            }
            progress.validation_checks =
                execution.project_validation_checks(&task.anchor.validation_checks);
            progress.validation_association_overflow = execution.validation_association_overflow;
            // One bounded source group. No extra roots or residency promotion.
            let round = self.state.turn.as_ref().map_or(0, |turn| turn.model_round);
            let paths = execution.validation_source_paths(&task.anchor.validation_checks, round);
            progress.related_sources = execution.validation_source_versions(&paths);
        }
        self.project_completion_repair(&mut progress, proof_surface_available);
        // Advisory completion-opportunity (default off): project the bounded
        // closure statement only while the one-decision lease is live.
        if let Some(progress) = progress.as_mut().filter(|_| {
            self.state
                .turn
                .as_ref()
                .is_some_and(|turn| turn.opportunity_lease.is_some())
        }) {
            progress.completion_opportunity =
                Some(crate::opportunity::OPPORTUNITY_PROMPT_LINE.to_string());
        }
        // Compute the joined fact independently of the experiment switch.
        // The caller builds baseline/treatment frames from this same value,
        // packs against the larger frame, and sends only the selected arm.
        let settlement_candidate = progress.is_some()
            && match self.state.turn.as_ref() {
                Some(turn) => {
                    self.task_settlement_label(&turn.execution)
                        == agent_contracts::SettlementLabel::SettledCandidate
                }
                None => {
                    self.task_settlement_label(&task.resume)
                        == agent_contracts::SettlementLabel::SettledCandidate
                }
            };
        let mut anchor_view = crate::task::task_anchor_view(&task.anchor);
        anchor_view.continuation = self
            .state
            .turn
            .as_ref()
            .map(|turn| &turn.execution)
            .unwrap_or(&task.resume)
            .continuation_view(
                !task.anchor.next_action.is_empty(),
                task.anchor
                    .resume_notes
                    .as_ref()
                    .map_or(&[], |selection| selection.notes.as_slice()),
                task.current_directive.as_ref().and_then(|d| {
                    d.inline_body.as_deref().or_else(|| {
                        let body = self.state.turn.as_ref()?.turn_frame.user_message.as_str();
                        (d.input.digest.as_deref()
                            == Some(
                                agent_contracts::ContentDigest::sha256_bytes(body.as_bytes())
                                    .to_string()
                                    .as_str(),
                            ))
                        .then_some(body)
                    })
                }),
            );
        if let Some(turn) = self.state.turn.as_ref() {
            anchor_view.user_directives =
                Some(Box::new(agent_contracts::UserDirectiveHistoryView {
                    committed_reply_ids: if self.services.committed_reply_history {
                        task.directive_history
                            .prior
                            .iter()
                            .chain(task.current_directive.iter())
                            .filter(|d| d.committed_reply.is_some())
                            .filter_map(|d| d.input.input_id)
                            .filter(|id| {
                                turn.prior_user_directives.iter().any(|p| p.input_id == *id)
                            })
                            .collect()
                    } else {
                        Vec::new()
                    },
                    task_id: task.id,
                    complete: task.directive_history.complete,
                    explicitly_edited: task.directive_history.explicitly_edited,
                    prior: turn.prior_user_directives.clone(),
                }));
        }
        (
            Some(focus),
            Some(anchor_view),
            progress,
            settlement_candidate,
        )
    }

    /// Completion repair is a Runtime liveness layer, not the optional
    /// TaskProgress experiment. It therefore creates a minimal bounded frame
    /// when needed and always renders against the tool surface that will
    /// actually reach the provider.
    fn project_completion_repair(
        &self,
        progress: &mut Option<TaskProgressView>,
        proof_surface_available: bool,
    ) {
        let due = self.state.turn.as_ref().is_some_and(|turn| {
            latest_completion_gate_was_refused(&turn.turn_frame)
                || turn.execution.completion_repair.is_some()
        });
        if !due {
            return;
        }
        let readiness = self.completion_readiness(CompletionIntent::ModelProposal, None);
        let episode = self
            .state
            .turn
            .as_ref()
            .and_then(|turn| turn.execution.completion_repair.as_ref())
            .filter(|record| record.matches_episode(&readiness));
        // Persist only typed episode facts as authority. Plan/text in old
        // checkpoints are diagnostic compatibility fields and are never
        // injected into the prompt.
        let (_, rendered) = self.completion_repair_plan(
            &readiness,
            episode.map(|record| record.refusal_count).unwrap_or(0),
            episode.map(|record| record.no_progress_steps).unwrap_or(0),
            episode.is_some_and(|record| record.terminal_applies(&readiness)),
            proof_surface_available,
        );
        if progress.is_none() {
            let source = self
                .state
                .turn
                .as_ref()
                .map(|turn| turn.execution.view())
                .or_else(|| {
                    self.state
                        .task_id
                        .and_then(|task_id| self.state.tasks.get(task_id))
                        .map(|task| task.resume.view())
                })
                .unwrap_or_default();
            *progress = Some(TaskProgressView {
                anchor_revision: source.anchor_revision,
                workspace_revision: source.workspace_revision,
                failed_commands: source.failed_commands,
                unresolved_blockers: source.unresolved_blockers,
                completion_commit_failure: source.completion_commit_failure,
                ..TaskProgressView::default()
            });
        }
        progress
            .as_mut()
            .expect("repair projection exists")
            .completion_repair = Some(bounded_preview(&rendered, COMPLETION_REPAIR_VIEW_CHARS));
        progress
            .as_mut()
            .expect("repair projection exists")
            .completion_repair_scope = Some(readiness.repair_scope());
    }
}

#[cfg(test)]
mod failure_class_tests {
    use super::*;

    fn context_item(retention: ContextRetention, content: &str) -> MaterializedItem {
        MaterializedItem {
            item_id: agent_contracts::ContextItemId::new(),
            kind: agent_contracts::ContextKind::Note,
            scope: agent_contracts::ContextScope::Task,
            attention: agent_contracts::AttentionState::Active,
            semantic: agent_contracts::SemanticState::Live,
            retention,
            content: content.into(),
            source: None,
            file_path: None,
            file_revision: None,
            file_start_line: None,
            file_end_line: None,
            partial_body: false,
        }
    }

    #[test]
    fn guide_list_reservation_yields_only_optional_assistant_history() {
        use agent_contracts::ContextKind;
        let history = |s: &str| MaterializedItem {
            kind: ContextKind::AssistantMessage,
            ..context_item(ContextRetention::Working, s)
        };
        let mut pinned = history("required");
        pinned.retention = ContextRetention::Pinned;
        let required = history("current source");
        let mut ctx = MaterializedContext {
            required_item_ids: vec![required.item_id],
            items: vec![
                pinned,
                required,
                context_item(ContextRetention::Working, "owner note"),
                MaterializedItem {
                    kind: ContextKind::UserMessage,
                    ..history("user")
                },
                MaterializedItem {
                    kind: ContextKind::ToolObservation,
                    ..history("observation")
                },
                MaterializedItem {
                    file_path: Some("file".into()),
                    ..history("source")
                },
            ],
            foreground: vec![history("foreground")],
            ..Default::default()
        };
        assert!(list_history_candidate(&ctx, |_| false).is_none());
        ctx.items.push(history("later"));
        let choice = list_history_candidate(&ctx, |_| false).unwrap();
        assert_eq!(choice.index, 6);
        assert_eq!(choice.partition, FinalPackPartition::SelectedBody);
        assert!(!choice.required);
        assert!(list_history_candidate(&ctx, |_| true).is_none());
    }

    fn completion_result(ok: bool, refused: Option<&str>) -> ToolOutput {
        ToolOutput {
            call_id: "completion-call".into(),
            tool_name: "task.complete".into(),
            ok,
            summary: "completion".into(),
            model_content: "completion".into(),
            artifact_ref: None,
            metadata: refused
                .map(|refused| serde_json::json!({"refused": refused}))
                .unwrap_or_else(|| serde_json::json!({"accepted": true})),
        }
    }

    #[test]
    fn only_the_latest_completion_result_arms_repair() {
        let mut frame = TurnFrame::new("task");
        frame.push_tool_result(
            completion_result(false, Some("completion_gate")),
            None,
            agent_contracts::ToolExecutionFacts::default(),
        );
        assert!(latest_completion_gate_was_refused(&frame));

        let mut repair_action = completion_result(true, None);
        repair_action.tool_name = "task.manage".into();
        repair_action.metadata = serde_json::json!({});
        frame.push_tool_result(
            repair_action,
            None,
            agent_contracts::ToolExecutionFacts::default(),
        );
        assert!(
            latest_completion_gate_was_refused(&frame),
            "repair stays derived from the latest completion result until completion is proposed again"
        );

        frame.push_tool_result(
            completion_result(true, None),
            None,
            agent_contracts::ToolExecutionFacts::default(),
        );
        assert!(!latest_completion_gate_was_refused(&frame));
    }

    #[test]
    fn final_pack_prefers_optional_and_records_required_budget_exclusion() {
        let required = context_item(ContextRetention::Working, &"r".repeat(1_000));
        let optional = context_item(ContextRetention::Working, "optional");
        let mut materialized = MaterializedContext {
            items: vec![required.clone(), optional.clone()],
            required_item_ids: vec![required.item_id],
            ..Default::default()
        };

        let candidate = largest_final_pack_candidate(&materialized, None, &[])
            .expect("a droppable candidate exists");
        assert_eq!(
            candidate.partition,
            FinalPackPartition::SelectedBody,
            "optional content is displaced before a larger mandatory body"
        );
        assert_eq!(candidate.index, 1);
        assert!(!candidate.required);
        // The runtime removes the optional copy first, then has nothing
        // left but the required body; dropping it removes the body from
        // the frame entirely and is recorded as a BudgetExcluded miss.
        let dropped_optional = materialized.items.remove(1);
        assert!(!record_final_pack_drop(
            &mut materialized,
            &dropped_optional,
            false,
            9,
            &[]
        ));
        materialized.items.remove(0);
        assert!(record_final_pack_drop(
            &mut materialized,
            &required,
            true,
            9,
            &[]
        ));
        assert_eq!(materialized.required_misses.total(), 1);
        let miss = &materialized.required_misses.as_slice()[0];
        assert_eq!(miss.identity.item_id, Some(required.item_id));
        assert_eq!(miss.identity.anchor_revision, 9);
        assert_eq!(
            miss.reason,
            ContextMaterializationMissReason::BudgetExcluded
        );
        assert_eq!(materialized.optional_misses.total(), 1);
    }

    #[test]
    fn final_pack_uses_selected_projection_cost_for_priority_and_removed_charge() {
        let receipt = context_item(
            ContextRetention::Working,
            &"large native receipt ".repeat(160),
        );
        let independent = context_item(
            ContextRetention::Working,
            &"independent evidence ".repeat(40),
        );
        let mut materialized = MaterializedContext {
            items: vec![receipt.clone(), independent.clone()],
            selected: vec![
                agent_contracts::ContextSelection {
                    item_id: receipt.item_id,
                    approx_tokens: 83,
                    ..Default::default()
                },
                agent_contracts::ContextSelection {
                    item_id: independent.item_id,
                    approx_tokens: approx_tokens(&independent.content),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let candidate = largest_final_pack_candidate(&materialized, None, &[]).unwrap();
        assert_eq!(
            candidate.index, 1,
            "the original large receipt is cheap after exact projection"
        );
        assert_eq!(selected_body_tokens(&materialized, &receipt), 83);
        materialized.selected.clear();
        assert_eq!(
            selected_body_tokens(&materialized, &receipt),
            approx_tokens(&receipt.content),
            "engines without a selected-cost record keep raw pricing"
        );
    }

    #[test]
    fn final_pack_unified_candidate_keeps_required_body_while_foreground_is_optional() {
        // R1 counterexample at the selector level: the selected layer holds
        // only a small REQUIRED body while the foreground layer holds an
        // OPTIONAL one. The unified view must pick the optional foreground
        // body no matter the partition order; the old per-list selector
        // fell back to the required body because its list had no optional
        // candidate left.
        let required = context_item(ContextRetention::Working, &"r".repeat(1_000));
        let required_id = required.item_id;
        let optional_foreground = context_item(ContextRetention::Working, "foreground");
        let materialized = MaterializedContext {
            items: vec![required],
            foreground: vec![optional_foreground],
            required_item_ids: vec![required_id],
            ..Default::default()
        };
        let candidate =
            largest_final_pack_candidate(&materialized, None, &[]).expect("candidate exists");
        assert_eq!(candidate.partition, FinalPackPartition::ForegroundBody);
        assert!(!candidate.required, "optional foreground must win");
    }

    #[test]
    fn final_pack_unified_candidate_prefers_optional_schema_over_required_body() {
        let required = context_item(ContextRetention::Working, &"r".repeat(5_000));
        let materialized = MaterializedContext {
            items: vec![required.clone()],
            required_item_ids: vec![required.item_id],
            ..Default::default()
        };
        let candidate = largest_final_pack_candidate(
            &materialized,
            Some(("optional.large".to_string(), 64)),
            &[],
        )
        .expect("candidate exists");
        assert_eq!(
            candidate.partition,
            FinalPackPartition::OptionalSchema,
            "a round-local optional schema goes before a required body"
        );
        assert_eq!(candidate.identity, "optional.large");
    }

    #[test]
    fn final_pack_unified_candidate_orders_optional_bodies_before_optional_schema() {
        let optional_body = context_item(ContextRetention::Working, &"o".repeat(10));
        let materialized = MaterializedContext {
            items: vec![optional_body],
            ..Default::default()
        };
        let candidate = largest_final_pack_candidate(
            &materialized,
            Some(("optional.large".to_string(), 9_000)),
            &[],
        )
        .expect("candidate exists");
        assert_eq!(
            candidate.partition,
            FinalPackPartition::SelectedBody,
            "the historical optional-kind order (bodies, then schemas) is preserved"
        );
    }

    #[test]
    fn final_pack_unified_candidate_falls_back_to_the_largest_required_body() {
        let small = context_item(ContextRetention::Working, "s");
        let large = context_item(ContextRetention::Working, &"l".repeat(500));
        let materialized = MaterializedContext {
            items: vec![small.clone(), large.clone()],
            required_item_ids: vec![small.item_id, large.item_id],
            ..Default::default()
        };
        let candidate = largest_final_pack_candidate(&materialized, None, &[]).expect("candidate");
        assert_eq!(candidate.partition, FinalPackPartition::SelectedBody);
        assert!(candidate.required);
        assert_eq!(
            candidate.identity,
            large.item_id.to_string(),
            "with nothing optional left, the largest required body is displaced first"
        );
    }

    #[test]
    fn final_pack_drop_of_a_duplicate_that_stays_visible_is_not_a_miss() {
        // The same body may be present in both the selected and the
        // foreground layer; removing one copy while the other stays in the
        // final frame must not record a BudgetExcluded miss.
        let required = context_item(ContextRetention::Working, &"r".repeat(1_000));
        let mut materialized = MaterializedContext {
            items: vec![required.clone()],
            foreground: vec![required.clone()],
            required_item_ids: vec![required.item_id],
            ..Default::default()
        };
        materialized.items.remove(0);
        assert!(!record_final_pack_drop(
            &mut materialized,
            &required,
            true,
            9,
            &[]
        ));
        assert_eq!(
            materialized.required_misses.total(),
            0,
            "the duplicate copy is still visible in the final frame"
        );
        assert_eq!(
            materialized.required_misses.total() + materialized.optional_misses.total(),
            0,
            "no miss entry may be recorded for a body that remains visible"
        );
    }

    fn windowed_body(
        retention: ContextRetention,
        content: &str,
        start_line: Option<u32>,
        end_line: Option<u32>,
    ) -> MaterializedItem {
        let mut item = context_item(retention, content);
        item.kind = agent_contracts::ContextKind::FileObservation;
        item.file_path = Some("src/main.rs".into());
        item.file_revision = Some("rev-1".into());
        item.file_start_line = start_line;
        item.file_end_line = end_line;
        item
    }

    #[test]
    fn final_pack_coverage_requires_candidate_identity_and_complete_body() {
        let required = windowed_body(
            ContextRetention::Working,
            &"required".repeat(50),
            Some(10),
            Some(20),
        );
        let mut covering = windowed_body(
            ContextRetention::Working,
            &"covering".repeat(60),
            Some(1),
            Some(30),
        );
        let mut cases = Vec::new();
        covering.file_path = Some("src/other.rs".into());
        cases.push(("different path", covering.clone()));
        covering.file_path = required.file_path.clone();
        covering.file_revision = Some("rev-2".into());
        cases.push(("different revision", covering.clone()));
        covering.file_revision = None;
        cases.push(("unknown revision", covering.clone()));
        covering.file_revision = required.file_revision.clone();
        covering.file_end_line = None;
        cases.push(("incomplete range", covering));
        let mut clipped = required.clone();
        clipped.content.truncate(8);
        clipped.partial_body = true;
        cases.push(("same id with clipped body", clipped));
        let mut different_window = required.clone();
        different_window.content = "another part of the same source".into();
        different_window.file_start_line = Some(21);
        different_window.file_end_line = Some(30);
        cases.push(("same id with complementary range", different_window));
        let mut coincidental_text = required.clone();
        coincidental_text.item_id = agent_contracts::ContextItemId::new();
        coincidental_text.file_path = Some("src/other.rs".into());
        cases.push(("identical text from another file", coincidental_text));

        for (case, candidate) in cases {
            let mut materialized = MaterializedContext {
                items: vec![candidate],
                required_item_ids: vec![required.item_id],
                ..Default::default()
            };
            record_final_pack_drop(&mut materialized, &required, true, 9, &[]);
            assert_eq!(materialized.required_misses.total(), 1, "{case}");
        }

        let covering = windowed_body(
            ContextRetention::Working,
            "complete larger window of the same revision",
            Some(1),
            Some(30),
        );
        let mut materialized = MaterializedContext {
            foreground: vec![covering],
            required_item_ids: vec![required.item_id],
            ..Default::default()
        };
        assert!(!record_final_pack_drop(
            &mut materialized,
            &required,
            true,
            9,
            &[]
        ));
        assert!(materialized.required_misses.is_empty());
    }

    #[test]
    fn final_pack_complementary_windows_of_one_revision_record_the_required_miss() {
        // W02 counter-example: two required bodies of one file/revision
        // with complementary windows. Budget drops the larger (L1–100)
        // while the smaller (L101–200) remains: the old `path@revision`
        // string match counted the drop as still visible, so
        // required_body_present=false coexisted with zero required misses.
        let large = windowed_body(
            ContextRetention::Working,
            &"r".repeat(1_000),
            Some(1),
            Some(100),
        );
        let small = windowed_body(
            ContextRetention::Working,
            "s".repeat(120).as_str(),
            Some(101),
            Some(200),
        );
        let mut materialized = MaterializedContext {
            items: vec![large.clone(), small.clone()],
            required_item_ids: vec![large.item_id, small.item_id],
            ..Default::default()
        };
        let dropped = materialized.items.remove(0);
        assert!(record_final_pack_drop(
            &mut materialized,
            &dropped,
            true,
            9,
            &[]
        ));
        assert_eq!(
            materialized.required_misses.total(),
            1,
            "the L1–100 window is gone and L101–200 cannot cover it"
        );
        assert_eq!(
            materialized.required_misses.as_slice()[0].identity.item_id,
            Some(large.item_id)
        );

        // The mirror case stays correct: dropping the smaller window while
        // the whole-body copy remains is not a miss.
        let whole = windowed_body(
            ContextRetention::Working,
            "w".repeat(200).as_str(),
            None,
            None,
        );
        let tail = windowed_body(
            ContextRetention::Working,
            "s".repeat(120).as_str(),
            Some(101),
            Some(200),
        );
        let mut materialized = MaterializedContext {
            items: vec![whole.clone(), tail],
            required_item_ids: vec![whole.item_id],
            ..Default::default()
        };
        let dropped = materialized.items.pop().unwrap();
        assert!(!record_final_pack_drop(
            &mut materialized,
            &dropped,
            true,
            9,
            &[]
        ));
        assert_eq!(
            materialized.required_misses.total(),
            0,
            "the whole-body copy of the same revision still covers L101–200"
        );
    }

    #[test]
    fn final_pack_partial_copy_does_not_cover_and_identical_text_does() {
        // A clipped copy (partial_body) must not stand in for the dropped
        // body even when its declared window is wide enough.
        let real = windowed_body(
            ContextRetention::Working,
            &"r".repeat(500),
            Some(1),
            Some(100),
        );
        let mut clipped = windowed_body(
            ContextRetention::Working,
            &"r".repeat(80),
            Some(1),
            Some(100),
        );
        clipped.partial_body = true;
        let mut materialized = MaterializedContext {
            items: vec![real.clone(), clipped],
            required_item_ids: vec![real.item_id],
            ..Default::default()
        };
        let dropped = materialized.items.remove(0);
        assert!(record_final_pack_drop(
            &mut materialized,
            &dropped,
            true,
            9,
            &[]
        ));
        assert_eq!(
            materialized.required_misses.total(),
            1,
            "a clipped copy is no coverage proof"
        );

        // Byte-identical text elsewhere in the frame is genuine visibility.
        let body = windowed_body(
            ContextRetention::Working,
            &"r".repeat(500),
            Some(1),
            Some(100),
        );
        let twin = windowed_body(
            ContextRetention::Working,
            &"r".repeat(500),
            Some(1),
            Some(100),
        );
        let mut materialized = MaterializedContext {
            items: vec![body.clone(), twin],
            required_item_ids: vec![body.item_id],
            ..Default::default()
        };
        let dropped = materialized.items.remove(0);
        assert!(!record_final_pack_drop(
            &mut materialized,
            &dropped,
            true,
            9,
            &[]
        ));
        assert_eq!(
            materialized.required_misses.total(),
            0,
            "an identical copy still shows the same text to the model"
        );
    }

    #[test]
    fn final_required_miss_revokes_settlement_from_the_sent_arm() {
        let base = Some(TaskProgressView {
            anchor_revision: 7,
            ..TaskProgressView::default()
        });
        let (treatment, projected) = settlement_progress_views(&base, true, true, true);
        assert!(
            treatment
                .as_ref()
                .and_then(|progress| progress.settlement.as_ref())
                .is_some()
        );
        assert!(
            projected
                .as_ref()
                .and_then(|progress| progress.settlement.as_ref())
                .is_some()
        );

        // This is the branch taken after final packing appends a required
        // BudgetExcluded miss: the treatment probe may remain conservative,
        // but the actual provider request must return to baseline.
        let (treatment, projected) = settlement_progress_views(&base, false, true, true);
        assert!(
            treatment
                .as_ref()
                .and_then(|progress| progress.settlement.as_ref())
                .is_none()
        );
        assert!(
            projected
                .as_ref()
                .and_then(|progress| progress.settlement.as_ref())
                .is_none()
        );
    }

    #[test]
    fn review_detail_yields_to_the_measured_cost_of_another_scope_note() {
        let room = RunInputRoom {
            remaining: 19000,
            overhead: 15,
            body_bytes: 17100,
        };
        assert_eq!(room.review_detail_limit(17220, 18946), Some(18865));
        assert_eq!(room.review_detail_limit(17220, 18865), None);
        assert_eq!(room.review_detail_limit(18700, 18946), None);
        assert_eq!(room.review_detail_limit(16900, 18946), None);
    }

    #[test]
    fn focus_prefers_a_compact_question_to_displacing_evidence_and_rolls_back_on_refusal() {
        let mut input = ModelInput {
            turn_frame: TurnFrame::new("original"),
            ..Default::default()
        };
        input
            .turn_frame
            .steps
            .push(TurnFrameStep::AssistantToolCalls {
                calls: vec![],
                content: "draft".into(),
                response_state: None,
            });
        let mut views = FinalPackInputs {
            actual: FinalPackView::new(input.clone(), Default::default()),
            counterfactual: None,
        };
        let measure = |input: &ModelInput| {
            serde_json::to_vec(&input.into_messages())
                .ok()
                .map(|m| m.len())
        };
        let total = views.actual.total;
        let bytes = measure(&input).unwrap();
        let mut wire = Some(RunInputRoom {
            remaining: bytes + 32,
            overhead: 0,
            body_bytes: bytes,
        });
        let big = ModelMessage::user("full".repeat(256));
        let short = ModelMessage::user("short");
        assert!(!views.replace_draft_for_review(0, vec![big.clone()], 10000, &mut wire, measure));
        assert_eq!(views.actual.input.into_messages(), input.into_messages());
        assert_eq!(views.actual.total, total);
        assert_eq!(wire.as_ref().unwrap().body_bytes, bytes);
        assert!(views.replace_draft_for_review(
            0,
            vec![big, short.clone()],
            10000,
            &mut wire,
            measure
        ));
        assert!(views.actual.input.turn_frame.steps.is_empty());
        assert_eq!(views.actual.input.current_state_frame, vec![short]);
        assert_eq!(
            wire.unwrap().body_bytes,
            measure(&views.actual.input).unwrap()
        );
    }

    #[test]
    fn guide_discovery_prices_the_actual_choice_and_can_fall_back_without_a_strategy() {
        use crate::execution::task_notes::guide_outcomes::results::Strategy;
        let input = ModelInput {
            turn_frame: TurnFrame::new("keep this directive"),
            ..Default::default()
        };
        let measure = |input: &ModelInput| {
            serde_json::to_vec(&input.into_messages())
                .ok()
                .map(|v| v.len())
        };
        let mut basic = ModelMessage::user(r#"{"lookup":{"op":"search"}}"#);
        basic.name = Some("project_memory_lead".into());
        let mut rich = basic.clone();
        rich.content = "advisory ".repeat(50);
        let with = |m: &ModelMessage| {
            let mut next = input.clone();
            next.current_state_frame.push(m.clone());
            measure(&next).unwrap()
        };
        let a = measure(&input).unwrap();
        let b = with(&basic);
        let c = with(&rich);
        for (room, note, strategy) in [
            (b - 1, None, None),
            (b, Some(&basic), None),
            (c - 1, Some(&basic), None),
            (c, Some(&rich), Some(Strategy::RecheckGuide)),
        ] {
            let mut inputs = FinalPackInputs {
                actual: FinalPackView::new(input.clone(), Default::default()),
                counterfactual: Some(FinalPackView::new(input.clone(), Default::default())),
            };
            let mut wire = Some(RunInputRoom {
                remaining: room + 9,
                overhead: 9,
                body_bytes: a,
            });
            let proposed = project_memory::RouteAdvice {
                strategy: Some(Strategy::RecheckGuide),
                original: basic.content.clone(),
            };
            let outcome =
                inputs.append_discovery(rich.clone(), Some(proposed), 10000, &mut wire, measure);
            assert_eq!(outcome, (note.is_some(), strategy));
            for view in inputs.views_mut() {
                assert_eq!(
                    view.input.current_state_frame,
                    note.cloned().into_iter().collect::<Vec<_>>()
                );
                assert_eq!(view.total, view.cost());
            }
            assert_eq!(
                wire.unwrap().body_bytes,
                measure(&inputs.actual.input).unwrap()
            );
        }
    }

    /// A gap reminder can contain a long hexadecimal path. The initial
    /// price must allow the same extra space for it as the final pack.
    #[test]
    fn guide_cost_detail_yields_to_dense_original_advice_in_either_view() {
        let input = ModelInput {
            turn_frame: TurnFrame::new("check the named evidence"),
            ..Default::default()
        };
        let mut base = serde_json::json!({"uncovered_targets":[{"path":"7".repeat(96)}]});
        let basic = ModelMessage::user(base.to_string());
        base["space"] =
            serde_json::json!({"pack_tokens_left_est_before_hint":120,"parent_reserve":2});
        let detailed = ModelMessage::user(base.to_string());
        for actual_dense in [true, false] {
            let make = |dense| FinalPackView::priced(input.clone(), Default::default(), dense);
            let mut inputs = FinalPackInputs {
                actual: make(actual_dense),
                counterfactual: Some(make(!actual_dense)),
            };
            let prior = inputs.actual.total.max(inputs.packed_total());
            let ordinary =
                prior + crate::budget::model_message_tokens(std::slice::from_ref(&detailed));
            let mut expected = input.clone();
            expected.current_state_frame.push(basic.clone());
            let cap = pack_estimate(&expected, true);
            assert!(ordinary <= cap);
            let mut over = input.clone();
            over.current_state_frame.push(detailed.clone());
            assert!(pack_estimate(&over, true) > cap);
            let priced = inputs
                .price_state_note(detailed.clone(), cap, None, |_| None)
                .or_else(|| inputs.price_state_note(basic.clone(), cap, None, |_| None));
            assert!(inputs.append_priced_state_note(priced, cap, None));
            for view in inputs.views_mut() {
                assert_eq!(view.input.into_messages(), expected.into_messages());
                assert_eq!(view.total, view.cost());
            }
        }
    }

    #[test]
    fn optional_state_note_uses_spare_wire_bytes_and_preserves_both_parent_views() {
        let input = ModelInput {
            turn_frame: TurnFrame::new("retain the original parent evidence"),
            ..Default::default()
        };
        let quote = |input: &ModelInput| {
            serde_json::to_vec(&input.into_messages())
                .ok()
                .map(|v| v.len())
        };
        let base_bytes = quote(&input).unwrap();
        let mut expected = input.clone();
        let short = ModelMessage::user("bounded advisory");
        expected.current_state_frame.push(short.clone());
        let expected_bytes = quote(&expected).unwrap();
        let mut wire = Some(RunInputRoom {
            remaining: expected_bytes + 15,
            overhead: 15,
            body_bytes: base_bytes,
        });
        let mut inputs = FinalPackInputs {
            actual: FinalPackView::new(input.clone(), Default::default()),
            counterfactual: Some(FinalPackView::new(input.clone(), Default::default())),
        };
        let expensive = ModelMessage::user("a much larger advisory ".repeat(80));
        assert!(
            inputs
                .price_state_note(expensive, 100_000, wire.as_ref(), quote)
                .is_none()
        );
        assert_eq!(inputs.actual.input.into_messages(), input.into_messages());
        assert_eq!(
            inputs
                .counterfactual
                .as_ref()
                .unwrap()
                .input
                .into_messages(),
            input.into_messages()
        );
        assert_eq!(wire.as_ref().unwrap().body_bytes, base_bytes);
        let accepted = inputs.price_state_note(short, 100_000, wire.as_ref(), quote);
        assert!(inputs.append_priced_state_note(accepted, 100_000, wire.as_mut()));
        assert_eq!(
            inputs.actual.input.into_messages(),
            expected.into_messages()
        );
        assert_eq!(
            inputs.counterfactual.unwrap().input.into_messages(),
            expected.into_messages()
        );
        assert_eq!(wire.unwrap().body_bytes, expected_bytes);
    }

    #[test]
    fn settlement_diagnostics_are_the_only_common_envelope_and_audit_path() {
        // Ordinary product off: baseline packing and no counterfactual.
        assert!(!settlement_packing_projects(true, false, false));
        assert!(!settlement_audit_enabled(true, false));

        // Ordinary product on: pack the treatment that is actually sent,
        // without constructing the other arm or hashing it.
        assert!(settlement_packing_projects(true, true, false));
        assert!(!settlement_audit_enabled(true, false));

        // Paired diagnostics: both arms share the treatment-sized envelope
        // and only this explicit mode assembles the counterfactual audit.
        assert!(settlement_packing_projects(true, false, true));
        assert!(settlement_packing_projects(true, true, true));
        assert!(settlement_audit_enabled(true, true));
        assert!(settlement_packing_requires_counterfactual(
            true, false, true
        ));
        assert!(!settlement_packing_requires_counterfactual(
            true, false, false
        ));
        assert!(!settlement_packing_requires_counterfactual(
            true, true, true
        ));

        // No candidate means no treatment work in any mode.
        assert!(!settlement_packing_projects(false, true, true));
        assert!(!settlement_audit_enabled(false, true));
        assert!(!settlement_packing_requires_counterfactual(
            false, false, true
        ));

        let base = Some(TaskProgressView::default());
        let (diagnostic_treatment, actual) = settlement_progress_views(&base, true, false, false);
        assert!(diagnostic_treatment.is_none());
        assert!(
            actual
                .as_ref()
                .and_then(|progress| progress.settlement.as_ref())
                .is_none()
        );
        let (diagnostic_treatment, actual) = settlement_progress_views(&base, true, true, false);
        assert!(diagnostic_treatment.is_none());
        assert!(
            actual
                .as_ref()
                .and_then(|progress| progress.settlement.as_ref())
                .is_some()
        );

        let ordinary = model_request_metadata(RunId::new(), 0, 0, 0, 0, None);
        assert!(
            ordinary.get("settlement_projection_audit").is_none(),
            "ordinary product requests must not even carry a null diagnostic key"
        );
        let diagnostic = model_request_metadata(
            RunId::new(),
            0,
            0,
            0,
            0,
            Some(serde_json::json!({"passed": true})),
        );
        assert_eq!(diagnostic["settlement_projection_audit"]["passed"], true);
    }

    #[test]
    fn model_failures_keep_semantic_class_and_retryability() {
        assert_eq!(
            RuntimeActor::classify_model_failure(&AgentError::Transport {
                retryable: true,
                message: "reset".into(),
            }),
            (RuntimeFailureClass::ProviderTransport, true)
        );
        assert_eq!(
            RuntimeActor::classify_model_failure(&AgentError::ModelOutputLimit {
                reason: "max_output_tokens".into(),
            }),
            (RuntimeFailureClass::ModelOutputLimit, false)
        );
        assert_eq!(
            RuntimeActor::classify_model_failure(&AgentError::Model("filtered".into())),
            (RuntimeFailureClass::Model, false)
        );
        assert_eq!(
            RuntimeActor::classify_model_failure(&AgentError::TransportRetryAfter {
                retry_after_ms: agent_contracts::RetryAfterMillis::new(250).unwrap(),
                message: "busy".into(),
            }),
            (RuntimeFailureClass::ProviderTransport, true)
        );
        assert_eq!(
            RuntimeActor::classify_model_failure(&AgentError::ModelProtocol {
                kind: agent_contracts::ModelProtocolErrorKind::MalformedEvent,
                message: "invalid event".into(),
            }),
            (RuntimeFailureClass::ModelOutputFormat, false)
        );
        assert_eq!(
            RuntimeActor::classify_model_failure(&AgentError::LocalResourceLimit {
                kind: agent_contracts::LocalResourceLimitKind::BufferedModelStreamChunks,
                observed: 16_385,
                limit: 16_384,
            }),
            (RuntimeFailureClass::Runtime, false),
            "local buffering pressure is neither provider damage nor retryable"
        );
    }
}

/// BR4: text-only finalization must not be blocked by a required tool the
/// reserved answer will never call. These tests drive the real actor flow
/// with controlled fixtures (no provider traffic).
#[cfg(test)]
mod budget_finalization_tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use agent_contracts::{
        AgentError, AgentResult, ContextDiagnostics, ContextEngine, ContextIngress,
        ContextItemSummary, ContextMaintenanceReport, ContextMaintenanceTrigger, ContextQuery,
        ContextStateTransition, MaterializedContext, ModelCapabilities, ModelChunk, ModelEventSink,
        ModelOutput, ModelRequest, ModelTransport, RuntimeEvent, RuntimeEventEnvelope, ScopeId,
        ScopeKind, ToolCall, ToolCatalogEntry, ToolDispatcher, ToolExecutionRequest, ToolLifecycle,
        ToolOutcome, ToolOutput, ToolRisk, ToolSpec, ToolSurfaceDemand, ToolSurfaceOmissionReason,
        ToolSurfacePlanStatus, ToolSurfaceRequirement,
    };
    use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};

    use super::refuses_for_unavailable_must;
    use crate::surface::TextOnlyFinalizationReason;
    use crate::{RuntimeHandle, RuntimeServices, spawn_runtime};

    fn fs_read_spec() -> ToolSpec {
        ToolSpec {
            name: "fs.read".into(),
            description: "read a workspace file".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {"path": {"type": "string"}},
                "required": ["path"]
            }),
            risk: ToolRisk::ReadOnly,
            output_budget: None,
            roles: Vec::new(),
        }
    }

    /// A second, fail-closed tool that stays on the surface across rounds,
    /// so the reserved text round has a schema to displace (the budget
    /// finalization marker stays observable).
    fn docs_search_spec() -> ToolSpec {
        ToolSpec {
            name: "docs.search".into(),
            description: "search docs".into(),
            input_schema: serde_json::json!({"type": "object"}),
            risk: ToolRisk::ReadOnly,
            output_budget: None,
            roles: Vec::new(),
        }
    }

    /// Empty in-process engine: no context bodies participate.
    #[derive(Debug)]
    struct FinalizationTestEngine;

    #[async_trait::async_trait]
    impl ContextEngine for FinalizationTestEngine {
        async fn ingest(&self, _ingress: ContextIngress) -> AgentResult<()> {
            Ok(())
        }
        async fn maintain(
            &self,
            _trigger: ContextMaintenanceTrigger,
        ) -> AgentResult<ContextMaintenanceReport> {
            Ok(ContextMaintenanceReport::default())
        }
        async fn materialize(&self, _query: ContextQuery) -> AgentResult<MaterializedContext> {
            Ok(MaterializedContext {
                materialization_id: 0,
                focus: None,
                task: None,
                items: Vec::new(),
                external: agent_contracts::ContextMapView::default(),
                selected: Vec::new(),
                approx_tokens: 0,
                foreground: Vec::new(),
                required_item_ids: Vec::new(),
                required_misses: Default::default(),
                optional_misses: Default::default(),
                diagnostics: ContextDiagnostics::default(),
            })
        }
        async fn open_scope(
            &self,
            _kind: ScopeKind,
            _parent: Option<ScopeId>,
        ) -> AgentResult<ScopeId> {
            Ok(ScopeId::new())
        }
        async fn close_scope(
            &self,
            _scope_id: ScopeId,
        ) -> AgentResult<Vec<ContextStateTransition>> {
            Ok(Vec::new())
        }
        async fn diagnostics(&self) -> AgentResult<ContextDiagnostics> {
            Ok(ContextDiagnostics::default())
        }
        async fn inspect(&self, _limit: usize) -> AgentResult<Vec<ContextItemSummary>> {
            Ok(Vec::new())
        }
        async fn checkpoint(&self) -> AgentResult<serde_json::Value> {
            Ok(serde_json::Value::Null)
        }
        async fn restore(&self, _data: serde_json::Value) -> AgentResult<()> {
            Ok(())
        }
    }

    /// Answers with one `fs.read` tool call, then with a plain final answer.
    /// Every request is recorded so the test can assert the final round's
    /// tool surface.
    #[derive(Debug, Default)]
    struct ScriptedModel {
        text_on_round: usize,
        requests: Mutex<Vec<ModelRequest>>,
        calls: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl ModelTransport for ScriptedModel {
        fn capabilities(&self) -> ModelCapabilities {
            ModelCapabilities {
                streaming: true,
                tool_calls: true,
                max_output_tokens: 512,
                context_window: Some(30_000),
            }
        }
        async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
            unreachable!("streaming model should be driven through complete_stream")
        }
        async fn complete_stream(
            &self,
            request: ModelRequest,
            sink: &dyn ModelEventSink,
        ) -> AgentResult<ModelOutput> {
            let index = self.calls.fetch_add(1, Ordering::SeqCst);
            if request.cancel.is_cancelled() {
                return Err(AgentError::Cancelled);
            }
            self.requests.lock().unwrap().push(request);
            sink.on_chunk(ModelChunk::Done).await?;
            if index + 1 < self.text_on_round {
                Ok(ModelOutput {
                    content: String::new(),
                    tool_calls: vec![ToolCall {
                        id: "call-1".into(),
                        name: "fs.read".into(),
                        arguments: serde_json::json!({ "path": "src/auth.rs" }),
                    }],
                    usage: Default::default(),
                    response_state: None,
                })
            } else {
                Ok(ModelOutput {
                    content: "reserved ordinary final answer".into(),
                    tool_calls: Vec::new(),
                    usage: Default::default(),
                    response_state: None,
                })
            }
        }
    }

    /// A task-required `fs.read` that really dies after its first execution:
    /// the second round cannot reload it, so the MustSurface requirement
    /// becomes unsatisfiable mid-turn.
    #[derive(Debug, Default)]
    struct DyingToolDispatcher {
        loaded: AtomicBool,
        dead: AtomicBool,
        executions: AtomicUsize,
    }

    impl DyingToolDispatcher {
        fn alive(&self) -> bool {
            self.loaded.load(Ordering::SeqCst) && !self.dead.load(Ordering::SeqCst)
        }
    }

    #[async_trait::async_trait]
    impl ToolDispatcher for DyingToolDispatcher {
        fn specs(&self) -> Vec<ToolSpec> {
            let mut specs = vec![docs_search_spec()];
            if self.alive() {
                specs.push(fs_read_spec());
            }
            specs
        }
        fn catalog(&self) -> Vec<ToolCatalogEntry> {
            vec![
                ToolCatalogEntry {
                    name: "fs.read".into(),
                    state: if self.alive() {
                        ToolLifecycle::Loaded
                    } else {
                        ToolLifecycle::Available
                    },
                    owner: "builtin".into(),
                    description: "read a workspace file".into(),
                    risk: ToolRisk::ReadOnly,
                    roles: Vec::new(),
                },
                ToolCatalogEntry {
                    name: "docs.search".into(),
                    state: ToolLifecycle::Loaded,
                    owner: "builtin".into(),
                    description: "search docs".into(),
                    risk: ToolRisk::ReadOnly,
                    roles: Vec::new(),
                },
            ]
        }
        fn load_tool(&self, name: &str) -> AgentResult<()> {
            if name != "fs.read" {
                return Err(AgentError::InvalidRequest(format!("unknown tool: {name}")));
            }
            if self.dead.load(Ordering::SeqCst) {
                return Err(AgentError::Tool("fs.read source died mid-turn".into()));
            }
            self.loaded.store(true, Ordering::SeqCst);
            Ok(())
        }
        fn inspect_tool(&self, name: &str) -> Option<ToolSpec> {
            (name == "fs.read").then(fs_read_spec)
        }
        async fn execute(&self, request: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
            self.executions.fetch_add(1, Ordering::SeqCst);
            self.dead.store(true, Ordering::SeqCst);
            self.loaded.store(false, Ordering::SeqCst);
            Ok(ToolOutcome::Value(ToolOutput {
                call_id: request.call.id,
                tool_name: request.call.name,
                ok: true,
                summary: "read".into(),
                model_content: "file body".into(),
                artifact_ref: None,
                metadata: serde_json::json!({ "path": "src/auth.rs", "revision": "r1" }),
            }))
        }
    }

    async fn start_turn(
        max_tool_rounds: usize,
        text_on_round: usize,
    ) -> (
        RuntimeHandle,
        Arc<ScriptedModel>,
        Arc<DyingToolDispatcher>,
        Vec<RuntimeEvent>,
    ) {
        let model = Arc::new(ScriptedModel {
            text_on_round,
            ..ScriptedModel::default()
        });
        let tools = Arc::new(DyingToolDispatcher::default());
        let kernel = Arc::new(RuntimeServices::new(
            CoreAuthorityConfig {
                max_tool_rounds,
                ..CoreAuthorityConfig::default()
            },
            Arc::new(FinalizationTestEngine),
            model.clone(),
            tools.clone(),
            Arc::new(PolicyApprovalGate::read_only()),
            None,
        ));
        let (handle, _task) = spawn_runtime(kernel);
        let mut events = handle.subscribe();
        handle.start().await.unwrap();
        handle
            .set_focus("budget text finalization".into())
            .await
            .unwrap();
        let task_id = handle.list_tasks().await.unwrap()[0].id;
        handle
            .replace_task_tool_requirements(
                task_id,
                0,
                vec![ToolSurfaceRequirement {
                    tool_name: "fs.read".into(),
                    demand: ToolSurfaceDemand::MustSurface,
                    reason: "task requires the reader".into(),
                }],
            )
            .await
            .unwrap();
        handle.user_message("start".into()).await.unwrap();
        let collected = drain_until_terminal(&mut events).await;
        (handle, model, tools, collected)
    }

    async fn drain_until_terminal(
        events: &mut tokio::sync::broadcast::Receiver<RuntimeEventEnvelope>,
    ) -> Vec<RuntimeEvent> {
        let mut collected = Vec::new();
        loop {
            let envelope = tokio::time::timeout(Duration::from_secs(30), events.recv())
                .await
                .expect("the turn must reach a terminal event in time")
                .expect("the event stream stays live");
            let terminal = matches!(
                envelope.event,
                RuntimeEvent::TurnCompleted | RuntimeEvent::TurnFailed { .. }
            );
            collected.push(envelope.event);
            if terminal {
                return collected;
            }
        }
    }

    #[tokio::test]
    async fn budget_text_finalization_round_survives_a_missing_required_tool() {
        let (_handle, model, tools, events) = start_turn(2, 2).await;

        // The reserved text finalization round is sent even though the task
        // requirement names a tool that died mid-turn.
        assert!(
            events
                .iter()
                .all(|event| !matches!(event, RuntimeEvent::TurnFailed { .. })),
            "a budget text finalization round must not be refused: {events:?}"
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, RuntimeEvent::TurnCompleted))
        );
        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 2, "the reserved final round must be sent");
        assert!(
            !requests[0].tools.is_empty(),
            "the ordinary execution round still surfaces the required tool"
        );
        assert!(
            requests[1].tools.is_empty(),
            "the text-only finalization round must not offer any tool schema"
        );
        assert_eq!(
            tools.executions.load(Ordering::SeqCst),
            1,
            "the text round must not execute tools (authority unchanged)"
        );

        // Event-stream separation: the budget-forced final round is
        // identifiable in the durable surface report, so accounting can
        // tell it apart from a naturally converged final.
        let reports: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                RuntimeEvent::ToolSurfacePlanned { report } => Some(report),
                _ => None,
            })
            .collect();
        let last = reports.last().expect("surface reports were emitted");
        assert_eq!(last.model_round, 2);
        assert_eq!(last.status, ToolSurfacePlanStatus::Ready);
        assert_eq!(last.selected_total, 0);
        assert!(
            reports[..reports.len() - 1].iter().all(|report| report
                .omitted
                .iter()
                .all(|omission| omission.reason
                    != ToolSurfaceOmissionReason::DecisionBudgetFinalization))
        );
        assert!(
            last.omitted.iter().any(|omission| {
                omission.reason == ToolSurfaceOmissionReason::DecisionBudgetFinalization
                    && omission.tool_name == "docs.search"
            }),
            "the reserved round carries the budget finalization marker: {last:?}"
        );
        assert!(
            last.omitted.iter().any(|omission| {
                omission.reason == ToolSurfaceOmissionReason::Unavailable
                    && omission.tool_name == "fs.read"
                    && omission.demand == ToolSurfaceDemand::MustSurface
            }),
            "the waived MustSurface requirement stays in the audit trail: {last:?}"
        );
    }

    #[tokio::test]
    async fn ordinary_execution_round_still_refuses_a_missing_required_tool() {
        // Round 2 is an ordinary execution round here (budget not yet
        // exhausted): the fail-closed MustSurface refusal is preserved.
        let (_handle, model, tools, events) = start_turn(8, 2).await;

        assert!(
            events
                .iter()
                .any(|event| matches!(event, RuntimeEvent::TurnFailed { .. })),
            "an ordinary round with an unsatisfiable MustSurface tool must refuse"
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, RuntimeEvent::TurnCompleted)),
            "the refused turn never commits"
        );
        assert_eq!(model.requests.lock().unwrap().len(), 1);
        assert_eq!(tools.executions.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn naturally_converged_final_carries_no_budget_finalization_marker() {
        // The model converges in round 1, well inside the budget: the final
        // is natural, so no surface report may carry the budget marker.
        let (_handle, model, _tools, events) = start_turn(4, 1).await;

        assert!(
            events
                .iter()
                .any(|event| matches!(event, RuntimeEvent::TurnCompleted))
        );
        assert_eq!(model.requests.lock().unwrap().len(), 1);
        let marked = events.iter().any(|event| {
            matches!(event, RuntimeEvent::ToolSurfacePlanned { report }
            if report.omitted.iter().any(|omission| {
                omission.reason == ToolSurfaceOmissionReason::DecisionBudgetFinalization
            }))
        });
        assert!(
            !marked,
            "a naturally converged final must stay distinguishable from a budget-forced final"
        );
    }

    #[test]
    fn only_ordinary_rounds_refuse_for_unavailable_must() {
        let missing = vec![ToolSurfaceRequirement {
            tool_name: "fs.read".into(),
            demand: ToolSurfaceDemand::MustSurface,
            reason: "task requires the reader".into(),
        }];
        assert!(
            refuses_for_unavailable_must(None, &missing),
            "ordinary execution rounds stay fail-closed"
        );
        assert!(!refuses_for_unavailable_must(
            Some(TextOnlyFinalizationReason::DecisionBudgetExhausted),
            &missing
        ));
        assert!(!refuses_for_unavailable_must(
            Some(TextOnlyFinalizationReason::CompletionRepairTerminal),
            &missing
        ));
        assert!(
            !refuses_for_unavailable_must(None, &[]),
            "no missing tool, no refusal"
        );
    }
}
