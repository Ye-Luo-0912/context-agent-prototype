//! Append one bounded text chunk under an exact observed file revision.
use super::{
    Tool, content_digest, hidden_path_output, is_not_found_error, missing_path_output,
    ordinary_view_blocked,
};
use agent_contracts::{
    AgentError, AgentResult, CancellationToken, Effect, RunId, ToolExecutionFacts,
    ToolFailureClass, ToolOutcome, ToolOutput, ToolRisk, ToolSemanticRole, ToolSpec,
    tool_failure_output,
};
use agent_workspace::{MAX_MUTATION_BYTES, Workspace};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

pub struct AppendTool {
    workspace: Workspace,
}
impl AppendTool {
    pub fn new(workspace: Workspace) -> Self {
        Self { workspace }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    base_revision: String,
    content: String,
}

#[async_trait]
impl Tool for AppendTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec { name:"edit.append".into(), description:"Append one small complete UTF-8 chunk to an existing file under its exact current revision. Use the returned revision for the next chunk. Preserves prior bytes and adds no implicit newline. Use fs.write once to create the file; use edit.replace/patch for earlier corrections.".into(),
            input_schema:json!({"type":"object","additionalProperties":false,"required":["path","base_revision","content"],"properties":{
                "path":{"type":"string","minLength":1,"maxLength":512},
                "base_revision":{"type":"string","pattern":"^[0-9a-f]{64}$"},
                "content":{"type":"string","minLength":1,"maxLength":8192}
            }}),risk:ToolRisk::WorkspaceWrite,output_budget:None,roles:vec![ToolSemanticRole::Mutate] }
    }
    async fn execute(
        &self,
        _run: RunId,
        call_id: &str,
        arguments: Value,
        context: Option<agent_contracts::OperationEffectContext>,
        cancel: CancellationToken,
    ) -> AgentResult<ToolOutcome> {
        let args: Args = serde_json::from_value(arguments)
            .map_err(|e| AgentError::InvalidRequest(format!("edit.append args: {e}")))?;
        if args.content.is_empty() || args.content.chars().count() > 8192 {
            return Err(AgentError::InvalidRequest(
                "edit.append needs 1..8192 content characters".into(),
            ));
        }
        if cancel.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        if ordinary_view_blocked(&args.path) {
            return Ok(ToolOutcome::Value(hidden_path_output(
                call_id,
                "edit.append",
                &args.path,
            )));
        }
        let mut snapshots = match self
            .workspace
            .begin_existing_mutations(
                "edit.append",
                "append",
                std::slice::from_ref(&args.path),
                MAX_MUTATION_BYTES,
            )
            .await
        {
            Ok(s) => s,
            Err(e) if is_not_found_error(&e) => {
                return Ok(ToolOutcome::Value(
                    missing_path_output(&self.workspace, call_id, "edit.append", &args.path).await,
                ));
            }
            Err(e) => return Err(e),
        };
        let snapshot = snapshots.pop().expect("one append snapshot");
        let path = snapshot.relative_path().to_owned();
        let previous = snapshot.revision().to_string();
        let (transaction, mut bytes) = snapshot.into_parts();
        if args.base_revision != previous {
            return Ok(ToolOutcome::Value(tool_failure_output(call_id,"edit.append",ToolFailureClass::StaleRevision,
                "Append refused: stale revision","File changed. Read the current revision and tail before deciding whether this chunk is still missing.",
                json!({"path":path,"revision":previous,"changed":false}))
                .with_native_execution_facts(ToolExecutionFacts::from_resource_touches([(path.as_str(),Some(previous))])
                    .with_mutation_bound(false).with_verification(false))));
        }
        std::str::from_utf8(&bytes).map_err(|_| {
            AgentError::InvalidRequest("edit.append target must be UTF-8 text".into())
        })?;
        let before_bytes = bytes.len();
        if before_bytes.saturating_add(args.content.len()) > MAX_MUTATION_BYTES {
            return Err(AgentError::InvalidRequest(
                "edit.append result exceeds workspace mutation limit".into(),
            ));
        }
        bytes.extend_from_slice(args.content.as_bytes());
        if cancel.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        let revision = content_digest(&bytes);
        let effect: Box<dyn Effect> = Box::new(match context {
            Some(context) => {
                transaction
                    .prepare_with_effect_context(&bytes, context)
                    .await?
            }
            None => transaction.prepare(&bytes).await?,
        });
        let output=ToolOutput {call_id:call_id.into(),tool_name:"edit.append".into(),ok:true,
            summary:format!("appended {} bytes to {path}",args.content.len()),
            model_content:format!("Chunk appended exactly once; revision {revision}; total_bytes={}. Use this revision for the next chunk; no prior body is repeated.",bytes.len()),
            artifact_ref:None,metadata:json!({"path":path,"previous_revision":args.base_revision,"revision":revision,"changed":true,"appended_bytes":args.content.len(),"total_bytes":bytes.len()})}
            .with_native_execution_facts(ToolExecutionFacts::from_resource_touches([(path.as_str(),Some(revision))]).with_mutation_bound(true).with_verification(false));
        Ok(ToolOutcome::PreparedEffect { output, effect })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn args(revision: &str, content: &str) -> Value {
        json!({"path":"report.md","base_revision":revision,"content":content})
    }
    #[tokio::test]
    async fn append_stages_atomically_preserves_exact_bytes_and_refuses_repeated_old_revision() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.md");
        let original = "标题\r\nno-final-newline";
        std::fs::write(&path, original).unwrap();
        let tool = AppendTool::new(Workspace::open(dir.path()).await.unwrap());
        let revision = content_digest(original.as_bytes());
        let chunk = "\n第二段\n```python\nx = 1\n```\n";
        let ToolOutcome::PreparedEffect { effect, .. } = tool
            .execute(
                RunId::new(),
                "rollback",
                args(&revision, chunk),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap()
        else {
            panic!("staged")
        };
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        effect.rollback("test rollback").await.unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        let ToolOutcome::PreparedEffect { effect, output } = tool
            .execute(
                RunId::new(),
                "append",
                args(&revision, chunk),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap()
        else {
            panic!("staged")
        };
        assert!(matches!(
            effect.commit().await,
            agent_contracts::EffectReceipt::Applied { .. }
        ));
        let expected = format!("{original}{chunk}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
        assert_eq!(
            output.metadata["revision"],
            content_digest(expected.as_bytes())
        );
        assert!(!output.model_content.contains("标题"));
        let ToolOutcome::Value(refused) = tool
            .execute(
                RunId::new(),
                "repeat",
                args(&revision, chunk),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap()
        else {
            panic!("stale")
        };
        assert_eq!(
            refused.failure_class(),
            Some(ToolFailureClass::StaleRevision)
        );
        assert_eq!(
            refused
                .native_execution_facts()
                .unwrap()
                .may_mutate_workspace(),
            Some(false)
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    }
    #[tokio::test]
    async fn append_refuses_cancel_binary_missing_and_oversize_without_changing_target() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.md");
        let tool = AppendTool::new(Workspace::open(dir.path()).await.unwrap());
        let ToolOutcome::Value(missing) = tool
            .execute(
                RunId::new(),
                "missing",
                args(&"0".repeat(64), "x"),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap()
        else {
            panic!("missing")
        };
        assert!(!missing.ok);
        assert!(!path.exists());
        std::fs::write(&path, [0xff]).unwrap();
        assert!(
            tool.execute(
                RunId::new(),
                "binary",
                args(&content_digest(&[0xff]), "x"),
                None,
                CancellationToken::new()
            )
            .await
            .is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), [0xff]);
        std::fs::write(&path, "seed").unwrap();
        let revision = content_digest(b"seed");
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(matches!(
            tool.execute(RunId::new(), "cancel", args(&revision, "x"), None, cancel)
                .await,
            Err(AgentError::Cancelled)
        ));
        assert!(
            tool.execute(
                RunId::new(),
                "large",
                args(&revision, &"x".repeat(8193)),
                None,
                CancellationToken::new()
            )
            .await
            .is_err()
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "seed");
    }
}
