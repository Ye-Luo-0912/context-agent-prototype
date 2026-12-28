//! One visit begins at a consumed guide. Repacking, restored text, earlier
//! reads, a matching filename and a child's coverage never count as use.
use super::*;
use crate::actor::evidence_review::{admitted_file_window, unique_file_review_source};
use crate::execution::task_notes::guide_history::{Summary, Visit};
use crate::execution::task_notes::guide_outcomes::{
    History, ReadChoice, ReadExtension, Suggestion,
};

// GuideRange::valid limits each file to eight lines. Track just the
// unobserved lines of this consultation, never previous or child bodies.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Gaps([u8; MAX_TASK_NOTE_SOURCES]);

impl Gaps {
    fn files(self) -> u8 {
        self.0.iter().filter(|&&mask| mask != 0).count() as u8
    }

    fn observe(&mut self, index: usize, range: &GuideRange, lo: u32, hi: u32) {
        for line in lo.max(range.start_line)..=hi.min(range.end_line) {
            self.0[index] &= !(1 << (line - range.start_line));
        }
    }

    fn ranges(self, guides: &[GuideRange]) -> Vec<GuideRange> {
        let mut out = Vec::new();
        for (mut bits, r) in self.0.into_iter().zip(guides) {
            while bits != 0 {
                let start = bits.trailing_zeros();
                let len = (bits >> start).trailing_ones();
                let end = start + len - 1;
                out.push(GuideRange {
                    path: r.path.clone(),
                    start_line: r.start_line + start,
                    end_line: r.start_line + end,
                });
                bits &= u8::MAX.checked_shl(end + 1).unwrap_or(0);
            }
        }
        out
    }
}

pub(in crate::actor::project_memory) struct Cursor {
    targets: Vec<GuideRange>,
    suggested: Option<ReadExtension>,
    lookup: usize,
    through: usize,
    remaining: Gaps,
    last_shown: Gaps,
    visit: Visit,
}

pub(in crate::actor::project_memory) struct Step {
    pub alternative: Option<ModelMessage>,
    proposed: Option<ReadExtension>,
    pub prompted: bool,
    assessment: Option<String>,
    pub first: bool,
    pub hint_bytes: u32,
    owner: TaskId,
    guide: ActiveGuide,
    presented: Gaps,
    reads: Vec<(usize, FileBodyWindow)>,
}

impl Cursor {
    pub(in crate::actor::project_memory) fn original_pages(
        &self,
        pages: &[FileBodyWindow],
    ) -> bool {
        !self.visit.dismissed
            && self.targets.len() == usize::from(self.visit.missing)
            && self.targets.len() == pages.len()
            && self.targets.iter().all(|r| {
                pages.iter().any(|w| {
                    w.complete
                        && !w.covers_file
                        && w.path == r.path
                        && w.revision.is_some()
                        && w.start_line == Some(r.start_line)
                        && w.end_line == Some(r.end_line)
                })
            })
    }

    /// The additional window must immediately follow an acknowledged
    /// original set. A simultaneous batch, whole page or disjoint sample
    /// cannot establish that the reader came back for a missing line.
    pub(in crate::actor::project_memory) fn followup(
        &self,
        pages: &[FileBodyWindow],
        tail: &[TurnFrameStep],
    ) -> Option<ReadExtension> {
        let [
            TurnFrameStep::AssistantToolCalls { calls, .. },
            TurnFrameStep::ToolResult {
                output,
                facts: Some(facts),
                disposition: ToolResultDisposition::PersistObservation,
                ..
            },
            rest @ ..,
        ] = tail
        else {
            return None;
        };
        let [call] = calls.as_slice() else {
            return None;
        };
        if call.name != "fs.read"
            || call.id != output.call_id
            || self.visit.dismissed
            || self.visit.missing != self.visit.reached
            || self.targets.len() != usize::from(self.visit.missing)
            || pages.len() != self.targets.len() + 1
            || !rest.iter().all(
                |s| matches!(s,TurnFrameStep::AssistantToolCalls{calls,..} if calls.is_empty()),
            )
            || !call
                .arguments
                .as_object()?
                .keys()
                .all(|k| matches!(k.as_str(), "path" | "start_line" | "end_line"))
        {
            return None;
        }
        let w = admitted_file_window(output, facts)?;
        let (lo, hi) = (w.start_line?, w.end_line?);
        if w.covers_file
            || !pages.contains(&w)
            || call.arguments["path"] != w.path
            || call.arguments["start_line"] != lo
            || call.arguments["end_line"] != hi
        {
            return None;
        }
        let i = self.targets.iter().position(|r| r.path == w.path)?;
        let r = &self.targets[i];
        if hi.saturating_add(1) < r.start_line
            || r.end_line.saturating_add(1) < lo
            || !pages.iter().any(|p| {
                p.path == r.path
                    && p.revision == w.revision
                    && p.start_line == Some(r.start_line)
                    && p.end_line == Some(r.end_line)
            })
        {
            return None;
        }
        let wider = ReadExtension {
            index: i as u8,
            before: r.start_line.saturating_sub(lo).try_into().ok()?,
            after: hi.saturating_sub(r.end_line).try_into().ok()?,
            prompted: self.suggested.is_some(),
        };
        wider.range(&self.targets)?;
        Some(wider)
    }

