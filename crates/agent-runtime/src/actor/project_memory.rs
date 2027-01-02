use agent_contracts::{
    MAX_RESOURCE_TOUCHES, MAX_TASK_NOTE_SOURCES, MAX_TOOL_MODEL_CONTENT_CHARS, ModelMessage,
    PROJECT_MEMORY_TOOL, ProjectArtifactStatus, ProjectMemoryContinuation, ProjectMemoryEvidence,
    ProjectMemoryHit, ProjectMemoryLookahead, ProjectMemoryPage, ProjectMemoryQuery,
    ProjectMemoryRequest, ProjectMemorySearch, ProjectMemoryStatus, ProjectMemoryView,
    ProjectMemoryWrite, ProjectMemoryWriteKind, TaskNote, TaskNoteApplicability, TaskNoteScope,
    TaskNoteValidity, ToolOperationIdentity,
};
use agent_workspace::{ProjectMemoryCandidate, ProjectMemoryMatch, Workspace};
use std::collections::VecDeque;
use tokio::time::Instant;

use super::*;
use crate::execution::task_notes::{assess_sources, source_paths};
use crate::execution::{ResourceRevisionChecks, check_resource_revisions_until};

mod calculation;
pub(super) mod guide;
mod investigation;
pub(super) mod learning;
mod methods;
mod outcome_check;
pub(super) use methods::current_check;
mod outcomes;
pub(super) use outcomes::RouteLead;
mod pace;
pub(super) mod reconciliation;
mod results;
pub(super) use pace::settled as settled_investigation_budget;
pub(super) use results::Advice as RouteAdvice;
mod refusals;
pub(super) use refusals::project_tool_arguments;
mod source_rule;
mod startup;
pub(super) mod watch;

const MAX_SOURCE_CHECKS: usize = MAX_TASK_NOTE_SOURCES * MAX_RESOURCE_TOUCHES;
const RECALL_DECISIONS: usize = 4;
const RECENT_RECALL_CLUES: usize = 32;
const RECALL_OBSERVATIONS_PER_DECISION: usize = 4;
const RECALL_OBSERVATION_CHARS: usize = 800;

/// A directive-local chance to discover the search tool. It carries no
/// publication text, source freshness, or authorization.
#[derive(Default)]
pub(super) struct ProjectRecall {
    /// Set only if the optional card survived final packing for the parent.
    pub(super) maintenance_offered: bool,
    pub(super) verification_offer: Option<super::task_notes::verified::Staged>,
    pub(super) watches_shown: Vec<watch::NoticeKey>,
    directive_revision: Option<u64>,
    examined_steps: usize,
    clues: VecDeque<ContentDigest>,
    available_until: usize,
    observation_offer: Option<(usize, ProjectMemoryMatch)>,
    directive_offer: Option<(usize, ProjectMemoryMatch)>,
    directive_probe: Option<(usize, IndexProbe)>,
    alternate_lead: bool,
    result_offer: Option<Box<results::Offer>>,
    /// Ephemeral acknowledgement of the last parent packet only.
    pub(super) prior_parent_cache: Option<(u64, u64, u64)>,
    lesson_start: usize,
    first_round: usize,
    pub(super) lesson_pending: Option<OperationId>,
    pub(super) lesson_seen: bool,
    // Single-use, non-checkpointed receipt. The draft stays in the
    // admitted parent call and never enters the guide's text.
    pub(super) guide_reply: Option<Box<super::task_notes::GuideReply>>,
    staged: Option<Box<learning::Staged>>,
    // Consultations can still be followed or assessed while this task
    // withholds its usage. This scratch tail never enters a checkpoint.
    transient_visits: crate::execution::task_notes::guide_history::History,
    pub(super) learning_controls: Option<Box<guide::controls::Offer>>,
    trial_delivery: Option<Box<guide::controls::Delivery>>,
    // Address only, through the next ordinary review of the same draft.
    recalled_lines: Option<Box<pace::RecalledLines>>,
    reviewed_lookup: Option<usize>,
    guide_reads: guide::Visibility,
    // Only the currently followed, already consumed public lookup.
    guide_visit: Option<Box<guide::usage::Cursor>>,
    // At most two consumed publications on the current directive. No bodies.
    consultations: VecDeque<guide::management::Consulted>,
    // A stale publication can invite a fresh investigation, never a visit.
    renewal: Option<Box<guide::renew::Renewal>>,
    assessment_offer: Option<Box<guide::management::Offer>>,
    // Only active between the initial opportunity and this turn's commit.
    comparison: Option<Box<outcomes::Trace>>,
}

impl ProjectRecall {
    pub(super) fn directive_start(&self, revision: u64) -> Option<usize> {
        (self.directive_revision == Some(revision)).then_some(self.lesson_start)
    }

    fn new_observations(&mut self, steps: &[TurnFrameStep]) -> Vec<String> {
        let new_steps = steps.get(self.examined_steps..).unwrap_or_default();
        self.examined_steps = steps.len();
        let mut observations = Vec::new();
        for clue in new_steps.iter().rev().filter_map(project_recall_clue) {
            let identity = ContentDigest::sha256_bytes(clue.as_bytes());
            if self.clues.contains(&identity) {
                continue;
            }
            if self.clues.len() == RECENT_RECALL_CLUES {
                self.clues.pop_front();
            }
            self.clues.push_back(identity);
            observations.push(clue);
            if observations.len() == RECALL_OBSERVATIONS_PER_DECISION {
                break;
            }
        }
        observations
    }
}

fn project_recall_clue(step: &TurnFrameStep) -> Option<String> {
    let TurnFrameStep::ToolResult { output, .. } = step else {
        return None;
    };
    if !output.ok {
        return None;
    }
    let native = output.native_execution_facts()?;
    let (path, body, text_line) = match output.tool_name.as_str() {
        "fs.read" => {
            let [touch] = native.resource_touches() else {
                return None;
            };
            agent_contracts::file_read_window_from_output(output, touch)?;
            let (header, body) = output.model_content.split_once('\n')?;
            if !header.starts_with("file=") {
                return None;
            }
            (
                Some(touch.path.as_str()),
                body,
                read_clue_line as fn(&str) -> Option<&str>,
            )
        }
        "search.grep" => {
            native.search_observation()?;
            (
                None,
                output.model_content.as_str(),
                search_clue_line as fn(&str) -> Option<&str>,
            )
        }
        _ => return None,
    };
    let excerpt = body
        .lines()
        .filter_map(text_line)
        .flat_map(|text| text.chars().chain(std::iter::once('\n')))
        .take(RECALL_OBSERVATION_CHARS)
        .collect::<String>();
    if !excerpt.chars().any(char::is_alphanumeric) {
        return None;
    }
    Some(match path {
        Some(path) => format!("{path}\n{excerpt}"),
        None => excerpt,
    })
}

