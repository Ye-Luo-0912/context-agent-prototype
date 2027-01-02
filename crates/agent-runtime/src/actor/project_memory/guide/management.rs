//! Optional, task-local guide judgements. Only the most recent consumed
//! offer can be accepted. A revision or a combination is a new proposal
//! based on the parent's own selected, visible pages.
use super::*;
use crate::execution::task_notes::{
    guide_history::{Assessment, Preferences, Visit},
    observations::Key,
};
use agent_contracts::{GuideVerdict, TaskNotePlan};

pub(in crate::actor::project_memory) struct Consulted {
    key: Key,
    step: usize,
    ranges: Vec<GuideRange>,
    files: Vec<FileBodyWindow>,
}

fn differs(earlier: &Consulted, later: &[GuideRange], files: &[FileBodyWindow]) -> usize {
    earlier
        .ranges
        .iter()
        .zip(&earlier.files)
        .filter(|(a, file)| {
            later.iter().zip(files).any(|(b, current)| {
                a.path == b.path
                    && *a != b
                    && file.revision.is_some()
                    && file.revision == current.revision
            })
        })
        .count()
}

pub(super) fn different_locations(turn: &ActiveTurn, guide: &ActiveGuide) -> usize {
    turn.project_recall
        .consultations
        .back()
        .filter(|prior| prior.key.memory_id != guide.key.memory_id)
        .map_or(0, |prior| {
            differs(prior, &guide.ranges, &guide.dependency.files)
        })
}

fn contains_both(a: &Consulted, b: &Consulted, ranges: &[GuideRange]) -> bool {
    differs(a, &b.ranges, &b.files) > 0
        && a.ranges.iter().chain(&b.ranges).all(|original| {
            ranges.iter().any(|r| {
                r.path == original.path
                    && r.start_line <= original.start_line
                    && r.end_line >= original.end_line
            })
        })
}

pub(in crate::actor::project_memory) struct Offer {
    token: String,
    through: usize,
    revision: u64,
    visit: Visit,
    visible: bool,
}

pub(in crate::actor) struct Change {
    pub assessment: Assessment,
    pub updated: Preferences,
}

pub(in crate::actor::project_memory) fn offered(spec: &ToolSpec) -> bool {
    spec.name == "task.notes"
        && spec.input_schema["properties"].get("verdict").is_some()
        && spec.input_schema["properties"]["op"]["enum"]
            .as_array()
            .is_some_and(|ops| ops.iter().any(|op| op == "assess_guide"))
}

pub(in crate::actor::project_memory) fn fresh_token() -> String {
    ContentDigest::sha256_bytes(OperationId::new().to_string().as_bytes()).to_string()[..32].into()
}

pub(super) enum Reason {
    Dismissal,
    Correction,
}

pub(super) fn present(
    guide: &ActiveGuide,
    notes_tool: String,
    current: Option<GuideVerdict>,
    visible: bool,
    different: usize,
    reason: Option<Reason>,
    message: &mut Option<ModelMessage>,
) -> Option<String> {
    let token = fresh_token();
    let (name, mut body) = match &*message {
        Some(card) => (
            "source_guide",
            serde_json::from_str::<serde_json::Value>(&card.content).ok()?,
        ),
        None if visible => (
            "guide_review",
            json!({"id":guide.dependency.note_id, "revision":guide.revision}),
        ),
        None => return None,
    };
    body["assessment"] = json!({
        "tool":notes_tool,"op":"assess_guide","candidate":token,"current":current,"all_visible":visible,
        "optional":"Skip or call alone. Useful needs visible lines. Defer favors direct search. Retire hides this version. Reset restores suggestions."
    });
    let baseline = super::super::learning::message(name, body.clone())?;
    if different > 0 {
        body["different_locations"] = json!(different);
        body["guidance"] = json!(
            "An earlier guide pointed to different lines of the same file version. Compare the originals before selecting a shared range. Different locations can support the same conclusion."
        );
    }
    if let Some(Reason::Correction) = reason {
        body["assessment"]["review_reason"] = json!("reported_correction");
        body["assessment"]["optional"] = json!(
            "An earlier reply using this guide needed correction. Compare current sources. Skip or call alone to defer or retire locally. Useful needs visible lines."
        );
    } else if let Some(Reason::Dismissal) = reason {
        body["assessment"]["review_reason"] = json!("repeated_dismissal");
        body["assessment"]["optional"] = json!(
            "You dismissed this guide repeatedly without filling the gaps. Check relevance. Skip, defer, or retire this version locally. Call alone."
        );
    }
    *message = Some(super::super::learning::message(name, body).unwrap_or(baseline));
    Some(token)
}

