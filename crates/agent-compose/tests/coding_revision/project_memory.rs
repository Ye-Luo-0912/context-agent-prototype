use super::task_notes::{count, finish, open_with_model, open_with_model_features, output};
use super::*;
use agent_compose::sessions::NamedSession;
use std::sync::atomic::{AtomicUsize, Ordering};

const QUERY: &str = "canonical events";
const NOTE: &str = "canonical-events";
const DIAGNOSIS: &str = "The initial rollup fails canonical events and duplicate idempotence. Normalize parser inputs and finish report aggregation and CLI output.";
const DIAGNOSTIC_CALLS: [&str; 4] = ["read-0", "read-1", "read-2", "diagnose-baseline"];
const GOAL: &str = "Implement the rollup contract using the Python standard library and preserve the supplied tests.";
const RECALL_GOAL: &str = "Consult project memory for the canonical events failure, then implement the rollup contract using the Python standard library and preserve the supplied tests.";

enum Step {
    Calls(Vec<ToolCall>),
    FindRequestedMemory,
    FindPriorFixes,
    AssertNoDiscoveryHint,
    AssertMemoryOpportunity,
    CheckDelayed(bool),
    SkipRepeated,
    ReviewChanged(u64),
    RetainVerification {
        wrong_token: bool,
        edit: Option<PathBuf>,
    },
    SaveFromOpportunity,
    PublishSavedNote,
    RecordLookup(Arc<Mutex<Vec<String>>>),
    ChooseRepairFromRecall,
    ChooseRepairFromLookahead,
}

struct Script {
    steps: Mutex<VecDeque<Step>>,
    decisions: AtomicUsize,
    offers: AtomicUsize,
}

impl Script {
    fn new(steps: Vec<Step>) -> Arc<Self> {
        Arc::new(Self {
            steps: Mutex::new(steps.into()),
            decisions: AtomicUsize::new(0),
            offers: AtomicUsize::new(0),
        })
    }
}

#[async_trait::async_trait]
impl ModelTransport for Script {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            tool_calls: true,
            context_window: Some(16_384),
            max_output_tokens: 512,
            ..Default::default()
        }
    }

    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        self.decisions.fetch_add(1, Ordering::SeqCst);
        let opportunity = request
            .messages
            .iter()
            .find(|m| m.name.as_deref() == Some("memory_opportunity"));
        if let Some(message) = opportunity {
            self.offers.fetch_add(1, Ordering::SeqCst);
            assert_eq!(message.role, ModelRole::User);
            for tool in ["task.notes", PROJECT_MEMORY_TOOL] {
                assert!(request.tools.iter().any(|spec| spec.name == tool));
            }
        }
        let mut steps = self.steps.lock().unwrap();
        if matches!(steps.front(), Some(Step::ChooseRepairFromRecall)) {
            steps.pop_front();
            let recall = observed_page(&request, "consumer-recall");
            assert!(recall.advisory_only);
            let reusable = recall.matches.iter().any(|row| {
                row.note_id == NOTE
                    && row.status == ProjectMemoryStatus::SourcesUnchanged
                    && row.claim.contains(QUERY)
                    && row.evidence.iter().any(|evidence| {
                        evidence.tool == "verify.run"
                            && !evidence.ok
                            && evidence.artifact == Some(ProjectArtifactStatus::Verified)
                    })
            });
            if !reusable {
                steps.extend(diagnose());
            }
            steps.extend(repair());
        }
        let discovery_hint = request
            .messages
            .iter()
            .find(|message| message.name.as_deref() == Some("project_memory_discovery"));
        let calls = match steps.pop_front() {
            Some(Step::Calls(calls)) => calls,
            Some(Step::FindRequestedMemory) => {
                let hint =
                    discovery_hint.expect("explicit memory request should get discovery help");
                assert_eq!(hint.role, ModelRole::User);
                assert!(
                    hint.content
                        .contains(r#""op":"find_load","query":"project memory""#)
                );
                assert!(
                    !request
                        .tools
                        .iter()
                        .any(|spec| spec.name == PROJECT_MEMORY_TOOL)
                );
                call(
                    "capability.manage",
                    "find-and-load",
                    json!({
                        "op":"find_load","query":"project memory"
                    }),
                )
            }
            Some(Step::FindPriorFixes) => {
                assert!(discovery_hint.is_none());
                call(
                    "capability.manage",
                    "find-and-load",
                    json!({"op":"find_load","query":"过往修复"}),
                )
            }
            Some(Step::ChooseRepairFromLookahead) => {
                assert!(discovery_hint.is_none(), "the hint is first-decision only");
                let page = observed_page(&request, "stale-first-page");
                assert!(page.advisory_only && page.truncated);
                assert_eq!(page.matches.len(), agent_contracts::MAX_PROJECT_MEMORY_HITS);
                assert!(
                    page.matches
                        .iter()
                        .all(|row| row.status == ProjectMemoryStatus::SourceChanged)
                );
                assert!(page.next_cursor.is_some());
                assert!(page.suggested_next_call.is_none());
                let coverage = page.page.unwrap();
                assert_eq!(coverage.invalidated, coverage.shown);
                assert_eq!(coverage.usable, 0);
                let scan = page.lookahead.unwrap();
                assert_eq!(scan.reviewed, 1);
                let wanted = scan.recommendation.unwrap();
                assert_eq!(wanted.note_id, NOTE);
                assert_eq!(wanted.status, ProjectMemoryStatus::SourcesUnchanged);
                assert!(wanted.claim.contains(QUERY) && wanted.evidence_count.unwrap() > 0);
                steps.extend(repair());
                let Some(Step::Calls(calls)) = steps.pop_front() else {
                    unreachable!("repair starts with a tool action")
                };
                calls
            }
            Some(Step::AssertNoDiscoveryHint) => {
                assert!(discovery_hint.is_none());
                Vec::new()
            }
            Some(Step::ReviewChanged(revision)) => {
                let msg = request
                    .messages
                    .iter()
                    .find(|m| m.name.as_deref() == Some("verification_review"))
                    .unwrap();
                assert_eq!(msg.role, ModelRole::User);
                assert!(!msg.content.contains("PRIVATE-FIRST"));
                assert!(
                    request
                        .messages
                        .iter()
                        .all(|m| m.name.as_deref() != Some("verification_candidate"))
                );
                let card: Value = serde_json::from_str(&msg.content).unwrap();
                assert!(card.get("candidate").is_none());
                assert_eq!(card["expected_revision"], revision);
                assert_eq!(card["changed_since_note"], json!([GOOD[0].0]));
                assert_eq!(card["evidence_call_ids"], json!(["current-check", "page"]));
                let args = if revision == 1 {
                    json!({"op":"put","id":card["id"],"expected_revision":revision,"kind":"work",
                        "scope":"task","text":"Recheck this deployment before reusing the rollup result.",
                        "evidence_call_ids":card["evidence_call_ids"]})
                } else {
                    json!({"op":"attention","id":card["id"],"expected_revision":revision,"attention":"background"})
                };
                call("task.notes", "revision-choice", args)
            }
            Some(Step::SkipRepeated) => {
                let message = request
                    .messages
                    .iter()
                    .find(|m| m.name.as_deref() == Some("verification_candidate"))
                    .unwrap();
                let data: Value = serde_json::from_str(&message.content).unwrap();
                assert_eq!(data["reuse_signal"]["reason"], "repeated_across_tasks");
                assert!(
                    request
                        .messages
                        .iter()
                        .all(|m| m.name.as_deref() != Some("verification_review"))
                );
                Vec::new()
            }
            Some(Step::CheckDelayed(accept)) => {
                assert!(
                    request
                        .messages
                        .iter()
                        .all(|m| m.name.as_deref() != Some("verification_review"))
                );
                let card = request
                    .messages
                    .iter()
                    .find(|m| m.name.as_deref() == Some("verification_candidate"));
                assert_eq!(card.is_some(), accept, "delayed offer timing");
                if let Some(m) = card {
                    assert_eq!(m.role, ModelRole::User);
                    assert!(!m.content.contains("PRIVATE-FIRST"));
                    let data: Value = serde_json::from_str(&m.content).unwrap();
                    assert_eq!(data["reuse_signal"]["reason"], "repeated_across_tasks");
                    assert_eq!(data["evidence_call_ids"][0], "current-check");
                    call(
                        "task.notes",
                        "save-after-reuse",
                        json!({"op":"retain","candidate":data["candidate"],"id":"repeated-check"}),
                    )
                } else {
                    Vec::new()
                }
            }
            Some(Step::AssertMemoryOpportunity) => {
                let message =
                    opportunity.expect("the verified repair must expose the memory opportunity");
                let card: Value = serde_json::from_str(&message.content).unwrap();
                assert_eq!(card["decision"], "choose_one_optional_memory_action");
                assert_eq!(
                    card["memory_actions"]["choose_one"],
                    json!(["search_existing", "save_lesson", "skip"])
                );
                assert!(
                    card["memory_actions"]["search_existing"]
                        .as_str()
                        .unwrap()
                        .contains(PROJECT_MEMORY_TOOL)
                );
                assert!(
                    card["memory_actions"]["save_lesson"]
                        .as_str()
                        .unwrap()
                        .contains("evidence_call_ids")
                );
                assert_eq!(card["lesson_text"], "not_provided_by_runtime");
                assert_eq!(card["verification"]["call_id"], "verify-repair");
                assert!(
                    card["evidence_call_ids"]
                        .as_array()
                        .unwrap()
                        .contains(&json!("verify-repair"))
                );
                // Skip the optional save and perform a second real check.
                // Another proposal would spend the same opportunity twice.
                call(
                    "verify.run",
                    "second-check",
                    json!({"recipe_id":"rollup.public"}),
                )
            }
            Some(Step::RetainVerification { wrong_token, edit }) => {
                let card = request
                    .messages
                    .iter()
                    .find(|m| m.name.as_deref() == Some("verification_candidate"))
                    .expect("expected a verification candidate");
                assert_eq!(card.role, ModelRole::User);
                assert!(card.content.len() <= 1152);
                let card: Value = serde_json::from_str(&card.content).unwrap();
                assert_eq!(card["evidence_call_ids"][0], "verify-repair");
                let token = card["candidate"].as_str().unwrap();
                let key = if wrong_token {
                    format!(
                        "{}{}",
                        if token.starts_with('0') { "1" } else { "0" },
                        &token[1..]
                    )
                } else {
                    token.to_owned()
                };
                if let Some(workspace) = edit {
                    let path = card["sources"][0]["path"].as_str().unwrap();
                    assert!(GOOD.iter().any(|(p, _)| p == &path));
                    write(&workspace.join(path), "changed after offer\n");
                }
                call(
                    "task.notes",
                    "accept-check",
                    json!({"op":"retain","id":"verification","candidate":key,"attention":"watch"}),
                )
            }
            Some(Step::SaveFromOpportunity) => {
                let Some(message) = opportunity else {
                    return Ok(ModelOutput {
                        content: "No opportunity".into(),
                        tool_calls: vec![],
                        usage: Default::default(),
                        response_state: None,
                    });
                };
                let card: Value = serde_json::from_str(&message.content).unwrap();
                assert_eq!(
                    card["memory_actions"]["choose_one"],
                    json!(["save_lesson", "skip"])
                );
                assert_eq!(card["reuse_signal"]["runs"], 1);
                assert!(message.content.len() <= 1152);
                call(
                    "task.notes",
                    "save-current",
                    json!({
                        "op":"put","id":"canonical-order","expected_revision":0,"kind":"finding","scope":"sources",
                        "text":"Compare canonical events for a repeated ID. Ignore extra fields, reject a latency conflict.",
                        "evidence_call_ids":card["evidence_call_ids"]
                    }),
                )
            }
            Some(Step::PublishSavedNote) => {
                let response = request
                    .messages
                    .iter()
                    .find(|m| {
                        m.role == ModelRole::Tool
                            && m.tool_call_id.as_deref() == Some("save-current")
                    })
                    .unwrap();
                let receipt: Value = serde_json::from_str(&response.content).unwrap();
                assert_eq!(receipt["persistence"], "checkpoint");
                assert_eq!(receipt["storage_scope"], "task_local");
                assert_eq!(
                    receipt["project_publication"]["performed_by_this_call"],
                    false
                );
                call(
                    PROJECT_MEMORY_TOOL,
                    "publish-current",
                    receipt["project_publication"]["arguments"].clone(),
                )
            }
            Some(Step::RecordLookup(pages)) => {
                let page = request
                    .messages
                    .iter()
                    .find(|m| {
                        m.role == ModelRole::Tool
                            && m.tool_call_id.as_deref() == Some("inspect-page")
                    })
                    .unwrap();
                pages.lock().unwrap().push(page.content.clone());
                if steps.is_empty() {
                    Vec::new()
                } else {
                    call("fs.read", "next", json!({"path":"rollup/parse.py"}))
                }
            }
            None => Vec::new(),
            Some(Step::ChooseRepairFromRecall) => unreachable!(),
        };
        for call in &calls {
            assert!(
                request.tools.iter().any(|spec| spec.name == call.name),
                "missing tool {}",
                call.name
            );
        }
        Ok(ModelOutput {
            content: if calls.is_empty() {
                "Work is ready for review.".into()
            } else {
                String::new()
            },
            tool_calls: calls,
            usage: ModelUsage::default(),
            response_state: None,
        })
    }
}

