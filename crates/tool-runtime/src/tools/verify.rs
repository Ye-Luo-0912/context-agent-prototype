//! `verify.run` — execute one host-registered verification recipe.

use std::sync::Arc;

use agent_contracts::{
    AgentError, AgentResult, CancellationToken, HostToolPolicy, RunId, ToolExecutionFacts,
    ToolOutcome, ToolRisk, ToolSemanticRole, ToolSpec, VerificationSourceScope,
};
use agent_workspace::Workspace;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::verification::{VERIFICATION_BASELINE_ENV, VERIFICATION_CASES_ENV};
use crate::{VERIFY_RUN_TOOL_NAME, VerificationRecipes};

use super::Tool;
use super::process::{ProcessArgs, ProcessInvocation, ProcessRunTool};

const MAX_CASES: usize = 12;
const MAX_CASE_BYTES: usize = 8 * 1024;

fn cases_schema() -> Value {
    json!({
        "type": "array", "minItems": 1, "maxItems": MAX_CASES,
        "description": "Cases for a recipe that accepts them. Supply objects directly.",
        "items": {
            "type": "object", "additionalProperties": false,
            "required": ["module", "export", "args", "mode"],
            "properties": {
                "module": {"type": "string", "minLength": 1, "maxLength": 256,
                           "description": "Module path relative to the project root."},
                "export": {"type": "string", "minLength": 1, "maxLength": 96},
                "args": {"type": "array", "maxItems": 12, "items": {},
                         "description": "Positional arguments. Put an array-valued argument inside this array."},
                "mode": {"type": "string", "enum": ["preserve", "change", "observe"],
                         "description": "preserve measures before and after; change asserts expected; observe displays both."},
                "expected": {"description": "For change, derive the exact value from the user requirement independently of the implementation. For literal fields vary one input and check its exact position and unchanged surroundings at the consumer."},
                "basis": {"type":"string","maxLength":200,"description":"Optional reason from the directive for this proposed expectation."},
                "reconsiders": {"type":"string","description":"For preserve only: prior proposed expectation digest to reassess on this exact input against the original."},
                "literal": {"type": "array", "minItems": 1, "maxItems": 8, "items": {},
                            "description": "Optional path of indexes or keys to verbatim text within args for change."}
            }
        }
    })
}

fn encode_cases(
    recipe: &crate::VerificationRecipe,
    cases: Option<&Value>,
) -> AgentResult<Option<String>> {
    if !recipe.accepts_cases {
        return if cases.is_none() {
            Ok(None)
        } else {
            Err(AgentError::InvalidRequest(
                "this recipe does not accept cases".into(),
            ))
        };
    }
    let Some(cases) = cases else {
        return Ok(Some("[]".into()));
    };
    if !cases.as_array().is_some_and(|rows| {
        (1..=MAX_CASES).contains(&rows.len()) && rows.iter().all(Value::is_object)
    }) {
        return Err(AgentError::InvalidRequest(format!(
            "cases must be an array of 1–{MAX_CASES} objects"
        )));
    }
    let data = cases.to_string();
    if data.len() > MAX_CASE_BYTES {
        return Err(AgentError::InvalidRequest(format!(
            "cases are limited to {MAX_CASE_BYTES} JSON bytes"
        )));
    }
    Ok(Some(data))
}

fn measured_cases(
    cases: &[Value],
    content: &str,
    nonce: &str,
    code: i32,
) -> Option<Vec<agent_contracts::ComparisonCase>> {
    use agent_contracts::{ComparisonCase, ComparisonOutcome, ContentDigest};
    let prefix = format!("CASE RECEIPT {nonce} ");
    let mut records = content
        .lines()
        .filter_map(|line| line.strip_prefix(&prefix));
    let record = records.next()?;
    if records.next().is_some() || record.len() != cases.len() {
        return None;
    }
    let prefix = format!("CASE VALUES {nonce} ");
    let mut values = content.lines().filter_map(|l| l.strip_prefix(&prefix));
    let digests = values.next()?.split_ascii_whitespace().collect::<Vec<_>>();
    if values.next().is_some() || digests.len() != cases.len() {
        return None;
    }
    let hash = |mut value: Value| {
        value.sort_all_objects();
        ContentDigest::sha256_bytes(value.to_string().as_bytes())
    };
    let mut measured = Vec::with_capacity(cases.len());
    for ((row, byte), value) in cases.iter().zip(record.bytes()).zip(digests) {
        let outcome = match byte {
            b'P' => ComparisonOutcome::Passed,
            b'F' => ComparisonOutcome::Failed,
            b'I' => ComparisonOutcome::InvalidOriginal,
            b'O' => ComparisonOutcome::Observed,
            _ => return None,
        };
        let case = ComparisonCase {
            input: hash(json!([row["module"], row["export"], row["args"]])),
            target: format!("{}/{}", row["module"].as_str()?, row["export"].as_str()?),
            mode: row["mode"].as_str()?.to_string(),
            observed: if value == "-" {
                None
            } else {
                Some(value.parse().ok()?)
            },
            expected: row
                .get("expected")
                .filter(|_| row["mode"] == "change")
                .cloned()
                .map(hash),
            basis: row.get("basis").and_then(Value::as_str).map(str::to_owned),
            reconsiders: match row.get("reconsiders") {
                Some(v) => Some(v.as_str()?.parse().ok()?),
                None => None,
            },
            outcome,
        };
        if !case.is_valid() {
            return None;
        }
        measured.push(case);
    }
    let expected_code = if measured
        .iter()
        .all(|r| r.outcome == ComparisonOutcome::Observed)
    {
        2
    } else if measured.iter().any(|r| {
        matches!(
            r.outcome,
            ComparisonOutcome::Failed | ComparisonOutcome::InvalidOriginal
        )
    }) {
        1
    } else {
        0
    };
    (expected_code == code).then_some(measured)
}

pub(super) fn observed_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |value| {
            u64::try_from(value.as_millis()).unwrap_or(u64::MAX)
        })
}

pub(crate) struct VerificationRunTool {
    recipes: Arc<VerificationRecipes>,
    authority_policy: HostToolPolicy,
    process: ProcessRunTool,
    workspace: Workspace,
}

impl VerificationRunTool {
    pub(crate) fn new(
        workspace: Workspace,
        recipes: Arc<VerificationRecipes>,
        host_death_watchdog: bool,
    ) -> Option<Self> {
        let authority_policy = recipes.host_policy()?;
        Some(Self {
            recipes,
            authority_policy,
            process: ProcessRunTool::new(workspace.clone())
                .with_host_death_watchdog(host_death_watchdog),
            workspace,
        })
    }

    fn case_recipes(&self) -> Vec<&str> {
        self.recipes
            .as_slice()
            .iter()
            .filter(|recipe| recipe.accepts_cases)
            .map(|recipe| recipe.id.as_str())
            .collect()
    }
}

#[derive(Deserialize)]
struct VerifyArgs {
    recipe_id: String,
}

/// The compact tool surface can shorten the tool's top-level catalog.
/// Keep the choice understandable at its enum, with a bounded fallback.
fn recipe_selector_help(recipes: &[crate::VerificationRecipe]) -> String {
    const BASE: &str = "Choose a recipe for the current user requirement. Available checks do not add requirements.";
    if recipes.len() <= 1 {
        return "Exact host-registered recipe id; pass it here, never to capability.manage".into();
    }
    let mut help = BASE.to_owned();
    for recipe in recipes {
        if help.len() + recipe.id.len() + recipe.description.len() + 4 > 384 {
            return format!(
                "{BASE} Inspect verify.run with capability.manage for each recipe's purpose."
            );
        }
        help.push_str(" [");
        help.push_str(&recipe.id);
        help.push_str("] ");
        help.push_str(&recipe.description);
    }
    help
}

