//! A task-local record proposed from an actual successful verification.
//! Only the model decision which consumed the proposal may accept it.
use super::*;
use agent_contracts::{ModelMessage, TaskNoteKind, TaskNoteScope, ToolSpec};
use serde_json::{Value, json};

pub(in crate::actor) struct Opportunity {
    pub(in crate::actor) message: ModelMessage,
    pub(in crate::actor) proposal: Option<Proposal>,
    pub(in crate::actor) task_only: bool,
}

pub(in crate::actor) struct Proposal {
    token: String,
    revision: u64,
    recipe: String,
    text: String,
    ids: Vec<String>,
}

pub(in crate::actor) enum Reassessment {
    NoRecord,
    Keep,
    Offer(Box<Opportunity>),
}

pub(in crate::actor) struct Staged {
    proposal: Proposal,
    operation: OperationId,
    consumed_at: Option<usize>,
}

impl Opportunity {
    /// A local revision hint carries no token, old text, or old evidence
    /// handles. An ordinary put still needs the exact current revision.
    pub(in crate::actor) fn reassess(
        notes: &TaskNotes,
        probe: &agent_contracts::VerificationProbe,
        receipt: &str,
        files: &[(&str, &str, &String)],
        limit: usize,
    ) -> Reassessment {
        if files.is_empty() || files.len() >= agent_contracts::MAX_TASK_NOTE_SOURCES {
            return Reassessment::Keep;
        }
        let mut matches = notes.entries.iter().filter_map(|note| {
            if note.kind != TaskNoteKind::Work || note.basis.as_ref()?.scope != TaskNoteScope::Task
            {
                return None;
            }
            let (previous, sources) = note.evidence.split_first()?;
            if !previous.ok
                || previous.tool != "verify.run"
                || previous.verification.as_ref() != Some(probe)
            {
                return None;
            }
            let sources = match sources.split_first() {
                Some((e, rest))
                    if !e.ok
                        && e.tool == "verify.run"
                        && e.verification.as_ref() == Some(probe) =>
                {
                    rest
                }
                _ => sources,
            };
            if files.len() != sources.len() {
                return None;
            }
            let mut changed = Vec::new();
            for (path, version, _) in files {
                let prior = sources.iter().find_map(|source| {
                    let [resource] = source.resources.as_slice() else {
                        return None;
                    };
                    (source.ok
                        && matches!(source.tool.as_str(), "fs.read" | "fs.write")
                        && resource.path == *path)
                        .then_some(resource.revision.as_deref())
                        .flatten()
                })?;
                if prior != *version {
                    changed.push(*path);
                }
            }
            Some((note, changed))
        });
        let Some((note, changed)) = matches.next() else {
            return Reassessment::NoRecord;
        };
        if changed.is_empty()
            || matches.next().is_some()
            || notes.attention(note) == TaskNoteAttention::Background
        {
            return Reassessment::Keep;
        }
        let ids: Vec<_> = std::iter::once(receipt)
            .chain(files.iter().map(|(_, _, id)| id.as_str()))
            .collect();
        let text = json!({
            "id":note.id, "expected_revision":note.revision,
            "changed_since_note":changed, "recipe":probe.recipe_id, "evidence_call_ids":ids,
            "optional":"A new check passed on changed inputs. Reassess the old work note before relying on it. Inspect with task.notes list, revise with put (kind=work, scope=task, current evidence), park with attention=background, or skip. A pass does not prove the old claim."
        }).to_string();
        if text.len() > limit {
            return Reassessment::Keep;
        }
        let mut message = ModelMessage::user(text);
        message.name = Some("verification_review".into());
        Reassessment::Offer(Box::new(Self {
            message,
            proposal: None,
            task_only: true,
        }))
    }

    pub(in crate::actor) fn verified(
        turn: &ActiveTurn,
        recipe: &str,
        ids: &[&String],
        sources: &[Value],
        signal: &Value,
        limit: usize,
    ) -> Option<Self> {
        if recipe.is_empty() || recipe.chars().any(char::is_control) || recipe.len() > 128 {
            return None;
        }
        let event = if ids.len() == sources.len() + 2 {
            "returned a nonzero exit before passing"
        } else {
            "passed"
        };
        let text = format!(
            "Verification {recipe} {event} in this turn. Attached file observations identify versions to recheck. Their presence does not establish test coverage."
        );
        let optional = if signal["reason"] == "repeated_across_tasks" {
            "A different task ran this check on matching inputs. If a lesson will help later, use task.notes put with current evidence_call_ids. To keep only this receipt, use retain alone with candidate and a new id. Skip if not useful."
        } else {
            "To keep this historical check locally, use task.notes retain alone with candidate and a new id, or skip. Use put for your own interpretation."
        };
        let token =
            agent_contracts::ContentDigest::sha256_bytes(OperationId::new().to_string().as_bytes())
                .to_string()[..32]
                .to_owned();
        let data=json!({
            "candidate":token,"text":text,"reuse_signal":signal,"sources":sources,"evidence_call_ids":ids,
            "optional":optional
        }).to_string();
        if data.len() > limit {
            return None;
        }
        let mut message = ModelMessage::user(data);
        message.name = Some("verification_candidate".into());
        Some(Self {
            message,
            task_only: true,
            proposal: Some(Proposal {
                token,
                revision: turn.execution.directive_revision,
                recipe: recipe.into(),
                text,
                ids: ids.iter().map(|id| (*id).clone()).collect(),
            }),
        })
    }
}