    /// A page deliberately wider than a single pointer, with all other
    /// pointers read exactly. Whole-file reads are too ambiguous to learn
    /// from. These counters only reach storage through committed outcomes.
    pub(in crate::actor::project_memory) fn extension(
        &self,
        pages: &[FileBodyWindow],
    ) -> Option<ReadExtension> {
        if pages.len() != self.targets.len()
            || usize::from(self.visit.reads) != pages.len()
            || usize::from(self.visit.missing) != pages.len()
            || self.visit.broader != 1
        {
            return None;
        }
        let mut result = None;
        for (index, r) in self.targets.iter().enumerate() {
            let w = pages.iter().find(|w| w.path == r.path)?;
            if !w.complete || w.covers_file {
                return None;
            }
            let before = u8::try_from(r.start_line.checked_sub(w.start_line?)?).ok()?;
            let after = u8::try_from(w.end_line?.checked_sub(r.end_line)?).ok()?;
            if before == 0 && after == 0 {
                continue;
            }
            let change = ReadExtension {
                index: index as u8,
                before,
                after,
                prompted: self.suggested.is_some(),
            };
            change.range(&self.targets)?;
            if result.replace(change).is_some() {
                return None;
            }
        }
        result
    }

    pub(in crate::actor::project_memory) fn choice(
        &self,
        pages: &[FileBodyWindow],
        actual: Option<ReadExtension>,
    ) -> Option<Suggestion> {
        let offered = self.suggested?;
        if usize::from(self.visit.missing) != self.targets.len() {
            return None;
        }
        let choice = if actual
            == Some(ReadExtension {
                prompted: true,
                ..offered
            }) {
            ReadChoice::Suggested
        } else if pages.len() == self.targets.len()
            && usize::from(self.visit.reads) == pages.len()
            && self.targets.iter().all(|r| {
                pages.iter().any(|p| {
                    p.complete
                        && p.path == r.path
                        && p.start_line == Some(r.start_line)
                        && p.end_line == Some(r.end_line)
                })
            })
        {
            ReadChoice::Original
        } else {
            ReadChoice::Other
        };
        Some(Suggestion { offered, choice })
    }

    pub(in crate::actor::project_memory) fn filled(
        &self,
        owner: TaskId,
        key: crate::execution::task_notes::observations::Key,
    ) -> bool {
        self.visit.owner == owner
            && self.visit.key == key
            && !self.visit.dismissed
            && self.visit.missing > 0
            && self.visit.missing == self.visit.reached
    }
}