#[async_trait]
impl Tool for VerificationRunTool {
    fn spec(&self) -> ToolSpec {
        let ids: Vec<&str> = self
            .recipes
            .as_slice()
            .iter()
            .map(|recipe| recipe.id.as_str())
            .collect();
        let catalog = self
            .recipes
            .as_slice()
            .iter()
            .map(|recipe| {
                let class = match recipe.reuse {
                    agent_contracts::VerificationReuse::ExactCurrentWorld => "exact current-world",
                    agent_contracts::VerificationReuse::TaskScoped => "task-scoped",
                    agent_contracts::VerificationReuse::None => "plain",
                };
                let coverage = recipe.coverage().label();
                let mut description = match recipe.coverage_domain.as_deref() {
                    Some(domain) => format!(
                        "{}: {} [{class}, domain={domain}] ({coverage})",
                        recipe.id, recipe.description
                    ),
                    None => format!(
                        "{}: {} [{class}] ({coverage})",
                        recipe.id, recipe.description
                    ),
                };
                if recipe.accepts_cases {
                    description.push_str(" [accepts cases]");
                }
                description
            })
            .collect::<Vec<_>>()
            .join("; ");
        let mut schema = json!({
            "type": "object",
            "required": ["recipe_id"],
            "additionalProperties": false,
            "properties": {
                "recipe_id": {
                    "type": "string",
                    "enum": ids,
                    "description": recipe_selector_help(self.recipes.as_slice())
                }
            }
        });
        let case_recipes = self.case_recipes();
        let accepts_cases = !case_recipes.is_empty();
        if accepts_cases {
            let mut schema_for_cases = cases_schema();
            schema_for_cases["description"] = json!(format!(
                "Supply concrete case objects with recipe_id {}. Omit cases when running a project's normal suite.",
                case_recipes.join(" or ")
            ));
            schema["properties"]["cases"] = schema_for_cases;
        }
        let selection = if accepts_cases {
            "choose a recipe_id and optional cases where supported."
        } else {
            "choose only a recipe_id."
        };
        ToolSpec {
            name: VERIFY_RUN_TOOL_NAME.into(),
            description: format!(
                "Run one trusted project verification recipe. The host owns argv, cwd and environment; {selection} Recipe ids are values for verify.run, not tool names and never need capability.manage load. Successful current-world PASS may be reused without another process. Only an exact current-world recipe can satisfy an acceptance criterion that declares its coverage domain; a task-scoped run never mints an acceptance receipt. Recipes: {catalog}"
            ),
            input_schema: schema,
            risk: ToolRisk::ProcessExecution,
            output_budget: None,
            roles: vec![ToolSemanticRole::Verify],
        }
    }