fn observed_page(request: &ModelRequest, call_id: &str) -> ProjectMemorySearch {
    let message = request
        .messages
        .iter()
        .find(|message| {
            message.role == ModelRole::Tool && message.tool_call_id.as_deref() == Some(call_id)
        })
        .expect("the decision must see the actual recall response");
    serde_json::from_str(&message.content).unwrap()
}

fn step(name: &str, id: &str, args: Value) -> Step {
    Step::Calls(call(name, id, args))
}

fn discover() -> Vec<Step> {
    vec![
        step(
            "capability.manage",
            "find-memory",
            json!({"op":"search","query":"project.memory"}),
        ),
        step(
            "capability.manage",
            "load-memory",
            json!({"op":"load","name":PROJECT_MEMORY_TOOL}),
        ),
    ]
}

fn diagnose() -> Vec<Step> {
    vec![
        Step::Calls(
            INITIAL
                .iter()
                .enumerate()
                .flat_map(|(index, (path, _))| {
                    call("fs.read", &format!("read-{index}"), json!({"path":path}))
                })
                .collect(),
        ),
        step(
            "verify.run",
            "diagnose-baseline",
            json!({"recipe_id":"rollup.baseline"}),
        ),
    ]
}

fn repair() -> [Step; 2] {
    [
        Step::Calls(
            GOOD.iter()
                .enumerate()
                .flat_map(|(index, (path, body))| {
                    call(
                        "fs.write",
                        &format!("repair-{index}"),
                        json!({"path":path,"content":body}),
                    )
                })
                .collect(),
        ),
        step(
            "verify.run",
            "verify-repair",
            json!({"recipe_id":"rollup.baseline"}),
        ),
    ]
}

fn recall(id: &str, query: &str) -> Step {
    step(
        PROJECT_MEMORY_TOOL,
        id,
        json!({"op":"search","query":query,"limit":2}),
    )
}

async fn open_named(
    root: &Path,
    home: &Path,
    name: &str,
    model: Arc<Script>,
) -> (ComposedRuntime, agent_workspace::ExclusiveFileLock) {
    open_named_with_model(
        root,
        home,
        name,
        model,
        true,
        32,
        tool_runtime::VerificationSandbox::Host,
    )
    .await
}

