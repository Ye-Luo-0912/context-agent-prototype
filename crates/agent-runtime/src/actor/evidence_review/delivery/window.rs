//! End-of-budget file facts. Never turn tool-shaped text into an action,
//! infer acceptance, or use absence at an earlier read as present proof.
use super::*;
use agent_contracts::path_exactly_in_directive;
use std::collections::BTreeSet;

fn missing(frame: &TurnFrame) -> Vec<&str> {
    let mut touched = BTreeSet::new();
    let mut absent = Vec::new();
    for step in frame.steps.iter().rev() {
        let TurnFrameStep::ToolResult { output, facts, .. } = step else {
            continue;
        };
        let Some(facts) = facts else {
            break;
        };
        if facts.may_mutate_workspace() != Some(false) {
            break;
        }
        if let Some(path) = facts.observed_absence()
            && touched.insert(path)
            && output.tool_name == "fs.read"
            && !output.ok
            && output.native_execution_facts().is_some()
            && path.len() <= 256
            && path_exactly_in_directive(&frame.user_message, path)
        {
            absent.push(path);
            if absent.len() == 4 {
                break;
            }
        }
        touched.extend(facts.resource_touches().iter().map(|t| t.path.as_str()));
    }
    absent
}

fn claims_created(content: &str, path: &str) -> bool {
    assertions(content).any(|line| {
        let line = line.replace("**", "").replace('`', "");
        if !path_exactly_in_directive(&line, path) {
            return false;
        }
        let lower = line.replace(path, "<file>").to_ascii_lowercase();
        let text = lower.trim().trim_start_matches("- ");
        let text = text.strip_prefix("status: ").unwrap_or(text);
        if [
            " not ",
            " never ",
            " would ",
            " if ",
            "example",
            "previously",
            "未写",
            "没有",
            "如果",
            "假设",
            "示例",
            "此前",
            "之前",
            "曾经",
        ]
        .iter()
        .any(|s| text.contains(s))
        {
            return false;
        }
        [
            "<file> was created",
            "<file> has been created",
            "<file> is written",
            "i created <file>",
            "i wrote <file>",
            "i have written <file>",
            "i've written <file>",
            "已创建<file>",
            "已创建 <file>",
            "<file>已创建",
            "<file> 已创建",
            "已写入<file>",
            "已写入 <file>",
        ]
        .iter()
        .any(|prefix| {
            text.strip_prefix(prefix).is_some_and(|tail| {
                tail.is_empty()
                    || tail.starts_with(['.', ',', '，', '（', '('])
                    || tail.starts_with(" with ")
                    || tail.starts_with(" for ")
            })
        })
    })
}

impl RuntimeActor {
    pub(in crate::actor) fn delivery_state_note(&self, input: &ModelInput) -> Option<ModelMessage> {
        let turn = self.state.turn.as_ref()?;
        let left = self.decision_round_limit().saturating_sub(turn.model_round);
        if left > 1 || turn.turn_frame.steps.is_empty() {
            return None;
        }
        let frame = &turn.turn_frame;
        let absent = missing(frame);
        let mut writes = Vec::new();
        let mut attempts = 0usize;
        let mut seen = BTreeSet::new();
        for step in frame.steps.iter().rev() {
            let TurnFrameStep::ToolResult {
                output,
                facts: Some(facts),
                ..
            } = step
            else {
                continue;
            };
            if output.tool_name != "fs.write" {
                continue;
            }
            attempts += 1;
            let [touch] = facts.resource_touches() else {
                continue;
            };
            let path = &touch.path;
            if writes.len() >= 3
                || !seen.insert(path)
                || path.len() > 256
                || !path_exactly_in_directive(&frame.user_message, path)
            {
                continue;
            }
            if let Some(r) = receipt(turn, path, "") {
                writes.push(json!({"path":path,"version":r.version,
                    "complete_readback_observed":r.read.is_some()}));
            }
        }
        // Speak only about observations in this turn. Other tools and
        // earlier turns may have changed the same workspace.
        let mut data = json!({"fs_write_available_now":input.tool_schemas.iter().any(|s|s.name=="fs.write"),
            "fs_write_results_this_turn":attempts,"named_write_receipts":writes,
            "named_missing_at_read":absent});
        if data.to_string().len() > 1024 {
            data = json!({"fs_write_results_this_turn":attempts,"file_details_omitted":true});
        }
        let mut note = ModelMessage::user(data.to_string());
        note.name = Some("file_delivery_state".into());
        Some(note)
    }

    pub(super) async fn contradicted_creation(&self, content: &str) -> Option<String> {
        let path = missing(&self.state.turn.as_ref()?.turn_frame)
            .into_iter()
            .find(|path| claims_created(content, path))?
            .to_owned();
        let oracle = self.services.resource_version_oracle()?;
        let checks = crate::execution::check_resource_revisions_until(
            oracle,
            vec![path.clone()],
            tokio::time::Instant::now() + crate::actor::revalidation::REVALIDATION_TIMEOUT,
        )
        .await;
        if matches!(checks.get(&path), Some(Ok(None))) {
            Some(json!({"missing_at_delivery":path,"creation_unconfirmed":true}).to_string())
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_direct_positive_file_claims_are_compared() {
        for text in [
            "**Status:** `report.txt` was created with this content.",
            "I wrote report.txt.",
            "已创建 report.txt。",
        ] {
            assert!(claims_created(text, "report.txt"), "{text}");
        }
        for text in [
            "I wrote other/report.txt.",
            "I wrote report.txt.bak.",
            "I wrote report.txt previously.",
            "I wrote report.txt if allowed.",
            "report.txt was not created.",
            "If I wrote report.txt, then the check failed.",
            "I would have written report.txt.",
            "```\nI created report.txt.\n```",
            "> I wrote report.txt.",
            "示例，已创建 report.txt。",
            "文件 report.txt 没有写入。",
        ] {
            assert!(!claims_created(text, "report.txt"), "{text}");
        }
    }
}
