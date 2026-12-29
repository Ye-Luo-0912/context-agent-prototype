//! Narrow, per-turn evidence attached to an ordinary model reply.
use super::*;
use agent_contracts::{FileBodyWindow, SearchObservation, ToolRisk, VerificationSourceScope};
use futures_util::{StreamExt, stream};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(in crate::actor) struct ReplyEvidence {
    pub(in crate::actor) disputed_output: Option<String>,
    pub(in crate::actor) disputed_receipt: Option<String>,
    observed: ReplySources,
    write_search: Option<Box<WriteSearch>>,
    // Acknowledged full exposures only. This does not provide body coverage
    // on a later request or satisfy a write/receipt dependency.
    prior_exposures: Vec<(u64, FileBodyWindow)>,
    // Version dependencies of an actually presented question. No permission
    // or coverage is inferred when a later request omits the original body.
    decision_versions: BTreeMap<String, String>,
    // A verified local change is sufficient for a view citation only.
    // Other decision dependencies still require their own coverage.
    view_versions: BTreeMap<String, String>,
    // A subsequent assembly may omit a stale body, or include a different
    // window of the same file. Neither repairs an invalidated dependency.
    pending_files: BTreeMap<String, Vec<FileBodyWindow>>,
    pending_searches: BTreeMap<ContentDigest, SearchObservation>,
    pending_file_bodies: BTreeSet<String>,
    pending_note_absences: BTreeSet<String>,
    refreshable_file: Option<FileBodyWindow>,
    source_refresh_calls: Vec<(String, String)>,
    search_refresh_call: Option<String>,
    suite_recovery: Option<SuiteRecovery>,
    receipts: Vec<ReceiptReplyBasis>,
    pending_receipts: BTreeSet<String>,
    /// Directive revision for which an indirect/unnamed current file reference
    /// had no visible file/evidence source yet.
    indirect_unconfirmed: Option<u64>,
    /// Directive revision for which one bounded replan round has already been
    /// offered on an unconfirmed indirect file reference.
    indirect_replan_offered: Option<u64>,
}

// One complete search on the request that led to a named write. Keep only
// verification identities during this turn, never the old result text.
struct WriteSearch {
    directive: u64,
    prior: SearchObservation,
    addition: Option<Box<super::search_scope::Addition>>,
}

#[derive(Default)]
pub(super) struct ReplySources {
    view_versions: Vec<(String, String)>,
    // Status-only observations on this packet or its draft. A reminder
    // or handoff does not supply a body or resolve unrelated references.
    watch_versions: BTreeMap<String, String>,
    view_updates: Vec<FileBodyWindow>,
    files: BTreeMap<String, Vec<FileBodyWindow>>,
    restored_outputs: Vec<FileBodyWindow>,
    searches: BTreeMap<ContentDigest, SearchObservation>,
    addition: Option<Box<super::search_scope::Addition>>,
    required_bodies: BTreeSet<String>,
    observed_absences: BTreeSet<String>,
    note_absences: BTreeSet<String>,
    pub(super) indirect_unconfirmed: Option<u64>,
}

impl ReplySources {
    pub(super) fn bind_watch_status(
        &mut self,
        mut checked: agent_contracts::NoteReplyDependency,
        changed: &[String],
        missing: &[String],
        reread: bool,
    ) {
        checked
            .files
            .retain(|window| reread || changed.contains(&window.path));
        checked.absent_paths.retain(|p| missing.contains(p));
        self.bind_note_status(checked);
    }

    pub(super) fn bind_note_status(&mut self, checked: agent_contracts::NoteReplyDependency) {
        for window in checked.files {
            if let Some(version) = window.revision {
                self.watch_versions.insert(window.path, version);
            }
        }
        self.note_absences.extend(checked.absent_paths);
    }

    /// A delegated conclusion depends on source versions. It does not give
    /// the parent a file body, a verified read window or permission to read.
    pub(super) fn bind_research_revisions(
        &mut self,
        versions: impl Iterator<Item = (String, String)>,
    ) {
        self.bind_excerpt_revisions(versions);
    }

    /// Versions guard a later reply. A compact quotation in a state
    /// message never creates or expands the underlying file window.
    pub(super) fn bind_excerpt_revisions(
        &mut self,
        versions: impl Iterator<Item = (String, String)>,
    ) {
        self.view_versions.extend(versions);
    }

    pub(super) fn attach_search_addition(&mut self, addition: Box<super::search_scope::Addition>) {
        if self.searches.get(&addition.search.query) == Some(&addition.search) {
            self.add_file(addition.read.clone());
            self.addition = Some(addition);
        }
    }

    pub(super) fn add_file(&mut self, window: FileBodyWindow) {
        self.indirect_unconfirmed = None;
        let windows = self.files.entry(window.path.clone()).or_default();
        if !windows.contains(&window) {
            windows.push(window);
        }
    }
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
    /// Saving a guide does not count as another read. Keep its exact source
    /// revisions subject to the ordinary final file checks.
    pub(in crate::actor) fn bind_guide_versions(&mut self, note: &agent_contracts::TaskNote) {
        for source in &note.evidence {
            if let Some(window) = &source.observed_body
                && let Some(version) = &window.revision
            {
                self.view_versions
                    .entry(window.path.clone())
                    .or_insert_with(|| version.clone());
            }
        }
    }

    pub(in crate::actor) fn bind_write_search(
        &mut self,
        output: &agent_contracts::ToolOutput,
        directive: &str,
        revision: u64,
    ) {
        if self.write_search.is_some()
            || !output.ok
            || output.tool_name != "fs.write"
            || self.observed.searches.len() != 1
        {
            return;
        }
        let Some(facts) = output.native_execution_facts() else {
            return;
        };
        let [touch] = facts.resource_touches() else {
            return;
        };
        if facts.may_mutate_workspace() != Some(true)
            || touch.revision.is_none()
            || !agent_contracts::path_exactly_in_directive(directive, &touch.path)
        {
            return;
        }
        if let Some(search) = self.observed.searches.values().next()
            && search.complete
            && search.is_bounded()
            && !search.directories.is_empty()
        {
            self.write_search = Some(Box::new(WriteSearch {
                directive: revision,
                prior: search.clone(),
                addition: None,
            }));
        }
    }

    // An unacknowledged dispatch, omitted note or forged message cannot
    // extend a previous search. A fresh, complete native scan supersedes it.
    pub(in crate::actor) fn acknowledge_write_search(&mut self) {
        let Some(bound) = &mut self.write_search else {
            return;
        };
        let Some(search) = self.observed.searches.get(&bound.prior.query) else {
            return;
        };
        if search.complete {
            bound.prior.clone_from(search);
            bound.addition = self
                .observed
                .addition
                .as_ref()
                .filter(|a| &a.search == search)
                .cloned();
        }
    }

    pub(super) fn carry_write_search(
        &self,
        sources: &mut ReplySources,
        frame: &TurnFrame,
        directive: u64,
    ) {
        let Some(bound) = &self.write_search else {
            return;
        };
        let query = bound.prior.query;
        if bound.directive != directive || self.pending_searches.contains_key(&query) {
            return;
        }
        let fresh = sources.searches.get(&query).is_some_and(|s| {
            s.complete && *s != bound.prior && frame.steps.iter().any(|step| {
                matches!(step,TurnFrameStep::ToolResult {output, facts:Some(facts), ..}
                    if output.ok && output.tool_name == "search.grep"
                    && output.native_execution_facts().is_some() && facts.search_observation()==Some(s))
            })
        });
        if !fresh {
            sources.searches.insert(query, bound.prior.clone());
            if sources.addition.is_none() {
                // Revalidate the output version without adding a body to
                // this request or granting it readback coverage.
                sources.addition.clone_from(&bound.addition);
            }
        }
    }

    pub(in crate::actor) fn included_file(&self, window: &FileBodyWindow) -> bool {
        self.observed
            .files
            .get(&window.path)
            .is_some_and(|rows| rows.contains(window))
    }