pub(super) fn consumed(
    turn: &mut ActiveTurn,
    guide: &ActiveGuide,
    token: Option<String>,
    visible: bool,
    visit: &Visit,
    first: bool,
) {
    let Some(token) = token else { return };
    if first {
        let prior = &mut turn.project_recall.consultations;
        prior.retain(|c| c.key.memory_id != guide.key.memory_id);
        if prior.len() == 2 {
            prior.pop_front();
        }
        prior.push_back(Consulted {
            key: guide.key,
            step: guide.lookup_step,
            ranges: guide.ranges.clone(),
            files: guide.dependency.files.clone(),
        });
    }
    turn.project_recall.assessment_offer = Some(Box::new(Offer {
        token,
        through: turn.turn_frame.steps.len(),
        revision: turn.execution.directive_revision,
        visit: visit.clone(),
        visible,
    }));
}

/// A task-local list can clear a preference even after withdrawal.
/// Only an actual consumed listing receives these one-decision tokens.
pub(in crate::actor::project_memory) fn listing(
    turn: &ActiveTurn,
    owner: TaskId,
    input: &ModelInput,
) -> Option<(ModelMessage, Vec<(String, Key)>)> {
    if !input.tool_schemas.iter().any(offered) {
        return None;
    }
    checked_list(turn, input)?;
    reset_options(turn, owner)
}

pub(super) fn bare_list(turn: &ActiveTurn) -> Option<&ToolOutput> {
    let [
        ..,
        TurnFrameStep::AssistantToolCalls {
            calls,
            response_state: None,
            ..
        },
        TurnFrameStep::ToolResult { output, .. },
    ] = turn
        .turn_frame
        .steps
        .get(turn.project_recall.lesson_start..)?
    else {
        return None;
    };
    let [call] = calls.as_slice() else {
        return None;
    };
    if call.name != "task.notes"
        || output.tool_name != call.name
        || !output.ok
        || call.id.is_empty()
        || call.id != output.call_id
        || !matches!(
            TaskNoteRequest::from_tool_arguments(&call.arguments),
            Ok(TaskNoteRequest::List {
                id: None,
                revision: None
            })
        )
    {
        return None;
    }
    Some(output)
}

pub(super) fn checked_list(turn: &ActiveTurn, input: &ModelInput) -> Option<()> {
    let output = bare_list(turn)?;
    matches!(input.turn_frame.steps.last(),Some(TurnFrameStep::ToolResult{output:sent,..})
        if sent.call_id==output.call_id && sent.tool_name==output.tool_name && sent.ok && sent.model_content==output.model_content)
        .then_some(())
}

fn reset_options(turn: &ActiveTurn, owner: TaskId) -> Option<(ModelMessage, Vec<(String, Key)>)> {
    let mut rows = Vec::new();
    let mut keys = Vec::new();
    for a in turn.execution.task_notes.guide_preferences.for_owner(owner) {
        let key = a.visit.key;
        let id = fresh_token();
        rows.push(json!([key.memory_id, key.revision, a.verdict, id]));
        keys.push((id, key));
    }
    if keys.is_empty() {
        return None;
    }
    let card = super::super::learning::message(
        "guide_preferences",
        json!({
            "columns":["memory_id","revision","verdict","reset_candidate"],"rows":rows,
            "optional":"To clear one local preference, use assess_guide alone now with verdict reset and its reset_candidate as candidate. Source status unchecked."
        }),
    )?;
    Some((card, keys))
}

