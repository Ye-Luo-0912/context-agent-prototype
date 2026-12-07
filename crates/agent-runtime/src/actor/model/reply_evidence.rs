//! Narrow, per-turn evidence attached to an ordinary model reply.
use super::*;
use agent_contracts::VerificationSourceScope;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(in crate::actor) struct ReplyEvidence {
    /// Current file versions shown on the final packed request.
    files: BTreeMap<String, String>,
    /// A later request may lose the previous body while it replans.
    /// That cannot by itself make an unfinished check go away.
    pending_files: BTreeSet<String>,
    suite_recovery: Option<SuiteRecovery>,
    receipts: Vec<ReceiptReplyBasis>,
    pending_receipts: BTreeSet<String>,
    indirect_unconfirmed: bool,
}

#[derive(Default)]
pub(super) struct ReplyFiles {
    versions: BTreeMap<String, String>,
    indirect_unconfirmed: bool,
}

/// Typed provenance for a current ordinary receipt shown to the parent.
pub(super) struct ReceiptReplyBasis {
    recipe: String,
    reference: String,
    scope: VerificationSourceScope,
    digest: ContentDigest,
    window: (u64, u64),
    directive_revision: u64,
}

impl ReceiptReplyBasis {
    fn from_fact(fact: &crate::execution::VerificationFact) -> Option<Self> {
        let observation = fact.recipe_observation.as_deref()?;
        (observation.exited && observation.source_read_only).then_some(())?;
        Some(Self {
            recipe: observation.probe.recipe_id.clone(),
            reference: fact.evidence_ref.clone()?,
            scope: observation.source_scope,
            digest: observation.source_digest?,
            window: fact.observation_window_ms?,
            directive_revision: fact.directive_revision,
        })
    }

    fn appears_in_tool_result(&self, step: &TurnFrameStep, ok: bool) -> bool {
        let TurnFrameStep::ToolResult {
            output,
            facts: Some(facts),
            ..
        } = step
        else {
            return false;
        };
        output.tool_name == "verify.run"
            && output.ok == ok
            && output.artifact_ref.as_deref() == Some(&self.reference)
            && output.metadata["pipes_drained"] == true
            && output.metadata["artifact_truncated"] == false
            && facts.verification_source_digest() == Some(self.digest)
            && facts.verification_source_scope() == self.scope
            && facts.observation_window_ms() == Some(self.window)
            && facts.process_outcome().is_some_and(|process| {
                process.state == agent_contracts::ExecutionProcessState::Exited
                    && process.exit_code.is_some()
                    && process.success == Some(ok)
                    && !process.output_pending
            })
    }

    fn is_current(&self, execution: &crate::execution::ExecutionState) -> bool {
        self.directive_revision == execution.directive_revision
            && execution
                .latest_recipe_fact(&self.recipe)
                .is_some_and(|fact| {
                    fact.evidence_ref.as_deref() == Some(&self.reference)
                        && fact.observation_window_ms == Some(self.window)
                        && fact
                            .recipe_observation
                            .as_deref()
                            .is_some_and(|observation| {
                                observation.source_scope == self.scope
                                    && observation.source_digest == Some(self.digest)
                            })
                        && execution.verification_fact_basis_is_current(fact)
                })
    }
}

struct SuiteRecovery {
    invalidated: SuiteReplyBasis,
    resolved: bool,
}

impl ReplyEvidence {
    pub(super) fn set_files(&mut self, files: ReplyFiles) {
        self.files = files.versions;
        self.indirect_unconfirmed = files.indirect_unconfirmed;
    }

    pub(super) fn set_receipts(&mut self, receipts: Vec<ReceiptReplyBasis>) {
        self.receipts = receipts;
    }