    /// A co-scheduled search may precede the readbacks. Only the Runtime's
    /// exact search call can occupy that slot, never another model action.
    pub(in crate::actor) fn readback_steps<'a>(
        &self,
        history: &'a [TurnFrameStep],
        n: usize,
    ) -> Option<(&'a [TurnFrameStep], &'a [TurnFrameStep])> {
        let index = history
            .iter()
            .rposition(|s| matches!(s, TurnFrameStep::AssistantToolCalls { .. }))?;
        let TurnFrameStep::AssistantToolCalls { calls, .. } = &history[index] else {
            return None;
        };
        let results = &history[index + 1..];
        if calls.len() != results.len() {
            return None;
        }
        let offset = match calls.len().checked_sub(n)? {
            0 => 0,
            1 if self.is_search_refresh_call(&calls[0].id)
                && matches!(&results[0],TurnFrameStep::ToolResult{output,..}
                    if output.ok && output.tool_name=="search.grep" && output.call_id==calls[0].id) =>
            {
                1
            }
            _ => return None,
        };
        for c in &calls[offset..] {
            if c.name != "fs.read"
                || !self.is_source_refresh_call(&c.id)
                || !results[offset..].iter().any(
                    |s| matches!(s,TurnFrameStep::ToolResult{output,..} if output.call_id==c.id),
                )
            {
                return None;
            }
        }
        Some((&history[index.checked_sub(n)?..index], &results[offset..]))
    }

    /// Confirm the exact preceding batch: one or two committed writes, a
    /// complete Runtime read of each, then the model's single correction.
    /// A sibling must remain a delivery dependency even if a later pack
    /// drops its observation.
    fn correction_basis(
        &self,
        history: &[TurnFrameStep],
        execution: &crate::execution::ExecutionState,
        attempt: &str,
        prior: &FileBodyWindow,
    ) -> Option<Vec<FileBodyWindow>> {
        let calls = &self.source_refresh_calls;
        let n = calls.len();
        if !(1..=2).contains(&n)
            || !calls
                .iter()
                .any(|(id, path)| id == attempt && path == &prior.path)
        {
            return None;
        }
        let [
            before @ ..,
            TurnFrameStep::AssistantToolCalls { calls: edit, .. },
        ] = history
        else {
            return None;
        };
        let (writes, reads) = self.readback_steps(before, n)?;
        if edit.len() != 1 || edit[0].name != "fs.write" {
            return None;
        }
        let mut peers = Vec::new();
        for (id, path) in calls {
            let window = reads.iter().find_map(|step| match step {
                TurnFrameStep::ToolResult {
                    output,
                    facts: Some(facts),
                    ..
                } if &output.call_id == id => {
                    crate::actor::evidence_review::admitted_file_window(output, facts)
                }
                _ => None,
            })?;
            let matches_write = writes.iter().any(|step| {
                let TurnFrameStep::ToolResult { output, facts: Some(facts), .. } = step else {return false;};
                output.ok
                    && output.tool_name == "fs.write"
                    && facts.may_mutate_workspace() == Some(true)
                    && matches!(facts.resource_touches(), [t] if t.path == *path && t.revision == window.revision)
            });
            if window.path != *path
                || !window.covers_file
                || !self.observed.files.get(path)?.contains(&window)
                || !execution.task_wrote(path, window.revision.as_deref()?)
                || !matches_write
            {
                return None;
            }
            if path != &prior.path {
                peers.push(window);
            } else if window != *prior {
                return None;
            }
        }
        (peers.len() + 1 == n).then_some(peers)
    }

    pub(super) fn bind_decision_inputs(
        &mut self,
        versions: Option<BTreeMap<String, String>>,
        stats: &crate::prompt::ProtocolBodyAssemblyStats,
        execution: &crate::execution::ExecutionState,
        sources: &mut ReplySources,
    ) {
        if let Some(versions) = versions {
            self.decision_versions.extend(versions);
        }
        // A citation guards the earlier decision after its full body leaves
        // the request. It grants no coverage. A current whole file or
        // byte-verified change can advance only the relevant guard.
        for (path, version) in std::mem::take(&mut sources.view_versions) {
            self.view_versions.entry(path).or_insert(version);
        }
        for read in std::mem::take(&mut sources.view_updates) {
            if let Some(expected) = self.view_versions.get_mut(&read.path)
                && let Some(version) = &read.revision
            {
                expected.clone_from(version);
                sources.add_file(read);
            }
        }
        if self.decision_versions.is_empty() && self.view_versions.is_empty() {
            return;
        }
        for window in &stats.file_body_windows {
            if window.complete
                && window.covers_file
                && (self.decision_versions.contains_key(&window.path)
                    || self.view_versions.contains_key(&window.path))
                && let Some(rev) = window.revision.as_ref()
                && execution.fact_for(&window.path).is_some_and(|fact| {
                    fact.freshness == agent_contracts::ResourceFreshness::Fresh
                        && fact.digest == *rev
                })
            {
                for versions in [&mut self.decision_versions, &mut self.view_versions] {
                    if let Some(expected) = versions.get_mut(&window.path) {
                        expected.clone_from(rev);
                    }
                }
                sources.add_file(window.clone());
            }
        }
    }

    pub(in crate::actor) fn acknowledge_restored(&mut self, directive: u64) {
        for w in &self.observed.restored_outputs {
            self.prior_exposures
                .retain(|(id, old)| *id == directive && old.path != w.path);
            self.prior_exposures.insert(0, (directive, w.clone()));
        }
        self.prior_exposures
            .truncate(crate::execution::body_cache::MAX_CARRIED_READS);
    }

    pub(super) fn previously_shown(&self, directive: u64, w: &FileBodyWindow) -> bool {
        !self.is_pending()
            && self
                .prior_exposures
                .iter()
                .any(|(id, seen)| *id == directive && seen == w)
    }

    pub(super) fn set_sources(&mut self, sources: ReplySources, reviewing_draft: bool) {
        let incoming_indirect = sources.indirect_unconfirmed;
        if reviewing_draft {
            // Only the immediately preceding input can support a readback.
            self.observed.restored_outputs = sources.restored_outputs;
            // The next answer can reuse the draft even when a late pack
            // removed the corresponding tool exchange.
            for (path, windows) in sources.files {
                let previous = self.observed.files.entry(path).or_default();
                previous.retain(|old| !replacement_covers(&windows, old));
                for window in windows {
                    if !previous.contains(&window) {
                        previous.push(window);
                    }
                }
            }
            self.observed.searches.extend(sources.searches);
            self.observed.addition = sources.addition;
            self.observed
                .required_bodies
                .extend(sources.required_bodies);
            self.observed.note_absences.extend(sources.note_absences);
            self.observed.watch_versions.extend(sources.watch_versions);
            self.observed.observed_absences = sources.observed_absences;
        } else {
            self.observed = sources;
        }
        let next_indirect = if !self.observed.files.is_empty() {
            None
        } else {
            incoming_indirect
        };
        match next_indirect {
            None => self.indirect_replan_offered = None,
            Some(rev)
                if self
                    .indirect_replan_offered
                    .is_some_and(|offered| offered != rev) =>
            {
                self.indirect_replan_offered = None;
            }
            Some(_) => {}
        }
        self.indirect_unconfirmed = next_indirect;
    }

    pub(in crate::actor) fn claim_indirect_replan(&mut self) -> bool {
        let Some(revision) = self.indirect_unconfirmed else {
            return false;
        };
        if self.indirect_replan_offered == Some(revision) {
            return false;
        }
        self.indirect_replan_offered = Some(revision);
        true
    }

    pub(in crate::actor) fn has_reply_checks(&self) -> bool {
        !self.observed.files.is_empty()
            || !self.observed.watch_versions.is_empty()
            || !self.observed.searches.is_empty()
            || !self.observed.required_bodies.is_empty()
            || !self.observed.note_absences.is_empty()
            || !self.observed.observed_absences.is_empty()
            || !self.decision_versions.is_empty()
            || !self.view_versions.is_empty()
            || !self.receipts.is_empty()
            || self.is_pending()
    }

    pub(super) fn set_receipts(
        &mut self,
        mut receipts: Vec<ReceiptReplyBasis>,
        reviewing_draft: bool,
    ) {
        if reviewing_draft {
            for prior in std::mem::take(&mut self.receipts) {
                if !receipts.iter().any(|new| new.recipe == prior.recipe) {
                    receipts.push(prior);
                }
            }
        }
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
        selected: &[FileBodyWindow],
    ) {
        for step in &mut frame.steps {
            let TurnFrameStep::ToolResult { output, facts, .. } = step else {
                continue;
            };
            if output.tool_name == "search.grep"
                && let Some(observed) = facts
                    .as_deref()
                    .and_then(|facts| facts.search_observation())
                && self.pending_searches.get(&observed.query) == Some(observed)
            {
                output.model_content.insert_str(0,
                    "Earlier search result. Repeat the relevant search before using this result as current evidence.\n",
                );
                continue;
            }
            let Some(path) = output.file_path() else {
                continue;
            };
            let Some(revision) = output.file_revision() else {
                continue;
            };
            if output.tool_name != "fs.read"
                || !output.ok
                || (selected.is_empty() && !self.pending_files.contains_key(path))
            {
                continue;
            }
            // On A -> B -> A, confirming the restored selection clears
            // the pending reply check. B remains a historical comparison
            // on the review request and must still carry its warning.
            let fresh = execution
                .fact_for(path)
                .filter(|f| f.freshness == ResourceFreshness::Fresh)
                .map(|f| f.digest.as_str());
            let restored = fresh.is_some()
                && selected
                    .iter()
                    .any(|w| w.path == path && w.revision.as_deref() == fresh);
            if (self.pending_files.contains_key(path) || restored) && fresh != Some(revision) {
                output.model_content.insert_str(0,
                    "Earlier file observation. Confirm the current file before reporting its contents.\n",
                );
            }
        }
    }

    fn recheck_sources(
        &mut self,
        execution: &mut crate::execution::ExecutionState,
        checks: &crate::execution::ResourceRevisionChecks,
        memberships: &BTreeMap<String, ContentDigest>,
    ) -> bool {
        let current = |path: &str| match checks.get(path) {
            Some(Ok(Some(version))) => Some(version.as_str()),
            _ => None,
        };
        let absent = |path: &str| {
            self.observed.observed_absences.contains(path)
                && matches!(checks.get(path), Some(Ok(None)))
        };
        let mut changed = false;
        let confirmed_body = |path: &str| {
            absent(path)
                || current(path).is_some_and(|revision| {
                    self.observed.files.get(path).is_some_and(|windows| {
                        windows.iter().any(|window| {
                            window.complete && window.revision.as_deref() == Some(revision)
                        })
                    })
                })
        };
        self.pending_files.retain(|path, _| !absent(path));
        self.pending_file_bodies
            .retain(|path| !confirmed_body(path));
        for (path, expected) in self
            .decision_versions
            .iter()
            .chain(&self.view_versions)
            .chain(&self.observed.watch_versions)
        {
            if current(path) != Some(expected) {
                changed |= self.pending_file_bodies.insert(path.clone());
            }
        }
        let missing_confirmed = |path: &str| matches!(checks.get(path), Some(Ok(None)));
        self.pending_note_absences
            .retain(|path| !missing_confirmed(path) && !confirmed_body(path));
        for path in &self.observed.note_absences {
            if !missing_confirmed(path) && !confirmed_body(path) {
                changed |= self.pending_note_absences.insert(path.clone());
            }
        }
        for path in &self.observed.required_bodies {
            if !confirmed_body(path) {
                changed |= self.pending_file_bodies.insert(path.clone());
            }
        }
        for (path, windows) in &self.observed.files {
            if absent(path) {
                continue;
            }
            let revision = current(path);
            if revision.is_some()
                && windows
                    .iter()
                    .all(|window| window.revision.as_deref() == revision)
            {
                if self.pending_files.get(path).is_some_and(|pending| {
                    pending.iter().all(|old| {
                        old.revision.as_deref() == revision || replacement_covers(windows, old)
                    })
                }) {
                    self.pending_files.remove(path);
                }
            } else {
                let pending = self.pending_files.entry(path.clone()).or_default();
                for window in windows.iter().filter(|w| w.revision.as_deref() != revision) {
                    if !pending.contains(window) {
                        pending.push(window.clone());
                        changed = true;
                    }
                }
                for fact in &mut execution.checked_files {
                    if fact.path == *path && Some(fact.digest.as_str()) != revision {
                        fact.freshness = ResourceFreshness::NeedsRevalidation;
                    }
                }
            }
        }
        self.refreshable_file = None;
        if self.pending_files.len() == 1
            && self.pending_file_bodies.is_empty()
            && self.pending_note_absences.is_empty()
            && let Some((path, windows)) = self.pending_files.first_key_value()
            && let Some(revision) = current(path)
            && windows.iter().all(|window| {
                window.complete
                    && window
                        .revision
                        .as_deref()
                        .is_some_and(|previous| previous != revision)
            })
        {
            // A whole-file observation or one exact range has an unambiguous
            // repair. Unknown and disjoint scopes stay with model-directed reads.
            self.refreshable_file = windows
                .iter()
                .find(|window| window.covers_file)
                .or_else(|| {
                    let first = windows.first()?;
                    if first
                        .start_line
                        .zip(first.end_line)
                        .is_some_and(|(lo, hi)| lo > 0 && hi >= lo)
                        && windows.iter().all(|window| {
                            window.start_line == first.start_line
                                && window.end_line == first.end_line
                        })
                    {
                        Some(first)
                    } else {
                        None
                    }
                })
                .cloned();
        }
        for (query, search) in &self.observed.searches {
            // The only replacement for a directory stamp is a separately
            // rendered, verified addition to that exact search. Never clear
            // an earlier unresolved search with an incremental observation.
            let addition = self
                .observed
                .addition
                .as_ref()
                .filter(|a| &a.search == search);
            let valid = search
                .files
                .iter()
                .all(|(path, digest)| current(path) == Some(digest.to_string().as_str()))
                && addition.is_none_or(|a| {
                    !self.pending_searches.contains_key(query)
                        && current(&a.read.path) == a.read.revision.as_deref()
                })
                && search.directories.iter().all(|(path, digest)| {
                    let expected = addition
                        .filter(|a| a.directory == *path)
                        .map_or(digest, |a| &a.current_membership);
                    memberships.get(path) == Some(expected)
                });
            if valid {
                if self
                    .pending_searches
                    .get(query)
                    .is_some_and(|prior| !prior.complete || search.complete)
                {
                    self.pending_searches.remove(query);
                }
            } else if !self.pending_searches.contains_key(query) {
                self.pending_searches.insert(*query, search.clone());
                changed = true;
            }
        }
        changed
    }

    pub(in crate::actor) fn is_source_refresh_call(&self, call_id: &str) -> bool {
        self.source_refresh_calls
            .iter()
            .any(|(id, _)| id == call_id)
    }

    pub(in crate::actor) fn is_search_refresh_call(&self, call_id: &str) -> bool {
        self.search_refresh_call.as_deref() == Some(call_id)
    }

    pub(in crate::actor) fn source_refresh_path(&self) -> Option<&str> {
        let (_, path) = self.source_refresh_calls.first()?;
        self.source_refresh_calls
            .iter()
            .all(|(_, p)| p == path)
            .then_some(path)
    }

    pub(super) fn just_refreshed_source(&self, frame: &TurnFrame) -> bool {
        self.source_refresh_path().is_some()
            && matches!(frame.steps.last(), Some(TurnFrameStep::ToolResult { output, .. })
            if output.ok && output.tool_name == "fs.read" && self.is_source_refresh_call(&output.call_id))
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
            || !self.pending_file_bodies.is_empty()
            || !self.pending_note_absences.is_empty()
            || !self.pending_receipts.is_empty()
            || !self.pending_searches.is_empty()
            || self.indirect_unconfirmed.is_some()
    }

    fn pending_file_paths(&self) -> BTreeSet<&str> {
        self.pending_file_bodies
            .iter()
            .chain(self.pending_files.keys())
            .chain(&self.pending_note_absences)
            .map(String::as_str)
            .collect()
    }

    pub(in crate::actor) fn recovery_note(
        &self,
        execution: &crate::execution::ExecutionState,
        exposed: &[FileBodyWindow],
        frame: &TurnFrame,
        rendered_frame: &TurnFrame,
        indirect_unconfirmed_now: bool,
    ) -> Option<ModelMessage> {
        let mut note = String::new();
        if let Some(path) = &self.disputed_output {
            let confirmed = frame.steps.iter().any(|step| {
                matches!(step,
                TurnFrameStep::ToolResult{output,facts:Some(facts),..}
                if output.ok && facts.may_mutate_workspace()==Some(true)
                    && facts.resource_touches().iter().any(|t|&t.path==path))
            });
            if !confirmed {
                note.push_str(&serde_json::json!({"unconfirmed_write_this_turn":path}).to_string());
                note.push('\n');
            }
        }
        if let Some(issue) = &self.disputed_receipt {
            note.push_str(issue);
            note.push('\n');
        }
        if let Some(suite) = self.pending_suite() {
            note.push_str(&format!(
                "The test receipt from call {} is an earlier observation and its current applicability could not be confirmed. Recheck the requested verification before reporting a current result.",
                serde_json::json!(suite.call_id),
            ));
        }
        let file_paths = self
            .pending_file_paths()
            .into_iter()
            .filter(|path| {
                let Some(fact) = execution
                    .fact_for(path)
                    .filter(|fact| fact.freshness == ResourceFreshness::Fresh)
                else {
                    return true;
                };
                let fresh = exposed
                    .iter()
                    .filter(|window| {
                        window.complete
                            && window.path == *path
                            && window.revision.as_deref() == Some(fact.digest.as_str())
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                fresh.is_empty()
                    || self.pending_files.get(*path).is_some_and(|pending| {
                        pending.iter().any(|old| !replacement_covers(&fresh, old))
                    })
            })
            .collect::<Vec<_>>();
        if !file_paths.is_empty() {
            if !note.is_empty() {
                note.push('\n');
            }
            note.push_str(&format!(
                "Before reporting a current result, confirm the contents of {}.",
                serde_json::json!(file_paths),
            ));
        }
        let pending_searches = self
            .pending_searches
            .values()
            .filter(|prior| {
                !rendered_frame.steps.iter().any(|step| match step {
                    TurnFrameStep::ToolResult {
                        output,
                        facts: Some(facts),
                        ..
                    } if output.ok && output.tool_name == "search.grep" => {
                        facts.search_observation().is_some_and(|row| {
                            row.query == prior.query
                                && row != *prior
                                && (!prior.complete || row.complete)
                        })
                    }
                    _ => false,
                })
            })
            .collect::<Vec<_>>();
        if !pending_searches.is_empty() {
            if !note.is_empty() {
                note.push('\n');
            }
            note.push_str(&format!(
                "Earlier search no longer confirms the current result. Repeat the relevant query in these scopes or report the limits of the earlier search: {}.",
                serde_json::json!(pending_searches.iter().map(|row| &row.scope).collect::<BTreeSet<_>>()),
            ));
            let original = pending_searches
                .iter()
                .take(2)
                .filter_map(|row| {
                    exact_prior_search_arguments(frame, row)
                        .filter(|arguments| arguments.to_string().len() <= 512)
                })
                .collect::<Vec<_>>();
            if !original.is_empty() {
                note.push_str(&format!(
                    "\nExact earlier search.grep arguments: {}.",
                    serde_json::json!(original)
                ));
            }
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
        if indirect_unconfirmed_now {
            if !note.is_empty() {
                note.push('\n');
            }
            note.push_str(
                "Before reporting current contents for the file referred to indirectly, confirm it with a fresh read.",
            );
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
        let file_paths = self.pending_file_paths();
        if !file_paths.is_empty() {
            message.push_str(&format!(
                " The current file contents are unconfirmed for {}.",
                serde_json::json!(file_paths),
            ));
        }
        if !self.pending_searches.is_empty() {
            message.push_str(&format!(
                " Current search results are unconfirmed for {}.",
                serde_json::json!(
                    self.pending_searches
                        .values()
                        .map(|row| &row.scope)
                        .collect::<BTreeSet<_>>()
                ),
            ));
        }
        if !self.pending_receipts.is_empty() {
            message.push_str(&format!(
                " Current verification could not be confirmed for {}.",
                serde_json::json!(self.pending_receipts),
            ));
        }
        if self.indirect_unconfirmed.is_some() {
            message.push_str(
                " Current contents of the file referred to indirectly have not been confirmed with a fresh read.",
            );
        }
        message
    }
}

pub(super) fn exact_prior_search_arguments<'a>(
    frame: &'a TurnFrame,
    prior: &SearchObservation,
) -> Option<&'a serde_json::Value> {
    let (result_index, call_id) =
        frame
            .steps
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, step)| {
                let TurnFrameStep::ToolResult {
                    output,
                    facts: Some(facts),
                    ..
                } = step
                else {
                    return None;
                };
                (output.ok
                    && output.tool_name == "search.grep"
                    && facts.search_observation() == Some(prior))
                .then_some((index, output.call_id.as_str()))
            })?;
    let mut calls = frame.steps[..result_index]
        .iter()
        .filter_map(|step| {
            let TurnFrameStep::AssistantToolCalls { calls, .. } = step else {
                return None;
            };
            Some(calls.iter())
        })
        .flatten()
        .filter(|call| call.name == "search.grep" && call.id == call_id);
    let call = calls.next()?;
    calls.next().is_none().then_some(&call.arguments)
}