impl ActiveTurn {
    pub(in crate::actor) fn prepare_assessment(
        &self,
        owner: TaskId,
        candidate: &str,
        verdict: GuideVerdict,
    ) -> AgentResult<Change> {
        let unavailable = || {
            AgentError::InvalidRequest(
            "assess_guide needs the exact candidate on the immediately preceding consumed request".into())
        };
        let notes = &self.execution.task_notes;
        if !self
            .tool_surface
            .as_ref()
            .is_some_and(|s| s.specs.iter().any(offered))
        {
            return Err(unavailable());
        }
        if verdict == GuideVerdict::Reset
            && let Some(key) = self.requested_reset(candidate)
        {
            let old = notes
                .guide_preferences
                .for_owner(owner)
                .find(|a| a.visit.key == key)
                .ok_or_else(unavailable)?;
            let assessment = Assessment {
                visit: old.visit.clone(),
                verdict,
            };
            let updated = notes
                .guide_preferences
                .updated(&assessment)
                .ok_or_else(unavailable)?;
            return Ok(Change {
                assessment,
                updated,
            });
        }
        let offer = self
            .project_recall
            .assessment_offer
            .as_ref()
            .ok_or_else(unavailable)?;
        if candidate != offer.token
            || offer.visit.owner != owner
            || self.execution.directive_revision != offer.revision
            || self.project_recall.directive_revision != Some(offer.revision)
            || (verdict == GuideVerdict::Reset
                && notes
                    .guide_preferences
                    .get(owner, offer.visit.key)
                    .is_none())
            || !matches!(self.turn_frame.steps.get(offer.through..), Some([TurnFrameStep::AssistantToolCalls{calls,..}]) if calls.len()==1)
            || !(if notes.guide_learning.paused(offer.visit.key) {
                &self.project_recall.transient_visits
            } else {
                &notes.guide_history
            })
            .is_current(&offer.visit)
        {
            return Err(unavailable());
        }
        if verdict == GuideVerdict::Useful && !offer.visible {
            return Err(AgentError::InvalidRequest(
                "useful needs all indicated lines visible in the deciding request".into(),
            ));
        }
        let assessment = Assessment {
            visit: offer.visit.clone(),
            verdict,
        };
        let updated = notes.guide_preferences.updated(&assessment).ok_or_else(||AgentError::InvalidRequest(
            "guide preference limit reached. Reset a previous preference before adding another.".into()))?;
        Ok(Change {
            assessment,
            updated,
        })
    }
}

pub(super) struct Head {
    pub key: Key,
    pub owner: TaskId,
    pub id: String,
    pub files: Vec<FileBodyWindow>,
}

fn unavailable() -> AgentError {
    AgentError::InvalidRequest(
        "consulted guide changed or unavailable. Check the current publication again.".into(),
    )
}

