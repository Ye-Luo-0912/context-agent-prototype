//! Explicit operator settings for one project/session. Never discovered from
//! model-written workspace content and never accepted on the command channel.
use agent_contracts::{MAX_VERIFICATION_RECIPES, StandingGrant, VerificationProbe};
use anyhow::{Context, bail};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    io::Read,
    path::{Path, PathBuf},
};
use tool_runtime::{
    CargoIntegrationTarget, VerificationCoverageDomain, VerificationRecipe, VerificationRecipes,
};

pub const MAX_SETTINGS_BYTES: u64 = 128 * 1024;

pub struct RecipeCatalog {
    pub recipes: VerificationRecipes,
    pub discovery: RecipeDiscovery,
}

#[derive(Debug, Default, serde::Serialize)]
pub struct RecipeDiscovery {
    pub enabled: bool,
    pub discovered: Vec<VerificationProbe>,
    pub issues: Vec<&'static str>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Criterion {
    pub description: String,
    pub domain: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyRollout {
    /// Selected by the operator for newly created named sessions.
    new_sessions: String,
    versions: BTreeMap<String, PolicyVersion>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PolicyVersion {
    #[serde(default)]
    file: Option<PathBuf>,
    sha256: agent_contracts::ContentDigest,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[serde(skip)]
    source_digest: Option<agent_contracts::ContentDigest>,
    pub schema: String,
    pub workspace: PathBuf,
    pub state_dir: PathBuf,
    /// Allocate names for unlabelled runs when the state root serves many projects.
    #[serde(default)]
    pub auto_name_sessions: bool,
    /// Offer per-call approval in a foreground instruction's terminal.
    #[serde(default)]
    pub terminal_approvals: bool,
    #[serde(default)]
    pub isolation_sources: Vec<String>,
    #[serde(default)]
    pub env_file: Option<PathBuf>,
    #[serde(default)]
    pub system_policy_file: Option<PathBuf>,
    #[serde(default)]
    pub policy_rollout: Option<PolicyRollout>,
    #[serde(default)]
    pub environment: BTreeMap<String, String>,
    #[serde(default = "dynamic")]
    pub context: String,
    pub max_decisions: usize,
    pub timeout_secs: u64,
    #[serde(default = "two")]
    pub final_reviews: u8,
    #[serde(default = "default_transport_recoveries")]
    pub transport_recoveries: u8,
    #[serde(default)]
    pub retain_settled_probe_failures: bool,
    #[serde(default)]
    pub compact_restored_verification_receipts: bool,
    /// Use the same verified receipt representation before and after a cold reopen.
    #[serde(default)]
    pub compact_live_verification_receipts: bool,
    #[serde(default)]
    pub require_verified_completion: bool,
    #[serde(default)]
    pub criteria: Vec<Criterion>,
    #[serde(default)]
    pub recipes: Vec<VerificationRecipe>,
    /// Pinned recipes are kept in recipes. Managed profiles add the current
    /// project's discovered definitions when they open a workspace.
    #[serde(default)]
    pub discover_project_recipes: Option<bool>,
    #[serde(skip)]
    legacy_recipe_probes: Vec<VerificationProbe>,
    #[serde(default)]
    pub cargo_integration_targets: Vec<CargoIntegrationTarget>,
    #[serde(default)]
    pub domains: Vec<VerificationCoverageDomain>,
    #[serde(default)]
    pub grants: Vec<StandingGrant>,
    #[serde(default)]
    pub project_memory_write: bool,
    #[serde(default)]
    pub required_tools: Vec<String>,
    #[serde(default)]
    pub always_loaded_tools: Vec<String>,
    /// Host-only startup exclusions. Runtime/Core still authorize all
    /// remaining tools; required/always-loaded tools cannot be excluded.
    #[serde(default)]
    pub disabled_tools: Vec<String>,
    #[serde(default)]
    pub shell_enabled: bool,
}
fn dynamic() -> String {
    "dynamic".into()
}
fn two() -> u8 {
    2
}
fn default_transport_recoveries() -> u8 {
    agent_runtime::DEFAULT_AUTONOMOUS_TRANSPORT_RECOVERIES
}

fn provider_key(name: &str) -> bool {
    name == tool_runtime::PYTHON_EXECUTABLE_ENV
        || crate::native_services::is_env_key(name)
        || matches!(
            name,
            "OPENAI_API_KEY"
                | "OPENAI_BASE_URL"
                | "OPENAI_MODEL"
                | "OPENAI_API_PROTOCOL"
                | "OPENAI_CONTEXT_WINDOW"
                | "OPENAI_MAX_OUTPUT_TOKENS"
                | "OPENAI_CHAT_THINKING"
                | "OPENAI_GATEWAY_SESSION"
                | "OPENAI_INPUT_BUDGET_MARGIN_PERCENT"
                | "OPENAI_REQUEST_TIMEOUT_SECS"
                | "OPENAI_RETRY_ATTEMPT_LIMIT"
                | "OPENAI_RETRY_REQUIRE_USAGE"
                | "OPENAI_RETRY_METRICS_FILE"
                | "OPENAI_REQUIRE_RELAY_RETRY_AUTHORIZATION"
                | "OPENAI_CUMULATIVE_BUDGET_FEEDBACK"
                | "OPENAI_BUFFER_STREAM_FOR_RETRY"
                | "OPENAI_PROMPT_CACHE_MODE"
                | "OPENAI_ADAPTIVE_CACHE_CONFIG"
                | "OPENAI_RESPONSES_REASONING_EFFORT"
                | "OPENAI_SERVICE_TIER"
                | "AGENT_MODEL_CACHE_PROFILE"
                | "AGENT_CACHE_NAMESPACE"
                | "AGENT_PROMPT_LAYOUT"
                | "AGENT_DEBUG_MODEL_REQUEST_DIR"
                | "MAINTENANCE_MAX_CALLS_PER_MAINTAIN"
                | "MAINTENANCE_MAX_TOKENS_PER_MAINTAIN"
                | "MAINTENANCE_COMPACT_FAILURE_BACKOFF"
                | "MAINTENANCE_TIMEOUT_SECS"
                | "OPENAI_TRUST_RELAY_STOP_REASONS"
                | "OPENAI_TEMPERATURE"
                | "FOCUS_AGENT_EVIDENCE_REVIEW"
                | "FOCUS_AGENT_FILE_REVIEW"
                | "FOCUS_AGENT_RESEARCH_MODE"
                | "FOCUS_AGENT_RESEARCH_PATHS"
                | "FOCUS_AGENT_RESEARCH_DISPATCH"
                | "FOCUS_AGENT_COUNTEREXAMPLE"
                | "FOCUS_AGENT_PROJECT_RECALL"
                | "FOCUS_AGENT_MEMORY_AUTONOMY"
                | "FOCUS_AGENT_VERIFICATION_NOTES"
                | "FOCUS_AGENT_DECISION_NOTES"
                | "FOCUS_AGENT_EFFORT_GUIDANCE"
                | "FOCUS_AGENT_SEARCH_CONTINUITY"
                | "FOCUS_AGENT_LEARNING_REVIEW"
                | "FOCUS_AGENT_REPLY_SOURCE_REFRESH"
                | "FOCUS_AGENT_REPLY_SEARCH_REFRESH"
                | "FOCUS_AGENT_COMPACT_BACKGROUND_READS"
                | "FOCUS_AGENT_HANDOFF_RESERVE"
                | "FOCUS_AGENT_INDEPENDENT_HANDOFF"
                | "FOCUS_AGENT_HANDOFF_CHOICE"
                | "FOCUS_AGENT_DECISION_BASIS"
                | "FOCUS_AGENT_DECISION_REVIEW"
                | "FOCUS_AGENT_DELIVERY_RECEIPTS"
                | "FOCUS_AGENT_VERIFIED_FILES"
                | "FOCUS_AGENT_DECISION_CHECKS"
                | "FOCUS_AGENT_GOAL_OUTCOMES"
                | "FOCUS_AGENT_PROJECT_BASIS"
                | "FOCUS_AGENT_DIRECTION_HISTORY"
                | "FOCUS_AGENT_WORKSPACE_CHANGES"
                | "FOCUS_AGENT_CONTEXT_BLOCKS"
                | "FOCUS_AGENT_CONTEXT_CHOICES"
                | "FOCUS_AGENT_DENSE_INPUT"
                | "FOCUS_AGENT_NATURAL_FOCUS"
                | "FOCUS_AGENT_READ_VIEW"
                | "FOCUS_AGENT_READ_TOGETHER"
                | "FOCUS_AGENT_READ_BALANCE"
                | "FOCUS_AGENT_BATCH_GAPS"
                | "FOCUS_AGENT_ANSWER_REVIEW"
                | "FOCUS_AGENT_INVESTIGATION_VIEWS"
                | "FOCUS_AGENT_VIEW_EVIDENCE"
                | "FOCUS_AGENT_QUESTION_CONTEXT"
                | "FOCUS_AGENT_HYPOTHESIS_CONTEXT"
                | "FOCUS_AGENT_DELIVERY_STATE"
                | "FOCUS_AGENT_SEARCH_SCOPE"
                | "FOCUS_AGENT_PROJECT_EVOLUTION"
                | "FOCUS_AGENT_PROJECT_ARCHIVE"
                | "FOCUS_AGENT_PROJECT_REVISION"
                | "FOCUS_AGENT_REJECTED_NOTE_HISTORY"
                | "AGENT_DEMO"
        )
}

fn bounded_file(path: &Path) -> anyhow::Result<Vec<u8>> {
    let file = std::fs::File::open(path)
        .with_context(|| format!("read operator file {}", path.display()))?;
    bounded_bytes(file)
}

fn bounded_bytes(file: std::fs::File) -> anyhow::Result<Vec<u8>> {
    if !file.metadata()?.is_file() {
        bail!("operator settings source must be a regular file");
    }
    let mut bytes = Vec::new();
    file.take(MAX_SETTINGS_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_SETTINGS_BYTES {
        bail!("operator settings file exceeds size limit");
    }
    Ok(bytes)
}

/// Resolve the existing ancestor and preserve the normalized remaining path.
pub fn effective_path(path: &Path) -> anyhow::Result<PathBuf> {
    let mut missing = Vec::new();
    let mut ancestor = path;
    loop {
        match std::fs::symlink_metadata(ancestor) {
            Ok(_) => break,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                missing.push(
                    ancestor
                        .file_name()
                        .context("path has no existing ancestor")?
                        .to_owned(),
                );
                ancestor = ancestor.parent().context("path has no existing ancestor")?;
            }
            Err(error) => return Err(error.into()),
        }
    }
    let mut resolved = ancestor.canonicalize()?;
    for component in missing.into_iter().rev() {
        resolved.push(component);
    }
    Ok(resolved)
}

impl Settings {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let file = std::fs::File::open(path)
            .with_context(|| format!("read operator file {}", path.display()))?;
        Self::from_file(path, file)
    }

    /// Parse an operator file already opened through a confined native handle.
    pub fn from_file(path: &Path, file: std::fs::File) -> anyhow::Result<Self> {
        let bytes = bounded_bytes(file)?;
        let mut value: Self =
            serde_json::from_slice(&bytes).context("invalid operator session settings")?;
        value.source_digest = Some(agent_contracts::ContentDigest::sha256_bytes(&bytes));
        value.validate()?;
        value.workspace = effective_path(&value.workspace)?;
        value.state_dir = effective_path(&value.state_dir)?;
        value.validate()?;
        let source = path.canonicalize()?;
        if source.starts_with(&value.workspace) || source.starts_with(&value.state_dir) {
            bail!("operator settings must be outside the agent workspace and runtime state");
        }
        Ok(value)
    }

    /// Identity of the exact operator profile read by the confined loader.
    pub fn source_digest(&self) -> Option<agent_contracts::ContentDigest> {
        self.source_digest
    }
    pub fn validate(&self) -> anyhow::Result<()> {
        if self.schema != "agent.session.v1" {
            bail!("unsupported operator session schema");
        }
        for path in [&self.workspace, &self.state_dir] {
            if !path.is_absolute()
                || path
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir))
            {
                bail!("workspace/state paths must be absolute without parent traversal");
            }
        }
        if self.workspace == self.state_dir {
            bail!("workspace and state directory must differ");
        }
        if self.state_dir.starts_with(&self.workspace) {
            bail!("session runtime state must be outside the agent workspace");
        }
        if !(1..=10_000).contains(&self.max_decisions)
            || !(1..=86_400).contains(&self.timeout_secs)
            || !(1..=8).contains(&self.final_reviews)
            || self.transport_recoveries > agent_runtime::MAX_AUTONOMOUS_TRANSPORT_RECOVERIES
        {
            bail!("invalid bounded session decision/review/deadline settings");
        }
        crate::ContextPolicy::from_str_checked(&self.context)?;
        if self.grants.len() > 16
            || self.required_tools.len() > agent_contracts::MAX_TASK_TOOL_REQUIREMENTS
            || self.always_loaded_tools.len() > 32
            || self.disabled_tools.len() > 32
            || self.criteria.len() > 16
        {
            bail!("operator settings exceed collection bounds");
        }
        for name in self
            .required_tools
            .iter()
            .chain(&self.always_loaded_tools)
            .chain(&self.disabled_tools)
        {
            if name.is_empty()
                || name.len() > 128
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
            {
                bail!("invalid exact tool name in operator settings");
            }
        }
        if self.disabled_tools.iter().any(|name| {
            self.required_tools.contains(name) || self.always_loaded_tools.contains(name)
        }) {
            bail!("a required or always-loaded tool cannot be disabled");
        }
        if self.environment.len() > 32 {
            bail!("too many operator environment settings");
        }
        for (name, value) in &self.environment {
            if !provider_key(name)
                || tool_runtime::is_provider_credential_env(name)
                || value.len() > 8192
                || value.contains('\0')
            {
                bail!(
                    "invalid operator environment field {name}; credentials belong in the explicit env file or process environment"
                );
            }
        }
        let recipes = self.recipe_table()?;
        if self.require_verified_completion && self.criteria.is_empty() {
            bail!("verified completion requires host-declared criteria");
        }
        if self.retain_settled_probe_failures && !self.require_verified_completion {
            bail!(
                "settled probe history requires explicit verified completion and host goal criteria"
            );
        }
        for criterion in &self.criteria {
            if criterion.description.trim().is_empty()
                || criterion.description.chars().count() > 1024
                || recipes.coverage_declaration(&criterion.domain).is_none()
            {
                bail!("completion criterion lacks a current host coverage declaration");
            }
        }
        if self
            .env_file
            .as_ref()
            .is_some_and(|path| !path.is_absolute())
        {
            bail!("env_file must be absolute");
        }
        if let Some(rollout) = &self.policy_rollout
            && (!rollout.versions.contains_key(&rollout.new_sessions)
                || rollout.versions.len() > 8
                || rollout.versions.keys().any(|label| {
                    label.is_empty()
                        || label.len() > 48
                        || !label
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
                }))
        {
            bail!(
                "policy_rollout requires a registered new_sessions label and at most eight valid versions"
            );
        }
        Ok(())
    }
    pub fn recipe_table(&self) -> anyhow::Result<VerificationRecipes> {
        VerificationRecipes::new(self.recipes.clone())
            .and_then(|r| r.with_cargo_integration_targets(&self.cargo_integration_targets))
            .and_then(|r| r.with_domains(self.domains.clone()))
            .map_err(anyhow::Error::msg)
    }

    /// Legacy generated rows kept full definitions in recipes. Split only
    /// exact templates from these operator-owned default profiles.
    pub fn upgrade_default_recipe_discovery(&mut self) -> anyhow::Result<()> {
        if self.discover_project_recipes.is_some()
            || !self.auto_name_sessions
            || !self.terminal_approvals
        {
            return Ok(());
        }
        self.discover_project_recipes = Some(true);
        if self.has_exec_grants()
            || !self.cargo_integration_targets.is_empty()
            || !self.domains.is_empty()
        {
            return Ok(());
        }
        let previous = self.recipe_table()?;
        self.recipes.retain(|recipe| {
            if recipe.is_legacy_detected_recipe() {
                self.legacy_recipe_probes.push(previous.fault_probe(recipe));
                false
            } else {
                true
            }
        });
        Ok(())
    }

    pub fn legacy_recipe_probes(&self) -> &[VerificationProbe] {
        &self.legacy_recipe_probes
    }

    pub fn recipe_catalog(
        &self,
        workspace: &Path,
        python_override: Option<&str>,
    ) -> anyhow::Result<RecipeCatalog> {
        self.resolve_recipe_catalog(|| {
            VerificationRecipes::discover_for_profile(
                workspace,
                python_override.or_else(|| {
                    self.environment
                        .get(tool_runtime::PYTHON_EXECUTABLE_ENV)
                        .map(String::as_str)
                }),
            )
        })
    }

    pub fn recipe_catalog_for_review(
        &self,
        workspace: &Path,
    ) -> anyhow::Result<VerificationRecipes> {
        let catalog = self.resolve_recipe_catalog(|| {
            Ok((
                VerificationRecipes::discover_without_processes(workspace)?,
                Vec::new(),
            ))
        })?;
        let python_override = self
            .environment
            .get(tool_runtime::PYTHON_EXECUTABLE_ENV)
            .cloned();
        Ok(catalog
            .recipes
            .with_offline_python_review(catalog.discovery.enabled, python_override))
    }

    fn resolve_recipe_catalog(
        &self,
        discover: impl FnOnce() -> Result<
            (VerificationRecipes, Vec<&'static str>),
            tool_runtime::VerificationDiscoveryError,
        >,
    ) -> anyhow::Result<RecipeCatalog> {
        let pinned = self.recipe_table()?;
        let mut discovery = RecipeDiscovery::default();
        if self.discover_project_recipes != Some(true) || self.has_exec_grants() {
            if self.discover_project_recipes == Some(true) {
                // The Core grant matches effective argv. Discovery must not
                // give an existing standing grant new automatic commands.
                discovery.issues.push("discovery_withheld_for_exec_grants");
            }
            return Ok(RecipeCatalog {
                recipes: pinned,
                discovery,
            });
        }
        discovery.enabled = true;
        let (available, issues) = discover()?;
        discovery.issues = issues;
        let mut merged = pinned.as_slice().to_vec();
        for recipe in available.as_slice() {
            if pinned.get(&recipe.id).is_some() {
                continue;
            }
            if merged.len() == MAX_VERIFICATION_RECIPES {
                discovery.issues.push("recipe_catalog_at_capacity");
                break;
            }
            discovery.discovered.push(available.fault_probe(recipe));
            merged.push(recipe.clone());
        }
        let recipes = VerificationRecipes::new(merged)
            .and_then(|table| table.with_domains(self.domains.clone()))
            .map_err(anyhow::Error::msg)?;
        Ok(RecipeCatalog { recipes, discovery })
    }

    fn has_exec_grants(&self) -> bool {
        self.grants
            .iter()
            .any(|grant| grant.target.exec_argv_prefix.is_some())
    }

    pub fn system_policy(
        &self,
        checkpoint: Option<&agent_runtime::RuntimeCheckpoint>,
    ) -> anyhow::Result<crate::SystemPolicy> {
        let pin = checkpoint.and_then(|saved| saved.run_metadata.system_policy_pin);
        let version = match (&self.policy_rollout, pin) {
            (Some(rollout), Some(pin)) => Some(
                rollout
                    .versions
                    .values()
                    .find(|version| version.sha256 == pin)
                    .context("saved policy version is absent from the operator rollout registry")?,
            ),
            (Some(rollout), None) if checkpoint.is_none() => {
                rollout.versions.get(&rollout.new_sessions)
            }
            _ => None,
        };
        let file = match version {
            Some(version) => version.file.as_deref(),
            None => self.system_policy_file.as_deref(),
        };
        let policy = crate::SystemPolicy::load(file, &[&self.workspace, &self.state_dir])?;
        if let Some(expected) = version.map(|version| version.sha256).or(pin) {
            if policy.digest() != expected {
                bail!("operator policy bytes differ from the approved policy digest");
            }
            return Ok(policy.pin_to_checkpoints());
        }
        Ok(policy)
    }
    /// Plan first, then apply once before creating any threads. No secret
    /// value is logged or copied into the Runtime/task configuration.
    pub fn environment_plan(&self) -> anyhow::Result<BTreeMap<String, String>> {
        let mut result = BTreeMap::new();
        if let Some(path) = &self.env_file {
            // Offline commands never enter this provider setup path.
            let source = path
                .canonicalize()
                .context("resolve explicit provider env file")?;
            if source.starts_with(effective_path(&self.workspace)?)
                || source.starts_with(effective_path(&self.state_dir)?)
            {
                bail!("credential env file must be outside the agent workspace and state");
            }
            let bytes = bounded_file(&source)?;
            let text = std::str::from_utf8(&bytes).context("env file must be UTF-8")?;
            for line in text.trim_start_matches('\u{feff}').lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let line = line.strip_prefix("export ").unwrap_or(line);
                if let Some((name, value)) = line.split_once('=') {
                    let name = name.trim();
                    if provider_key(name) {
                        let value = value.trim().trim_matches(['\'', '"']);
                        if value.len() > 8192 || value.contains('\0') {
                            bail!("invalid value length in provider env file");
                        }
                        result.insert(name.to_owned(), value.to_owned());
                    }
                }
            }
        }
        result.extend(self.environment.clone());
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tool_exclusions_are_optional_bounded_and_cannot_hide_required_tools() {
        let dir = tempfile::tempdir().unwrap();
        let mut raw = value(dir.path());
        let default: Settings = serde_json::from_value(raw.clone()).unwrap();
        assert!(default.disabled_tools.is_empty());
        raw["disabled_tools"] = serde_json::json!(["edit.patch", "edit.replace"]);
        let valid: Settings = serde_json::from_value(raw.clone()).unwrap();
        valid.validate().unwrap();
        for field in ["required_tools", "always_loaded_tools"] {
            let mut conflict = raw.clone();
            conflict[field] = serde_json::json!(["edit.patch"]);
            assert!(
                serde_json::from_value::<Settings>(conflict)
                    .unwrap()
                    .validate()
                    .is_err()
            );
        }
        raw["disabled_tools"] = serde_json::json!(["../escape"]);
        assert!(
            serde_json::from_value::<Settings>(raw)
                .unwrap()
                .validate()
                .is_err()
        );
    }
    #[test]
    fn transport_retry_default_is_three_with_explicit_zero_and_bounded_override() {
        let dir = tempfile::tempdir().unwrap();
        let mut raw = value(dir.path());
        assert_eq!(
            serde_json::from_value::<Settings>(raw.clone())
                .unwrap()
                .transport_recoveries,
            3
        );
        for accepted in [0, 3, 8] {
            raw["transport_recoveries"] = serde_json::json!(accepted);
            assert!(
                serde_json::from_value::<Settings>(raw.clone())
                    .unwrap()
                    .validate()
                    .is_ok()
            );
        }
        raw["transport_recoveries"] = serde_json::json!(9);
        assert!(
            serde_json::from_value::<Settings>(raw)
                .unwrap()
                .validate()
                .is_err()
        );
    }
    fn value(dir: &Path) -> serde_json::Value {
        serde_json::json!({"schema":"agent.session.v1","workspace":dir.join("project"),"state_dir":dir.join("state"),"max_decisions":10,"timeout_secs":60})
    }
    #[test]
    fn settings_refuse_mutable_policy_sources_secrets_and_undeclared_completion() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = value(dir.path());
        let s: Settings = serde_json::from_value(v.clone()).unwrap();
        assert!(s.validate().is_ok());
        v["environment"] = serde_json::json!({"OPENAI_API_KEY":"synthetic-secret"});
        assert!(
            serde_json::from_value::<Settings>(v.clone())
                .unwrap()
                .validate()
                .is_err()
        );
        v = value(dir.path());
        v["require_verified_completion"] = serde_json::json!(true);
        assert!(
            serde_json::from_value::<Settings>(v)
                .unwrap()
                .validate()
                .is_err()
        );
        let project = dir.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let path = project.join("settings.json");
        std::fs::write(&path, serde_json::to_vec(&value(dir.path())).unwrap()).unwrap();
        assert!(Settings::load(&path).is_err());
        let mut v = value(dir.path());
        v["state_dir"] = serde_json::json!(project.join("runtime"));
        assert!(
            serde_json::from_value::<Settings>(v)
                .unwrap()
                .validate()
                .is_err()
        );
    }
    #[test]
    fn env_planning_is_literal_bounded_and_does_not_import_application_settings() {
        let dir = tempfile::tempdir().unwrap();
        let env = dir.path().join("provider.env");
        std::fs::write(&env,"OPENAI_API_KEY=synthetic-secret\nMYSQL_PASSWORD=excluded\nPATH=excluded\nOPENAI_MODEL=first\n").unwrap();
        let mut v = value(dir.path());
        v["env_file"] = serde_json::json!(env);
        v["environment"] = serde_json::json!({"OPENAI_MODEL":"second"});
        let s: Settings = serde_json::from_value(v).unwrap();
        s.validate().unwrap();
        let plan = s.environment_plan().unwrap();
        assert_eq!(plan["OPENAI_MODEL"], "second");
        assert_eq!(plan["OPENAI_API_KEY"], "synthetic-secret");
        assert!(!plan.contains_key("PATH"));
        assert!(!plan.contains_key("MYSQL_PASSWORD"));
    }

    #[test]
    fn session_can_opt_into_the_handoff_window_without_changing_its_task_cap() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = value(dir.path());
        config["environment"] = serde_json::json!({"FOCUS_AGENT_HANDOFF_RESERVE":"1", "FOCUS_AGENT_INDEPENDENT_HANDOFF":"1","FOCUS_AGENT_HANDOFF_CHOICE":"1", "FOCUS_AGENT_DECISION_BASIS":"1"});
        let settings: Settings = serde_json::from_value(config).unwrap();
        settings.validate().unwrap();
        assert_eq!(
            settings.environment_plan().unwrap()["FOCUS_AGENT_HANDOFF_RESERVE"],
            "1"
        );
        assert_eq!(
            settings.environment_plan().unwrap()["FOCUS_AGENT_HANDOFF_CHOICE"],
            "1"
        );
        assert_eq!(
            settings.environment_plan().unwrap()["FOCUS_AGENT_DECISION_BASIS"],
            "1"
        );
        assert_eq!(settings.max_decisions, 10);
    }

    #[test]
    fn settings_load_without_provider_files_and_opening_still_checks_their_location() {
        let dir = tempfile::tempdir().unwrap();
        let settings_file = dir.path().join("operator.json");
        let mut raw = value(dir.path());
        raw["env_file"] = serde_json::json!(dir.path().join("missing.env"));
        std::fs::write(&settings_file, serde_json::to_vec(&raw).unwrap()).unwrap();
        let settings = Settings::load(&settings_file).unwrap();
        assert!(settings.environment_plan().is_err());

        let workspace = dir.path().join("project");
        std::fs::create_dir(&workspace).unwrap();
        let inside = workspace.join("provider.env");
        std::fs::write(&inside, "OPENAI_API_KEY=synthetic-secret").unwrap();
        raw["env_file"] = serde_json::json!(inside);
        std::fs::write(&settings_file, serde_json::to_vec(&raw).unwrap()).unwrap();
        let settings = Settings::load(&settings_file).unwrap();
        assert!(
            settings
                .environment_plan()
                .unwrap_err()
                .to_string()
                .contains("outside the agent workspace")
        );
    }

    #[test]
    fn python_override_uses_the_product_key_in_json_and_env_file() {
        let dir = tempfile::tempdir().unwrap();
        let env = dir.path().join("provider.env");
        let key = tool_runtime::PYTHON_EXECUTABLE_ENV;
        std::fs::write(&env, format!("{key}=from-file\n")).unwrap();
        let mut raw = value(dir.path());
        raw["env_file"] = serde_json::json!(env);
        let settings: Settings = serde_json::from_value(raw.clone()).unwrap();
        settings.validate().unwrap();
        assert_eq!(settings.environment_plan().unwrap()[key], "from-file");
        raw["environment"] = serde_json::json!({key: "from-json"});
        let settings: Settings = serde_json::from_value(raw.clone()).unwrap();
        settings.validate().unwrap();
        assert_eq!(settings.environment_plan().unwrap()[key], "from-json");
        let plan = settings.environment_plan().unwrap();
        assert!(
            matches!(
                tool_runtime::resolve_python_interpreter_value(key, plan[key].clone().into()),
                Err(tool_runtime::PythonInterpreterError::ExplicitInvalid { variable, .. }) if variable == key
            ),
            "the planned override reaches the real resolver and never falls back to machine defaults"
        );
        raw["environment"] = serde_json::json!({"AGENT_PYTHON_EXECUTABLE": "unused"});
        assert!(
            serde_json::from_value::<Settings>(raw)
                .unwrap()
                .validate()
                .is_err()
        );
    }
}