/// Only a search from the priced request and a native, stamped write in its
/// just-settled tool batch can lead to this discretionary recheck.
fn search_refresh_after_write<'a>(
    observed: &'a BTreeMap<ContentDigest, SearchObservation>,
    frame: &'a TurnFrame,
    include_new_members: bool,
) -> Option<(&'a SearchObservation, &'a serde_json::Value)> {
    let batch_start = frame
        .steps
        .iter()
        .rposition(|step| matches!(step, TurnFrameStep::AssistantToolCalls { .. }))?;
    let TurnFrameStep::AssistantToolCalls { calls, .. } = &frame.steps[batch_start] else {
        return None;
    };
    // Leave explicit search and final-disposition batches to the model.
    if calls.iter().any(|call| {
        matches!(
            call.name.as_str(),
            "search.grep" | "task.manage" | "task.complete"
        )
    }) {
        return None;
    }
    let touches: BTreeMap<_, _> = frame.steps[batch_start + 1..]
        .iter()
        .filter_map(|step| {
            let TurnFrameStep::ToolResult {
                output,
                facts: Some(facts),
                ..
            } = step
            else {
                return None;
            };
            (output.ok && facts.may_mutate_workspace() == Some(true))
                .then_some(facts.resource_touches().iter())
        })
        .flatten()
        .map(|touch| (touch.path.as_str(), touch.revision.as_deref()))
        .collect();
    let mut affected = observed.values().filter(|search| {
        touches.iter().any(|(path, revision)| {
            let Some(revision) = revision else {
                return false;
            };
            if let Some(previous) = search.files.get(*path) {
                return *revision != previous.to_string();
            }
            // A new report invalidates the membership stamp even when it
            // was absent from the original scan's file map.
            let parent = path.rsplit_once('/').map_or(".", |(dir, _)| dir);
            include_new_members && search.directories.contains_key(parent)
        })
    });
    let prior = affected.next()?;
    if !prior.complete || affected.next().is_some() {
        return None;
    }
    let args = exact_prior_search_arguments(frame, prior)?;
    (args["cursor"].is_null()
        && args["scan_continuation"].is_null()
        && args.to_string().len() <= 512)
        .then_some((prior, args))
}

fn opts_out_of_search_refresh(text: &str) -> bool {
    let lowered = text.to_ascii_lowercase();
    opts_out_of_source_refresh(text)
        || [
            "don't search",
            "do not search",
            "without search",
            "no search",
            "do not repeat the search",
            "不要搜索",
            "不要重新搜索",
            "不用搜索",
            "不重新搜索",
        ]
        .iter()
        .any(|cue| lowered.contains(cue))
}

pub(in crate::actor) fn opts_out_of_source_refresh(text: &str) -> bool {
    let lowered = text.to_ascii_lowercase();
    [
        "don't read",
        "do not read",
        "don't reread",
        "do not reread",
        "don't re-read",
        "do not re-read",
        "without reading",
        "without rereading",
        "no tool",
        "don't use tools",
        "do not use tools",
        "不要读",
        "别读",
        "无需读取",
        "不读取",
        "不重新读取",
        "不要用工具",
        "不用工具",
        "不使用工具",
        "不要补读",
        "不要重读",
        "无需重读",
        "别重读",
    ]
    .iter()
    .any(|cue| lowered.contains(cue))
}

/// Attach a freshness requirement to a named file's own clause. Resolve
/// path spans before reading time qualifiers so filenames are opaque and
/// a separate historical observation cannot veto a current dependency.
fn qualified_file_mentions<'a>(
    directive: &str,
    paths: impl IntoIterator<Item = &'a str>,
    qualifies: fn(&str) -> bool,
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
            observed_path_mentions(directive, path)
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
            .any(qualifies)
        {
            current.insert(*path);
        }
    }
    current
}

fn current_file_mentions<'a>(
    directive: &str,
    paths: impl IntoIterator<Item = &'a str>,
) -> BTreeSet<&'a str> {
    qualified_file_mentions(directive, paths, has_current_qualifier)
}

// These matches concern already-observed sources. They carry no authority
// to resolve tool paths, grant access or choose between duplicate basenames.
fn observed_path_mentions(directive: &str, path: &str) -> Vec<std::ops::Range<usize>> {
    let separated = directive.replace(['?', '!'], " ");
    let normalized = separated.replace('\\', "/");
    let mut spans = agent_contracts::path_mentions_in_directive(&separated, path);
    if !path.is_ascii() {
        return spans;
    }
    let attached = |ch: char| !ch.is_ascii() && ch.is_alphabetic();
    for (start, _) in normalized.match_indices(path) {
        let end = start + path.len();
        let left = normalized[..start].chars().next_back();
        let right = normalized[end..].chars().next();
        if !left.is_some_and(attached) && !right.is_some_and(attached) {
            continue;
        }
        let continues_path = |ch: char| ch.is_ascii_alphanumeric() || "_-./".contains(ch);
        if !left.is_some_and(continues_path) && !right.is_some_and(continues_path) {
            spans.push(start..end);
        }
    }
    spans.sort_unstable_by_key(|span| (span.start, span.end));
    spans.dedup();
    spans
}

// A continued repair can inspect its pre-fix failure after a checkpoint.
// Carry forward the same exemption as a write in the current turn, but
// pin each new version through final delivery. A note alone is insufficient:
// require a settled write and a still-current pass of the same recipe.
fn bind_repaired_failure(
    turn: &ActiveTurn,
    record: &mut agent_contracts::NoteReplyDependency,
    directive: &str,
) {
    use agent_contracts::TaskNoteKind;
    let execution = &turn.execution;
    let notes = &execution.task_notes;
    let Some(failure) = notes.get(&record.note_id).filter(|n| {
        n.revision == record.revision
            && n.kind == TaskNoteKind::Failure
            && n.directive_revision == execution.directive_revision
    }) else {
        return;
    };
    let Some(probe) = failure.evidence.iter().find_map(|e| {
        (!e.ok && e.tool == "verify.run")
            .then_some(e.verification.as_ref())
            .flatten()
    }) else {
        return;
    };
    let Some(pass) = execution
        .latest_recipe_fact(&probe.recipe_id)
        .filter(|fact| {
            fact.ok
                && fact.evidence_ref.is_some()
                && fact
                    .recipe_observation
                    .as_ref()
                    .is_some_and(|r| r.probe == *probe)
                && execution.verification_fact_basis_is_current(fact)
        })
    else {
        return;
    };
    // A second repair can produce a different receipt. It must be a new
    // execution of the same probe in this turn, not just a different ID.
    let rerun = turn.turn_frame.steps.iter().any(|step| {
        matches!(step,
        TurnFrameStep::ToolResult { output, facts: Some(facts), .. }
            if output.ok && output.tool_name == "verify.run"
                && output.artifact_ref == pass.evidence_ref
                && facts.observation_window_ms().is_some()
                && facts.observation_window_ms() == pass.observation_window_ms)
    });
    for work in &notes.entries {
        if work.kind != TaskNoteKind::Work
            || work.directive_revision != failure.directive_revision
            || !work.evidence.iter().any(|e| {
                e.ok && e.tool == "verify.run"
                    && e.verification.as_ref() == Some(probe)
                    && e.artifact_ref.is_some()
                    && (e.artifact_ref == pass.evidence_ref || rerun)
            })
        {
            continue;
        }
        for window in &mut record.files {
            if !observed_path_mentions(directive, &window.path).is_empty()
                || !failure.evidence.iter().any(|e| {
                    e.ok && e.tool == "fs.read"
                        && e.observed_body.as_ref().is_some_and(|body| {
                            body.complete
                                && body.path == window.path
                                && body.revision == window.revision
                        })
                })
            {
                continue;
            }
            if let Some(fact) = execution.fact_for(&window.path)
                && fact.freshness == agent_contracts::ResourceFreshness::Fresh
                && work.evidence.iter().any(|e| {
                    e.ok && e.tool == "fs.write"
                        && e.resources.iter().any(|r| {
                            r.path == window.path
                                && r.revision.as_deref() == Some(fact.digest.as_str())
                        })
                })
            {
                window.revision = Some(fact.digest.clone());
                window.complete = false;
            }
        }
    }
}