impl ActiveGuide {
    /// Opening an alternative is not adoption. Only a subsequent direct
    /// whole read of every source can support a new, editable local plan.
    /// `checked_lookup` already revalidated the public head and the tail.
    pub(in crate::actor::project_memory) fn observed_extension(
        &self,
        turn: &ActiveTurn,
        owner: TaskId,
        input: &ModelInput,
        visible: &[FileBodyWindow],
    ) -> Option<TaskNoteRequest> {
        let cursor = self.earlier(turn, owner)?;
        let extra = cursor.suggested?;
        if turn
            .execution
            .task_notes
            .outcomes_for(self.key)
            .kept_original_twice(owner, self.key, extra)
        {
            return None;
        }
        if self.closing
            || self.released
            || turn.autonomous_review_pending
            || cursor.through != self.lookup_step + 1
            || cursor.targets != self.ranges
            || turn.execution.task_notes.guide_learning.paused(self.key)
            || matches!(
                turn.execution
                    .task_notes
                    .guide_preferences
                    .get(owner, self.key),
                Some(agent_contracts::GuideVerdict::Defer | agent_contracts::GuideVerdict::Retire)
            )
        {
            return None;
        }
        let [
            TurnFrameStep::AssistantToolCalls {
                calls,
                response_state: None,
                ..
            },
            results @ ..,
        ] = turn.turn_frame.steps.get(cursor.through..)?
        else {
            return None;
        };
        if results.len() != self.ranges.len()
            || calls.len() != results.len()
            || calls.iter().any(|c| {
                c.name != "fs.read"
                    || c.arguments.get("keep_lines").is_some()
                    || c.arguments.get("context").is_some()
            })
        {
            return None;
        }
        let mut seen = HashSet::new();
        for step in results {
            let TurnFrameStep::ToolResult {
                output,
                facts: Some(f),
                ..
            } = step
            else {
                return None;
            };
            let w = admitted_file_window(output, f)?;
            if !w.covers_file || !visible.contains(&w) || !seen.insert(w.path) {
                return None;
            }
        }
        let mut ranges = self.ranges.clone();
        *ranges.get_mut(usize::from(extra.index))? = extra.range(&self.ranges)?;
        let symbol = subject(&turn.turn_frame.user_message)?;
        let pages = super::super::learning::whole_pages(turn, input, visible);
        let mut matched = false;
        for r in &ranges {
            let page = pages.get(&r.path)?;
            if !seen.contains(&r.path) || r.end_line as usize > page.lines().count() {
                return None;
            }
            matched |= page
                .lines()
                .take(r.end_line as usize)
                .skip(r.start_line as usize - 1)
                .any(|l| has_word(l, symbol));
        }
        if !matched {
            return None;
        }
        plan(
            format!(
                "Selected locations while investigating `{symbol}`. Recheck the current branch and its callers."
            ),
            ranges,
        )
    }

    fn missing(&self, windows: &[FileBodyWindow]) -> Gaps {
        let mut missing = Gaps::default();
        for (i, (r, f)) in self.ranges.iter().zip(&self.dependency.files).enumerate() {
            for line in r.start_line..=r.end_line {
                if !visible_body_windows_cover(
                    windows,
                    &r.path,
                    f.revision.as_deref(),
                    Some(line),
                    Some(line),
                ) {
                    missing.0[i] |= 1 << (line - r.start_line);
                }
            }
        }
        missing
    }

    fn earlier<'a>(&self, turn: &'a ActiveTurn, owner: TaskId) -> Option<&'a Cursor> {
        turn.project_recall.guide_visit.as_deref().filter(|c| {
            c.lookup == self.lookup_step
                && c.visit.owner == owner
                && c.visit.key == self.key
                && !c.visit.dismissed
        })
    }

    fn note(
        &self,
        gaps: Gaps,
        prior: Option<&Summary>,
        inline: bool,
        tool: Option<&str>,
    ) -> Option<ModelMessage> {
        let missing = gaps.files();
        let intervals = gaps.ranges(&self.ranges);
        let mut body = json!({
            "id":self.dependency.note_id,"revision":self.revision,
            "not_in_request":intervals,
            "guidance":"Optional pointers. Read only useful gaps. Search directly if the guide is too narrow."
        });
        if let Some(tool) = tool
            && missing > 0
        {
            body["read_tool"] = json!(tool);
        }
        if missing == 0 {
            body["guidance"] = json!(
                "These locations are already visible. Verify the answer from the current evidence."
            );
        } else if inline && intervals.len() == usize::from(missing) {
            body["keep_lines"] = json!(
                "On each batch read, [\"this\"] marks its own page. [] on a single read dismisses the guide."
            );
        }
        if let Some(s) = prior.filter(|s| s.lookups > 0) {
            if missing > 0 && s.broader_visits > 0 && s.broader_visits * 2 >= s.lookups {
                body["guidance"] = json!(
                    "Earlier visits often needed wider reads. Consider inspecting the surrounding code or searching directly."
                );
            } else if missing > 0 && s.lookups - s.already_visible >= 2 && s.all_gaps_read == 0 {
                body["guidance"] = json!(
                    "No recent visit read all missing ranges. Check relevance before following this route."
                );
            }
            body["prior"] = json!(s);
        }
        super::super::learning::message("source_guide", body)
    }
}