fn read_clue_line(line: &str) -> Option<&str> {
    let (line_number, text) = line.trim_start().split_once(" | ")?;
    line_number.parse::<u64>().ok()?;
    Some(text)
}

fn search_clue_line(line: &str) -> Option<&str> {
    let mut parts = line.splitn(3, ':');
    parts.next()?;
    parts.next()?.parse::<u64>().ok()?;
    parts.next()
}

/// Project only the outgoing clone. Keep the original page and every
/// dependency for auditing, precise lookup and answer-time revalidation.
/// Use the same summary on first and subsequent presentations so it does
/// not rewrite a previously sent prefix.
pub(super) fn project_memory_pages(frame: &mut TurnFrame, transfer: bool) {
    let mut batch: &[ToolCall] = &[];
    for step in &mut frame.steps {
        match step {
            TurnFrameStep::AssistantToolCalls {
                calls,
                response_state,
                ..
            } => {
                batch = if response_state.is_none() { calls } else { &[] };
            }
            TurnFrameStep::ToolResult {
                output,
                facts: Some(facts),
                ..
            } if output.ok
                && output.tool_name == PROJECT_MEMORY_TOOL
                && facts.may_mutate_workspace() == Some(false) =>
            {
                let mut paired = batch.iter().filter(|call| call.id == output.call_id);
                if let Some(call) = paired.next()
                    && paired.next().is_none()
                    && call.name == PROJECT_MEMORY_TOOL
                    && let Some(body) = stale_page_summary(call, output).or_else(|| {
                        if transfer && batch.len() == 1 {
                            guide::summary(call, output)
                        } else {
                            None
                        }
                    })
                {
                    output.model_content = body;
                }
            }
            _ => {}
        }
    }
}

fn stale_page_summary(call: &ToolCall, output: &ToolOutput) -> Option<String> {
    if call.arguments.get("view").is_some() || output.call_id.is_empty() {
        return None;
    }
    let ProjectMemoryRequest::Search(query) =
        ProjectMemoryRequest::from_tool_arguments(&call.arguments).ok()?
    else {
        return None;
    };
    if query.cursor.is_some() || query.query.trim().parse::<ContentDigest>().is_ok() {
        return None;
    }
    let native = output.native_execution_facts()?;
    let mut response: ProjectMemorySearch = serde_json::from_str(&output.model_content).ok()?;
    let page = response.page.as_ref()?;
    if !response.advisory_only
        || response.view != ProjectMemoryView::Full
        || page.shown < 2
        || page.shown != response.matches.len()
        || page.invalidated != page.shown
        || page.usable != 0
        || native.note_dependencies().len() < page.shown
    {
        return None;
    }
    for hit in &mut response.matches {
        if !matches!(
            hit.status,
            ProjectMemoryStatus::SourceChanged | ProjectMemoryStatus::SourceMissing
        ) {
            return None;
        }
        hit.evidence_count = Some(hit.evidence.len());
        hit.evidence.clear();
    }
    response.view = ProjectMemoryView::Summary;
    let body = serde_json::to_string(&response).ok()?;
    (body.len() < output.model_content.len()).then_some(body)
}

fn project_memory_continuation_message(output: &ToolOutput) -> Option<ModelMessage> {
    if !output.ok || output.tool_name != PROJECT_MEMORY_TOOL {
        return None;
    }
    let page: ProjectMemorySearch = serde_json::from_str(&output.model_content).ok()?;
    let page_summary = page.page.as_ref()?;
    let continuation = page.suggested_next_call.as_ref()?;
    if !page.advisory_only || page_summary.usable > 0 || !page.truncated {
        return None;
    }
    let mut message = ModelMessage::user(
        serde_json::json!({
            "project_memory_continuation": {
                "current_page": "no_usable_match",
                "invalidated": page_summary.invalidated,
                "matching": page.matching,
                "next_call": continuation.arguments,
                "source_status_must_be_rechecked": true
            }
        })
        .to_string(),
    );
    message.name = Some("project_memory_continuation".into());
    Some(message)
}

const DISCOVERY_MS: u32 = 35;
#[derive(Clone, Copy)]
struct IndexProbe {
    status: agent_contracts::MemoryIndexOutcome,
    micros: u64,
}
impl IndexProbe {
    async fn run(
        lookup: impl std::future::Future<Output = AgentResult<agent_workspace::ProjectMemoryProbe>>,
    ) -> (Self, Option<ProjectMemoryMatch>) {
        use agent_contracts::MemoryIndexOutcome as Status;
        use agent_workspace::ProjectMemoryProbe as Found;
        let started = Instant::now();
        let (status, entry) = match tokio::time::timeout(
            std::time::Duration::from_millis(DISCOVERY_MS.into()),
            lookup,
        )
        .await
        {
            Ok(Ok(Found::Match(v))) => (Status::Match, Some(v)),
            Ok(Ok(Found::NoCatalog)) => (Status::NoCatalog, None),
            Ok(Ok(Found::NoMatch)) => (Status::NoMatch, None),
            Ok(Err(_)) => (Status::Unavailable, None),
            Err(_) => (Status::TimedOut, None),
        };
        (
            Self {
                status,
                micros: u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX),
            },
            entry,
        )
    }
    fn allows_alternate(self) -> bool {
        matches!(
            self.status,
            agent_contracts::MemoryIndexOutcome::NoCatalog
                | agent_contracts::MemoryIndexOutcome::NoMatch
        )
    }
}
impl ActiveTurn {
    pub(super) fn discovery_report(
        &self,
        round: usize,
        input: &ModelInput,
        proposed: bool,
        packed: bool,
    ) -> Option<agent_contracts::MemoryDiscoveryReport> {
        use agent_contracts::MemoryLeadPacking as Packing;
        let recall = &self.project_recall;
        let (attempt, probe) = recall.directive_probe?;
        if attempt != round
            || recall.directive_revision != Some(self.execution.directive_revision)
            || self.turn_frame.user_message != input.turn_frame.user_message
        {
            return None;
        }
        let search_on_surface = input.tool_schemas.iter().any(|s| {
            s.name == PROJECT_MEMORY_TOOL
                && s.input_schema["properties"]["op"]["enum"]
                    .as_array()
                    .is_some_and(|ops| ops.iter().any(|op| op == "search"))
        });
        let lead = if packed
            && input
                .current_state_frame
                .iter()
                .any(|m| m.name.as_deref() == Some("project_memory_lead"))
        {
            Packing::Included
        } else if proposed {
            Packing::DidNotFit
        } else {
            Packing::NotProposed
        };
        Some(agent_contracts::MemoryDiscoveryReport {
            index: probe.status,
            lookup_micros: probe.micros,
            deadline_ms: DISCOVERY_MS,
            alternate_matched: recall.alternate_lead,
            search_on_surface,
            lead,
        })
    }
}