/// Check only the exact published head and its original binding here.
/// An active consultation separately requires unchanged source versions.
/// A renewal instead requires entirely new, current direct evidence.
pub(super) async fn head(
    services: &RuntimeServices,
    id: ContentDigest,
    revision: u64,
    until: Instant,
) -> AgentResult<Head> {
    let workspace = services
        .project_memory_workspace()
        .ok_or_else(unavailable)?;
    let result = tokio::time::timeout_at(until, workspace.search_project_notes(id.to_string(), 1))
        .await
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())?;
    let [head] = result.matches.as_slice() else {
        return Err(unavailable());
    };
    let note = &head.note;
    let basis = note.basis.as_ref().ok_or_else(unavailable)?;
    let plan = basis.plan.as_deref().ok_or_else(unavailable)?;
    let TaskNotePlan::Guide { ranges } = plan else {
        return Err(unavailable());
    };
    if head.memory_id != id
        || note.revision != revision
        || head.superseded_by_revision.is_some()
        || basis.scope != TaskNoteScope::Sources
        || note.kind != TaskNoteKind::Finding
        || head
            .artifacts
            .iter()
            .flatten()
            .any(|s| *s != ProjectArtifactStatus::Verified)
        || ranges.len() != note.evidence.len()
        || plan.validate().is_err()
    {
        return Err(unavailable());
    }
    let mut files = Vec::new();
    for (r, e) in ranges.iter().zip(&note.evidence) {
        let w = e.observed_body.as_ref().ok_or_else(unavailable)?;
        if !e.ok || e.tool != "fs.read" || !r.within_original(w) {
            return Err(unavailable());
        }
        files.push(w.clone());
    }
    let binding = plan.source_binding(note.task_id, &note.id, &files);
    Ok(Head {
        key: Key {
            memory_id: id,
            revision,
            binding,
        },
        owner: note.task_id,
        id: note.id.clone(),
        files,
    })
}

/// Check only the public identity, not the currency of its sources.
pub(in crate::actor::project_memory) async fn still_published(
    services: &RuntimeServices,
    key: Key,
) -> bool {
    let until = Instant::now() + std::time::Duration::from_millis(35);
    head(services, key.memory_id, key.revision, until)
        .await
        .is_ok_and(|h| h.key == key)
}

/// An authored alternate is only a way to locate the prior public head.
/// The usual result offer will confirm all file revisions before display.
pub(in crate::actor::project_memory) async fn alternate_entry(
    services: &RuntimeServices,
    key: Key,
    name: &str,
) -> Option<agent_workspace::ProjectMemoryMatch> {
    let until = Instant::now() + std::time::Duration::from_millis(35);
    // An empty discovery hint can also mean that several titles compete
    // for one name. A private association cannot choose between them.
    let workspace = services.project_memory_workspace()?;
    let by_name =
        tokio::time::timeout_at(until, workspace.search_project_notes(name.to_owned(), 1))
            .await
            .ok()?
            .ok()?;
    match (by_name.matching, by_name.matches.as_slice()) {
        (0, []) => {}
        (1, [only]) if only.memory_id == key.memory_id => {}
        _ => return None,
    }
    let entry = head(services, key.memory_id, key.revision, until)
        .await
        .ok()?;
    if entry.key != key || !(2..=MAX_TASK_NOTE_SOURCES).contains(&entry.files.len()) {
        return None;
    }
    Some(agent_workspace::ProjectMemoryMatch {
        record: agent_workspace::ProjectMemoryDiscovery {
            memory_id: key.memory_id,
            note_id: entry.id,
            matching_observation_terms: vec![name.to_owned()],
        },
        related_count: 1,
        guide_files: Some(entry.files.len()),
        guide_revision: Some((key.revision, key.binding)),
    })
}

/// Match the exact current head, not a similar symbol or a file which
/// happened to be scanned. No text or line numbers leave the catalog here.
pub(in crate::actor::project_memory) async fn guide_in_search(
    services: &RuntimeServices,
    key: Key,
    search: &agent_contracts::SearchObservation,
    matched: &std::collections::BTreeSet<&str>,
) -> Option<(usize, usize)> {
    let until = Instant::now() + std::time::Duration::from_millis(35);
    let found = head(services, key.memory_id, key.revision, until)
        .await
        .ok()?;
    if found.key != key || !(2..=MAX_TASK_NOTE_SOURCES).contains(&found.files.len()) {
        return None;
    }
    let mut changed = 0;
    for w in &found.files {
        if !matched.contains(w.path.as_str()) {
            return None;
        }
        changed += usize::from(search.files.get(&w.path)?.to_string() != *w.revision.as_ref()?);
    }
    Some((found.files.len(), changed))
}