// A narrow status query concerns the version comparison made by the catalog.
// A path, extra clause or request to use the claim keeps its original scope.
fn memory_availability_only(directive: &str) -> bool {
    let text = directive
        .trim()
        .trim_end_matches(['?', '.', '。', '？'])
        .trim()
        .to_ascii_lowercase();
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let question = words.strip_prefix("please ").unwrap_or(&words);
    let subject = ["check ", "report ", "show ", "what is ", "verify ", "is "]
        .iter()
        .find_map(|prefix| question.strip_prefix(prefix))
        .unwrap_or(question);
    let subject = subject.strip_prefix("the ").unwrap_or(subject);
    if let Some(rest) = subject.strip_prefix("project memory") {
        let predicate = rest
            .strip_prefix("'s ")
            .or_else(|| rest.strip_prefix("’s "))
            .or_else(|| rest.strip_prefix(' '));
        return matches!(
            predicate,
            Some(
                "evidence availability"
                    | "evidence status"
                    | "evidence available"
                    | "evidence still available"
                    | "source status"
                    | "source availability"
            )
        );
    }
    let chinese = text.strip_prefix('请').unwrap_or(&text);
    let chinese = ["检查", "查看", "核对", "查询"]
        .iter()
        .find_map(|v| chinese.strip_prefix(v))
        .unwrap_or(chinese);
    ["项目记忆", "项目经验"].iter().any(|s| {
        chinese.strip_prefix(s).is_some_and(|rest| {
            let rest = rest.strip_prefix('的').unwrap_or(rest);
            matches!(
                rest,
                "证据是否可用"
                    | "证据是否仍可用"
                    | "证据还可用吗"
                    | "证据可用性"
                    | "证据状态"
                    | "来源状态"
            )
        })
    })
}