pub(super) async fn open_named_with_model(
    root: &Path,
    home: &Path,
    name: &str,
    model: Arc<dyn ModelTransport>,
    memory_enabled: bool,
    decision_limit: usize,
    sandbox: tool_runtime::VerificationSandbox,
) -> (ComposedRuntime, agent_workspace::ExclusiveFileLock) {
    open_named_with_model_features(
        root,
        home,
        name,
        model,
        memory_enabled,
        decision_limit,
        sandbox,
        &std::collections::BTreeMap::new(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn open_named_with_model_features(
    root: &Path,
    home: &Path,
    name: &str,
    model: Arc<dyn ModelTransport>,
    memory_enabled: bool,
    decision_limit: usize,
    sandbox: tool_runtime::VerificationSandbox,
    feature_values: &std::collections::BTreeMap<String, String>,
) -> (ComposedRuntime, agent_workspace::ExclusiveFileLock) {
    let session = NamedSession::open(&root.join("workspace"), home, name)
        .await
        .unwrap();
    let lock = session.acquire().unwrap();
    let plan = session.plan(false).await.unwrap();
    let setup = setup_in_workspace(
        root,
        plan.open_workspace().await.unwrap(),
        memory_enabled,
        sandbox,
    )
    .await;
    assert!(setup.workspace.has_project_memory());
    assert_eq!(
        setup.tools.inspect_tool(PROJECT_MEMORY_TOOL).is_some(),
        memory_enabled
    );
    assert!(
        !setup
            .tools
            .specs()
            .iter()
            .any(|spec| spec.name == PROJECT_MEMORY_TOOL)
    );
    let runtime = open_with_model_features(&setup, model, decision_limit, feature_values).await;
    session
        .boot(&runtime.instance, &setup.workspace, plan.checkpoint)
        .await
        .unwrap();
    (runtime, lock)
}

async fn turn(runtime: &ComposedRuntime, prompt: &str) -> Vec<RuntimeEvent> {
    let mut events = runtime.subscribe();
    runtime.handle().user_message(prompt.into()).await.unwrap();
    finish(&mut events).await
}

fn read_recall(rows: &[RuntimeEvent], id: &str) -> ProjectMemorySearch {
    let result = output(rows, id);
    assert!(result.ok, "{result:?}");
    assert!(
        !result.model_content.contains("artifact://"),
        "foreign artifact locator escaped into the response"
    );
    serde_json::from_str(&result.model_content).unwrap()
}

struct Published {
    run: RunId,
    id: ContentDigest,
    reference: String,
    log: PathBuf,
}

/// Build the same evidence corpus before each live arm without provider calls.
#[cfg(target_os = "linux")]
pub(super) async fn seed_live_corpus(
    root: &Path,
    home: &Path,
) -> (ContentDigest, Vec<ContentDigest>) {
    let sandbox = tool_runtime::VerificationSandbox::LinuxOfflineReadConfined;
    let target = publish_named(root, home, "diagnosis", true, sandbox)
        .await
        .unwrap();
    let older = publish_older_diagnoses(root, home, sandbox).await;
    (target.id, older)
}

async fn publish_older_diagnoses(
    root: &Path,
    home: &Path,
    sandbox: tool_runtime::VerificationSandbox,
) -> Vec<ContentDigest> {
    let parse = root.join("workspace/rollup/parse.py");
    // Keep the same failure and source ranges on an earlier revision.
    // Independent publishers give the same note ID and vocabulary distinct
    // publication identities, so freshness is exercised even on narrow queries.
    let earlier = INITIAL[0].1.replacen("README", "DESIGN", 1);
    assert_ne!(earlier, INITIAL[0].1);
    write(&parse, &earlier);
    let mut ids = Vec::with_capacity(MAX_PROJECT_MEMORY_HITS);
    for index in 0..MAX_PROJECT_MEMORY_HITS {
        let name = format!("older-diagnosis-{index}");
        let published = publish_named(root, home, &name, true, sandbox)
            .await
            .unwrap();
        ids.push(published.id);
    }
    write(&parse, INITIAL[0].1);
    ids
}

async fn publish(root: &Path, home: &Path, share: bool) -> Option<Published> {
    publish_named(
        root,
        home,
        "diagnosis",
        share,
        tool_runtime::VerificationSandbox::Host,
    )
    .await
}

async fn publish_named(
    root: &Path,
    home: &Path,
    name: &str,
    share: bool,
    sandbox: tool_runtime::VerificationSandbox,
) -> Option<Published> {
    let mut script = discover();
    script.push(step(
        "capability.manage",
        "load-notes",
        json!({"op":"load","name":"task.notes"}),
    ));
    script.extend(diagnose());
    script.push(step(
        "task.notes",
        "save-finding",
        json!({
            "op":"put","id":NOTE,"expected_revision":0,"kind":"failure","scope":"sources",
            "text":DIAGNOSIS,
            "evidence_call_ids":DIAGNOSTIC_CALLS
        }),
    ));
    if share {
        for (id, revision) in [
            ("refuse-revision", 2),
            ("publish-finding", 1),
            ("repeat-publication", 1),
        ] {
            script.push(step(
                PROJECT_MEMORY_TOOL,
                id,
                json!({
                    "op":"publish","id":NOTE,"expected_revision":revision
                }),
            ));
        }
    }
    let (runtime, _session_lock) =
        open_named_with_model(root, home, name, Script::new(script), true, 32, sandbox).await;
    let rows = turn(
        &runtime,
        "Diagnose the rollup baseline without changing source files. Record the failure cause.",
    )
    .await;
    assert!(
        output(&rows, "find-memory")
            .model_content
            .contains(PROJECT_MEMORY_TOOL)
    );
    assert!(
        output(&rows, "save-finding").ok,
        "{:?}",
        output(&rows, "save-finding")
    );
    let note_receipt: Value = serde_json::from_str(&output(&rows, "save-finding").model_content)
        .expect("task-local note receipt");
    assert_eq!(note_receipt["storage_scope"], "task_local");
    assert_eq!(
        note_receipt["project_publication"]["performed_by_this_call"],
        false
    );
    assert_eq!(
        note_receipt["project_publication"]["arguments"],
        json!({"op":"publish","id":NOTE,"expected_revision":1})
    );
    let diagnosis = output(&rows, "diagnose-baseline");
    assert!(!diagnosis.ok);
    let published = share.then(|| {
        assert!(!output(&rows, "refuse-revision").ok);
        let publication = output(&rows, "publish-finding");
        assert!(publication.ok, "{publication:?}");
        assert!(output(&rows, "repeat-publication").ok);
        assert_eq!(
            publication.metadata,
            output(&rows, "repeat-publication").metadata
        );
        let reference = diagnosis
            .artifact_ref
            .clone()
            .expect("sealed failed verification log");
        let run = runtime.handle().run_id();
        let relative = runtime
            .workspace
            .artifact_relative_path_for_run(&reference, run)
            .unwrap();
        let log = runtime
            .workspace
            .state_dir()
            .join(relative.strip_prefix(".focus-agent").unwrap());
        assert!(std::fs::read_to_string(&log).unwrap().contains(QUERY));
        Published {
            run,
            id: serde_json::from_value(publication.metadata["memory_id"].clone()).unwrap(),
            reference,
            log,
        }
    });
    runtime.shutdown().await.unwrap();
    published
}

pub(super) async fn probe(
    root: &Path,
    home: &Path,
    name: &str,
    query: &str,
) -> ProjectMemorySearch {
    probe_page(
        root,
        home,
        name,
        ProjectMemoryQuery {
            query: query.into(),
            limit: 2,
            cursor: None,
            view: ProjectMemoryView::Full,
        },
    )
    .await
}

pub(super) async fn probe_page(
    root: &Path,
    home: &Path,
    name: &str,
    query: ProjectMemoryQuery,
) -> ProjectMemorySearch {
    let mut script = discover();
    let arguments = serde_json::to_value(ProjectMemoryRequest::Search(query)).unwrap();
    script.push(step(PROJECT_MEMORY_TOOL, "probe", arguments));
    let (runtime, _session_lock) = open_named(root, home, name, Script::new(script)).await;
    let rows = turn(
        &runtime,
        "Check the project memory's evidence availability.",
    )
    .await;
    let result = read_recall(&rows, "probe");
    runtime.shutdown().await.unwrap();
    result
}

async fn invalidation_probes(root: &Path, home: &Path, published: &Published) {
    let id = published.id.to_string();
    let parse = root.join("workspace/rollup/parse.py");
    write(&parse, GOOD[0].1);
    let changed = probe(root, home, "changed-source", &id).await;
    assert_eq!(
        changed.matches[0].status,
        ProjectMemoryStatus::SourceChanged
    );
    assert_eq!(changed.matches[0].changed_resources, ["rollup/parse.py"]);
    std::fs::remove_file(&parse).unwrap();
    let missing = probe(root, home, "missing-source", &id).await;
    assert_eq!(
        missing.matches[0].status,
        ProjectMemoryStatus::SourceMissing
    );
    assert_eq!(missing.matches[0].missing_resources, ["rollup/parse.py"]);
    write(&parse, INITIAL[0].1);

    let original = std::fs::read(&published.log).unwrap();
    std::fs::write(&published.log, b"changed evidence").unwrap();
    let damaged = probe(root, home, "damaged-evidence", &id).await;
    assert_eq!(
        damaged.matches[0].status,
        ProjectMemoryStatus::EvidenceInvalid
    );
    std::fs::remove_file(&published.log).unwrap();
    let lost = probe(root, home, "missing-evidence", &id).await;
    assert_eq!(lost.matches[0].status, ProjectMemoryStatus::EvidenceMissing);
    std::fs::write(&published.log, original).unwrap();
}

#[derive(Debug, PartialEq, Eq)]
struct WorkCounts {
    file_reads: usize,
    verify_requests: usize,
    verify_executions: usize,
    decisions: usize,
}

async fn consume(
    root: &Path,
    home: &Path,
    published: Option<&Published>,
    combined_discovery: bool,
) -> WorkCounts {
    let script = if published.is_some() {
        let mut script = if combined_discovery {
            vec![step(
                "capability.manage",
                "find-and-load",
                json!({
                    "op":"find_load","query":"project memory"
                }),
            )]
        } else {
            discover()
        };
        script.extend([
            recall("consumer-recall", QUERY),
            Step::ChooseRepairFromRecall,
        ]);
        script
    } else {
        let mut script = diagnose();
        script.extend(repair());
        script
    };
    let model = Script::new(script);
    let (runtime, _session_lock) = open_named(root, home, "implementation", model.clone()).await;
    let rows = turn(&runtime, GOAL).await;
    if let Some(published) = published {
        if combined_discovery {
            let loaded = output(&rows, "find-and-load");
            assert!(loaded.ok, "{loaded:?}");
            assert_eq!(loaded.metadata["op"], "load");
            assert_eq!(loaded.metadata["tool"], PROJECT_MEMORY_TOOL);
            assert_eq!(count(&rows, "capability.manage"), 1);
        }
        let recall = read_recall(&rows, "consumer-recall");
        assert_ne!(runtime.handle().run_id(), published.run);
        assert_eq!(recall.matching, 1);
        let matching = &recall.matches[0];
        assert_eq!(matching.memory_id, published.id);
        assert_eq!(matching.source_session, "diagnosis");
        assert_eq!(matching.status, ProjectMemoryStatus::SourcesUnchanged);
        assert_ne!(
            runtime
                .handle()
                .status_snapshot()
                .await
                .unwrap()
                .focus_task_id,
            Some(matching.task_id)
        );
        assert!(
            matching
                .evidence
                .iter()
                .any(|source| source.run_id == published.run
                    && source.call_id == "diagnose-baseline"
                    && source.artifact == Some(ProjectArtifactStatus::Verified))
        );
        assert!(
            runtime
                .workspace
                .open_artifact_for_run(&published.reference, runtime.handle().run_id())
                .await
                .is_err()
        );
    } else {
        assert_eq!(count(&rows, PROJECT_MEMORY_TOOL), 0);
        assert!(!output(&rows, "diagnose-baseline").ok);
    }
    verify_implementation(root, &runtime, &rows).await;
    let counts = work_counts(&rows, &model);
    runtime.shutdown().await.unwrap();
    counts
}

fn work_counts(rows: &[RuntimeEvent], model: &Script) -> WorkCounts {
    WorkCounts {
        file_reads: count(rows, "fs.read"),
        verify_requests: rows.iter().filter(|row| matches!(row, RuntimeEvent::ToolFinished { output, .. } if output.tool_name == "verify.run")).count(),
        verify_executions: count(rows, "verify.run"),
        decisions: model.decisions.load(Ordering::SeqCst),
    }
}

async fn verify_implementation(root: &Path, runtime: &ComposedRuntime, rows: &[RuntimeEvent]) {
    let repair = output(rows, "verify-repair");
    assert!(repair.ok, "{repair:?}");
    assert_eq!(count(rows, "fs.write"), 3);
    let python = tool_runtime::resolve_python_interpreter(&[]).unwrap();
    let argv = python.command_argv([
        "-I".into(),
        root.join("private/verify.py")
            .to_string_lossy()
            .into_owned(),
        runtime.workspace.root().to_string_lossy().into_owned(),
        "baseline".into(),
    ]);
    let verified = tokio::process::Command::new(&argv[0])
        .args(&argv[1..])
        .output()
        .await
        .unwrap();
    assert!(
        verified.status.success(),
        "{}",
        String::from_utf8_lossy(&verified.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&verified.stdout).unwrap()["checks"],
        8
    );
}

#[tokio::test]
async fn project_memory_named_sessions_reuse_real_cross_file_findings_and_report_invalidation() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("sessions");
    let treatment = dir.path().join("treatment");
    let control = dir.path().join("control");
    seed_project(&treatment);
    seed_project(&control);
    let published = publish(&treatment, &home, true).await.unwrap();
    publish(&control, &home, false).await;
    let foreign = probe(
        &control,
        &home,
        "foreign-project",
        &published.id.to_string(),
    )
    .await;
    assert_eq!(foreign.matching, 0);
    assert!(foreign.matches.is_empty());
    let private = probe(&control, &home, "unpublished-note", QUERY).await;
    assert_eq!(private.matching, 0, "unpublished notes stay in their task");
    invalidation_probes(&treatment, &home, &published).await;
    let with_memory = consume(&treatment, &home, Some(&published), false).await;
    let without_memory = consume(&control, &home, None, false).await;
    eprintln!(
        "project memory cross-file acceptance passed; without memory {without_memory:?}; with memory {with_memory:?}"
    );
    assert_eq!(
        (
            without_memory.file_reads,
            without_memory.verify_requests,
            without_memory.verify_executions
        ),
        (3, 2, 2)
    );
    assert_eq!(
        (
            with_memory.file_reads,
            with_memory.verify_requests,
            with_memory.verify_executions
        ),
        (0, 1, 1)
    );
}

#[tokio::test]
async fn find_load_exposes_cold_project_memory_one_decision_earlier() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("sessions");
    let legacy = dir.path().join("legacy");
    let combined = dir.path().join("combined");
    seed_project(&legacy);
    seed_project(&combined);
    let legacy_note = publish(&legacy, &home, true).await.unwrap();
    let combined_note = publish(&combined, &home, true).await.unwrap();
    let before = consume(&legacy, &home, Some(&legacy_note), false).await;
    let after = consume(&combined, &home, Some(&combined_note), true).await;
    assert_eq!(
        after,
        WorkCounts {
            decisions: before.decisions - 1,
            ..before
        }
    );
    eprintln!("cold project memory discovery: {before:?} -> {after:?}");
}

#[tokio::test]
async fn delayed_record_requires_a_different_task_and_same_observations() {
    delayed_cycle("reuse").await;
}

#[tokio::test]
async fn changed_verification_can_be_revised_then_parked_across_restarts() {
    delayed_cycle("adapt").await;
}

async fn delayed_cycle(mode: &str) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    seed_project(&root);
    for (file, text) in GOOD {
        write(&root.join("workspace").join(file), text);
    }
    let home = dir.path().join("sessions");
    let features = std::collections::BTreeMap::from([
        ("FOCUS_AGENT_MEMORY_AUTONOMY".into(), "1".into()),
        ("FOCUS_AGENT_VERIFICATION_NOTES".into(), mode.into()),
    ]);
    let mut first = None;
    let mut owner = None;
    for (goal, phase, offer) in [
        ("PRIVATE-FIRST", 0, false),
        ("PRIVATE-FIRST", 1, false),
        ("Later task", 2, true),
        ("Later task", 3, false),
        ("After a deployment", 4, false),
        ("Later task", 5, false),
        ("Later task", 6, false),
        ("Later task", 7, false),
        ("Later task", 8, false),
    ] {
        if phase == 4 || phase == 7 {
            write(
                &root.join("workspace").join(GOOD[0].0),
                &format!("{}\n# changed {phase}\n", GOOD[0].1),
            );
        }
        let mut actions = vec![
            step("fs.read", "page", json!({"path":GOOD[0].0})),
            step(
                "verify.run",
                "current-check",
                json!({"recipe_id":"rollup.baseline"}),
            ),
            match (mode, phase) {
                // The third task independently verified the new bytes in phase 4.
                // Earlier behavior can offer another record but never revise one.
                ("reuse", 5 | 6) => Step::SkipRepeated,
                ("adapt", 5) => Step::ReviewChanged(1),
                ("adapt", 7) => Step::ReviewChanged(2),
                _ => Step::CheckDelayed(offer),
            },
        ];
        let listed = matches!(phase, 3 | 4 | 6 | 8);
        if listed {
            actions.splice(
                0..0,
                [
                    step(
                        "capability.manage",
                        "load-notes",
                        json!({"op":"load","name":"task.notes"}),
                    ),
                    step(
                        "task.notes",
                        "lookup",
                        json!({"op":"list","id":"repeated-check"}),
                    ),
                ],
            );
        }
        let model = Script::new(actions);
        let (runtime, _lock) = open_named_with_model_features(
            &root,
            &home,
            "delayed",
            model,
            false,
            8,
            tool_runtime::VerificationSandbox::Host,
            &features,
        )
        .await;
        runtime.handle().set_focus(goal.into()).await.unwrap();
        let task = runtime
            .handle()
            .status_snapshot()
            .await
            .unwrap()
            .focus_task_id
            .unwrap();
        assert_eq!(task == *first.get_or_insert(task), phase < 2);
        let rows = turn(&runtime, "Verify the current files with rollup.baseline.").await;
        assert!(output(&rows, "current-check").ok);
        let changed = mode == "adapt" && matches!(phase, 5 | 7);
        assert_eq!(
            count(&rows, "task.notes"),
            usize::from(offer || listed || changed)
        );
        if changed {
            assert_eq!(Some(task), owner);
            let change = output(&rows, "revision-choice");
            assert!(change.ok, "{}", change.summary);
        }
        assert_eq!(count(&rows, PROJECT_MEMORY_TOOL), 0);
        if offer {
            owner = Some(task);
            let saved = output(&rows, "save-after-reuse");
            assert!(saved.ok, "{}", saved.summary);
            let body: Value = serde_json::from_str(&saved.model_content).unwrap();
            assert_eq!(body["note"]["task_id"], json!(task));
            assert_eq!(body["note"]["evidence"][0]["call_id"], "current-check");
            assert_eq!(body["note"]["evidence"][1]["call_id"], "page");
            assert!(body["checkpoint_sequence"].is_number());
            for source in body["note"]["evidence"].as_array().unwrap() {
                assert_eq!(
                    source["run_id"],
                    json!(runtime.handle().status_snapshot().await.unwrap().run_id)
                );
            }
        }
        if listed {
            let lookup = output(&rows, "lookup");
            assert!(lookup.ok);
            let data: Value = serde_json::from_str(&lookup.model_content).unwrap();
            assert_eq!(
                data["notes"].as_array().unwrap().len(),
                usize::from(phase != 4)
            );
            if phase != 4 {
                assert_eq!(owner, Some(task));
                assert_eq!(
                    data["notes"][0]["note"]["revision"],
                    if mode == "adapt" && phase > 4 { 2 } else { 1 }
                );
                assert_eq!(data["notes"][0]["note"]["task_id"], json!(task));
            } else {
                assert_ne!(owner, Some(task));
            }
        }
        let snapshot = runtime.checkpoint().await.unwrap();
        agent_runtime::CheckpointStore::new(runtime.workspace.state_dir().join("checkpoints"))
            .write_runtime_checkpoint(&snapshot)
            .await
            .unwrap();
        runtime.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn verification_candidate_is_local_and_checked_again_before_writing() {
    for (wrong_token, edit) in [(false, false), (true, false), (false, true)] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        seed_project(&root);
        let model = Script::new(
            diagnose()
                .into_iter()
                .chain(repair())
                .chain([Step::RetainVerification {
                    wrong_token,
                    edit: edit.then(|| root.join("workspace")),
                }])
                .collect(),
        );
        let features = std::collections::BTreeMap::from([
            ("FOCUS_AGENT_MEMORY_AUTONOMY".into(), "1".into()),
            ("FOCUS_AGENT_VERIFICATION_NOTES".into(), "1".into()),
        ]);
        let (runtime, _lock) = open_named_with_model_features(
            &root,
            &dir.path().join("sessions"),
            "verify-note",
            model,
            false,
            8,
            tool_runtime::VerificationSandbox::Host,
            &features,
        )
        .await;
        let rows = turn(&runtime, GOAL).await;
        let result = output(&rows, "accept-check");
        assert_eq!(result.ok, !wrong_token && !edit, "{}", result.summary);
        assert_eq!(count(&rows, PROJECT_MEMORY_TOOL), 0);
        assert_eq!(
            rows.iter()
                .filter(|e| matches!(e, RuntimeEvent::TaskNoteRecorded { .. }))
                .count(),
            usize::from(result.ok)
        );
        if result.ok {
            let payload: Value = serde_json::from_str(&result.model_content).unwrap();
            assert_eq!(payload["note"]["kind"], "work");
            assert_eq!(payload["note"]["basis"]["scope"], "task");
            assert_eq!(payload["note"]["evidence"][0]["call_id"], "verify-repair");
            assert_eq!(
                payload["note"]["evidence"][1]["call_id"],
                "diagnose-baseline"
            );
            assert_eq!(payload["note"]["evidence"][2]["tool"], "fs.write");
            assert_eq!(payload["interpretation_verified"], false);
            assert!(payload.get("project_publication").is_none());
        }
        runtime.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn memory_autonomy_action_card_reaches_the_final_model_request() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    let home = dir.path().join("sessions");
    seed_project(&root);
    let model = Script::new(
        diagnose()
            .into_iter()
            .chain(repair())
            .chain([Step::AssertMemoryOpportunity])
            .collect(),
    );
    let features =
        std::collections::BTreeMap::from([("FOCUS_AGENT_MEMORY_AUTONOMY".into(), "1".into())]);
    let (runtime, _lock) = open_named_with_model_features(
        &root,
        &home,
        "memory-card",
        model.clone(),
        true,
        8,
        tool_runtime::VerificationSandbox::Host,
        &features,
    )
    .await;
    let rows = turn(
        &runtime,
        "Investigate the rollup baseline, repair the implementation and verify it.",
    )
    .await;
    assert_eq!(model.offers.load(Ordering::SeqCst), 1);
    assert!(output(&rows, "second-check").ok);
    assert_eq!(
        count(&rows, "task.notes") + count(&rows, PROJECT_MEMORY_TOOL),
        0
    );
    assert!(
        rows.iter()
            .any(|event| matches!(event, RuntimeEvent::TurnCompleted))
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn memory_autonomy_search_then_repair_can_save_and_recheck_before_withdrawal() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    let home = dir.path().join("sessions");
    let source = seed_project(&root);
    let prior = publish(&root, &home, true).await.unwrap();
    let mut steps = discover();
    steps.push(step("fs.list", "list", json!({"path":"."})));
    steps.push(recall("prior", QUERY));
    let [Step::Calls(mut edits), verify] = repair() else {
        unreachable!()
    };
    // Exercise the card's byte limit with realistic IDs. The verifier ID
    // used by verify_implementation is shorter than a native call ID.
    for (index, call) in edits.iter_mut().enumerate() {
        call.id = format!("call_{index:036x}");
    }
    steps.push(Step::Calls(edits));
    // Four file references compete for the three slots left by the log.
    steps.push(step(
        "fs.read",
        "unrelated",
        json!({"path":"fixtures/current.jsonl"}),
    ));
    steps.push(verify);
    steps.extend([Step::SaveFromOpportunity, Step::PublishSavedNote]);
    let model = Script::new(steps);
    let (owner, lock) = open_named_with_model_features(
        &root,
        &home,
        "memory-owner",
        model.clone(),
        true,
        12,
        tool_runtime::VerificationSandbox::Host,
        &std::collections::BTreeMap::from([("FOCUS_AGENT_MEMORY_AUTONOMY".into(), "1".into())]),
    )
    .await;
    let rows = turn(&owner, GOAL).await;
    assert_eq!(read_recall(&rows, "prior").matches[0].memory_id, prior.id);
    assert_eq!(
        model.offers.load(Ordering::SeqCst),
        1,
        "a lookup must not consume the chance to save"
    );
    verify_implementation(&root, &owner, &rows).await;
    let published = output(&rows, "publish-current");
    assert!(published.ok, "{published:?}");
    assert_eq!(published.metadata["state"], "published");
    let id = published.metadata["memory_id"].as_str().unwrap();
    owner.shutdown().await.unwrap();
    drop(lock);
    let current = probe(&root, &home, "unchanged", id).await;
    let hit = &current.matches[0];
    assert_eq!(hit.status, ProjectMemoryStatus::SourcesUnchanged);
    assert_eq!(hit.applicability, TaskNoteApplicability::SourceBound);
    assert_eq!(hit.coverage.confirmed, 3);
    assert_eq!(hit.evidence.len(), 4);
    assert!(!hit.evidence.iter().any(|e| e.call_id == "unrelated"));
    assert!(
        hit.evidence
            .iter()
            .any(|e| e.tool == "verify.run" && e.artifact == Some(ProjectArtifactStatus::Verified))
    );
    write(&source.join("rollup/parse.py"), INITIAL[0].1);
    let stale = probe(&root, &home, "counterexample", id).await;
    assert_eq!(stale.matches[0].status, ProjectMemoryStatus::SourceChanged);
    assert_eq!(stale.matches[0].changed_resources, ["rollup/parse.py"]);
    let mut steps = discover();
    steps.push(recall("recheck", id));
    steps.push(step(
        "fs.read",
        "changed-parser",
        json!({"path":"rollup/parse.py"}),
    ));
    steps.push(step(
        PROJECT_MEMORY_TOOL,
        "withdraw",
        json!({"op":"withdraw","id":hit.note_id,"expected_revision":hit.note_revision}),
    ));
    let (owner, _lock) = open_named(&root, &home, "memory-owner", Script::new(steps)).await;
    let rows = turn(&owner, "Review the changed parser.").await;
    assert_eq!(
        read_recall(&rows, "recheck").matches[0].status,
        ProjectMemoryStatus::SourceChanged
    );
    assert!(output(&rows, "changed-parser").ok);
    let withdrawn = output(&rows, "withdraw");
    assert!(withdrawn.ok, "{withdrawn:?}");
    assert_eq!(withdrawn.metadata["state"], "withdrawn");
    assert_eq!(withdrawn.metadata["memory_id"], id);
    owner.shutdown().await.unwrap();
    assert_eq!(probe(&root, &home, "retired", id).await.matching, 0);
}

#[tokio::test]
async fn memory_autonomy_skips_disabled_unavailable_and_text_only_surfaces() {
    for (enabled, available, limit) in [(false, true, 8), (true, false, 8), (true, true, 3)] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        let home = dir.path().join("sessions");
        seed_project(&root);
        let model = Script::new(repair().into());
        let features = std::collections::BTreeMap::from([(
            "FOCUS_AGENT_MEMORY_AUTONOMY".into(),
            if enabled { "1" } else { "0" }.into(),
        )]);
        let (runtime, _lock) = open_named_with_model_features(
            &root,
            &home,
            "no-offer",
            model.clone(),
            available,
            limit,
            tool_runtime::VerificationSandbox::Host,
            &features,
        )
        .await;
        let rows = turn(&runtime, GOAL).await;
        assert!(output(&rows, "verify-repair").ok);
        assert_eq!(model.offers.load(Ordering::SeqCst), 0);
        assert_eq!(model.decisions.load(Ordering::SeqCst), 3);
        runtime.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn memory_autonomy_stale_source_cannot_be_published_after_a_local_save() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    let home = dir.path().join("sessions");
    let source = seed_project(&root);
    let mut steps = discover();
    steps.push(recall("prior", QUERY));
    steps.extend(repair());
    steps.push(Step::SaveFromOpportunity);
    let model = Script::new(steps);
    let (owner, _lock) = open_named_with_model_features(
        &root,
        &home,
        "memory-publisher",
        model.clone(),
        true,
        12,
        tool_runtime::VerificationSandbox::Host,
        &std::collections::BTreeMap::from([("FOCUS_AGENT_MEMORY_AUTONOMY".into(), "1".into())]),
    )
    .await;
    let saved = turn(&owner, GOAL).await;
    assert!(output(&saved, "save-current").ok);
    write(&source.join("rollup/parse.py"), INITIAL[0].1);
    let mut attempts = discover();
    attempts.push(step(
        PROJECT_MEMORY_TOOL,
        "stale-publish",
        json!({"op":"publish","id":"canonical-order","expected_revision":1}),
    ));
    model.steps.lock().unwrap().extend(attempts);
    let rows = turn(&owner, "Check whether the observation can still be shared.").await;
    assert!(!output(&rows, "stale-publish").ok);
    owner.shutdown().await.unwrap();
    assert_eq!(
        probe(&root, &home, "reader", "canonical-order")
            .await
            .matching,
        0
    );
}

#[tokio::test]
async fn memory_autonomy_projects_only_stale_keyword_pages_and_preserves_the_audit() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    let home = dir.path().join("sessions");
    seed_project(&root);
    let target = publish(&root, &home, true).await.unwrap();
    let stale =
        publish_older_diagnoses(&root, &home, tool_runtime::VerificationSandbox::Host).await;
    let broad = json!({"op":"search","query":QUERY,"limit":MAX_PROJECT_MEMORY_HITS});
    let mut explicit = broad.clone();
    explicit["view"] = json!("full");
    for (session, args, enabled) in [
        ("control", broad.clone(), false),
        ("compact", broad, true),
        ("explicit", explicit, true),
        ("exact", json!({"op":"search","query":stale[0]}), true),
    ] {
        let pages = Arc::new(Mutex::new(Vec::new()));
        let mut steps = discover();
        steps.extend([
            step(PROJECT_MEMORY_TOOL, "inspect-page", args),
            Step::RecordLookup(pages.clone()),
            Step::RecordLookup(pages.clone()),
        ]);
        let mut features = std::collections::BTreeMap::new();
        if enabled {
            features.insert("FOCUS_AGENT_MEMORY_AUTONOMY".into(), "1".into());
        }
        let (runtime, _lock) = open_named_with_model_features(
            &root,
            &home,
            session,
            Script::new(steps),
            true,
            10,
            tool_runtime::VerificationSandbox::Host,
            &features,
        )
        .await;
        let rows = turn(&runtime, "Investigate canonical events.").await;
        runtime.shutdown().await.unwrap();
        let raw = &output(&rows, "inspect-page").model_content;
        let original = read_recall(&rows, "inspect-page");
        assert_eq!(original.view, ProjectMemoryView::Full);
        assert!(original.matches.iter().all(|hit| !hit.evidence.is_empty()));
        let seen = pages.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0], seen[1]);
        if session != "compact" {
            assert_eq!(&seen[0], raw);
            continue;
        }
        let summary: ProjectMemorySearch = serde_json::from_str(&seen[0]).unwrap();
        assert_eq!(summary.view, ProjectMemoryView::Summary);
        assert_eq!(summary.next_cursor, original.next_cursor);
        assert_eq!(summary.page.unwrap().invalidated, MAX_PROJECT_MEMORY_HITS);
        assert_eq!(
            summary.lookahead.unwrap().recommendation.unwrap().memory_id,
            target.id
        );
        assert_eq!(summary.matches.len(), original.matches.len());
        for (hit, full) in summary.matches.iter().zip(&original.matches) {
            assert_eq!(hit.memory_id, full.memory_id);
            assert_eq!(hit.note_revision, full.note_revision);
            assert_eq!(hit.changed_resources, full.changed_resources);
            assert_eq!(hit.status, ProjectMemoryStatus::SourceChanged);
            assert_eq!(hit.evidence_count, Some(full.evidence.len()));
            assert!(hit.evidence.is_empty());
        }
        eprintln!(
            "stale project memory page bytes: {} -> {}",
            raw.len(),
            seen[0].len()
        );
        assert!(seen[0].len() < raw.len());
    }
}