pub(in crate::actor) async fn confirm(services: &RuntimeServices, keys: &[Key]) -> AgentResult<()> {
    let until = Instant::now() + crate::actor::revalidation::REVALIDATION_TIMEOUT;
    confirm_sources(services, keys, until).await.map(|_| ())
}

/// Bind the original, complete scan including the files with no hits.
/// Never copy its paths or text into the transferable outcome.
pub(in crate::actor) fn scan_stamp(
    body: ContentDigest,
    scan: &agent_contracts::SearchObservation,
) -> Option<ContentDigest> {
    if scan.scope != "."
        || !scan.complete
        || !scan.is_bounded()
        || !scan.directories.contains_key(".")
    {
        return None;
    }
    Some(ContentDigest::sha256_bytes(
        &serde_json::to_vec(&("named-read.v1", body, scan)).ok()?,
    ))
}

pub(in crate::actor) fn retained_scan(
    state: &crate::ExecutionState,
    expected: ContentDigest,
) -> Option<&agent_contracts::SearchObservation> {
    state.retained_searches.iter().find_map(|s| {
        (scan_stamp(s.body_digest, &s.observation) == Some(expected)).then_some(&s.observation)
    })
}

pub(in crate::actor) async fn confirm_scan(
    services: &RuntimeServices,
    scan: &agent_contracts::SearchObservation,
) -> bool {
    let Some(oracle) = services.resource_version_oracle() else {
        return false;
    };
    if !scan.complete
        || !scan.is_bounded()
        || scan.scope != "."
        || !scan.directories.contains_key(".")
    {
        return false;
    }
    let until = Instant::now() + std::time::Duration::from_millis(150);
    let files = scan
        .files
        .iter()
        .map(|(path, v)| (path.clone(), Some(v.to_string())))
        .collect();
    let membership = async {
        for (path, digest) in &scan.directories {
            if oracle.directory_membership(path).await.ok().flatten() != Some(*digest) {
                return false;
            }
        }
        true
    };
    let (versions, dirs) = tokio::join!(
        check_versions(services, &files, until),
        tokio::time::timeout_at(until, membership)
    );
    versions.is_ok() && matches!(dirs, Ok(true))
}

/// Optional guidance must not wait on a slow project index or oracle.
pub(in crate::actor) async fn confirmed_inputs(
    services: &RuntimeServices,
    key: Key,
) -> Option<ContentDigest> {
    confirmed_directive_inputs(services, key, None)
        .await
        .map(|(id, _)| id)
}

pub(in crate::actor) async fn confirmed_directive_inputs(
    services: &RuntimeServices,
    key: Key,
    text: Option<&str>,
) -> Option<(ContentDigest, bool)> {
    let until = Instant::now() + std::time::Duration::from_millis(100);
    let files = tokio::time::timeout_at(until, confirm_sources(services, &[key], until))
        .await
        .ok()?
        .ok()?;
    let digest = crate::execution::task_notes::guide_outcomes::results::inputs(
        files
            .iter()
            .map(|(p, v)| (p.as_str(), v.as_deref().unwrap_or_default())),
    )?;
    let supplied = text.is_some_and(|s| {
        files
            .iter()
            .all(|(p, _)| agent_contracts::path_exactly_in_directive(s, p))
    });
    Some((digest, supplied))
}

/// Verify each historical comparison against its own publication, then
/// perform one bounded check of all files. Never infer independence from
/// different titles, aliases of the same path or duplicated file bodies.
pub(in crate::actor) async fn confirmed_comparisons(
    services: &RuntimeServices,
    sources: crate::execution::task_notes::guide_outcomes::methods::calibration::lessons::Sources,
    reader: Option<(Key, ContentDigest)>,
) -> bool {
    let until = Instant::now() + std::time::Duration::from_millis(100);
    let verify = async {
        let mut ids = std::collections::HashSet::new();
        let mut sets = Vec::new();
        for (key, inputs) in sources.0.into_iter().chain(reader) {
            if !ids.insert(key.memory_id) {
                return None;
            }
            let guide = head(services, key.memory_id, key.revision, until)
                .await
                .ok()?;
            if guide.key != key {
                return None;
            }
            sets.push((guide.files, inputs));
        }
        let expected = comparison_files(sets)?;
        check_versions(services, &expected, until).await.ok()
    };
    matches!(tokio::time::timeout_at(until, verify).await, Ok(Some(())))
}

