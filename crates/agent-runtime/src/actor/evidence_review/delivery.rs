//! Facts about replacements and their readbacks. These are neither
//! completion proofs nor permission to retry an edit.
use super::super::task_notes::verified::{Opportunity, Reassessment};
use super::*;
use crate::execution::body_cache::compact_whole_read;
use crate::execution::references_document;
use crate::prompt::ProtocolBodyAssemblyStats;
use agent_contracts::ResourceFreshness;
use serde_json::json;
mod window;

impl EvidenceReview {
    pub(in crate::actor) fn for_turn(
        state: &crate::execution::ExecutionState,
        enabled: bool,
    ) -> Self {
        let mut review = Self::default();
        if enabled {
            for key in &state.task_written_versions {
                if let Some(rev) = key.revision.as_ref()
                    && state.fact_for(&key.path).is_some_and(|f| f.digest == *rev)
                {
                    review
                        .original_outputs
                        .entry(key.path.clone())
                        .or_insert_with(|| rev.clone());
                }
            }
        }
        review
    }
}

const MAX_MEMORY_CARD_BYTES: usize = 1152;

fn memory_autonomy_reuse_signal(
    source_count: usize,
    verification_runs: usize,
    same_recipe_runs: usize,
    unstable_identity: bool,
) -> Option<serde_json::Value> {
    let reason = if unstable_identity {
        "verification_identity_unstable"
    } else if same_recipe_runs >= 2 {
        "repeated_verification"
    } else if source_count >= 2 {
        "multiple_current_sources"
    } else {
        return None;
    };
    Some(json!({"reason":reason,"sources":source_count,"runs":verification_runs}))
}

fn memory_autonomy_action_guidance(searched: bool) -> serde_json::Value {
    let mut actions = json!({
        "choose_one": ["save_lesson","skip"],
        "save_lesson": "task.notes put (id, expected_revision, kind=finding, scope=sources, text, evidence_call_ids)",
        "publish": "project.memory publish needs saved id, expected_revision, approval",
        "reuse": "Recheck sources and applicability."
    });
    if !searched {
        actions["choose_one"] = json!(["search_existing", "save_lesson", "skip"]);
        actions["search_existing"] = json!("project.memory search by query");
    }
    actions
}

// Only the latest, attributable file observations can be offered for binding.
// A directory digest, a previous turn's write or a bare verifier log cannot
// establish which file revision a future reader should recheck.
fn memory_source<'a>(
    turn: &ActiveTurn,
    output: &'a ToolOutput,
    facts: &'a ToolExecutionFacts,
) -> Option<(&'a str, &'a str)> {
    let [touch] = facts.resource_touches() else {
        return None;
    };
    let revision = touch.revision.as_deref()?;
    if !output.ok
        || !agent_contracts::resource_path_has_exact_identity(&touch.path)
        || revision.parse::<ContentDigest>().is_err()
        || !turn.execution.fact_for(&touch.path).is_some_and(|fact| {
            fact.freshness == ResourceFreshness::Fresh && fact.digest == revision
        })
    {
        return None;
    }
    match output.tool_name.as_str() {
        "fs.read" if admitted_file_window(output, facts)?.covers_file => {}
        // The cross-turn write history is optional. Bind this turn's
        // committed native result directly, as task.notes will do.
        "fs.write"
            if facts.may_mutate_workspace() == Some(true)
                && output.native_execution_facts().is_some_and(|native| {
                    native.may_mutate_workspace() == Some(true)
                        && native.resource_touches() == facts.resource_touches()
                }) => {}
        _ => return None,
    }
    Some((&touch.path, revision))
}

struct Receipt<'a> {
    path: &'a str,
    previous: &'a str,
    write: &'a str,
    version: &'a str,
    read: Option<(&'a str, FileBodyWindow, String)>,
}

// Stop at the most recent committed mutation. An older body, partial read,
// tool summary or model-supplied argument cannot certify the current bytes.
fn receipt<'a>(turn: &'a ActiveTurn, path: &'a str, previous: &'a str) -> Option<Receipt<'a>> {
    let current = turn.execution.fact_for(path)?;
    if current.freshness != ResourceFreshness::Fresh {
        return None;
    }
    let mut read = None;
    for step in turn.turn_frame.steps.iter().rev() {
        let TurnFrameStep::ToolResult {
            output,
            facts: Some(facts),
            ..
        } = step
        else {
            continue;
        };
        if !output.ok || !facts.resource_touches().iter().any(|t| t.path == path) {
            continue;
        }
        if facts.may_mutate_workspace() == Some(true) {
            let [touch] = facts.resource_touches() else {
                return None;
            };
            let version = touch.revision.as_deref()?;
            if output.tool_name != "fs.write"
                || output.native_execution_facts().is_none()
                || version != current.digest
                || !turn.execution.task_wrote(path, version)
            {
                return None;
            }
            return Some(Receipt {
                path,
                previous,
                write: &output.call_id,
                version,
                read,
            });
        }
        if read.is_none()
            && let Some(w) = admitted_file_window(output, facts)
            && w.covers_file
            && w.revision.as_deref() == Some(&current.digest)
            && let Some(text) = compact_whole_read(&w, &output.model_content)
        {
            read = Some((output.call_id.as_str(), w, text));
        }
    }
    None
}