#[tokio::test]
async fn explicit_project_memory_request_finds_and_uses_evidence_after_a_stale_first_page() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("sessions");
    let root = dir.path().join("project");
    seed_project(&root);
    let target = publish(&root, &home, true).await.unwrap();
    let stale_ids =
        publish_older_diagnoses(&root, &home, tool_runtime::VerificationSandbox::Host).await;
    let (off, _lock) = open_named_with_model(
        &root,
        &home,
        "memory-off",
        Script::new(vec![Step::AssertNoDiscoveryHint]),
        false,
        32,
        tool_runtime::VerificationSandbox::Host,
    )
    .await;
    turn(&off, RECALL_GOAL).await;
    off.shutdown().await.unwrap();

    let model = Script::new(vec![
        Step::FindRequestedMemory,
        step(
            PROJECT_MEMORY_TOOL,
            "stale-first-page",
            json!({
                "op":"search","query":QUERY,"limit":agent_contracts::MAX_PROJECT_MEMORY_HITS,
            }),
        ),
        Step::ChooseRepairFromLookahead,
    ]);
    let (runtime, _lock) = open_named(&root, &home, "paged-repair", model.clone()).await;
    let rows = turn(&runtime, RECALL_GOAL).await;
    let loaded = output(&rows, "find-and-load");
    assert!(loaded.ok, "{loaded:?}");
    assert_eq!(loaded.metadata["tool"], PROJECT_MEMORY_TOOL);
    assert_eq!(count(&rows, "capability.manage"), 1);
    assert_eq!(count(&rows, PROJECT_MEMORY_TOOL), 1);
    let first = read_recall(&rows, "stale-first-page");
    assert_eq!(
        first
            .matches
            .iter()
            .map(|row| row.memory_id)
            .collect::<Vec<_>>(),
        stale_ids.into_iter().rev().collect::<Vec<_>>(),
    );
    assert_eq!(first.matching, 5);
    assert_eq!(
        first
            .lookahead
            .as_ref()
            .unwrap()
            .recommendation
            .as_ref()
            .unwrap()
            .memory_id,
        target.id
    );
    let next = probe_page(
        &root,
        &home,
        "ordered-continuation",
        ProjectMemoryQuery {
            query: QUERY.into(),
            cursor: first.next_cursor,
            limit: MAX_PROJECT_MEMORY_HITS,
            view: ProjectMemoryView::Full,
        },
    )
    .await;
    assert_eq!(next.matching, first.matching);
    assert_eq!(next.matches.len(), 1);
    assert_eq!(next.matches[0].memory_id, target.id);
    // The just-completed repair changed these sources. The raw cursor
    // still reaches the same publication, with fresh validity.
    assert_eq!(next.matches[0].status, ProjectMemoryStatus::SourceChanged);
    assert!(!next.truncated);
    assert_eq!(next.next_cursor, None);
    verify_implementation(&root, &runtime, &rows).await;
    let counts = work_counts(&rows, &model);
    assert_eq!(
        counts,
        WorkCounts {
            file_reads: 0,
            verify_requests: 1,
            verify_executions: 1,
            decisions: 5,
        }
    );
    eprintln!(
        "stale project memory page with a usable lookahead followed by verified repair: {counts:?}"
    );
    runtime.shutdown().await.unwrap();

    let narrow = probe_page(
        &root,
        &home,
        "bounded-lookahead",
        ProjectMemoryQuery {
            query: QUERY.into(),
            cursor: None,
            limit: 1,
            view: ProjectMemoryView::Summary,
        },
    )
    .await;
    let scan = narrow.lookahead.unwrap();
    assert_eq!(scan.reviewed, 1);
    assert!(
        scan.recommendation.is_none(),
        "the usable result is outside both bounded pages"
    );
    let next = narrow.suggested_next_call.unwrap();
    assert!(
        matches!(next.arguments, ProjectMemoryRequest::Search(q) if q.query == QUERY && q.cursor == narrow.next_cursor)
    );
}