fn comparison_files(
    sets: Vec<(Vec<FileBodyWindow>, ContentDigest)>,
) -> Option<std::collections::BTreeMap<String, Option<String>>> {
    use crate::execution::task_notes::guide_outcomes::results::inputs;
    if !(2..=3).contains(&sets.len()) {
        return None;
    }
    let mut names = std::collections::HashSet::new();
    let mut versions = std::collections::HashSet::new();
    let mut expected = std::collections::BTreeMap::new();
    for (files, digest) in sets {
        if !(2..=MAX_TASK_NOTE_SOURCES).contains(&files.len())
            || inputs(
                files
                    .iter()
                    .map(|w| (w.path.as_str(), w.revision.as_deref().unwrap_or_default())),
            )? != digest
        {
            return None;
        }
        let mut here = std::collections::HashSet::new();
        for w in files {
            let revision = w.revision?;
            if !names.insert(w.path.to_lowercase()) || versions.contains(&revision) {
                return None;
            }
            here.insert(revision.clone());
            expected.insert(w.path, Some(revision));
        }
        versions.extend(here);
    }
    Some(expected)
}

#[test]
fn guide_review_comparisons_reject_mirrors_overlaps_and_wrong_inputs_on_either_side() {
    let pair = |left: &str, right: &str, a: &str, b: &str| {
        let files = [(left, a), (right, b)]
            .into_iter()
            .map(|(path, text)| FileBodyWindow {
                path: path.into(),
                revision: Some(ContentDigest::sha256_bytes(text.as_bytes()).to_string()),
                complete: true,
                covers_file: true,
                start_line: Some(1),
                end_line: Some(6),
            })
            .collect::<Vec<_>>();
        let digest = crate::execution::task_notes::guide_outcomes::results::inputs(
            files
                .iter()
                .map(|w| (w.path.as_str(), w.revision.as_deref().unwrap())),
        )
        .unwrap();
        (files, digest)
    };
    let original = pair("a", "b", "one", "two");
    let other = pair("c", "d", "three", "four");
    let current = pair("e", "f", "five", "six");
    assert_eq!(
        comparison_files(vec![original.clone(), other.clone(), current.clone()])
            .unwrap()
            .len(),
        6
    );
    for bad in [
        pair("A", "g", "seven", "eight"),
        pair("x", "y", "two", "copy"),
        (current.0.clone(), other.1),
        pair("u", "U", "first", "second"),
    ] {
        assert!(comparison_files(vec![original.clone(), bad.clone()]).is_none());
        assert!(comparison_files(vec![original.clone(), other.clone(), bad]).is_none());
    }
}

async fn confirm_sources(
    services: &RuntimeServices,
    keys: &[Key],
    until: Instant,
) -> AgentResult<std::collections::BTreeMap<String, Option<String>>> {
    let mut expected = std::collections::BTreeMap::new();
    for key in keys {
        let current = head(services, key.memory_id, key.revision, until).await?;
        if current.key != *key {
            return Err(unavailable());
        }
        for w in current.files {
            if let Some(old) = expected.insert(w.path, w.revision.clone())
                && old != w.revision
            {
                return Err(unavailable());
            }
        }
    }
    check_versions(services, &expected, until).await?;
    Ok(expected)
}

