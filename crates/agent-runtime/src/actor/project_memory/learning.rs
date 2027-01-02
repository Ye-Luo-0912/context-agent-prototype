//! Source-linked proposals and conditional comparisons. Analysis is
//! request-local. Only an actually consumed parent can acknowledge a
//! comparison or accept a candidate through the normal task note path.
use super::calculation::{self, Inputs, Recall};
use super::source_rule::{self, Pages, Trace};
use super::*;
use crate::actor::evidence_review::unique_file_review_source;
use crate::execution::body_cache::compact_whole_read;
use crate::execution::task_notes::observations::{Comparison, Key, Observation, Summary};
use crate::research::findings::Findings;
use agent_contracts::{
    FileBodyWindow, NoteReplyDependency, ResourceFreshness, TaskNoteAttention, TaskNotePlan,
    TaskNoteRequest,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const MAX_STEPS: usize = 96;
const MAX_CARD_BYTES: usize = 1536;

pub(super) fn message(name: &str, body: Value) -> Option<ModelMessage> {
    let text = body.to_string();
    if text.len() > MAX_CARD_BYTES {
        return None;
    }
    let mut msg = ModelMessage::user(text);
    msg.name = Some(name.into());
    Some(msg)
}

pub(in crate::actor) struct Candidate {
    pub(super) consulted: Vec<Key>,
    replacement: Option<Box<super::guide::renew::Renewal>>,
    corrected: bool,
    allow_wider_plan: bool,
    token: String,
    revision: u64,
    source: &'static str,
    kind: TaskNoteRequest,
}

impl Candidate {
    fn new(turn: &ActiveTurn, source: &'static str, kind: TaskNoteRequest) -> Option<Self> {
        kind.validate().ok()?;
        Some(Self {
            consulted: Vec::new(),
            replacement: None,
            corrected: false,
            allow_wider_plan: false,
            token: ContentDigest::sha256_bytes(OperationId::new().to_string().as_bytes())
                .to_string()[..32]
                .into(),
            revision: turn.execution.directive_revision,
            source,
            kind,
        })
    }

    fn from_trace(turn: &ActiveTurn, trace: &Trace, values: &Inputs) -> Option<Self> {
        let plan = trace.candidate(&values.input_unit, &values.output_unit)?;
        let text = format!(
            "{} in {} converts {} to {}. Check the entry path, units and boundary cases before reuse.",
            trace.function, trace.entry, values.input_unit, values.output_unit
        );
        Self::new(
            turn,
            "observed_integer_pipeline",
            TaskNoteRequest::Plan {
                id: "example".into(),
                expected_revision: 0,
                attention: None,
                text,
                evidence_paths: trace.paths.clone(),
                plan: Box::new(plan),
            },
        )
    }

    fn from_child(turn: &ActiveTurn, findings: &Findings) -> Option<Self> {
        let lesson = findings.lesson.as_ref()?;
        Self::new(
            turn,
            "child_suggestion",
            lesson.decision(
                "example".into(),
                findings.whole.keys().cloned().collect(),
                None,
            ),
        )
    }

    pub(in crate::actor) fn message(
        &self,
        specs: &[ToolSpec],
        services: &RuntimeServices,
    ) -> Option<ModelMessage> {
        let mut proposal = serde_json::to_value(&self.kind).ok()?;
        proposal.as_object_mut()?.remove("id");
        if proposal["plan"]["kind"] == "guide" {
            proposal.as_object_mut()?.remove("evidence_paths");
            let with_reply = specs
                .iter()
                .any(super::super::task_notes::offers_guide_reply);
            if self.replacement.is_some() || with_reply {
                if with_reply {
                    // The proposal is a preview. Show exactly one operation
                    // to copy, with its id, rather than two conflicting ops.
                    proposal.as_object_mut()?.remove("op");
                    proposal.as_object_mut()?.remove("expected_revision");
                }
                let mut body = json!({
                    "source":self.source,"proposal":proposal,"candidate":self.token,
                    "optional": match (self.replacement.is_some(), with_reply) {
                        (true, true) => "Check the lines. To save locally, copy retain including id. Omit kind. Add reply for answer review or plan to edit lines in path order. Skip if unhelpful. Sharing needs approval.",
                        (false, true) => "Skip or copy retain as the entire arguments now for a local save. Add reply for ordinary answer review. Sharing needs approval.",
                        _ => "Check the originals, especially imports. Skip or use retain alone now with a new id. To change lines include a plan with the same paths in order. Task only. Sharing needs separate approval."
                    }
                });
                if self.allow_wider_plan && with_reply {
                    body["optional"] = json!(
                        "Check these locations against the current originals. Skip or copy retain for a local guide. To widen, add plan with the same paths in order and keep all proposed lines. Add reply for review. Sharing needs approval."
                    );
                }
                if self.corrected {
                    body["correction"] = json!(
                        "Nothing was saved. Copy the new retain object including op, id and candidate. Omit kind. Call alone or skip. Assessment rates an existing guide."
                    );
                }
                if specs
                    .iter()
                    .any(super::super::task_notes::verified::offered)
                {
                    let mut ready = body.clone();
                    ready["retain_tool"] =
                        json!(services.model_transport().model_tool_name("task.notes"));
                    ready["retain"] = json!({"op":"retain","id":format!("guide_{}", &self.token[..12]),"candidate":self.token});
                    if ready.to_string().len() <= MAX_CARD_BYTES {
                        body = ready;
                    } else if self.corrected {
                        return None;
                    } else if with_reply {
                        body["optional"] = json!(
                            "Skip or call retain alone with this candidate and a new id. Add reply for answer review. Local only."
                        );
                    }
                }
                return message("lesson_candidate", body);
            }
            let switch = specs.iter().any(|s| {
                s.name == agent_contracts::CONTEXT_MANAGE
                    && s.input_schema["properties"].get("ranges").is_some()
            });
            return message(
                "lesson_candidate",
                json!({
                    "source":self.source,"proposal":proposal,"candidate":self.token,
                    "optional":if switch {
                        "Skip if done. To view these lines together without rereading, context.manage view accepts plan.ranges as ranges. To save locally, use task.notes retain alone now with candidate and new id, or edit the plan. Sharing requires approval."
                    }else{
                        "Skip if done. No reread needed. To save these locations locally, use task.notes retain alone now with candidate and new id, or edit the plan. Sharing requires approval."
                    }
                }),
            );
        }
        message(
            "lesson_candidate",
            json!({
                "source":self.source,
                "proposal":proposal,"candidate":self.token,
                "optional":"Temporary proposal only. Check the assumptions. To keep it, call task.notes retain alone now with candidate and a new id. Edit via the proposed operation or skip. Local only, no automatic publication."
            }),
        )
    }

    fn request(&self, id: String, attention: Option<TaskNoteAttention>) -> Option<TaskNoteRequest> {
        let mut kind = self.kind.clone();
        match &mut kind {
            TaskNoteRequest::Plan {
                id: target,
                attention: mode,
                ..
            }
            | TaskNoteRequest::Decision {
                id: target,
                attention: mode,
                ..
            } => {
                *target = id;
                *mode = attention;
            }
            _ => return None,
        }
        kind.validate().ok()?;
        Some(kind)
    }
}

pub(in crate::actor) struct Staged {
    review_pair: Option<Box<super::reconciliation::Offer>>,
    renewal: Option<Box<super::guide::renew::Renewal>>,
    resets: Vec<(String, Key)>,
    guide: Option<Box<super::guide::usage::Step>>,
    operation: OperationId,
    revision: u64,
    observation: Option<Observation>,
    candidate: Option<Candidate>,
    consumed: Option<usize>,
    lookup_step: Option<usize>,
}

#[derive(Default)]
pub(in crate::actor) struct Advice {
    review_pair: Option<Box<super::reconciliation::Offer>>,
    renewal: Option<Box<super::guide::renew::Renewal>>,
    resets: Vec<(String, Key)>,
    pub(super) guide: Option<Box<super::guide::usage::Step>>,
    pub(in crate::actor) review: Option<ModelMessage>,
    pub(in crate::actor) candidate: Option<Candidate>,
    pub(in crate::actor) dependency: Option<NoteReplyDependency>,
    pub(in crate::actor) source_windows: Vec<FileBodyWindow>,
    observation: Option<Observation>,
    lookup_step: Option<usize>,
}

impl Advice {
    pub(in crate::actor) fn take_alternative(&mut self) -> Option<ModelMessage> {
        self.guide.as_mut()?.alternative.take()
    }

    pub(in crate::actor) fn included_alternative(&mut self, bytes: usize) {
        if let Some(step) = self.guide.as_mut() {
            step.prompted = true;
            step.hint_bytes = step.hint_bytes.saturating_add(bytes as u32);
        }
    }
}

impl ActiveTurn {
    // Rebuild once after a rejected useful vote or a side-effect-free
    // retain missing its id. Never reuse a rejected draft or reinterpret
    // an explicit defer, retirement or skip.
    fn misdirected_renewal(&self, input: &ModelInput) -> Option<(&Candidate, usize)> {
        let slot = self.project_recall.staged.as_ref()?;
        let old = slot.candidate.as_ref()?;
        let at = slot.consumed?;
        if old.corrected
            || old.replacement.is_none()
            || slot.revision != self.execution.directive_revision
            || old.revision != slot.revision
        {
            return None;
        }
        let [
            TurnFrameStep::AssistantToolCalls { calls, .. },
            result @ TurnFrameStep::ToolResult { output, .. },
        ] = self.turn_frame.steps.get(at..)?
        else {
            return None;
        };
        let [call] = calls.as_slice() else {
            return None;
        };
        let [
            ..,
            TurnFrameStep::AssistantToolCalls { calls: sent, .. },
            TurnFrameStep::ToolResult { output: shown, .. },
        ] = input.turn_frame.steps.as_slice()
        else {
            return None;
        };
        let [projected] = sent.as_slice() else {
            return None;
        };
        if call.name != "task.notes"
            || call.id.is_empty()
            || call.name != projected.name
            || projected.id != call.id
            || output.ok
            || output.call_id != call.id
            || output.tool_name != call.name
            || shown.ok
            || shown.call_id != call.id
            || shown.tool_name != call.name
            || shown.model_content != output.model_content
        {
            return None;
        }
        if call.arguments["op"] == "retain" {
            let args = call.arguments.as_object()?;
            // A misplaced finding kind can accompany a missing id. Only
            // refresh the offer after a confirmed rejection. Never carry
            // the kind or any rejected reply into a new operation.
            let mut expected = json!({"op":"retain","candidate":old.token});
            if let Some(kind) = args.get("kind") {
                if kind != "finding" {
                    return None;
                }
                expected["kind"] = kind.clone();
            }
            if call.arguments["candidate"] == old.token
                && args
                    .keys()
                    .all(|k| matches!(k.as_str(), "op" | "candidate" | "reply" | "kind"))
                && args.get("reply").is_none_or(Value::is_string)
                && projected.arguments == expected
                && super::refusals::invalid_note_arguments(result, call)
            {
                return Some((old, at));
            }
            return None;
        }
        if output.metadata["refused"] != "task_note_binding" || sent != calls {
            return None;
        }
        let TaskNoteRequest::AssessGuide {
            candidate,
            verdict: agent_contracts::GuideVerdict::Useful,
        } = TaskNoteRequest::from_tool_arguments(&call.arguments).ok()?
        else {
            return None;
        };
        (candidate == old.token).then_some((old, at))
    }

    pub(super) fn requested_reset(&self, candidate: &str) -> Option<Key> {
        let s = self.project_recall.staged.as_ref()?;
        if s.revision != self.execution.directive_revision
            || !matches!(self.turn_frame.steps.get(s.consumed?..),Some([TurnFrameStep::AssistantToolCalls{calls,..}]) if calls.len()==1)
        {
            return None;
        }
        s.resets
            .iter()
            .find(|(id, _)| id == candidate)
            .map(|(_, key)| *key)
    }
    pub(in crate::actor) fn proposal_basis(
        &self,
    ) -> (Vec<Key>, Option<Box<super::guide::renew::Renewal>>) {
        self.project_recall
            .staged
            .as_ref()
            .and_then(|s| s.candidate.as_ref())
            .map(|c| (c.consulted.clone(), c.replacement.clone()))
            .unwrap_or_default()
    }
    pub(in crate::actor) fn stage_learning(
        &mut self,
        op: OperationId,
        advice: Advice,
        input: &ModelInput,
        shown: bool,
        offered: bool,
    ) {
        let guide = advice.guide.and_then(|mut g| {
            if !shown {
                g.hint_bytes = 0;
            }
            (!g.first || shown).then_some(g)
        });
        self.project_recall.staged = (shown || offered || guide.is_some()).then(|| {
            Box::new(Staged {
                review_pair: advice.review_pair.filter(|p| {
                    shown
                        && input.current_state_frame.iter().any(|m| {
                            m.name.as_deref() == Some("publication_review")
                                && ContentDigest::sha256_bytes(m.content.as_bytes()) == p.digest
                        })
                }),
                renewal: advice.renewal.filter(|_| shown),
                resets: if shown { advice.resets } else { Vec::new() },
                guide,
                operation: op,
                revision: self.execution.directive_revision,
                observation: advice.observation.filter(|_| shown),
                candidate: advice.candidate.filter(|_| offered),
                consumed: None,
                lookup_step: advice.lookup_step.filter(|_| shown),
            })
        });
    }

    pub(in crate::actor) fn consume_learning(&mut self, op: OperationId) {
        self.consume_controls(op);
        self.consume_recall(op);
        self.research
            .consume_excerpts(op, self.execution.directive_revision);
        self.consume_guide_reads(op);
        self.consume_route(op);
        let recall = &mut self.project_recall;
        recall.assessment_offer = None;
        let Some(staged) = recall.staged.as_mut() else {
            return;
        };
        if staged.operation != op
            || staged.revision != self.execution.directive_revision
            || staged.consumed.is_some()
        {
            return;
        }
        staged.consumed = Some(self.turn_frame.steps.len());
        if let Some(renewal) = staged.renewal.take() {
            recall.renewal = Some(renewal);
        }
        if staged.candidate.is_some() {
            recall.lesson_seen = true;
        }
        if let Some(obs) = staged.observation.take() {
            self.execution.task_notes.rule_history.record(obs);
            recall.reviewed_lookup = staged.lookup_step;
        }
        if let Some(step) = staged.guide.take() {
            step.consume(self);
        }
    }

    pub(in crate::actor) fn reviewed_pair(
        &self,
        token: &str,
        paths: &[String],
    ) -> Option<Box<super::reconciliation::Pair>> {
        let staged = self.project_recall.staged.as_ref()?;
        let pair = staged.review_pair.as_ref()?;
        if token != pair.token
            || !pair.pair.same_paths(paths)
            || self.execution.directive_revision != staged.revision
            || self.project_recall.directive_revision != Some(staged.revision)
            || !matches!(self.turn_frame.steps.get(staged.consumed?..),Some([TurnFrameStep::AssistantToolCalls{calls,..}])if calls.len()==1)
        {
            return None;
        }
        Some(Box::new(pair.pair.clone()))
    }

    pub(in crate::actor) fn retain_lesson(
        &self,
        request: &TaskNoteRequest,
    ) -> Option<TaskNoteRequest> {
        let TaskNoteRequest::Retain {
            id,
            candidate,
            plan: edited,
            attention,
            ..
        } = request
        else {
            return None;
        };
        let slot = self.project_recall.staged.as_ref()?;
        let offer = slot.candidate.as_ref()?;
        let [TurnFrameStep::AssistantToolCalls { calls, .. }] =
            self.turn_frame.steps.get(slot.consumed?..)?
        else {
            return None;
        };
        if !matches!(calls.as_slice(),[c]if c.name=="task.notes")
            || candidate != &offer.token
            || self.execution.directive_revision != offer.revision
            || slot.revision != offer.revision
            || !self
                .tool_surface
                .as_ref()?
                .specs
                .iter()
                .any(super::super::task_notes::verified::offered)
        {
            return None;
        }
        let mut request = offer.request(id.clone(), *attention)?;
        if let Some(edited) = edited {
            if offer.replacement.is_none() && !offer.allow_wider_plan {
                return None;
            }
            if !self
                .tool_surface
                .as_ref()?
                .specs
                .iter()
                .any(super::super::task_notes::inquiry::guide_offered)
            {
                return None;
            }
            let TaskNoteRequest::Plan { text, plan, .. } = &mut request else {
                return None;
            };
            let (TaskNotePlan::Guide { ranges: before }, TaskNotePlan::Guide { ranges: after }) =
                (plan.as_ref(), edited.as_ref())
            else {
                return None;
            };
            if offer.allow_wider_plan
                && (before.len() != after.len()
                    || !before.iter().zip(after).all(|(a, b)| {
                        a.path == b.path && b.start_line <= a.start_line && b.end_line >= a.end_line
                    }))
            {
                return None;
            }
            // Retain the original evidence paths, revision checks and fresh
            // candidate identity. Validation rejects additions and omissions.
            *plan = edited.clone();
            let symbol = super::guide::subject(&self.turn_frame.user_message)?;
            *text = format!(
                "Selected locations while investigating `{symbol}`. Recheck the current branch and its callers."
            );
            request.validate().ok()?;
        }
        Some(request)
    }
}

// Decode only original numbered pages which survived actual packing.
// Require unique call identities and an unchanged byte digest. A child read
// or a previous turn can never supply an observation for a local write.
pub(super) fn whole_pages(
    turn: &ActiveTurn,
    input: &ModelInput,
    visible: &[FileBodyWindow],
) -> Pages {
    let mut pages = BTreeMap::new();
    let mut seen = HashSet::new();
    let Some(steps) = turn
        .turn_frame
        .steps
        .get(turn.project_recall.lesson_start..)
    else {
        return pages;
    };
    if steps.len() > MAX_STEPS {
        return pages;
    }
    for step in steps.iter().rev() {
        let TurnFrameStep::ToolResult {
            output,
            facts: Some(facts),
            disposition: ToolResultDisposition::PersistObservation,
            ..
        } = step
        else {
            continue;
        };
        let Some(w) = super::super::evidence_review::admitted_file_window(output, facts) else {
            continue;
        };
        if !seen.insert(w.path.clone())
            || !w.covers_file
            || !visible.contains(&w)
            || output.artifact_ref.is_some()
            || !turn.execution.fact_for(&w.path).is_some_and(|f| {
                f.freshness == ResourceFreshness::Fresh && Some(&f.digest) == w.revision.as_ref()
            })
        {
            continue;
        }
        if unique_file_review_source(&turn.turn_frame, &output.call_id).is_none()
            || !unique_file_review_source(&input.turn_frame, &output.call_id)
                .is_some_and(|(sent, _)| sent.model_content == output.model_content)
        {
            continue;
        }
        if let Some(body) =
            compact_whole_read(&w, &output.model_content).filter(|s| s.len() <= 8192)
        {
            pages.insert(w.path, body);
        }
        if pages.len() > MAX_TASK_NOTE_SOURCES {
            break;
        }
    }
    pages
}

/// A language-independent way to leave a navigation aid. Only a single
/// identifier explicitly marked up in the directive can be proposed. Do
/// not infer meaning from the occurrence, or copy arbitrary source text.
fn locations(question: &str, pages: &Pages) -> Option<TaskNoteRequest> {
    let mut parts = question.split('`');
    parts.next()?;
    let name = parts.next()?;
    parts.next()?;
    if parts.next().is_some()
        || !(4..=48).contains(&name.len())
        || !name.as_bytes()[0].is_ascii_alphabetic()
        || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return None;
    }
    let mut files = Vec::new();
    let mut matches = Vec::new();
    for (path, body) in pages {
        let lines = body
            .lines()
            .enumerate()
            .filter(|(_, line)| {
                line.split(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .any(|word| word == name)
            })
            .take(3)
            .map(|(n, _)| (n + 1).to_string())
            .collect::<Vec<_>>();
        if !lines.is_empty() {
            if !path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_./-".contains(&b))
            {
                return None;
            }
            files.push(path.clone());
            matches.push(format!("{path}:{}", lines.join(",")));
        }
    }
    (files.len() >= 2).then(|| TaskNoteRequest::Decision {
        candidate: None,
        id: "example".into(),
        expected_revision: 0,
        attention: None,
        scope: TaskNoteScope::Sources,
        text: format!(
            "Selected lines for `{name}` including possible comments. {}",
            matches.join(" ")
        ),
        applies_when: "locating this spelling in the same file versions".into(),
        rejected: "inferring ownership or control flow from spelling alone".into(),
        evidence_paths: files,
    })
}

fn rows(trace: &Trace, values: &Inputs) -> Option<Value> {
    let plan = trace.plan(&values.input_unit, &values.output_unit);
    let results = values
        .cases
        .iter()
        .map(|(id, &(x, flag))| Some(json!([id, x, flag, plan.evaluate(x, flag)?])))
        .collect::<Option<Vec<_>>>()?;
    Some(json!(results))
}

fn counterexample(trace: &Trace, values: &Inputs, rule: &TaskNotePlan) -> Option<Value> {
    let direct = trace.plan(&values.input_unit, &values.output_unit);
    let TaskNotePlan::Rule { examples, .. } = rule else {
        return None;
    };
    let probes = values
        .cases
        .values()
        .map(|&(x, b)| ("current_input", x, b))
        .chain(
            examples
                .iter()
                .map(|e| ("published_example", e.input, e.flag)),
        )
        .chain(
            trace
                .probes()
                .into_iter()
                .map(|v| ("source_boundary", v, false)),
        );
    for (origin, x, flag) in probes {
        if let (Some(a), Some(b)) = (rule.evaluate(x, flag), direct.evaluate(x, flag))
            && a != b
        {
            return Some(
                json!({"origin":origin,"input":x,"flag":flag,"memory_value":a,"source_value":b}),
            );
        }
    }
    None
}

fn signature(values: &Inputs) -> ContentDigest {
    let set = values.cases.values().copied().collect::<BTreeSet<_>>();
    ContentDigest::sha256_bytes(json!(set).to_string().as_bytes())
}

pub(super) fn public_key(hit: &ProjectMemoryHit, dependency: &NoteReplyDependency) -> Option<Key> {
    let plan = hit.source_basis.as_ref()?.plan.as_deref()?;
    Some(Key {
        memory_id: hit.memory_id,
        revision: hit.note_revision,
        binding: plan.source_binding(hit.task_id, &hit.note_id, &dependency.files),
    })
}
fn compare(
    trace: Option<&Trace>,
    recall: &Recall,
    summary: &Summary,
    missing: &[&str],
) -> Option<(ModelMessage, Comparison)> {
    let values = &recall.inputs;
    let plan = recall.hit.source_basis.as_ref()?.plan.as_deref()?;
    let mut data = json!({
        "memory_id":recall.hit.memory_id,"revision":recall.hit.note_revision,
        "prior":summary,"units":[values.input_unit,values.output_unit],
        "guidance":"Evidence only. Check applicability, exceptions and units yourself. Prior presentations do not establish correctness."
    });
    let mut comparison = Comparison::Pending;
    match trace {
        None => {
            data["state"] = json!(if missing.is_empty() {
                "unsupported_source"
            } else {
                "need_originals"
            });
            data["missing_whole_pages"] = json!(missing);
        }
        Some(t) => {
            data["entry"] = json!([t.entry, t.function]);
            data["source_steps_at"] = json!(t.locations());
            if let Some(witness) = counterexample(t, values, plan) {
                data["state"] = json!("counterexample");
                data["conflict"] = witness;
                comparison = Comparison::Conflict;
            } else if !t.same_operations(plan) {
                data["state"] = json!("unconfirmed_operations");
            } else if !calculation::rounding_gaps(plan).is_empty() {
                data["state"] = json!("untested_rounding");
            } else if summary.prior_conflict {
                data["state"] = json!("prior_conflict");
            } else if let Some(result) = rows(t, values) {
                data["state"] = json!("corroborated_steps");
                data["source_cases"] = result;
                comparison = Comparison::Agrees(signature(values));
            } else {
                data["state"] = json!("unhandled_input");
            }
            if comparison == Comparison::Conflict
                && let Some(result) = rows(t, values)
            {
                data["source_cases"] = result;
            }
            if data.get("source_cases").is_some() {
                data["columns"] = json!(["case", "input", "flag", "source_if_applicable"]);
            }
        }
    }
    let review = message("rule_comparison", data)?;
    Some((review, comparison))
}

fn same_sources(pages: &Pages, expected: &[FileBodyWindow]) -> bool {
    pages.len() == expected.len()
        && expected.iter().all(|w| {
            pages.get(&w.path).is_some_and(|body| {
                w.revision.as_deref()
                    == Some(&ContentDigest::sha256_bytes(body.as_bytes()).to_string())
            })
        })
}

fn source_only(turn: &ActiveTurn, allow_navigation: bool) -> bool {
    let Some(steps) = turn
        .turn_frame
        .steps
        .get(turn.project_recall.lesson_start..)
    else {
        return false;
    };
    let steps = match steps {
        [
            rest @ ..,
            TurnFrameStep::AssistantToolCalls {
                calls,
                response_state: None,
                ..
            },
            TurnFrameStep::ToolResult {
                output,
                disposition: ToolResultDisposition::TransientNoPersist,
                ..
            },
        ] if allow_navigation
            && output.ok
            && output.metadata["read_range_view"] == true
            && matches!(calls.as_slice(),[call] if call.name==agent_contracts::CONTEXT_MANAGE
                    && call.id==output.call_id && call.arguments["op"]=="view") =>
        {
            rest
        }
        [
            rest @ ..,
            TurnFrameStep::AssistantToolCalls {
                calls,
                content,
                response_state: None,
            },
        ] if calls.is_empty() && !content.trim().is_empty() && turn.autonomous_review_pending => {
            rest
        }
        steps => steps,
    };
    steps.len() <= MAX_STEPS
        && matches!(steps.last(),Some(TurnFrameStep::ToolResult{output,..}) if output.tool_name=="fs.read")
        && steps.iter().all(|step| match step {
            TurnFrameStep::AssistantToolCalls {
                calls,
                response_state: None,
                ..
            } => {
                !calls.is_empty()
                    && calls.iter().all(|c| {
                        c.name == "fs.read"
                            || allow_navigation
                                && matches!(
                                    c.name.as_str(),
                                    "search.grep" | "fs.list" | "capability.manage"
                                )
                    })
            }
            // Finding the source is allowed on the way to a guide. These
            // observations never provide any of its file or line evidence.
            TurnFrameStep::ToolResult {
                output,
                facts: Some(facts),
                ..
            } if allow_navigation
                && matches!(
                    output.tool_name.as_str(),
                    "search.grep" | "fs.list" | "capability.manage"
                ) =>
            {
                output.ok
                    && output.native_execution_facts().is_some()
                    && facts.may_mutate_workspace() == Some(false)
            }
            TurnFrameStep::ToolResult {
                output,
                facts: Some(facts),
                disposition: ToolResultDisposition::PersistObservation,
                ..
            } => super::super::evidence_review::admitted_file_window(output, facts)
                .is_some_and(|w| w.covers_file),
            _ => false,
        })
}

fn probe_result(trace: &Trace, values: &Inputs, child: &Findings) -> Option<Value> {
    let probe = child.probe.as_ref()?;
    if probe.input_unit != values.input_unit || probe.output_unit != values.output_unit {
        return Some(json!({"state":"unit_mismatch"}));
    }
    let value = trace
        .plan(&values.input_unit, &values.output_unit)
        .evaluate(probe.input, probe.flag);
    Some(match value {
        Some(v) => {
            json!({"state":if v==probe.expected{"agrees"}else{"counterexample"},"input":probe.input,
            "flag":probe.flag,"child_value":probe.expected,"source_value":v})
        }
        None => json!({"state":"unhandled_input"}),
    })
}

impl RuntimeActor {
    pub(in crate::actor) async fn learning_advice(
        &self,
        input: &ModelInput,
        visible: &[FileBodyWindow],
        findings: Option<&Findings>,
        allow_candidate: bool,
    ) -> Option<Advice> {
        if !self.services.learning() {
            return None;
        }
        let owner = self.state.task_id?;
        let turn = self.state.turn.as_ref()?;
        let recall = &turn.project_recall;
        if recall.directive_revision != Some(turn.execution.directive_revision)
            || turn.turn_frame.user_message != input.turn_frame.user_message
        {
            return None;
        }
        let question = &input.turn_frame.user_message;
        let values = calculation::inputs(question);
        let mut advice = Advice::default();
        if allow_candidate
            && findings.is_none()
            && !recall.lesson_seen
            && values.is_none()
            && let Some((msg, review)) = self.review_publications(turn, input, visible)
        {
            advice.review = Some(msg);
            advice.review_pair = review;
            return Some(advice);
        }
        if self.services.deliberate_guides()
            && let Some((card, keys)) = super::guide::management::listing(turn, owner, input)
        {
            advice.review = Some(card);
            advice.resets = keys;
            return Some(advice);
        }
        if self.services.deliberate_guides()
            && values.is_none()
            && !turn.autonomous_review_pending
            && let Some(hint) = Box::pin(self.guide_after_search(turn, input, owner)).await
        {
            advice.review = Some(hint);
            return Some(advice);
        }
        if self.services.deliberate_guides()
            && values.is_none()
            && !turn.autonomous_review_pending
            && let Some((msg, renewal, dependency)) = Box::pin(super::guide::renew::notice(
                &self.services,
                turn,
                input,
                owner,
                visible,
            ))
            .await
        {
            advice.review = Some(msg);
            if renewal.simultaneous
                && allow_candidate
                && !recall.lesson_seen
                && self.guide_reply_available()
                && self.handoff_decisions_used(turn) < self.decision_round_limit()
                && input
                    .tool_schemas
                    .iter()
                    .any(super::super::task_notes::offers_guide_reply)
                && let Some(note) = Box::pin(renewal.proposal(
                    &self.services,
                    turn,
                    input,
                    visible,
                    turn.turn_frame.steps.len(),
                ))
                .await
                && let Some(mut candidate) = Candidate::new(turn, "renewed_guide", note)
            {
                candidate.replacement = Some(renewal.clone());
                advice.candidate = Some(candidate);
            }
            advice.renewal = Some(renewal);
            advice.dependency = Some(dependency);
            return Some(advice);
        }
        let correction = (recall.lesson_seen
            && allow_candidate
            && values.is_none()
            && self.guide_reply_available()
            && input
                .tool_schemas
                .iter()
                .any(super::super::task_notes::offers_guide_reply))
        .then(|| turn.misdirected_renewal(input))
        .flatten();
        let can_revise = self.services.deliberate_guides()
            && allow_candidate
            && (!recall.lesson_seen || correction.is_some())
            && values.is_none()
            && self.handoff_decisions_used(turn) < self.decision_round_limit()
            && input
                .tool_schemas
                .iter()
                .any(super::super::task_notes::verified::offered)
            && input
                .tool_schemas
                .iter()
                .any(super::super::task_notes::inquiry::offered);
        if can_revise {
            if let Some((prior, at)) = correction {
                let renewal = prior.replacement.as_ref()?;
                // Recheck the original read group, the packed pages, current
                // shared head and versions. Never reuse an old action token.
                let note =
                    Box::pin(renewal.proposal(&self.services, turn, input, visible, at)).await?;
                if note != prior.kind {
                    return None;
                }
                let mut fresh = Candidate::new(turn, "renewed_guide", note)?;
                fresh.replacement = Some(renewal.clone());
                fresh.corrected = true;
                advice.candidate = Some(fresh);
                return Some(advice);
            }
            if let Some(renewal) = recall.renewal.as_ref()
                && let Some(note) = Box::pin(renewal.proposal(
                    &self.services,
                    turn,
                    input,
                    visible,
                    turn.turn_frame.steps.len(),
                ))
                .await
                && let Some(mut candidate) = Candidate::new(turn, "renewed_guide", note)
            {
                candidate.replacement = Some(renewal.clone());
                advice.candidate = Some(candidate);
                return Some(advice);
            }
            if let Some((source, kind, keys)) = Box::pin(super::guide::management::proposal(
                &self.services,
                turn,
                owner,
                input,
                visible,
            ))
            .await
                && let Some(mut candidate) = Candidate::new(turn, source, kind)
            {
                candidate.consulted = keys;
                candidate.allow_wider_plan =
                    source == "adjacent_guides" && self.guide_reply_available();
                advice.candidate = Some(candidate);
            }
        }
        let published = if values.is_some() || self.services.transfer() {
            match self.checked_lookup(input).await {
                Some(calculation::Lookup::Rule(recalled)) => Some(recalled),
                Some(calculation::Lookup::Guide(guide)) => {
                    if self.services.adaptive_guides() {
                        if can_revise
                            && advice.candidate.is_none()
                            && !recall.lesson_seen
                            && self.guide_reply_available()
                            && self.can_follow_lookup()
                            && let Some(plan) =
                                guide.observed_extension(turn, owner, input, visible)
                            && let Some(mut proposal) =
                                Candidate::new(turn, "observed_extension", plan)
                        {
                            proposal.consulted = vec![guide.key];
                            proposal.allow_wider_plan = true;
                            advice.candidate = Some(proposal);
                        }
                        let mut response = self.guide_advice(owner, turn, guide, input, visible)?;
                        response.candidate = advice.candidate.take();
                        return Some(response);
                    }
                    advice.review = Some(guide.message(turn, input, visible)?);
                    advice.dependency = Some(guide.dependency);
                    return Some(advice);
                }
                None => None,
            }
        } else {
            None
        };
        if advice.candidate.is_some() {
            return Some(advice);
        }
        let offer = allow_candidate
            && !recall.lesson_seen
            && self.handoff_decisions_used(turn) < self.decision_round_limit()
            && input
                .tool_schemas
                .iter()
                .any(super::super::task_notes::verified::offered)
            && input
                .tool_schemas
                .iter()
                .any(super::super::task_notes::inquiry::offered);
        let investigation = offer.then(|| self.investigation_pages()).flatten();
        let primary = values.is_some() && source_only(turn, false);
        let selected = (offer
            && self.services.transfer()
            && self.services.range_views()
            && values.is_none()
            && source_only(turn, true))
        .then(|| super::guide::selected(turn))
        .flatten();
        let searched = offer
            && self.guide_reply_available()
            && values.is_none()
            && findings.is_none()
            && published.is_none()
            && investigation.is_none()
            && selected.is_none()
            && recall.renewal.is_none()
            && recall.directive_offer.is_none()
            && recall.observation_offer.is_none()
            && super::guide::subject(question).is_some()
            && super::super::read_view::last_selection(turn).is_none()
            && self.inspection_context(false);
        if investigation.is_none()
            && !primary
            && published.is_none()
            && findings.is_none()
            && selected.is_none()
            && !searched
        {
            return None;
        }
        let mut pages = whole_pages(turn, input, visible);
        // All pages that earned the invitation must still be available.
        // Never count a dropped or narrowed read towards a smaller chain.
        let automatic = investigation
            .as_ref()
            .is_some_and(|expected| same_sources(&pages, expected));
        if let Some(hit) = published {
            if recall.reviewed_lookup == Some(hit.call_step) && !hit.closing {
                return None;
            }
            let key = public_key(&hit.hit, &hit.dependency)?;
            let history = turn.execution.task_notes.rule_history.session_summary(
                owner,
                key,
                self.state
                    .tasks
                    .list_records()
                    .iter()
                    .rev()
                    .filter(|t| t.id != owner)
                    .take(32)
                    .map(|t| (t.id, &t.resume.task_notes.rule_history)),
            );
            let original = &hit.dependency.files;
            pages.retain(|p, _| original.iter().any(|w| w.path == *p));
            let missing = original
                .iter()
                .filter(|w| !pages.contains_key(&w.path))
                .map(|w| w.path.as_str())
                .collect::<Vec<_>>();
            let trace = same_sources(&pages, original)
                .then(|| source_rule::infer(question, &pages))
                .flatten();
            let (review, comparison) = compare(trace.as_ref(), &hit, &history, &missing)?;
            if offer
                && !hit.closing
                && comparison == Comparison::Conflict
                && let Some(ref t) = trace
            {
                advice.candidate = Candidate::from_trace(turn, t, &hit.inputs);
            }
            advice.review = Some(review);
            // The final check can repeat an existing review in the next
            // request. Count one consultation, not the replayed closeout.
            advice.observation = (!hit.closing).then_some(Observation {
                owner,
                key,
                comparison,
            });
            if comparison != Comparison::Pending || missing.is_empty() {
                advice.lookup_step = Some(hit.call_step);
            }
            advice.dependency = Some(hit.dependency);
            return Some(advice);
        }
        if let Some(child) = findings {
            if let Some(values) = &values
                && let Some(trace) = source_rule::infer(question, &child.whole)
                && let Some(result) = rows(&trace, values)
            {
                let probe = probe_result(&trace, values, child);
                advice.review = message(
                    "research_calculation",
                    json!({
                        "basis":if child.coverage_only{"coverage_only_no_child_conclusion"}else{"complete_child_pages"},
                        "child_probe":probe,
                        "entry":[trace.entry,trace.function],"source_steps_at":trace.locations(),
                        "units":[values.input_unit,values.output_unit],"columns":["case","input","flag","source_if_applicable"],
                        "cases":result,"guidance":"Conditional reading of the checked child pages. Compare the report, units and branch against the task. Parent file coverage is unchanged."
                    }),
                );
                if offer
                    && child.fully_cited
                    && pages == child.whole
                    && probe.as_ref().is_none_or(|p| p["state"] == "agrees")
                {
                    advice.candidate = Candidate::from_trace(turn, &trace, values);
                }
            } else if offer && child.fully_cited && child.probe.is_none() && pages == child.whole {
                advice.candidate = Candidate::from_child(turn, child);
            }
        } else if (primary || automatic)
            && let Some(values) = &values
            && let Some(trace) = source_rule::infer(question, &pages)
            && let Some(result) = rows(&trace, values)
        {
            // Prioritize the actual question over reusable examples. Neither
            // accepting a proposal nor calculating a row is a delivery event.
            if primary && pages.len() >= 2 {
                advice.review = message(
                    "source_calculation",
                    json!({
                        "entry":[trace.entry,trace.function],"source_steps_at":trace.locations(),
                        "units":[values.input_unit,values.output_unit],"columns":["case","input","flag","source_if_applicable"],
                        "cases":result,"guidance":"Check the current cases against these source expressions and units. Synthetic lesson examples are separate from the requested answer."
                    }),
                );
                advice.source_windows = pages
                    .iter()
                    .map(|(path, raw)| {
                        let digest = ContentDigest::sha256_bytes(raw.as_bytes()).to_string();
                        visible
                            .iter()
                            .find(|w| {
                                w.covers_file
                                    && w.complete
                                    && &w.path == path
                                    && w.revision.as_ref() == Some(&digest)
                            })
                            .cloned()
                    })
                    .collect::<Option<Vec<_>>>()?;
            }
            if automatic {
                advice.candidate = Candidate::from_trace(turn, &trace, values);
            }
        } else if let Some(windows) = selected {
            pages = super::guide::selected_pages(turn, input, visible, &windows)?;
            if let Some(note) = super::guide::from_selection(question, &windows, &pages) {
                advice.candidate = Candidate::new(turn, "selected_lines", note);
            }
        } else if searched {
            if let Some(note) = super::guide::discovery::searched_pages(turn, &pages) {
                advice.candidate = Candidate::new(turn, "observed_guide", note);
            }
        } else if automatic && values.is_none() && self.services.transfer() {
            if super::super::read_view::last_selection(turn).is_none()
                && let Some(note) = super::guide::from_pages(question, &pages)
            {
                advice.candidate = Candidate::new(turn, "observed_guide", note);
            }
        } else if automatic
            && values.is_none()
            && let Some(note) = locations(question, &pages)
        {
            advice.candidate = Candidate::new(turn, "observed_locations", note);
        }
        if advice.candidate.is_some() || !advice.source_windows.is_empty() {
            let versions = pages
                .iter()
                .map(|(p, b)| {
                    (
                        p.clone(),
                        ContentDigest::sha256_bytes(b.as_bytes()).to_string(),
                    )
                })
                .collect::<Vec<_>>();
            let observed = check_resource_revisions_until(
                self.services.resource_version_oracle()?,
                versions.iter().map(|(p, _)| p.clone()).collect(),
                Instant::now() + super::super::revalidation::REVALIDATION_TIMEOUT,
            )
            .await;
            if !versions
                .iter()
                .all(|(p, v)| matches!(observed.get(p),Some(Ok(Some(now))) if now==v))
            {
                advice.candidate = None;
                if !advice.source_windows.is_empty() {
                    return None;
                }
            }
        }
        (advice.review.is_some() || advice.candidate.is_some()).then_some(advice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn location_hints_require_one_named_symbol_and_two_files() {
        let pages = Pages::from([
            (
                "lib.rs".into(),
                "FooBarExt\n// FooBar\nuse FooBar;\nFooBar\nFooBar".into(),
            ),
            (
                "check.py".into(),
                "fooBar\n_FooBar\nFooBar() # private text".into(),
            ),
            ("x.rs".into(), "FooBarExt\nFooBar_field\nfooBar".into()),
        ]);
        let request = locations("Trace `FooBar` please", &pages).unwrap();
        request.validate().unwrap();
        let TaskNoteRequest::Decision {
            text,
            evidence_paths,
            ..
        } = request
        else {
            unreachable!()
        };
        assert_eq!(evidence_paths, ["check.py", "lib.rs"]);
        assert!(text.ends_with("check.py:3 lib.rs:2,3,4"));
        assert!(!text.contains("private"));
        for question in [
            "FooBar",
            "`FooBar` or `FooBarExt`?",
            "`FooBar_field`",
            "`FooBar",
            "`foo-bar`",
        ] {
            assert!(locations(question, &pages).is_none());
        }
    }
}