#[tokio::test]
async fn ordinary_task_can_discover_prior_fixes_with_a_catalog_query() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("project");
    let home = directory.path().join("sessions");
    seed_project(&root);
    let (runtime, _lock) = open_named(
        &root,
        &home,
        "natural-discovery",
        Script::new(vec![Step::FindPriorFixes]),
    )
    .await;
    let rows = turn(&runtime, "修好报表重复计数，保留原有测试。").await;
    let output = output(&rows, "find-and-load");
    assert!(output.ok, "{output:?}");
    assert_eq!(output.metadata["tool"], PROJECT_MEMORY_TOOL);
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_wire_bounded_page_resumes_at_the_first_unreported_match() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("sessions");
    let root = dir.path().join("project");
    seed_project(&root);
    let publisher = NamedSession::open(&root.join("workspace"), &home, "dense-fixture")
        .await
        .unwrap()
        .plan(false)
        .await
        .unwrap()
        .open_workspace()
        .await
        .unwrap();
    let mut ordered = Vec::new();
    for _ in 0..MAX_PROJECT_MEMORY_HITS {
        // Large, admissible rows exercise the tool response cap without
        // coupling the regression to which evidence paths happen to change.
        let evidence = (0..MAX_TASK_NOTE_SOURCES)
            .map(|index| TaskNoteEvidence {
                run_id: RunId::new(),
                turn_id: TurnId::new(),
                call_id: format!("read-{index}"),
                tool: "fs.read".into(),
                ok: true,
                failure: None,
                summary: "诊断".repeat(200),
                output_digest: ContentDigest::sha256_bytes(b"dense evidence"),
                artifact_ref: None,
                resources: Vec::new(),
                absent_path: None,
                observed_body: None,
                verification: None,
            })
            .collect();
        let id = publisher
            .publish_project_note(TaskNote {
                task_id: TaskId::new(),
                id: NOTE.into(),
                revision: 1,
                kind: TaskNoteKind::Finding,
                text: QUERY.into(),
                directive_revision: 0,
                evidence,
                basis: None,
            })
            .await
            .unwrap();
        ordered.push(id);
    }
    ordered.reverse();
    let mut cursor: Option<String> = None;
    let mut observed = Vec::new();
    for page_index in 0..MAX_PROJECT_MEMORY_HITS {
        let mut script = discover();
        let mut args = json!({"op":"search","query":QUERY,"limit":MAX_PROJECT_MEMORY_HITS});
        if let Some(cursor) = cursor.take() {
            args["cursor"] = json!(cursor);
        }
        script.push(step(PROJECT_MEMORY_TOOL, "dense-page", args));
        let (runtime, _lock) = open_named(
            &root,
            &home,
            &format!("dense-page-{page_index}"),
            Script::new(script),
        )
        .await;
        let rows = turn(&runtime, "Inspect the published findings.").await;
        let page = read_recall(&rows, "dense-page");
        assert!(!page.matches.is_empty());
        assert_eq!(page.matching, ordered.len());
        if page_index == 0 {
            assert!(page.matches.len() < MAX_PROJECT_MEMORY_HITS && page.truncated);
        }
        observed.extend(page.matches.into_iter().map(|hit| hit.memory_id));
        cursor = page.next_cursor;
        runtime.shutdown().await.unwrap();
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(observed, ordered);
    assert!(cursor.is_none());
}