    async fn execute(
        &self,
        run_id: RunId,
        call_id: &str,
        arguments: Value,
        effect_context: Option<agent_contracts::OperationEffectContext>,
        cancel: CancellationToken,
    ) -> AgentResult<ToolOutcome> {
        let args: VerifyArgs = serde_json::from_value(arguments.clone())
            .map_err(|error| AgentError::InvalidRequest(format!("verify.run args: {error}")))?;
        let recipe = self.recipes.get(args.recipe_id.trim()).ok_or_else(|| {
            AgentError::InvalidRequest(format!(
                "unknown verification recipe '{}'",
                args.recipe_id.trim()
            ))
        })?;
        let mut process_args = ProcessArgs::from(recipe);
        if arguments.get("cases").is_some() && !recipe.accepts_cases {
            let alternatives = self.case_recipes();
            if !alternatives.is_empty() {
                return Err(AgentError::InvalidRequest(format!(
                    "recipe {} runs without cases. To execute the supplied cases, use verify.run with recipe_id {}.",
                    recipe.id,
                    alternatives.join(" or ")
                )));
            }
        }
        if let Some(data) = encode_cases(recipe, arguments.get("cases"))? {
            process_args.env.insert(VERIFICATION_CASES_ENV.into(), data);
        }
        recipe.check_fixtures(&self.workspace)?;
        let project = self.workspace.root().to_path_buf();
        let comparison = recipe.uses_project_baseline();
        let receipt_nonce = comparison.then(|| uuid::Uuid::new_v4().to_string());
        if let Some(nonce) = &receipt_nonce {
            process_args
                .env
                .insert("AGENT_COMPARE_RECEIPT".into(), nonce.clone());
        }
        let mut sandbox_roots = recipe.sandbox_read_roots.clone();
        let mut baseline_digest = None;
        let _baseline_input = if comparison {
            let cases = arguments["cases"].as_array().ok_or_else(|| {
                AgentError::InvalidRequest(
                    "node.compare needs the selected cases on each execution".into(),
                )
            })?;
            if cases
                .iter()
                .any(|row| row["mode"].as_str() != Some("change"))
            {
                let task = effect_context
                    .as_ref()
                    .and_then(|context| context.identity.task_id)
                    .ok_or_else(|| {
                        AgentError::InvalidRequest(
                            "node.compare needs a Task-bound before-edit baseline".into(),
                        )
                    })?;
                let staged = tempfile::Builder::new()
                    .prefix("agent-compare-")
                    .tempdir()
                    .map_err(|e| AgentError::Io(format!("reserve comparison input: {e}")))?;
                baseline_digest = Some(
                    self.workspace
                        .stage_project_baseline(task, staged.path().to_owned())
                        .await?,
                );
                let path = staged.path().to_str().ok_or_else(|| {
                    AgentError::InvalidRequest("node.compare staging path is not UTF-8".into())
                })?;
                process_args
                    .env
                    .insert(VERIFICATION_BASELINE_ENV.into(), path.into());
                sandbox_roots.push(staged.path().to_owned());
                Some(staged)
            } else {
                None
            }
        } else {
            None
        };
        let source_scope = recipe.verification_source_scope();
        let before = project_digest(project.clone(), source_scope).await;
        if comparison && before.is_none() {
            return Err(AgentError::InvalidRequest(
                "node.compare could not verify a bounded current project source tree".into(),
            ));
        }
        let started_ms = observed_ms();
        let outcome = self
            .process
            .execute_invocation(ProcessInvocation {
                tool_name: VERIFY_RUN_TOOL_NAME,
                run_id,
                call_id,
                authority_arguments: &arguments,
                authority_policy: &self.authority_policy,
                args: process_args,
                effect_context,
                cancel,
                sandbox: recipe.sandbox,
                sandbox_read_roots: &sandbox_roots,
                resources: recipe.resources,
                host_trusted: false,
            })
            .await?;
        let observed_until = observed_ms();
        let source_digest = if before.is_some() && matches!(&outcome, ToolOutcome::Value(_)) {
            let after = project_digest(project, source_scope).await;
            before.filter(|digest| Some(*digest) == after)
        } else {
            None
        };
        Ok(match outcome {
            ToolOutcome::Value(mut output) => {
                let multiple_recipes = self.recipes.as_slice().len() > 1;
                let mut facts = output
                    .native_execution_facts()
                    .unwrap_or_else(ToolExecutionFacts::empty);
                if comparison && source_digest.is_none() && output.ok {
                    output.ok = false;
                    output.model_content.push_str("\nThe project source changed or could not be rechecked during node.compare. Recheck on the current source.");
                    facts = facts.with_failure(agent_contracts::RuntimeDiagnosis {
                        class: agent_contracts::ToolFailureClass::StaleRevision,
                        hint: "recheck the selected cases on the current source".into(),
                    });
                }
                if let Some(nonce) = receipt_nonce.as_deref() {
                    let measured = facts
                        .process_outcome()
                        .filter(|p| {
                            p.state == agent_contracts::ExecutionProcessState::Exited
                                && !p.output_pending
                                && p.success == Some(output.ok)
                        })
                        .and_then(|p| p.exit_code)
                        .filter(|_| source_digest.is_some())
                        .and_then(|code| {
                            measured_cases(
                                arguments["cases"].as_array()?,
                                &output.model_content,
                                nonce,
                                code,
                            )
                        });
                    if let Some(rows) = measured {
                        let mismatched: Vec<_> = arguments["cases"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .zip(&rows)
                            .enumerate()
                            .filter(|(_, (arg, c))| {
                                c.mode == "preserve"
                                    && arg.get("expected").is_some_and(|expected| {
                                        c.outcome == agent_contracts::ComparisonOutcome::Failed
                                            || c.observed.is_some_and(|v| {
                                                v.as_bytes()
                                                    != agent_contracts::ArgumentDigest::from_json(
                                                        expected,
                                                    )
                                                    .as_bytes()
                                            })
                                    })
                            })
                            .map(|(i, _)| i + 1)
                            .collect();
                        facts = facts.with_comparison_cases(rows, baseline_digest);
                        let prefix = format!("CASE RECEIPT {nonce} ");
                        let values = format!("CASE VALUES {nonce} ");
                        output.model_content = output
                            .model_content
                            .lines()
                            .filter(|l| !l.starts_with(&prefix) && !l.starts_with(&values))
                            .collect::<Vec<_>>()
                            .join("\n");
                        if !mismatched.is_empty() {
                            output.model_content.push_str(&format!("\nPreservation cases {mismatched:?} use the original measurement. Their extra proposed expected value does not establish the user requirement. Check whether the directive requests a change on this input."));
                        }
                    } else if output.ok {
                        output.ok = false;
                        output
                            .model_content
                            .push_str("\nnode.compare supplied no complete assertion receipt.");
                        facts = facts.with_failure(agent_contracts::RuntimeDiagnosis {
                            class: agent_contracts::ToolFailureClass::VerificationFailure,
                            hint: "rerun the selected comparisons and inspect their results".into(),
                        });
                    }
                }
                let scoped_failure = multiple_recipes
                    && !output.ok
                    && output.failure_class()
                        == Some(agent_contracts::ToolFailureClass::ProcessExit)
                    && facts.process_outcome().is_some_and(|p| {
                        p.state == agent_contracts::ExecutionProcessState::Exited
                            && p.exit_code.is_some_and(|code| code != 0)
                            && p.success == Some(false)
                            && !p.output_pending
                    });
                let requires_counts =
                    agent_contracts::SuiteEvidence::requires_counts(&recipe.id, &recipe.revision);
                let runner_evidence = requires_counts.then(|| {
                    agent_contracts::SuiteEvidence::for_recipe(
                        &recipe.id,
                        &recipe.revision,
                        &output.model_content,
                    )
                });
                let reported_counts = runner_evidence
                    .as_ref()
                    .and_then(|evidence| evidence.reported_counts);
                let no_executed_tests = reported_counts
                    .is_some_and(|counts| counts.executed == 0 && !counts.has_inconclusive());
                let inconclusive = reported_counts.filter(|counts| counts.has_inconclusive());
                let coverage_unconfirmed = reported_counts.is_none() && requires_counts;
                let status = match (output.ok, no_executed_tests) {
                    (true, true) => "completed with no executed tests",
                    (false, true) => "failed with no executed tests",
                    (true, false) if coverage_unconfirmed => {
                        "completed with test coverage unconfirmed"
                    }
                    (true, false) if inconclusive.is_some() => "completed with inconclusive tests",
                    (true, false) => "passed",
                    (false, false) => "failed",
                };
                output.summary = format!("verification {} {status}: {}", recipe.id, output.summary);
                if let Some(counts) = inconclusive {
                    output.model_content.insert_str(
                        0,
                        &format!(
                            "Runner counts {counts}. TODO and cancelled statuses do not establish callback execution or an individual pass.\n"
                        ),
                    );
                }
                if source_digest.is_none() {
                    output.model_content.insert_str(
                        0,
                        "The runner result is recorded. The source inputs could not be confirmed for current coverage.\n",
                    );
                }
                if source_scope == VerificationSourceScope::CtestBuild && source_digest.is_some() {
                    output.model_content.push_str(
                        "\nCTest ran the existing build. The source digest checks the observed project and build inputs. Configure/build freshness relative to the current source was not verified.",
                    );
                }
                if output.ok && no_executed_tests {
                    output.model_content.push_str(
                        "\nThe process exited successfully. The runner reported zero executed tests.",
                    );
                }
                if let Some(metadata) = output.metadata.as_object_mut() {
                    // The packaged --eval body is identical on every call. Keep its
                    // exact fingerprint and the argv prefix so the broker can retain
                    // the measured source/exit metadata even for multi-case batches.
                    if comparison
                        && let Some(Value::Array(mut argv)) = metadata.remove("argv")
                        && let Some(script) = argv.pop()
                    {
                        metadata.insert(
                            "packaged_script_sha256".into(),
                            json!(agent_contracts::ContentDigest::sha256_bytes(
                                script.as_str().unwrap_or_default().as_bytes()
                            )),
                        );
                        metadata.insert("argv_prefix".into(), Value::Array(argv));
                    }
                    metadata.insert("recipe_id".into(), json!(recipe.id));
                    metadata.insert("recipe_revision".into(), json!(recipe.revision));
                    metadata.insert("recipe_coverage".into(), json!(recipe.coverage()));
                    if let Some(evidence) = runner_evidence.filter(|evidence| {
                        evidence.reported_counts.is_some() || evidence.reported_selection.is_some()
                    }) {
                        metadata.insert(
                            "runner_evidence".into(),
                            json!({
                                "reported_counts": evidence.reported_counts,
                                "reported_selection": evidence.reported_selection,
                            }),
                        );
                    }
                    // Exact recipes assert that build/cache output is confined
                    // to ignored/runtime paths and source inputs are read-only.
                    // General test runners remain conservative Unknown
                    // mutations even though their result is typed Verify.
                    metadata.insert("mutates_workspace".into(), json!(!recipe.source_read_only));
                    metadata.insert("verification".into(), json!(true));
                    if let Some(digest) = baseline_digest {
                        metadata.insert("baseline_source_digest".into(), json!(digest));
                    }
                    #[cfg(windows)]
                    if facts.process_outcome().and_then(|p| p.exit_code) == Some(-1_073_741_502) {
                        metadata.insert(
                            "windows_status_hint".into(),
                            json!("STATUS_DLL_INIT_FAILED (0xC0000142): Windows AppContainer/Low-IL verification child could not initialize system DLLs in a non-interactive Windows session."),
                        );
                    }
                    if scoped_failure
                        && metadata
                            .get(agent_contracts::TOOL_RECOVERY_HINT_KEY)
                            .and_then(Value::as_str)
                            .is_none_or(|hint| {
                                hint == agent_contracts::ToolFailureClass::ProcessExit
                                    .default_recovery_hint()
                            })
                    {
                        metadata.insert(agent_contracts::TOOL_RECOVERY_HINT_KEY.into(), json!(
                            "Compare the failing case with the active user requirement. Repair a defect in the requested behavior. A check for a separate behavior can be reported as a finding without changing that contract."
                        ));
                    }
                }
                // Keep the native process's measured launch, outcome and
                // output diagnostics. Only this host recipe lane owns the
                // verification claim and source-mutation bound; child report
                // assertions never acquire recipe or acceptance authority.
                let mut facts = facts
                    .with_verification_probe(self.recipes.fault_probe(recipe))
                    .with_verification_source_digest(source_digest)
                    .with_verification_source_scope(source_scope)
                    .with_observation_window(started_ms, observed_until)
                    .with_mutation_bound(!recipe.source_read_only);
                if multiple_recipes {
                    facts = facts.with_verification_purpose(&recipe.description);
                }
                output.set_native_execution_facts(facts);
                ToolOutcome::Value(output)
            }
            other => other,
        })
    }
}

async fn project_digest(
    root: std::path::PathBuf,
    source_scope: VerificationSourceScope,
) -> Option<agent_contracts::ContentDigest> {
    tokio::task::spawn_blocking(move || {
        Workspace::verification_source_digest(&root, source_scope).ok()
    })
    .await
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opted_in_cases_preserve_nested_values_without_accepting_string_payloads() {
        let mut recipe =
            crate::VerificationRecipe::new("demo", "Demo", "1", vec!["fixture".into()]).unwrap();
        let cases = json!([{
            "module":"src/demo.cjs", "export":"command", "mode":"preserve",
            "args":[[{"team":"N $& \"夜班\"", "total":0}, {"team":"blue", "total":3}], null]
        }]);
        let profile = agent_contracts::SchemaProfile::compile(&json!({
            "type":"object", "properties": {"cases":cases_schema()}
        }))
        .unwrap();
        profile.validate(&json!({"cases":cases})).unwrap();
        assert!(encode_cases(&recipe, Some(&cases)).is_err());
        assert_eq!(encode_cases(&recipe, None).unwrap(), None);
        recipe.accepts_cases = true;
        assert!(recipe.validate().is_err());
        recipe.source_read_only = true;
        recipe.validate().unwrap();
        let encoded = encode_cases(&recipe, Some(&cases)).unwrap().unwrap();
        assert_eq!(serde_json::from_str::<Value>(&encoded).unwrap(), cases);
        assert!(encode_cases(&recipe, Some(&json!(encoded))).is_err());
        assert!(
            encode_cases(
                &recipe,
                Some(&json!([{"args":["x".repeat(MAX_CASE_BYTES)]}]))
            )
            .is_err()
        );
        recipe.reuse = agent_contracts::VerificationReuse::ExactCurrentWorld;
        assert!(recipe.validate().is_err());
    }

    #[test]
    fn compact_recipe_selection_identifies_purposes_or_refers_to_the_whole_catalog() {
        let recipe = |id: &str, purpose: &str| {
            crate::VerificationRecipe::new(id, purpose, "1", vec!["fixture".into()]).unwrap()
        };
        let base = recipe("meter.public", "Check the public CLI.");
        let extra = recipe("meter.adjusted", "Check the retraction extension.");
        let single = recipe_selector_help(std::slice::from_ref(&base));
        assert_eq!(
            single,
            "Exact host-registered recipe id; pass it here, never to capability.manage"
        );
        let small = recipe_selector_help(&[base.clone(), extra]);
        assert!(small.contains("[meter.public] Check the public CLI."));
        assert!(small.contains("[meter.adjusted] Check the retraction extension."));
        let long = recipe("long.purpose", &"长".repeat(75));
        let large = recipe_selector_help(&[base, long.clone(), long]);
        assert!(large.contains("Inspect verify.run") && large.len() <= 384);
        assert!(!large.contains("[meter.public]"));
    }

    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[tokio::test]
    #[ignore = "requires Linux user namespaces and a delegated cgroup v2"]
    async fn verification_scratch_quota_caps_multiple_files_and_cleans_up() {
        use crate::{VerificationResources, VerificationSandbox};

        let cgroup = std::env::var_os("AGENT_VERIFICATION_CGROUP_PARENT").unwrap();
        let assert_cgroup_clean = || {
            assert!(std::fs::read_dir(&cgroup).unwrap().all(|entry| {
                !entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("verification-")
            }));
        };
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let workspace = Workspace::open_with_state_dir(&project, directory.path().join("state"))
            .await
            .unwrap();
        let python = crate::resolve_python_interpreter(&[]).unwrap();
        let probe = r#"
import errno, os, pathlib, resource, subprocess, sys, tempfile, time
scratch = pathlib.Path(os.environ['TMPDIR'])
print(f'quota-scratch={scratch}', flush=True)
assert tempfile.gettempdir() == str(scratch)
assert all(os.environ[key] == str(scratch) for key in ('TEMP','TMP','CARGO_TARGET_DIR','XDG_CACHE_HOME'))
try:
    pathlib.Path('unexpected-project-file').write_text('outside scratch')
except PermissionError:
    pass
else:
    raise AssertionError('write outside the quota filesystem was allowed')
assert resource.getrlimit(resource.RLIMIT_FSIZE) == (262144, 262144)
stat = os.statvfs(scratch)
capacity = stat.f_blocks * stat.f_frsize
assert capacity <= 1048577 and 1048577 - capacity < stat.f_frsize
assert capacity >= 1048576
for i, offset in enumerate(range(0, capacity, 131072)):
    chunk = b'x' * min(131072, capacity - offset)
    (scratch / str(i)).write_bytes(chunk)
    assert (scratch / str(i)).read_bytes() == chunk
with open(scratch / 'overflow', 'wb', buffering=0) as out:
    try:
        out.write(b'overflow')
    except OSError as exc:
        assert exc.errno == errno.ENOSPC, exc
        print('cumulative ENOSPC', flush=True)
    else:
        raise AssertionError('files exceeded the cumulative scratch quota')
if sys.argv[1] == 'timeout':
    child = subprocess.Popen([sys.executable, '-B', '-c', 'import time; time.sleep(30)'])
    print(f'quota-descendant={child.pid}', flush=True)
    time.sleep(30)
raise SystemExit(17)
"#;
        let mut recipe = crate::VerificationRecipe::new(
            "scratch.quota",
            "Fill the scratch filesystem",
            "v1",
            python.command_argv(["-B", "-c", probe, "exit"]),
        )
        .unwrap()
        .with_exact_current_world_reuse();
        recipe.sandbox = VerificationSandbox::LinuxOfflineReadConfined;
        let limits = VerificationResources {
            cpu_millis: 1000,
            memory_bytes: 67_108_864,
            max_tasks: 8,
            max_file_bytes: Some(262_144),
            max_scratch_bytes: Some(1_048_577),
        };
        recipe.resources = Some(limits);
        let assert_clean = |log: &str| {
            assert!(log.contains("cumulative ENOSPC"), "{log}");
            let scratch = log
                .lines()
                .find_map(|line| line.strip_prefix("quota-scratch="))
                .unwrap();
            assert!(
                matches!(std::fs::symlink_metadata(scratch), Err(error) if error.kind() == std::io::ErrorKind::NotFound),
                "scratch {scratch} remains"
            );
            assert_cgroup_clean();
        };

        let run = crate::run_delivery_check(&workspace, &recipe)
            .await
            .unwrap();
        assert_eq!(run.exit_code, Some(17), "{}", run.stderr_tail);
        assert!(!run.timed_out);
        assert_eq!(run.resource_limits, Some(limits));
        assert_eq!(run.resource_usage.unwrap().oom_kills, 0);
        assert_clean(&run.stdout_tail);

        let recipes = Arc::new(VerificationRecipes::new(vec![recipe.clone()]).unwrap());
        let tool = VerificationRunTool::new(workspace.clone(), recipes.clone(), false).unwrap();
        let run_id = RunId::new();
        let args = json!({"recipe_id":recipe.id});
        let effect = crate::tools::test_process_effect_context(
            run_id,
            "scratch",
            VERIFY_RUN_TOOL_NAME,
            &args,
        );
        let ToolOutcome::Value(output) = tool
            .execute(
                run_id,
                "scratch",
                args,
                Some(effect),
                CancellationToken::new(),
            )
            .await
            .unwrap()
        else {
            panic!("expected a verification result")
        };
        assert!(!output.ok);
        assert_eq!(output.metadata["exit_code"], 17, "{}", output.model_content);
        assert_eq!(output.metadata["resource_limits"], json!(limits));
        assert_clean(&output.model_content);

        // The host proof runs the same recipe, which deliberately exits 17
        // only after observing ENOSPC. A timeout also kills its descendants.
        let proof = crate::RecipeProofRunner::new(workspace.clone(), recipes).unwrap();
        let proof = proof
            .verify_exact(run_id, &recipe.id, CancellationToken::new())
            .await
            .unwrap();
        assert!(
            !proof.ok && proof.summary.contains("exit=17"),
            "{}",
            proof.summary
        );
        recipe.sandbox = VerificationSandbox::LinuxOffline;
        *recipe.argv.last_mut().unwrap() = "timeout".into();
        recipe.timeout_ms = 2000;
        let timeout = crate::run_delivery_check(&workspace, &recipe)
            .await
            .unwrap();
        assert!(timeout.timed_out, "{}", timeout.stderr_tail);
        assert_clean(&timeout.stdout_tail);
        let pid = timeout
            .stdout_tail
            .lines()
            .find_map(|line| line.strip_prefix("quota-descendant="))
            .unwrap()
            .parse()
            .unwrap();
        assert!(
            !agent_process::process_is_running(pid),
            "descendant {pid} survived"
        );
    }

    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[tokio::test]
    #[ignore = "requires a delegated cgroup v2; see AGENT_RUNTIME_SESSION.md"]
    async fn delegated_cgroup_applies_resource_limits_to_all_verification_paths() {
        use crate::{VerificationResources, VerificationSandbox};

        let parent = std::env::var_os("AGENT_VERIFICATION_CGROUP_PARENT").unwrap();
        let parent = std::path::Path::new(&parent);
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let workspace = Workspace::open_with_state_dir(&project, dir.path().join("state"))
            .await
            .unwrap();
        let python = crate::resolve_python_interpreter(&[]).unwrap();
        let limits = VerificationResources {
            cpu_millis: 250,
            memory_bytes: 67_108_864,
            max_tasks: 2,
            max_file_bytes: Some(4096),
            max_scratch_bytes: None,
        };
        let probe = r#"
import errno, os, pathlib, resource, subprocess, sys, tempfile, time
leaf = pathlib.Path('/sys/fs/cgroup') / pathlib.Path('/proc/self/cgroup').read_text().strip().split(':', 2)[2].lstrip('/')
assert leaf.parent == pathlib.Path(sys.argv[1]), leaf
for name, expected in (('cpu.max', '25000 100000'), ('memory.max', '67108864'), ('pids.max', '2'), ('memory.swap.max', '0')):
    assert (leaf / name).read_text().strip() == expected, name
for control in [leaf/'cpu.max', leaf/'cgroup.procs', leaf.parent/'cgroup.procs']:
    try:
        os.close(os.open(control, os.O_WRONLY))
    except PermissionError:
        pass
    else:
        raise AssertionError(f'cgroup control is writable: {control.name}')
assert resource.getrlimit(resource.RLIMIT_FSIZE) == (4096, 4096)
with tempfile.TemporaryFile(buffering=0) as output:
    assert output.write(b'x' * 4096) == 4096
    try:
        output.write(b'x')
    except OSError as error:
        assert error.errno == errno.EFBIG
    else:
        raise AssertionError('regular file exceeded configured limit')
with subprocess.Popen([sys.executable, '-B', '-c', 'import time; time.sleep(4)']) as descendant:
    try:
        try:
            os.fork()
        except OSError as error:
            assert error.errno == errno.EAGAIN
        else:
            os._exit(3)
        until = time.process_time() + .12
        while time.process_time() < until:
            pass
    finally:
        descendant.terminate()
print('verified-resource-controls')
"#;
        let mut recipe = crate::VerificationRecipe::new(
            "resources",
            "Check delegated resources",
            "v1",
            python.command_argv([
                "-B".into(),
                "-c".into(),
                probe.into(),
                parent.to_string_lossy().into_owned(),
            ]),
        )
        .unwrap()
        .with_exact_current_world_reuse();
        recipe.sandbox = VerificationSandbox::LinuxOffline;
        recipe.resources = Some(limits);
        let recipes = Arc::new(VerificationRecipes::new(vec![recipe.clone()]).unwrap());
        let tool = VerificationRunTool::new(workspace.clone(), recipes.clone(), false).unwrap();
        let args = json!({"recipe_id":recipe.id});
        let run_id = RunId::new();
        let effect = crate::tools::test_process_effect_context(
            run_id,
            "resources",
            VERIFY_RUN_TOOL_NAME,
            &args,
        );
        let output = tool
            .execute(
                run_id,
                "resources",
                args,
                Some(effect),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let ToolOutcome::Value(output) = output else {
            panic!("expected a process result")
        };
        assert!(output.ok, "{}", output.model_content);
        assert_eq!(output.metadata["resource_limits"], json!(limits));
        assert!(
            output.metadata["resource_usage"]["task_limit_hits"]
                .as_u64()
                .unwrap()
                > 0
        );
        let proof = crate::RecipeProofRunner::new(workspace.clone(), recipes).unwrap();
        assert!(
            proof
                .verify_exact(run_id, &recipe.id, CancellationToken::new())
                .await
                .unwrap()
                .ok
        );
        let acceptance = crate::run_delivery_check(&workspace, &recipe)
            .await
            .unwrap();
        assert_eq!(acceptance.exit_code, Some(0), "{}", acceptance.stderr_tail);
        assert_eq!(acceptance.resource_limits, Some(limits));
        let usage = acceptance.resource_usage.unwrap();
        assert!(usage.cpu_throttled_periods > 0 && usage.task_limit_hits > 0);
        assert_eq!(usage.oom_kills, 0);

        recipe.argv = python.command_argv(["-B", "-c", "from subprocess import Popen; import sys,time; Popen([sys.executable, '-B', '-c', 'import time; time.sleep(30)']); time.sleep(30)"]);
        recipe.timeout_ms = 500;
        let timed = crate::run_delivery_check(&workspace, &recipe)
            .await
            .unwrap();
        assert!(timed.timed_out);
        assert!(timed.resource_usage.is_some());

        recipe.sandbox = VerificationSandbox::LinuxOfflineReadConfined;
        recipe.timeout_ms = 10_000;
        recipe.argv = python.command_argv(["-B", "-c", "from subprocess import run; import sys; run([sys.executable, '-B', '-c', 'a=bytearray(96*1024*1024)'], check=True)"]);
        let oom = crate::run_delivery_check(&workspace, &recipe)
            .await
            .unwrap();
        assert_ne!(oom.exit_code, Some(0));
        assert!(!oom.timed_out);
        assert!(oom.resource_usage.unwrap().oom_kills > 0);
        let recipes = Arc::new(VerificationRecipes::new(vec![recipe]).unwrap());
        let tool = VerificationRunTool::new(workspace, recipes, false).unwrap();
        let args = json!({"recipe_id":"resources"});
        let effect =
            crate::tools::test_process_effect_context(run_id, "oom", VERIFY_RUN_TOOL_NAME, &args);
        let ToolOutcome::Value(output) = tool
            .execute(run_id, "oom", args, Some(effect), CancellationToken::new())
            .await
            .unwrap()
        else {
            panic!("expected a process result")
        };
        assert!(!output.ok);
        assert!(output.model_content.contains("cgroup out-of-memory kill"));
        assert!(std::fs::read_dir(parent).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("verification-")
        }));
    }

