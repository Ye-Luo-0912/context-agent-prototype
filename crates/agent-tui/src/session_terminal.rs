//! Foreground approval UI. Core owns admission, request identity, cancellation and timeout.

use agent_contracts::ApprovalDecision;
use agent_core::{ApprovalBroker, ApprovalRequest, InteractiveApprovalGate};
use anyhow::Context;
use std::fmt::Write as _;
use std::io::{BufRead, Read, Write};
use std::path::Path;
use tokio::sync::{broadcast, oneshot};
use tool_runtime::VerificationRecipes;

fn question(
    request: &ApprovalRequest,
    recipes: &VerificationRecipes,
    workspace: &Path,
) -> anyhow::Result<String> {
    let mut detail = super::approval_value(request);
    detail["workspace"] = serde_json::to_value(workspace)?;
    if request.call.name == "verify.run"
        && let Some(recipe) = request.call.arguments["recipe_id"]
            .as_str()
            .and_then(|id| recipes.get(id))
    {
        detail["registered_command"] =
            serde_json::json!({"argv":recipe.argv,"cwd":recipe.cwd,"sandbox":recipe.sandbox});
    }
    // JSON quotes embedded newlines and ESC. Also render Unicode terminal and
    // direction controls literally so a tool argument cannot redraw the question.
    let mut text = String::new();
    for ch in serde_json::to_string(&detail)?.chars() {
        if ch.is_control()
            || matches!(ch, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            write!(&mut text, "\\u{:04x}", ch as u32)?;
        } else {
            text.push(ch);
        }
    }
    Ok(text)
}

fn ask(
    input: &mut impl BufRead,
    output: &mut impl Write,
    detail: &str,
) -> std::io::Result<ApprovalDecision> {
    writeln!(output, "\nApproval requested\n{detail}")?;
    write!(output, "Allow this action? [y/N] ")?;
    output.flush()?;
    let mut answer = Vec::new();
    Read::by_ref(input)
        .take(64)
        .read_until(b'\n', &mut answer)?;
    if !answer.ends_with(b"\n") {
        if answer.len() == 64 {
            input.skip_until(b'\n')?;
        }
        return Ok(ApprovalDecision::Deny);
    }
    let answer = answer.trim_ascii();
    Ok(
        if answer.eq_ignore_ascii_case(b"y") || answer.eq_ignore_ascii_case(b"yes") {
            ApprovalDecision::Allow
        } else {
            ApprovalDecision::Deny
        },
    )
}

pub(super) async fn serve(
    broker: &ApprovalBroker,
    gate: &InteractiveApprovalGate,
    recipes: &VerificationRecipes,
    workspace: &Path,
) -> anyhow::Result<()> {
    let mut notices = broker.subscribe();
    loop {
        let Some(request) = broker.pending().await.into_iter().next() else {
            match notices.recv().await {
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => anyhow::bail!("approval broker closed"),
            }
        };
        let detail = question(&request, recipes, workspace)?;
        let (tx, rx) = oneshot::channel();
        // One question at a time. A terminal reader cannot hold the actor's
        // control lane or the stderr lock while shutdown is reporting its result.
        std::thread::Builder::new()
            .name("session-approval".into())
            .spawn(move || {
                let _ = tx.send(ask(
                    &mut std::io::stdin().lock(),
                    &mut std::io::stderr(),
                    &detail,
                ));
            })?;
        let answer = rx.await.context("terminal approval reader stopped")?;
        let decision = answer.as_ref().copied().unwrap_or(ApprovalDecision::Deny);
        if !gate.respond(&request.request_id, decision).await {
            eprintln!("That approval request expired or was cancelled.");
        }
        answer?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_operator_sees_the_bound_workspace_and_recipe_command_as_literal_data() {
        let recipe = tool_runtime::VerificationRecipe::new(
            "test",
            "Run the tests",
            "v1",
            vec!["node".into(), "--test".into()],
        )
        .unwrap();
        let recipes = VerificationRecipes::new(vec![recipe]).unwrap();
        let request = ApprovalRequest {
            request_id: "one-request".into(),
            call: agent_contracts::ToolCall {
                id: "one-call".into(),
                name: "verify.run".into(),
                arguments: serde_json::json!({"recipe_id":"test"}),
            },
            spec: agent_contracts::ToolSpec {
                name: "verify.run".into(),
                description: String::new(),
                input_schema: serde_json::json!({}),
                roles: vec![],
                output_budget: None,
                risk: agent_contracts::ToolRisk::ProcessExecution,
            },
        };
        let workspace = Path::new("project\u{202e}\u{001b}");
        let text = question(&request, &recipes, workspace).unwrap();
        assert!(!text.contains('\u{202e}') && !text.contains('\u{001b}'));
        let detail: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(detail["request_id"], "one-request");
        assert_eq!(detail["workspace"], serde_json::json!(workspace));
        assert_eq!(
            detail["registered_command"]["argv"],
            serde_json::json!(["node", "--test"])
        );
    }

    #[test]
    fn only_an_explicit_complete_answer_approves_the_current_prompt() {
        for (input, expected) in [
            (&b"yes\n"[..], ApprovalDecision::Allow),
            (&b" Y\r\n"[..], ApprovalDecision::Allow),
            (&b"\n"[..], ApprovalDecision::Deny),
            (&b"yes"[..], ApprovalDecision::Deny),
            (&b""[..], ApprovalDecision::Deny),
            (&b"yes, later\n"[..], ApprovalDecision::Deny),
        ] {
            assert_eq!(
                ask(&mut &input[..], &mut Vec::new(), "detail").unwrap(),
                expected
            );
        }
        let long = format!("{}yes\nno\n", "x".repeat(64));
        let mut input = long.as_bytes();
        assert_eq!(
            ask(&mut input, &mut Vec::new(), "first").unwrap(),
            ApprovalDecision::Deny
        );
        assert_eq!(input, b"no\n");
    }
}