fn copies<'a>(
    turn: &'a ActiveTurn,
    r: &'a Receipt<'a>,
) -> impl Iterator<Item = FileBodyWindow> + 'a {
    turn.turn_frame.steps.iter().rev().filter_map(move |step| {
        let TurnFrameStep::ToolResult {
            output,
            facts: Some(facts),
            ..
        } = step
        else {
            return None;
        };
        let w = admitted_file_window(output, facts)?;
        (w.covers_file
            && w.path != r.path
            && w.revision.as_deref() == Some(r.previous)
            && turn
                .execution
                .fact_for(&w.path)
                .is_some_and(|f| f.freshness == ResourceFreshness::Fresh && f.digest == r.previous)
            && compact_whole_read(&w, &output.model_content).is_some())
        .then_some(w)
    })
}

fn assertions(content: &str) -> impl Iterator<Item = &str> {
    let mut fenced = false;
    content
        .lines()
        .filter_map(move |l| {
            let l = l.trim();
            if l.starts_with("```") || l.starts_with("~~~") {
                fenced = !fenced;
                return None;
            }
            (!fenced && !l.starts_with('>')).then_some(l)
        })
        .flat_map(|l| l.split(['。', '！', '!', ';', '；']))
        .filter(|s| !s.contains(['“', '”', '"', '?', '？']))
}

// Check only an explicit field=value assignment associated with an
// affirmative file update. Do not infer a decision from unrestricted prose.
fn mismatched_field(content: &str, path: &str, body: &str) -> Option<String> {
    for sentence in assertions(content) {
        let Some((head, value)) = sentence.split_once(['=', '＝']) else {
            continue;
        };
        if !independent::claims_update(head, path) {
            continue;
        }
        let Some((_, key)) = head.rsplit_once(['(', '（', ' ', ':', '：']) else {
            continue;
        };
        let key = key.trim_matches([' ', '*', '`']);
        let value = value
            .split([',', '，', ')', '）'])
            .next()?
            .trim_matches([' ', '*', '`']);
        if !matches!(
            key.to_ascii_lowercase().as_str(),
            "结论" | "决定" | "decision" | "result" | "status" | "状态"
        ) || value.is_empty()
            || value.len() > 96
        {
            continue;
        }
        let mut lines = body.lines().filter_map(|line| {
            let (label, text) = line.split_once(['：', ':', '='])?;
            (label
                .trim_matches([' ', '*', '-'])
                .eq_ignore_ascii_case(key))
            .then_some(text.trim())
        });
        if let Some(actual) = lines.next()
            && !actual.is_empty()
            && lines.next().is_none()
            && !actual
                .split(['，', ',', '。', '；', ';'])
                .next()?
                .trim()
                .trim_matches(['*', '`', '.'])
                .eq_ignore_ascii_case(value.trim_end_matches('.'))
        {
            return Some(key.to_owned());
        }
    }
    None
}

fn lesson_requested(goal: &str) -> bool {
    let goal = goal.to_ascii_lowercase();
    [
        "可复用",
        "经验",
        "教训",
        "reusable",
        "lesson",
        "future tasks",
    ]
    .iter()
    .any(|s| goal.contains(s))
}

/// Check only a denial of task-local storage. A claim about absence from
/// project memory, a separate file, or another proposed lesson is compatible.
fn denies_local_note(content: &str, id: &str, single_lesson: bool) -> bool {
    // Quoting just the noun is different from quoting an entire claim.
    // Leave quotes around sentences intact for the assertion filter.
    let nouns = content.replace("“可复用经验”", "可复用经验");
    assertions(&nouns).any(|line| {
        let normalized = line.replace("**", "").to_ascii_lowercase();
        let text = normalized.trim().trim_start_matches(['-', '*', ' ']);
        if [
            "如果",
            "假如",
            "假设",
            "示例",
            "引用",
            "之前",
            "原先",
            "并非",
            "不是",
            "错误",
            "误称",
            "无法",
            "说法",
            "请",
            "可能",
            "if ",
            "example",
            "previously",
            "not true",
        ]
        .iter()
        .any(|part| text.contains(part))
        {
            return false;
        }
        if [
            "本任务没有保存任何笔记",
            "本任务未保存任何笔记",
            "本轮未保存任何任务笔记",
            "no task notes were saved",
        ]
        .iter()
        .any(|s| text.trim_end_matches('.') == *s)
        {
            return true;
        }
        let named = crate::execution::task_notes::mentions_note_id(text, id);
        if named
            && [
                "未保存到任务笔记",
                "未写入任务笔记",
                "not saved to task notes",
            ]
            .iter()
            .any(|s| text.trim_end_matches('.').ends_with(s))
        {
            return true;
        }
        if !single_lesson {
            return false;
        }
        let Some(rest) = [
            "上述可复用经验",
            "这条可复用经验",
            "上述经验",
            "这条经验",
            "该经验",
            "this lesson ",
        ]
        .iter()
        .find_map(|subject| text.strip_prefix(subject)) else {
            return false;
        };
        let rest = rest
            .trim_start()
            .strip_prefix("目前")
            .unwrap_or(rest.trim_start());
        let Some(place) = ["只存在于", "仅存在于", "只在", "仅在", "is only in "]
            .iter()
            .find_map(|word| rest.strip_prefix(word))
        else {
            return false;
        };
        let place = place
            .split(['，', ','])
            .next()
            .unwrap_or("")
            .trim_end_matches('.');
        [
            "本次交接文本中",
            "本次交接文字中",
            "本回复中",
            "本回复里",
            "这条回复里",
            "本次回复中",
            "当前答复里",
            "回复里",
            "答复中",
            "this reply",
            "this response",
        ]
        .contains(&place)
    })
}