pub(in crate::actor) fn offered(spec: &ToolSpec) -> bool {
    spec.name == "task.notes"
        && spec.input_schema["properties"]["op"]["enum"]
            .as_array()
            .is_some_and(|ops| ops.iter().any(|op| op == "retain"))
        && spec.input_schema["properties"].get("candidate").is_some()
}

impl Staged {
    pub(in crate::actor) fn new(proposal: Proposal, operation: OperationId) -> Self {
        Self {
            proposal,
            operation,
            consumed_at: None,
        }
    }
    pub(in crate::actor) fn consumed(&mut self, operation: OperationId, steps: usize) {
        self.consumed_at = (self.operation == operation).then_some(steps);
    }

    pub(super) fn accept(
        &self,
        turn: &ActiveTurn,
        request: TaskNoteRequest,
    ) -> Option<TaskNoteRequest> {
        let TaskNoteRequest::Retain {
            id,
            candidate,
            reply: None,
            plan: None,
            attention,
        } = request
        else {
            return None;
        };
        let p = &self.proposal;
        let at = self.consumed_at?;
        let [TurnFrameStep::AssistantToolCalls { calls, .. }] = turn.turn_frame.steps.get(at..)?
        else {
            return None;
        };
        if candidate != p.token
            || turn.execution.directive_revision != p.revision
            || calls.len() != 1
            || calls[0].name != "task.notes"
            || !turn.tool_surface.as_ref()?.specs.iter().any(offered)
        {
            return None;
        }
        let TurnFrameStep::ToolResult {
            output,
            facts: Some(facts),
            ..
        } = turn.turn_frame.steps.get(at.checked_sub(1)?)?
        else {
            return None;
        };
        let current = turn.execution.latest_recipe_fact(&p.recipe)?;
        if !current.ok
            || output.tool_name != "verify.run"
            || p.ids.first()? != &output.call_id
            || current.evidence_ref != output.artifact_ref
            || current.observation_window_ms != facts.observation_window_ms()
            || !turn.execution.verification_fact_basis_is_current(current)
        {
            return None;
        }
        Some(TaskNoteRequest::Put {
            id,
            expected_revision: 0,
            attention,
            kind: TaskNoteKind::Work,
            scope: TaskNoteScope::Task,
            text: p.text.clone(),
            evidence_call_ids: p.ids.clone(),
            evidence_paths: Vec::new(),
        })
    }
}

/// The receipt records a past success. Check the separate file identities
/// again before persistence, without ever promoting them to recipe coverage.
pub(super) async fn recheck(services: &RuntimeServices, note: &TaskNote) -> AgentResult<()> {
    let unavailable = || {
        AgentError::InvalidRequest(
            "verification note source changed or could not be confirmed".into(),
        )
    };
    let Some((receipt, files)) = note.evidence.split_first() else {
        return Err(unavailable());
    };
    if receipt.tool != "verify.run"
        || !receipt.ok
        || receipt.verification.is_none()
        || files.is_empty()
    {
        return Err(unavailable());
    }
    let files = match files.split_first() {
        Some((failed, remaining))
            if failed.tool == "verify.run"
                && !failed.ok
                && failed.verification == receipt.verification
                && !remaining.is_empty() =>
        {
            remaining
        }
        _ => files,
    };
    let mut versions = Vec::new();
    for file in files {
        let [resource] = file.resources.as_slice() else {
            return Err(unavailable());
        };
        if !file.ok || !matches!(file.tool.as_str(), "fs.read" | "fs.write") {
            return Err(unavailable());
        }
        versions.push((
            resource.path.clone(),
            resource.revision.as_deref().ok_or_else(unavailable)?,
        ));
    }
    let checks = crate::execution::check_resource_revisions_until(
        services.resource_version_oracle().ok_or_else(unavailable)?,
        versions.iter().map(|(path, _)| path.clone()).collect(),
        Instant::now() + super::super::revalidation::REVALIDATION_TIMEOUT,
    )
    .await;
    if versions
        .iter()
        .any(|(path, expected)| !matches!(checks.get(path),Some(Ok(Some(v))) if v==expected))
    {
        return Err(unavailable());
    }
    Ok(())
}