    pub(in crate::actor) fn receipt_scopes(
        &self,
    ) -> impl Iterator<Item = VerificationSourceScope> + '_ {
        self.receipts.iter().map(|basis| basis.scope)
    }

    pub(in crate::actor) fn recheck_receipts(
        &mut self,
        execution: &crate::execution::ExecutionState,
    ) -> bool {
        let mut invalidated = false;
        for basis in &self.receipts {
            if basis.is_current(execution) {
                self.pending_receipts.remove(&basis.recipe);
            } else {
                invalidated |= self.pending_receipts.insert(basis.recipe.clone());
            }
        }
        invalidated
    }

    /// A replan still has the original tool exchange in its protocol tail.
    /// Distinguish that earlier body from a fresh read without losing it
    /// for explicit comparisons or breaking the tool-call/result pairing.
    pub(super) fn label_unconfirmed_file_reads(
        &self,
        frame: &mut TurnFrame,
        execution: &crate::execution::ExecutionState,
    ) {
        if self.pending_files.is_empty() {
            return;
        }
        for step in &mut frame.steps {
            let TurnFrameStep::ToolResult { output, .. } = step else {
                continue;
            };
            let Some(path) = output.file_path() else {
                continue;
            };
            let Some(revision) = output.file_revision() else {
                continue;
            };
            if output.tool_name == "fs.read"
                && output.ok
                && self.pending_files.contains(path)
                && !execution.checked_files.iter().any(|fact| {
                    fact.path == path
                        && fact.digest == revision
                        && fact.freshness == ResourceFreshness::Fresh
                })
            {
                output.model_content.insert_str(0,
                    "Earlier file observation. Confirm the current file before reporting its contents.\n",
                );
            }
        }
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
        self.pending_suite().is_some()
            || !self.pending_files.is_empty()
            || !self.pending_receipts.is_empty()
            || self.indirect_unconfirmed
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
        if self.indirect_unconfirmed {
            if !note.is_empty() {
                note.push('\n');
            }
            note.push_str(
                "Before reporting current contents for the file referred to indirectly, identify its path and confirm its current body.",
            );
        }
        if !self.pending_receipts.is_empty() {
            if !note.is_empty() {
                note.push('\n');
            }
            note.push_str(&format!(
                "Earlier verification no longer confirms the current source for {}. Recheck the current inputs before reporting a current result.",
                serde_json::json!(self.pending_receipts),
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
        if self.indirect_unconfirmed {
            message.push_str(" The current file referred to indirectly could not be confirmed.");
        }
        if !self.pending_receipts.is_empty() {
            message.push_str(&format!(
                " Current verification could not be confirmed for {}.",
                serde_json::json!(self.pending_receipts),
            ));
        }
        message
    }
}

/// Attach a freshness requirement to a named file's own clause. Resolve
/// path spans before reading time qualifiers so filenames are opaque and
/// a separate historical observation cannot veto a current dependency.
fn current_file_mentions<'a>(
    directive: &str,
    paths: impl IntoIterator<Item = &'a str>,
) -> BTreeSet<&'a str> {
    const SENTENCE: &[char] = &['\n', ';', '；', '。', '?', '？', '!', '！'];
    const COORDINATORS: &[&str] = &[
        " and ",
        " together with ",
        " along with ",
        " as well as ",
        ",",
        "，",
        "以及",
        "和",
        "与",
    ];
    let mut mentions: Vec<_> = paths
        .into_iter()
        .flat_map(|path| {
            agent_contracts::path_mentions_in_directive(directive, path)
                .into_iter()
                .map(move |span| (span, path))
        })
        .collect();
    mentions.sort_unstable_by_key(|(span, _)| (span.start, std::cmp::Reverse(span.end)));
    let prose = directive.to_ascii_lowercase();
    let mut current = BTreeSet::new();
    for (index, (span, path)) in mentions.iter().enumerate() {
        let previous = mentions[..index]
            .iter()
            .rev()
            .find(|(other, _)| other.end <= span.start);
        let next = mentions[index + 1..]
            .iter()
            .find(|(other, _)| other.start >= span.end);
        let left = &prose[previous.map_or(0, |(other, _)| other.end)..span.start];
        let right = &prose[span.end..next.map_or(prose.len(), |(other, _)| other.start)];
        let left = left.rsplit(SENTENCE).next().unwrap_or(left);
        let left = left.rsplit(". ").next().unwrap_or(left);
        let right = right.split(SENTENCE).next().unwrap_or(right);
        let right = right.split(". ").next().unwrap_or(right);
        let left_cut = COORDINATORS
            .iter()
            .filter_map(|separator| {
                let i = left.rfind(separator)?;
                (previous.is_some() || contains_file_spelling(&left[..i]))
                    .then_some(i + separator.len())
            })
            .max()
            .unwrap_or(0);
        let right_cut = COORDINATORS
            .iter()
            .filter_map(|separator| {
                let i = right.find(separator)?;
                let following = &right[i + separator.len()..];
                (next.is_some()
                    || contains_file_spelling(following)
                    || starts_report_clause(following))
                .then_some(i)
            })
            .min()
            .unwrap_or(right.len());
        if [&left[left_cut..], &right[..right_cut]]
            .into_iter()
            .any(has_current_qualifier)
        {
            current.insert(*path);
        }
    }
    current
}