enum Discovery<'a> {
    Directive(&'a str),
    Observations(Vec<String>),
}

impl RuntimeActor {
    async fn project_memory_index_match(&self, directive: &str) -> bool {
        matches!(
            self.project_memory_match(Discovery::Directive(directive))
                .await,
            Ok(Some(_))
        )
    }

    async fn project_memory_match(
        &self,
        source: Discovery<'_>,
    ) -> Result<Option<ProjectMemoryMatch>, ()> {
        let workspace = self.services.project_memory_workspace().ok_or(())?;
        let lookup = async {
            match source {
                Discovery::Directive(text) if self.services.deliberate_guides() => {
                    workspace.discover_project_directive(text.to_owned()).await
                }
                Discovery::Directive(text) => {
                    workspace
                        .discover_project_match(vec![text.to_owned()])
                        .await
                }
                Discovery::Observations(items) => workspace.discover_project_match(items).await,
            }
        };
        tokio::time::timeout(
            std::time::Duration::from_millis(DISCOVERY_MS.into()),
            lookup,
        )
        .await
        .map_err(|_| ())?
        .map_err(|_| ())
    }

    /// Recheck only new native observations. The search tool remains the
    /// source of record contents, version checks and applicability.
    pub(super) async fn offer_project_recall(&mut self, round: usize, directive: &str) -> bool {
        if !self.services.project_recall
            || self.services.project_memory_workspace().is_none()
            || self
                .services
                .tools()
                .inspect_tool(PROJECT_MEMORY_TOOL)
                .is_none()
        {
            return false;
        }
        let Some(turn) = self.state.turn.as_mut() else {
            return false;
        };
        let recall = &mut turn.project_recall;
        let revision = turn.execution.directive_revision;
        let fresh_directive = recall.directive_revision != Some(revision);
        if fresh_directive {
            let examined_steps = if recall.directive_revision.is_some() {
                turn.turn_frame.steps.len()
            } else {
                0
            };
            *recall = ProjectRecall {
                directive_revision: Some(revision),
                examined_steps,
                lesson_start: examined_steps,
                first_round: round,
                ..Default::default()
            };
        }
        let observations = recall.new_observations(&turn.turn_frame.steps);
        if round <= recall.available_until {
            return true;
        }
        let mut alternate = None;
        let from_directive = if fresh_directive && self.services.deliberate_guides() {
            let Some(workspace) = self.services.project_memory_workspace() else {
                return false;
            };
            let (probe, hit) =
                IndexProbe::run(workspace.probe_project_directive(directive.to_owned())).await;
            if let Some(turn) = self.state.turn.as_mut() {
                turn.project_recall.directive_probe = Some((round, probe));
            }
            if probe.allows_alternate() {
                Box::pin(self.alternate_method(directive))
                    .await
                    .map(|(entry, offer)| {
                        alternate = Some(offer);
                        entry
                    })
            } else {
                hit
            }
        } else if fresh_directive {
            self.project_memory_match(Discovery::Directive(directive))
                .await
                .ok()
                .flatten()
        } else {
            None
        };
        let from_observation = if from_directive.is_none() && !observations.is_empty() {
            self.project_memory_match(Discovery::Observations(observations))
                .await
                .ok()
                .flatten()
        } else {
            None
        };
        if from_directive.is_none() && from_observation.is_none() {
            return false;
        }
        let alternate_lead = alternate.is_some();
        let result_offer = if alternate_lead {
            alternate
        } else if let Some(entry) = from_directive.as_ref() {
            Box::pin(self.result_offer(entry)).await
        } else {
            None
        };
        if let Some(turn) = self.state.turn.as_mut() {
            turn.project_recall.result_offer = result_offer;
            turn.project_recall.alternate_lead = alternate_lead;
            turn.project_recall.available_until = round.saturating_add(RECALL_DECISIONS - 1);
            if self.services.investigation_lessons() {
                turn.project_recall.directive_offer = from_directive.map(|record| (round, record));
            }
            turn.project_recall.observation_offer = from_observation.map(|record| (round, record));
        }
        true
    }

    pub(super) fn project_memory_observation_notice(
        &self,
        round: usize,
        input: &ModelInput,
    ) -> Option<(ModelMessage, Option<RouteAdvice>)> {
        let specs = &input.tool_schemas;
        if self.services.investigation_lessons() {
            return self.investigation_lead(round, input);
        }
        let (offered_round, record) = self
            .state
            .turn
            .as_ref()?
            .project_recall
            .observation_offer
            .as_ref()?;
        if *offered_round != round || !specs.iter().any(|spec| spec.name == PROJECT_MEMORY_TOOL) {
            return None;
        }
        let mut message = ModelMessage::user(
            serde_json::json!({
                "project_memory": {"related_record": record.record, "source_status": "unchecked"},
                "basis": "recent_tool_observations",
            })
            .to_string(),
        );
        message.name = Some("project_memory_observations".into());
        Some((message, None))
    }

    /// Keep a stale first page from becoming a dead end. This is a typed
    /// navigation fact, not a recommendation to trust the next page. The
    /// model still chooses whether to continue and the search worker repeats
    /// source/applicability checks on every page.
    pub(super) fn project_memory_continuation_notice(
        &self,
        specs: &[ToolSpec],
    ) -> Option<ModelMessage> {
        if !specs.iter().any(|spec| spec.name == PROJECT_MEMORY_TOOL) {
            return None;
        }
        let turn = self.state.turn.as_ref()?;
        let TurnFrameStep::ToolResult { output, .. } = turn.turn_frame.steps.last()? else {
            return None;
        };
        project_memory_continuation_message(output)
    }

    pub(super) async fn project_memory_discovery_hint(
        &self,
        directive: &str,
        specs: &[ToolSpec],
    ) -> Option<ModelMessage> {
        self.services.project_memory_workspace()?;
        if !specs.iter().any(|spec| spec.name == CAPABILITY_MANAGE)
            || specs.iter().any(|spec| spec.name == PROJECT_MEMORY_TOOL)
            || self
                .services
                .tools()
                .inspect_tool(PROJECT_MEMORY_TOOL)
                .is_none()
        {
            return None;
        }
        let explicit = mentions_project_memory(directive);
        if !explicit
            && (self.services.project_recall || !self.project_memory_index_match(directive).await)
        {
            return None;
        }
        let mut message = ModelMessage::user(if explicit {
            "Use capability.manage ({\"op\":\"find_load\",\"query\":\"project memory\"}) to load the requested search tool. A lookahead recommendation may identify usable evidence beyond the ranked page. If neither has usable evidence, follow next_cursor with the same query. Follow the current user directive."
        } else {
            "The project memory index found a possible match to this directive. If relevant, discover project memory with capability.manage and verify source status and applicability before using the result."
        });
        message.name = Some("project_memory_discovery".into());
        Some(message)
    }