// A copy can prove retention of original bytes. It cannot prove a file
// at its original path was never replaced. Match standalone assertions.
fn claims_no_draft_edits(content: &str) -> bool {
    assertions(content).any(|line| {
        let normalized = line.replace("**", "").to_ascii_lowercase();
        let clause = normalized
            .trim()
            .trim_start_matches(['-', '*', ' '])
            .trim_end_matches('.');
        let clause = clause
            .strip_prefix("早班的")
            .or_else(|| clause.strip_prefix("早班"))
            .unwrap_or(clause);
        [
            "两份草稿",
            "两份早班草稿",
            "两份原稿",
            "both drafts ",
            "both original drafts ",
        ]
        .iter()
        .filter_map(|s| clause.strip_prefix(s))
        .any(|predicate| {
            matches!(
                predicate.trim(),
                "均未改动"
                    | "均未修改"
                    | "都没改动"
                    | "都没有改动"
                    | "都未修改"
                    | "都未改动"
                    | "were unchanged"
                    | "are unchanged"
                    | "were left untouched"
            )
        })
    })
}

fn claims_preserved_pair(content: &str, include_joint: bool) -> bool {
    assertions(content).any(|sentence| {
        let text = sentence.to_ascii_lowercase().replace("**", "");
        let Some(start) = [
            "两份草稿",
            "两份早班草稿",
            "两份原稿",
            "both original drafts",
            "both drafts",
        ]
        .iter()
        .filter_map(|s| text.find(s))
        .min() else {
            return false;
        };
        let preservation = [
            "原样留存",
            "原样保留",
            "保留原样",
            "kept intact",
            "preserved unchanged",
        ]
        .iter()
        .filter_map(|s| text[start..].find(s))
        .min();
        let joint = include_joint
            .then(|| {
                [
                    "都保留着",
                    "均保留了原件",
                    "both preserved",
                    "均留存",
                    "均已留存",
                    "都已留存",
                    "都还在",
                    "均还在",
                    "都还保留",
                ]
                .iter()
                .filter_map(|s| {
                    let clause = &text[start..];
                    let offset = clause.find(s)?;
                    // A record about the drafts is not a copy of them.
                    let subject = &clause[..offset];
                    let tail = clause[offset + s.len()..].trim_start();
                    let present = matches!(*s, "都还在" | "均还在" | "都还保留");
                    if present
                        && (!["原内容", "原文", "原稿", "原件", "原始内容"]
                            .iter()
                            .any(|part| subject.contains(part))
                            || subject.contains("副本路径"))
                    {
                        return None;
                    }
                    if [
                        "理由",
                        "记录",
                        "说明",
                        "摘要",
                        "路径",
                        "文件名",
                        "差异",
                        "并非",
                    ]
                    .iter()
                    .any(|part| subject.contains(part))
                        || ((s.ends_with("留存") || present)
                            && !tail.is_empty()
                            && !tail.starts_with(['，', ',', '。', '.', '！', '!', '；', ';']))
                    {
                        return None;
                    }
                    Some(offset)
                })
                .min()
            })
            .flatten();
        let Some(end) = preservation.or(joint) else {
            return false;
        };
        let prefix = &text[..start + end];
        // Ignore a short section label before the subject. Preserve
        // negations in the clause and reject quoted or hypothetical text.
        if [
            "示例",
            "引用",
            "错误说法",
            "声称",
            "假设",
            "example",
            "hypothetical",
        ]
        .iter()
        .any(|s| text.contains(s))
        {
            return false;
        }
        let prefix = match text[..start].split_once([':', '：']) {
            Some((heading, _)) if heading.chars().count() <= 20 => prefix
                .split_once([':', '：'])
                .map_or(prefix, |(_, tail)| tail),
            _ => prefix,
        };
        end <= 180
            && ![
                "其中", "仅", "只有", "一份", "其一", "only ", "one of", "except ",
            ]
            .iter()
            .any(|s| prefix.contains(s))
            && ![
                "是否",
                "若",
                "如果",
                "假如",
                "无法",
                "未",
                "不",
                "没有",
                "希望",
                "请",
                "需要",
                "应当",
                "建议",
                "可能",
                "计划",
                "之前",
                "曾经",
                "原称",
                "声称",
                "not ",
                "never ",
                "if ",
                "would ",
                "could ",
                "should ",
                "were previously ",
            ]
            .iter()
            .any(|s| prefix.contains(s))
    })
}

