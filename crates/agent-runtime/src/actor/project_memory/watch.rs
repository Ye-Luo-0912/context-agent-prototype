//! A model can park a judgment until one of its original sources changes.
//! The existing version checks drive the signal. No new file read, approval,
//! task obligation or background job is created by a watch.
use super::*;
use crate::execution::task_notes::{self, TaskNoteQuery};
use agent_contracts::{FileBodyWindow, ModelInput, TaskNoteAttention};
use serde_json::json;

const MAX_NOTICES: usize = 4;
const MAX_CARD_BYTES: usize = 1024;

#[derive(PartialEq, Eq)]
pub(in crate::actor) struct NoticeKey {
    id: String,
    revision: u64,
    pub(in crate::actor) reviewed: bool,
}

/// Optional next steps use adapter spellings. No operation is issued
/// here, and the deciding request must still expose every full body.
struct Review {
    originals: Vec<String>,
    read_tool: String,
}

pub(in crate::actor) struct Offer {
    note_tool: String,
    project_tool: String,
    review: Option<Review>,
    id: String,
    revision: u64,
    applicability: TaskNoteApplicability,
    pub(in crate::actor) changed: Vec<String>,
    pub(in crate::actor) missing: Vec<String>,
    unconfirmed: usize,
    reads: Option<Vec<FileBodyWindow>>,
    inspected: bool,
    publication: Option<ContentDigest>,
}

impl Offer {
    pub(in crate::actor) fn checked_status(
        &self,
        notes: &task_notes::TaskNotes,
    ) -> Option<agent_contracts::NoteReplyDependency> {
        let note = notes
            .get(&self.id)
            .filter(|n| n.revision == self.revision)?;
        Some(notes.checked_reply_dependency(note))
    }

    pub(in crate::actor) fn tools(&self) -> impl Iterator<Item = &'static str> {
        std::iter::once("task.notes").chain(self.publication.map(|_| PROJECT_MEMORY_TOOL))
    }

    /// Recheck the *final* visible windows on each preview. A version check,
    /// a partial read, or a read dropped during repacking gives no body credit.
    pub(in crate::actor) fn message(
        &self,
        input: &ModelInput,
        visible: &[FileBodyWindow],
    ) -> Option<(NoticeKey, ModelMessage)> {
        let offered = |name: &str| input.tool_schemas.iter().any(|t| t.name == name);
        if !offered("task.notes") {
            return None;
        }
        let reads = self
            .reads
            .as_ref()
            .filter(|windows| windows.iter().all(|w| visible.contains(w)));
        if self.inspected && reads.is_none() {
            return None;
        }
        let mut card = json!({
            "id": self.id, "expected_revision": self.revision,
            "stage": "inspect_sources", "applicability": self.applicability,
            "changed": self.changed, "missing": self.missing, "unconfirmed": self.unconfirmed,
            "optional": true, "note_tool": self.note_tool,
            "inspect_note": {"op":"list","id":self.id,"expected_revision":self.revision},
        });
        let mut reviewed = reads.is_some();
        if let Some(reads) = reads {
            card["stage"] = json!("review_revision");
            card["evidence_paths"] = json!(reads.iter().map(|w| &w.path).collect::<Vec<_>>());
            card["options"] = json!([
                "keep",
                format!("{} put with your revised judgment", self.note_tool),
                "clear watch with attention=auto"
            ]);
        } else {
            card["options"] = json!([
                "recheck relevant sources",
                "defer",
                "clear watch with attention=auto"
            ]);
        }
        if let Some(id) = self.publication.filter(|_| offered(PROJECT_MEMORY_TOOL)) {
            card["project_tool"] = json!(self.project_tool);
            card["project_lookup"] = json!({"op":"search","query":id,"limit":1,"view":"summary"});
            card["project_state"] = json!("index_hint_only");
        }
        if let Some(review) = &self.review {
            let mut next = card.clone();
            if reviewed
                && input
                    .tool_schemas
                    .iter()
                    .any(super::super::task_notes::offers_decision)
            {
                next["options"] = json!([
                    "keep",
                    "revise privately with decision plus text, applies_when and rejected",
                    "clear watch with attention=auto"
                ]);
                next["decision"] = json!({"op":"decision","id":self.id,"expected_revision":self.revision,
                    "scope":"sources","attention":"watch","evidence_paths":review.originals});
            } else if !reviewed
                && input
                    .tool_schemas
                    .iter()
                    .any(|s| s.name == "fs.read" && s.risk == agent_contracts::ToolRisk::ReadOnly)
            {
                // The changed subset alone is insufficient for revising a
                // two-file conclusion. Expose the whole set or none of it.
                next["original_files"] =
                    json!({"read_tool":review.read_tool,"paths":review.originals});
            }
            if next.to_string().len() <= MAX_CARD_BYTES {
                card = next
            }
        }
        // Prefer complete source identifiers. If they do not fit, use the
        // existing exact note lookup instead of cutting a path or evidence set.
        let mut content = card.to_string();
        if content.len() > MAX_CARD_BYTES {
            let fields = card.as_object_mut()?;
            fields.remove("changed");
            fields.remove("missing");
            card["paths_omitted"] =
                json!({"changed":self.changed.len(),"missing":self.missing.len()});
            content = card.to_string();
        }
        if content.len() > MAX_CARD_BYTES && reviewed && !self.inspected {
            let fields = card.as_object_mut()?;
            fields.remove("evidence_paths");
            fields.remove("options");
            card["stage"] = json!("inspect_sources");
            reviewed = false;
            content = card.to_string();
        }
        if content.len() > MAX_CARD_BYTES {
            return None;
        }
        let mut message = ModelMessage::user(content);
        message.name = Some("memory_watch".into());
        Some((
            NoticeKey {
                id: self.id.clone(),
                revision: self.revision,
                reviewed,
            },
            message,
        ))
    }
}