#[tokio::test]
async fn project_memory_keeps_task_scope_and_rechecks_observed_absence() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("project");
    let home = directory.path().join("sessions");
    let source = seed_project(&root);
    let test_file = "tests/test_agent.py";
    std::fs::remove_file(source.join(test_file)).unwrap();
    let mut script = discover();
    script.extend([
        step("capability.manage", "load-notes", json!({"op":"find_load","query":"task.notes"})),
        step("fs.read", "parser", json!({"path":"rollup/parse.py","start_line":4,"end_line":5})),
        step("fs.read", "missing", json!({"path":test_file})),
        step("task.notes","save-requirement",json!({
            "op":"put","id":"aggregate","expected_revision":0,"kind":"finding",
            "text":"This task needs a per-service aggregate.","evidence_call_ids":["parser"]
        })),
        step("task.notes","save-absence",json!({
            "op":"put","id":"absence","expected_revision":0,"kind":"failure","scope":"sources",
            "text":"The parser exists and the agent test is absent.","evidence_call_ids":["parser","missing"]
        })),
        step("fs.write", "write-test", json!({"path":test_file,"content":"# now present\n"})),
        step("task.notes", "inspect-changed", json!({"op":"list","id":"absence"})),
    ]);
    let model = Script::new(script);
    let (owner, _lock) = open_named(&root, &home, "note-owner", model.clone()).await;
    let initial = turn(
        &owner,
        "Use a per-service aggregate and record the missing test before creating it.",
    )
    .await;
    assert!(output(&initial, "save-absence").ok);
    let changed: Value =
        serde_json::from_str(&output(&initial, "inspect-changed").model_content).unwrap();
    assert_eq!(changed["notes"][0]["validity"], "source_changed");
    assert_eq!(changed["notes"][0]["changed_resources"], json!([test_file]));
    assert_eq!(changed["notes"][0]["coverage"]["confirmed"], 1);
    assert_eq!(changed["notes"][0]["coverage"]["changed"], 1);
    model.steps.lock().unwrap().extend(discover());
    model.steps.lock().unwrap().extend([
        step(
            PROJECT_MEMORY_TOOL,
            "publish-requirement",
            json!({"op":"publish","id":"aggregate","expected_revision":1}),
        ),
        step(
            PROJECT_MEMORY_TOOL,
            "publish-absence",
            json!({"op":"publish","id":"absence","expected_revision":1}),
        ),
    ]);
    let revised = turn(
        &owner,
        "Replace per-service output with per-region output. Share the observed history.",
    )
    .await;
    for id in ["publish-requirement", "publish-absence"] {
        assert!(output(&revised, id).ok, "{:?}", output(&revised, id));
    }
    let lookup = |id| output(&revised, id).metadata["memory_id"].as_str().unwrap();
    let requirement = probe(
        &root,
        &home,
        "requirement-reader",
        lookup("publish-requirement"),
    )
    .await;
    let hit = &requirement.matches[0];
    assert_eq!(hit.status, ProjectMemoryStatus::SourcesUnchanged);
    assert_eq!(hit.applicability, TaskNoteApplicability::InstructionChanged);
    assert!(hit.source_basis.as_ref().unwrap().directive_id.is_some());
    assert!(
        hit.source_basis
            .as_ref()
            .unwrap()
            .directive_digest
            .is_some()
    );
    assert!(hit.publisher_directive_revision.unwrap() > hit.source_directive_revision);

    let absence = probe(&root, &home, "absence-reader", lookup("publish-absence")).await;
    let hit = &absence.matches[0];
    assert_eq!(hit.status, ProjectMemoryStatus::SourceChanged);
    assert_eq!(hit.applicability, TaskNoteApplicability::SourceBound);
    assert_eq!(hit.changed_resources, [test_file]);
    assert_eq!(hit.evidence[1].absent_path.as_deref(), Some(test_file));
    let window = hit.evidence[0].observed_body.as_ref().unwrap();
    assert_eq!((window.start_line, window.end_line), (Some(4), Some(5)));
    assert!(!window.covers_file);
    let summary = probe_page(
        &root,
        &home,
        "summary-reader",
        ProjectMemoryQuery {
            query: lookup("publish-absence").into(),
            limit: 1,
            cursor: None,
            view: ProjectMemoryView::Summary,
        },
    )
    .await;
    assert_eq!(summary.matches[0].note_revision, hit.note_revision);
    assert_eq!(summary.matches[0].evidence_count, Some(2));
    assert!(summary.matches[0].evidence.is_empty());

    model.steps.lock().unwrap().extend(discover());
    model.steps.lock().unwrap().extend([
        step(
            PROJECT_MEMORY_TOOL,
            "withdraw-requirement",
            json!({"op":"withdraw","id":"aggregate","expected_revision":1}),
        ),
        step(
            PROJECT_MEMORY_TOOL,
            "republish-withdrawn",
            json!({"op":"publish","id":"aggregate","expected_revision":1}),
        ),
    ]);
    let withdrawn = turn(
        &owner,
        "Withdraw the outdated aggregate note by its published revision.",
    )
    .await;
    let receipt = output(&withdrawn, "withdraw-requirement");
    assert!(receipt.ok, "{receipt:?}");
    assert_eq!(receipt.metadata["state"], "withdrawn");
    assert_eq!(receipt.metadata["memory_id"], lookup("publish-requirement"));
    assert!(!output(&withdrawn, "republish-withdrawn").ok);
    owner.shutdown().await.unwrap();
    let retired = probe(
        &root,
        &home,
        "retired-reader",
        lookup("publish-requirement"),
    )
    .await;
    assert_eq!(retired.matching, 0);
}