impl RuntimeActor {
    fn receipt_turn(&self) -> Option<&ActiveTurn> {
        let turn = self.state.turn.as_ref()?;
        (self.services.delivery_receipts
            && self.services.handoff_reserve
            && self.services.independent_handoff
            && self.autonomous_enabled()
            && turn.execution.directive_revision > 1
            && independent::requests_update(&turn.turn_frame.user_message))
        .then_some(turn)
    }

    pub(in crate::actor) fn delivery_receipt_note(
        &self,
        stats: &ProtocolBodyAssemblyStats,
        input: &ModelInput,
    ) -> Option<ModelMessage> {
        let turn = self.receipt_turn()?;
        let mut facts = Vec::new();
        for (path, version) in &turn.evidence_review.original_outputs {
            if !references_document(&turn.turn_frame.user_message, path) {
                continue;
            }
            let Some(r) = receipt(turn, path, version) else {
                continue;
            };
            let mut item = json!({"path":path,"write":r.write,"revision":r.version});
            if let Some((id, window, body)) = &r.read
                && stats.file_body_windows.contains(window)
            {
                item["readback"] = json!(id);
                if let Some(first) = body
                    .lines()
                    .find(|line| !line.trim().is_empty() && !line.starts_with('#'))
                    && first.len() <= 160
                {
                    item["opening"] = json!(first);
                }
            }
            if r.previous != r.version {
                item["previous_version"] = json!("replaced");
                item["prior_copy_observed"] = json!(
                    copies(turn, &r)
                        .find(|w| stats.file_body_windows.contains(w))
                        .map(|w| w.path)
                );
                if self.services.decision_checks {
                    let retained: Vec<_> = turn
                        .evidence_review
                        .original_outputs
                        .iter()
                        .filter(|(other, old)| {
                            *other != path
                                && references_document(&turn.turn_frame.user_message, other)
                                && turn.execution.fact_for(other).is_some_and(|fact| {
                                    fact.freshness == ResourceFreshness::Fresh
                                        && fact.digest == **old
                                })
                                && stats.file_body_windows.iter().any(|w| {
                                    w.path == **other
                                        && w.revision.as_ref() == Some(old)
                                        && w.complete
                                        && w.covers_file
                                })
                        })
                        .map(|(path, _)| path)
                        .take(2)
                        .collect();
                    item["unchanged_drafts_in_request"] = json!(retained);
                    if item["prior_copy_observed"].is_null() {
                        item["original_bytes_elsewhere"] = json!("unverified");
                        if turn.evidence_review.original_outputs.len() == 2 {
                            item["original_pair_preserved"] = json!("not_confirmed");
                        }
                    }
                }
                if item.get("readback").is_some()
                    && self.offer_correction_memory()
                    && ["task.notes", agent_contracts::PROJECT_MEMORY_TOOL]
                        .iter()
                        .all(|n| input.tool_schemas.iter().any(|s| s.name == *n))
                {
                    item["optional_project_learning"] = if self.services.decision_checks {
                        json!({"task.notes":"put with evidence","project.memory":"publish by saved id + expected_revision","claim_validation":"not inferred from a write"})
                    } else {
                        json!({
                            "task.notes":{"put":"finding with evidence_paths or evidence_call_ids"},
                            "project.memory":{"publish":["id","expected_revision"],"search":["query"]},
                            "permission":"required"
                        })
                    };
                }
            }
            facts.push(item);
            if facts.len() > 2 {
                return None;
            }
        }
        if facts.is_empty() {
            return None;
        }
        let mut content = json!(facts).to_string();
        if content.len() > 640 {
            for item in &mut facts {
                item.as_object_mut()?.remove("opening");
            }
            content = json!(facts).to_string();
        }
        if content.len() > 640 {
            return None;
        }
        let mut message = ModelMessage::user(content);
        message.name = Some("delivery_receipts".into());
        Some(message)
    }

    /// An explicit request for reusable experience can need the tools
    /// before the write. A verified replacement offers the same option.
    /// Neither a note nor publication is created here.
    pub(in crate::actor) fn offer_correction_memory(&self) -> bool {
        let Some(turn) = self.receipt_turn() else {
            return false;
        };
        if !(self.services.project_recall || self.services.memory_autonomy)
            || self.services.project_memory_workspace().is_none()
            || self
                .decision_round_limit()
                .saturating_sub(self.handoff_decisions_used(turn))
                < 1
        {
            return false;
        }
        if lesson_requested(&turn.turn_frame.user_message)
            && !turn.evidence_review.original_outputs.is_empty()
        {
            return true;
        }
        let Some(TurnFrameStep::ToolResult { output, .. }) = turn.turn_frame.steps.last() else {
            return false;
        };
        if !output.ok || !matches!(output.tool_name.as_str(), "fs.read" | "task.notes") {
            // In the opt-in autonomy arm, expose one optional learning slot
            // after a source-backed correction has been independently
            // verified. The model still has to write a task note, attach
            // evidence and request project publication separately.
            return self.services.memory_autonomy
                && output.ok
                && output.tool_name == "verify.run"
                && !turn.evidence_review.original_outputs.is_empty();
        }
        turn.evidence_review
            .original_outputs
            .iter()
            .any(|(path, version)| {
                references_document(&turn.turn_frame.user_message, path)
                    && receipt(turn, path, version).is_some_and(|r| {
                        r.version != r.previous
                            && r.read.is_some_and(|(id, _, _)| {
                                id == output.call_id || output.tool_name == "task.notes"
                            })
                    })
            })
    }