    #[test]
    fn host_recipe_cannot_request_cgroup_resources() {
        let mut recipe = echo_recipe();
        recipe.resources = Some(crate::VerificationResources {
            cpu_millis: 250,
            memory_bytes: 67_108_864,
            max_tasks: 8,
            max_file_bytes: None,
            max_scratch_bytes: None,
        });
        assert_eq!(
            recipe.validate().unwrap_err(),
            "resources require an offline sandbox"
        );
    }

    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[tokio::test]
    async fn offline_recipe_runs_with_the_same_boundary_in_all_verification_paths() {
        let fixture = tempfile::tempdir().unwrap();
        let project = fixture.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let source = project.join("source.txt");
        let sibling = fixture.path().join("sibling.txt");
        let state = fixture.path().join("state");
        let trusted_input = fixture.path().join("expected.txt");
        std::fs::write(&source, "source").unwrap();
        std::fs::write(&sibling, "sibling").unwrap();
        std::fs::write(&trusted_input, "expected").unwrap();
        std::os::unix::fs::symlink(&sibling, project.join("external-link")).unwrap();
        let workspace = Workspace::open_with_state_dir(&project, &state)
            .await
            .unwrap();
        std::fs::write(state.join("private.txt"), "runtime only").unwrap();
        let probe = r#"
import errno, os, pathlib, socket, subprocess, sys, tempfile

def denied(operation, errors=(errno.EPERM, errno.EACCES)):
    try:
        operation()
    except OSError as error:
        assert error.errno in errors, error
    else:
        raise AssertionError('expected kernel permission denial')

assert pathlib.Path('source.txt').read_text() == 'source'
denied(lambda: os.truncate('source.txt', 0))
denied(lambda: pathlib.Path(sys.argv[1]).write_text('outside'))
denied(lambda: socket.socket(socket.AF_INET, socket.SOCK_STREAM))
denied(lambda: socket.socket(socket.AF_INET, socket.SOCK_DGRAM))
denied(lambda: socket.socket(socket.AF_UNIX, socket.SOCK_STREAM))
denied(lambda: socket.socketpair(socket.AF_UNIX, socket.SOCK_DGRAM))
for kind in (socket.SOCK_STREAM, socket.SOCK_SEQPACKET):
    left, right = socket.socketpair(socket.AF_UNIX, kind)
    with left, right:
        left.sendall(b'local')
        assert right.recv(5) == b'local'
scratch = pathlib.Path(os.environ['CARGO_TARGET_DIR'])
stage = scratch / 'stage'
published = scratch / 'published'
stage.mkdir()
published.mkdir()
(stage / 'object').write_text('compiled')
(stage / 'object').rename(published / 'object')
assert (published / 'object').read_text() == 'compiled'
denied(lambda: (published / 'object').rename('external-object'),
       (errno.EPERM, errno.EACCES, errno.EXDEV))
denied(lambda: os.link('source.txt', stage / 'source'),
       (errno.EPERM, errno.EACCES, errno.EXDEV))
assert pathlib.Path('source.txt').read_text() == 'source'
assert not pathlib.Path('external-object').exists()
with open('/dev/null', 'wb') as sink:
    sink.write(b'compiler diagnostics')
denied(lambda: open('/dev/zero', 'wb'))
with tempfile.NamedTemporaryFile() as temporary:
    temporary.write(b'allowed')
    temporary.flush()
    temporary.seek(0)
    assert temporary.read() == b'allowed'
subprocess.run([sys.executable, '-B', '-c', '''
import errno, socket
try:
    socket.socket()
except PermissionError as error:
    assert error.errno == errno.EPERM
else:
    raise AssertionError('descendant has network access')
'''], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
if sys.argv[4] == 'read_confined':
    assert pathlib.Path(sys.argv[2]).read_text() == 'expected'
    denied(lambda: pathlib.Path(sys.argv[1]).read_text())
    denied(lambda: pathlib.Path('external-link').read_text())
    denied(lambda: pathlib.Path(sys.argv[3]).read_text())
    denied(lambda: os.listdir(pathlib.Path(sys.argv[1]).parent))
    subprocess.run([sys.executable, '-B', '-c', '''
import pathlib, sys
try:
    pathlib.Path(sys.argv[1]).read_text()
except PermissionError:
    pass
else:
    raise AssertionError('descendant can read an undeclared file')
''', sys.argv[1]], check=True)
assert 'HOME' not in os.environ
print('offline-verification-ok')
"#;
        let python = crate::resolve_python_interpreter(&[crate::PYTHON_EXECUTABLE_ENV]).unwrap();
        let mut recipe = crate::VerificationRecipe::new(
            "offline.probe",
            "Check the verification boundary",
            "v1",
            python.command_argv([
                "-B".into(),
                "-c".into(),
                probe.into(),
                sibling.to_string_lossy().into_owned(),
                trusted_input.to_string_lossy().into_owned(),
                state.join("private.txt").to_string_lossy().into_owned(),
            ]),
        )
        .unwrap()
        .with_exact_current_world_reuse();
        use crate::VerificationSandbox::{LinuxOffline, LinuxOfflineReadConfined};
        let mut offline = recipe.clone();
        offline.sandbox = LinuxOffline;
        offline.argv.push("write_confined".into());
        recipe.sandbox = LinuxOfflineReadConfined;
        recipe.sandbox_read_roots.push(trusted_input);
        recipe.argv.push("read_confined".into());
        for (recipe, label) in [
            (offline, "linux_offline"),
            (recipe, "linux_offline_read_confined"),
        ] {
            let recipes = Arc::new(VerificationRecipes::new(vec![recipe.clone()]).unwrap());
            let tool = VerificationRunTool::new(workspace.clone(), recipes.clone(), false).unwrap();
            let arguments = json!({"recipe_id": recipe.id});
            let run = RunId::new();
            assert!(matches!(
                tool.execute(
                    run,
                    "unapproved",
                    arguments.clone(),
                    None,
                    CancellationToken::new()
                )
                .await,
                Err(AgentError::InvalidRequest(_))
            ));
            let effect = crate::tools::test_process_effect_context(
                run,
                "offline",
                VERIFY_RUN_TOOL_NAME,
                &arguments,
            );
            let result = tool
                .execute(
                    run,
                    "offline",
                    arguments,
                    Some(effect),
                    CancellationToken::new(),
                )
                .await;
            let ToolOutcome::Value(output) = result.unwrap() else {
                panic!("verification should return a process result");
            };
            assert!(output.ok, "{}", output.model_content);
            assert_eq!(output.metadata["sandbox"], label);
            assert!(output.model_content.contains("offline-verification-ok"));
            let proof = crate::RecipeProofRunner::new(workspace.clone(), recipes).unwrap();
            let proof = proof
                .verify_exact(run, &recipe.id, CancellationToken::new())
                .await
                .unwrap();
            assert!(proof.ok, "{}", proof.summary);
            let delivery = crate::run_delivery_check(&workspace, &recipe)
                .await
                .unwrap();
            assert_eq!(delivery.sandbox, recipe.sandbox);
            assert_eq!(delivery.exit_code, Some(0), "{}", delivery.stderr_tail);
            assert!(delivery.stdout_tail.contains("offline-verification-ok"));
        }
        assert_eq!(std::fs::read_to_string(source).unwrap(), "source");
        assert_eq!(std::fs::read_to_string(sibling).unwrap(), "sibling");
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "re-executed as the isolated Windows recipe"]
    fn windows_recipe_child() {
        use std::io::ErrorKind;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_SUCCESS};
        use windows_sys::Win32::System::Registry::{
            HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE, RegCloseKey, RegOpenKeyExW,
        };

        let side_by_side: Vec<u16> =
            std::ffi::OsStr::new(r"SOFTWARE\Microsoft\Windows\CurrentVersion\SideBySide")
                .encode_wide()
                .chain([0])
                .collect();
        let open_side_by_side = |access| {
            let mut key = std::ptr::null_mut();
            let status = unsafe {
                RegOpenKeyExW(
                    HKEY_LOCAL_MACHINE,
                    side_by_side.as_ptr(),
                    0,
                    access,
                    &mut key,
                )
            };
            if status == ERROR_SUCCESS {
                unsafe { RegCloseKey(key) };
            }
            status
        };
        assert_eq!(open_side_by_side(KEY_READ), ERROR_SUCCESS);
        assert_eq!(open_side_by_side(KEY_WRITE), ERROR_ACCESS_DENIED);

        assert_eq!(std::fs::read_to_string("source.txt").unwrap(), "source");
        assert_eq!(
            std::fs::read_to_string(std::env::var_os("VERIFICATION_EXPECTED").unwrap()).unwrap(),
            "declared input"
        );
        let private = std::env::var_os("VERIFICATION_PRIVATE").unwrap();
        assert_eq!(
            std::fs::read(private).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        assert_eq!(
            std::fs::write("source.txt", "changed").unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        let scratch =
            std::path::PathBuf::from(std::env::var_os("AGENT_VERIFICATION_SCRATCH").unwrap());
        std::fs::write(scratch.join("proof.txt"), "writeable").unwrap();
        assert_eq!(
            std::fs::read_to_string(std::env::temp_dir().join("proof.txt")).unwrap(),
            "writeable"
        );
        for variable in [
            "TMP",
            "TEMP",
            "TMPDIR",
            "HOME",
            "CARGO_TARGET_DIR",
            "XDG_CACHE_HOME",
        ] {
            let directory = std::path::PathBuf::from(std::env::var_os(variable).unwrap());
            assert_eq!(
                std::fs::read_to_string(directory.join("proof.txt")).unwrap(),
                "writeable",
                "{variable}"
            );
        }
        if std::env::var_os("VERIFICATION_QUOTA_TEST").is_some() {
            use std::io::Write;
            let profile = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap());
            assert!(profile.is_dir());
            std::fs::write(profile.join("outside-quota"), "blocked")
                .expect_err("quota verifier may not write outside the profile Temp volume");
            let mut large = std::fs::File::create(scratch.join("large")).unwrap();
            let error = large.set_len(64 * 1024 + 1).unwrap_err();
            assert_eq!(error.raw_os_error(), Some(223), "{error}");
            assert_eq!(large.metadata().unwrap().len(), 0);
            let error = large.write_all(&[1; 64 * 1024 + 1]).unwrap_err();
            assert_eq!(error.raw_os_error(), Some(223), "{error}");
            assert!(large.metadata().unwrap().len() <= 64 * 1024);
            large.set_len(0).unwrap();
            for name in ["one", "two"] {
                let data = vec![0x52; 60 * 1024];
                std::fs::write(scratch.join(name), &data).unwrap();
                assert_eq!(std::fs::read(scratch.join(name)).unwrap(), data);
            }
            let mut cumul = std::fs::File::create(scratch.join("cumulative")).unwrap();
            let error = cumul.set_len(12 * 1024).unwrap_err();
            assert!(matches!(error.raw_os_error(), Some(112 | 39)), "{error}");
            assert_eq!(cumul.metadata().unwrap().len(), 0);
            let error = cumul.write_all(&[1; 12 * 1024]).unwrap_err();
            assert!(matches!(error.raw_os_error(), Some(112 | 39)), "{error}");
            assert!(cumul.metadata().unwrap().len() <= 8 * 1024);
            std::fs::remove_file(scratch.join("one")).unwrap();
            cumul.set_len(12 * 1024).unwrap();
            println!("windows-hard-quota-ok");
        }
        println!("windows-isolated-verification");
        eprintln!("windows-isolated-stderr");
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_read_confined_recipe_is_shared_by_tool_proof_and_delivery() {
        windows_recipe_in_all_paths(false).await;
    }

    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "requires an installed matching Dokan 2.2 driver and user library"]
    async fn windows_quota_is_enforced_by_tool_proof_and_delivery() {
        windows_recipe_in_all_paths(true).await;
    }

    #[cfg(windows)]
    async fn windows_recipe_in_all_paths(quota: bool) {
        let fixture = tempfile::tempdir().unwrap();
        let project = fixture.path().join("project");
        // Include the AppContainer staging suffix in the current-directory test.
        use std::os::windows::ffi::OsStrExt;
        let parent_length = fixture
            .path()
            .canonicalize()
            .unwrap()
            .as_os_str()
            .encode_wide()
            .count();
        let state = fixture.path().join(format!(
            "state{}",
            "x".repeat(199usize.saturating_sub(parent_length + 6))
        ));
        let expected = fixture.path().join("expected.txt");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project.join("source.txt"), "source").unwrap();
        std::fs::write(&expected, "declared input").unwrap();
        let workspace = Workspace::open_with_state_dir(&project, &state)
            .await
            .unwrap();
        let private = state.join("private.txt");
        std::fs::write(&private, "host state").unwrap();
        let mut recipe = crate::VerificationRecipe::new(
            "windows.probe",
            "Verify the Windows filesystem boundary",
            "v1",
            vec![
                std::env::current_exe()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
                "--exact".into(),
                "tools::verify::tests::windows_recipe_child".into(),
                "--ignored".into(),
                "--nocapture".into(),
            ],
        )
        .unwrap()
        .with_exact_current_world_reuse();
        recipe.sandbox = crate::VerificationSandbox::WindowsOfflineReadConfined;
        recipe.sandbox_read_roots.push(expected.clone());
        recipe.env.insert(
            "VERIFICATION_EXPECTED".into(),
            expected.to_string_lossy().into_owned(),
        );
        recipe.env.insert(
            "VERIFICATION_PRIVATE".into(),
            private.to_string_lossy().into_owned(),
        );
        recipe.timeout_ms = 15_000;
        recipe.resources = Some(crate::VerificationResources {
            cpu_millis: 1000,
            memory_bytes: 256 * 1024 * 1024,
            max_tasks: 1,
            max_file_bytes: quota.then_some(64 * 1024),
            max_scratch_bytes: quota.then_some(128 * 1024),
        });
        if quota {
            recipe
                .env
                .insert("VERIFICATION_QUOTA_TEST".into(), "1".into());
        }
        let recipes = Arc::new(VerificationRecipes::new(vec![recipe.clone()]).unwrap());
        let run = RunId::new();
        let args = json!({"recipe_id":recipe.id});
        let tool = VerificationRunTool::new(workspace.clone(), recipes.clone(), false).unwrap();
        let effect =
            crate::tools::test_process_effect_context(run, "windows", VERIFY_RUN_TOOL_NAME, &args);
        let output = tool
            .execute(run, "windows", args, Some(effect), CancellationToken::new())
            .await
            .unwrap();
        let ToolOutcome::Value(output) = output else {
            panic!("expected verification result");
        };
        assert!(output.ok, "{}", output.model_content);
        assert!(
            output
                .model_content
                .contains("windows-isolated-verification")
        );
        assert_eq!(output.metadata["sandbox"], "windows_offline_read_confined");

        let proof = crate::RecipeProofRunner::new(workspace.clone(), recipes)
            .unwrap()
            .verify_exact(run, &recipe.id, CancellationToken::new())
            .await
            .unwrap();
        assert!(proof.ok, "{}", proof.summary);
        let delivery = crate::run_delivery_check(&workspace, &recipe)
            .await
            .unwrap();
        assert_eq!(delivery.exit_code, Some(0), "{}", delivery.stderr_tail);
        assert!(
            delivery
                .stdout_tail
                .contains("windows-isolated-verification"),
            "{}",
            delivery.stdout_tail
        );
        assert!(delivery.stderr_tail.contains("windows-isolated-stderr"));
        if quota {
            assert!(delivery.stdout_tail.contains("windows-hard-quota-ok"));
        }
        assert_eq!(
            std::fs::read_to_string(project.join("source.txt")).unwrap(),
            "source"
        );
        assert_eq!(
            crate::supervision::reconcile_verification_resources(&state).unwrap(),
            0
        );
    }

    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[tokio::test]
    async fn read_confined_verification_refuses_roots_that_expose_runtime_state() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        let state = dir.path().join("state");
        std::fs::create_dir(&project).unwrap();
        let workspace = Workspace::open_with_state_dir(&project, &state)
            .await
            .unwrap();
        let mut recipe = echo_recipe();
        recipe.sandbox = crate::VerificationSandbox::LinuxOfflineReadConfined;
        recipe.sandbox_read_roots = vec![dir.path().to_path_buf()];
        let error = crate::run_delivery_check(&workspace, &recipe)
            .await
            .unwrap_err();
        assert!(
            matches!(error, AgentError::InvalidRequest(reason) if reason.contains("overlaps runtime state"))
        );
        let embedded = Workspace::open(&project).await.unwrap();
        recipe.sandbox_read_roots.clear();
        let error = crate::run_delivery_check(&embedded, &recipe)
            .await
            .unwrap_err();
        assert!(
            matches!(error, AgentError::InvalidRequest(reason) if reason.contains("outside the project"))
        );
    }

    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[tokio::test]
    async fn offline_verification_confirms_descendant_exit_before_acknowledging_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let mut recipe = crate::VerificationRecipe::new(
            "offline.cancel",
            "Check process cleanup",
            "v1",
            vec![
                "/bin/sh".into(),
                "-c".into(),
                "sleep 30 & printf 'descendant=%s\\n' \"$!\"; wait".into(),
            ],
        )
        .unwrap();
        recipe.sandbox = crate::VerificationSandbox::LinuxOffline;
        let tool = VerificationRunTool::new(
            workspace,
            Arc::new(VerificationRecipes::new(vec![recipe]).unwrap()),
            false,
        )
        .unwrap();
        let arguments = json!({"recipe_id":"offline.cancel"});
        let run = RunId::new();
        let effect = crate::tools::test_process_effect_context(
            run,
            "cancel",
            VERIFY_RUN_TOOL_NAME,
            &arguments,
        );
        let cancel = CancellationToken::new();
        let trip = cancel.clone();
        let cancellation = async move {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            trip.cancel();
        };
        let (result, ()) = tokio::join!(
            tool.execute(run, "cancel", arguments, Some(effect), cancel),
            cancellation
        );
        let ToolOutcome::Value(output) = result.unwrap() else {
            panic!("verification should report its settled process outcome");
        };
        assert!(!output.ok);
        assert_eq!(output.metadata["outcome"], "cancelled");
        let pid = output
            .model_content
            .lines()
            .find_map(|line| line.trim().strip_prefix("descendant=")?.parse().ok())
            .expect("captured descendant pid");
        assert!(
            !agent_process::process_is_running(pid),
            "descendant {pid} survived cancellation"
        );
    }

    #[cfg(not(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )))]
    #[tokio::test]
    async fn offline_recipe_is_rejected_before_any_command_on_an_unsupported_host() {
        let fixture = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(fixture.path()).await.unwrap();
        let mut recipe = echo_recipe();
        for sandbox in [
            crate::VerificationSandbox::LinuxOffline,
            crate::VerificationSandbox::LinuxOfflineReadConfined,
        ] {
            recipe.sandbox = sandbox;
            assert!(VerificationRecipes::new(vec![recipe.clone()]).is_err());
            let error = crate::run_delivery_check(&workspace, &recipe)
                .await
                .unwrap_err();
            assert!(
                matches!(error, AgentError::InvalidRequest(reason) if reason.contains("requires a Linux host"))
            );
        }
    }

    fn echo_recipe() -> crate::VerificationRecipe {
        #[cfg(windows)]
        let argv = vec![
            "cmd".into(),
            "/C".into(),
            "echo".into(),
            "trusted-recipe".into(),
        ];
        #[cfg(not(windows))]
        let argv = vec!["echo".into(), "trusted-recipe".into()];
        crate::VerificationRecipe::new("echo.trusted", "Echo trusted marker", "v1", argv)
            .unwrap()
            .with_exact_current_world_reuse()
    }

    #[tokio::test]
    async fn schema_distinguishes_recipe_values_from_tool_names() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let recipes = Arc::new(VerificationRecipes::new(vec![echo_recipe()]).unwrap());
        let spec = VerificationRunTool::new(workspace, recipes, false)
            .unwrap()
            .spec();
        assert!(spec.description.contains("not tool names"));
        assert!(
            spec.description
                .contains("never need capability.manage load")
        );
        assert_eq!(
            spec.input_schema["properties"]["recipe_id"]["enum"][0],
            "echo.trusted"
        );
    }

    /// The model-visible catalog marks every recipe's identity class and,
    /// when declared, its coverage domain, so the model can pick a recipe
    /// that can actually satisfy a criterion's requirement.
    #[tokio::test]
    async fn schema_marks_recipe_class_and_coverage_domain() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let mut broad = crate::VerificationRecipe::new(
            "cargo.all",
            "Run every Cargo workspace test",
            "cargo-all-v1",
            vec!["cargo".into(), "test".into(), "--workspace".into()],
        )
        .unwrap();
        broad.reuse = agent_contracts::VerificationReuse::TaskScoped;
        let boundary = crate::VerificationRecipe::new(
            "boundary.saturate",
            "Compile the saturation boundary without mutating sources",
            "boundary-v1",
            vec!["rustc".into(), "--edition=2021".into(), "src/lib.rs".into()],
        )
        .unwrap()
        .with_exact_current_world_reuse()
        .with_exact_inputs(vec!["src/lib.rs".into()])
        .unwrap()
        .with_coverage_domain("saturation-boundary")
        .unwrap();
        let recipes = VerificationRecipes::new(vec![broad, boundary]).unwrap();
        let spec = VerificationRunTool::new(workspace, Arc::new(recipes), false)
            .unwrap()
            .spec();
        assert!(
            spec.description
                .contains("cargo.all: Run every Cargo workspace test [task-scoped]"),
            "{}",
            spec.description
        );
        assert!(
            spec.description.contains(
                "boundary.saturate: Compile the saturation boundary without mutating sources [exact current-world, domain=saturation-boundary]"
            ),
            "{}",
            spec.description
        );
        assert!(
            spec.description
                .contains("never mints an acceptance receipt")
        );
    }

    /// A successful recipe run stamps the verification claim natively; the
    /// typed channel and the legacy keys must agree.
    #[tokio::test]
    async fn native_facts_match_the_legacy_derivation_on_recipe_success() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let recipes = Arc::new(VerificationRecipes::new(vec![echo_recipe()]).unwrap());
        let tool = VerificationRunTool::new(workspace, recipes, false).unwrap();
        let run_id = RunId::new();
        let arguments = json!({"recipe_id": "echo.trusted"});
        let context = crate::tools::test_process_effect_context(
            run_id,
            "call-verify",
            VERIFY_RUN_TOOL_NAME,
            &arguments,
        );
        let expected_identity = context.identity.clone();
        let outcome = tool
            .execute(
                run_id,
                "call-verify",
                arguments,
                Some(context),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let ToolOutcome::Value(output) = outcome else {
            panic!("verify.run is a non-transactional process tool")
        };
        assert!(output.ok, "{}", output.model_content);
        let native = output.native_execution_facts().unwrap();
        assert!(native.observation_window_ms().is_some());
        let invocation = native
            .invocation()
            .expect("the wrapper must retain the measured native launch");
        assert_eq!(invocation.identity, expected_identity);
        assert_eq!(invocation.cwd, ".");
        assert!(!invocation.resolved_program.is_empty());
        assert_eq!(native.process_outcome().unwrap().success, Some(true));
        assert!(native.launch_context().is_some());
        assert!(native.validation_scope().is_none());
        let derived = crate::BuiltinToolDispatcher::translate_stamped_execution_facts(&output);
        assert_eq!(native.is_verification(), derived.is_verification());
        assert_eq!(
            native.may_mutate_workspace(),
            derived.may_mutate_workspace()
        );
        assert_eq!(
            native.verification_probe().unwrap().recipe_id,
            "echo.trusted"
        );
        assert!(
            derived.verification_probe().is_none(),
            "legacy text metadata must not mint a fault probe"
        );
    }

    #[tokio::test]
    async fn ctest_distinguishes_empty_skipped_and_executed_suites() {
        let Ok(help) = std::process::Command::new("ctest").arg("--help").output() else {
            return;
        };
        if !String::from_utf8_lossy(&help.stdout).contains("--no-tests=") {
            return;
        }
        let project = tempfile::tempdir().unwrap();
        let Ok(cmake) = crate::tools::resolve_program("cmake", project.path(), &Default::default())
        else {
            return;
        };
        let cmake = cmake.executable().to_string_lossy().replace('\\', "/");
        std::fs::write(project.path().join("CMakeLists.txt"), "").unwrap();
        let build = project.path().join("build");
        std::fs::create_dir(&build).unwrap();
        let workspace = Workspace::open(project.path()).await.unwrap();
        let recipes = Arc::new(VerificationRecipes::discover(&workspace).unwrap());
        let tool =
            VerificationRunTool::new(workspace.clone(), Arc::clone(&recipes), false).unwrap();
        let skipped = format!(
            "add_test(smoke \"{cmake}\" -E false)\nset_tests_properties(smoke PROPERTIES SKIP_RETURN_CODE 1)"
        );
        let positive = format!("add_test(smoke \"{cmake}\" -E true)");
        for (definition, process_success, collected, executed, skipped) in [
            ("", false, 0, 0, 0),
            (&skipped, true, 1, 0, 1),
            (&positive, true, 1, 1, 0),
        ] {
            std::fs::write(build.join("CTestTestfile.cmake"), definition).unwrap();
            let run_id = RunId::new();
            let arguments = json!({"recipe_id": "cmake.ctest"});
            let context = crate::tools::test_process_effect_context(
                run_id,
                "call-ctest",
                VERIFY_RUN_TOOL_NAME,
                &arguments,
            );
            let ToolOutcome::Value(output) = tool
                .execute(
                    run_id,
                    "call-ctest",
                    arguments,
                    Some(context),
                    CancellationToken::new(),
                )
                .await
                .unwrap()
            else {
                panic!("verify.run must return the process observation");
            };
            assert_eq!(output.ok, process_success, "{}", output.model_content);
            let facts = output.native_execution_facts().unwrap();
            assert_eq!(
                facts.verification_source_scope(),
                VerificationSourceScope::CtestBuild,
                "{}\n{}",
                output.summary,
                output.model_content
            );
            assert_eq!(
                facts.verification_source_digest(),
                Some(
                    Workspace::verification_source_digest(
                        project.path(),
                        VerificationSourceScope::CtestBuild
                    )
                    .unwrap()
                )
            );
            assert_eq!(
                output.metadata["runner_evidence"]["reported_counts"],
                json!({ "collected": collected, "executed": executed, "skipped": skipped }),
                "{}",
                output.model_content
            );
            assert_eq!(output.summary.contains("no executed tests"), executed == 0);
            let offline =
                crate::run_delivery_check(&workspace, recipes.get("cmake.ctest").unwrap())
                    .await
                    .unwrap();
            assert_eq!(offline.exit_code == Some(0), process_success);
            assert_eq!(
                offline.reported_test_counts("cmake.ctest"),
                Some(agent_contracts::SuiteCounts {
                    collected,
                    executed,
                    skipped,
                    ..Default::default()
                })
            );
        }
    }

    #[tokio::test]
    async fn model_selects_id_but_cannot_replace_recipe_argv() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let recipes = Arc::new(VerificationRecipes::new(vec![echo_recipe()]).unwrap());
        let tool = VerificationRunTool::new(workspace, recipes, false).unwrap();
        let run_id = RunId::new();
        let arguments = json!({
            "recipe_id": "echo.trusted",
            "argv": ["definitely-not-the-command"],
            "sandbox": "linux_offline"
        });
        let context = crate::tools::test_process_effect_context(
            run_id,
            "call-verify",
            VERIFY_RUN_TOOL_NAME,
            &arguments,
        );
        let outcome = tool
            .execute(
                run_id,
                "call-verify",
                arguments,
                Some(context),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let ToolOutcome::Value(output) = outcome else {
            panic!("verify.run is a non-transactional process tool")
        };
        assert!(output.ok, "{}", output.model_content);
        assert!(output.model_content.contains("trusted-recipe"));
        assert!(!output.model_content.contains("definitely-not-the-command"));
        assert_eq!(output.tool_name, VERIFY_RUN_TOOL_NAME);
        assert_eq!(output.metadata["recipe_id"], "echo.trusted");
        assert!(output.metadata.get("sandbox").is_none());
    }

    #[tokio::test]
    async fn unknown_recipe_fails_before_process_resolution() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let recipes = Arc::new(VerificationRecipes::new(vec![echo_recipe()]).unwrap());
        let tool = VerificationRunTool::new(workspace, recipes, false).unwrap();
        let run_id = RunId::new();
        let arguments = json!({"recipe_id": "missing"});
        let context = crate::tools::test_process_effect_context(
            run_id,
            "call-verify",
            VERIFY_RUN_TOOL_NAME,
            &arguments,
        );
        let error = tool
            .execute(
                run_id,
                "call-verify",
                arguments,
                Some(context),
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("unknown verification recipe"));
    }
}