    /// A catalog commit can precede the next checkpoint. Rebuild only the
    /// local view, never a publication or an effect acknowledgement.
    pub(super) async fn restore_project_revision_mirrors(
        &self,
        checkpoint: &mut RuntimeCheckpoint,
    ) -> AgentResult<()> {
        use agent_contracts::{
            EffectDurability, OperationQueryResult, OperationState, OperationTerminal,
        };
        let Some(workspace) = self
            .services
            .project_memory_workspace()
            .filter(|w| w.supports_project_revision())
        else {
            return Ok(());
        };
        let Some(task) = checkpoint.tasks.tasks.iter_mut().find(|t| {
            Some(t.id) == checkpoint.current_task_id
                && t.status != crate::task::TaskStatus::Completed
                && !t.resume.task_notes.entries.is_empty()
        }) else {
            return Ok(());
        };
        let mut changed = false;
        for (op, prior, note) in workspace.committed_project_revisions(task.id).await? {
            if task.resume.task_notes.get(&prior.id) != Some(&prior) {
                continue;
            }
            let confirmed = matches!(
                self.core.query_operation(op.identity.operation_id),
                OperationQueryResult::Found { snapshot } if snapshot.identity == op.identity
                    && matches!(snapshot.state, OperationState::Terminal {
                        effect_id: Some(effect),
                        terminal: OperationTerminal::Applied { durability: EffectDurability::Durable, .. }
                    } if effect == op.effect_id)
            );
            if !confirmed {
                return Err(AgentError::RecoveryRequired("Project revision has no matching durable Core terminal. No operation was replayed.".into()));
            }
            task.resume.task_notes.install(note);
            changed = true;
        }
        if changed {
            checkpoint.validate()?;
        }
        Ok(())
    }

    // Resolve an omitted base only from this turn's own Core-delivered
    // observation. Never rebase an explicit stale write or read the catalog
    // behind the model's back. Core sees the bound arguments before admission.
    pub(super) fn bind_project_revision(&self, call: &mut ToolCall) {
        if call.name != PROJECT_MEMORY_TOOL
            || call.arguments["op"] != "revise"
            || call.arguments.get("expected_revision").is_some()
            || !self
                .services
                .project_memory_workspace()
                .is_some_and(Workspace::supports_project_revision)
        {
            return;
        }
        let Some(id) = call.arguments["id"].as_str() else {
            return;
        };
        let Some(turn) = self.state.turn.as_ref() else {
            return;
        };
        let Some(head) = turn.execution.task_notes.get(id) else {
            return;
        };
        if let Some(observed) = super::note_outcomes::goal::observed_revision(turn, id)
            && observed == head.revision
        {
            call.arguments["expected_revision"] = serde_json::json!(observed);
        }
    }

    pub(super) fn project_memory_preparer(
        &mut self,
        call: &ToolCall,
        operation_id: OperationId,
    ) -> Option<agent_core::ProjectMemoryPreparer> {
        if call.name != PROJECT_MEMORY_TOOL {
            return None;
        }
        let request = ProjectMemoryRequest::from_tool_arguments(&call.arguments).ok()?;
        if matches!(request, ProjectMemoryRequest::Search(_)) {
            return None;
        }
        let captured = self.capture_project_memory_write(request);
        if let Ok(change) = &captured
            && change.target.kind == ProjectMemoryWriteKind::Revise
            && let (Some(turn), Some(note)) = (self.state.turn.as_mut(), change.note.as_ref())
        {
            turn.staged_project_revision = Some((operation_id, Box::new(note.clone())));
        }
        Some(Box::new(move |context, cancel| {
            Box::pin(async move { captured?.prepare(context, cancel).await })
        }))
    }

    fn capture_project_memory_write(
        &self,
        request: ProjectMemoryRequest,
    ) -> AgentResult<CapturedProjectMemoryWrite> {
        let workspace = self
            .services
            .project_memory_workspace()
            .ok_or_else(disabled)?
            .clone();
        let target = request
            .write_target(workspace.project_memory_project().ok_or_else(disabled)?)
            .ok_or_else(|| {
                AgentError::InvalidRequest("project memory search cannot stage a write".into())
            })?;
        let active = self
            .state
            .tasks
            .active()
            .ok_or_else(|| AgentError::InvalidRequest("no active task".into()))?;
        let execution = &self
            .state
            .turn
            .as_ref()
            .ok_or_else(|| {
                AgentError::InvalidRequest("project memory requires a live turn".into())
            })?
            .execution;
        let mut base = None;
        let note = if let ProjectMemoryRequest::Revise {
            id,
            expected_revision,
            text,
            evidence_paths,
        } = request
        {
            if !workspace.supports_project_revision() {
                return Err(disabled());
            }
            let previous = execution
                .task_notes
                .get(&id)
                .filter(|n| n.task_id == active && n.revision == expected_revision)
                .ok_or_else(|| {
                    AgentError::InvalidRequest(
                        "Revision requires a matching current task and project version".into(),
                    )
                })?;
            let (next, changed) =
                self.prepare_task_note(agent_contracts::TaskNoteRequest::Put {
                    attention: None,
                    id,
                    expected_revision,
                    text,
                    evidence_paths,
                    kind: agent_contracts::TaskNoteKind::Finding,
                    scope: TaskNoteScope::Sources,
                    evidence_call_ids: Vec::new(),
                })?;
            if !changed || next.revision != target.note_revision {
                return Err(AgentError::InvalidRequest(
                    "No new finding was supplied for this revision".into(),
                ));
            }
            base = Some(previous.clone());
            Some(next)
        } else if target.kind == ProjectMemoryWriteKind::Publish {
            Some(
                execution
                    .task_notes
                    .get(&target.note_id)
                    .filter(|note| note.task_id == active && note.revision == target.note_revision)
                    .cloned()
                    .ok_or_else(|| {
                        AgentError::InvalidRequest(
                            "the active task has no note at that exact revision".into(),
                        )
                    })?,
            )
        } else {
            None
        };
        if note.as_ref().is_some_and(|n| {
            matches!(
                n.basis.as_ref().and_then(|b| b.plan.as_deref()),
                Some(agent_contracts::TaskNotePlan::Inquiry { .. })
            )
        }) {
            return Err(AgentError::InvalidRequest(
                "An open inquiry is task-local. Record a source-bound finding before publication."
                    .into(),
            ));
        }
        if note.as_ref().is_some_and(|note| note.evidence.is_empty()) {
            return Err(AgentError::InvalidRequest(
                "Project memory requires observed sources. A provisional task hypothesis can be kept in task.notes.".into(),
            ));
        }
        // A source-linked opportunity can be acted on in a much later
        // turn. Recheck the saved revision before staging a shared change.
        let decision_checks = self.services.decision_checks
            || self.services.memory_autonomy
            || workspace.retains_project_predecessor();
        Ok(CapturedProjectMemoryWrite {
            workspace,
            target,
            active,
            note,
            base,
            directive_revision: execution.directive_revision,
            decision_checks,
        })
    }
}