impl RuntimeActor {
    fn guide_extension(
        &self,
        owner: TaskId,
        guide: &ActiveGuide,
        tool: &ToolSpec,
        remaining: usize,
    ) -> Option<(ModelMessage, ReadExtension)> {
        let (extension, support, samples, followups) = History::extension(
            owner,
            guide.key,
            self.state
                .tasks
                .list_records()
                .iter()
                .rev()
                .filter(|t| t.id != owner)
                .map(|t| (t.id, t.resume.task_notes.shared_outcomes(guide.key))),
        )?;
        let mine = self
            .state
            .turn
            .as_ref()?
            .execution
            .task_notes
            .outcomes_for(guide.key);
        if mine.disputed(guide.key, extension) {
            return None;
        }
        let range = extension.range(&guide.ranges)?;
        let props = &tool.input_schema["properties"];
        if tool.risk != agent_contracts::ToolRisk::ReadOnly
            || props["path"]["type"] != "string"
            || props["start_line"]["type"] != "integer"
            || props["end_line"]["type"] != "integer"
        {
            return None;
        }
        let mut body = json!({
            "tool":self.services.model_transport().model_tool_name("fs.read"),
            "read":range, "matching_tasks":support, "eligible_tasks":samples,
            "optional":"Other tasks read these extra lines. Use this range or the original. Earlier choices do not verify the current answer."
        });
        if followups > 0 {
            body["separate_followups"] = json!(followups);
            body["optional"] = json!(
                "Other tasks returned for adjacent lines after reading the original ranges. Consider this combined read if relevant. Verify the current source."
            );
        }
        if let Some(previous) = History::choices(
            owner,
            guide.key,
            extension,
            self.state
                .tasks
                .list_records()
                .iter()
                .rev()
                .filter(|task| task.id != owner)
                .map(|task| (task.id, task.resume.task_notes.shared_outcomes(guide.key))),
        ) {
            body["previous_choices"] = json!(previous);
            if body.to_string().len() > remaining {
                body.as_object_mut()?.remove("previous_choices");
            }
        }
        if mine.kept_original_twice(owner, guide.key, extension) {
            let mut local = body.clone();
            local["recent_original_choices"] = json!(2);
            local["optional"] = json!(
                "This task used the original ranges on two recent questions. Prefer those if sufficient. The wider read remains optional. List task notes to review learning."
            );
            if local.to_string().len() <= remaining {
                body = local;
            }
        }
        Some((
            super::super::learning::message("guide_alternative", body)?,
            extension,
        ))
    }

    pub(in crate::actor::project_memory) fn guide_summary(
        &self,
        turn: &ActiveTurn,
        owner: TaskId,
        key: crate::execution::task_notes::observations::Key,
    ) -> Summary {
        turn.execution.task_notes.visits_for(key).summary(
            owner,
            key,
            self.state
                .tasks
                .list_records()
                .iter()
                .rev()
                .filter(|t| t.id != owner)
                .map(|t| (t.id, t.resume.task_notes.shared_visits(key))),
        )
    }

