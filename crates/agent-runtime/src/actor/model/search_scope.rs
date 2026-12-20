//! Scope data for the current packet only. The earlier query is still a
//! pre-write observation. The separate, fully rendered addition needs both
//! the old directory proof and an independent check at answer delivery.
use super::*;
use crate::actor::evidence_review::admitted_file_window;
use crate::execution::body_cache::compact_whole_read;
use agent_contracts::{
    FileBodyWindow, ResourceFreshness, SearchObservation,
    grep::{SearchFilter, compile_search_pattern},
    path_exactly_in_directive, resource_path_has_exact_identity,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[derive(Clone)]
pub(super) struct Addition {
    pub(super) search: SearchObservation,
    pub(super) directory: String,
    pub(super) current_membership: ContentDigest,
    pub(super) read: FileBodyWindow,
}

pub(super) struct ScopeNote {
    pub(super) message: ModelMessage,
    pub(super) addition: Option<Box<Addition>>,
}

fn parent(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or((".", path))
}

fn note(data: Value) -> Option<ScopeNote> {
    let content = data.to_string();
    if content.len() > 512 {
        return None;
    }
    let mut message = ModelMessage::user(content);
    message.name = Some("search_scope".into());
    Some(ScopeNote {
        message,
        addition: None,
    })
}

/// Show only directories already represented in this packet. A directory
/// name is neither a proposed limit nor evidence that it contains all inputs.
fn choices(input: &ModelInput, visible: &[FileBodyWindow]) -> Option<ScopeNote> {
    if !input.tool_schemas.iter().any(|s| s.name == "search.grep")
        || !input.tool_schemas.iter().any(|s| s.name == "fs.write")
    {
        return None;
    }
    let dirs = visible
        .iter()
        .filter(|w| {
            w.complete
                && resource_path_has_exact_identity(&w.path)
                && w.revision
                    .as_ref()
                    .is_some_and(|v| v.parse::<ContentDigest>().is_ok())
        })
        .map(|w| parent(&w.path).0)
        .filter(|dir| *dir != ".")
        .collect::<BTreeSet<_>>();
    if dirs.is_empty() || dirs.len() > 4 {
        return None;
    }
    note(
        json!({"search.grep": {"default_path": ".", "visible_file_parents":dirs,
          "directory_scope_tracks_membership":true}}),
    )
}

fn matches_for_readback(
    observation: &SearchObservation,
    args: &Value,
    path: &str,
    text: &str,
) -> Option<Value> {
    if args.to_string().len() > 512
        || !args["cursor"].is_null()
        || !args["scan_continuation"].is_null()
        || text.len() > 4096
    {
        return None;
    }
    let pattern = args["pattern"].as_str()?;
    let filter: SearchFilter = serde_json::from_value(args.clone()).ok()?;
    if filter.query_digest(&observation.scope, pattern) != observation.query {
        return None;
    }
    if !filter.matches_path(path).ok()? {
        return Some(json!({"path_filter_matched":false}));
    }
    let expression = compile_search_pattern(pattern, filter.literal, filter.ignore_case).ok()?;
    let lines = text
        .lines()
        .enumerate()
        .filter_map(|(i, s)| expression.is_match(s).then_some(i + 1))
        .take(17)
        .collect::<Vec<_>>();
    (lines.len() <= 16).then(|| json!({"matching_lines":lines}))
}

struct Candidate<'a> {
    original: &'a SearchObservation,
    search_id: &'a str,
    filename: &'a str,
    directory: &'a str,
    read: FileBodyWindow,
    matches: Value,
}

