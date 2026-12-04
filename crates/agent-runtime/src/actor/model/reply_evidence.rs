//! Narrow, per-turn evidence attached to an ordinary model reply.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(in crate::actor) struct ReplyEvidence {
    /// Current file versions shown on the final packed request.
    files: BTreeMap<String, String>,
    /// A later request may lose the previous body while it replans.
    /// That cannot by itself make an unfinished check go away.
    pending_files: BTreeSet<String>,
    suite_recovery: Option<SuiteRecovery>,
}

struct SuiteRecovery {
    invalidated: SuiteReplyBasis,
    resolved: bool,
}

impl ReplyEvidence {
    pub(in crate::actor) fn set_files(&mut self, files: BTreeMap<String, String>) {
        self.files = files;
    }

    pub(in crate::actor) fn recovering_suite(&self) -> bool {
        self.suite_recovery.is_some()
    }

    fn pending_suite(&self) -> Option<&SuiteReplyBasis> {
        self.suite_recovery
            .as_ref()
            .filter(|recovery| !recovery.resolved)
            .map(|recovery| &recovery.invalidated)
    }

    fn is_pending(&self) -> bool {
        self.pending_suite().is_some() || !self.pending_files.is_empty()
    }

    pub(in crate::actor) fn recovery_note(&self) -> Option<ModelMessage> {
        let mut note = String::new();
        if let Some(suite) = self.pending_suite() {
            note.push_str(&format!(
                "The test receipt from call {} is an earlier observation and its current applicability could not be confirmed. Recheck the requested verification before reporting a current result.",
                serde_json::json!(suite.call_id),
            ));
        }
        if !self.pending_files.is_empty() {
            if !note.is_empty() {
                note.push('\n');
            }
            note.push_str(&format!(
                "Before reporting a current result, use confirmed file versions in this request or read the current files at these paths: {}.",
                serde_json::json!(self.pending_files),
            ));
        }
        (!note.is_empty()).then(|| ModelMessage::user(note))
    }

    fn failure_message(&self) -> String {
        let mut message = String::from(
            "The current result could not be confirmed. This turn did not deliver an answer based on outdated evidence.",
        );
        if let Some(suite) = self.pending_suite() {
            message.push_str(&format!(
                " The test result from call {} remains an observation from the earlier run.",
                serde_json::json!(suite.call_id),
            ));
        }
        if !self.pending_files.is_empty() {
            message.push_str(&format!(
                " The current file contents are unconfirmed for {}.",
                serde_json::json!(self.pending_files),
            ));
        }
        message
    }
}

/// Recognize concrete current-value clauses naming a file. Do not bind a
/// separately requested historical observation (e.g. "the recorded incident")
/// merely because the request also asks for a current value.
fn asks_for_current_file(directive: &str, path: &str) -> bool {
    directive
        .split(['\n', ';', '；', '。', '?', '？', '!', '！'])
        .flat_map(|sentence| sentence.split(". "))
        .flat_map(|sentence| sentence.split(" and "))
        .flat_map(|clause| clause.split(['，', ',']))
        .flat_map(|clause| clause.split("以及"))
        .any(|clause| {
            if !agent_contracts::path_exactly_in_directive(clause, path) {
                return false;
            }
            let historical = clause
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(|word| {
                    ["recorded", "earlier", "previous", "original", "historical"]
                        .iter()
                        .any(|cue| word.eq_ignore_ascii_case(cue))
                })
                || ["历史", "之前", "原先", "先前", "旧版"]
                    .iter()
                    .any(|cue| clause.contains(cue));
            if historical {
                return false;
            }
            clause
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(|word| {
                    ["current", "latest", "now", "present", "actual", "updated"]
                        .iter()
                        .any(|cue| word.eq_ignore_ascii_case(cue))
                })
                || [
                    "当前",
                    "最新",
                    "目前",
                    "现在",
                    "现行",
                    "更新后",
                    "改动后",
                    "实际",
                ]
                .iter()
                .any(|cue| clause.contains(cue))
        })
}