struct CapturedProjectMemoryWrite {
    workspace: Workspace,
    target: ProjectMemoryWrite,
    active: TaskId,
    note: Option<TaskNote>,
    base: Option<TaskNote>,
    directive_revision: u64,
    decision_checks: bool,
}

impl CapturedProjectMemoryWrite {
    async fn prepare(
        self,
        context: agent_contracts::OperationEffectContext,
        cancel: CancellationToken,
    ) -> AgentResult<ToolOutcome> {
        if context.identity.task_id != Some(self.active) {
            return Err(AgentError::InvalidRequest(
                "project memory write belongs to a different task".into(),
            ));
        }
        if let Some(note) = &self.note {
            if (self.decision_checks
                && note
                    .basis
                    .as_ref()
                    .is_some_and(|basis| basis.scope == TaskNoteScope::Sources))
                || (self.workspace.retains_project_predecessor()
                    && source_paths(note).next().is_some())
            {
                // Do not offer an old observation as a current reusable
                // lesson. Approval, publication and later search retain their
                // own checks. This verifies inputs, never the inference.
                let paths = source_paths(note)
                    .map(str::to_owned)
                    .collect::<std::collections::BTreeSet<_>>();
                if paths.len() > MAX_SOURCE_CHECKS {
                    return Err(AgentError::InvalidRequest(
                        "Too many sources to confirm for publication".into(),
                    ));
                }
                let checks = tokio::select! {
                    biased;
                    _=cancel.cancelled()=>return Err(AgentError::Cancelled),
                    checks=check_resource_revisions_until(&self.workspace,paths.into_iter().collect(),
                        Instant::now()+super::revalidation::REVALIDATION_TIMEOUT)=>checks,
                };
                let current = assess_sources(note, |path| {
                    checks
                        .get(path)
                        .and_then(|v| v.as_ref().ok())
                        .map(|v| v.as_deref())
                });
                if current.validity(TaskNoteApplicability::SourceBound)
                    != TaskNoteValidity::SourcesUnchanged
                {
                    let summary = if self.base.is_some() {
                        "Neither revision changed. The proposed evidence changed, is missing or cannot be revalidated."
                    } else {
                        "Source-bound note remains local. Its evidence has changed, is missing or cannot be revalidated."
                    };
                    return Err(AgentError::InvalidRequest(summary.into()));
                }
            }
            let references = note
                .evidence
                .iter()
                .filter_map(|source| source.artifact_ref.as_deref())
                .collect::<Vec<_>>();
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(AgentError::Cancelled),
                result = super::task_notes::verify_note_artifacts(
                    Some(&self.workspace), context.identity.run_id, &references
                ) => result?,
            }
        }
        let call_id = context.identity.call_id.clone();
        let (memory_id, effect) = if let Some(base) = self.base {
            self.workspace
                .prepare_project_revision(
                    context,
                    self.target.clone(),
                    base,
                    self.note.ok_or_else(disabled)?,
                    cancel,
                )
                .await?
        } else {
            self.workspace
                .prepare_project_memory_write(
                    context,
                    self.target.clone(),
                    self.note,
                    self.directive_revision,
                    cancel,
                )
                .await?
        };
        let action = match self.target.kind {
            ProjectMemoryWriteKind::Publish | ProjectMemoryWriteKind::Revise => "published",
            ProjectMemoryWriteKind::Withdraw => "withdrawn",
        };
        let mut metadata = serde_json::json!({
            "memory_id": memory_id, "note_revision": self.target.note_revision, "state": action,
        });
        if self.target.kind == ProjectMemoryWriteKind::Revise {
            metadata["replaces_revision"] = serde_json::json!(self.target.note_revision - 1);
            metadata["note_id"] = serde_json::json!(self.target.note_id);
        }
        Ok(ToolOutcome::PreparedEffect {
            output: ToolOutput {
                call_id,
                tool_name: PROJECT_MEMORY_TOOL.into(),
                ok: true,
                summary: format!(
                    "Project note {} {action} at revision {}",
                    self.target.note_id, self.target.note_revision
                ),
                model_content: metadata.to_string(),
                artifact_ref: None,
                metadata,
            }
            .with_native_execution_facts(
                agent_contracts::ToolExecutionFacts::empty().with_mutation_bound(false),
            ),
            effect,
        })
    }
}

fn mentions_project_memory(directive: &str) -> bool {
    let directive = directive.to_ascii_lowercase();
    [
        "project memory",
        "project.memory",
        "cross-session memory",
        "项目记忆",
        "项目级记忆",
        "跨会话记忆",
    ]
    .iter()
    .any(|term| directive.contains(term))
}

pub(super) struct SearchContext<'a> {
    pub(super) workspace: Option<&'a Workspace>,
    pub(super) directive_revision: Option<u64>,
    pub(super) decision_checks: bool,
    pub(super) goal_outcomes: bool,
    pub(super) learning_review: bool,
}

/// Search resolves on the admitted tool worker. Only a fenced current
/// operation can deliver its results to the model.
pub(super) async fn resolve_search(
    context: SearchContext<'_>,
    output: &mut ToolOutput,
    identity: &ToolOperationIdentity,
    query: ProjectMemoryQuery,
    cancel: &CancellationToken,
    execution_deadline: Option<Instant>,
) {
    let deadline = Instant::now() + super::revalidation::REVALIDATION_TIMEOUT;
    let deadline = execution_deadline.map_or(deadline, |end| end.min(deadline));
    let result = match require_tool(output, Some(identity)) {
        Err(error) => Err(error),
        Ok(()) => tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(AgentError::Cancelled),
            result = search(&context, output, query, identity.task_id.zip(context.directive_revision), deadline) => result,
        },
    };
    if let Err(error) = result {
        refuse(output, error);
    }
}