#[tokio::test]
async fn project_memory_query_does_not_grant_publish_or_withdraw() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("project");
    let home = directory.path().join("sessions");
    let source = seed_project(&root);
    let published = publish(&root, &home, true).await.unwrap();
    let session = NamedSession::open(&source, &home, "read-only")
        .await
        .unwrap();
    let _lock = session.acquire().unwrap();
    let plan = session.plan(false).await.unwrap();
    let setup = setup_in_workspace(
        &root,
        plan.open_workspace().await.unwrap(),
        true,
        tool_runtime::VerificationSandbox::Host,
    )
    .await;
    assert!(setup.gate.revoke("publish-project-findings").await);
    setup
        .gate
        .grant(StandingGrant {
            id: "other-project".into(),
            risk: ToolRisk::WorkspaceWrite,
            target: GrantTarget {
                project_memory: Some(ContentDigest::sha256_bytes(b"unrelated project")),
                ..Default::default()
            },
            constraint: Default::default(),
            expires_at_ms: u64::MAX,
        })
        .await
        .unwrap();
    let mut script = discover();
    script.extend([
        recall("saved-finding", &published.id.to_string()),
        step(
            PROJECT_MEMORY_TOOL,
            "withdraw-malformed",
            json!({"op":"withdraw","id":published.id}),
        ),
        step(
            "capability.manage",
            "load-notes",
            json!({"op":"find_load","query":"task.notes"}),
        ),
        step("fs.read", "parser", json!({"path":"rollup/parse.py"})),
        step(
            "task.notes",
            "save-private",
            json!({
                "op":"put","id":"private","expected_revision":0,"kind":"finding",
                "text":"Private idea unique to this task.","evidence_call_ids":["parser"]
            }),
        ),
        step(
            PROJECT_MEMORY_TOOL,
            "publish-denied",
            json!({"op":"publish","id":"private","expected_revision":1}),
        ),
        step(
            PROJECT_MEMORY_TOOL,
            "withdraw-denied",
            json!({"op":"withdraw","id":"private","expected_revision":1}),
        ),
    ]);
    let runtime = open_with_model(&setup, Script::new(script), 32).await;
    session
        .boot(&runtime.instance, &setup.workspace, plan.checkpoint)
        .await
        .unwrap();
    let events = turn(
        &runtime,
        "Read an existing project finding and attempt to publish and withdraw a private note.",
    )
    .await;
    assert_eq!(
        read_recall(&events, "saved-finding").matches[0].memory_id,
        published.id
    );
    assert!(output(&events, "save-private").ok);
    let malformed = output(&events, "withdraw-malformed");
    assert!(!malformed.ok && malformed.model_content.contains("expected_revision"));
    assert_ne!(
        malformed.failure_class(),
        Some(ToolFailureClass::ApprovalDenied)
    );
    for call_id in ["publish-denied", "withdraw-denied"] {
        let reply = output(&events, call_id);
        assert!(!reply.ok);
        assert_eq!(
            reply.failure_class(),
            Some(ToolFailureClass::ApprovalDenied)
        );
    }
    assert_eq!(
        runtime
            .workspace
            .search_project_notes("Private idea unique".into(), 4)
            .await
            .unwrap()
            .matching,
        0
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn project_memory_cancellation_keeps_status_live_while_a_catalog_is_staged() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("project");
    let home = directory.path().join("sessions");
    seed_project(&root);
    let mut script = discover();
    script.extend([
        step(
            "capability.manage",
            "load-notes",
            json!({"op":"find_load","query":"task.notes"}),
        ),
        step("fs.read", "parser", json!({"path":"rollup/parse.py"})),
        step(
            "task.notes",
            "save",
            json!({
                "op":"put","id":"staged-note","expected_revision":0,"kind":"finding",
                "text":"cancelled staging fixture","evidence_call_ids":["parser"]
            }),
        ),
        step(
            PROJECT_MEMORY_TOOL,
            "publish",
            json!({"op":"publish","id":"staged-note","expected_revision":1}),
        ),
    ]);
    let (runtime, _lock) = open_named(&root, &home, "cancel-owner", Script::new(script)).await;
    let stage = runtime
        .workspace
        .state_dir()
        .parent()
        .unwrap()
        .join(".project-memory-v1/catalog.stage");
    runtime
        .workspace
        .arm_storage_faults(Some(agent_workspace::StorageFaultPlan {
            project_memory_prepare_delay: Some(Duration::from_secs(10)),
            ..Default::default()
        }));
    runtime
        .handle()
        .user_message("Save and publish one observed finding.".into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(8), async {
        while !stage.is_file() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let snapshot = tokio::time::timeout(Duration::from_secs(2), runtime.handle().status_snapshot())
        .await
        .unwrap()
        .unwrap();
    assert!(snapshot.active_turn_id.is_some());
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(2), runtime.handle().cancel_turn())
            .await
            .unwrap()
            .unwrap(),
        TurnCancelAck::Cancelled { .. }
    ));
    tokio::time::timeout(Duration::from_secs(8), async {
        while stage.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        runtime
            .workspace
            .search_project_notes("cancelled staging fixture".into(), 2)
            .await
            .unwrap()
            .matching,
        0
    );
    runtime.shutdown().await.unwrap();
}

const RUNTIME_CRASH_ROOT: &str = "TB268_PROJECT_MEMORY_RUNTIME_CRASH_FIXTURE";