impl RuntimeActor {
    pub(super) fn current_reply_files(
        &self,
        context: &MaterializedContext,
        stats: &crate::prompt::ProtocolBodyAssemblyStats,
    ) -> BTreeMap<String, String> {
        use crate::execution::ResourceFactKind;
        let Some(turn) = self.state.turn.as_ref() else {
            return BTreeMap::new();
        };
        if self.services.resource_version_oracle().is_none() {
            return BTreeMap::new();
        }
        let directive = self
            .state
            .task_id
            .and_then(|id| self.state.tasks.get(id))
            .map_or(turn.turn_frame.user_message.as_str(), |task| {
                turn.verification_directives(task).0
            });
        let visible_file = |path: &str, digest: &str| {
            stats
                .file_body_windows
                .iter()
                .any(|window| window.path == path && window.revision.as_deref() == Some(digest))
                || context.foreground.iter().chain(&context.items).any(|item| {
                    item.file_path.as_deref() == Some(path)
                        && item.file_revision.as_deref() == Some(digest)
                        && (item.kind == agent_contracts::ContextKind::FileObservation
                            || item.kind == agent_contracts::ContextKind::ToolObservation
                                && item.source.as_deref() == Some("tool:fs.read"))
                })
        };
        turn.execution
            .checked_files
            .iter()
            .filter(|fact| {
                fact.kind == ResourceFactKind::FileBody
                    && fact.freshness == ResourceFreshness::Fresh
                    && agent_contracts::file_body_identity(&fact.path, &fact.digest).is_some()
                    && asks_for_current_file(directive, &fact.path)
                    && visible_file(&fact.path, &fact.digest)
            })
            .map(|fact| (fact.path.clone(), fact.digest.clone()))
            .collect()
    }

    /// Apply a bounded workspace revision check. Keep the old versions as
    /// historical observations and let normal model preparation refresh the
    /// facts before a replan. A missing lookup or missing body in a later
    /// request does not discharge an already invalidated file dependency.
    pub(in crate::actor) async fn recheck_reply_files(&mut self) -> bool {
        let Some(turn) = self.state.turn.as_ref() else {
            return false;
        };
        if turn.reply_evidence.files.is_empty() {
            return false;
        }
        let checks = if let Some(oracle) = self.services.resource_version_oracle() {
            let paths = turn.reply_evidence.files.keys().cloned().collect();
            crate::execution::check_resource_revisions_until(
                oracle,
                paths,
                tokio::time::Instant::now() + super::super::revalidation::REVALIDATION_TIMEOUT,
            )
            .await
        } else {
            Default::default()
        };
        let Some(turn) = self.state.turn.as_mut() else {
            return false;
        };
        let mut changed = false;
        for (path, digest) in &turn.reply_evidence.files {
            if matches!(checks.get(path), Some(Ok(Some(current))) if current == digest) {
                turn.reply_evidence.pending_files.remove(path);
            } else {
                changed |= turn.reply_evidence.pending_files.insert(path.clone());
                for fact in &mut turn.execution.checked_files {
                    if fact.path == *path && fact.digest == *digest {
                        fact.freshness = ResourceFreshness::NeedsRevalidation;
                    }
                }
            }
        }
        changed
    }

    pub(in crate::actor) fn recheck_suite_reply_basis(&mut self) -> bool {
        if self
            .state
            .turn
            .as_ref()
            .is_none_or(|turn| turn.suite_reply_basis.is_none())
        {
            return false;
        }
        let current = self.current_suite_reply_basis();
        let Some(turn) = self.state.turn.as_mut() else {
            return false;
        };
        let Some(dispatched) = turn.suite_reply_basis.as_ref() else {
            return false;
        };
        if current.as_ref() == Some(dispatched) {
            if let Some(recovery) = turn.reply_evidence.suite_recovery.as_mut() {
                recovery.resolved = true;
            }
            return false;
        }
        let newly_invalidated = turn.reply_evidence.pending_suite() != Some(dispatched);
        turn.reply_evidence.suite_recovery = Some(SuiteRecovery {
            invalidated: dispatched.clone(),
            resolved: false,
        });
        newly_invalidated
    }

    pub(in crate::actor) fn unconfirmed_reply_message(&self) -> Option<String> {
        let turn = self.state.turn.as_ref()?;
        turn.reply_evidence
            .is_pending()
            .then(|| turn.reply_evidence.failure_message())
    }
}

#[cfg(test)]
mod tests {
    use super::asks_for_current_file;

    #[test]
    fn current_value_scope_keeps_the_explicit_historical_clause_separate() {
        let request = "Report the current handler in src/router.rs and the recorded incident in reports/previous.txt.";
        assert!(asks_for_current_file(request, "src/router.rs"));
        assert!(!asks_for_current_file(request, "reports/previous.txt"));
        assert!(asks_for_current_file(
            "报告 src/router.rs 中当前的值，以及历史事件。",
            "src/router.rs"
        ));
        assert!(!asks_for_current_file(
            "Report the current value in src/router.rs.bak.",
            "src/router.rs"
        ));
        assert!(asks_for_current_file(
            "Check what src/router.rs contains now.",
            "src/router.rs"
        ));
        assert!(asks_for_current_file(
            "确认改动后 src/router.rs 的配置值。",
            "src/router.rs"
        ));
        assert!(!asks_for_current_file(
            "Explain the earlier recorded value in reports/old.txt.",
            "reports/old.txt"
        ));
    }
}