/// An unobserved file can separate two clauses. This heuristic only
/// finds their boundary, while evidence still requires an exact known path.
fn contains_file_spelling(prose: &str) -> bool {
    prose
        .split(|c: char| c.is_whitespace() || matches!(c, '`' | '"' | '\'' | '(' | ')' | '[' | ']'))
        .any(|word| {
            word.trim_end_matches(['.', ',', '，', '。'])
                .rsplit_once('.')
                .is_some_and(|(stem, suffix)| {
                    !stem.is_empty()
                        && !suffix.is_empty()
                        && suffix.chars().all(|c| c.is_ascii_alphanumeric())
                        && suffix.chars().any(|c| c.is_ascii_alphabetic())
                })
        })
}

fn starts_report_clause(text: &str) -> bool {
    let text = text.trim_start();
    let text = text.strip_prefix("then ").unwrap_or(text);
    matches!(
        text.split_whitespace().next(),
        Some("report" | "summarize" | "describe" | "tell")
    ) || ["报告", "汇报", "总结", "说明", "告诉我"]
        .iter()
        .any(|verb| text.starts_with(verb))
}

fn has_current_qualifier(clause: &str) -> bool {
    clause
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| {
            matches!(
                word,
                "current" | "latest" | "now" | "present" | "actual" | "updated"
            )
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
}

/// A request about what a named invocation did can report that historical
/// observation even after an external edit. Current claims in any clause
/// still require a current basis. The broader reporting syntax does not
/// select the fast suite-only tool surface.
fn observed_run_recipe<'a>(
    directive: &str,
    probes: &'a [agent_contracts::VerificationProbe],
) -> Option<&'a str> {
    if has_current_qualifier(&directive.to_ascii_lowercase()) {
        return None;
    }
    if let Some(recipe) = requested_report_recipe(directive, probes) {
        return Some(recipe);
    }
    let request = directive
        .trim()
        .trim_end_matches(['.', '。', '!', '！', '?', '？']);
    let report = request.rsplit(". ").next().unwrap_or(request);
    let (action, object) = report.split_once(" and report ")?;
    if !matches!(
        object,
        "its results" | "what it checked" | "what it executed"
    ) {
        return None;
    }
    let action = action.strip_suffix(" once").unwrap_or(action);
    requested_report_recipe(&format!("{action} and report the results"), probes)
}