    pub(in crate::actor::project_memory) fn guide_advice(
        &self,
        owner: TaskId,
        turn: &ActiveTurn,
        guide: ActiveGuide,
        input: &ModelInput,
        visible: &[FileBodyWindow],
    ) -> Option<super::super::learning::Advice> {
        if guide.closing {
            return None;
        }
        let first = turn.turn_frame.steps.len() == guide.lookup_step + 1;
        let previous = guide.earlier(turn, owner);
        // Do not start a late visit after an omitted hint or count a repack twice.
        match (first, previous) {
            (true, None) | (false, Some(_)) => {}
            _ => return None,
        }
        let missing = guide.missing(visible);
        let spec = input.tool_schemas.iter().find(|s| s.name == "fs.read");
        let mut advice = super::super::learning::Advice::default();
        if !guide.released
            && let Some(spec) = spec
            && (first || missing.files() > 0 && previous.is_some_and(|v| v.last_shown != missing))
        {
            let prior = first.then(|| self.guide_summary(turn, owner, guide.key));
            let inline = spec.input_schema["properties"].get("keep_lines").is_some();
            let read_tool = self
                .services
                .deliberate_guides()
                .then(|| self.services.model_transport().model_tool_name("fs.read"));
            advice.review = guide
                .note(missing, prior.as_ref(), inline, read_tool.as_deref())
                .or_else(|| guide.note(missing, None, false, read_tool.as_deref()))
                .or_else(|| guide.note(missing, None, false, None));
            advice.dependency = Some(guide.dependency.clone());
        }

        let ready = previous.is_some_and(|v| v.last_shown.files() > 0) && missing.files() == 0;
        let assessment = if self.services.deliberate_guides()
            && !guide.released
            && (advice.review.is_some() || ready)
            && input.tool_schemas.iter().any(super::management::offered)
        {
            let current = turn
                .execution
                .task_notes
                .guide_preferences
                .get(owner, guide.key);
            let review_reason = if turn.guide_correction_seen(owner, guide.key) {
                Some(super::management::Reason::Correction)
            } else if first && missing.files() > 0 && current.is_none() {
                let local = turn.execution.task_notes.visits_for(guide.key).summary(
                    owner,
                    guide.key,
                    std::iter::empty(),
                );
                (local.dismissed >= 2 && local.all_gaps_read == 0)
                    .then_some(super::management::Reason::Dismissal)
            } else {
                None
            };
            let token = super::management::present(
                &guide,
                self.services
                    .model_transport()
                    .model_tool_name("task.notes"),
                current,
                missing.files() == 0,
                if first {
                    super::management::different_locations(turn, &guide)
                } else {
                    0
                },
                review_reason,
                &mut advice.review,
            );
            if token.is_some() {
                advice.dependency = Some(guide.dependency.clone());
            }
            token
        } else {
            None
        };

        // Pair each candidate window with the exact direct result on the
        // outgoing transcript. Count it only after the consumption ack.
        let mut reads = Vec::new();
        if let Some(cursor) = previous {
            for step in turn.turn_frame.steps.get(cursor.through..)? {
                let TurnFrameStep::ToolResult {
                    output,
                    facts: Some(facts),
                    disposition: ToolResultDisposition::PersistObservation,
                    ..
                } = step
                else {
                    continue;
                };
                let Some(w) = admitted_file_window(output, facts) else {
                    continue;
                };
                if output.artifact_ref.is_some()
                    || !visible.contains(&w)
                    || unique_file_review_source(&turn.turn_frame, &output.call_id).is_none()
                    || !unique_file_review_source(&input.turn_frame, &output.call_id)
                        .is_some_and(|(sent, _)| sent.model_content == output.model_content)
                {
                    continue;
                }
                let index = guide
                    .dependency
                    .files
                    .iter()
                    .position(|f| f.path == w.path && f.revision == w.revision)?;
                reads.push((index, w));
            }
        }
        let alternative = if first
            && self.services.deliberate_guides()
            && !guide.released
            && advice
                .review
                .as_ref()
                .is_some_and(|m| m.name.as_deref() == Some("source_guide"))
            && !matches!(
                turn.execution
                    .task_notes
                    .guide_preferences
                    .get(owner, guide.key),
                Some(agent_contracts::GuideVerdict::Retire | agent_contracts::GuideVerdict::Defer)
            )
            && missing.ranges(&guide.ranges) == guide.ranges
        {
            let remaining = 1536usize.saturating_sub(advice.review.as_ref()?.content.len());
            spec.and_then(|tool| self.guide_extension(owner, &guide, tool, remaining))
                .filter(|(extra, _)| extra.content.len() <= remaining)
        } else {
            None
        };
        let (alternative, proposed) = alternative.unzip();
        advice.guide = Some(Box::new(Step {
            alternative,
            proposed,
            prompted: false,
            assessment,
            owner,
            guide,
            presented: missing,
            reads,
            first,
            hint_bytes: advice.review.as_ref().map_or(0, |m| m.content.len() as u32),
        }));
        Some(advice)
    }
}