fn fresh_reads(turn: &ActiveTurn, note: &TaskNote, run: RunId) -> Option<Vec<FileBodyWindow>> {
    let paths = source_paths(note).collect::<std::collections::BTreeSet<_>>();
    if !(1..=MAX_TASK_NOTE_SOURCES).contains(&paths.len()) {
        return None;
    }
    let paths = paths.into_iter().map(str::to_owned).collect::<Vec<_>>();
    let ids = task_notes::resolve_source_paths(&turn.turn_frame, &paths).ok()?;
    let reads = task_notes::bind_evidence(&turn.turn_frame, run, turn.turn_id, &ids, None).ok()?;
    let checked = turn.execution.task_notes.checked_reply_dependency(note);
    reads
        .into_iter()
        .zip(paths)
        .map(|(source, path)| {
            let window = source.observed_body?;
            (window.path == path
                && window.complete
                && window.covers_file
                && window.revision.is_some()
                && checked
                    .files
                    .iter()
                    .any(|w| w.path == path && w.revision == window.revision))
            .then_some(window)
        })
        .collect()
}

impl RuntimeActor {
    pub(in crate::actor) async fn prepare_memory_watch(&self) -> Option<Box<Offer>> {
        if !self.services.memory_autonomy {
            return None;
        }
        let turn = self.state.turn.as_ref()?;
        let ledger = &turn.execution.task_notes;
        let shown = &turn.project_recall.watches_shown;
        if !ledger.has_watches()
            || shown.len() >= MAX_NOTICES
            || self.handoff_decisions_used(turn) >= self.decision_round_limit()
            || self.services.tools().inspect_tool("task.notes").is_none()
        {
            return None;
        }
        let query = TaskNoteQuery::new(&turn.turn_frame.user_message);
        let named = ledger.entries.iter().any(|n| query.names(n));
        for note in ledger.entries.iter().rev() {
            if ledger.attention(note) != TaskNoteAttention::Watch
                || named && !query.names(note)
                || Some(note.task_id) != self.state.task_id
            {
                continue;
            }
            let (_, assessment) =
                ledger.revision_assessment(note, turn.execution.directive_revision);
            if assessment.changed.is_empty() && assessment.missing.is_empty() {
                continue;
            }
            // Never invite a retry after a write attempt, including a refusal.
            let mut searched = false;
            let mut attempted = false;
            for call in turn
                .turn_frame
                .steps
                .iter()
                .filter_map(|step| match step {
                    TurnFrameStep::AssistantToolCalls { calls, .. } => Some(calls),
                    _ => None,
                })
                .flatten()
            {
                searched |= call.name == PROJECT_MEMORY_TOOL && call.arguments["op"] == "search";
                if call.arguments["id"] == note.id
                    && (call.name == "task.notes"
                        && matches!(
                            call.arguments["op"].as_str(),
                            Some("put" | "decision" | "retain" | "plan" | "attention")
                        )
                        || call.name == PROJECT_MEMORY_TOOL && call.arguments["op"] != "search")
                {
                    attempted = true;
                    break;
                }
            }
            if attempted {
                continue;
            }
            let prior = shown
                .iter()
                .filter(|key| key.id == note.id && key.revision == note.revision);
            if prior.clone().any(|key| key.reviewed) {
                continue;
            }
            let inspected = prior.count() != 0;
            let reads = if assessment.missing.is_empty() && assessment.coverage.unconfirmed == 0 {
                fresh_reads(turn, note, self.core.run_id())
            } else {
                None
            };
            if inspected && reads.is_none() {
                continue;
            }
            let publication = if !searched
                && self
                    .services
                    .tools()
                    .inspect_tool(PROJECT_MEMORY_TOOL)
                    .is_some()
                && let Some(workspace) = self.services.project_memory_workspace()
            {
                tokio::time::timeout(
                    std::time::Duration::from_millis(35),
                    workspace.discover_own_publication(note.clone()),
                )
                .await
                .ok()
                .and_then(Result::ok)
                .flatten()
            } else {
                None
            };
            let transport = self.services.model_transport();
            let review = if self.services.learning_review()
                && self.guide_reply_available()
                && turn.project_recall.lesson_start == 0
                // The original scope is descriptive, even when a fresh
                // process has no settled usage yet. Offering an edit still
                // needs a real allowance for an action and the parent reply.
                && (reads.is_none() || self.trial_room().is_some_and(|(actions, _)| actions>0))
                && assessment.missing.is_empty()
                && assessment.coverage.unconfirmed == 0
                && super::reconciliation::plain_finding(note)
            {
                super::reconciliation::files(&task_notes::reply_dependency(note)).map(|sources| {
                    Review {
                        originals: sources.into_keys().collect(),
                        read_tool: transport.model_tool_name("fs.read"),
                    }
                })
            } else {
                None
            };
            return Some(Box::new(Offer {
                note_tool: transport.model_tool_name("task.notes"),
                project_tool: transport.model_tool_name(PROJECT_MEMORY_TOOL),
                review,
                id: note.id.clone(),
                revision: note.revision,
                applicability: task_notes::note_applicability(
                    note,
                    turn.execution.directive_revision,
                ),
                changed: assessment.changed.into_iter().collect(),
                missing: assessment.missing.into_iter().collect(),
                unconfirmed: assessment.coverage.unconfirmed,
                reads,
                inspected,
                publication,
            }));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::{ModelRole, ToolRisk};

    fn input(names: &[&str]) -> ModelInput {
        ModelInput {
            tool_schemas: names
                .iter()
                .map(|name| ToolSpec {
                    name: (*name).into(),
                    description: String::new(),
                    input_schema: json!({"type":"object"}),
                    risk: ToolRisk::ReadOnly,
                    output_budget: None,
                    roles: Vec::new(),
                })
                .collect(),
            ..Default::default()
        }
    }

    fn fixture(path: &str) -> (Offer, FileBodyWindow) {
        let read = FileBodyWindow {
            path: path.into(),
            revision: Some("new".into()),
            complete: true,
            covers_file: true,
            ..Default::default()
        };
        (
            Offer {
                note_tool: "task_notes".into(),
                project_tool: "project_memory".into(),
                review: None,
                id: "decision".into(),
                revision: 2,
                applicability: TaskNoteApplicability::SourceBound,
                changed: vec![path.into()],
                missing: vec![],
                unconfirmed: 0,
                reads: Some(vec![read.clone()]),
                inspected: false,
                publication: Some(ContentDigest::sha256_bytes(b"record")),
            },
            read,
        )
    }

    #[test]
    fn watch_review_lists_the_whole_scope_and_gates_revision_on_visible_reads() {
        let (mut offer, a) = fixture("main.rs");
        let b = FileBodyWindow {
            path: "route.rs".into(),
            ..a.clone()
        };
        let both = [a, b];
        offer.reads = Some(both.to_vec());
        offer.review = Some(Review {
            originals: vec!["main.rs".into(), "route.rs".into()],
            read_tool: "fs_read".into(),
        });
        let mut surface = input(&["task.notes", "fs.read", PROJECT_MEMORY_TOOL]);
        surface.tool_schemas[0].input_schema =
            json!({"properties":{"op":{"enum":["decision"]},"applies_when":{},"rejected":{}}});
        let render = |input: &ModelInput, visible: &[FileBodyWindow]| {
            let (_, m) = offer.message(input, visible).unwrap();
            assert_eq!(m.role, ModelRole::User);
            assert!(m.content.len() <= MAX_CARD_BYTES);
            serde_json::from_str::<serde_json::Value>(&m.content).unwrap()
        };
        let first = render(&surface, &both[..1]);
        assert_eq!(first["note_tool"], "task_notes");
        assert_eq!(first["project_tool"], "project_memory");
        assert_eq!(
            first["original_files"],
            json!({"paths":["main.rs","route.rs"],"read_tool":"fs_read"})
        );
        assert!(first.get("decision").is_none());
        let finish = render(&surface, &both);
        assert_eq!(finish["decision"]["expected_revision"], 2);
        assert_eq!(
            finish["decision"]["evidence_paths"],
            first["original_files"]["paths"]
        );
        assert_eq!(finish["decision"]["attention"], "watch");
        assert!(finish.get("original_files").is_none());
        let hidden = input(&["task.notes"]);
        assert!(render(&hidden, &[]).get("original_files").is_none());
        assert!(render(&hidden, &both).get("decision").is_none());
        offer
            .review
            .as_mut()
            .unwrap()
            .originals
            .push("x".repeat(MAX_CARD_BYTES));
        let (_, fallback) = offer.message(&surface, &[]).unwrap();
        assert!(!fallback.content.contains("original_files"));
    }

    #[test]
    fn watch_reprices_only_the_final_windows_and_available_tools() {
        let (mut offer, read) = fixture("src/rule.rs");
        let visible = std::slice::from_ref(&read);
        assert!(
            offer
                .message(&input(&[PROJECT_MEMORY_TOOL]), visible)
                .is_none()
        );
        let local = input(&["task.notes"]);
        let full = input(&["task.notes", PROJECT_MEMORY_TOOL]);
        let (_, local_message) = offer.message(&local, visible).unwrap();
        assert!(!local_message.content.contains("project_lookup"));
        let (_, inspect) = offer.message(&full, &[]).unwrap();
        assert!(inspect.content.contains("inspect_sources"));
        assert!(!inspect.content.contains("evidence_paths"));
        offer.inspected = true;
        assert!(offer.message(&full, &[]).is_none());
        for hidden in [
            FileBodyWindow {
                complete: false,
                ..read.clone()
            },
            FileBodyWindow {
                revision: Some("old".into()),
                ..read.clone()
            },
        ] {
            assert!(offer.message(&full, &[hidden]).is_none());
        }
        let (key, review) = offer.message(&full, visible).unwrap();
        assert!(key.reviewed);
        assert_eq!(review.role, ModelRole::User);
        let content: serde_json::Value = serde_json::from_str(&review.content).unwrap();
        assert_eq!(content["evidence_paths"], json!(["src/rule.rs"]));
        assert_eq!(
            content["project_lookup"]["query"],
            json!(offer.publication.unwrap())
        );
    }

    #[test]
    fn watch_large_paths_fall_back_to_the_exact_note_without_partial_repair_arguments() {
        let path = format!("nested/{}.rs", "条".repeat(310));
        let (mut offer, read) = fixture(&path);
        let input = input(&["task.notes", PROJECT_MEMORY_TOOL]);
        let (key, notice) = offer.message(&input, std::slice::from_ref(&read)).unwrap();
        assert!(!key.reviewed);
        assert!(notice.content.len() <= MAX_CARD_BYTES && !notice.content.contains("nested/"));
        let card: serde_json::Value = serde_json::from_str(&notice.content).unwrap();
        assert!(card.get("evidence_paths").is_none());
        assert_eq!(card["paths_omitted"]["changed"], 1);
        assert_eq!(card["inspect_note"]["expected_revision"], 2);
        offer.inspected = true;
        assert!(offer.message(&input, &[read]).is_none());
    }
}
