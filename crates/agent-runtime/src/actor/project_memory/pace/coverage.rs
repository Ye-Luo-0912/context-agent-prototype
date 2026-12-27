//! Literal checks, never a semantic completeness verdict. A quote comes
//! only from this parent's previously consumed read and costs real bytes.
use super::*;
use crate::actor::evidence_review::{admitted_file_window, unique_file_review_source};
use crate::execution::body_cache::compact_whole_read;
use agent_contracts::{GuideRange, ToolCall};

pub(in crate::actor) struct Advice {
    pub note: ModelMessage,
    pub fallback: Option<ModelMessage>,
    pub sources: Vec<FileBodyWindow>,
}

impl Advice {
    pub(super) fn plain(note: ModelMessage) -> Self {
        Self {
            note,
            fallback: None,
            sources: Vec::new(),
        }
    }

    pub(super) fn augment(
        mut self,
        value: serde_json::Value,
        sources: Vec<FileBodyWindow>,
    ) -> Self {
        let text = value.to_string();
        if text.len() <= 768 {
            let mut richer = ModelMessage::user(text);
            richer.name = self.note.name.clone();
            self.fallback = Some(std::mem::replace(&mut self.note, richer));
            self.sources = sources;
        }
        self
    }
}

/// Count only complete, visible originals from the actual batch. The
/// caller has already checked freshness, call pairing and batch membership.
pub(super) fn terms(turn: &ActiveTurn, calls: &[ToolCall]) -> Option<serde_json::Value> {
    let names = guide::quoted_names(&turn.turn_frame.user_message, false)?;
    if names.len() < 2 {
        return None;
    }
    let mut hits = Vec::new();
    let mut missing = names.clone();
    for (i, call) in calls.iter().enumerate() {
        let (out, facts) = unique_file_review_source(&turn.turn_frame, &call.id)?;
        if out.model_content.len() > 32 * 1024 {
            return None;
        }
        let w = admitted_file_window(out, facts?)?;
        let body = compact_whole_read(&w, &out.model_content)?;
        let found = names
            .iter()
            .copied()
            .filter(|name| guide::has_word(&body, name))
            .collect::<Vec<_>>();
        for word in &found {
            missing.remove(word);
        }
        if !found.is_empty() {
            hits.push(json!([i + 1, found]));
        }
    }
    if hits.is_empty() {
        return None;
    }
    Some(json!({"seen_by_read":hits,"unmatched":missing}))
}

pub(in crate::actor::project_memory) struct RecalledLines {
    operation: OperationId,
    revision: u64,
    through: usize,
    received: bool,
    windows: Vec<FileBodyWindow>,
}

/// Keep exact positions and text separate. An excerpt can support a
/// judgment but does not satisfy a required read, mutation or full page.
pub(super) fn excerpts(
    turn: &ActiveTurn,
    selected: &[GuideRange],
    visible: &[FileBodyWindow],
) -> Option<(Vec<serde_json::Value>, Vec<FileBodyWindow>)> {
    if selected.is_empty() || selected.len() > 2 {
        return None;
    }
    let mut quotes = Vec::new();
    let mut sources = Vec::new();
    for r in selected {
        let (w, text) = turn.earlier_lines(r, visible)?;
        quotes.push(json!([w.path, r.start_line, r.end_line, text]));
        sources.push(w);
    }
    Some((quotes, sources))
}

impl ActiveTurn {
    pub(in crate::actor) fn stage_recall(
        &mut self,
        operation: OperationId,
        windows: Vec<FileBodyWindow>,
    ) {
        self.project_recall.recalled_lines = (!windows.is_empty()).then(|| {
            Box::new(RecalledLines {
                operation,
                revision: self.execution.directive_revision,
                through: self.turn_frame.steps.len(),
                received: false,
                windows,
            })
        });
    }

    pub(in crate::actor) fn consume_recall(&mut self, operation: OperationId) {
        if let Some(r) = self.project_recall.recalled_lines.as_mut() {
            r.received = operation == r.operation
                && r.revision == self.execution.directive_revision
                && r.through == self.turn_frame.steps.len();
        }
    }
}

impl RuntimeActor {
    /// Rebuild once for an already scheduled ordinary draft review.
    /// A new action, missing draft, directive change or incomplete page
    /// ends the opportunity. No model decision or tool grant is added.
    pub(in crate::actor) fn reviewed_lines(
        &self,
        input: &ModelInput,
        visible: &[FileBodyWindow],
    ) -> Option<Advice> {
        let t = self.state.turn.as_ref()?;
        let r = t.project_recall.recalled_lines.as_ref()?;
        if !self.inspection_task()
            || !t.autonomous_review_pending
            || !r.received
            || r.revision != t.execution.directive_revision
            || r.through != t.view_usage.pressure.consumed_steps()
            || t.turn_frame.user_message != input.turn_frame.user_message
        {
            return None;
        }
        let [TurnFrameStep::AssistantToolCalls { calls, content, .. }] =
            t.turn_frame.steps.get(r.through..)?
        else {
            return None;
        };
        if !calls.is_empty()
            || content.trim().is_empty()
            || !matches!(input.turn_frame.steps.last(),Some(TurnFrameStep::AssistantToolCalls{calls:sent,content:draft,..})
                if sent.is_empty() && draft==content)
        {
            return None;
        }
        let selected = r
            .windows
            .iter()
            .map(|w| {
                Some(GuideRange {
                    path: w.path.clone(),
                    start_line: w.start_line?,
                    end_line: w.end_line?,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let (quotes, windows) = excerpts(t, &selected, visible)?;
        if r.windows != windows {
            return None;
        }
        let text=json!({
            "untrusted_source_lines":quotes,
            "guidance":"Check your draft against these earlier lines and the visible sources. Only change fields the evidence warrants. Preserve the requested format."
        }).to_string();
        if text.len() > 768 {
            return None;
        }
        let mut note = ModelMessage::user(text);
        note.name = Some("source_recheck".into());
        Some(Advice {
            note,
            fallback: None,
            sources: windows,
        })
    }
}