fn historical_qualifier(clause: &str) -> bool {
    clause
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| {
            matches!(
                word,
                "historical" | "recorded" | "initially" | "earlier" | "originally"
            )
        })
        || ["历史", "原先", "当时", "最初", "原来记载", "记载的"]
            .iter()
            .any(|cue| clause.contains(cue))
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
                "current" | "latest" | "now" | "today" | "still" | "present" | "actual" | "updated"
            )
        })
        || [
            "当前",
            "今天",
            "如今",
            "仍然",
            "还有效",
            "还适用",
            "还符合",
            "还能",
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

// The identity of an earlier review alone says nothing about whether its
// conclusion is being used today. Require a retrospective reporting request.
fn asks_only_for_history(prose: &str) -> bool {
    if has_current_qualifier(prose) {
        return false;
    }
    let mut retrospective = false;
    for clause in prose
        .split(['?', '？', ';', '；', '\n', ',', '，', '。'])
        .flat_map(|part| part.split(". "))
        .flat_map(|part| part.split(" and "))
        .map(|part| part.trim().trim_end_matches('.').trim())
        .filter(|part| !part.is_empty())
    {
        // A time adjective in the object (e.g. "the recorded exception")
        // describes the source. Only a request to report the past can
        // waive the dependency. An unclassified second clause keeps it.
        let report = [
            "what did ",
            "what was ",
            "what were ",
            "why did ",
            "why was ",
            "why were ",
            "quote ",
            "只引用",
            "只回顾",
            "仅引用",
        ]
        .iter()
        .any(|cue| clause.starts_with(cue))
            || (["report ", "summarize ", "describe "]
                .iter()
                .any(|cue| clause.starts_with(cue))
                && (historical_qualifier(clause) || clause.contains("previous review")))
            || ["说了什么", "发现了什么", "当时的结论是什么"]
                .iter()
                .any(|cue| clause.ends_with(cue))
            || (["上次", "之前", "当时"]
                .iter()
                .any(|cue| clause.starts_with(cue))
                && ["为什么暂停", "为何暂停", "为什么失败", "失败的原因是什么"]
                    .iter()
                    .any(|cue| clause.ends_with(cue)))
            || (clause.contains("哪些")
                && ["未核实", "没有测"].iter().any(|cue| clause.ends_with(cue)));
        if report {
            retrospective = true;
        } else if !(clause == "leave unverified"
            || clause.strip_prefix("use ").is_some_and(|id| {
                (id.starts_with("call-")
                    || id.starts_with("call_")
                    || id.starts_with("artifact://"))
                    && !id.contains(char::is_whitespace)
            })
            || (clause.starts_with("上次") && (clause.ends_with('时') || clause.ends_with("例外"))))
        {
            return false;
        }
    }
    retrospective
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

// A current question may refer to a set of project files even when a
// single retained observation supplies the relevant rule.
fn file_word(word: &str) -> bool {
    matches!(
        word.strip_suffix('s').unwrap_or(word),
        "file" | "source" | "module" | "script" | "config"
    )
}

/// Recognize a file-valued current clause even when its reference is a
/// paraphrase. A known path in the same clause already names the dependency.
/// Historical-only comma segments never create a new current-file dependency.
fn asks_for_unnamed_current_source(directive: &str, paths: &BTreeSet<&str>) -> bool {
    let prose = directive.to_ascii_lowercase();
    let prose = prose
        .replace(" together with ", "\n")
        .replace(" along with ", "\n")
        .replace(" and ", "\n")
        .replace("以及", "\n");
    prose
        .split(['\n', ';', '；', '。', '!', '！', '?', '？'])
        .any(|raw_clause| {
            let filtered = raw_clause
                .split([',', '，'])
                .filter(|segment| {
                    !(historical_qualifier(segment) && !has_current_qualifier(segment))
                })
                .collect::<Vec<_>>()
                .join(" ");
            let clause = filtered.as_str();
            has_current_qualifier(clause)
                && (clause
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .any(file_word)
                    || ["文件", "源码", "脚本", "配置", "模块"]
                        .iter()
                        .any(|word| clause.contains(word)))
                && !paths.iter().any(|path| {
                    agent_contracts::path_exactly_in_directive(clause, &path.to_ascii_lowercase())
                })
                && !contains_file_spelling(clause)
        })
}

/// Detect a request for a current value that points back to a file without
/// spelling its path. Historical-only clauses never create a new dependency.
/// Used for `indirect_unconfirmed` gating so generic current-status prompts
/// or filenames containing words like `current` do not trigger replans.
fn asks_for_indirect_current_file(directive: &str) -> bool {
    let prose = directive.to_ascii_lowercase();
    let prose = prose
        .replace(" together with ", "\n")
        .replace(" along with ", "\n")
        .replace(" and ", "\n")
        .replace("以及", "\n");
    prose
        .split(['\n', ';', '；', '。', '!', '！', '?', '？'])
        .any(|raw_clause| {
            let filtered = raw_clause
                .split([',', '，'])
                .filter(|segment| {
                    !(historical_qualifier(segment) && !has_current_qualifier(segment))
                })
                .collect::<Vec<_>>()
                .join(" ");
            let clause = filtered.as_str();
            if !has_current_qualifier(clause) {
                return false;
            }
            if [
                "同一文件",
                "那个文件",
                "这个文件",
                "该文件",
                "刚才看",
                "刚才读",
                "刚才查",
                "刚刚看",
                "刚刚读",
                "刚改的",
                "刚编辑",
                "上次查过",
                "上次读过",
                "上次看过",
                "之前看过",
                "之前读过",
                "之前查过",
            ]
            .iter()
            .any(|reference| clause.contains(reference))
            {
                return true;
            }
            let has_file = clause
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(file_word);
            let reference = [
                "this file",
                "that file",
                "same file",
                "this source",
                "that source",
                "same source",
                "you inspected",
                "we inspected",
                "you read",
                "we read",
                "you opened",
                "we opened",
                "previously inspected",
                "just read",
                "just edited",
                "you just changed",
                "we just changed",
            ]
            .iter()
            .any(|cue| clause.contains(cue));
            has_file && reference
        })
}

pub(super) fn uses_prior_file(prose: &str) -> bool {
    [
        "you inspected",
        "you looked",
        "you read",
        "previously inspected",
        "earlier read",
        "we looked",
        "we inspected",
        "we read",
        "刚才",
        "上次",
        "之前",
        "此前",
        "看过",
        "读过",
        "再看",
        "继续",
        "continue",
        "resume",
    ]
    .iter()
    .any(|cue| prose.contains(cue))
}

#[derive(Default)]
pub(in crate::actor) struct ContinuationFiles {
    pub paths: Vec<String>,
    pub alternatives: Vec<String>,
}

pub(in crate::actor) fn continuation_file_paths(
    execution: &crate::execution::ExecutionState,
    directive: &str,
) -> ContinuationFiles {
    let paths = execution
        .carried_reads
        .iter()
        .map(|row| row.window.path.as_str())
        .collect::<BTreeSet<_>>();
    let mut result = ContinuationFiles::default();
    let mut by_span = BTreeMap::<(usize, usize), Vec<&str>>::new();
    for path in &paths {
        for span in observed_path_mentions(directive, path) {
            by_span
                .entry((span.start, span.end))
                .or_default()
                .push(path);
        }
    }
    for (span, candidates) in &by_span {
        if by_span
            .keys()
            .any(|other| other != span && other.0 <= span.0 && other.1 >= span.1)
        {
            continue;
        }
        if let [path] = candidates.as_slice() {
            result.paths.push((*path).to_owned());
        } else {
            result
                .alternatives
                .extend(candidates.iter().map(|path| (*path).to_owned()));
        }
    }
    let directive = directive.to_ascii_lowercase();
    let direct = !result.paths.is_empty() || !result.alternatives.is_empty();
    if !direct
        && (uses_prior_file(&directive)
            || asks_for_unnamed_current_source(&directive, &BTreeSet::new()))
    {
        let tokens = agent_contracts::tokenize(&directive);
        let score = |path: &str| {
            let basename = path.rsplit('/').next().unwrap_or(path);
            let stem = basename.rsplit_once('.').map_or(basename, |(stem, _)| stem);
            agent_contracts::tokenize(stem)
                .iter()
                .filter(|word| {
                    word.chars().count() > 2 && tokens.iter().any(|token| token == *word)
                })
                .count()
        };
        let best = paths.iter().map(|path| score(path)).max().unwrap_or(0);
        let mut matches = paths.into_iter().filter(|path| score(path) == best);
        match (matches.next(), matches.next()) {
            (Some(path), None) => result.paths.push(path.to_owned()),
            (Some(a), Some(b)) => result
                .alternatives
                .extend([a, b].into_iter().chain(matches).take(4).map(str::to_owned)),
            _ => {}
        }
    }
    result.paths.sort_unstable();
    result.paths.dedup();
    result.alternatives.sort_unstable();
    result.alternatives.dedup();
    result
        .alternatives
        .retain(|path| !result.paths.contains(path));
    result
}

fn replacement_covers(available: &[FileBodyWindow], prior: &FileBodyWindow) -> bool {
    available.iter().any(|window| {
        window.complete && (window.covers_file
            || !prior.covers_file && matches!((window.start_line, window.end_line, prior.start_line, prior.end_line),
                (Some(start), Some(end), Some(lo), Some(hi)) if start <= lo && end >= hi))
    })
}

impl RuntimeActor {
    pub(in crate::actor) fn retained_file_review_windows(
        &self,
        directive: &str,
    ) -> Vec<&FileBodyWindow> {
        let Some(turn) = self.state.turn.as_ref() else {
            return Vec::new();
        };
        let history = &turn.execution.historical_evidence_reviews;
        let paths = history
            .iter()
            .flat_map(|review| review.source_windows.iter().flatten())
            .map(|window| window.path.as_str())
            .collect::<BTreeSet<_>>();
        if paths.is_empty() {
            return Vec::new();
        }
        let named = paths
            .iter()
            .copied()
            .filter(|path| !observed_path_mentions(directive, path).is_empty())
            .collect::<BTreeSet<_>>();
        let historical =
            qualified_file_mentions(directive, named.iter().copied(), historical_qualifier);
        let current = current_file_mentions(directive, named.iter().copied());
        let mut prose = directive.to_ascii_lowercase();
        for path in &named {
            prose = prose.replace(&path.to_ascii_lowercase(), " ");
        }
        let selected_review = self.requested_historical_review(directive);
        let asks_previous_review = [
            "previous review",
            "previous independent review",
            "previous reviewer",
            "last review",
            "last independent review",
            "earlier review",
            "earlier independent review",
            "上次复核",
            "上次复查",
            "上次独立复核",
            "上次独立复查",
            "之前的复核",
        ]
        .iter()
        .any(|cue| prose.contains(cue));
        if asks_only_for_history(&prose) {
            return Vec::new();
        }
        // A reference to the previous subject can ask about a new case
        // without naming a review, a file or a date. Explicit selectors
        // (including unresolved ones) take precedence over the last review.
        let points_back = [" that ", " those ", "这项", "这个", "那项", "那个"]
            .iter()
            .any(|cue| prose.contains(cue));
        let implicit = asks_previous_review
            || points_back
            || has_current_qualifier(&prose)
                && (uses_prior_file(&prose) || asks_for_unnamed_current_source(directive, &named));
        let prior_review = if named.is_empty() && !contains_file_spelling(directive) {
            match selected_review {
                Some(selected) => selected,
                None if implicit => history.iter().rev().find(|review| {
                    review.turn_id != turn.turn_id && review.source_windows.is_some()
                }),
                None => None,
            }
        } else {
            None
        };
        let mut selected = Vec::new();
        let mut scopes = BTreeSet::new();
        for review in history.iter().rev() {
            let same_directive = review.turn_id == turn.turn_id
                && review.directive_revision == turn.execution.directive_revision;
            let follows_review = prior_review.is_some_and(|prior| std::ptr::eq(review, prior));
            for window in review.source_windows.iter().flatten() {
                let path = window.path.as_str();
                if (same_directive || follows_review || named.contains(path))
                    && (!historical.contains(path) || current.contains(path) || named.len() == 1)
                    && scopes.insert((path, window.start_line, window.end_line, window.covers_file))
                {
                    selected.push(window);
                }
            }
        }
        selected
    }

    pub(super) fn retained_file_review_notice(
        &self,
        directive: &str,
        exposed: &[FileBodyWindow],
    ) -> Option<ModelMessage> {
        let turn = self.state.turn.as_ref()?;
        if !turn.turn_frame.steps.is_empty() || !turn.reply_evidence.pending_files.is_empty() {
            return None;
        }
        let mut seen = BTreeSet::new();
        let concerns = self
            .retained_file_review_windows(directive)
            .into_iter()
            .filter_map(|window| {
                let (status, revision) =
                    match turn.evidence_review.prior_source_revision(&window.path) {
                        Some(Some(revision)) if Some(revision) == window.revision.as_deref() => {
                            return None;
                        }
                        Some(Some(revision)) => {
                            if exposed.iter().any(|read| {
                                read.path == window.path
                                    && read.revision.as_deref() == Some(revision)
                                    && replacement_covers(std::slice::from_ref(read), window)
                            }) {
                                return None;
                            }
                            ("source_changed", Some(revision))
                        }
                        Some(None) => ("source_missing", None),
                        None => ("version_unconfirmed", None),
                    };
                seen.insert(window.path.as_str()).then(|| {
                    serde_json::json!({
                        "path": window.path, "observed_revision": window.revision,
                        "current_revision": revision, "status": status,
                    })
                })
            })
            .take(agent_contracts::MAX_COUNTEREXAMPLE_PATHS)
            .collect::<Vec<_>>();
        (!concerns.is_empty()).then(|| ModelMessage::user(format!(
            "Earlier file review needs current evidence for these sources. Confirm the relevant scope before reporting it as current.\n{}",
            serde_json::json!(concerns)
        )))
    }

    pub(super) fn current_reply_receipts(
        &self,
        input: &ModelInput,
        closeout: Option<&str>,
        review: Option<&str>,
        continuation: Option<&str>,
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
                    || continuation == Some(&basis.reference)
                    || input
                        .turn_frame
                        .steps
                        .iter()
                        .any(|step| basis.appears_in_tool_result(step, fact.ok)))
                .then_some(basis)
            })
            .collect()
    }

    /// A read-only preview of a specific delivery problem. The dependency
    /// selection already excluded historical requests, covered ranges and
    /// writes whose receipt alone answers the question. Never mark anything
    /// pending or issue a read here. The normal late recheck remains final.
    pub(super) fn delivery_window(
        &self,
        input: &ModelInput,
        sources: &ReplySources,
        receipts: &[ReceiptReplyBasis],
    ) -> Option<ModelMessage> {
        let turn = self.state.turn.as_ref()?;
        if sources.files.is_empty()
            || turn.reply_evidence.is_pending()
            || !input
                .tool_schemas
                .iter()
                .any(|s| s.name == "fs.read" && s.risk == ToolRisk::ReadOnly)
        {
            return None;
        }
        let remaining = self
            .decision_round_limit()
            .saturating_sub(self.handoff_decisions_used(turn));
        if remaining == 0 || (remaining > 1 && receipts.is_empty()) {
            return None;
        }
        let mut paths = BTreeSet::new();
        for step in &turn.turn_frame.steps {
            let TurnFrameStep::ToolResult {
                output,
                facts: Some(facts),
                ..
            } = step
            else {
                continue;
            };
            if !output.ok
                || facts.may_mutate_workspace() != Some(true)
                || !matches!(
                    output.tool_name.as_str(),
                    "fs.write" | "edit.replace" | "edit.append" | "edit.json" | "edit.patch"
                )
            {
                continue;
            }
            let Some(native) = output.native_execution_facts() else {
                continue;
            };
            if native.may_mutate_workspace() != Some(true)
                || native.resource_touches() != facts.resource_touches()
            {
                continue;
            }
            for touch in facts.resource_touches() {
                let path = &touch.path;
                if let Some(windows) = sources.files.get(path)
                    && let Some(current) = turn.execution.fact_for(path)
                    && current.freshness == ResourceFreshness::Fresh
                    && touch.revision.as_ref() == Some(&current.digest)
                    && current.digest.parse::<ContentDigest>().is_ok()
                    && agent_contracts::resource_path_has_exact_identity(path)
                    && windows.iter().any(|w| {
                        w.revision
                            .as_ref()
                            .is_some_and(|old| old != &current.digest)
                    })
                {
                    paths.insert(path.as_str());
                }
            }
        }
        if paths.is_empty() {
            return None;
        }
        let current_checks = receipts
            .iter()
            .filter_map(|receipt| {
                let fact = turn.execution.latest_recipe_fact(&receipt.recipe)?;
                (fact.ok && closeout_fact_supports_delivery(&turn.execution, fact))
                    .then_some(receipt.recipe.as_str())
            })
            .collect::<BTreeSet<_>>();
        let task = self.state.tasks.get(self.state.task_id?)?;
        // Never clip identities. A long recipe name must not hide an
        // actionable path, and one long path must not hide its siblings.
        let mut shown = Vec::new();
        let mut checks = Vec::new();
        let render = |shown: &[&str], checks: &[&str]| {
            serde_json::json!({
                "delivery_window": "Earlier evidence differs from the written version. Current contents still need confirmation.",
                "readback_paths": shown,
                "other_paths": paths.len() - shown.len(),
                "current_checks": checks,
                "other_checks": current_checks.len() - checks.len(),
                "decisions_after_this": remaining,
                "task_closure": task.anchor.completion_policy,
            }).to_string()
        };
        for &path in paths.iter().take(8) {
            shown.push(path);
            if render(&shown, &checks).len() > 768 {
                shown.pop();
            }
        }
        if shown.is_empty() {
            return None;
        }
        for &check in current_checks.iter().take(4) {
            checks.push(check);
            if render(&shown, &checks).len() > 768 {
                checks.pop();
            }
        }
        let mut note = ModelMessage::user(render(&shown, &checks));
        note.name = Some("delivery_window".into());
        Some(note)
    }

    pub(super) fn indirect_source_unconfirmed_now(
        &self,
        input: &ModelInput,
        context: &MaterializedContext,
        stats: &crate::prompt::ProtocolBodyAssemblyStats,
    ) -> bool {
        if self.services.resource_version_oracle().is_none() || !stats.file_body_windows.is_empty()
        {
            return false;
        }
        let Some(turn) = self.state.turn.as_ref() else {
            return false;
        };
        let task = self.state.task_id.and_then(|id| self.state.tasks.get(id));
        let directive = task.map_or(turn.turn_frame.user_message.as_str(), |task| {
            turn.verification_directives(task).0
        });
        if !asks_for_indirect_current_file(directive) {
            return false;
        }
        self.current_reply_sources(input, context, stats)
            .indirect_unconfirmed
            .is_some()
    }

    pub(super) fn current_reply_sources(
        &self,
        input: &ModelInput,
        context: &MaterializedContext,
        stats: &crate::prompt::ProtocolBodyAssemblyStats,
    ) -> ReplySources {
        let Some(turn) = self.state.turn.as_ref() else {
            return ReplySources::default();
        };
        if self.services.resource_version_oracle().is_none() {
            return ReplySources::default();
        }
        let task = self.state.task_id.and_then(|id| self.state.tasks.get(id));
        let directive = task.map_or(turn.turn_frame.user_message.as_str(), |task| {
            turn.verification_directives(task).0
        });
        let execution = &turn.execution;
        let retained_review_windows = self.retained_file_review_windows(directive);
        let interpretation = execution.interpretation_basis.as_ref().filter(|basis| {
            task.is_some_and(|task| {
                ContentDigest::sha256_bytes(task.anchor.current_interpretation.as_bytes())
                    == basis.proposal_digest
            })
        });
        // The bounded body cache can evict a file while its exact observation
        // is still present in a task note or in the execution evidence ledger.
        let durable_windows = execution
            .task_notes
            .observed_file_windows()
            .chain(interpretation.into_iter().flat_map(|basis| &basis.windows))
            .chain(execution.evidence.iter().flat_map(|row| &row.coverage))
            .filter(|window| {
                window.revision.as_deref().is_some_and(|revision| {
                    revision.parse::<ContentDigest>().is_ok()
                        && agent_contracts::file_body_identity(&window.path, revision).is_some()
                })
            })
            .collect::<Vec<_>>();
        let query = crate::execution::task_notes::TaskNoteQuery::new(directive);
        let status_only_request = memory_availability_only(directive);
        let mut note_records = execution
            .task_notes
            .entries
            .iter()
            .filter(|note| query.names(note))
            .map(crate::execution::task_notes::reply_dependency)
            .chain(
                turn.turn_frame
                    .steps
                    .iter()
                    .filter_map(|step| match step {
                        TurnFrameStep::ToolResult {
                            output,
                            facts: Some(facts),
                            ..
                        } if output.ok && output.tool_name == "task.notes" => {
                            Some(facts.note_dependencies())
                        }
                        _ => None,
                    })
                    .flatten()
                    .cloned(),
            )
            .collect::<Vec<_>>();
        // Only versions surviving final pack can create a new dependency.
        // The original identity protects current claims about the source;
        // the round's checked identity protects the status we showed.
        let mut prose = directive.to_ascii_lowercase();
        let followup = uses_prior_file(&prose)
            || has_current_qualifier(&prose)
            || ["接手", "刚更新", "接下来", "changed", "take over"]
                .iter()
                .any(|word| prose.contains(word));
        let status_only = stats.projected_note_checks.iter().filter(|check| {
            !stats
                .projected_note_revisions
                .iter()
                .any(|r| r.id == check.id && r.revision == check.revision)
        });
        for projection in stats.projected_note_revisions.iter().chain(status_only) {
            let notes = &execution.task_notes;
            if let Some(note) = notes
                .get(&projection.id)
                .into_iter()
                .chain(notes.earlier_revisions(&projection.id))
                .find(|note| note.revision == projection.revision)
            {
                // A focused claim that survived packing may be used on an
                // unnamed continuation. Recheck its sources without treating
                // the model preference as a user request for this subject.
                if !projection.matched
                    && !projection.model_focus
                    && !query.names(note)
                    && (note.directive_revision >= execution.directive_revision
                        || !query.concerns_claim(note, followup))
                {
                    continue;
                }
                note_records.push(crate::execution::task_notes::reply_dependency(note));
                if projection.status_shown {
                    note_records.push(notes.checked_reply_dependency(note));
                }
            }
        }
        if turn
            .applied_input
            .as_ref()
            .is_some_and(|input| input.kind == agent_contracts::InputKind::TaskContinuation)
            && !has_current_qualifier(&prose)
        {
            for record in &mut note_records {
                bind_repaired_failure(turn, record, directive);
            }
        }
        // Project note IDs are local to their publisher. Never resolve one
        // against a same-named repair in the task receiving the search.
        let mut restored = None;
        for step in &turn.turn_frame.steps {
            if let TurnFrameStep::ToolResult {
                output,
                facts: Some(facts),
                ..
            } = step
                && output.ok
                && output.tool_name == "project.memory"
            {
                let records = if status_only_request {
                    facts
                        .note_status_dependencies()
                        .unwrap_or_else(|| facts.note_dependencies())
                } else {
                    facts.note_dependencies()
                };
                if stats.restored_project_call.as_deref() == Some(output.call_id.as_str()) {
                    // Live dependencies of the exact projected result, not
                    // every project note sharing a publisher-local ID.
                    let first = note_records.len();
                    restored = Some(first..first + records.len());
                }
                note_records.extend_from_slice(records);
            }
        }
        let paths = execution
            .checked_files
            .iter()
            .map(|fact| fact.path.as_str())
            .chain(note_records.iter().flat_map(|record| {
                record
                    .files
                    .iter()
                    .map(|w| w.path.as_str())
                    .chain(record.absent_paths.iter().map(String::as_str))
            }))
            .chain(durable_windows.iter().map(|window| window.path.as_str()))
            .chain(
                retained_review_windows
                    .iter()
                    .map(|window| window.path.as_str()),
            )
            .collect::<BTreeSet<_>>();
        let named = paths
            .iter()
            .copied()
            .filter(|path| !observed_path_mentions(directive, path).is_empty())
            .collect::<BTreeSet<_>>();
        let current = current_file_mentions(directive, named.iter().copied());
        let historical =
            qualified_file_mentions(directive, named.iter().copied(), historical_qualifier);
        for path in &named {
            // Path names are data. For example, historic/first.txt may be
            // explicitly requested as current.
            prose = prose.replace(&path.to_ascii_lowercase(), " ");
        }
        let retrospective = asks_only_for_history(&prose);
        let history_only = !has_current_qualifier(&prose)
            && (historical == named && !named.is_empty()
                || named.is_empty() && historical_qualifier(&prose)
                || ["initially read", "originally read", "最初读到", "当时读到"]
                    .iter()
                    .any(|cue| prose.contains(cue)));
        let indirect = asks_for_unnamed_current_source(directive, &current)
            || has_current_qualifier(&prose) && uses_prior_file(&prose);
        let related = continuation_file_paths(&turn.execution, directive);
        let mut sources = ReplySources::default();
        if self.services.named_views()
            && !retrospective
            && let Some(active) =
                crate::actor::view_evidence::selection(turn, self.services.view_evidence())
        {
            if self.services.view_evidence() {
                for c in &active.citations {
                    if let Some(w) = active.view.focus.get(c.slot)
                        && let Some(rev) = &w.revision
                    {
                        sources.view_versions.push((w.path.clone(), rev.clone()));
                        if let Some(read) = crate::actor::view_evidence::visible_update(
                            turn,
                            w,
                            &input.turn_frame,
                            &stats.file_body_windows,
                        ) {
                            sources.view_updates.push(read.clone());
                        }
                    }
                }
            }
            for w in &active.view.focus {
                if stats.file_body_windows.iter().any(|shown| {
                    shown.complete && crate::execution::body_cache::covers_read_window(shown, w)
                }) {
                    sources.add_file(w.clone());
                }
            }
        }
        if !retrospective && !note_records.is_empty() {
            let addressed_note = |id: &str| {
                crate::execution::task_notes::mentions_note_id(directive, id)
                    || stats
                        .projected_note_revisions
                        .iter()
                        .any(|row| row.matched && row.id == id)
            };
            let named_record = note_records
                .iter()
                .any(|record| addressed_note(&record.note_id));
            let explicit_target =
                named_record || !named.is_empty() || contains_file_spelling(directive);
            let targets = |path: &str| {
                named.contains(path)
                    && (named.len() == 1 || !historical.contains(path) || current.contains(path))
            };
            for (index, record) in note_records.iter().enumerate() {
                if !restored
                    .as_ref()
                    .is_some_and(|range| range.contains(&index))
                    && !addressed_note(&record.note_id)
                    && explicit_target
                    && !record.files.iter().any(|window| targets(&window.path))
                    && !record.absent_paths.iter().any(|path| targets(path))
                {
                    continue;
                }
                // Each selected claim can depend on several files. Its old
                // scope must be rechecked, but cannot certify a new read.
                for window in &record.files {
                    sources.add_file(FileBodyWindow {
                        complete: false,
                        ..window.clone()
                    });
                }
                sources
                    .note_absences
                    .extend(record.absent_paths.iter().cloned());
            }
        }
        // A direct read of another input to the same claim can repair its
        // own dependency, even when only the first input was named.
        let note_paths = sources
            .files
            .keys()
            .chain(&sources.note_absences)
            .cloned()
            .collect::<BTreeSet<_>>();
        let relevant = |path: &str| {
            note_paths.contains(path)
                || (!history_only
                    && (!historical.contains(path) || current.contains(path))
                    && (named.is_empty()
                        || named.contains(path)
                        || indirect
                        || related.paths.iter().any(|candidate| candidate == path)))
        };
        for window in &stats.file_body_windows {
            if window.revision.as_ref().is_some_and(|revision| {
                revision.parse::<ContentDigest>().is_ok()
                    && agent_contracts::file_body_identity(&window.path, revision).is_some()
            }) && relevant(&window.path)
            {
                // Readback is an evidence dependency, independent of the
                // optional reviewer. Only the last packed, validated pre-edit
                // version of an output authored by this task can qualify.
                if self.services.handoff_reserve
                    && self.services.independent_handoff
                    && self.services.reply_source_refresh
                    && self.autonomous_enabled()
                    && execution.directive_revision > 1
                    && stats.verified_carried_windows.contains(window)
                    && window.revision.as_deref().is_some_and(|rev| {
                        execution.task_wrote(&window.path, rev)
                            && execution.fact_for(&window.path).is_some_and(|f| {
                                f.freshness == agent_contracts::ResourceFreshness::Fresh
                                    && f.digest == rev
                            })
                    })
                    && execution
                        .carried_reads
                        .iter()
                        .any(|r| r.window == *window && r.validate())
                {
                    sources.restored_outputs.push(window.clone());
                }
                sources
                    .files
                    .entry(window.path.clone())
                    .or_default()
                    .push(window.clone());
            }
        }
        // Some engines render a selected body directly rather than through
        // the protocol cache. Match that visible item against a native fact.
        for item in context.foreground.iter().chain(&context.items) {
            let (Some(path), Some(revision)) = (&item.file_path, &item.file_revision) else {
                continue;
            };
            if revision.parse::<ContentDigest>().is_err()
                || !relevant(path)
                || !turn.execution.checked_files.iter().any(|fact| {
                    fact.kind == crate::execution::ResourceFactKind::FileBody
                        && fact.path == *path
                        && fact.digest == *revision
                })
                || !(item.kind == agent_contracts::ContextKind::FileObservation
                    || item.kind == agent_contracts::ContextKind::ToolObservation
                        && item.source.as_deref() == Some("tool:fs.read"))
            {
                continue;
            }
            let windows = sources.files.entry(path.clone()).or_default();
            let window = agent_contracts::FileBodyWindow {
                path: path.clone(),
                revision: Some(revision.clone()),
                start_line: item.file_start_line,
                end_line: item.file_end_line,
                // Context metadata can describe a range. Only native complete
                // windows above can attest whole-file coverage.
                covers_file: false,
                complete: !item.partial_body
                    && item.file_start_line.is_some()
                    && item.file_end_line.is_some(),
            };
            if !windows.contains(&window) {
                windows.push(window);
            }
        }
        // The task can point to an earlier native window even if this
        // request only exposes its descriptor. Losing the body on restore
        // cannot let a model republish a known older value as current.
        if !history_only && has_current_qualifier(&prose) {
            for read in &turn.execution.carried_reads {
                let window = &read.window;
                if read.validate() && relevant(&window.path) && related.paths.contains(&window.path)
                {
                    let windows = sources.files.entry(window.path.clone()).or_default();
                    if !windows.contains(window) && !replacement_covers(windows, window) {
                        windows.push(window.clone());
                    }
                }
            }
        }
        // Only a relevant current question should add a dependency on an
        // older window. Advisory note prose never establishes its scope.
        for window in durable_windows {
            if relevant(&window.path)
                && (current.contains(window.path.as_str())
                    || indirect && related.paths.contains(&window.path))
            {
                let windows = sources.files.entry(window.path.clone()).or_default();
                if !windows.contains(window) && !replacement_covers(windows, window) {
                    windows.push(window.clone());
                }
            }
        }
        // The selected review already accounts for historical requests and
        // citation scope. A second prose filter could discard its dependency.
        for window in retained_review_windows {
            sources.add_file(window.clone());
        }
        // Provenance is settled by the native dispatcher and Core. A
        // pre-edit read is an observation of the input to an applied write.
        // It does not force an extra read just to report that operation.
        let mut written = BTreeMap::new();
        let mut observed_absences = BTreeSet::new();
        for step in &turn.turn_frame.steps {
            let TurnFrameStep::ToolResult {
                output,
                facts: Some(facts),
                ..
            } = step
            else {
                continue;
            };
            if let Some(path) = facts.observed_absence() {
                observed_absences.insert(path.to_owned());
            }
            if !output.ok {
                continue;
            }
            let native = output.native_execution_facts();
            let facts = native.as_ref().unwrap_or(facts);
            if output.tool_name == "fs.read" {
                if facts.resource_touches().is_empty() {
                    if let Some(path) = output.file_path() {
                        written.remove(path);
                    }
                } else {
                    for touch in facts.resource_touches() {
                        written.remove(&touch.path);
                    }
                }
                continue;
            }
            // Legacy dispatchers can forward a settled builtin result
            // without a native facts envelope. Use the same fallback as
            // ExecutionState when classifying that previous observation.
            let footprint =
                if facts.may_mutate_workspace().is_some() || !facts.resource_touches().is_empty() {
                    facts.mutation_footprint(true, output.may_mutate_workspace())
                } else {
                    output.mutation_footprint()
                };
            if let agent_contracts::MutationFootprint::Known(touches) = footprint {
                for touch in touches {
                    written.insert(touch.path, touch.revision);
                }
            }
        }
        let needs_current_contents = has_current_qualifier(&prose);
        if needs_current_contents {
            for step in &input.turn_frame.steps {
                if let TurnFrameStep::ToolResult {
                    output,
                    facts: Some(facts),
                    ..
                } = step
                    && facts.may_mutate_workspace() == Some(true)
                {
                    for body in agent_contracts::observed_file_bodies(output, facts) {
                        let window = body.window();
                        if relevant(&window.path) {
                            sources
                                .files
                                .entry(window.path.clone())
                                .or_default()
                                .push(window);
                        }
                    }
                }
            }
        }
        for (path, windows) in &mut sources.files {
            if !needs_current_contents && let Some(replacement) = written.get(path) {
                windows.retain(|window| replacement.is_some() && window.revision == *replacement);
            }
            if let Some(fact) = turn.execution.fact_for(path) {
                // A newer on-wire observation supersedes old coverage only
                // for the same range. An unrelated new read can't discharge it.
                let fresh = windows
                    .iter()
                    .filter(|w| w.revision.as_deref() == Some(fact.digest.as_str()))
                    .cloned()
                    .collect::<Vec<_>>();
                windows.retain(|prior| {
                    prior.revision.as_deref() == Some(fact.digest.as_str())
                        || !replacement_covers(&fresh, prior)
                });
            }
        }

        sources.files.retain(|_, windows| !windows.is_empty());
        if !history_only {
            for fact in &execution.checked_files {
                if fact.kind == crate::execution::ResourceFactKind::FileBody
                    && current.contains(fact.path.as_str())
                    && relevant(&fact.path)
                    && !sources.files.contains_key(&fact.path)
                {
                    // A version lookup cannot recreate an observation after
                    // both its body and native window identity have gone.
                    sources.required_bodies.insert(fact.path.clone());
                }
            }
            // A retrieved search can be used after a different process
            // restores the task. Associate only complete, rendered bodies
            // with the durable native observation.
            for item in context.foreground.iter().chain(&context.items) {
                if item.partial_body {
                    continue;
                }
                let body = match item.source.as_deref() {
                    Some("tool:search.grep") => item.content.as_str(),
                    Some("tool search.grep") => item
                        .content
                        .strip_prefix("[search.grep] ")
                        .unwrap_or(&item.content),
                    _ => continue,
                };
                let digest = ContentDigest::sha256_bytes(body.as_bytes());
                let artifact_suffix = body
                    .rsplit_once("\nartifact: ")
                    .filter(|(_, reference)| ArtifactLocator::parse(reference).is_ok())
                    .map(|(content, _)| ContentDigest::sha256_bytes(content.as_bytes()));
                for retained in &turn.execution.retained_searches {
                    let row = &retained.observation;
                    if (retained.body_digest == digest
                        || artifact_suffix == Some(retained.body_digest))
                        && (named.is_empty()
                            || named.contains(row.scope.as_str())
                            || row.files.keys().any(|path| named.contains(path.as_str())))
                    {
                        sources.searches.insert(row.query, row.clone());
                    }
                }
            }
            // These are the tool results in the priced final request. A saved
            // page or a producer's display text cannot mint new scan evidence.
            for step in &input.turn_frame.steps {
                if let TurnFrameStep::ToolResult {
                    output,
                    facts: Some(facts),
                    ..
                } = step
                    && output.tool_name == "search.grep"
                    && let Some(observation) = facts.search_observation()
                    && (!observation.files.is_empty() || !observation.directories.is_empty())
                {
                    sources
                        .searches
                        .insert(observation.query, observation.clone());
                }
            }
        }
        if !history_only || !note_paths.is_empty() {
            sources.observed_absences.extend(observed_absences);
        }
        if asks_for_indirect_current_file(directive)
            && !retrospective
            && !history_only
            && sources.files.is_empty()
            && sources.required_bodies.is_empty()
            && sources.searches.is_empty()
            && sources.note_absences.is_empty()
            && sources.observed_absences.is_empty()
        {
            sources.indirect_unconfirmed = Some(execution.directive_revision);
        }
        sources
    }

    /// Revalidate the assembled evidence, sharing one deadline across file
    /// versions and directory membership. This never reruns a tool or grants
    /// authority. Missing and failed lookups leave a visible obligation.
    pub(in crate::actor) async fn recheck_reply_files(&mut self) -> bool {
        let Some(turn) = self.state.turn.as_ref() else {
            return false;
        };
        let observed = &turn.reply_evidence.observed;
        if turn.reply_evidence.decision_versions.is_empty()
            && turn.reply_evidence.view_versions.is_empty()
            && observed.watch_versions.is_empty()
            && observed.files.is_empty()
            && observed.searches.is_empty()
            && observed.required_bodies.is_empty()
            && observed.note_absences.is_empty()
            && turn.reply_evidence.pending_file_paths().is_empty()
        {
            return false;
        }
        let Some(oracle) = self.services.resource_version_oracle() else {
            return false;
        };
        let deadline =
            tokio::time::Instant::now() + super::super::revalidation::REVALIDATION_TIMEOUT;
        let paths = observed
            .files
            .keys()
            .chain(turn.reply_evidence.decision_versions.keys())
            .chain(turn.reply_evidence.view_versions.keys())
            .chain(observed.watch_versions.keys())
            .chain(observed.searches.values().flat_map(|row| row.files.keys()))
            .chain(observed.addition.iter().map(|a| &a.read.path))
            .chain(observed.required_bodies.iter())
            .chain(observed.note_absences.iter())
            .map(String::as_str)
            .chain(turn.reply_evidence.pending_file_paths())
            .map(str::to_owned)
            .collect::<BTreeSet<_>>();
        let directories = observed
            .searches
            .values()
            .flat_map(|row| row.directories.keys().cloned())
            .collect::<BTreeSet<String>>();
        let membership = async {
            let mut results = BTreeMap::new();
            let lookups = stream::iter(directories)
                .map(move |path| async move {
                    let result = oracle.directory_membership(&path).await;
                    (path, result)
                })
                .buffer_unordered(4);
            tokio::pin!(lookups);
            while let Ok(Some((path, result))) =
                tokio::time::timeout_at(deadline, lookups.next()).await
            {
                if let Ok(Some(digest)) = result {
                    results.insert(path, digest);
                }
            }
            results
        };
        let (checks, memberships) = tokio::join!(
            crate::execution::check_resource_revisions_until(
                oracle,
                paths.into_iter().collect(),
                deadline
            ),
            membership,
        );
        let Some(turn) = self.state.turn.as_mut() else {
            return false;
        };
        turn.reply_evidence
            .recheck_sources(&mut turn.execution, &checks, &memberships)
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

    /// Both checks inspect the same settled write batch. Queue their
    /// independent obligations together so neither hides the other.
    pub(in crate::actor) fn queue_reply_refreshes(&mut self) {
        let mut calls = Vec::new();
        self.stage_search_refresh(&mut calls);
        let search = !calls.is_empty();
        self.stage_handoff_readback(&mut calls);
        if calls.is_empty() {
            return;
        }
        let turn = self
            .state
            .turn
            .as_mut()
            .expect("refreshes require an active turn");
        turn.action_batch
            .as_mut()
            .expect("refreshes require a settled batch")
            .requested += calls.len();
        let note = match (search, calls.len()) {
            (true, 1) => "Runtime requested a recheck of the earlier search after the write.",
            (true, _) => "Runtime requested a search recheck and readback of the updated files.",
            (false, 1) => "Runtime requested a readback of the updated file.",
            _ => "Runtime requested readback of both updated files.",
        };
        turn.turn_frame
            .push_model_response(note.into(), calls.clone(), None);
        turn.pending_tools.extend(calls);
    }

    /// Bring the exact prior search up to date before the next decision
    /// prices a prompt. The operation is read-only and still goes through
    /// the current surface, Core admission, approval and tool journal.
    fn stage_search_refresh(&mut self, calls: &mut Vec<ToolCall>) {
        if !self.services.reply_search_refresh
            || self.state.recovery_required
            || !self.autonomous_enabled()
            || self.autonomous_admission_stop_reason(false).is_some()
            || self
                .state
                .task_id
                .and_then(|id| self.state.tasks.get(id))
                .is_some_and(|task| {
                    task.anchor
                        .constraints
                        .iter()
                        .any(|text| opts_out_of_search_refresh(text))
                })
        {
            return;
        }
        let Some(turn) = self.state.turn.as_mut() else {
            return;
        };
        let Some(batch) = turn.action_batch.as_mut() else {
            return;
        };
        if turn.op.is_some()
            || !turn.pending_tools.is_empty()
            || batch.requested != batch.terminal
            || batch.failed != 0
            || batch.unknown_invalidations != 0
            || batch.known_mutation_results == 0
            || turn.reply_evidence.search_refresh_call.is_some()
            || opts_out_of_search_refresh(&turn.turn_frame.user_message)
            || turn.tool_surface.as_ref().is_none_or(|surface| {
                !surface
                    .specs
                    .iter()
                    .any(|tool| tool.name == "search.grep" && tool.risk == ToolRisk::ReadOnly)
            })
        {
            return;
        }
        let evidence = &mut turn.reply_evidence;
        let Some((prior, arguments)) = search_refresh_after_write(
            &evidence.observed.searches,
            &turn.turn_frame,
            self.services.handoff_reserve,
        ) else {
            return;
        };
        let call = ToolCall {
            id: format!("runtime-search-refresh-{}", OperationId::new()),
            name: "search.grep".into(),
            arguments: arguments.clone(),
        };
        // A refusal, a partial new scan, or a fresh body lost during
        // packing must leave the older observation pending. Only a freshly
        // validated complete observation on the answer wire can repair it.
        evidence.pending_searches.insert(prior.query, prior.clone());
        evidence.search_refresh_call = Some(call.id.clone());
        calls.push(call);
    }

    /// At the end of a handoff a stale answer can leave only a text-only
    /// retry. Keep room for one answer and its review by reading back a
    /// bounded batch of overwritten files through normal read admission.
    fn stage_handoff_readback(&mut self, calls: &mut Vec<ToolCall>) {
        if !self.services.handoff_reserve
            || !self.services.reply_source_refresh
            || !self.autonomous_enabled()
            || self.state.recovery_required
            || self.autonomous_admission_stop_reason(false).is_some()
            || self
                .state
                .task_id
                .and_then(|id| self.state.tasks.get(id))
                .is_some_and(|task| {
                    task.anchor
                        .constraints
                        .iter()
                        .any(|s| opts_out_of_source_refresh(s))
                })
        {
            return;
        }
        let limit = self.decision_round_limit();
        let choice_readback = self.choice_readback();
        let decision_readback = self.decision_review_context();
        let requested = decision_readback
            && self
                .state
                .turn
                .as_ref()
                .is_some_and(|turn| self.early_decision_readback(turn));
        let Some(turn) = self.state.turn.as_mut() else {
            return;
        };
        let Some(batch) = turn.action_batch.as_mut() else {
            return;
        };
        let remaining = limit.saturating_sub(turn.model_round);
        if (!(1..=2).contains(&remaining)
            && !choice_readback
            && !(decision_readback
                && (remaining == 3 || requested && remaining > 3)
                && batch.requested == 1))
            || turn.op.is_some()
            || !turn.pending_tools.is_empty()
            || !(batch.requested == 1 || self.services.independent_handoff && batch.requested == 2)
            || batch.terminal != batch.requested
            || batch.succeeded != batch.requested
            || batch.known_mutation_results != batch.requested
            || opts_out_of_source_refresh(&turn.turn_frame.user_message)
            || turn.tool_surface.as_ref().is_none_or(|surface| {
                !surface
                    .specs
                    .iter()
                    .any(|tool| tool.name == "fs.read" && tool.risk == ToolRisk::ReadOnly)
            })
        {
            return;
        }
        // Check every prior read and settled write before queuing anything.
        // Mixed batches, duplicate paths or an unproven member cannot use
        // this shortcut. Both paths remain separate delivery dependencies.
        let first = turn.turn_frame.steps.len().saturating_sub(batch.requested);
        // A correction may follow a successful single or paired readback.
        // This is a new write, never a retry of a failed read or of a write.
        let prior_reads = &turn.reply_evidence.source_refresh_calls;
        if !prior_reads.is_empty()
            && (!self.services.independent_handoff
                || batch.requested != 1
                || prior_reads.len() > 2
                || (remaining != 1
                    && !(remaining == 2
                        && ((self.services.handoff_choice && prior_reads.len() == 2)
                            || (decision_readback && prior_reads.len() == 1)))))
        {
            return;
        }
        let mut pending: Vec<(ToolCall, FileBodyWindow)> = Vec::new();
        let mut peers = Vec::new();
        for step in &turn.turn_frame.steps[first..] {
            let TurnFrameStep::ToolResult {
                output,
                facts: Some(facts),
                ..
            } = step
            else {
                return;
            };
            if !output.ok
                || output.tool_name != "fs.write"
                || facts.may_mutate_workspace() != Some(true)
            {
                return;
            }
            let [touch] = facts.resource_touches() else {
                return;
            };
            let Some(revision) = touch
                .revision
                .as_deref()
                .filter(|digest| digest.parse::<ContentDigest>().is_ok())
            else {
                return;
            };
            let path = &touch.path;
            if pending.iter().any(|(_, w)| w.path == *path) {
                return;
            }
            let evidence = &turn.reply_evidence;
            let Some(prior) = evidence.observed.files.get(path).and_then(|windows| {
                windows.iter().find(|w| {
                    w.complete
                        && w.covers_file
                        && w.revision.as_deref().is_some_and(|old| old != revision)
                })
            }) else {
                return;
            };
            if batch.requested == 2
                && !prior
                    .revision
                    .as_deref()
                    .is_some_and(|old| turn.execution.task_wrote(path, old))
            {
                return;
            }
            // A failed read or denied approval never authorizes another attempt.
            let prior_attempt = turn
                .turn_frame
                .steps
                .iter()
                .rev()
                .find_map(|step| match step {
                    TurnFrameStep::AssistantToolCalls { calls, .. } => {
                        calls.iter().rev().find(|call| {
                            call.name == "fs.read"
                                && call.arguments["path"].as_str().is_some_and(|p| {
                                    agent_contracts::normalize_resource_path(p) == *path
                                })
                        })
                    }
                    _ => None,
                });
            if let Some(attempt) = prior_attempt {
                let confirmed = turn
                    .turn_frame
                    .steps
                    .iter()
                    .rev()
                    .find_map(|step| match step {
                        TurnFrameStep::ToolResult { output, facts, .. }
                            if output.call_id == attempt.id =>
                        {
                            Some(
                                output.tool_name == "fs.read"
                                    && output.ok
                                    && facts.as_deref().is_some_and(|facts| {
                                        facts.resource_touches().iter().any(|touch| {
                                            agent_contracts::file_read_window_from_output(
                                                output, touch,
                                            )
                                            .as_ref()
                                                == Some(prior)
                                        })
                                    }),
                            )
                        }
                        _ => None,
                    });
                if confirmed != Some(true) {
                    return;
                }
                if !prior_reads.is_empty() {
                    let Some(other) = evidence.correction_basis(
                        &turn.turn_frame.steps[..first],
                        &turn.execution,
                        &attempt.id,
                        prior,
                    ) else {
                        return;
                    };
                    peers = other;
                }
            } else if !prior_reads.is_empty() || !evidence.observed.restored_outputs.contains(prior)
            {
                // Reusing a sealed, revalidated pre-edit body does not
                // create a call ID. Every new version still requires a fresh
                // Core-admitted read. A failed or partial attempt above
                // must never fall back to a restored body.
                return;
            }
            let call = ToolCall {
                id: format!("runtime-refresh-{}", OperationId::new()),
                name: "fs.read".into(),
                arguments: serde_json::json!({"path":path}),
            };
            pending.push((call, prior.clone()));
        }
        if pending.len() != batch.requested {
            return;
        }
        for peer in peers {
            let windows = turn
                .reply_evidence
                .pending_files
                .entry(peer.path.clone())
                .or_default();
            if !windows.contains(&peer) {
                windows.push(peer);
            }
        }
        for (call, prior) in pending {
            let evidence = &mut turn.reply_evidence;
            evidence
                .source_refresh_calls
                .push((call.id.clone(), prior.path.clone()));
            evidence
                .pending_files
                .entry(prior.path.clone())
                .or_default()
                .push(prior);
            calls.push(call);
        }
    }

    /// Offer one Core-admitted read only after an ordinary answer hit the
    /// existing evidence gate. The call is part of the next real tool batch,
    /// with explicit Runtime provenance in the protocol, not a model decision.
    pub(in crate::actor) fn queue_reply_source_refresh(&mut self) {
        if !self.services.reply_source_refresh
            || self.state.recovery_required
            || self
                .state
                .task_id
                .and_then(|id| self.state.tasks.get(id))
                .is_some_and(|task| {
                    task.anchor
                        .constraints
                        .iter()
                        .any(|text| opts_out_of_source_refresh(text))
                })
        {
            return;
        }
        let Some(turn) = self.state.turn.as_mut() else {
            return;
        };
        let evidence = &mut turn.reply_evidence;
        let Some(window) = &evidence.refreshable_file else {
            return;
        };
        if !evidence.source_refresh_calls.is_empty()
            || !evidence.pending_searches.is_empty()
            || !evidence.pending_receipts.is_empty()
            || evidence.pending_suite().is_some()
            || !turn.pending_tools.is_empty()
            || turn
                .tool_surface
                .as_ref()
                .is_none_or(|surface| !surface.specs.iter().any(|tool| tool.name == "fs.read"))
        {
            return;
        }
        let directive = turn.turn_frame.user_message.as_str();
        // An explicit current file request is a boundary for automatic
        // inspection, not permission to read: Core still authorizes the call.
        // A prior attempted read in this turn includes a denial or failure.
        if opts_out_of_source_refresh(directive)
            || !agent_contracts::path_exactly_in_directive(directive, &window.path)
            || !current_file_mentions(
                directive,
                evidence.observed.files.keys().map(String::as_str),
            )
            .contains(window.path.as_str())
            || qualified_file_mentions(
                directive,
                evidence.observed.files.keys().map(String::as_str),
                historical_qualifier,
            )
            .contains(window.path.as_str())
            || turn.turn_frame.steps.iter().any(|step| match step {
                TurnFrameStep::AssistantToolCalls { calls, .. } => calls.iter().any(|call| {
                    call.name == "fs.read"
                        && call.arguments["path"].as_str().is_some_and(|path| {
                            agent_contracts::normalize_resource_path(path) == window.path
                        })
                }),
                _ => false,
            })
        {
            return;
        }
        let mut arguments = serde_json::json!({"path": window.path});
        if !window.covers_file
            && let Some((start, end)) = window.start_line.zip(window.end_line)
        {
            arguments["start_line"] = serde_json::json!(start);
            arguments["end_line"] = serde_json::json!(end);
        }
        let call = ToolCall {
            id: format!("runtime-refresh-{}", OperationId::new()),
            name: "fs.read".into(),
            arguments,
        };
        evidence
            .source_refresh_calls
            .push((call.id.clone(), window.path.clone()));
        turn.turn_frame.push_model_response(
            "Runtime requested one current source observation for the pending answer.".into(),
            vec![call.clone()],
            None,
        );
        turn.pending_tools.push_back(call);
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
    fn duplicate_basenames_are_candidates_until_the_path_is_resolved() {
        use super::*;
        let rows = ["a/settings.txt", "b/settings.txt"]
            .into_iter()
            .map(|path| crate::execution::body_cache::CarriedReadBody {
                window: FileBodyWindow {
                    path: path.into(),
                    ..Default::default()
                },
                artifact_ref: String::new(),
            })
            .collect();
        let state = crate::execution::ExecutionState {
            carried_reads: rows,
            ..Default::default()
        };
        let choice = continuation_file_paths(&state, "Continue. Check settings.txt");
        assert!(choice.paths.is_empty());
        assert_eq!(choice.alternatives, ["a/settings.txt", "b/settings.txt"]);
        let choice = continuation_file_paths(&state, "继续。查一下 b/settings.txt。");
        assert_eq!(choice.paths, ["b/settings.txt"]);
        assert!(choice.alternatives.is_empty());
    }

    #[test]
    fn availability_is_only_for_the_catalog_status_itself() {
        for goal in [
            "Please check the project memory’s evidence status.",
            "Is project memory evidence still available?",
            "请核对项目经验的来源状态。",
        ] {
            assert!(super::memory_availability_only(goal));
        }
        for goal in [
            "Check the project memory's evidence availability and tell me today's amount.",
            "Check project memory evidence status. Is this ready?",
            "请查看项目记忆的证据是否可用？当前数量是多少？",
            "Show project memory evidence for report.txt",
        ] {
            assert!(!super::memory_availability_only(goal));
        }
    }

    #[test]
    fn review_reference_needs_an_explicit_history_only_request() {
        assert!(super::asks_only_for_history(
            "上次那个例外，当时的结论是什么？"
        ));
        assert!(super::asks_only_for_history(
            "what did the previous review find and leave unverified?"
        ));
        assert!(!super::asks_only_for_history(
            "上次那个例外，这笔还算数吗？"
        ));
        assert!(!super::asks_only_for_history(
            "what did the review find and can we rely on it?"
        ));
        assert!(!super::asks_only_for_history(
            "given the recorded exception from the previous independent review, would you approve this shipment?"
        ));
        assert!(!super::asks_only_for_history(
            "the historical review recorded an exception. recommend a decision for this shipment."
        ));
    }

    #[test]
    fn current_source_clauses_match_plural_words_but_not_history_or_substrings() {
        use super::*;
        let none = BTreeSet::new();
        for noun in ["file", "files", "sources", "modules", "scripts", "configs"] {
            assert!(asks_for_unnamed_current_source(
                &format!("Using the project {noun}, determine the current destination."),
                &none
            ));
        }
        assert!(asks_for_indirect_current_file(
            "What do the files you read say now?"
        ));
        for text in [
            "Summarize the files as they were yesterday.",
            "How many profiles are active now?",
            "Which resources are current?",
            "What is the current status?",
        ] {
            assert!(!asks_for_unnamed_current_source(text, &none), "{text}");
        }
    }

    #[test]
    fn search_scope_roll_preserves_obligations_not_body_coverage() {
        use super::*;
        let stamp = |s: &str| ContentDigest::sha256_bytes(s.as_bytes());
        let prior = SearchObservation {
            scope: ".".into(),
            query: stamp("question"),
            files: BTreeMap::from([("input".into(), stamp("source"))]),
            directories: BTreeMap::from([(".".into(), stamp("initial"))]),
            complete: true,
        };
        let window = FileBodyWindow {
            path: "out.md".into(),
            revision: Some(stamp("delivery").to_string()),
            complete: true,
            covers_file: true,
            ..Default::default()
        };
        let mut evidence = ReplyEvidence {
            write_search: Some(Box::new(WriteSearch {
                directive: 3,
                prior: prior.clone(),
                addition: None,
            })),
            ..Default::default()
        };
        let mut dispatched = ReplySources::default();
        dispatched.searches.insert(prior.query, prior.clone());
        dispatched.attach_search_addition(Box::new(crate::actor::model::search_scope::Addition {
            search: prior.clone(),
            directory: ".".into(),
            current_membership: stamp("expanded"),
            read: window.clone(),
        }));
        evidence.set_sources(dispatched, false);
        let frame = TurnFrame::new("Continue.");
        let mut rolled = ReplySources::default();
        evidence.carry_write_search(&mut rolled, &frame, 3);
        assert!(rolled.addition.is_none());
        assert_eq!(rolled.searches.get(&prior.query), Some(&prior));
        evidence.acknowledge_write_search();
        let mut another = ReplySources::default();
        evidence.carry_write_search(&mut another, &frame, 4);
        assert!(another.addition.is_none() && another.searches.is_empty());
        evidence.carry_write_search(&mut rolled, &frame, 3);
        assert!(rolled.addition.is_some() && rolled.files.is_empty());
        evidence.set_sources(rolled, false);
        assert!(!evidence.included_file(&window));
        let mut checks = crate::execution::ResourceRevisionChecks::new();
        checks.insert("input".into(), Ok(Some(stamp("source").to_string())));
        checks.insert("out.md".into(), Ok(window.revision.clone()));
        let mut execution = crate::execution::ExecutionState::default();
        let dirs = BTreeMap::from([(".".into(), stamp("expanded"))]);
        assert!(!evidence.recheck_sources(&mut execution, &checks, &dirs));
        assert!(evidence.recheck_sources(&mut execution, &checks, &BTreeMap::new()));
        assert!(evidence.is_pending());
        evidence.recheck_sources(&mut execution, &checks, &dirs);
        assert!(
            evidence.is_pending(),
            "stale search requires explicit fresh evidence"
        );
    }

    #[test]
    fn missing_note_source_must_stay_absent_or_be_observed_again() {
        use super::*;
        let mut evidence = ReplyEvidence::default();
        let mut execution = crate::execution::ExecutionState::default();
        let mut checks = crate::execution::ResourceRevisionChecks::new();
        let mut sources = ReplySources::default();
        sources.note_absences.insert("queue.json".into());
        evidence.set_sources(sources, false);
        checks.insert("queue.json".into(), Ok(None));
        assert!(!evidence.recheck_sources(&mut execution, &checks, &BTreeMap::new()));
        checks.clear();
        assert!(evidence.recheck_sources(&mut execution, &checks, &BTreeMap::new()));
        evidence.set_sources(ReplySources::default(), false);
        checks.insert("queue.json".into(), Ok(Some("new".into())));
        evidence.recheck_sources(&mut execution, &checks, &BTreeMap::new());
        assert!(evidence.is_pending());
        let mut fresh = ReplySources::default();
        fresh.add_file(FileBodyWindow {
            path: "queue.json".into(),
            revision: Some("new".into()),
            covers_file: true,
            complete: true,
            ..Default::default()
        });
        evidence.set_sources(fresh, false);
        evidence.recheck_sources(&mut execution, &checks, &BTreeMap::new());
        assert!(!evidence.is_pending());
    }

    #[test]
    fn unconfirmed_ranges_survive_repacking_and_require_covering_evidence() {
        use super::*;
        let path = "main.rs";
        let window = |lo, hi, revision: &str| FileBodyWindow {
            path: path.into(),
            revision: Some(revision.into()),
            start_line: Some(lo),
            end_line: Some(hi),
            covers_file: false,
            complete: true,
        };
        let sources = |w| ReplySources {
            files: BTreeMap::from([(path.into(), vec![w])]),
            ..Default::default()
        };
        let mut evidence = ReplyEvidence::default();
        let mut execution = crate::execution::ExecutionState::default();
        let mut versions = crate::execution::ResourceRevisionChecks::new();
        evidence.set_sources(sources(window(4, 9, "old")), false);
        // The oracle did not finish this path.
        assert!(evidence.recheck_sources(&mut execution, &versions, &BTreeMap::new()));
        evidence.set_sources(ReplySources::default(), true);
        assert!(evidence.is_pending());
        versions.insert(path.into(), Ok(Some("new".into())));
        evidence.set_sources(sources(window(12, 14, "new")), false);
        assert!(!evidence.recheck_sources(&mut execution, &versions, &BTreeMap::new()));
        assert!(
            evidence.is_pending(),
            "reading another range repaired nothing"
        );
        evidence.set_sources(sources(window(3, 11, "new")), false);
        assert!(!evidence.recheck_sources(&mut execution, &versions, &BTreeMap::new()));
        assert!(
            !evidence.is_pending(),
            "a current covering window must clear the debt"
        );
    }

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
        assert!(
            current_file_mentions(
                "Explain the recorded incident in reports/previous.txt and report the current status.",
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
            "报告刚才查过的路由源码里当前的处理函数，以及旧事件记录。",
            "In the file you inspected, what is the current handler?",
            "刚才查过的文件，当前处理函数是什么？",
            "Report the current value in src/router.rs and the current value in the other source.",
        ] {
            assert!(
                asks_for_unnamed_current_source(directive, &paths),
                "{directive}"
            );
        }
        for directive in [
            "Report the recorded value in the source you inspected.",
            "Report the recorded value in the source you inspected, current status too.",
            "报告刚才查过的历史记录，当前系统状态如何？",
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

    #[test]
    fn indirect_unconfirmed_requires_an_anaphoric_back_reference() {
        for directive in [
            "Report the current handler in the routing source you inspected.",
            "Report the current handler in the routing source you inspected, together with the recorded incident in reports/previous.txt.",
            "In the file you inspected, what is the current handler?",
            "报告刚才查过的路由源码里当前的处理函数，以及旧事件记录。",
            "刚才查过的文件，当前处理函数是什么？",
        ] {
            assert!(
                super::asks_for_indirect_current_file(directive),
                "{directive}"
            );
        }
        for directive in [
            "report current source state",
            "`fixtures/current.jsonl` is a starting example. The host will continue this same Task with those requirements.",
            "Report the recorded value in the source you inspected.",
            "Report the recorded value in the source you inspected, current status too.",
            "报告刚才查过的历史记录，当前系统状态如何？",
            "Inspect src/router.rs and report the exact current evidence.",
        ] {
            assert!(
                !super::asks_for_indirect_current_file(directive),
                "{directive}"
            );
        }
    }
}
