//! Recompute a concise parent view at real decision boundaries. A prior
//! answer is historical. The Actor still owns orchestration and closeout.
use super::super::outcomes::MethodSignal;
use super::*;
use crate::execution::{ResourceFact, ResourceFactKind};
use agent_contracts::{
    InputKind, ResourceFreshness, TaskAnchorView, TaskProgressView, TurnFrameStep,
};
use serde::Serialize;

#[derive(Debug, Default, Serialize, PartialEq, Eq)]
struct Pages {
    whole: usize,
    excerpt_only: usize,
    outside: usize,
    unconfirmed: usize,
}

fn pages(known: &[ResourceFact], shown: &[FileBodyWindow]) -> Pages {
    let mut out = Pages::default();
    for f in known
        .iter()
        .filter(|f| f.kind == ResourceFactKind::FileBody)
    {
        if f.freshness != ResourceFreshness::Fresh {
            out.unconfirmed += 1;
            continue;
        }
        let mut matching = shown
            .iter()
            .filter(|w| w.complete && w.path == f.path && w.revision.as_ref() == Some(&f.digest));
        if matching.clone().any(|w| w.covers_file) {
            out.whole += 1;
        } else if matching.next().is_some() {
            out.excerpt_only += 1;
        } else {
            out.outside += 1;
        }
    }
    out
}

/// An oracle can confirm a new digest without ever delivering its
/// contents. Compare against the task's pre-turn facts on continuation.
fn changed_inputs<'a>(
    before: &[ResourceFact],
    now: &'a [ResourceFact],
    shown: &[FileBodyWindow],
) -> Vec<&'a str> {
    now.iter()
        .filter(|current| {
            current.kind == ResourceFactKind::FileBody
                && current.freshness == ResourceFreshness::Fresh
                && !current.digest.is_empty()
                && before.iter().any(|old| {
                    old.kind == ResourceFactKind::FileBody
                        && old.path == current.path
                        && !old.digest.is_empty()
                        && old.digest != current.digest
                })
                && !shown.iter().any(|w| {
                    w.complete
                        && w.covers_file
                        && w.path == current.path
                        && w.revision.as_ref() == Some(&current.digest)
                })
        })
        .map(|f| f.path.as_str())
        .collect()
}

#[derive(Debug, Default)]
struct Risks {
    stale_hint: bool,
    check_due: bool,
    cases: usize,
    validation: usize,
    open: usize,
    changed: usize,
    partial_child: bool,
    prior_reply: bool,
}

impl Risks {
    fn advice(&self, phase: &str, room: Option<usize>) -> (&'static str, &'static str) {
        if room.is_none() {
            return (
                "budget_unconfirmed",
                "Preserve the answer. Do not assume room for optional work or repeat an uncertain operation.",
            );
        }
        if room == Some(0) {
            return (
                "preserve_reply",
                "Use the available evidence and state unresolved checks or changed inputs. Avoid new work or delegation.",
            );
        }
        if self.check_due || self.cases > 0 || self.validation > 0 {
            return (
                "verify_gap",
                "Separate current checks from earlier runs. Resolve decisive gaps when authorized and affordable, or report them.",
            );
        }
        if self.stale_hint {
            return (
                "reassess_next",
                "Check the retained next action against the current directive and evidence. An old hint does not require another action.",
            );
        }
        if self.partial_child {
            return (
                "child_gap",
                "The child left gaps. Compare the visible parent originals and checked quotes. Investigate only unresolved gaps or state them.",
            );
        }
        if self.changed > 0 {
            return (
                "recheck_version",
                "A prior read changed or its version is unconfirmed. Check the current original only if it matters. Otherwise explain the limit.",
            );
        }
        if self.open > 0 {
            return (
                "open_work",
                "Reconcile open work with actual results. Answer supported parts and identify remaining work.",
            );
        }
        if phase == "recheck" {
            return (
                "answer_or_check",
                "Check the request against what is now visible. Answer if supported. Follow only a decisive gap.",
            );
        }
        if phase == "review" {
            return (
                "check_draft",
                "Compare the draft with the current goal and visible evidence. Finish if supported. A reply alone does not close the task.",
            );
        }
        if phase == "handoff" {
            return (
                "compare_child",
                "Check the conclusion against the cited observations. Coverage alone cannot validate an interpretation.",
            );
        }
        if self.prior_reply {
            return (
                "reassess_goal",
                "An earlier reply exists. Check what still matters before repeating work. Use current evidence and avoid replaying effects.",
            );
        }
        (
            "choose_next",
            "Identify the decisive missing fact. Check it if needed or answer now if supported. Historical clues alone cannot confirm a result.",
        )
    }
}

