//! Revision-checked JSON Pointer replacement using the existing workspace
//! transaction and Core effect path. No text-anchor guessing or hidden writes.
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
use serde::{
    Deserialize,
    de::{self, MapAccess, SeqAccess, Visitor},
};
use serde_json::{Value, json};
use std::fmt;

pub struct JsonEditTool {
    workspace: Workspace,
}
impl JsonEditTool {
    pub fn new(workspace: Workspace) -> Self {
        Self { workspace }
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    base_revision: String,
    hunks: Vec<Hunk>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Hunk {
    pointer: String,
    new: String,
}

// Reject duplicate object members and numbers whose parsing could silently
// round an out-of-range integer/decimal. This first slice supports integer
// JSON numbers; strings, arrays, objects, bool and null remain unchanged.
struct Strict(Value);
impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Strict;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("JSON with unique keys and integer numbers")
            }
            fn visit_bool<E: de::Error>(self, v: bool) -> Result<Strict, E> {
                Ok(Strict(Value::Bool(v)))
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Strict, E> {
                Ok(Strict(v.into()))
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Strict, E> {
                Ok(Strict(v.into()))
            }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Strict, E> {
                Err(E::custom(
                    "non-integer or out-of-range JSON numbers are unsupported; use a text edit to preserve exact numeric representation",
                ))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Strict, E> {
                Ok(Strict(Value::String(v.into())))
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<Strict, E> {
                Ok(Strict(Value::String(v)))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Strict, E> {
                Ok(Strict(Value::Null))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Strict, A::Error> {
                let mut items = vec![];
                while let Some(Strict(value)) = seq.next_element()? {
                    items.push(value);
                }
                Ok(Strict(Value::Array(items)))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Strict, A::Error> {
                let mut items = serde_json::Map::new();
                while let Some(key) = map.next_key::<String>()? {
                    if items.contains_key(&key) {
                        return Err(de::Error::custom("duplicate JSON object key"));
                    }
                    let Strict(value) = map.next_value()?;
                    items.insert(key, value);
                }
                Ok(Strict(Value::Object(items)))
            }
        }
        deserializer.deserialize_any(V)
    }
}
fn parse(text: &str) -> Result<Value, String> {
    serde_json::from_str::<Strict>(text)
        .map(|v| v.0)
        .map_err(|e| e.to_string())
}
fn valid_pointer(pointer: &str) -> bool {
    if pointer.len() > 256 || !pointer.is_empty() && !pointer.starts_with('/') {
        return false;
    }
    let mut bytes = pointer.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'~' && !matches!(bytes.next(), Some(b'0' | b'1')) {
            return false;
        }
    }
    true
}

#[async_trait]
impl Tool for JsonEditTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec{name:"edit.json".into(),description:"Replace existing JSON nodes by RFC6901 pointer under an exact fs.read base_revision. hunks[].new is a JSON-encoded value string. All changes stage atomically; formatting/key order may change. Duplicate keys and non-integer numbers are refused to avoid silent data loss.".into(),
            input_schema:json!({"type":"object","additionalProperties":false,"required":["path","base_revision","hunks"],"properties":{
                "path":{"type":"string","minLength":1,"maxLength":512},
                "base_revision":{"type":"string","pattern":"^[0-9a-f]{64}$"},
                "hunks":{"type":"array","minItems":1,"maxItems":16,"items":{"type":"object","additionalProperties":false,"required":["pointer","new"],"properties":{
                    "pointer":{"type":"string","maxLength":256,"description":"Existing node pointer, e.g. /items/0/ids; escape ~ as ~0 and / as ~1. Empty replaces root."},
                    "new":{"type":"string","maxLength":8192,"description":"One valid JSON value encoded as text, e.g. [\"id-1\"] or \"a string\""}
                }}}
            }}),risk:ToolRisk::WorkspaceWrite,output_budget:None,roles:vec![ToolSemanticRole::Mutate]}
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
            .map_err(|e| AgentError::InvalidRequest(format!("edit.json args: {e}")))?;
        if args.hunks.is_empty()
            || args.hunks.len() > 16
            || args
                .hunks
                .iter()
                .any(|h| !valid_pointer(&h.pointer) || h.new.chars().count() > 8192)
        {
            return Err(AgentError::InvalidRequest(
                "edit.json requires 1..16 valid pointers and bounded JSON value strings".into(),
            ));
        }
        let values = args
            .hunks
            .iter()
            .map(|h| parse(&h.new))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| AgentError::InvalidRequest(format!("edit.json new value: {e}")))?;
        if cancel.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        if ordinary_view_blocked(&args.path) {
            return Ok(ToolOutcome::Value(hidden_path_output(
                call_id,
                "edit.json",
                &args.path,
            )));
        }
        let mut snapshots = match self
            .workspace
            .begin_existing_mutations(
                "edit.json",
                "json-replace",
                std::slice::from_ref(&args.path),
                MAX_MUTATION_BYTES,
            )
            .await
        {
            Ok(value) => value,
            Err(e) if is_not_found_error(&e) => {
                return Ok(ToolOutcome::Value(
                    missing_path_output(&self.workspace, call_id, "edit.json", &args.path).await,
                ));
            }
            Err(e) => return Err(e),
        };
        let snapshot = snapshots.pop().expect("one target snapshot");
        let path = snapshot.relative_path().to_owned();
        let revision = snapshot.revision().to_string();
        let (transaction, bytes) = snapshot.into_parts();
        let refuse = |class, message: String| {
            ToolOutcome::Value(
                tool_failure_output(
                    call_id,
                    "edit.json",
                    class,
                    "JSON edit refused",
                    message,
                    json!({"path":path,"revision":revision,"changed":false}),
                )
                .with_native_execution_facts(
                    ToolExecutionFacts::from_resource_touches([(
                        path.as_str(),
                        Some(revision.clone()),
                    )])
                    .with_verification(false)
                    .with_mutation_bound(false),
                ),
            )
        };
        if args.base_revision != revision {
            return Ok(refuse(
                ToolFailureClass::StaleRevision,
                "File revision changed; read current evidence before retrying.".into(),
            ));
        }
        let text = std::str::from_utf8(&bytes).map_err(|_| {
            AgentError::InvalidRequest("edit.json target must be UTF-8 JSON".into())
        })?;
        let mut document = match parse(text) {
            Ok(value) => value,
            Err(error) => {
                return Ok(refuse(
                    ToolFailureClass::NoExactMatch,
                    format!("Target is not supported unambiguous JSON: {error}"),
                ));
            }
        };
        let mut changed = false;
        for (hunk, value) in args.hunks.iter().zip(values) {
            let Some(node) = document.pointer_mut(&hunk.pointer) else {
                return Ok(refuse(
                    ToolFailureClass::NoExactMatch,
                    format!(
                        "JSON pointer does not exist: {}. No changes were staged.",
                        hunk.pointer
                    ),
                ));
            };
            changed |= *node != value;
            *node = value;
        }
        if !changed {
            return Ok(ToolOutcome::Value(
                ToolOutput {
                    call_id: call_id.into(),
                    tool_name: "edit.json".into(),
                    ok: true,
                    summary: "JSON values already match".into(),
                    model_content: format!("No change; revision {revision}"),
                    artifact_ref: None,
                    metadata: json!({"path":path,"revision":revision,"changed":false}),
                }
                .with_native_execution_facts(
                    ToolExecutionFacts::from_resource_touches([(
                        path.as_str(),
                        Some(revision.clone()),
                    )])
                    .with_verification(false)
                    .with_mutation_bound(false),
                ),
            ));
        }
        let mut updated = serde_json::to_vec_pretty(&document)
            .map_err(|e| AgentError::InvalidRequest(e.to_string()))?;
        updated.push(b'\n');
        if updated.len() > MAX_MUTATION_BYTES {
            return Err(AgentError::InvalidRequest(
                "edit.json result exceeds workspace mutation limit".into(),
            ));
        }
        if cancel.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        let revision = content_digest(&updated);
        let effect: Box<dyn Effect> = Box::new(match context {
            Some(context) => {
                transaction
                    .prepare_with_effect_context(&updated, context)
                    .await?
            }
            None => transaction.prepare(&updated).await?,
        });
        let output=ToolOutput{call_id:call_id.into(),tool_name:"edit.json".into(),ok:true,summary:format!("updated {} JSON node(s) in {path}",args.hunks.len()),model_content:format!("JSON nodes updated; revision {revision}. Other JSON values preserved; formatting normalized. Read only the needed range for subsequent edits."),artifact_ref:None,metadata:json!({"path":path,"revision":revision,"changed":true,"nodes_replaced":args.hunks.len()})}.with_native_execution_facts(ToolExecutionFacts::from_resource_touches([(path.as_str(),Some(revision.clone()))]).with_verification(false).with_mutation_bound(true));
        Ok(ToolOutcome::PreparedEffect { output, effect })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request(revision: &str, hunks: Value) -> Value {
        json!({"path":"data.json","base_revision":revision,"hunks":hunks})
    }
    #[tokio::test]
    async fn json_nodes_stage_atomically_commit_and_rollback_without_touching_other_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.json");
        let original = "{\"a/b\": {\"~key\": [\"old\",\"keep\"]}, \"large\":18446744073709551615,\"中文\":\"原文\"}\n";
        std::fs::write(&path, original).unwrap();
        let tool = JsonEditTool::new(Workspace::open(dir.path()).await.unwrap());
        let rev = content_digest(original.as_bytes());
        let args = request(
            &rev,
            json!([{ "pointer":"/a~1b/~0key/0","new":"\"new\""},{"pointer":"/中文","new":"\"保留准确值\""}]),
        );
        let result = tool
            .execute(
                RunId::new(),
                "edit",
                args.clone(),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let ToolOutcome::PreparedEffect { effect, .. } = result else {
            panic!("must stage")
        };
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        effect.rollback("test rollback").await.unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        let ToolOutcome::PreparedEffect { output, effect } = tool
            .execute(RunId::new(), "edit", args, None, CancellationToken::new())
            .await
            .unwrap()
        else {
            panic!("must stage")
        };
        assert!(matches!(
            effect.commit().await,
            agent_contracts::EffectReceipt::Applied { .. }
        ));
        let updated = std::fs::read(&path).unwrap();
        let value: Value = serde_json::from_slice(&updated).unwrap();
        assert_eq!(value["a/b"]["~key"], json!(["new", "keep"]));
        assert_eq!(value["large"], json!(u64::MAX));
        assert_eq!(value["中文"], "保留准确值");
        assert_eq!(output.metadata["revision"], content_digest(&updated));
        let ToolOutcome::Value(refused) = tool
            .execute(
                RunId::new(),
                "stale",
                request(&rev, json!([{"pointer":"/large","new":"1"}])),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap()
        else {
            panic!("stale refusal")
        };
        assert_eq!(
            refused.failure_class(),
            Some(ToolFailureClass::StaleRevision)
        );
        assert_eq!(std::fs::read(&path).unwrap(), updated);
    }
    #[tokio::test]
    async fn later_missing_pointer_refuses_the_whole_batch_and_noop_keeps_original_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.json");
        let bytes = b"{ \"first\" : 1, \"other\" : true }";
        std::fs::write(&path, bytes).unwrap();
        let tool = JsonEditTool::new(Workspace::open(dir.path()).await.unwrap());
        let rev = content_digest(bytes);
        let ToolOutcome::Value(output) = tool
            .execute(
                RunId::new(),
                "bad",
                request(
                    &rev,
                    json!([{"pointer":"/first","new":"2"},{"pointer":"/missing","new":"3"}]),
                ),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap()
        else {
            panic!("refusal")
        };
        assert!(!output.ok);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        let ToolOutcome::Value(output) = tool
            .execute(
                RunId::new(),
                "same",
                request(&rev, json!([{"pointer":"/first","new":"1"}])),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap()
        else {
            panic!("no-op")
        };
        assert!(output.ok);
        assert_eq!(output.metadata["changed"], false);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }
    #[test]
    fn strict_json_refuses_ambiguous_or_lossy_documents_and_bad_pointers() {
        for value in [
            "{\"a\":1,\"a\":2}",
            "{\"x\":{\"a\":1,\"a\":2}}",
            "0.1",
            "18446744073709551616",
            "1 trailing",
        ] {
            assert!(parse(value).is_err(), "{value}");
        }
        for pointer in ["not/a/pointer", "/~", "/~2key", &"/x".repeat(200)] {
            assert!(!valid_pointer(pointer));
        }
        assert!(valid_pointer(""));
        assert!(valid_pointer("/escaped~1slash/~0tilde/0"));
    }
    #[tokio::test]
    async fn cancellation_cannot_prepare_or_change_the_target() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.json");
        std::fs::write(&path, "{\"a\":1}").unwrap();
        let tool = JsonEditTool::new(Workspace::open(dir.path()).await.unwrap());
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(matches!(
            tool.execute(
                RunId::new(),
                "cancel",
                request(
                    &content_digest(b"{\"a\":1}"),
                    json!([{"pointer":"/a","new":"2"}])
                ),
                None,
                cancel
            )
            .await,
            Err(AgentError::Cancelled)
        ));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"a\":1}");
    }
}