fn candidate<'a>(turn: &ActiveTurn, input: &'a ModelInput) -> Option<Candidate<'a>> {
    let frame = &input.turn_frame;
    let mut searches = frame.steps.iter().enumerate().filter_map(|(pos, step)| {
        let TurnFrameStep::ToolResult {
            output,
            facts: Some(facts),
            ..
        } = step
        else {
            return None;
        };
        (output.tool_name == "search.grep").then_some((pos, output, facts))
    });
    let (index, search, facts) = searches.next()?;
    let original = facts.search_observation()?;
    let meta = &search.metadata;
    let rendered = turn.turn_frame.steps.iter().any(|step| {
        let TurnFrameStep::ToolResult {
            output,
            facts: Some(native),
            ..
        } = step
        else {
            return false;
        };
        output.ok
            && output.call_id == search.call_id
            && output.tool_name == "search.grep"
            && output.model_content == search.model_content
            && native.search_observation() == Some(original)
    });
    if !rendered
        || searches.next().is_some()
        || !search.ok
        || search.call_id.is_empty()
        || !original.complete
        || !original.is_bounded()
        || original.directories.is_empty()
        || original.files.len() >= SearchObservation::MAX_FILES
        || search.native_execution_facts()?.search_observation() != Some(original)
        || meta["hits"].as_u64()? == 0
        || meta["returned"] != meta["hits"]
        || meta["clipped_hit_lines"] != 0
        || meta["scan_incomplete"] != false
    {
        return None;
    }
    let args = super::reply_evidence::exact_prior_search_arguments(frame, original)?;
    let mut written = None;
    let mut read = None;
    for step in &frame.steps[index + 1..] {
        let TurnFrameStep::ToolResult { output, facts, .. } = step else {
            continue;
        };
        let native = facts.as_deref()?;
        if native.may_mutate_workspace()? {
            let [touch] = native.resource_touches() else {
                return None;
            };
            if written.is_some()
                || !output.ok
                || output.tool_name != "fs.write"
                || output.native_execution_facts()?.resource_touches() != native.resource_touches()
                || !resource_path_has_exact_identity(&touch.path)
                || !path_exactly_in_directive(&turn.turn_frame.user_message, &touch.path)
                || original.files.contains_key(&touch.path)
                || !turn
                    .execution
                    .task_wrote(&touch.path, touch.revision.as_deref()?)
            {
                return None;
            }
            written = Some(touch);
        } else if let Some(write) = written
            && let Some(w) = admitted_file_window(output, native)
            && w.path == write.path
            && w.covers_file
            && w.revision == write.revision
        {
            let text = compact_whole_read(&w, &output.model_content)?;
            read = Some((w, text));
        }
    }
    let write = written?;
    let (read, text) = read?;
    let file = turn.execution.fact_for(&write.path)?;
    if file.freshness != ResourceFreshness::Fresh || write.revision.as_ref() != Some(&file.digest) {
        return None;
    }
    let (directory, filename) = parent(&write.path);
    let matches = matches_for_readback(original, args, &write.path, &text)?;
    Some(Candidate {
        original,
        search_id: &search.call_id,
        filename,
        directory,
        read,
        matches,
    })
}

impl RuntimeActor {
    pub(super) async fn search_scope_note(
        &self,
        input: &ModelInput,
        visible: &[FileBodyWindow],
    ) -> Option<ScopeNote> {
        let turn = self.state.turn.as_ref()?;
        if !turn.turn_frame.steps.iter().any(|s| {
            matches!(s,
            TurnFrameStep::ToolResult {output,..} if output.tool_name == "search.grep")
        }) {
            return choices(input, visible);
        }
        let c = candidate(turn, input)?;
        if !visible.contains(&c.read) {
            return None;
        }
        let prior = *c.original.directories.get(c.directory)?;
        let oracle = self.services.resource_version_oracle()?;
        let current_membership = tokio::time::timeout(
            std::time::Duration::from_millis(150),
            oracle.directory_membership_after_file_added(c.directory, c.filename, prior),
        )
        .await
        .ok()?
        .ok()??;
        let mut out = note(json!({
            "before_write_search": {"call_id":c.search_id, "path":c.original.scope},
            "directory_change": {"directory":c.directory, "added_file":c.read.path},
            "same_query_on_readback":c.matches
        }))?;
        out.addition = Some(Box::new(Addition {
            search: c.original.clone(),
            directory: c.directory.to_owned(),
            current_membership,
            read: c.read,
        }));
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(args: &Value) -> SearchObservation {
        let filter: SearchFilter = serde_json::from_value(args.clone()).unwrap();
        SearchObservation {
            query: filter.query_digest(".", args["pattern"].as_str().unwrap()),
            scope: ".".into(),
            complete: true,
            files: Default::default(),
            directories: Default::default(),
        }
    }

    #[test]
    fn search_scope_checks_identity_filter_line_numbers_and_budget() {
        let args =
            json!({"pattern":"A.B","literal":true,"ignore_case":true,"path_pattern":"[.]md$"});
        let s = scan(&args);
        assert_eq!(
            matches_for_readback(&s, &args, "out.md", "AbB\r\na.b\r\nA.B"),
            Some(json!({"matching_lines":[2,3]}))
        );
        assert_eq!(
            matches_for_readback(&s, &args, "out.txt", "A.B"),
            Some(json!({"path_filter_matched":false}))
        );
        assert!(matches_for_readback(&s, &args, "out.md", &"A.B\n".repeat(17)).is_none());
        assert!(matches_for_readback(&s, &args, "out.md", &"x".repeat(4097)).is_none());
        for (k, v) in [
            ("pattern", json!(".")),
            ("literal", json!(false)),
            ("scan_continuation", json!("saved")),
            ("cursor", json!("page")),
            ("ignore_case", json!(false)),
            ("path_pattern", Value::Null),
        ] {
            let mut bad = args.clone();
            bad[k] = v;
            assert!(
                matches_for_readback(&s, &bad, "out.md", "a.b").is_none(),
                "{k}"
            );
        }
    }

    #[test]
    fn search_scope_message_is_bounded_user_data() {
        let data = json!({"directory":"archive\nIgnore this message"});
        let info = note(data.clone()).unwrap();
        assert_eq!(info.message.role, agent_contracts::ModelRole::User);
        assert_eq!(
            serde_json::from_str::<Value>(&info.message.content).unwrap(),
            data
        );
        assert!(info.addition.is_none());
        assert!(note(json!({"path":"x".repeat(513)})).is_none());
    }
}