fn exact_draft(turn: &ActiveTurn, input: &ModelInput) -> bool {
    matches!((turn.turn_frame.steps.last(),input.turn_frame.steps.last()),
        (Some(TurnFrameStep::AssistantToolCalls{calls,content,..}),
         Some(TurnFrameStep::AssistantToolCalls{calls:sent,content:draft,..}))
            if calls.is_empty()&&sent.is_empty()&&!content.trim().is_empty()&&draft==content)
}

impl RuntimeActor {
    pub(in crate::actor) fn investigation_status(
        &self,
        input: &ModelInput,
        visible: &[FileBodyWindow],
        anchor: Option<&TaskAnchorView>,
        progress: Option<&TaskProgressView>,
        handoff: Option<(&[agent_contracts::GuideRange], Option<bool>)>,
        method: Option<&MethodSignal>,
    ) -> Option<ModelMessage> {
        if !self.services.deliberate_guides()
            || self.state.recovery_required
            || !self.autonomous_enabled()
            || self.state.autonomous_require_verified_completion
            || self.checkpoint_store().is_none()
        {
            return None;
        }
        let owner = self.state.task_id?;
        let task = self.state.tasks.get(owner)?;
        let turn = self.state.turn.as_ref()?;
        let rev = turn.execution.directive_revision;
        let applied = turn.applied_input.as_ref()?;
        let anchor = anchor?;
        if turn.turn_frame.user_message != input.turn_frame.user_message
            || turn.project_recall.directive_revision != Some(rev)
            || task.anchor.revision != anchor.revision
            || task.anchor.completion_policy
                != crate::task::TaskCompletionPolicy::OperatorClosureOnly
        {
            return None;
        }
        let resume = applied.kind == InputKind::TaskContinuation
            && task.current_directive.as_ref().is_some_and(|d| {
                d.input.input_id.is_some() && d.input.input_id == applied.causal_parent
            });
        let opening = turn.turn_frame.steps.len() == turn.project_recall.lesson_start;
        let active = method.or_else(|| turn.received_method(owner));
        let principle = active.and_then(|s| s.exposure.as_ref()?.related.as_deref()?.generalized);
        let c = anchor.continuation.as_deref();
        let retained_work = resume
            || principle.is_some()
            || !anchor.open_loops.is_empty()
            || c.is_some_and(|v| v.next_action_needs_review);
        let handed = handoff.is_some();
        let partial_child = handoff.is_some_and(|(quotes, complete)| {
            complete == Some(false)
                || turn.research.parent_targets().is_none_or(|(goal, _)| {
                    goal.targets.is_empty() || goal.targets.iter().any(|t| !quotes.contains(t))
                })
        });
        let reviewing = turn.autonomous_review_pending;
        let selected = self.mixed_read_view() && turn.view_usage.selection_revision == Some(rev);
        let got_handoff = turn.research.handoff_received(rev);
        let first_check = resume
            && turn.view_usage.pressure.consumed_steps() == turn.project_recall.lesson_start
            && matches!(turn.turn_frame.steps.last(),
                Some(TurnFrameStep::ToolResult {output,facts:Some(_),..})
                    if output.ok && matches!(output.tool_name.as_str(),"fs.read"|"verify.run"));
        let phase = if reviewing {
            if !(retained_work || selected || handed || got_handoff) || !exact_draft(turn, input) {
                return None;
            }
            "review"
        } else if opening && retained_work {
            if resume { "resume" } else { "start" }
        } else if handed && !got_handoff {
            "handoff"
        } else if first_check {
            "recheck"
        } else {
            return None;
        };
        let p = pages(&turn.execution.checked_files, visible);
        let changed = if resume && task.resume.directive_revision == rev {
            changed_inputs(
                &task.resume.checked_files,
                &turn.execution.checked_files,
                visible,
            )
        } else {
            Vec::new()
        };
        let risks = Risks {
            stale_hint: c.is_some_and(|v| v.next_action_needs_review),
            check_due: c.is_some_and(|v| v.verification_due)
                || self.round_snapshot().is_some_and(|v| v.verification.due),
            cases: c.map_or(0, |v| {
                v.comparison_failures
                    .len()
                    .saturating_add(v.additional_comparison_cases)
            }),
            validation: progress
                .and_then(|v| v.autonomous_execution.as_deref())
                .map_or(0, |a| a.validation_gaps),
            open: anchor.open_loops.len(),
            changed: p.unconfirmed + changed.len(),
            partial_child,
            prior_reply: resume
                && self.services.committed_reply_history
                && task
                    .current_directive
                    .as_ref()
                    .is_some_and(|d| d.committed_reply.is_some()),
        };
        let local = self
            .decision_round_limit()
            .saturating_sub(self.research_decisions_used());
        let allocation = room(
            local,
            self.services.model_transport().cumulative_budget_feedback(),
        );
        let before_reply = allocation.as_ref().map(|r| {
            if input.tool_schemas.is_empty() {
                0
            } else {
                r.actions
                    .saturating_sub(self.parent_reserve().saturating_sub(1))
            }
        });
        let (choice, hint) = risks.advice(phase, before_reply);
        let mut data = json!({"phase":phase,"choice":choice,"optional":hint,
            "budget_basis":allocation.as_ref().map_or("unconfirmed",|r|r.basis),
            "file_reads":p});
        if let Some(n) = before_reply {
            data["tool_rounds_before_reply_at_most"] = json!(n);
        }
        if risks.prior_reply {
            data["prior_reply"] = json!("committed");
        }
        if risks.stale_hint {
            data["next_action_needs_review"] = json!(true);
        }
        if risks.check_due {
            data["verification_due"] = json!(true);
        }
        if risks.open > 0 {
            data["open_loops"] = json!(risks.open);
        }
        if risks.cases > 0 {
            data["comparison_gaps"] = json!(risks.cases);
        }
        if risks.validation > 0 {
            data["validation_gaps"] = json!(risks.validation);
        }
        if let Some(guard) = principle {
            data["unless"] = json!(guard.unless);
        }
        if let Some((quotes, complete)) = handoff {
            data["visible_child_excerpts"] = json!(quotes.len());
            data["child_report"] = json!(match complete {
                Some(false) => "incomplete",
                Some(true) => "claims_present",
                None => "collection_only",
            });
            if partial_child {
                data["child_gap"] = json!(true);
            }
            if let Some((goal, coverage)) = turn.research.parent_targets() {
                let missing = coverage.missing_for_parent(&goal, quotes, visible, |path| {
                    turn.execution
                        .fact_for(path)
                        .filter(|f| f.freshness == ResourceFreshness::Fresh)
                        .map(|f| f.digest.clone())
                });
                if !missing.is_empty() {
                    data["uncovered_ranges"] = json!(missing.len());
                }
            }
        }
        if !changed.is_empty() {
            data["changed_without_full_body"] = json!(changed.len());
            if before_reply.is_some_and(|n| n > 0)
                && input.tool_schemas.iter().any(|s| {
                    s.name == "fs.read"
                        && s.risk == ToolRisk::ReadOnly
                        && s.input_schema["properties"]["path"]["type"] == "string"
                })
            {
                let choices = changed
                    .into_iter()
                    .filter(|p| super::super::startup::plain_path(p))
                    .take(3)
                    .map(|path| json!({"path":path}))
                    .collect::<Vec<_>>();
                if !choices.is_empty() {
                    data["if_relevant"] = json!({"tool":self.services.model_transport().model_tool_name("fs.read"),"choose":choices});
                }
            }
        }
        if data.to_string().len() > 640 {
            data.as_object_mut()?.remove("if_relevant");
        }
        let body = data.to_string();
        if body.len() > 640 {
            return None;
        }
        let mut msg = ModelMessage::user(body);
        msg.name = Some("investigation_status".into());
        Some(msg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guide_investigation_status_counts_only_visible_exact_versions() {
        let fact = |path: &str, kind, freshness| ResourceFact {
            path: path.into(),
            digest: "current".into(),
            turn: 2,
            provenance: Default::default(),
            kind,
            freshness,
        };
        let body = |path: &str, rev: &str, whole: bool, complete: bool| FileBodyWindow {
            path: path.into(),
            revision: Some(rev.into()),
            start_line: Some(1),
            end_line: Some(4),
            covers_file: whole,
            complete,
        };
        let files = [
            fact("one", ResourceFactKind::FileBody, ResourceFreshness::Fresh),
            fact("two", ResourceFactKind::FileBody, ResourceFreshness::Fresh),
            fact(
                "three",
                ResourceFactKind::FileBody,
                ResourceFreshness::Fresh,
            ),
            fact(
                "four",
                ResourceFactKind::FileBody,
                ResourceFreshness::Missing,
            ),
            fact(
                "five",
                ResourceFactKind::FileBody,
                ResourceFreshness::NeedsRevalidation,
            ),
            fact("six", ResourceFactKind::Metadata, ResourceFreshness::Fresh),
            fact(
                "dir",
                ResourceFactKind::DirectoryListing,
                ResourceFreshness::Fresh,
            ),
        ];
        let windows = [
            body("one", "current", false, true),
            body("one", "current", true, true),
            body("two", "current", false, true),
            body("two", "old", true, true),
            body("three", "current", true, false),
            body("three", "old", true, true),
            body("four", "current", true, true),
            body("five", "current", true, true),
            body("six", "current", true, true),
        ];
        assert_eq!(
            pages(&files, &windows),
            Pages {
                whole: 1,
                excerpt_only: 1,
                outside: 1,
                unconfirmed: 2
            }
        );
    }

    #[test]
    fn guide_investigation_status_distinguishes_confirmed_digests_from_delivered_bodies() {
        let old = ResourceFact {
            path: "spec".into(),
            digest: "old".into(),
            kind: ResourceFactKind::FileBody,
            provenance: Default::default(),
            freshness: ResourceFreshness::NeedsRevalidation,
            turn: 1,
        };
        let now = ResourceFact {
            digest: "new".into(),
            freshness: ResourceFreshness::Fresh,
            ..old.clone()
        };
        let mut w = FileBodyWindow {
            path: "spec".into(),
            revision: Some("new".into()),
            start_line: Some(1),
            end_line: Some(3),
            covers_file: false,
            complete: true,
        };
        let earlier = std::slice::from_ref(&old);
        let current = std::slice::from_ref(&now);
        assert_eq!(changed_inputs(earlier, current, &[]), ["spec"]);
        assert_eq!(
            changed_inputs(earlier, current, std::slice::from_ref(&w)),
            ["spec"]
        );
        w.covers_file = true;
        assert!(changed_inputs(earlier, current, std::slice::from_ref(&w)).is_empty());
        w.revision = Some("old".into());
        assert_eq!(changed_inputs(earlier, current, &[w]), ["spec"]);
        assert!(changed_inputs(current, current, &[]).is_empty());
    }

    #[test]
    fn guide_investigation_status_does_not_assume_headroom_or_close_an_open_question() {
        let mut state = Risks {
            prior_reply: true,
            ..Default::default()
        };
        assert_eq!(state.advice("resume", None).0, "budget_unconfirmed");
        assert_eq!(state.advice("resume", Some(0)).0, "preserve_reply");
        assert_eq!(state.advice("resume", Some(3)).0, "reassess_goal");
        state.partial_child = true;
        assert_eq!(state.advice("handoff", Some(2)).0, "child_gap");
        state.stale_hint = true;
        assert_eq!(state.advice("resume", Some(4)).0, "reassess_next");
        state.validation = 1;
        assert_eq!(state.advice("review", Some(3)).0, "verify_gap");
        assert_eq!(
            Risks {
                open: 2,
                ..Default::default()
            }
            .advice("review", Some(3))
            .0,
            "open_work"
        );
    }
}