async fn revision_owner(
    root: &Path,
    home: &Path,
    steps: Vec<Step>,
) -> (ComposedRuntime, agent_workspace::ExclusiveFileLock) {
    let session = NamedSession::open(&root.join("workspace"), home, "revision-owner")
        .await
        .unwrap();
    let lock = session.acquire().unwrap();
    let plan = session.plan(false).await.unwrap();
    let workspace = plan
        .open_workspace()
        .await
        .unwrap()
        .with_project_revision_history(true)
        .with_project_revision(true);
    let setup = setup_in_workspace(
        root,
        workspace,
        true,
        tool_runtime::VerificationSandbox::Host,
    )
    .await;
    let runtime = open_with_model(&setup, Script::new(steps), 32).await;
    session
        .boot(&runtime.instance, &setup.workspace, plan.checkpoint)
        .await
        .unwrap();
    (runtime, lock)
}

async fn seed_revision(root: &Path, home: &Path) -> String {
    seed_project(root);
    let mut steps = discover();
    steps.extend([
        step(
            "capability.manage",
            "load-notes",
            json!({"op":"find_load","query":"task.notes"}),
        ),
        step("fs.read", "parser", json!({"path":"rollup/parse.py"})),
        step(
            "task.notes",
            "save",
            json!({
                "op":"put","id":"parser","expected_revision":0,"kind":"finding","scope":"sources",
                "text":"original finding","evidence_paths":["rollup/parse.py"]
            }),
        ),
        step(
            PROJECT_MEMORY_TOOL,
            "seed",
            json!({"op":"publish","id":"parser","expected_revision":1}),
        ),
    ]);
    let (runtime, _lock) = revision_owner(root, home, steps).await;
    let rows = turn(&runtime, "Publish a finding.").await;
    let seed = output(&rows, "seed");
    assert!(seed.ok, "{seed:?}");
    let id = seed.metadata["memory_id"].as_str().unwrap().to_owned();
    runtime.shutdown().await.unwrap();
    id
}

fn revision_args() -> Value {
    json!({"op":"revise","id":"parser","text":"revised finding","evidence_paths":["rollup/parse.py"]})
}

const REVISION_CRASH_ROOT: &str = "FOCUS_PROJECT_REVISION_CRASH_FIXTURE";

#[tokio::test]
#[ignore = "child fixture for an interrupted revision"]
async fn project_memory_revision_crash_child() {
    let dir = PathBuf::from(std::env::var_os(REVISION_CRASH_ROOT).unwrap());
    let mut steps = discover();
    steps.extend([
        recall("prior", "original finding"),
        step("fs.read", "new-read", json!({"path":"rollup/parse.py"})),
        step(PROJECT_MEMORY_TOOL, "revise", revision_args()),
    ]);
    let (runtime, _lock) = revision_owner(&dir.join("project"), &dir.join("sessions"), steps).await;
    let rows = turn(&runtime, "Revise the parser finding.").await;
    panic!(
        "revision did not reach commit: {:?}",
        output(&rows, "revise")
    );
}

#[tokio::test]
async fn project_memory_revision_recovers_both_views_without_replaying_the_write() {
    for (point, expected) in [
        ("effect-after-prepare", 1),
        ("effect-applied-before-ack", 2),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        let home = dir.path().join("sessions");
        let id = seed_revision(&root, &home).await;
        let child = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "project_memory::project_memory_revision_crash_child",
                "--nocapture",
            ])
            .env(REVISION_CRASH_ROOT, dir.path())
            .env("FOCUS_AGENT_FAILPOINTS", point)
            .kill_on_drop(true)
            .output();
        let crash = tokio::time::timeout(Duration::from_secs(80), child)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            crash.status.code(),
            Some(9),
            "{}",
            String::from_utf8_lossy(&crash.stderr)
        );
        assert!(String::from_utf8_lossy(&crash.stderr).contains(point));
        if expected == 2 {
            // A sibling makes the last catalog receipt belong to another operation.
            publish(&root, &home, true).await.unwrap();
        }
        for _ in 0..2 {
            let steps = vec![
                step(
                    "capability.manage",
                    "load-list",
                    json!({"op":"load","name":"task.notes"}),
                ),
                step("task.notes", "list", json!({"op":"list","id":"parser"})),
            ];
            let (runtime, _lock) = revision_owner(&root, &home, steps).await;
            let rows = turn(&runtime, "Inspect the parser finding.").await;
            let result = output(&rows, "list");
            let local: Value = serde_json::from_str(&result.model_content).unwrap();
            let note = &local["notes"][0]["note"];
            let shared = runtime
                .workspace
                .search_project_notes(id.clone(), 1)
                .await
                .unwrap();
            assert_eq!(shared.matching, 1);
            assert_eq!(shared.matches[0].note.revision, expected);
            assert_eq!(note["revision"], expected, "{point}: {local}");
            assert_eq!(note["text"], shared.matches[0].note.text);
            runtime.shutdown().await.unwrap();
        }
    }
}

#[tokio::test]
async fn project_memory_revision_rejects_unseen_bases_and_stale_requests() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    let home = dir.path().join("sessions");
    let id = seed_revision(&root, &home).await;
    let mut steps = discover();
    let mut batch = call(
        PROJECT_MEMORY_TOOL,
        "lookup",
        json!({"op":"search","query":id}),
    );
    batch.extend(call(PROJECT_MEMORY_TOOL, "unseen", revision_args()));
    let mut stale = revision_args();
    stale["expected_revision"] = json!(2);
    steps.extend([
        step("fs.read", "parser-now", json!({"path":"rollup/parse.py"})),
        Step::Calls(batch),
        step(PROJECT_MEMORY_TOOL, "stale", stale),
        step(PROJECT_MEMORY_TOOL, "accepted", revision_args()),
    ]);
    let (runtime, _lock) = revision_owner(&root, &home, steps).await;
    let rows = turn(&runtime, "Revise the finding.").await;
    assert!(output(&rows, "lookup").ok);
    assert!(!output(&rows, "unseen").ok);
    assert!(!output(&rows, "stale").ok);
    let accepted = output(&rows, "accepted");
    assert!(accepted.ok, "{accepted:?}");
    assert_eq!(accepted.metadata["memory_id"], id);
    assert_eq!(accepted.metadata["note_revision"], 2);
    assert_eq!(accepted.metadata["replaces_revision"], 1);
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
#[ignore = "child fixture for the normal Core commit and recovery path"]
async fn project_memory_runtime_crash_child() {
    let directory = PathBuf::from(std::env::var_os(RUNTIME_CRASH_ROOT).unwrap());
    let mut script = discover();
    script.extend([
        step(
            "capability.manage",
            "load-notes",
            json!({"op":"find_load","query":"task.notes"}),
        ),
        step("fs.read", "parser", json!({"path":"rollup/parse.py"})),
        step(
            "task.notes",
            "save",
            json!({
                "op":"put","id":"interrupted","expected_revision":0,"kind":"finding",
                "text":"Interrupted publication fixture","evidence_call_ids":["parser"]
            }),
        ),
        step(
            PROJECT_MEMORY_TOOL,
            "crash-write",
            json!({"op":"publish","id":"interrupted","expected_revision":1}),
        ),
    ]);
    let (runtime, _lock) = open_named(
        &directory.join("project"),
        &directory.join("sessions"),
        "crash-owner",
        Script::new(script),
    )
    .await;
    turn(&runtime, "Record a project finding and publish it.").await;
    panic!("the Core commit did not reach the armed crash point");
}

#[tokio::test]
async fn project_memory_core_recovery_settles_the_original_operation_without_replay() {
    for point in ["effect-after-prepare", "effect-applied-before-ack"] {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("project");
        let home = directory.path().join("sessions");
        let source = seed_project(&root);
        let child = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "project_memory::project_memory_runtime_crash_child",
                "--nocapture",
            ])
            .env(RUNTIME_CRASH_ROOT, directory.path())
            .env("FOCUS_AGENT_FAILPOINTS", point)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let output = tokio::time::timeout(Duration::from_secs(80), child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(9),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stderr).contains(point));

        let before = NamedSession::inspect(&source, &home, "crash-owner")
            .await
            .unwrap();
        let identity = {
            let (wal, _) = agent_storage::FileOperationJournal::open(
                before.state_dir().join("authority/operations.jsonl"),
            )
            .unwrap();
            wal.recover()
                .unwrap()
                .operations
                .into_iter()
                .find(|snapshot| snapshot.identity.call_id == "crash-write")
                .unwrap()
                .identity
        };
        let applied = point == "effect-applied-before-ack";
        if applied {
            // A sibling advances the catalog after the crash, preserving the
            // original unacknowledged write in its sealed receipt.
            publish(&root, &home, true).await.unwrap();
        }
        let (runtime, _lock) = open_named(&root, &home, "crash-owner", Script::new(vec![])).await;
        assert!(!matches!(
            runtime
                .handle()
                .status_snapshot()
                .await
                .unwrap()
                .authority_recovery,
            AuthorityRecoveryStatus::RecoveryRequired { .. }
        ));
        let result = runtime
            .handle()
            .query_operation(identity.operation_id)
            .await
            .unwrap();
        let OperationQueryResult::Found { snapshot } = result else {
            panic!("missing recovered operation: {result:?}");
        };
        assert_eq!(snapshot.identity, identity);
        match snapshot.state {
            OperationState::Terminal {
                terminal:
                    OperationTerminal::Applied {
                        durability: EffectDurability::Durable,
                        ..
                    },
                ..
            } => assert!(applied),
            OperationState::Terminal {
                terminal: OperationTerminal::NotApplied { .. },
                ..
            } => assert!(!applied),
            other => panic!("unsettled original project operation: {other:?}"),
        }
        assert_eq!(
            runtime
                .workspace
                .search_project_notes("Interrupted publication fixture".into(), 2)
                .await
                .unwrap()
                .matching,
            usize::from(applied)
        );
        runtime.shutdown().await.unwrap();
    }
}