    /// Build once for surface selection and final packing. A lookup does not
    /// consume the chance to save. A prior write attempt (even if refused)
    /// must not be nudged into a retry by another verification.
    pub(in crate::actor) fn memory_autonomy_opportunity(&self) -> Option<Box<Opportunity>> {
        if !self.services.memory_autonomy {
            return None;
        }
        let verification_note = self.services.verification_notes();
        let delayed = self.services.delayed_notes;
        if delayed && !verification_note {
            return None;
        }
        if !verification_note {
            self.services.project_memory_workspace()?;
        }
        let turn = self.state.turn.as_ref()?;
        if turn.project_recall.maintenance_offered
            || self.handoff_decisions_used(turn) >= self.decision_round_limit()
        {
            return None;
        }
        let steps = &turn.turn_frame.steps;
        let TurnFrameStep::ToolResult {
            output,
            facts: Some(facts),
            disposition: ToolResultDisposition::PersistObservation,
            ..
        } = steps.last()?
        else {
            return None;
        };
        trusted_receipt(output, facts)?;
        let verified_probe = facts.verification_probe()?;
        let recipe = &verified_probe.recipe_id;
        let current = turn.execution.latest_recipe_fact(recipe)?;
        if !current.ok
            || current.evidence_ref != output.artifact_ref
            || current.observation_window_ms != facts.observation_window_ms()
            || !turn.execution.verification_fact_basis_is_current(current)
        {
            return None;
        }
        self.services.tools().inspect_tool("task.notes")?;
        if !verification_note {
            self.services
                .tools()
                .inspect_tool(agent_contracts::PROJECT_MEMORY_TOOL)?;
        }
        let mut searched = false;
        let mut verification_runs = 0;
        let mut same_recipe_runs = 0;
        let mut failure = None;
        let mut ids = HashSet::new();
        let mut ambiguous = HashSet::new();
        let mut recalled_paths = HashSet::new();
        for step in steps {
            match step {
                TurnFrameStep::AssistantToolCalls { calls, .. } => {
                    for call in calls {
                        match call.name.as_str() {
                            agent_contracts::PROJECT_MEMORY_TOOL
                                if call.arguments["op"] == "search" =>
                            {
                                searched = true
                            }
                            // Inspecting or rearranging an existing note
                            // does not record a lesson from the new work.
                            "task.notes"
                                if matches!(
                                    call.arguments["op"].as_str(),
                                    Some("list" | "attention")
                                ) => {}
                            "task.notes" | agent_contracts::PROJECT_MEMORY_TOOL => return None,
                            _ => {}
                        }
                    }
                }
                TurnFrameStep::ToolResult {
                    output: result,
                    facts,
                    ..
                } => {
                    if !ids.insert(result.call_id.as_str()) {
                        ambiguous.insert(result.call_id.as_str());
                    }
                    if result.tool_name == agent_contracts::PROJECT_MEMORY_TOOL {
                        recalled_paths.clear();
                        if result.ok
                            && let Some(facts) = facts
                        {
                            recalled_paths.extend(
                                facts
                                    .note_dependencies()
                                    .iter()
                                    .flat_map(|note| &note.files)
                                    .map(|file| file.path.as_str()),
                            );
                        }
                    }
                    if verification_note
                        && !result.ok
                        && result.tool_name == "verify.run"
                        && let Some(facts) = facts.as_deref()
                        && facts.verification_probe() == Some(verified_probe)
                        && facts.verification_source_digest().is_some()
                        && result.metadata["artifact_truncated"] == false
                        && result
                            .artifact_ref
                            .as_deref()
                            .is_some_and(|v| ArtifactLocator::parse_sealed(v).is_ok())
                        && facts.process_outcome().is_some_and(|p| {
                            p.state == ExecutionProcessState::Exited
                                && p.exit_code.is_some_and(|c| c != 0)
                                && p.success == Some(false)
                                && !p.output_pending
                        })
                    {
                        failure = Some(&result.call_id);
                    }
                    if result.ok
                        && result.tool_name == "verify.run"
                        && let Some(probe) = facts.as_ref().and_then(|f| f.verification_probe())
                        && probe.is_valid()
                    {
                        verification_runs += 1;
                        same_recipe_runs += usize::from(if verification_note {
                            probe == verified_probe
                                && facts
                                    .as_deref()
                                    .is_some_and(|f| trusted_receipt(result, f).is_some())
                        } else {
                            probe.recipe_id == *recipe
                        });
                    }
                }
            }
        }
        let usable_id = |id: &str| {
            !id.is_empty()
                && id.len() <= 128
                && !id.chars().any(char::is_control)
                && !ambiguous.contains(id)
        };
        if !usable_id(&output.call_id) {
            return None;
        }
        let mut paths = HashSet::new();
        let mut candidates = Vec::new();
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
            if usable_id(&output.call_id)
                && let Some((path, revision)) = memory_source(turn, output, facts)
                && paths.insert(path)
            {
                candidates.push((path, revision, &output.call_id));
            }
        }
        // Prefer current observations of files linked by the last lookup.
        // The old note can affect ranking but cannot supply a revision or ID.
        candidates.sort_by_key(|(path, ..)| !recalled_paths.contains(path));
        let mut sources = Vec::new();
        let mut evidence = vec![&output.call_id];
        let failure = failure.filter(|id| usable_id(id));
        if let Some(id) = failure {
            evidence.push(id);
        }
        // Use the historical observation solely as a relevance signal.
        // The candidate and all of its bindings come from the active task.
        if delayed {
            let now = current.recipe_observation.as_deref()?;
            let digest = now.source_digest?;
            let active = self.state.task_id?;
            if !now.exited
                || !now.source_read_only
                || now.source_changed
                || output.metadata["verification_identity_stable"] == false
            {
                return None;
            }
            if self.services.reassess_notes && failure.is_none() {
                match Opportunity::reassess(
                    &turn.execution.task_notes,
                    verified_probe,
                    &output.call_id,
                    &candidates,
                    MAX_MEMORY_CARD_BYTES,
                ) {
                    Reassessment::Offer(offer) => return Some(offer),
                    Reassessment::Keep => return None,
                    Reassessment::NoRecord => {}
                }
            }
            if !self
                .state
                .tasks
                .list_records()
                .iter()
                .rev()
                .filter(|task| task.id != active)
                .take(32)
                .any(|task| {
                    let Some(old) = task.resume.latest_recipe_fact(recipe) else {
                        return false;
                    };
                    // Exact-reuse fields are intentionally empty for some
                    // native recipes. An attributed past process exit can
                    // establish repetition without granting PASS reuse.
                    let attributed = old.source_tool_name == "verify.run"
                        || (old.source_tool_name.is_empty()
                            && old.verification_identity.is_empty()
                            && old.argument_digest.is_empty()
                            && task.resume.procedural_verification_exit(
                                old,
                                std::slice::from_ref(verified_probe),
                                None,
                                false,
                            ) == Some(0));
                    old.ok
                        && attributed
                        && old.evidence_ref.as_deref().is_some_and(|s| {
                            ArtifactLocator::parse_sealed(s).is_ok_and(|a| a.owner() == "process")
                        })
                        && old.recipe_observation.as_deref().is_some_and(|prev| {
                            prev.exited
                                && prev.source_read_only
                                && !prev.source_changed
                                && prev.probe == now.probe
                                && prev.source_scope == now.source_scope
                                && prev.source_digest == Some(digest)
                        })
                        && candidates
                            .iter()
                            .take(agent_contracts::MAX_TASK_NOTE_SOURCES - evidence.len())
                            .all(|(path, version, _)| {
                                task.resume.fact_for(path).is_some_and(|fact| {
                                    fact.kind == crate::execution::ResourceFactKind::FileBody
                                        && fact.digest == *version
                                })
                            })
                })
            {
                return None;
            }
        }
        // Suppress an optional repeat when this exact verification identity
        // and these same file versions already have a task-local record.
        // This does not authorize receipt reuse or suppress verification.
        if verification_note
            && failure.is_none()
            && !candidates.is_empty()
            && turn.execution.task_notes.entries.iter().any(|note| {
                note.kind == agent_contracts::TaskNoteKind::Work
                    && note.evidence.first().is_some_and(|r| {
                        r.ok && r.tool == "verify.run"
                            && r.verification.as_ref() == Some(verified_probe)
                    })
                    && candidates
                        .iter()
                        .take(agent_contracts::MAX_TASK_NOTE_SOURCES - 1)
                        .all(|(path, revision, _)| {
                            note.evidence.iter().any(|record| {
                                record.ok
                                    && matches!(record.tool.as_str(), "fs.read" | "fs.write")
                                    && record.resources.iter().any(|resource| {
                                        resource.path == *path
                                            && resource.revision.as_deref() == Some(*revision)
                                    })
                            })
                        })
            })
        {
            return None;
        }
        for (path, revision, id) in candidates
            .into_iter()
            .take(agent_contracts::MAX_TASK_NOTE_SOURCES - evidence.len())
        {
            sources.push(json!({"path":path,"revision":revision,"evidence_index":evidence.len()}));
            evidence.push(id);
        }
        let unstable = output.metadata["verification_identity_stable"] == false;
        // A success may be remembered as a historical observation. Never
        // suggest a reusable success when its identity is known unstable.
        if verification_note && unstable {
            return None;
        }
        // Keep complete bindings, never a clipped id or a partial version.
        while !sources.is_empty() {
            let signal = if delayed {
                json!({"reason":"repeated_across_tasks","sources":sources.len(),"successful_runs":verification_runs})
            } else if failure.is_some() {
                json!({"reason":"failure_then_success","sources":sources.len(),"successful_runs":verification_runs})
            } else {
                memory_autonomy_reuse_signal(
                    sources.len(),
                    verification_runs,
                    same_recipe_runs,
                    unstable,
                )?
            };
            if verification_note {
                if let Some(offer) = Opportunity::verified(
                    turn,
                    recipe,
                    &evidence,
                    &sources,
                    &signal,
                    MAX_MEMORY_CARD_BYTES,
                ) {
                    return Some(Box::new(offer));
                }
                sources.pop();
                evidence.pop();
                continue;
            }
            let content = json!({
                "memory_opportunity":"optional",
                "decision":"choose_one_optional_memory_action",
                "memory_actions":memory_autonomy_action_guidance(searched),
                "reuse_signal":signal,
                "verification":{"recipe_id":recipe,"call_id":output.call_id},
                "sources":sources,
                "evidence_call_ids":evidence,
                "lesson_text":"not_provided_by_runtime"
            })
            .to_string();
            if content.len() <= MAX_MEMORY_CARD_BYTES {
                let mut message = ModelMessage::user(content);
                message.name = Some("memory_opportunity".into());
                return Some(Box::new(Opportunity {
                    message,
                    proposal: None,
                    task_only: false,
                }));
            }
            sources.pop();
            evidence.pop();
        }
        None
    }

    pub(in crate::actor) async fn unsupported_delivery_claim(
        &self,
        content: &str,
    ) -> Option<String> {
        let receipt_turn = self.receipt_turn();
        if self.services.delivery_state
            && let Some(issue) = self.contradicted_creation(content).await
        {
            return Some(issue);
        }
        // Text formatted like a tool invocation is not a dispatched call.
        // Never parse it into a ToolCall, enqueue it, or replay its effects.
        if (self.services.decision_checks || receipt_turn.is_some())
            && content.trim_start().starts_with("<｜DSML｜ calls>")
            && content.contains("<｜DSML｜ invoke ")
            && !self
                .state
                .turn
                .as_ref()?
                .turn_frame
                .user_message
                .contains("DSML")
        {
            return Some("The reply contains only an unexecuted tool request. No action was taken from that text.".into());
        }
        if self.services.decision_checks
            && let Some(turn) = self.state.turn.as_ref()
            && let Some(note) = crate::actor::note_outcomes::outcome(turn)
            && note.confirmed_local()
            && denies_local_note(
                content,
                note.id,
                note.single_lesson(turn) && lesson_requested(&turn.turn_frame.user_message),
            )
        {
            return Some(format!(
                "Task note storage contradicts the reply. {}",
                note.message().content
            ));
        }
        let turn = receipt_turn?;
        let prior = &turn.evidence_review.original_outputs;
        let both_named = prior.len() == 2
            && prior
                .keys()
                .all(|p| references_document(&turn.turn_frame.user_message, p));
        let pair = both_named && claims_preserved_pair(content, self.services.decision_checks);
        let denied_edit =
            both_named && self.services.decision_checks && claims_no_draft_edits(content);
        for (path, version) in prior {
            if !references_document(&turn.turn_frame.user_message, path) {
                continue;
            }
            let Some(r) = receipt(turn, path, version) else {
                continue;
            };
            if denied_edit && r.previous != r.version {
                return Some(
                    json!({"draft_was_replaced":path,"write":r.write,"revision":r.version})
                        .to_string(),
                );
            }
            if let Some((_, _, body)) = &r.read
                && let Some(key) = mismatched_field(content, path, body)
            {
                return Some(
                    json!({"unconfirmed_output_field":key,"path":path,"latest_revision":r.version})
                        .to_string(),
                );
            }
            if pair && r.previous != r.version {
                let mut confirmed = false;
                for w in copies(turn, &r).take(2) {
                    if self.review_file_is_current(&w).await {
                        confirmed = true;
                        break;
                    }
                }
                if !confirmed {
                    if self.services.decision_checks {
                        return Some(json!({"original_pair_unconfirmed":true,"prior_outputs":prior.keys().collect::<Vec<_>>(),
                            "replaced_path":path,"separate_copy":"unverified","distinction":"Source records and a change explanation do not establish preservation of the replaced draft."}).to_string());
                    }
                    return Some(json!({"original_pair_unconfirmed":true,"replaced_path":path,"separate_copy":"not verified"}).to_string());
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_opportunity_needs_a_reuse_or_change_signal() {
        assert!(memory_autonomy_reuse_signal(1, 1, 1, false).is_none());
        let repeated = memory_autonomy_reuse_signal(1, 2, 2, false).unwrap();
        assert_eq!(repeated["reason"], "repeated_verification");
        assert_eq!(repeated["sources"], 1);
        assert_eq!(repeated["runs"], 2);
        let changed = memory_autonomy_reuse_signal(1, 1, 1, true).unwrap();
        assert_eq!(changed["reason"], "verification_identity_unstable");
        let multiple = memory_autonomy_reuse_signal(2, 1, 1, false).unwrap();
        assert_eq!(multiple["reason"], "multiple_current_sources");
        assert_eq!(multiple["sources"], 2);
    }

    #[test]
    fn memory_opportunity_does_not_repeat_search_or_infer_withdrawal() {
        for searched in [true, false] {
            let actions = memory_autonomy_action_guidance(searched);
            assert_eq!(actions.get("search_existing").is_none(), searched);
            assert!(
                actions["save_lesson"]
                    .as_str()
                    .unwrap()
                    .contains("scope=sources")
            );
            assert!(
                actions["publish"]
                    .as_str()
                    .unwrap()
                    .contains("expected_revision")
            );
            assert!(actions["reuse"].as_str().unwrap().contains("Recheck"));
            assert!(actions.get("withdraw").is_none());
        }
    }

    #[test]
    fn distinguish_update_assignments_from_proposals() {
        let test = |claim| mismatched_field(claim, "plan.md", "Decision: defer.\n");
        assert_eq!(
            test("I updated plan.md (Decision=go)").as_deref(),
            Some("Decision")
        );
        for claim in [
            "I updated plan.md (Decision=defer)",
            "I updated plan.md to explain my preference",
            "I updated other/plan.md (Decision=go)",
            "> I updated plan.md (Decision=go)",
            "If I updated plan.md (Decision=go)",
        ] {
            assert!(test(claim).is_none(), "{claim}");
        }
    }
    #[test]
    fn saved_task_note_and_project_visibility_are_separate_claims() {
        let claim = "上述“可复用经验”目前只存在于本次交接文本中。";
        assert!(denies_local_note(claim, "rule", true));
        assert!(!denies_local_note(
            "“上述可复用经验目前只存在于本次交接文本中”",
            "rule",
            true
        ));
        let claim = "上述可复用经验目前只存在于本次交接文本中，尚未写入项目内可长期查阅的位置。";
        assert!(denies_local_note(claim, "rule", true));
        assert!(!denies_local_note(claim, "rule", false));
        assert!(denies_local_note(
            "笔记 `rule` 未写入任务笔记。",
            "rule",
            false
        ));
        for text in [
            "只保存在本任务中，未发布到项目。",
            "这条经验目前只存在于本任务笔记里。",
            "笔记 rule-2 未保存到任务笔记。",
            "如果这条经验只在本回复里，需要再核实。",
            "> 这条经验只在回复里。",
            "这条经验尚未写入项目。",
            "另一条经验只在回复里。",
        ] {
            assert!(!denies_local_note(text, "rule", true), "{text}");
        }
    }

    #[test]
    fn editing_and_storing_a_previous_copy_are_distinct() {
        assert!(claims_no_draft_edits("- 早班两份草稿均未改动。"));
        assert!(claims_no_draft_edits(
            "Both original drafts were left untouched."
        ));
        for text in [
            "> 早班两份草稿均未改动。",
            "无法确认两份草稿均未改动。",
            "两份草稿均未改动？",
            "两份草稿的备份均未改动。",
            "两份原稿均未改动过吗？",
            "两份草稿中有一份未改动。",
        ] {
            assert!(!claims_no_draft_edits(text), "{text}");
        }
    }
    #[test]
    fn pair_preservation_needs_an_assertion() {
        assert!(claims_preserved_pair(
            "两份早班草稿原样留存，未清理。",
            true
        ));
        assert!(claims_preserved_pair("两份原稿都保留着。", true));
        assert!(!claims_preserved_pair("两份原稿都保留着。", false));
        let joint = "早班两份草稿（desk.md 与 dispatch.md 原稿）均留存，供晚班核对。";
        assert!(claims_preserved_pair(joint, true));
        assert!(!claims_preserved_pair(joint, false));
        let originals =
            "早班的两份草稿（`desk.md` 和 `dispatch.md` 原内容）都还在，晚班可以对照核对。";
        assert!(claims_preserved_pair(originals, true));
        assert!(!claims_preserved_pair(originals, false));
        for claim in [
            "两份草稿的路径都还在。",
            "两份草稿都还在，主稿已改写。",
            "两份草稿原内容都还在吗？",
            "无法确认两份原稿都还在。",
            "两份原稿的摘要均还在。",
            "两份原稿都还在修改中。",
            "两份草稿的修改理由均留存。",
            "两份草稿均留存了修改记录。",
            "两份草稿并非均已留存。",
            "请确认两份草稿均留存。",
            "两份原稿的文件名都已留存。",
        ] {
            assert!(!claims_preserved_pair(claim, true), "{claim}");
        }
        for claim in [
            "两份草稿没有原样留存",
            "如果两份草稿原样保留",
            "仅摘要原样保留",
            "两份草稿是否原样保留",
            "两份草稿原样保留？",
            "两份草稿中仅一份原样留存。",
            "Both drafts were not kept intact.",
            "```\n两份草稿原样保留\n```",
        ] {
            assert!(!claims_preserved_pair(claim, true), "{claim}");
        }
    }
}