async fn check_versions(
    services: &RuntimeServices,
    expected: &std::collections::BTreeMap<String, Option<String>>,
    until: Instant,
) -> AgentResult<()> {
    let observed = check_resource_revisions_until(
        services.resource_version_oracle().ok_or_else(unavailable)?,
        expected.keys().cloned().collect(),
        until,
    )
    .await;
    if expected.is_empty()
        || expected
            .iter()
            .any(|(p, d)| !matches!(observed.get(p),Some(Ok(Some(now))) if Some(now)==d.as_ref()))
    {
        return Err(unavailable());
    }
    Ok(())
}

/// Consider only the same source set. Both guides must add a location.
/// An existing superset, a hole or a distant occurrence is not a reason
/// to keep another guide. Preserve the latest consultation's path order.
fn union(left: &[GuideRange], right: &[GuideRange]) -> Option<Vec<GuideRange>> {
    if left.is_empty() || left.len() != right.len() || left.len() > MAX_TASK_NOTE_SOURCES {
        return None;
    }
    let mut out = Vec::new();
    let mut adds_left = false;
    let mut adds_right = false;
    for b in right {
        let a = left.iter().find(|a| a.path == b.path)?;
        if !a.valid()
            || !b.valid()
            || a.end_line.saturating_add(1) < b.start_line
            || b.end_line.saturating_add(1) < a.start_line
        {
            return None;
        }
        let merged = GuideRange {
            path: b.path.clone(),
            start_line: a.start_line.min(b.start_line),
            end_line: a.end_line.max(b.end_line),
        };
        if !merged.valid() {
            return None;
        }
        adds_left |= &merged != b;
        adds_right |= &merged != a;
        out.push(merged);
    }
    (adds_left && adds_right).then_some(out)
}

/// A fresh, unmarked whole-file batch after two explicit lookups. Every
/// source must be checked on both public heads and visible in this request.
async fn reconcile(
    services: &RuntimeServices,
    turn: &ActiveTurn,
    owner: TaskId,
    input: &ModelInput,
    visible: &[FileBodyWindow],
) -> Option<(&'static str, TaskNoteRequest, Vec<Key>)> {
    let recall = &turn.project_recall;
    let a = recall.consultations.front()?;
    let b = recall.consultations.back()?;
    if a.key.memory_id == b.key.memory_id
        || a.step.checked_add(2) != Some(b.step)
        || a.step < recall.lesson_start
        || turn.autonomous_review_pending
        || [a, b].iter().any(|g| {
            matches!(
                turn.execution
                    .task_notes
                    .guide_preferences
                    .get(owner, g.key),
                Some(GuideVerdict::Defer | GuideVerdict::Retire)
            )
        })
    {
        return None;
    }
    let ranges = union(&a.ranges, &b.ranges)?;
    let [
        TurnFrameStep::AssistantToolCalls {
            calls,
            response_state: None,
            ..
        },
        results @ ..,
    ] = turn.turn_frame.steps.get(b.step + 1..)?
    else {
        return None;
    };
    if results.len() != ranges.len() || calls.len() != ranges.len() {
        return None;
    }
    let pages = super::super::learning::whole_pages(turn, input, visible);
    let mut seen = HashSet::new();
    for call in calls {
        if call.name != "fs.read"
            || call.id.is_empty()
            || call.arguments.get("keep_lines").is_some()
            || call.arguments.get("context").is_some()
        {
            return None;
        }
        let path = call.arguments["path"].as_str()?;
        let body = pages.get(path)?;
        let version = ContentDigest::sha256_bytes(body.as_bytes()).to_string();
        if !seen.insert(path)
            || ![a, b].iter().all(|g| {
                g.files
                    .iter()
                    .any(|w| w.path == path && w.revision.as_ref() == Some(&version))
            })
        {
            return None;
        }
        let step = results.iter().find(
            |s| matches!(s,TurnFrameStep::ToolResult{output,..} if output.call_id==call.id),
        )?;
        let TurnFrameStep::ToolResult {
            output,
            facts: Some(f),
            disposition: ToolResultDisposition::PersistObservation,
            ..
        } = step
        else {
            return None;
        };
        let w = crate::actor::evidence_review::admitted_file_window(output, f)?;
        if !w.covers_file || w.path != path || w.revision != Some(version) || !visible.contains(&w)
        {
            return None;
        }
    }
    let symbol = subject(&turn.turn_frame.user_message)?;
    if !ranges.iter().any(|r| {
        pages.get(&r.path).is_some_and(|body| {
            body.lines()
                .take(r.end_line as usize)
                .skip(r.start_line as usize - 1)
                .any(|line| has_word(line, symbol))
        })
    }) {
        return None;
    }
    let keys = vec![a.key, b.key];
    let proposal = plan(
        format!(
            "Adjacent references to `{symbol}` from two guides. Recheck these locations in the originals."
        ),
        ranges,
    )?;
    confirm(services, &keys).await.ok()?;
    Some(("adjacent_guides", proposal, keys))
}