async fn search(
    context: &SearchContext<'_>,
    output: &mut ToolOutput,
    query: ProjectMemoryQuery,
    active: Option<(TaskId, u64)>,
    deadline: Instant,
) -> AgentResult<()> {
    let workspace = context.workspace.ok_or_else(disabled)?;
    // Keep provisional records searchable. Their evidence may still be
    // current, but an open hypothesis is not a recommendation.
    let usable = |hit: &ProjectMemoryHit| {
        current_and_applicable(hit)
            && (!context.decision_checks
                || matches!(
                    hit.kind,
                    agent_contracts::TaskNoteKind::Finding | agent_contracts::TaskNoteKind::Failure
                ))
    };
    let mut candidates =
        tokio::time::timeout_at(deadline, workspace.search_project_notes_page(query.clone()))
            .await
            .map_err(|_| AgentError::Io("project memory search deadline expired".into()))??;
    // Summary views intentionally omit plan bodies. Remember the shape
    // before the projection so different guide ranges cannot be mistaken
    // for duplicate findings. No text or authority travels in this flag.
    let plain_page = context.learning_review
        && query.cursor.is_none()
        && matches!(
            query.view,
            ProjectMemoryView::Full | ProjectMemoryView::Summary
        )
        && candidates.matches.len() >= 2
        && candidates.matching == candidates.matches.len()
        && candidates
            .matches
            .iter()
            .all(|c| reconciliation::plain_finding(&c.note));
    let mut checks = SearchSourceChecks::default();
    let matches = checks
        .assess_page(
            workspace,
            std::mem::take(&mut candidates.matches),
            active,
            query.view,
            deadline,
        )
        .await;
    let lookahead = if query.view != ProjectMemoryView::History
        && query.cursor.is_none()
        && !matches.iter().any(usable)
        && Instant::now() < deadline
        && let Some(cursor) = candidates.next_cursor_after(matches.len())
    {
        let next = ProjectMemoryQuery {
            cursor: Some(cursor),
            view: ProjectMemoryView::Summary,
            ..query.clone()
        };
        // The same catalog/query cursor must still be valid. A timeout or
        // concurrent publication leaves the primary page's coverage intact.
        match tokio::time::timeout_at(deadline, workspace.search_project_notes_page(next)).await {
            Ok(Ok(next)) => {
                let hits = checks
                    .assess_page(
                        workspace,
                        next.matches,
                        active,
                        ProjectMemoryView::Summary,
                        deadline,
                    )
                    .await;
                Some(ProjectMemoryLookahead {
                    reviewed: hits.len(),
                    recommendation: hits.into_iter().find(usable),
                })
            }
            _ => None,
        }
    } else {
        None
    };
    let mut response = ProjectMemorySearch {
        page: None,
        lookahead,
        suggested_next_call: None,
        view: query.view,
        matches,
        matching: candidates.matching,
        truncated: false,
        next_cursor: None,
        advisory_only: true,
    };
    loop {
        response.next_cursor = candidates.next_cursor_after(response.matches.len());
        response.truncated = response.next_cursor.is_some();
        let invalidated = response
            .matches
            .iter()
            .filter(|hit| {
                matches!(
                    hit.status,
                    ProjectMemoryStatus::SourceChanged
                        | ProjectMemoryStatus::SourceMissing
                        | ProjectMemoryStatus::EvidenceMissing
                        | ProjectMemoryStatus::EvidenceInvalid
                ) || matches!(
                    hit.applicability,
                    TaskNoteApplicability::InstructionChanged
                        | TaskNoteApplicability::OriginalTaskOnly
                )
            })
            .count();
        let shown = response.matches.len();
        let usable_count = response.matches.iter().filter(|hit| usable(hit)).count();
        response.page = Some(ProjectMemoryPage {
            shown,
            matching: response.matching,
            source_current: response
                .matches
                .iter()
                .filter(|hit| hit.status == ProjectMemoryStatus::SourcesUnchanged)
                .count(),
            usable: usable_count,
            invalidated,
            has_more: response.truncated,
        });
        response.suggested_next_call = response
            .next_cursor
            .as_ref()
            .filter(|_| {
                shown > 0
                    && usable_count == 0
                    && response
                        .lookahead
                        .as_ref()
                        .is_none_or(|scan| scan.recommendation.is_none())
            })
            .map(|cursor| ProjectMemoryContinuation {
                name: PROJECT_MEMORY_TOOL.into(),
                arguments: ProjectMemoryRequest::Search(ProjectMemoryQuery {
                    cursor: Some(cursor.clone()),
                    ..query.clone()
                }),
            });
        let content = serde_json::to_string(&response)
            .map_err(|error| AgentError::Internal(error.to_string()))?;
        if content.len() <= MAX_TOOL_MODEL_CONTENT_CHARS {
            // Bind only records returned on this page, including a visible
            // lookahead. Summary views omit the evidence from model text.
            let dependencies: Vec<_> = response
                .matches
                .iter()
                .chain(
                    response
                        .lookahead
                        .iter()
                        .filter_map(|page| page.recommendation.as_ref()),
                )
                .filter_map(|hit| checks.dependencies.remove(&hit.memory_id))
                .collect();
            output.summary = format!("{} project memory result(s)", response.matches.len());
            output.metadata = serde_json::json!({
                "matching": response.matching,
                "truncated": response.truncated,
                "next_cursor": response.next_cursor,
            });
            if plain_page && !response.truncated {
                output.metadata["plain_findings"] = serde_json::json!(true);
            }
            if (context.goal_outcomes || workspace.supports_project_revision())
                && matches!(
                    query.view,
                    ProjectMemoryView::Full | ProjectMemoryView::Summary
                )
                && let Some((task, _)) = active
            {
                // Only records on this returned page owned by the same
                // session and task. A match by note name alone is unsafe.
                let rows = response
                    .matches
                    .iter()
                    .filter(|hit| {
                        hit.task_id == task
                            && workspace.owns_project_note(task, &hit.note_id, hit.memory_id)
                    })
                    .map(|hit| {
                        serde_json::json!({"note_id":hit.note_id,
                        "revision":hit.note_revision,"status_at_lookup":hit.status,
                        "replaces":hit.replaces_revision})
                    })
                    .collect::<Vec<_>>();
                if !rows.is_empty() {
                    output.metadata["observed_project_notes"] = serde_json::json!(rows);
                }
            }
            output.model_content = content;
            let status = dependencies
                .iter()
                .map(|d| checked_status(d, &checks.revisions))
                .collect::<Option<Vec<_>>>();
            let mut facts = agent_contracts::ToolExecutionFacts::empty()
                .with_mutation_bound(false)
                .with_note_dependencies(dependencies);
            if let Some(status) = status {
                facts = facts.with_note_status_dependencies(status);
            }
            output.set_native_execution_facts(facts);
            return Ok(());
        }
        if response.matches.len() <= 1 {
            if response.lookahead.take().is_some() {
                continue;
            }
            return Err(AgentError::InvalidRequest(
                "a project memory result exceeds the model response limit. Use view=summary".into(),
            ));
        }
        response.matches.pop();
    }
}

