//! Let the reader compare the price of retaining complete pages with
//! retaining the lines around its quoted identifiers. The reader alone
//! chooses, and normal view validation runs again at tool admission.
use super::*;
use crate::actor::read_view;
use crate::execution::body_cache::compact_whole_read;
use std::collections::BTreeSet;

/// Look for a call-shaped name in a chosen interval that occurs again
/// outside it. There is no parser or claim that either site is a definition.
/// Return only the outer span, including up to two lines on each side.
fn outside_calls(text: &str, lo: u32, hi: u32) -> Option<(u32, u32)> {
    fn names(line: &str) -> impl Iterator<Item = &str> {
        line.match_indices('(').filter_map(|(i, _)| {
            let word = line[..i]
                .trim_end()
                .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
                .next()?;
            ((3..=64).contains(&word.len())
                && word.starts_with(|c: char| c.is_alphabetic() || c == '_'))
            .then_some(word)
        })
    }
    let mut inside = BTreeSet::new();
    for line in text
        .lines()
        .skip((lo - 1) as usize)
        .take((hi - lo + 1) as usize)
    {
        for name in names(line) {
            inside.insert(name);
            if inside.len() > 64 {
                return None;
            }
        }
    }
    if inside.is_empty() {
        return None;
    }
    let mut expanded = (u32::MAX, 0u32);
    let mut end = 0;
    for (i, line) in text.lines().enumerate() {
        end = u32::try_from(i + 1).ok()?;
        if !(lo..=hi).contains(&end) && names(line).any(|w| inside.contains(w)) {
            expanded.0 = expanded.0.min(end.saturating_sub(2).max(1));
            expanded.1 = expanded.1.max(end.saturating_add(2));
        }
    }
    expanded.1 = expanded.1.min(end);
    (expanded.0 <= expanded.1).then_some(expanded)
}

impl ActiveTurn {
    /// Subordinate to coverage, existing constraints and the ordinary reply
    /// reserve. Omit an unaffordable expansion rather than providing a
    /// partially valid read command.
    pub(in crate::actor) fn quoted_gap(
        &self,
        input: &ModelInput,
        visible: &[FileBodyWindow],
        selected: &[FileBodyWindow],
    ) -> Option<serde_json::Value> {
        let start = self
            .project_recall
            .directive_start(self.execution.directive_revision)?;
        let steps = self.turn_frame.steps.get(start..)?;
        let calls = sources::recent_batch(self, input, visible)?;
        if calls.len() != selected.len()
            || steps.len() != calls.len() + 1
            || input.turn_frame.user_message != self.turn_frame.user_message
            || calls.iter().any(|c| {
                c.arguments["keep_lines"] != json!(["quoted"])
                    && self
                        .view_usage
                        .pending_plan
                        .as_ref()
                        .map(|v| v.name.as_str())
                        .is_none_or(|name| c.arguments["keep_lines"] != json!(["plan", name]))
            })
            || !input.tool_schemas.iter().any(|s| {
                s.name == "fs.read"
                    && s.risk == ToolRisk::ReadOnly
                    && s.input_schema["properties"]["keep_lines"]["items"]["type"] == "string"
            })
        {
            return None;
        }
        let mut prior = Vec::new();
        let mut wider = Vec::new();
        let mut changes = Vec::new();
        let mut separate = None;
        sources::original_batch(self, steps, |w, out| {
            if !super::super::startup::plain_path(&w.path) || out.model_content.len() > 32 * 1024 {
                return None;
            }
            let (i, original) = selected
                .iter()
                .enumerate()
                .find(|(_, o)| o.path == w.path && o.revision == w.revision)?;
            let (a, b) = (original.start_line?, original.end_line?);
            if a == 0 || a > b || b > w.end_line? {
                return None;
            }
            let body = compact_whole_read(w, &out.model_content)?;
            let (lo, hi) = if let Some((first, last)) = outside_calls(&body, a, b) {
                let span = (a.min(first), b.max(last));
                changes.push([i as u32, span.0, span.1]);
                separate = Some(json!(format!("{}:{first}-{last}", w.path)));
                span
            } else {
                (a, b)
            };
            prior.push(json!(format!("{}:{a}-{b}", w.path)));
            wider.push(json!(format!("{}:{lo}-{hi}", w.path)));
            Some(())
        })?;
        if changes.is_empty() {
            return None;
        }
        let before = read_view::selection_size(self, &prior)?;
        let mut detail = if let Some(after) = read_view::selection_size(self, &wider) {
            json!({"on_next_read":{"keep_lines":wider},"excerpt_bytes":[before,after]})
        } else {
            json!({"wider_ranges_do_not_fit":true,"file_index_and_span":changes})
        };
        // Do not choose between gaps on several pages. A separate
        // interval is useful only if it individually fits and saves room.
        if changes.len() == 1
            && let Some(extra) = separate
            && let Some(bytes) = read_view::price_extra(self, selected, &extra)
            && detail
                .get("excerpt_bytes")
                .is_none_or(|v| v[1].as_u64().is_some_and(|n| n >= bytes as u64 + 512))
        {
            detail["separate"] = json!({"keep_lines":["also",extra],"total_excerpt_bytes":bytes});
        }
        if let Some((_, total, cached)) = self
            .project_recall
            .prior_parent_cache
            .filter(|(rev, _, _)| *rev == self.execution.directive_revision)
        {
            detail["previous_parent_input"] = json!({"total":total,"cached":cached});
        }
        Some(detail)
    }
}