/// Recognize a file-valued current clause even when its reference is a
/// paraphrase. A known path in the same clause already names the dependency.
fn asks_for_unnamed_current_source(directive: &str, paths: &BTreeSet<&str>) -> bool {
    let prose = directive.to_ascii_lowercase();
    let prose = prose
        .replace(" together with ", "\n")
        .replace(" along with ", "\n")
        .replace(" and ", "\n")
        .replace("以及", "\n");
    prose
        .split(['\n', ';', '；', '。', '!', '！', '?', '？'])
        .any(|clause| {
            has_current_qualifier(clause)
                && (clause
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .any(|word| matches!(word, "file" | "source" | "module" | "script" | "config"))
                    || ["文件", "源码", "脚本", "配置", "模块"]
                        .iter()
                        .any(|word| clause.contains(word)))
                && !paths.iter().any(|path| {
                    agent_contracts::path_exactly_in_directive(clause, &path.to_ascii_lowercase())
                })
                && !contains_file_spelling(clause)
        })
}

impl RuntimeActor {
    pub(super) fn current_reply_receipts(
        &self,
        input: &ModelInput,
        closeout: Option<&str>,
        review: Option<&str>,
    ) -> Vec<ReceiptReplyBasis> {
        let Some(turn) = self.state.turn.as_ref() else {
            return Vec::new();
        };
        // A dedicated run-and-report directive asks what the execution
        // observed. Keep its existing suite/structured closeout checks;
        // an ordinary historical report is still meaningful after an edit.
        let report_run = self.report_only_directive().and_then(|directive| {
            observed_run_recipe(directive, self.services.verification_recipe_probes()?)
        });
        turn.execution
            .verifications
            .iter()
            .filter_map(|fact| {
                let basis = ReceiptReplyBasis::from_fact(fact)?;
                if report_run == Some(&basis.recipe) || !basis.is_current(&turn.execution) {
                    return None;
                }
                (closeout == Some(&basis.reference)
                    || review == Some(&basis.reference)
                    || input
                        .turn_frame
                        .steps
                        .iter()
                        .any(|step| basis.appears_in_tool_result(step, fact.ok)))
                .then_some(basis)
            })
            .collect()
    }