// An availability question can be answered even if an old file disappeared.
// Keep the actual checks performed for this page. A timeout, unknown path or
// failed lookup must never turn into a positive observation of absence.
fn checked_status(
    record: &agent_contracts::NoteReplyDependency,
    checks: &ResourceRevisionChecks,
) -> Option<agent_contracts::NoteReplyDependency> {
    let mut result = agent_contracts::NoteReplyDependency {
        note_id: record.note_id.clone(),
        revision: record.revision,
        files: Vec::new(),
        absent_paths: Vec::new(),
    };
    for path in record
        .files
        .iter()
        .map(|w| &w.path)
        .chain(&record.absent_paths)
    {
        match checks.get(path)?.as_ref().ok()? {
            Some(revision) => result.files.push(agent_contracts::FileBodyWindow {
                path: path.clone(),
                revision: Some(revision.clone()),
                covers_file: true,
                complete: false,
                ..Default::default()
            }),
            None => result.absent_paths.push(path.clone()),
        }
    }
    Some(result)
}

#[derive(Default)]
struct SearchSourceChecks {
    dependencies: std::collections::HashMap<ContentDigest, agent_contracts::NoteReplyDependency>,
    attempted: HashSet<String>,
    revisions: ResourceRevisionChecks,
}

impl SearchSourceChecks {
    async fn assess_page(
        &mut self,
        workspace: &Workspace,
        candidates: Vec<ProjectMemoryCandidate>,
        active: Option<(TaskId, u64)>,
        view: ProjectMemoryView,
        deadline: Instant,
    ) -> Vec<ProjectMemoryHit> {
        let allowance = MAX_SOURCE_CHECKS.saturating_sub(self.attempted.len());
        let mut seen = HashSet::new();
        let paths = candidates
            .iter()
            .flat_map(|candidate| source_paths(&candidate.note))
            .filter(|path| !self.attempted.contains(*path) && seen.insert(*path))
            .take(allowance)
            .map(str::to_owned)
            .collect::<Vec<_>>();
        if !paths.is_empty() && Instant::now() < deadline {
            self.attempted.extend(paths.iter().cloned());
            self.revisions
                .extend(check_resource_revisions_until(workspace, paths, deadline).await);
        }
        candidates
            .into_iter()
            .map(|candidate| {
                let dependency = crate::execution::task_notes::reply_dependency(&candidate.note);
                let hit = assess(candidate, &self.revisions, active, view);
                self.dependencies.insert(hit.memory_id, dependency);
                hit
            })
            .collect()
    }
}

fn current_and_applicable(hit: &ProjectMemoryHit) -> bool {
    hit.status == ProjectMemoryStatus::SourcesUnchanged
        && matches!(
            hit.applicability,
            TaskNoteApplicability::SourceBound | TaskNoteApplicability::CurrentTask
        )
}

fn assess(
    candidate: ProjectMemoryCandidate,
    checks: &ResourceRevisionChecks,
    active: Option<(TaskId, u64)>,
    view: ProjectMemoryView,
) -> ProjectMemoryHit {
    let note = candidate.note;
    let active_revision = active
        .filter(|(id, _)| *id == note.task_id)
        .map(|(_, rev)| rev);
    let observed_revision = active_revision.or(candidate.publisher_directive_revision);
    let applicability = match note.basis.as_ref().map(|basis| basis.scope) {
        Some(TaskNoteScope::Sources) => TaskNoteApplicability::SourceBound,
        _ if observed_revision.is_some_and(|revision| revision != note.directive_revision) => {
            TaskNoteApplicability::InstructionChanged
        }
        Some(TaskNoteScope::Task) if active_revision.is_some() => {
            TaskNoteApplicability::CurrentTask
        }
        Some(TaskNoteScope::Task) => TaskNoteApplicability::OriginalTaskOnly,
        None => TaskNoteApplicability::Unknown,
    };
    let assessment = assess_sources(&note, |path| {
        checks
            .get(path)
            .and_then(|result| result.as_ref().ok())
            .map(|value| value.as_deref())
    });
    let artifacts = candidate.artifacts.iter().flatten();
    let status = if candidate.superseded_by_revision.is_some() {
        // Keep observed source coverage but never promote old guidance.
        ProjectMemoryStatus::Historical
    } else if artifacts
        .clone()
        .any(|state| *state == ProjectArtifactStatus::Missing)
    {
        ProjectMemoryStatus::EvidenceMissing
    } else if artifacts
        .clone()
        .any(|state| *state == ProjectArtifactStatus::Invalid)
    {
        ProjectMemoryStatus::EvidenceInvalid
    } else if !assessment.missing.is_empty() {
        ProjectMemoryStatus::SourceMissing
    } else if !assessment.changed.is_empty() {
        ProjectMemoryStatus::SourceChanged
    } else if assessment.coverage.unconfirmed != 0
        || artifacts
            .clone()
            .any(|state| *state == ProjectArtifactStatus::Unavailable)
    {
        ProjectMemoryStatus::NeedsRevalidation
    } else if assessment.validity(TaskNoteApplicability::Unknown) == TaskNoteValidity::Historical {
        ProjectMemoryStatus::Historical
    } else {
        ProjectMemoryStatus::SourcesUnchanged
    };
    let evidence_count = (view == ProjectMemoryView::Summary).then_some(note.evidence.len());
    ProjectMemoryHit {
        memory_id: candidate.memory_id,
        source_session: candidate.source_session,
        task_id: note.task_id,
        note_id: note.id,
        note_revision: note.revision,
        replaces_revision: candidate.replaces_revision,
        superseded_by_revision: candidate.superseded_by_revision,
        history_indexed: candidate.history_indexed,
        change_to_successor: candidate.change_to_successor,
        source_directive_revision: note.directive_revision,
        source_basis: note.basis.map(|mut basis| {
            if view != ProjectMemoryView::Full
                || status != ProjectMemoryStatus::SourcesUnchanged
                || applicability != TaskNoteApplicability::SourceBound
            {
                basis.plan = None;
            }
            basis
        }),
        publisher_directive_revision: candidate.publisher_directive_revision,
        applicability,
        coverage: assessment.coverage,
        kind: note.kind,
        claim: note.text,
        status,
        changed_resources: assessment.changed.into_iter().collect(),
        missing_resources: assessment.missing.into_iter().collect(),
        evidence: note
            .evidence
            .into_iter()
            .zip(candidate.artifacts)
            .filter(|_| evidence_count.is_none())
            .map(|(source, artifact)| ProjectMemoryEvidence {
                run_id: source.run_id,
                turn_id: source.turn_id,
                call_id: source.call_id,
                tool: source.tool,
                ok: source.ok,
                failure: source.failure,
                summary: source.summary,
                output_digest: source.output_digest,
                resources: source.resources,
                absent_path: source.absent_path,
                observed_body: source.observed_body,
                verification: source.verification,
                artifact,
            })
            .collect(),
        evidence_count,
    }
}