/// Explicit selections take precedence over a possible adjacent union.
pub(in crate::actor::project_memory) async fn proposal(
    services: &RuntimeServices,
    turn: &ActiveTurn,
    owner: TaskId,
    input: &ModelInput,
    visible: &[FileBodyWindow],
) -> Option<(&'static str, TaskNoteRequest, Vec<Key>)> {
    if crate::actor::read_view::last_selection(turn).is_none() {
        return Box::pin(reconcile(services, turn, owner, input, visible)).await;
    }
    let (at, windows) = crate::actor::read_view::selected_ranges(turn)?;
    let recall = &turn.project_recall;
    if recall.consultations.is_empty()
        || at + 1 != turn.turn_frame.steps.len()
        || !(1..=MAX_TASK_NOTE_SOURCES).contains(&windows.len())
        || !matches!(turn.turn_frame.steps.last(),Some(TurnFrameStep::ToolResult{output,..})
            if output.ok && (output.tool_name==agent_contracts::CONTEXT_MANAGE ||
                    output.tool_name=="fs.read" && output.metadata["keep_lines_status"]["applied"]==true))
    {
        return None;
    }
    let latest = recall.consultations.back()?;
    // An unrelated, unconfirmed or ambiguous later query ends this edit.
    if latest.step >= at
        || turn.turn_frame.steps[latest.step + 1..].iter().any(|s| {
            matches!(s,TurnFrameStep::AssistantToolCalls{calls,..}if calls.iter().any(|c|
            !matches!(c.name.as_str(),"fs.read"|"context.manage")))
        })
    {
        return None;
    }
    let includes = |g: &Consulted| {
        g.files.iter().all(|f| {
            windows
                .iter()
                .any(|w| w.path == f.path && w.revision == f.revision)
        })
    };
    if !includes(latest) {
        return None;
    }
    let pages = super::selected_pages(turn, input, visible, &windows)?;
    let proposal = super::from_selection(&turn.turn_frame.user_message, &windows, &pages)?;
    let TaskNoteRequest::Plan { plan, .. } = &proposal else {
        return None;
    };
    let TaskNotePlan::Guide { ranges } = plan.as_ref() else {
        return None;
    };
    if latest.ranges.len() == ranges.len() && latest.ranges.iter().all(|r| ranges.contains(r)) {
        return None;
    }
    let mut keys = vec![latest.key];
    let mut overlapping = false;
    if let Some(older) = recall
        .consultations
        .front()
        .filter(|c| c.key != latest.key && includes(c))
    {
        let distinct = older
            .files
            .iter()
            .any(|a| !latest.files.iter().any(|b| a.path == b.path))
            && latest
                .files
                .iter()
                .any(|a| !older.files.iter().any(|b| a.path == b.path));
        overlapping = contains_both(older, latest, ranges);
        if distinct || overlapping {
            keys.push(older.key)
        }
    }
    confirm(services, &keys).await.ok()?;
    let source = if overlapping {
        "overlapping_guides"
    } else if keys.len() == 2 {
        "combined_guide"
    } else {
        "revised_guide"
    };
    Some((source, proposal, keys))
}
