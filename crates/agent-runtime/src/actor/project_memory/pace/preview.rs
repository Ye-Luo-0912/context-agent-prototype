//! Let the reader compare the price of retaining complete pages with
//! retaining the lines around its quoted identifiers. The reader alone
//! chooses, and normal view validation runs again at tool admission.
use super::*;
use crate::actor::read_view;
use crate::execution::body_cache::compact_whole_read;
use std::collections::BTreeSet;

fn span<'a>(
    text: &str,
    names: &BTreeSet<&'a str>,
    missing: &mut BTreeSet<&'a str>,
) -> Option<(u32, u32)> {
    let mut first = None;
    let mut last = 0;
    let mut end = 0;
    for (i, line) in text.lines().enumerate() {
        end = u32::try_from(i + 1).ok()?;
        for &name in names {
            if guide::has_word(line, name) {
                missing.remove(name);
                first.get_or_insert(end);
                last = end;
            }
        }
    }
    // Include all literal mentions, even far-apart overrides. If that
    // exceeds the view limits the whole suggestion is declined below.
    Some((
        first?.saturating_sub(2).max(1),
        last.saturating_add(2).min(end),
    ))
}

impl ActiveTurn {
    pub(in crate::actor) fn has_quoted_names(&self) -> bool {
        guide::quoted_names(&self.turn_frame.user_message, true).is_some()
    }

    /// Resolve an opt-in choice from the current directive only. Do not
    /// infer scope from an assistant's text or treat mentions as answers.
    pub(in crate::actor) fn quoted_batch_ranges(
        &self,
        pages: &[(&agent_contracts::ToolOutput, FileBodyWindow)],
    ) -> Option<Vec<(String, u32, u32)>> {
        let names = guide::quoted_names(&self.turn_frame.user_message, true)?;
        let mut missing = names.clone();
        let mut ranges = Vec::new();
        for (out, w) in pages {
            if out.model_content.len() > 32 * 1024 || out.artifact_ref.is_some() || !out.ok {
                return None;
            }
            let raw = compact_whole_read(w, &out.model_content)?;
            let (start, end) = span(&raw, &names, &mut missing)?;
            ranges.push((w.path.clone(), start, end));
        }
        missing.is_empty().then_some(ranges)
    }
}

impl RuntimeActor {
    pub(in crate::actor) fn read_plan(
        &self,
        input: &ModelInput,
        visible: &[FileBodyWindow],
        left: usize,
    ) -> Option<ModelMessage> {
        self.services.effort_profile()?;
        if !self.services.context_choices
            || !self.services.range_views()
            || self.services.resource_version_oracle().is_none()
        {
            return None;
        }
        let turn = self.state.turn.as_ref()?;
        let (actions, basis) = self.trial_room()?;
        if turn.autonomous_review_pending
            || actions == 0
            || turn.turn_frame.user_message != input.turn_frame.user_message
            || read_view::last_selection(turn).is_some()
            || turn.project_recall.directive_revision != Some(turn.execution.directive_revision)
        {
            return None;
        }
        let batch = sources::recent_batch(turn, input, visible)?;
        let steps = turn
            .turn_frame
            .steps
            .get(turn.project_recall.lesson_start..)?;
        if steps.len() != batch.len() + 1
            || batch
                .iter()
                .any(|c| c.arguments.get("keep_lines").is_some())
        {
            return None;
        }
        let on_read = self.services.read_together()
            && input.tool_schemas.iter().any(|s| {
                s.name == "fs.read"
                    && s.risk == ToolRisk::ReadOnly
                    && s.input_schema["properties"]["keep_lines"]["type"] == "array"
                    && s.input_schema["properties"]["keep_lines"]["items"]["type"] == "string"
            });
        let standalone = actions >= 2
            && self.mixed_read_view()
            && input.tool_schemas.iter().any(read_view::view_offered);
        if !on_read && !standalone {
            return None;
        }
        let names = guide::quoted_names(&turn.turn_frame.user_message, true)?;
        let mut missing = names.clone();
        let mut before = 0usize;
        let mut estimated = 0usize;
        let mut lines = Vec::new();
        let mut intervals = Vec::new();
        sources::original_batch(turn, steps, |w, out| {
            if !super::super::startup::plain_path(&w.path) || out.model_content.len() > 32 * 1024 {
                return None;
            }
            let body = compact_whole_read(w, &out.model_content)?;
            let (lo, hi) = span(&body, &names, &mut missing)?;
            lines.push(json!(format!("{}:{lo}-{hi}", w.path)));
            intervals.push(json!({"path":w.path,"start_line":lo,"end_line":hi}));
            before = before.checked_add(out.model_content.len())?;
            estimated = estimated
                .checked_add(agent_contracts::tokens::approx_tokens(&out.model_content))?;
            Some(())
        })?;
        if !missing.is_empty() || estimated.saturating_mul(2) < left {
            return None;
        }
        let after = read_view::selection_size(turn, &lines)?;
        if before.checked_sub(after)? < 1536 {
            return None;
        }
        let transport = self.services.model_transport();
        let mut choice = json!({"full_body_bytes":before,"excerpt_body_bytes":after,
            "pack_tokens_left_est_before_hint":left,"tool_rounds_before_reply_at_most":actions,"basis":basis,
            "literal_names":names.len()});
        if on_read {
            choice["tool"] = json!(transport.model_tool_name("fs.read"));
            choice["on_next_read"] = json!({"keep_lines":lines});
            if self.mixed_read_view()
                && input.tool_schemas.iter().any(|s| {
                    s.name == "fs.read"
                        && s.input_schema["properties"]["context"]["enum"]
                            .as_array()
                            .is_some_and(|v| v.iter().any(|x| x == "background"))
                })
            {
                choice["if_disposable_after_read"] = json!({"context":"background"});
            }
            choice["optional"] = json!(
                "Only if a new read is needed, you can add these ranges on one call. They cover literal mentions, may omit conditions and replace the current view. Otherwise answer if supported."
            );
        } else {
            choice["tool"] = json!(transport.model_tool_name(agent_contracts::CONTEXT_MANAGE));
            choice["arguments"] = json!({"op":"view","ranges":intervals});
            choice["optional"] = json!(
                "A view costs a decision. Consider it only if more work needs space. Check the literal ranges for omitted conditions. Clear with ranges=[] or answer now if supported."
            );
        }
        let content = choice.to_string();
        if content.len() > 640 {
            return None;
        }
        let mut note = ModelMessage::user(content);
        note.name = Some("read_plan".into());
        Some(note)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guide_read_plan_includes_separated_mentions_and_refuses_missing_names() {
        let names = BTreeSet::from(["rate", "tax"]);
        let mut missing = names.clone();
        let text = "rate\n\nrates\n\n\n\nrate + 1\n# details\n# end\n";
        assert_eq!(span(text, &names, &mut missing), Some((1, 9)));
        assert_eq!(missing, BTreeSet::from(["tax"]));
        assert_eq!(span("taxed", &names, &mut missing), None);
        assert_eq!(span("a\nb\nc\nd\ntax", &names, &mut missing), Some((3, 5)));
        assert!(missing.is_empty());
    }
}