    pub(super) fn current_reply_files(
        &self,
        context: &MaterializedContext,
        stats: &crate::prompt::ProtocolBodyAssemblyStats,
    ) -> ReplyFiles {
        use crate::execution::ResourceFactKind;
        let Some(turn) = self.state.turn.as_ref() else {
            return ReplyFiles::default();
        };
        if self.services.resource_version_oracle().is_none() {
            return ReplyFiles::default();
        }
        let directive = self
            .state
            .task_id
            .and_then(|id| self.state.tasks.get(id))
            .map_or(turn.turn_frame.user_message.as_str(), |task| {
                turn.verification_directives(task).0
            });
        let current_files = current_file_mentions(
            directive,
            turn.execution
                .checked_files
                .iter()
                .map(|fact| fact.path.as_str()),
        );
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
        let body_facts = turn.execution.checked_files.iter().filter(|fact| {
            fact.kind == ResourceFactKind::FileBody
                && fact.freshness == ResourceFreshness::Fresh
                && agent_contracts::file_body_identity(&fact.path, &fact.digest).is_some()
                && visible_file(&fact.path, &fact.digest)
        });
        let mut versions = body_facts
            .clone()
            .filter(|fact| current_files.contains(fact.path.as_str()))
            .map(|fact| (fact.path.clone(), fact.digest.clone()))
            .collect::<BTreeMap<_, _>>();

        // Generic requests about the workspace do not create a file
        // dependency before any file body has been observed.
        let has_file_observation = turn
            .execution
            .checked_files
            .iter()
            .any(|fact| fact.kind == ResourceFactKind::FileBody);
        let indirect_needed =
            has_file_observation && asks_for_unnamed_current_source(directive, &current_files);
        let indirect_unconfirmed = indirect_needed && {
            let reads: BTreeSet<_> = turn
                .turn_frame
                .steps
                .iter()
                .filter_map(|step| match step {
                    TurnFrameStep::ToolResult {
                        output,
                        facts: Some(facts),
                        ..
                    } if output.ok && output.tool_name == "fs.read" => {
                        Some(facts.resource_touches())
                    }
                    _ => None,
                })
                .flatten()
                .map(|touch| touch.path.as_str())
                .filter(|path| {
                    !agent_contracts::path_exactly_in_directive(directive, path)
                        || current_files.contains(path)
                })
                .collect();
            let mut visible = false;
            // An unnamed reference can depend on several files, including a
            // file discovered through an index. Check the observed versions
            // from this turn which are still visible, or visible prior
            // bodies if no current read has narrowed the set.
            for fact in body_facts {
                let path = fact.path.as_str();
                if if reads.is_empty() {
                    !agent_contracts::path_exactly_in_directive(directive, path)
                        || current_files.contains(path)
                } else {
                    reads.contains(path)
                } {
                    versions.insert(fact.path.clone(), fact.digest.clone());
                    visible = true;
                }
            }
            !visible
        };
        ReplyFiles {
            versions,
            indirect_unconfirmed,
        }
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
    use super::{asks_for_unnamed_current_source, current_file_mentions, observed_run_recipe};

    #[test]
    fn observing_a_named_run_does_not_remove_an_explicit_current_requirement() {
        let probes = [agent_contracts::VerificationProbe {
            recipe_id: "python.unittest".into(),
            recipe_revision: "v2".into(),
            definition_digest: String::new(),
        }];
        assert_eq!(
            observed_run_recipe(
                "CASE. Run python.unittest once and report what it checked.",
                &probes
            ),
            Some("python.unittest"),
        );
        for directive in [
            "Report CURRENT behavior. Run python.unittest once and report what it checked.",
            "Read rationale.txt, run python.unittest, and report what the test and that file establish.",
        ] {
            assert_eq!(observed_run_recipe(directive, &probes), None);
        }
    }

    fn asks_for_current_file(directive: &str, path: &str) -> bool {
        current_file_mentions(directive, [path]).contains(path)
    }

    #[test]
    fn mixed_current_and_historical_mentions_keep_their_own_source() {
        let paths = ["src/previous.rs", "reports/previous.txt"];
        for directive in [
            "Report the current handler in src/previous.rs together with the recorded incident in reports/previous.txt.",
            "报告 src/previous.rs 当前的处理函数和 reports/previous.txt 中记录的历史事件。",
            "Report the earlier and the current value in src/previous.rs.",
            "Report the current and earlier values in src/previous.rs.",
            "From reports/previous.txt report the historical event, along with the current value in src/previous.rs.",
        ] {
            assert_eq!(
                current_file_mentions(directive, paths),
                ["src/previous.rs"].into_iter().collect(),
                "{directive}"
            );
        }
        assert!(
            current_file_mentions("Report the recorded event in reports/previous.txt.", paths)
                .is_empty()
        );
        assert!(
            current_file_mentions(
                "Report the recorded value in src/current.rs.",
                ["src/current.rs"]
            )
            .is_empty()
        );
        assert!(
            current_file_mentions(
                "Inspect src/previous.rs and report the exact current evidence.",
                paths
            )
            .is_empty()
        );
    }

    #[test]
    fn unnamed_current_references_support_paraphrases_and_merge_named_targets() {
        let paths = ["src/router.rs"].into_iter().collect();
        for directive in [
            "Report the current handler in the routing source you inspected, together with the recorded incident in reports/previous.txt.",
            "Report the current handler in the routing source you looked at.",
            "报告上次翻过的路由文件当前的处理函数，以及旧事件记录。",
            "Report the current value in src/router.rs and the current value in the other source.",
        ] {
            assert!(
                asks_for_unnamed_current_source(directive, &paths),
                "{directive}"
            );
        }
        for directive in [
            "Report the recorded value in the source you inspected.",
            "Report the current handler in the source you inspected (src/router.rs).",
            "报告刚才看过的路由文件 (src/router.rs) 当前的处理函数。",
            "Inspect src/router.rs and report the exact current evidence.",
        ] {
            assert!(
                !asks_for_unnamed_current_source(directive, &paths),
                "{directive}"
            );
        }
    }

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