fn require_tool(output: &ToolOutput, identity: Option<&ToolOperationIdentity>) -> AgentResult<()> {
    tools::require_admitted_tool_result(PROJECT_MEMORY_TOOL, output, identity)
}

fn disabled() -> AgentError {
    AgentError::InvalidRequest("project memory requires a named shared workspace".into())
}

pub(super) fn refuse(output: &mut ToolOutput, error: AgentError) {
    output.ok = false;
    output.summary = bounded_text_chars(&format!("project.memory: {error}"), 400);
    output.model_content = output.summary.clone();
    output.metadata = serde_json::json!({"unavailable": true});
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn guide_directive_probe_separates_empty_index_from_timeout_and_failure() {
        use agent_contracts::MemoryIndexOutcome as State;
        use agent_workspace::ProjectMemoryProbe as Probe;
        for (probe, expected) in [
            (Probe::NoCatalog, State::NoCatalog),
            (Probe::NoMatch, State::NoMatch),
        ] {
            let (report, entry) = IndexProbe::run(async { Ok(probe) }).await;
            assert!(entry.is_none() && report.allows_alternate());
            assert_eq!(report.status, expected);
        }
        let (failed, _) =
            IndexProbe::run(async { Err(AgentError::Internal("unreadable".into())) }).await;
        assert_eq!(failed.status, State::Unavailable);
        assert!(!failed.allows_alternate());
        let (late, _) = IndexProbe::run(std::future::pending()).await;
        assert_eq!(late.status, State::TimedOut);
        assert!(!late.allows_alternate());
    }

    #[test]
    fn unavailable_lookup_never_certifies_absence_or_a_body() {
        let record = agent_contracts::NoteReplyDependency {
            note_id: "old".into(),
            revision: 1,
            files: vec![agent_contracts::FileBodyWindow {
                path: "input".into(),
                complete: true,
                ..Default::default()
            }],
            absent_paths: vec!["report".into()],
        };
        let mut checks = ResourceRevisionChecks::new();
        checks.insert("input".into(), Ok(None));
        assert!(checked_status(&record, &checks).is_none());
        checks.insert(
            "report".into(),
            Err(AgentError::Internal("unavailable".into())),
        );
        assert!(checked_status(&record, &checks).is_none());
        let digest = ContentDigest::sha256_bytes(b"new").to_string();
        checks.insert("report".into(), Ok(Some(digest.clone())));
        let bound = checked_status(&record, &checks).unwrap();
        assert_eq!(bound.absent_paths, ["input"]);
        assert_eq!(bound.files.len(), 1);
        assert_eq!(bound.files[0].revision.as_deref(), Some(digest.as_str()));
        assert!(!bound.files[0].complete);
    }

    #[test]
    fn a_named_response_does_not_authorize_a_project_memory_directive() {
        let output = ToolOutput {
            call_id: "note".into(),
            tool_name: PROJECT_MEMORY_TOOL.into(),
            ok: true,
            summary: String::new(),
            model_content: String::new(),
            artifact_ref: None,
            metadata: serde_json::Value::Null,
        };
        let mut admitted = ToolOperationIdentity {
            run_id: RunId::new(),
            task_id: Some(TaskId::new()),
            turn_id: TurnId::new(),
            scope_id: None,
            operation_id: OperationId::new(),
            generation: 1,
            call_id: output.call_id.clone(),
            tool_name: "other.context-capability".into(),
            argument_digest: agent_contracts::ArgumentDigest::sha256_bytes(b"fixture"),
        };
        assert!(require_tool(&output, None).is_err());
        assert!(require_tool(&output, Some(&admitted)).is_err());
        admitted.tool_name = PROJECT_MEMORY_TOOL.into();
        require_tool(&output, Some(&admitted)).unwrap();
        admitted.call_id = "other-call".into();
        assert!(require_tool(&output, Some(&admitted)).is_err());
    }

    #[test]
    fn stale_empty_memory_page_exposes_only_bounded_continuation_fact() {
        let output = ToolOutput {
            call_id: "memory-search".into(),
            tool_name: PROJECT_MEMORY_TOOL.into(),
            ok: true,
            summary: "page".into(),
            model_content: serde_json::json!({
                "page": {
                    "shown": 2,
                    "matching": 4,
                    "source_current": 0,
                    "usable": 0,
                    "invalidated": 2,
                    "has_more": true
                },
                "suggested_next_call": {
                    "name": PROJECT_MEMORY_TOOL,
                    "arguments": {
                        "op": "search",
                        "query": "normalization",
                        "limit": 3,
                        "cursor": "opaque-cursor"
                    }
                },
                "view": "full",
                "matches": [],
                "matching": 4,
                "truncated": true,
                "next_cursor": "opaque-cursor",
                "advisory_only": true
            })
            .to_string(),
            artifact_ref: None,
            metadata: serde_json::Value::Null,
        };

        let message = project_memory_continuation_message(&output).expect("continuation notice");
        assert_eq!(message.name.as_deref(), Some("project_memory_continuation"));
        let body: serde_json::Value = serde_json::from_str(&message.content).unwrap();
        assert_eq!(
            body["project_memory_continuation"]["current_page"],
            "no_usable_match"
        );
        assert_eq!(body["project_memory_continuation"]["invalidated"], 2);
        assert_eq!(
            body["project_memory_continuation"]["next_call"]["cursor"],
            "opaque-cursor"
        );
        assert_eq!(
            body["project_memory_continuation"]["source_status_must_be_rechecked"],
            true
        );

        let mut usable = output;
        let mut page: serde_json::Value = serde_json::from_str(&usable.model_content).unwrap();
        page["page"]["usable"] = serde_json::json!(1);
        usable.model_content = page.to_string();
        assert!(project_memory_continuation_message(&usable).is_none());
    }
}