fn literal_span<'a>(
    text: &str,
    names: &BTreeSet<&'a str>,
    missing: &mut BTreeSet<&'a str>,
) -> Option<(u32, u32, u32)> {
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
    Some((first?, last, end))
}

fn span<'a>(
    text: &str,
    names: &BTreeSet<&'a str>,
    missing: &mut BTreeSet<&'a str>,
) -> Option<(u32, u32)> {
    let (first, last, end) = literal_span(text, names, missing)?;
    Some((
        first.saturating_sub(2).max(1),
        last.saturating_add(2).min(end),
    ))
}

/// The future view has a smaller per-file limit than a turn selection.
/// Trim padding only. A distant literal hit cannot be silently omitted.
fn planned_span<'a>(
    text: &str,
    names: &BTreeSet<&'a str>,
    missing: &mut BTreeSet<&'a str>,
) -> Option<(u32, u32)> {
    use crate::execution::read_views::MAX_EXCERPT_LINES;
    let (first, last, end) = literal_span(text, names, missing)?;
    let spare = MAX_EXCERPT_LINES.checked_sub(last - first + 1)?;
    let left = first.saturating_sub(1).min(2).min(spare.div_ceil(2));
    let right = end.saturating_sub(last).min(2).min(spare - left);
    let left = first.saturating_sub(1).min(2).min(spare - right);
    Some((first - left, last + right))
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
        planning: bool,
    ) -> Option<Vec<(String, u32, u32)>> {
        let names = guide::quoted_names(&self.turn_frame.user_message, true)?;
        let mut missing = names.clone();
        let mut ranges = Vec::new();
        for (out, w) in pages {
            if out.model_content.len() > 32 * 1024 || out.artifact_ref.is_some() || !out.ok {
                return None;
            }
            let raw = compact_whole_read(w, &out.model_content)?;
            let (start, end) = if planning {
                let (first, last) = planned_span(&raw, &names, &mut missing)?;
                let c = crate::execution::read_views::Citation {
                    slot: ranges.len(),
                    first,
                    last,
                };
                if !crate::actor::view_evidence::can_plan(w, &out.model_content, c) {
                    return None;
                }
                (first, last)
            } else {
                span(&raw, &names, &mut missing)?
            };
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
    fn guide_planned_span_sheds_only_padding_and_keeps_all_mentions() {
        let names = BTreeSet::from(["price"]);
        for first in 1..=14 {
            for last in first..=20 {
                let text = (1..=22)
                    .map(|n| {
                        if n == first || n == last {
                            "price"
                        } else {
                            "x"
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let choice = planned_span(&text, &names, &mut names.clone());
                if last - first >= 9 {
                    assert!(choice.is_none());
                } else {
                    let (a, b) = choice.unwrap();
                    assert!(
                        a > 0
                            && a <= first
                            && last <= b
                            && b <= 22
                            && b - a < 9
                            && first - a <= 2
                            && b - last <= 2
                    );
                }
            }
        }
    }

    #[test]
    fn guide_read_plan_tracks_the_outside_span_on_either_side() {
        let code = "def check(x):\n1\n2\n3\n4\n5\n6\n7\ncheck(x)\n9\n10\n";
        assert_eq!(outside_calls(code, 1, 3), Some((7, 11)));
        assert_eq!(outside_calls(code, 8, 10), Some((1, 3)));
        assert_eq!(outside_calls(code, 1, 10), None);
    }

    #[test]
    fn guide_read_plan_expands_repeated_names_without_asserting_an_override() {
        let repeated_calls = |code: &str, lo: u32, hi: u32| {
            outside_calls(code, lo, hi).map(|(a, b)| (lo.min(a), hi.max(b)))
        };
        let s = "def assign(weekend):\n return 'x'\n\n\nprior = assign\ndef assign(flag):\n return prior(flag)\n";
        assert_eq!(repeated_calls(s, 1, 2), Some((1, 7)));
        assert_eq!(repeated_calls(s, 6, 7), Some((1, 7)));
        assert_eq!(repeated_calls(s, 1, 7), None);
        assert_eq!(
            repeated_calls("pick(x)\nrepick(x)\npickable(a)\npick", 1, 1),
            None
        );
        assert_eq!(
            repeated_calls("展示路径(a)\n\n\n展示路径 (b)", 1, 1),
            Some((1, 4))
        );
    }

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