impl Step {
    pub(in crate::actor::project_memory) fn consume(self, turn: &mut ActiveTurn) {
        let ack = turn.view_usage.pressure.previous();
        if self.guide.missing(ack) != self.presented {
            return;
        }
        let through = turn.turn_frame.steps.len();
        let previous = self
            .guide
            .earlier(turn, self.owner)
            .filter(|p| !self.first && through > p.through)
            .map(|p| (p.visit.clone(), p.remaining));
        let history = if turn
            .execution
            .task_notes
            .guide_learning
            .paused(self.guide.key)
        {
            &mut turn.project_recall.transient_visits
        } else {
            &mut turn.execution.task_notes.guide_history
        };
        if self.first {
            let visit = Visit {
                owner: self.owner,
                key: self.guide.key,
                missing: self.presented.files(),
                reached: 0,
                reads: 0,
                broader: 0,
                lines: 0,
                outside: 0,
                dismissed: false,
                hint_bytes: self.hint_bytes,
            };
            if self.hint_bytes > 0 && history.observe(None, &visit) {
                if self.hint_bytes > 0 {
                    super::management::consumed(
                        turn,
                        &self.guide,
                        self.assessment,
                        self.presented.files() == 0,
                        &visit,
                        true,
                    );
                }
                turn.project_recall.guide_visit = Some(Box::new(Cursor {
                    targets: self.guide.ranges,
                    suggested: self.proposed.filter(|_| self.prompted),
                    lookup: self.guide.lookup_step,
                    through,
                    remaining: self.presented,
                    last_shown: self.presented,
                    visit,
                }));
            }
            return;
        }
        let Some((mut visit, mut remaining)) = previous else {
            return;
        };
        for (i, w) in self.reads {
            if !ack.contains(&w) {
                continue;
            }
            let (Some(lo), Some(hi)) = (w.start_line, w.end_line) else {
                continue;
            };
            if lo == 0 || hi < lo {
                continue;
            }
            let r = &self.guide.ranges[i];
            let total = u64::from(hi - lo) + 1;
            let inside = hi
                .min(r.end_line)
                .checked_sub(lo.max(r.start_line))
                .map_or(0, |len| u64::from(len) + 1);
            visit.reads += 1;
            visit.lines += total;
            visit.outside += total - inside;
            visit.broader += u8::from(inside > 0 && total > inside);
            remaining.observe(i, r, lo, hi);
        }
        visit.reached = visit.missing - remaining.files();
        visit.dismissed = self.guide.released;
        visit.hint_bytes += self.hint_bytes;
        let Some(cursor) = turn.project_recall.guide_visit.as_mut() else {
            return;
        };
        if history.observe(Some(&cursor.visit), &visit) {
            cursor.visit = visit.clone();
            cursor.through = through;
            cursor.remaining = remaining;
            if self.hint_bytes != 0 || self.presented.files() == 0 {
                cursor.last_shown = self.presented;
            }
            if self.hint_bytes > 0 {
                super::management::consumed(
                    turn,
                    &self.guide,
                    self.assessment,
                    self.presented.files() == 0,
                    &visit,
                    false,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitting_intervals_keeps_all_and_only_missing_lines() {
        let r = GuideRange {
            path: "p.rs".into(),
            start_line: u32::MAX - 7,
            end_line: u32::MAX,
        };
        for mask in 0..=u8::MAX {
            let mut gaps = Gaps::default();
            gaps.0[0] = mask;
            let parts = gaps.ranges(std::slice::from_ref(&r));
            assert!(parts.iter().all(|part| part.path == r.path && part.valid()));
            let wanted = (r.start_line..=r.end_line)
                .filter(|line| mask & (1 << (line - r.start_line)) != 0)
                .collect::<Vec<_>>();
            let shown = parts
                .iter()
                .flat_map(|p| p.start_line..=p.end_line)
                .collect::<Vec<_>>();
            assert_eq!(shown, wanted);
            for p in parts.into_iter().rev() {
                gaps.observe(0, &r, p.start_line, p.end_line);
            }
            assert_eq!(gaps.files(), 0);
        }
    }
}
