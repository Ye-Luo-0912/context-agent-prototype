//! A single optional evidence selection. No child tool surface or second
//! scheduler: a validated selection becomes a normal, separately admitted
//! read in this turn. Neither pending reads nor choices survive cancellation.
use super::*;
use agent_contracts::{CounterexampleRequest, MAX_COUNTEREXAMPLE_PATHS, ToolRisk};

pub(super) enum Exploration {
    Selecting(Arc<CounterexampleObservation>),
    Reading {
        seed: Arc<CounterexampleObservation>,
        id: String,
        expected: CounterexampleRequest,
    },
    Reporting,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    inspect: Vec<String>,
}

fn selected(seed: &CounterexampleRequest, reply: &str) -> Option<CounterexampleRequest> {
    let choice: Selection = serde_json::from_str(reply).ok()?;
    if choice.inspect.len() + seed.paths.len() > MAX_COUNTEREXAMPLE_PATHS
        || !choice.inspect.iter().all(|p| seed.candidates.contains(p))
    {
        return None;
    }
    let request = CounterexampleRequest {
        claim: seed.claim.clone(),
        paths: choice.inspect,
        candidates: Vec::new(),
    };
    request.validate().ok()?;
    Some(request)
}

fn offered(turn: &ActiveTurn) -> bool {
    turn.tool_surface.as_ref().is_some_and(|surface| {
        surface.specs.iter().any(|spec| {
            spec.name == COUNTEREXAMPLE_TOOL
                && spec.risk == ToolRisk::ReadOnly
                && spec.input_schema["properties"].get("candidates").is_some()
        })
    })
}

pub(super) fn begin(
    turn: &mut ActiveTurn,
    call: &str,
    seed: Arc<CounterexampleObservation>,
) -> Result<(), &'static str> {
    let mut matching = turn
        .turn_frame
        .steps
        .iter()
        .filter_map(|step| match step {
            TurnFrameStep::AssistantToolCalls { calls, .. } => Some(calls.iter()),
            _ => None,
        })
        .flatten()
        .filter(|c| c.id == call);
    if !offered(turn)
        || seed.sources.len() != seed.request.paths.len()
        || matching.next().is_none_or(|c| {
            c.name != COUNTEREXAMPLE_TOOL
                || serde_json::from_value::<CounterexampleRequest>(c.arguments.clone())
                    .ok()
                    .as_ref()
                    != Some(&seed.request)
        })
        || matching.next().is_some()
    {
        return Err("independent selection needs an exact request and complete starting files");
    }
    turn.evidence_review.exploration = Some(Exploration::Selecting(seed));
    Ok(())
}

impl RuntimeActor {
    /// True means the reply was a selection (including an invalid one)
    /// and must never also be handled as a report.
    pub(super) async fn select_review_files(
        &mut self,
        operation: OperationId,
        reply: &str,
    ) -> bool {
        let Some(turn) = self.state.turn.as_ref() else {
            return false;
        };
        let Some((id, basis)) = &turn.evidence_review.started else {
            return false;
        };
        let Some(Exploration::Selecting(seed)) = &turn.evidence_review.exploration else {
            return false;
        };
        if operation != *id
            || !serde_json::from_str::<serde_json::Value>(reply)
                .is_ok_and(|v| v.get("inspect").is_some())
        {
            return false;
        }
        let seed = seed.clone();
        let request = selected(&seed.request, reply);
        let current = request.is_some()
            && offered(turn)
            && turn.execution.directive_revision == basis.directive_revision
            && turn.pending_tools.is_empty()
            && !self.state.recovery_required
            && self.snapshots_current(&seed.sources).await;
        let Some(turn) = self.state.turn.as_mut() else {
            return true;
        };
        let Some(expected) = request.filter(|_| current) else {
            turn.evidence_review.file_review_notice =
                Some("Independent selection unconfirmed. No further files were requested.".into());
            return true;
        };
        let id = format!("review-{}", OperationId::new());
        let call = ToolCall {
            id: id.clone(),
            name: COUNTEREXAMPLE_TOOL.into(),
            arguments: serde_json::json!(expected),
        };
        turn.evidence_review.exploration = Some(Exploration::Reading { seed, id, expected });
        turn.action_batch = Some(TurnActionBatch::new(turn.model_round, 1));
        turn.turn_frame.push_model_response(
            "Independent reviewer requested additional evidence.".into(),
            vec![call.clone()],
            None,
        );
        turn.pending_tools.push_back(call);
        true
    }
}

pub(super) fn receive(
    turn: &mut ActiveTurn,
    call: &str,
    observed: CounterexampleObservation,
) -> Result<(), &'static str> {
    let review = &mut turn.evidence_review;
    let Some(Exploration::Reading { seed, id, expected }) = &review.exploration else {
        return Err("no pending evidence selection");
    };
    let (_, basis) = review.started.as_ref().ok_or("reviewer unavailable")?;
    if call != id
        || observed.request != *expected
        || observed.sources.len() != expected.paths.len()
        || basis.directive_revision != turn.execution.directive_revision
    {
        return Err("selected evidence unavailable or changed");
    }
    let mut combined = (**seed).clone();
    combined.request.candidates.clear();
    combined.request.paths.extend(observed.request.paths);
    combined.sources.extend(observed.sources);
    combined.validate().map_err(|_| "invalid combined scope")?;
    review.requested_counterexample = Some((
        basis.call_id.clone(),
        basis.directive_revision,
        Arc::new(combined),
    ));
    review.exploration = Some(Exploration::Reporting);
    review.started = None;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_exact_subset_with_no_other_fields() {
        let seed: CounterexampleRequest = serde_json::from_value(serde_json::json!({
            "claim":"ready", "paths":["report","policy"], "candidates":["a","b","c"]
        }))
        .unwrap();
        let choice = selected(&seed, r#"{"inspect":["c","b"]}"#).unwrap();
        assert_eq!(choice.paths, ["c", "b"]);
        assert!(choice.candidates.is_empty());
        for invalid in [
            r#"{"inspect":[]}"#,
            r#"{"inspect":["a","b","c"]}"#,
            r#"{"inspect":["a","a"]}"#,
            r#"{"inspect":["../a"]}"#,
            r#"{"inspect":["report"]}"#,
            r#"{"inspect":["a"],"result":"none"}"#,
            r#"{"inspect":["b"],"inspect":["a"]}"#,
        ] {
            assert!(selected(&seed, invalid).is_none());
        }
    }
}
