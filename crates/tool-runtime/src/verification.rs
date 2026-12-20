//! Host-owned verification recipes.
//!
//! A recipe is discovered or installed by the trusted composition root. The
//! model sees only its bounded id/description and cannot supply argv, cwd or
//! environment. The same immutable set produces both the tool implementation
//! and the Core host-effect policy, preventing authority/execution drift.

use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};

use agent_contracts::{
    HostEffectBinding, HostExecRecipe, HostToolPolicy, RuntimeFactsView,
    VerificationCoverageDeclaration, VerificationReuse,
};
use agent_workspace::Workspace;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub(crate) mod python_unittest;

use crate::{
    PYTHON_EXECUTABLE_ENV, PythonInterpreterError, VerificationResources, VerificationSandbox,
    resolve_python_interpreter,
};

pub const VERIFY_RUN_TOOL_NAME: &str = "verify.run";
pub(crate) const VERIFICATION_CASES_ENV: &str = "AGENT_VERIFICATION_CASES";
const NODE_COMPARISON_ID: &str = "node.compare";
const NODE_COMPARISON_SCRIPT: &str = include_str!("node_comparison.cjs");
const NODE_COMPARISON_V4_SHA256: &str =
    "c62206f7185f1cd27c121403d407d4ff6ea3c9f6dbe20288c3aade8d8865c9d7";
pub(crate) const VERIFICATION_BASELINE_ENV: &str = "AGENT_VERIFICATION_BASELINE";
pub use agent_contracts::MAX_VERIFICATION_RECIPES;
const MAX_RECIPE_ID_BYTES: usize = 96;
const MAX_RECIPE_DESCRIPTION_BYTES: usize = agent_contracts::MAX_VERIFICATION_RECIPE_PURPOSE_BYTES;
const MAX_PACKAGE_JSON_BYTES: u64 = 256 * 1024;
const MAX_DISCOVERY_DIR_ENTRIES: usize = 256;
const MAX_IDENTITY_ENV_VARS: usize = 512;
const MAX_IDENTITY_ENV_BYTES: usize = 256 * 1024;
const MAX_EXACT_INPUTS: usize = 32;
const MAX_EXACT_INPUT_BYTES: u64 = 16 * 1024 * 1024;
const MAX_WORKSPACE_SNAPSHOT_ENTRIES: usize = 4096;

/// Select one integration target under an operator-installed Cargo test recipe.
/// The target can be created later in the task. Cargo resolves the target at
/// invocation, using the same workspace, toolchain and containment as its base.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CargoIntegrationTarget {
    pub base_recipe: String,
    pub package: String,
    pub target: String,
}

fn cargo_executable(program: &str) -> bool {
    Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            name.eq_ignore_ascii_case("cargo") || name.eq_ignore_ascii_case("cargo.exe")
        })
}

fn cargo_selector(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

impl CargoIntegrationTarget {
    fn recipe(&self, base: &VerificationRecipe) -> Result<VerificationRecipe, String> {
        if !cargo_selector(&self.package) || !cargo_selector(&self.target) {
            return Err("Cargo integration package and target must be exact Cargo names".into());
        }
        let [cargo, subcommand, flags @ ..] = base.argv.as_slice() else {
            return Err("Cargo integration base must run cargo test".into());
        };
        if !cargo_executable(cargo) || subcommand != "test" {
            return Err("Cargo integration base must run cargo test".into());
        }

        let mut argv = vec![cargo.clone(), subcommand.clone()];
        let mut flags = flags.iter();
        while let Some(flag) = flags.next() {
            match flag.as_str() {
                "--workspace" | "--lib" | "--tests" => {}
                "--locked"
                | "--offline"
                | "--frozen"
                | "--release"
                | "--no-default-features"
                | "--all-features"
                | "--quiet" => argv.push(flag.clone()),
                "-j" | "--jobs" => {
                    let jobs = flags
                        .next()
                        .filter(|jobs| jobs.parse::<u16>().is_ok_and(|n| n > 0))
                        .ok_or("Cargo integration base requires a positive job count")?;
                    argv.extend([flag.clone(), jobs.clone()]);
                }
                _ => {
                    return Err(format!(
                        "unsupported Cargo integration base argument {flag:?}"
                    ));
                }
            }
        }
        argv.extend([
            "-p".into(),
            self.package.clone(),
            "--test".into(),
            self.target.clone(),
        ]);
        let mut recipe = base.clone();
        recipe.id = format!("rust.integration.{}:{}", self.package, self.target);
        recipe.description = format!(
            "Run Cargo integration test {}::{}",
            self.package, self.target
        );
        recipe.revision = "cargo-integration-v1".into();
        recipe.argv = argv;
        // A narrowed input scope cannot inherit the base's proof declaration.
        recipe.reuse = VerificationReuse::TaskScoped;
        recipe.exact_inputs.clear();
        recipe.coverage_domain = None;
        recipe.exact_workspace_snapshot = false;
        recipe.validate()?;
        Ok(recipe)
    }
}

/// Coverage selected by the command, independent of its eventual result.
#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RecipeCoverage<'a> {
    Compile,
    UnitTests,
    IntegrationTest {
        package: Option<&'a str>,
        target: &'a str,
    },
    TestSuite,
    DeclaredCommand,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerificationPrerequisites {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workspace_fixtures: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub nested_process_groups: bool,
}

impl VerificationPrerequisites {
    fn is_empty(&self) -> bool {
        self.workspace_fixtures.is_empty() && !self.nested_process_groups
    }
}

impl RecipeCoverage<'_> {
    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Compile => "compile",
            Self::UnitTests => "library unit tests",
            Self::IntegrationTest { .. } => "integration target",
            Self::TestSuite => "test suite",
            Self::DeclaredCommand => "declared command",
        }
    }
}

/// One immutable process verification recipe. Construction validates the
/// same process bounds used by `process.run`; callers cannot smuggle an
/// unbounded catalog into the model/tool boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationRecipe {
    pub id: String,
    pub description: String,
    pub revision: String,
    /// Exact PASS reuse is an explicit host assertion, never inferred from a
    /// command name. Discovered general test runners remain TaskScoped;
    /// side-effect-contained deterministic recipes may opt in.
    pub reuse: VerificationReuse,
    /// Host assertion that the recipe cannot modify source/workspace inputs;
    /// generated output is confined to ignored/runtime paths. General test
    /// runners default false and keep conservative Unknown invalidation.
    pub source_read_only: bool,
    /// Supply bounded model-selected cases as data to this read-only recipe.
    /// The host still fixes the executable, arguments and working directory.
    #[serde(default, skip_serializing_if = "is_false")]
    pub accepts_cases: bool,
    /// Explicit source inputs for exact recipes. Empty is valid for a
    /// workspace-independent probe such as `compiler --version`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exact_inputs: Vec<String>,
    /// Host-declared coverage domain: what a PASS of this recipe proves,
    /// shared by all sibling recipes the host lists in one equivalence
    /// class. `None` keeps the recipe exact-only. Declared only by the
    /// host table; never model-authorable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage_domain: Option<String>,
    /// Hash the complete bounded workspace file set (excluding runtime and
    /// VCS state) for exact identity. This is intentionally separate from
    /// `exact_inputs`: a compiler target may load sibling modules that are not
    /// explicit in argv.
    #[serde(default, skip_serializing_if = "is_false")]
    pub exact_workspace_snapshot: bool,
    pub argv: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "VerificationSandbox::is_default")]
    pub sandbox: VerificationSandbox,
    /// Additional host-declared inputs for the read-confined profile.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sandbox_read_roots: Vec<PathBuf>,
    /// Optional kernel limits for this verification invocation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<VerificationResources>,
    pub timeout_ms: u64,
    #[serde(default, skip_serializing_if = "VerificationPrerequisites::is_empty")]
    pub prerequisites: VerificationPrerequisites,
}

impl VerificationRecipe {
    /// The product entry opts a Node project into this fixed verifier. Project
    /// files and model arguments cannot supply its program or command line.
    pub fn node_comparison() -> Option<Self> {
        let sandbox = if cfg!(windows) {
            VerificationSandbox::WindowsOfflineReadConfined
        } else if cfg!(all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )) {
            VerificationSandbox::LinuxOfflineReadConfined
        } else {
            return None;
        };
        let mut recipe = Self::new(
            NODE_COMPARISON_ID,
            "Compare selected Node inputs with the Task baseline; use concrete cases and rerun failed assertions after edits.",
            "node-compare-v5",
            vec![
                "node".into(),
                "--permission".into(),
                // The trusted driver starts the sandboxed workers. Their own
                // flags leave worker creation disabled in project code.
                "--disable-warning=SecurityWarning".into(),
                "--allow-worker".into(),
                "--allow-fs-read=*".into(),
                // Both trees are verified copies. The loader need not
                // enumerate their parent directories in the sandbox.
                "--preserve-symlinks".into(),
                "--preserve-symlinks-main".into(),
                "--eval".into(),
                NODE_COMPARISON_SCRIPT.into(),
            ],
        ).expect("packaged Node comparison recipe");
        recipe.sandbox = sandbox;
        recipe.source_read_only = true;
        recipe.accepts_cases = true;
        recipe.timeout_ms = 35_000;
        Some(recipe)
    }

    pub fn uses_project_baseline(&self) -> bool {
        self.id == NODE_COMPARISON_ID && Self::node_comparison().as_ref() == Some(self)
    }

    /// Only complete shapes written by the previous default profile
    /// generator are eligible for migration. An id alone is never ownership.
    pub fn is_legacy_detected_recipe(&self) -> bool {
        let id = self.id.as_str();
        let recipe = match id {
            "python.pytest" => self
                .argv
                .first()
                .filter(|program| Path::new(program).is_absolute())
                .and_then(|program| pytest_recipe(program)),
            "node.test.npm" | "node.test.pnpm" | "node.test.yarn" => legacy_node_recipe(self),
            "cmake.ctest" => ctest_recipe(false),
            _ => manifest_recipe(id).or_else(|| {
                let relative = id.strip_prefix("rust.compile-tests:")?;
                let file = relative.strip_prefix("src/")?;
                if file.contains(['/', '\\']) || !file.ends_with(".rs") {
                    return None;
                }
                standalone_rust_recipe(relative)
            }),
        };
        recipe.as_ref() == Some(self)
    }

    fn refresh_packaged_node_comparison(&mut self) {
        if self.id != NODE_COMPARISON_ID || self.revision != "node-compare-v4" {
            return;
        }
        let Some(script) = self.argv.last() else {
            return;
        };
        if format!("{:x}", Sha256::digest(script.as_bytes())) != NODE_COMPARISON_V4_SHA256 {
            return;
        }
        let Some(current) = Self::node_comparison() else {
            return;
        };
        // Operator profiles embedded the packaged driver. Upgrade the exact
        // previous recipe, including its policy, when reading the table.
        let mut previous = current.clone();
        previous.revision.clone_from(&self.revision);
        previous.argv.pop();
        previous.argv.push(script.clone());
        if *self == previous {
            *self = current;
        }
    }

    pub(crate) fn check_fixtures(&self, workspace: &Workspace) -> agent_contracts::AgentResult<()> {
        for path in &self.prerequisites.workspace_fixtures {
            let ready = workspace
                .confined_open_read_sync(Path::new(path))
                .is_ok_and(|file| file.metadata().is_ok_and(|meta| meta.is_file()));
            if !ready {
                return Err(agent_contracts::AgentError::InvalidRequest(format!(
                    "verification recipe {:?} requires workspace fixture {:?}",
                    self.id, path
                )));
            }
        }
        Ok(())
    }

    pub fn coverage(&self) -> RecipeCoverage<'_> {
        let [program, command, args @ ..] = self.argv.as_slice() else {
            return RecipeCoverage::DeclaredCommand;
        };
        if !cargo_executable(program) {
            return RecipeCoverage::DeclaredCommand;
        }
        if command == "check" {
            return RecipeCoverage::Compile;
        }
        if command != "test" {
            return RecipeCoverage::DeclaredCommand;
        }
        let args = &args[..args
            .iter()
            .position(|arg| arg == "--")
            .unwrap_or(args.len())];
        if args.iter().any(|arg| arg == "--no-run") {
            return RecipeCoverage::Compile;
        }
        let selector = |key| {
            args.windows(2)
                .find(|pair| pair[0] == key)
                .map(|pair| pair[1].as_str())
        };
        if let Some(target) = selector("--test") {
            return RecipeCoverage::IntegrationTest {
                package: selector("-p").or_else(|| selector("--package")),
                target,
            };
        }
        if args.iter().any(|arg| arg == "--lib")
            && !args.iter().any(|arg| {
                matches!(
                    arg.as_str(),
                    "--tests"
                        | "--all-targets"
                        | "--bins"
                        | "--examples"
                        | "--benches"
                        | "--doc"
                        | "--bin"
                        | "--example"
                        | "--bench"
                )
            })
        {
            return RecipeCoverage::UnitTests;
        }
        RecipeCoverage::TestSuite
    }

    pub fn new(
        id: impl Into<String>,
        description: impl Into<String>,
        revision: impl Into<String>,
        argv: Vec<String>,
    ) -> Result<Self, String> {
        let recipe = Self {
            id: id.into(),
            description: description.into(),
            revision: revision.into(),
            reuse: VerificationReuse::TaskScoped,
            source_read_only: false,
            accepts_cases: false,
            coverage_domain: None,
            exact_inputs: Vec::new(),
            exact_workspace_snapshot: false,
            argv,
            cwd: None,
            env: BTreeMap::new(),
            sandbox: VerificationSandbox::default(),
            sandbox_read_roots: Vec::new(),
            resources: None,
            timeout_ms: 120_000,
            prerequisites: VerificationPrerequisites::default(),
        };
        recipe.validate()?;
        Ok(recipe)
    }

    pub fn with_cwd(mut self, cwd: impl Into<String>) -> Result<Self, String> {
        self.cwd = Some(cwd.into());
        self.validate()?;
        Ok(self)
    }

    pub fn with_exact_current_world_reuse(mut self) -> Self {
        self.reuse = VerificationReuse::ExactCurrentWorld;
        self.source_read_only = true;
        self
    }

    pub fn with_exact_inputs(mut self, inputs: Vec<String>) -> Result<Self, String> {
        self.exact_inputs = inputs;
        self.validate()?;
        Ok(self)
    }

    pub fn with_exact_workspace_snapshot(mut self) -> Result<Self, String> {
        self.exact_workspace_snapshot = true;
        self.validate()?;
        Ok(self)
    }

    pub(crate) fn verification_source_scope(&self) -> agent_contracts::VerificationSourceScope {
        use agent_contracts::VerificationSourceScope;
        if self.id == "cmake.ctest" && ctest_recipe(true).as_ref() == Some(self) {
            VerificationSourceScope::CtestBuild
        } else {
            VerificationSourceScope::Project
        }
    }

    /// Declare the coverage domain this recipe proves. Only exact,
    /// source-read-only recipes may join a domain: domain-equivalent reuse
    /// extends exact-current identity, never widens its preconditions.
    pub fn with_coverage_domain(mut self, domain: impl Into<String>) -> Result<Self, String> {
        self.coverage_domain = Some(domain.into());
        if self.reuse != VerificationReuse::ExactCurrentWorld || !self.source_read_only {
            return Err(
                "coverage domains require source-read-only ExactCurrentWorld recipes".into(),
            );
        }
        self.validate()?;
        Ok(self)
    }

    pub fn validate(&self) -> Result<(), String> {
        self.sandbox.validate_platform()?;
        if self.prerequisites.nested_process_groups
            && matches!(
                self.sandbox,
                VerificationSandbox::LinuxOffline | VerificationSandbox::LinuxOfflineReadConfined
            )
        {
            return Err(format!(
                "verification recipe {:?} requires nested process groups unavailable in its Linux offline profile",
                self.id
            ));
        }
        if self.prerequisites.workspace_fixtures.len() > 16
            || self.prerequisites.workspace_fixtures.iter().any(|name| {
                name.is_empty()
                    || name.len() > 512
                    || Path::new(name)
                        .components()
                        .any(|component| !matches!(component, std::path::Component::Normal(_)))
            })
        {
            return Err(
                "verification fixtures must be bounded workspace-relative file paths".into(),
            );
        }
        if self.reuse == VerificationReuse::ExactCurrentWorld
            && !self.exact_workspace_snapshot
            && self
                .prerequisites
                .workspace_fixtures
                .iter()
                .any(|path| !self.exact_inputs.contains(path))
        {
            return Err("verification fixtures must be part of the exact input identity".into());
        }
        self.sandbox.validate_read_roots(&self.sandbox_read_roots)?;
        if let Some(resources) = self.resources {
            resources.validate(self.sandbox)?;
        }
        if self.id.trim().is_empty() || self.id.len() > MAX_RECIPE_ID_BYTES {
            return Err(format!(
                "verification recipe id must contain 1..={MAX_RECIPE_ID_BYTES} bytes"
            ));
        }
        if self.reuse == VerificationReuse::ExactCurrentWorld && !self.source_read_only {
            return Err(
                "ExactCurrentWorld verification recipes must assert source_read_only".into(),
            );
        }
        if self.accepts_cases
            && (self.reuse != VerificationReuse::TaskScoped
                || !self.source_read_only
                || self
                    .env
                    .keys()
                    .any(|name| name.eq_ignore_ascii_case(VERIFICATION_CASES_ENV)))
        {
            return Err("verification cases require a source-read-only task-scoped recipe and a reserved cases environment key".into());
        }
        if self.exact_workspace_snapshot
            && (self.reuse != VerificationReuse::ExactCurrentWorld || !self.source_read_only)
        {
            return Err(
                "exact workspace snapshots require source-read-only ExactCurrentWorld reuse".into(),
            );
        }
        if self.description.trim().is_empty()
            || self.description.len() > MAX_RECIPE_DESCRIPTION_BYTES
        {
            return Err(format!(
                "verification recipe description must contain 1..={MAX_RECIPE_DESCRIPTION_BYTES} bytes"
            ));
        }
        if self.revision.trim().is_empty() || self.revision.len() > 96 {
            return Err("verification recipe revision must contain 1..=96 bytes".into());
        }
        if let Some(domain) = self.coverage_domain.as_deref()
            && (domain.trim().is_empty() || domain.len() > MAX_RECIPE_ID_BYTES)
        {
            return Err(format!(
                "coverage domain must contain 1..={MAX_RECIPE_ID_BYTES} bytes"
            ));
        }
        if self.argv.is_empty() || self.argv.len() > 64 {
            return Err("verification recipe argv must contain 1..=64 arguments".into());
        }
        if self
            .argv
            .iter()
            .any(|arg| arg.is_empty() || arg.chars().count() > 16_384)
        {
            return Err(
                "verification recipe argv entries must contain 1..=16384 characters".into(),
            );
        }
        if self.env.len() + usize::from(self.accepts_cases) > 64
            || self.env.iter().any(|(key, value)| {
                key.is_empty() || key.len() > 256 || value.chars().count() > 16_384
            })
            || self
                .env
                .iter()
                .map(|(key, value)| key.len().saturating_add(value.len()))
                .sum::<usize>()
                > 64 * 1024
        {
            return Err("verification recipe env exceeds process bounds".into());
        }
        if let Some(cwd) = self.cwd.as_deref() {
            let path = Path::new(cwd);
            if cwd.trim().is_empty()
                || path.is_absolute()
                || path.components().any(|component| {
                    matches!(
                        component,
                        std::path::Component::ParentDir | std::path::Component::Prefix(_)
                    )
                })
            {
                return Err(
                    "verification recipe cwd must be a confined workspace-relative path".into(),
                );
            }
        }
        if self.exact_inputs.len() > MAX_EXACT_INPUTS
            || self.exact_inputs.iter().any(|input| {
                let path = Path::new(input);
                input.trim().is_empty()
                    || input.len() > 512
                    || path.is_absolute()
                    || path.components().any(|component| {
                        matches!(
                            component,
                            std::path::Component::ParentDir | std::path::Component::Prefix(_)
                        )
                    })
            })
        {
            return Err("verification exact_inputs exceed confined bounds".into());
        }
        if !(100..=120_000).contains(&self.timeout_ms) {
            return Err("verification recipe timeout_ms must be in 100..=120000".into());
        }
        Ok(())
    }
}

/// Sorted, deduplicated immutable recipe set shared by dispatcher and
/// authority policy construction.
#[derive(Debug, Clone, Default)]
pub struct VerificationRecipes {
    recipes: Vec<VerificationRecipe>,
    domains: Vec<VerificationCoverageDomain>,
    declarations: Vec<VerificationCoverageDeclaration>,
    offline_python_review: bool,
    offline_python_override: Option<String>,
}

/// Discovery can fail before any model-visible recipe is published. In
/// particular, a Python project never receives a recipe backed by an
/// unresolved command name or the Windows Store launcher stub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerificationDiscoveryError {
    PythonInterpreter(PythonInterpreterError),
    InvalidCatalog(String),
}

impl std::fmt::Display for VerificationDiscoveryError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PythonInterpreter(error) => error.fmt(formatter),
            Self::InvalidCatalog(error) => {
                write!(formatter, "verification_recipe_discovery_failed: {error}")
            }
        }
    }
}

impl std::error::Error for VerificationDiscoveryError {}

const MAX_COVERAGE_DOMAINS: usize = 8;
const MAX_CLASS_MEMBERS: usize = 8;

/// One host-declared equivalence class: recipes whose PASS facts are
/// mutually acceptable proofs of the same coverage. Membership is an
/// explicit host assertion evaluated against the current composition; it is
/// never inferred from command text and never checkpointed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationCoverageDomain {
    pub domain_id: String,
    /// Bumped when the meaning of the domain changes; older facts then
    /// never reuse across the bump.
    pub declaration_revision: u64,
    /// Exact recipe ids in this class. Every id must be registered as a
    /// source-read-only exact recipe declaring this same domain.
    pub members: Vec<String>,
}

impl VerificationRecipes {
    pub fn with_cargo_integration_targets(
        self,
        targets: &[CargoIntegrationTarget],
    ) -> Result<Self, String> {
        if targets.is_empty() {
            return Ok(self);
        }
        if targets.len() + self.recipes.len() > MAX_VERIFICATION_RECIPES {
            return Err(format!(
                "at most {MAX_VERIFICATION_RECIPES} verification recipes may be registered"
            ));
        }
        let mut added = Vec::with_capacity(targets.len());
        for target in targets {
            let base = self.get(&target.base_recipe).ok_or_else(|| {
                format!(
                    "unknown Cargo integration base recipe {:?}",
                    target.base_recipe
                )
            })?;
            added.push(target.recipe(base)?);
        }
        let offline_python_review = self.offline_python_review;
        let offline_python_override = self.offline_python_override;
        let mut rebuilt = Self::new(self.recipes.into_iter().chain(added).collect())?
            .with_domains(self.domains)?;
        rebuilt.offline_python_review = offline_python_review;
        rebuilt.offline_python_override = offline_python_override;
        Ok(rebuilt)
    }

    pub fn inventory(&self) -> serde_json::Value {
        serde_json::Value::Array(
            self.recipes
                .iter()
                .map(|recipe| {
                    serde_json::json!({
                        "recipe_id": recipe.id,
                        "revision": recipe.revision,
                        "coverage": recipe.coverage(),
                        "sandbox": recipe.sandbox,
                        "source_read_only": recipe.source_read_only,
                        "prerequisites": recipe.prerequisites,
                    })
                })
                .collect(),
        )
    }

    pub fn new(mut recipes: Vec<VerificationRecipe>) -> Result<Self, String> {
        if recipes.len() > MAX_VERIFICATION_RECIPES {
            return Err(format!(
                "at most {MAX_VERIFICATION_RECIPES} verification recipes may be registered"
            ));
        }
        for recipe in &mut recipes {
            recipe.refresh_packaged_node_comparison();
            recipe.validate()?;
        }
        recipes.sort_by(|left, right| left.id.cmp(&right.id));
        if recipes.windows(2).any(|pair| pair[0].id == pair[1].id) {
            return Err("verification recipe ids must be unique".into());
        }
        Ok(Self {
            recipes,
            domains: Vec::new(),
            declarations: Vec::new(),
            offline_python_review: false,
            offline_python_override: None,
        })
    }

    /// Attach host-declared equivalence classes. Every member must already
    /// be registered as a source-read-only exact recipe declaring this
    /// domain; anything else fails closed at composition time.
    pub fn with_domains(
        mut self,
        mut domains: Vec<VerificationCoverageDomain>,
    ) -> Result<Self, String> {
        if domains.len() > MAX_COVERAGE_DOMAINS {
            return Err(format!("at most {MAX_COVERAGE_DOMAINS} coverage domains"));
        }
        for domain in &mut domains {
            if domain.domain_id.trim().is_empty() || domain.domain_id.len() > MAX_RECIPE_ID_BYTES {
                return Err(format!(
                    "coverage domain id must contain 1..={MAX_RECIPE_ID_BYTES} bytes"
                ));
            }
            if domain.declaration_revision == 0 {
                return Err("coverage domain declaration_revision must be >= 1".into());
            }
            if domain.members.is_empty() || domain.members.len() > MAX_CLASS_MEMBERS {
                return Err(format!(
                    "coverage domain members must contain 1..={MAX_CLASS_MEMBERS} recipe ids"
                ));
            }
            domain.members.sort();
            if domain.members.windows(2).any(|pair| pair[0] == pair[1]) {
                return Err("coverage domain members must be unique".into());
            }
            for member in &domain.members {
                let Some(recipe) = self.get(member) else {
                    return Err(format!(
                        "coverage domain member '{member}' is not a registered recipe"
                    ));
                };
                if recipe.reuse != VerificationReuse::ExactCurrentWorld
                    || !recipe.source_read_only
                    || recipe.coverage_domain.as_deref() != Some(domain.domain_id.as_str())
                {
                    return Err(format!(
                        "coverage domain member '{member}' must be an exact source-read-only recipe declaring '{}'",
                        domain.domain_id
                    ));
                }
            }
        }
        domains.sort_by(|left, right| left.domain_id.cmp(&right.domain_id));
        if domains
            .windows(2)
            .any(|pair| pair[0].domain_id == pair[1].domain_id)
        {
            return Err("coverage domain ids must be unique".into());
        }
        let declarations = domains
            .iter()
            .map(|domain| self.build_coverage_declaration(domain))
            .collect::<Result<Vec<_>, _>>()?;
        self.domains = domains;
        self.declarations = declarations;
        Ok(self)
    }

    pub fn domains(&self) -> &[VerificationCoverageDomain] {
        &self.domains
    }

    pub fn fault_probe(&self, recipe: &VerificationRecipe) -> agent_contracts::VerificationProbe {
        let domain = recipe
            .coverage_domain
            .as_deref()
            .and_then(|id| self.coverage_declaration(id));
        let mut value = serde_json::json!({"schema": "verification-fault-probe/v1", "recipe": recipe, "coverage": domain});
        recipe.sandbox.bind_policy_revision(&mut value);
        let canonical = agent_contracts::jcs_serialize(&value)
            .expect("validated recipe contains canonical JSON values");
        agent_contracts::VerificationProbe {
            recipe_id: recipe.id.clone(),
            recipe_revision: recipe.revision.clone(),
            definition_digest: format!("sha256-{:x}", Sha256::digest(canonical.as_bytes())),
        }
    }

    /// Bounded semantic projection consumed by Runtime's completion gate.
    /// The digest covers the canonical domain row and every complete member
    /// recipe, so reusing a revision while changing composition fails closed.
    pub fn coverage_declarations(&self) -> &[VerificationCoverageDeclaration] {
        &self.declarations
    }

    pub fn coverage_declaration(
        &self,
        domain_id: &str,
    ) -> Option<&VerificationCoverageDeclaration> {
        self.declarations
            .binary_search_by(|declaration| declaration.domain_id.as_str().cmp(domain_id))
            .ok()
            .map(|index| &self.declarations[index])
    }

    fn build_coverage_declaration(
        &self,
        domain: &VerificationCoverageDomain,
    ) -> Result<VerificationCoverageDeclaration, String> {
        let members = domain
            .members
            .iter()
            .map(|member| {
                self.get(member).cloned().ok_or_else(|| {
                    format!("coverage domain member '{member}' disappeared during projection")
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let value = serde_json::json!({
            "schema": "verification-coverage-declaration/v1",
            "domain_id": domain.domain_id,
            "declaration_revision": domain.declaration_revision,
            "members": members,
        });
        let canonical = agent_contracts::jcs_serialize(&value)
            .map_err(|error| format!("coverage declaration canonicalization failed: {error}"))?;
        let declaration = VerificationCoverageDeclaration {
            domain_id: domain.domain_id.clone(),
            declaration_revision: domain.declaration_revision,
            source_digest: agent_contracts::ContentDigest::sha256_bytes(canonical.as_bytes())
                .to_string(),
        };
        if !declaration.is_valid() {
            return Err("coverage declaration projection is invalid".into());
        }
        Ok(declaration)
    }

    /// Whether two (recipe id, revision) pairs sit in one currently declared
    /// class. Both revisions must match the current table entries, so a fact
    /// recorded under an older recipe revision never reuses across a recipe
    /// bump.
    pub fn same_declared_class(&self, left: (&str, &str), right: (&str, &str)) -> bool {
        let resolve = |id: &str, revision: &str| -> Option<&VerificationRecipe> {
            let recipe = self.get(id)?;
            (recipe.revision == revision).then_some(recipe)
        };
        let (Some(left), Some(right)) = (resolve(left.0, left.1), resolve(right.0, right.1)) else {
            return false;
        };
        let (Some(left_domain), Some(right_domain)) =
            (&left.coverage_domain, &right.coverage_domain)
        else {
            return false;
        };
        if left_domain != right_domain {
            return false;
        }
        self.domains.iter().any(|domain| {
            domain.domain_id == *left_domain
                && domain.members.iter().any(|member| member == &left.id)
                && domain.members.iter().any(|member| member == &right.id)
        })
    }

    pub fn discover(workspace: &Workspace) -> Result<Self, VerificationDiscoveryError> {
        Self::discover_at(workspace.root())
    }

    /// Inspect a project before creating a workspace store or starting an agent.
    pub fn discover_at(root: &Path) -> Result<Self, VerificationDiscoveryError> {
        Self::discover_project(root, false, false, || {
            resolve_python_interpreter(&[PYTHON_EXECUTABLE_ENV]).map(Some)
        })
    }

    /// Rebuild the managed profile's file-derived definitions without
    /// starting interpreter probes. Dynamic definitions can still be pinned
    /// by the caller, and offline review can later verify observed Python
    /// recipes against the project layout without spawning subprocesses.
    pub fn discover_without_processes(root: &Path) -> Result<Self, VerificationDiscoveryError> {
        Ok(Self::discover_project(root, false, true, || Ok(None))?
            .with_offline_python_review(true, None))
    }

    /// Control whether offline session review may verify observed Python
    /// recipes (`python.unittest` / `python.pytest`) from project files and a
    /// verified-on-disk executable without spawning any interpreter subprocess.
    pub fn with_offline_python_review(
        mut self,
        enabled: bool,
        python_override: Option<String>,
    ) -> Self {
        self.offline_python_review = enabled;
        self.offline_python_override = python_override.filter(|value| !value.trim().is_empty());
        self
    }

    pub fn offline_python_review_enabled(&self) -> bool {
        self.offline_python_review
    }

    /// Reconstruct a project-discovered Python recipe (`python.unittest` or
    /// `python.pytest`) purely from filesystem layout and an existing absolute
    /// executable path — never spawning a subprocess.
    ///
    /// An explicit `AGENT_PYTHON` override (from profile or environment) is
    /// authoritative and never falls back to `observed_executable`.
    pub fn with_discovered_python_for_review(
        self,
        root: &Path,
        recipe_id: &str,
        observed_executable: Option<&str>,
    ) -> Result<Self, VerificationDiscoveryError> {
        if !self.offline_python_review
            || !matches!(recipe_id, "python.unittest" | "python.pytest")
            || self.get(recipe_id).is_some()
        {
            return Ok(self);
        }
        let env_override = std::env::var(PYTHON_EXECUTABLE_ENV)
            .ok()
            .filter(|value| !value.trim().is_empty());
        let candidate = match self
            .offline_python_override
            .as_deref()
            .or(env_override.as_deref())
        {
            Some(explicit) => explicit,
            None => match observed_executable {
                Some(observed) => observed,
                None => return Ok(self),
            },
        };
        let Ok(python) = crate::PythonInterpreter::from_probed_executable(candidate.to_owned())
        else {
            return Ok(self);
        };
        let rebuilt_recipe = match recipe_id {
            "python.pytest" => {
                let pytest = root.join("pyproject.toml").is_file()
                    || root.join("pytest.ini").is_file()
                    || root.join("setup.cfg").is_file();
                if pytest {
                    pytest_recipe(python.executable())
                } else {
                    None
                }
            }
            "python.unittest" => {
                let unittest = python_unittest::discover_suite(root);
                if unittest.found {
                    python_unittest::recipe(&python)
                } else {
                    None
                }
            }
            _ => None,
        };
        let Some(recipe) = rebuilt_recipe else {
            return Ok(self);
        };
        if self.recipes.len() >= MAX_VERIFICATION_RECIPES {
            return Ok(self);
        }
        let domains = self.domains;
        let offline_python_review = self.offline_python_review;
        let offline_python_override = self.offline_python_override;
        let mut merged = self.recipes;
        merged.push(recipe);
        let mut table = Self::new(merged)
            .and_then(|catalog| catalog.with_domains(domains))
            .map_err(VerificationDiscoveryError::InvalidCatalog)?;
        table.offline_python_review = offline_python_review;
        table.offline_python_override = offline_python_override;
        Ok(table)
    }

    /// Caller-configured discovery without weakening the probe. This exists
    /// for hosts with a legacy, more specific override name; the first set
    /// variable remains authoritative and every value still has to resolve
    /// to a probed absolute Python 3 invocation path. Virtual-environment
    /// symlinks remain intact.
    pub fn discover_with_python_envs(
        workspace: &Workspace,
        explicit_env_vars: &[&str],
    ) -> Result<Self, VerificationDiscoveryError> {
        Self::discover_with_python_resolver(workspace, || {
            resolve_python_interpreter(explicit_env_vars)
        })
    }

    /// Discover recipes while delegating Python resolution to the host. The
    /// closure is called only for a workspace with a Python project marker,
    /// so a Rust-only workspace never acquires an unrelated interpreter
    /// prerequisite.
    pub fn discover_with_python_resolver<F>(
        workspace: &Workspace,
        resolve_python: F,
    ) -> Result<Self, VerificationDiscoveryError>
    where
        F: FnOnce() -> Result<crate::PythonInterpreter, PythonInterpreterError>,
    {
        Self::discover_project(workspace.root(), false, false, || {
            resolve_python().map(Some)
        })
    }

    /// Rebuild a managed profile's catalog from the current project. A failed
    /// optional interpreter probe must leave the other recipes available.
    pub fn discover_for_profile(
        root: &Path,
        python_override: Option<&str>,
    ) -> Result<(Self, Vec<&'static str>), VerificationDiscoveryError> {
        let mut issues = Vec::new();
        let unittest = python_unittest::discover_suite(root);
        if unittest.incomplete {
            issues.push("python_unittest_discovery_incomplete");
        }
        let catalog = Self::discover_project(root, unittest.found, true, || {
            match crate::python::resolve_project_python(root, python_override.map(Into::into)) {
                Ok(python) => Ok(Some(python)),
                Err(_) => {
                    issues.push("python_interpreter_unavailable");
                    Ok(None)
                }
            }
        })?;
        if unittest.found
            && catalog.get("python.unittest").is_none()
            && !issues.contains(&"python_interpreter_unavailable")
        {
            issues.push("python_unittest_runtime_unavailable");
        }
        Ok((catalog, issues))
    }

    fn discover_project<F>(
        root: &Path,
        has_unittest: bool,
        product_profile: bool,
        resolve_python: F,
    ) -> Result<Self, VerificationDiscoveryError>
    where
        F: FnOnce() -> Result<Option<crate::PythonInterpreter>, PythonInterpreterError>,
    {
        let mut recipes = Vec::new();
        let mut cargo_manifest = false;
        for (path, id) in MANIFEST_RECIPES {
            if root.join(path).is_file() {
                cargo_manifest |= id == "rust.workspace";
                recipes.extend(manifest_recipe(id));
            }
        }
        if !cargo_manifest {
            discover_standalone_rust(root, &mut recipes);
        }
        let package = package_manifest(root);
        if let Some(scripts) = package.as_ref().and_then(package_test_scripts) {
            let (id, description, argv): (&str, &str, Vec<String>) =
                if root.join("pnpm-lock.yaml").is_file() {
                    (
                        "node.test.pnpm",
                        "Run the package test script with pnpm",
                        vec!["pnpm".into(), "test".into()],
                    )
                } else if root.join("yarn.lock").is_file() {
                    (
                        "node.test.yarn",
                        "Run the package test script with Yarn",
                        vec!["yarn".into(), "test".into()],
                    )
                } else {
                    (
                        "node.test.npm",
                        "Run the package test script with npm",
                        vec!["npm".into(), "test".into()],
                    )
                };
            #[cfg(windows)]
            let (description, revision, argv) = if id == "node.test.npm" {
                match native_node_test_argv(root, scripts) {
                    Some(argv) => (
                        "Run the package's declared Node tests directly",
                        "node-test-windows-native-v1",
                        argv,
                    ),
                    None => (description, "node-test-v1", argv),
                }
            } else {
                (description, "node-test-v1", argv)
            };
            #[cfg(not(windows))]
            let revision = if id == "node.test.npm" && literal_node_test_paths(scripts).is_some() {
                "node-test-npm-native-v1"
            } else {
                "node-test-v1"
            };
            if let Ok(mut recipe) = VerificationRecipe::new(id, description, revision, argv) {
                if product_profile {
                    // Stamp the same manifest observation that selected argv.
                    // Changes to the script also matter for npm test.
                    let digest = format!(
                        "{:x}",
                        Sha256::digest(serde_json::to_vec(scripts).expect("JSON scripts"),)
                    );
                    recipe.revision.push('+');
                    recipe.revision.push_str(&digest[..16]);
                }
                recipes.push(recipe);
            }
        }
        let pytest = root.join("pyproject.toml").is_file()
            || root.join("pytest.ini").is_file()
            || root.join("setup.cfg").is_file();
        if (pytest || has_unittest)
            && let Some(python) =
                resolve_python().map_err(VerificationDiscoveryError::PythonInterpreter)?
        {
            if pytest {
                recipes.extend(pytest_recipe(python.executable()));
            }
            if has_unittest && let Some(recipe) = python_unittest::recipe(&python) {
                recipes.push(recipe);
            }
        }
        if product_profile
            && package.is_some()
            && recipes.len() < MAX_VERIFICATION_RECIPES
            && let Some(recipe) = VerificationRecipe::node_comparison()
        {
            recipes.push(recipe);
        }
        Self::new(recipes).map_err(VerificationDiscoveryError::InvalidCatalog)
    }

    pub fn as_slice(&self) -> &[VerificationRecipe] {
        &self.recipes
    }

    pub fn get(&self, id: &str) -> Option<&VerificationRecipe> {
        self.recipes
            .binary_search_by(|recipe| recipe.id.as_str().cmp(id))
            .ok()
            .map(|index| &self.recipes[index])
    }

    pub fn is_empty(&self) -> bool {
        self.recipes.is_empty()
    }

    /// Authority binding installed beside the builtin policy table. Only
    /// recipe id and exact argv cross into Core's policy snapshot.
    pub fn host_policy(&self) -> Option<HostToolPolicy> {
        (!self.is_empty()).then(|| HostToolPolicy {
            tool_name: VERIFY_RUN_TOOL_NAME.into(),
            binding: HostEffectBinding::ExecRecipe {
                recipe_arg: "recipe_id".into(),
                recipes: self
                    .recipes
                    .iter()
                    .map(|recipe| HostExecRecipe {
                        id: recipe.id.clone(),
                        argv: recipe.argv.clone(),
                    })
                    .collect(),
            },
        })
    }

    pub(crate) fn identity_material(
        &self,
        recipe: &VerificationRecipe,
        runtime_facts: &RuntimeFactsView,
        workspace_root: &Path,
        executable_identity: &str,
    ) -> Option<String> {
        let recipe_value = serde_json::to_value(recipe).ok()?;
        let canonical_recipe = agent_contracts::jcs_serialize(&recipe_value).ok()?;
        let recipe_digest = format!("sha256-{:x}", Sha256::digest(canonical_recipe.as_bytes()));
        let workspace_inputs = if recipe.exact_workspace_snapshot {
            Some(workspace_input_digest(workspace_root)?)
        } else {
            None
        };
        let domain_declaration = recipe
            .coverage_domain
            .as_deref()
            .and_then(|domain| self.coverage_declaration(domain));
        let mut value = serde_json::json!({
            "schema": "verification-recipe-identity/v2",
            "recipe": recipe_digest,
            "platform": runtime_facts.platform,
            "architecture": runtime_facts.architecture,
            "executable": executable_identity,
            "inherited_environment": verification_environment_digest(recipe)?,
            "exact_inputs": exact_input_digest(workspace_root, &recipe.exact_inputs)?,
            "workspace_inputs": workspace_inputs,
            "coverage_domain_declaration_revision": domain_declaration.map(|row| row.declaration_revision),
            "coverage_domain_source_digest": domain_declaration.map(|row| row.source_digest.as_str()),
        });
        recipe.sandbox.bind_policy_revision(&mut value);
        agent_contracts::jcs_serialize(&value).ok()
    }

    /// Identity over everything a coverage class holds constant across its
    /// members: platform, architecture, resolved executable, inherited
    /// environment, and the requesting recipe's *current* input digests.
    /// Only the per-recipe digest itself (id/argv/revision) is excluded —
    /// those differences are what declared membership forgives. Because the
    /// current input state is hashed fresh per request, any external input
    /// drift since the recorded PASS breaks the match and dispatches.
    pub(crate) fn class_shared_identity(
        &self,
        recipe: &VerificationRecipe,
        runtime_facts: &RuntimeFactsView,
        workspace_root: &Path,
        executable_identity: &str,
    ) -> Option<String> {
        let domain_declaration = recipe
            .coverage_domain
            .as_deref()
            .and_then(|domain| self.coverage_declaration(domain));
        let mut value = serde_json::json!({
            "schema": "verification-class-identity/v2",
            "platform": runtime_facts.platform,
            "architecture": runtime_facts.architecture,
            "executable": executable_identity,
            "inherited_environment": verification_environment_digest(recipe)?,
            "exact_inputs": exact_input_digest(workspace_root, &recipe.exact_inputs)?,
            "workspace_inputs": if recipe.exact_workspace_snapshot {
                Some(workspace_input_digest(workspace_root)?)
            } else {
                None
            },
            "coverage_domain_declaration_revision": domain_declaration.map(|row| row.declaration_revision),
            "coverage_domain_source_digest": domain_declaration.map(|row| row.source_digest.as_str()),
        });
        if !recipe.sandbox.is_default() {
            value["sandbox"] = serde_json::json!(recipe.sandbox);
            value["recipe_environment"] = serde_json::json!(recipe.env);
        }
        if let Some(resources) = recipe.resources {
            value["resources"] = serde_json::json!(resources);
        }
        recipe.sandbox.bind_policy_revision(&mut value);
        agent_contracts::jcs_serialize(&value).ok()
    }
}

/// One recipe's complete exact-identity inputs computed against the current
/// world. The dispatcher attribution and the host proof lane share this
/// single computation, so a host-issued PASS can never disagree with the
/// model-lane attribution for the same recipe.
pub(crate) struct RecipeExactIdentity {
    pub(crate) material: String,
    pub(crate) executable_identity: String,
}

/// Compute the exact-identity material and the executable identity for one
/// current-world recipe. `None` means exact equivalence cannot be captured
/// completely (non-exact reuse, oversized inherited environment, unreadable
/// or escaping inputs); callers must fail closed or downgrade, never invent
/// an identity.
pub(crate) fn recipe_exact_identity(
    recipes: &VerificationRecipes,
    recipe: &VerificationRecipe,
    workspace: &Workspace,
) -> Option<RecipeExactIdentity> {
    if recipe.reuse != VerificationReuse::ExactCurrentWorld {
        return None;
    }
    let cwd = recipe
        .cwd
        .as_deref()
        .map(|relative| workspace.root().join(relative))
        .unwrap_or_else(|| workspace.root().to_path_buf());
    let env: HashMap<String, String> = recipe
        .env
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let executable_identity =
        crate::tools::verification_executable_identity(&recipe.argv[0], &cwd, &env);
    let material = recipes.identity_material(
        recipe,
        &workspace.runtime_facts(),
        workspace.root(),
        &executable_identity,
    )?;
    Some(RecipeExactIdentity {
        material,
        executable_identity,
    })
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Hash the complete workspace input set for recipes whose compiler may load
/// transitive modules. The scan is deterministic, bounded and fail-closed:
/// links/reparse escapes, special files, unreadable entries or size/count
/// overflow disable exact reuse instead of producing a partial identity.
fn workspace_input_digest(root: &Path) -> Option<String> {
    let canonical_root = std::fs::canonicalize(root).ok()?;
    let mut pending = vec![root.to_path_buf()];
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    let mut entries_seen = 0usize;
    let mut declared_bytes = 0u64;

    while let Some(directory) = pending.pop() {
        let mut entries = std::fs::read_dir(directory)
            .ok()?
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            let path = entry.path();
            let relative = path.strip_prefix(root).ok()?;
            if relative.components().next().is_some_and(|component| {
                matches!(
                    component.as_os_str().to_str(),
                    Some(".git" | ".focus-agent")
                )
            }) {
                continue;
            }
            entries_seen = entries_seen.checked_add(1)?;
            if entries_seen > MAX_WORKSPACE_SNAPSHOT_ENTRIES {
                return None;
            }
            let file_type = entry.file_type().ok()?;
            if file_type.is_symlink() {
                return None;
            }
            let canonical = std::fs::canonicalize(&path).ok()?;
            if !canonical.starts_with(&canonical_root) {
                return None;
            }
            if file_type.is_dir() {
                pending.push(path);
            } else if file_type.is_file() {
                let metadata = entry.metadata().ok()?;
                declared_bytes = declared_bytes.checked_add(metadata.len())?;
                if declared_bytes > MAX_EXACT_INPUT_BYTES {
                    return None;
                }
                files.push((relative.to_string_lossy().replace('\\', "/"), path));
            } else {
                return None;
            }
        }
    }

    files.sort_by(|left, right| left.0.cmp(&right.0));
    let mut hasher = Sha256::new();
    let mut actual_bytes = 0u64;
    for (relative, path) in files {
        hasher.update(relative.as_bytes());
        hasher.update([0]);
        let body = hash_file_bounded(
            &path,
            &mut hasher,
            &mut actual_bytes,
            relative.ends_with(".rs"),
        )?;
        if relative.ends_with(".rs") && rust_source_has_external_input_directive(&body) {
            return None;
        }
        hasher.update([0xff]);
    }
    Some(format!("sha256-{:x}", hasher.finalize()))
}

/// `include*` and `#[path]` can make rustc read outside the workspace. False
/// positives only disable reuse, so this deliberately treats comments and
/// unusual whitespace conservatively rather than trying to parse Rust here.
fn rust_source_has_external_input_directive(body: &[u8]) -> bool {
    let compact = body
        .iter()
        .copied()
        .filter(|byte| !byte.is_ascii_whitespace())
        .collect::<Vec<_>>();
    compact
        .windows(b"include".len())
        .any(|row| row == b"include")
        || (compact.windows(2).any(|row| row == b"#[")
            && compact.windows(b"path".len()).any(|row| row == b"path"))
}

fn exact_input_digest(root: &Path, inputs: &[String]) -> Option<String> {
    let canonical_root = std::fs::canonicalize(root).ok()?;
    let mut hasher = Sha256::new();
    let mut declared_bytes = 0u64;
    let mut actual_bytes = 0u64;
    for relative in inputs {
        let path = root.join(relative);
        let metadata = std::fs::symlink_metadata(&path).ok()?;
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            return None;
        }
        let canonical = std::fs::canonicalize(&path).ok()?;
        if !canonical.starts_with(&canonical_root) {
            return None;
        }
        declared_bytes = declared_bytes.checked_add(metadata.len())?;
        if declared_bytes > MAX_EXACT_INPUT_BYTES {
            return None;
        }
        hasher.update(relative.as_bytes());
        hasher.update([0]);
        hash_file_bounded(&path, &mut hasher, &mut actual_bytes, false)?;
        hasher.update([0xff]);
    }
    Some(format!("sha256-{:x}", hasher.finalize()))
}

/// Stream one identity input into the digest while enforcing the aggregate
/// limit against bytes actually read, not only racy metadata observed before
/// the open. Rust source is captured only for the conservative directive
/// check; all other inputs stay constant-memory.
fn hash_file_bounded(
    path: &Path,
    hasher: &mut Sha256,
    actual_bytes: &mut u64,
    capture: bool,
) -> Option<Vec<u8>> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut captured = Vec::new();
    let mut buffer = [0u8; 16 * 1024];
    loop {
        let read = file.read(&mut buffer).ok()?;
        if read == 0 {
            break;
        }
        *actual_bytes = actual_bytes.checked_add(read as u64)?;
        if *actual_bytes > MAX_EXACT_INPUT_BYTES {
            return None;
        }
        hasher.update(&buffer[..read]);
        if capture {
            captured.extend_from_slice(&buffer[..read]);
        }
    }
    Some(captured)
}

/// Hash the complete inherited environment without copying any raw value
/// into attribution, events or checkpoints. A toolchain flag/proxy/runtime
/// change therefore creates a new exact-verification world.
fn inherited_environment_digest() -> Option<String> {
    let mut pairs = Vec::new();
    let mut total_bytes = 0usize;
    for (key, value) in std::env::vars_os() {
        if pairs.len() >= MAX_IDENTITY_ENV_VARS {
            return None;
        }
        let key = key.to_string_lossy().into_owned();
        let value = value.to_string_lossy().into_owned();
        total_bytes = total_bytes
            .saturating_add(key.len())
            .saturating_add(value.len());
        if total_bytes > MAX_IDENTITY_ENV_BYTES {
            return None;
        }
        pairs.push((key, value));
    }
    pairs.sort();
    let mut hasher = Sha256::new();
    for (key, value) in pairs {
        hasher.update(key.as_bytes());
        hasher.update([0]);
        hasher.update(value.as_bytes());
        hasher.update([0xff]);
    }
    Some(format!("sha256-{:x}", hasher.finalize()))
}

fn verification_environment_digest(recipe: &VerificationRecipe) -> Option<String> {
    match recipe.sandbox {
        VerificationSandbox::Host => inherited_environment_digest(),
        // Explicit overrides remain in the recipe digest. The scratch path
        // is fresh per invocation and does not name a project input.
        VerificationSandbox::LinuxOffline => Some("linux_offline_env_v1".into()),
        VerificationSandbox::LinuxOfflineReadConfined
        | VerificationSandbox::WindowsOfflineReadConfined => {
            let mut hasher = Sha256::new();
            let profile = if recipe.sandbox == VerificationSandbox::LinuxOfflineReadConfined {
                "linux_offline_read_confined_v1"
            } else {
                "windows_offline_read_confined_v1"
            };
            hasher.update(profile);
            for root in &recipe.sandbox_read_roots {
                let path = root.canonicalize().ok()?;
                let bytes = path.as_os_str().as_encoded_bytes();
                hasher.update((bytes.len() as u64).to_le_bytes());
                hasher.update(bytes);
            }
            Some(format!("sha256-{:x}", hasher.finalize()))
        }
    }
}

const MANIFEST_RECIPES: [(&str, &str); 3] = [
    ("Cargo.toml", "rust.workspace"),
    ("go.mod", "go.all"),
    ("CMakeLists.txt", "cmake.ctest"),
];

fn manifest_recipe(id: &str) -> Option<VerificationRecipe> {
    let (description, revision, argv): (_, _, &[&str]) = match id {
        "rust.workspace" => (
            "Run all Cargo workspace tests",
            "cargo-workspace-v1",
            &["cargo", "test", "--workspace"],
        ),
        "go.all" => (
            "Run all Go package tests",
            "go-all-v1",
            &["go", "test", "./..."],
        ),
        "cmake.ctest" => return ctest_recipe(true),
        _ => return None,
    };
    VerificationRecipe::new(
        id,
        description,
        revision,
        argv.iter().map(|s| (*s).to_owned()).collect(),
    )
    .ok()
}

fn ctest_recipe(strict: bool) -> Option<VerificationRecipe> {
    let mut argv = ["ctest", "--test-dir", "build", "--output-on-failure"]
        .map(String::from)
        .to_vec();
    let revision = if strict {
        argv.push("--no-tests=error".into());
        "cmake-ctest-v2"
    } else {
        "cmake-ctest-v1"
    };
    VerificationRecipe::new(
        "cmake.ctest",
        "Run CTest for the existing build directory",
        revision,
        argv,
    )
    .ok()
}

#[test]
fn ctest_discovery_adds_strict_empty_test_policy_without_claiming_custom_legacy_definitions() {
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("CMakeLists.txt"), "").unwrap();
    let table = VerificationRecipes::discover_without_processes(project.path()).unwrap();
    let current = table.get("cmake.ctest").unwrap();
    assert_eq!(current.revision, "cmake-ctest-v2");
    assert_eq!(current.argv.last().unwrap(), "--no-tests=error");
    assert!(!current.is_legacy_detected_recipe());

    let legacy = ctest_recipe(false).unwrap();
    assert!(legacy.is_legacy_detected_recipe());
    let mut pinned = legacy;
    pinned.timeout_ms = 1000;
    assert!(!pinned.is_legacy_detected_recipe());
}

fn pytest_recipe(program: &str) -> Option<VerificationRecipe> {
    VerificationRecipe::new(
        "python.pytest",
        "Run the Python test suite with pytest",
        "python-pytest-v2",
        vec![program.into(), "-m".into(), "pytest".into()],
    )
    .ok()
}

fn legacy_node_recipe(previous: &VerificationRecipe) -> Option<VerificationRecipe> {
    let manager = previous.id.strip_prefix("node.test.")?;
    if previous.revision == "node-test-windows-native-v1" && manager == "npm" {
        let (program, args) = previous.argv.split_first()?;
        let path = Path::new(program);
        let script = serde_json::json!({"test": format!("node {}", args.join(" "))});
        let paths = literal_node_test_paths(script.as_object()?)?;
        if !path.is_absolute()
            || !path.file_name()?.eq_ignore_ascii_case("node.exe")
            || args.first()?.as_str() != "--test"
            || args[1..] != paths
        {
            return None;
        }
        return VerificationRecipe::new(
            &previous.id,
            "Run the package's declared Node tests directly",
            "node-test-windows-native-v1",
            previous.argv.clone(),
        )
        .ok();
    }
    let display = if manager == "yarn" { "Yarn" } else { manager };
    VerificationRecipe::new(
        &previous.id,
        format!("Run the package test script with {display}"),
        "node-test-v1",
        vec![manager.into(), "test".into()],
    )
    .ok()
}

fn package_manifest(root: &Path) -> Option<serde_json::Value> {
    let file = agent_workspace::ConfinedDir::open_root(root)
        .ok()?
        .child_file(std::ffi::OsStr::new("package.json"))
        .ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_PACKAGE_JSON_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_PACKAGE_JSON_BYTES {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    value.is_object().then_some(value)
}

fn package_test_scripts(
    value: &serde_json::Value,
) -> Option<&serde_json::Map<String, serde_json::Value>> {
    let scripts = value.get("scripts")?.as_object()?;
    let script = scripts.get("test")?.as_str()?.trim();
    (!script.is_empty() && !script.contains("no test specified")).then_some(scripts)
}

/// A literal declaration of Node's own test runner can execute without a
/// package-manager shell. Keep scripts with hooks, options or shell syntax
/// on their original package-manager recipe.
fn literal_node_test_paths(
    scripts: &serde_json::Map<String, serde_json::Value>,
) -> Option<Vec<String>> {
    if scripts.contains_key("pretest") || scripts.contains_key("posttest") {
        return None;
    }
    let mut argv = scripts.get("test")?.as_str()?.split_ascii_whitespace();
    if argv.next()? != "node" || argv.next()? != "--test" {
        return None;
    }
    let paths: Vec<_> = argv.collect();
    // An empty file list is Node's own project-wide test discovery.
    if paths.iter().any(|path| {
        path.starts_with('-')
            || !path
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"/_.-".contains(&byte))
            || path
                .split('/')
                .any(|part| part.is_empty() || matches!(part, "." | ".."))
            || !matches!(
                Path::new(path).extension().and_then(|ext| ext.to_str()),
                Some("js" | "cjs" | "mjs")
            )
    }) {
        return None;
    }
    Some(paths.into_iter().map(str::to_owned).collect())
}

#[cfg(test)]
#[test]
fn native_node_test_preserves_package_manager_lifecycle_and_arguments() {
    for script in [
        serde_json::json!({"test":"node --test", "pretest":"node prepare.js"}),
        serde_json::json!({"test":"node --test tests/a.cjs", "posttest":"node cleanup.js"}),
        serde_json::json!({"test":"node --test tests/a.cjs && node extra.js"}),
        serde_json::json!({"test":"node --test ../tests/a.cjs"}),
        serde_json::json!({"test":"node --test --test-reporter=dot tests/a.cjs"}),
    ] {
        assert!(literal_node_test_paths(script.as_object().unwrap()).is_none());
    }
    let discovery = serde_json::json!({"test":"node --test"});
    assert_eq!(
        literal_node_test_paths(discovery.as_object().unwrap()),
        Some(Vec::new())
    );
    let scripts =
        serde_json::json!({"test":"node --test tests/public.test.cjs tests/extra.test.mjs"});
    assert_eq!(
        literal_node_test_paths(scripts.as_object().unwrap()).unwrap(),
        ["tests/public.test.cjs", "tests/extra.test.mjs"]
    );
}

#[cfg(windows)]
fn native_node_test_argv(
    root: &Path,
    scripts: &serde_json::Map<String, serde_json::Value>,
) -> Option<Vec<String>> {
    let paths = literal_node_test_paths(scripts)?;
    let root = root.canonicalize().ok()?;
    let search = std::env::var_os("PATH")?;
    let node = std::env::split_paths(&search)
        .filter(|dir| dir.is_absolute())
        .filter_map(|dir| dir.join("node.exe").canonicalize().ok())
        .find(|path| {
            path.is_file()
                && !path.ancestors().any(|dir| {
                    dir.as_os_str()
                        .to_string_lossy()
                        .eq_ignore_ascii_case(&root.as_os_str().to_string_lossy())
                })
        })?;
    let mut argv = vec![node.to_str()?.to_owned(), "--test".into()];
    argv.extend(paths);
    Some(argv)
}

fn discover_standalone_rust(root: &Path, recipes: &mut Vec<VerificationRecipe>) {
    let src = root.join("src");
    let Ok(entries) = std::fs::read_dir(src) else {
        return;
    };
    let mut files = Vec::new();
    for (index, entry) in entries.flatten().enumerate() {
        if index >= MAX_DISCOVERY_DIR_ENTRIES {
            // Incomplete discovery must not pretend that an arbitrary first
            // page is the project verifier catalog.
            return;
        }
        let path = entry.path();
        if path.is_file() && path.extension().is_some_and(|ext| ext == "rs") {
            files.push(path);
        }
    }
    files.sort();
    files.truncate(8);
    for path in files {
        let Ok(relative) = path.strip_prefix(root) else {
            continue;
        };
        let relative = relative.to_string_lossy().replace('\\', "/");
        recipes.extend(standalone_rust_recipe(&relative));
    }
}

fn standalone_rust_recipe(relative: &str) -> Option<VerificationRecipe> {
    let digest = format!("{:x}", Sha256::digest(relative.as_bytes()));
    let suffix = if cfg!(windows) { ".exe" } else { "" };
    let output = format!(".focus-agent/verify-{}{suffix}", &digest[..12]);
    VerificationRecipe::new(
        format!("rust.compile-tests:{relative}"),
        format!("Compile the standalone Rust test target {relative}"),
        "rustc-test-compile-v1",
        vec![
            "rustc".into(),
            "--test".into(),
            relative.into(),
            "-o".into(),
            output,
        ],
    )
    .ok()?
    .with_exact_current_world_reuse()
    .with_exact_inputs(vec![relative.into()])
    .and_then(VerificationRecipe::with_exact_workspace_snapshot)
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cargo_integration_choices_keep_the_base_execution_profile() {
        let mut base = VerificationRecipe::new(
            "cargo.unit",
            "Cargo unit suite",
            "v1",
            [
                "cargo",
                "test",
                "--workspace",
                "--lib",
                "--locked",
                "--offline",
                "-j",
                "3",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        )
        .unwrap();
        base.source_read_only = true;
        base.env
            .insert("CARGO_PROFILE_TEST_DEBUG".into(), "0".into());
        base.prerequisites
            .workspace_fixtures
            .push("fixtures/input.txt".into());
        let target = CargoIntegrationTarget {
            base_recipe: base.id.clone(),
            package: "example-package".into(),
            target: "boundary_cases".into(),
        };
        let table = VerificationRecipes::new(vec![base.clone()])
            .unwrap()
            .with_cargo_integration_targets(std::slice::from_ref(&target))
            .unwrap();
        assert!(matches!(
            table.get("cargo.unit").unwrap().coverage(),
            RecipeCoverage::UnitTests
        ));
        let result = table
            .get("rust.integration.example-package:boundary_cases")
            .unwrap();
        assert_eq!(
            result.argv,
            [
                "cargo",
                "test",
                "--locked",
                "--offline",
                "-j",
                "3",
                "-p",
                "example-package",
                "--test",
                "boundary_cases"
            ]
        );
        assert_eq!(result.env, base.env);
        assert_eq!(result.timeout_ms, base.timeout_ms);
        assert_eq!(result.prerequisites, base.prerequisites);
        assert_eq!(result.reuse, VerificationReuse::TaskScoped);
        assert_eq!(
            serde_json::to_value(result.coverage()).unwrap(),
            serde_json::json!({
                "kind":"integration_test", "package":"example-package", "target":"boundary_cases"
            })
        );
        assert!(
            target
                .recipe(&VerificationRecipe {
                    argv: vec![
                        "cargo".into(),
                        "test".into(),
                        "--manifest-path".into(),
                        "other.toml".into()
                    ],
                    ..base.clone()
                })
                .is_err()
        );
        assert!(
            CargoIntegrationTarget {
                target: "--workspace".into(),
                ..target
            }
            .recipe(&base)
            .is_err()
        );
    }

    #[tokio::test]
    async fn declared_fixture_is_checked_through_workspace_confinement() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(temp.path()).await.unwrap();
        let mut recipe = VerificationRecipe::new(
            "fixture.test",
            "Probe a fixture",
            "v1",
            vec!["fixture-program".into()],
        )
        .unwrap();
        recipe.prerequisites.workspace_fixtures = vec!["retained.txt".into()];
        recipe.validate().unwrap();
        assert!(
            recipe
                .check_fixtures(&workspace)
                .unwrap_err()
                .to_string()
                .contains("retained.txt")
        );
        std::fs::write(workspace.root().join("retained.txt"), "test data").unwrap();
        recipe.check_fixtures(&workspace).unwrap();
        recipe.prerequisites.workspace_fixtures = vec!["../other.txt".into()];
        assert!(recipe.validate().is_err());
    }

    fn exact_recipe(id: &str, revision: &str) -> VerificationRecipe {
        VerificationRecipe::new(id, "desc", revision, vec!["cargo".into(), "test".into()])
            .unwrap()
            .with_exact_current_world_reuse()
    }

    #[test]
    fn fault_probe_changes_when_same_revision_recipe_changes_coverage() {
        let broad = exact_recipe("tests", "v1");
        let mut narrow = broad.clone();
        narrow.argv.push("one_test_only".into());
        let table = VerificationRecipes::new(vec![broad.clone()]).unwrap();
        assert_ne!(table.fault_probe(&broad), table.fault_probe(&narrow));
        narrow = broad.clone().with_cwd("subproject").unwrap();
        assert_ne!(table.fault_probe(&broad), table.fault_probe(&narrow));
    }

    fn class_table() -> VerificationRecipes {
        let a = exact_recipe("verify.a", "rev-1")
            .with_coverage_domain("workspace-tests")
            .unwrap();
        let b = exact_recipe("verify.b", "rev-1")
            .with_coverage_domain("workspace-tests")
            .unwrap();
        let c = exact_recipe("verify.c", "rev-1")
            .with_coverage_domain("other-domain")
            .unwrap();
        let plain = exact_recipe("verify.plain", "rev-1");
        VerificationRecipes::new(vec![a, b, c, plain])
            .unwrap()
            .with_domains(vec![VerificationCoverageDomain {
                domain_id: "workspace-tests".into(),
                declaration_revision: 3,
                members: vec!["verify.a".into(), "verify.b".into()],
            }])
            .unwrap()
    }

    #[tokio::test]
    async fn discovers_manifest_recipe_and_policy_from_one_source() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), "[workspace]\nmembers=[]\n").unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let recipes = VerificationRecipes::discover(&workspace).unwrap();
        assert_eq!(recipes.as_slice().len(), 1);
        assert_eq!(recipes.as_slice()[0].id, "rust.workspace");
        let policy = recipes.host_policy().unwrap();
        assert_eq!(
            policy.intent_from(&serde_json::json!({"recipe_id": "rust.workspace"})),
            agent_contracts::exec_argv_intent(&[
                "cargo".into(),
                "test".into(),
                "--workspace".into()
            ])
        );
    }

    #[tokio::test]
    async fn python_project_discovery_fails_typed_before_publishing_a_placeholder() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("pyproject.toml"),
            "[project]\nname='demo'\n",
        )
        .unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let error = VerificationRecipes::discover_with_python_resolver(&workspace, || {
            Err(PythonInterpreterError::Unavailable {
                attempts: vec!["py -3: unavailable".into()],
            })
        })
        .unwrap_err();
        assert!(matches!(
            error,
            VerificationDiscoveryError::PythonInterpreter(
                PythonInterpreterError::Unavailable { .. }
            )
        ));
    }

    #[tokio::test]
    async fn python_recipe_uses_only_the_probed_absolute_interpreter() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("pyproject.toml"),
            "[project]\nname='demo'\n",
        )
        .unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let executable = std::fs::canonicalize(std::env::current_exe().unwrap())
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let recipes = VerificationRecipes::discover_with_python_resolver(&workspace, || {
            Ok(crate::PythonInterpreter::from_probed_executable(executable.clone()).unwrap())
        })
        .unwrap();
        let recipe = recipes.get("python.pytest").unwrap();
        assert_eq!(recipe.revision, "python-pytest-v2");
        assert_eq!(recipe.argv, [executable, "-m".into(), "pytest".into()]);
        assert!(Path::new(&recipe.argv[0]).is_absolute());
    }

    #[tokio::test]
    async fn standalone_rust_recipe_is_generic_and_writes_only_runtime_state() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/protocol.rs"), "fn main() {}\n").unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let recipes = VerificationRecipes::discover(&workspace).unwrap();
        let recipe = recipes.get("rust.compile-tests:src/protocol.rs").unwrap();
        assert_eq!(&recipe.argv[..3], ["rustc", "--test", "src/protocol.rs"]);
        assert!(recipe.argv[4].starts_with(".focus-agent/verify-"));
        assert!(recipe.exact_workspace_snapshot);
    }

    #[tokio::test]
    async fn standalone_identity_covers_sibling_modules_and_fails_closed_on_include() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(
            dir.path().join("src/protocol.rs"),
            "mod helper; fn main() { helper::value(); }\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("src/helper.rs"),
            "pub fn value() -> u8 { 1 }\n",
        )
        .unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let recipes = VerificationRecipes::discover(&workspace).unwrap();
        let recipe = recipes.get("rust.compile-tests:src/protocol.rs").unwrap();
        let facts = workspace.runtime_facts();
        let first = recipes
            .identity_material(recipe, &facts, dir.path(), "rustc-v1")
            .unwrap();
        std::fs::write(
            dir.path().join("src/helper.rs"),
            "pub fn value() -> u8 { 2 }\n",
        )
        .unwrap();
        let second = recipes
            .identity_material(recipe, &facts, dir.path(), "rustc-v1")
            .unwrap();
        assert_ne!(first, second, "a transitive module must change identity");

        std::fs::write(
            dir.path().join("src/protocol.rs"),
            "include!(\"generated.rs\");\n",
        )
        .unwrap();
        assert!(
            recipes
                .identity_material(recipe, &facts, dir.path(), "rustc-v1")
                .is_none(),
            "external-input directives must downgrade exact reuse"
        );
    }

    #[test]
    fn streaming_identity_reader_enforces_the_actual_byte_cap() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("growing-input.bin");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(MAX_EXACT_INPUT_BYTES + 1).unwrap();
        drop(file);

        let mut hasher = Sha256::new();
        let mut actual_bytes = 0;
        assert!(hash_file_bounded(&path, &mut hasher, &mut actual_bytes, false).is_none());
        assert!(actual_bytes > MAX_EXACT_INPUT_BYTES);
    }

    #[test]
    fn duplicate_ids_and_unbounded_sets_fail_closed() {
        let recipe = VerificationRecipe::new("same", "same", "v1", vec!["echo".into()]).unwrap();
        assert!(VerificationRecipes::new(vec![recipe.clone(), recipe]).is_err());
        let many = (0..=MAX_VERIFICATION_RECIPES)
            .map(|index| {
                VerificationRecipe::new(format!("r{index}"), "recipe", "v1", vec!["echo".into()])
                    .unwrap()
            })
            .collect();
        assert!(VerificationRecipes::new(many).is_err());
    }

    #[test]
    fn siblings_in_one_declared_class_are_equivalent() {
        let table = class_table();
        assert!(table.same_declared_class(("verify.a", "rev-1"), ("verify.b", "rev-1")));
        assert!(table.same_declared_class(("verify.b", "rev-1"), ("verify.a", "rev-1")));
    }

    #[tokio::test]
    async fn domain_declaration_revision_is_part_of_exact_and_class_identity() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let recipe = exact_recipe("verify.a", "rev-1")
            .with_coverage_domain("workspace-tests")
            .unwrap();
        let table = |declaration_revision| {
            VerificationRecipes::new(vec![recipe.clone()])
                .unwrap()
                .with_domains(vec![VerificationCoverageDomain {
                    domain_id: "workspace-tests".into(),
                    declaration_revision,
                    members: vec!["verify.a".into()],
                }])
                .unwrap()
        };
        let old = table(1);
        let current = table(2);
        let facts = workspace.runtime_facts();
        assert_ne!(
            old.identity_material(&recipe, &facts, dir.path(), "cargo-v1"),
            current.identity_material(&recipe, &facts, dir.path(), "cargo-v1")
        );
        assert_ne!(
            old.class_shared_identity(&recipe, &facts, dir.path(), "cargo-v1"),
            current.class_shared_identity(&recipe, &facts, dir.path(), "cargo-v1")
        );
    }

    #[test]
    fn declaration_projection_is_canonical_and_fences_same_revision_recomposition() {
        let build = |extra_arg: Option<&str>, members: Vec<&str>| {
            let recipe = |id: &str| {
                let mut argv = vec!["cargo".into(), "test".into()];
                if let Some(arg) = extra_arg {
                    argv.push(arg.into());
                }
                VerificationRecipe::new(id, "desc", "rev-1", argv)
                    .unwrap()
                    .with_exact_current_world_reuse()
                    .with_coverage_domain("workspace-tests")
                    .unwrap()
            };
            VerificationRecipes::new(vec![recipe("verify.a"), recipe("verify.b")])
                .unwrap()
                .with_domains(vec![VerificationCoverageDomain {
                    domain_id: "workspace-tests".into(),
                    declaration_revision: 3,
                    members: members.into_iter().map(str::to_string).collect(),
                }])
                .unwrap()
        };
        let first = build(None, vec!["verify.b", "verify.a"]);
        let reordered = build(None, vec!["verify.a", "verify.b"]);
        let recomposed = build(Some("--all-targets"), vec!["verify.a", "verify.b"]);

        assert_eq!(first.domains()[0].members, ["verify.a", "verify.b"]);
        assert_eq!(
            first.coverage_declarations(),
            reordered.coverage_declarations()
        );
        assert!(first.coverage_declarations()[0].is_valid());
        assert_ne!(
            first.coverage_declarations()[0].source_digest,
            recomposed.coverage_declarations()[0].source_digest,
            "complete canonical recipe authority must bind the declaration source"
        );
    }

    #[test]
    fn stale_revisions_cross_domains_and_undeclared_pairs_fail_closed() {
        let table = class_table();
        // revision drift on the recorded side
        assert!(!table.same_declared_class(("verify.a", "rev-0"), ("verify.b", "rev-1")));
        // revision drift on the requested side
        assert!(!table.same_declared_class(("verify.a", "rev-1"), ("verify.c2", "rev-1")));
        // different declared domains
        assert!(!table.same_declared_class(("verify.a", "rev-1"), ("verify.c", "rev-1")));
        // recipe without a domain never matches
        assert!(!table.same_declared_class(("verify.plain", "rev-1"), ("verify.a", "rev-1")));
        // unregistered id
        assert!(!table.same_declared_class(("missing", "rev-1"), ("verify.a", "rev-1")));
    }

    #[test]
    fn domain_members_must_reference_registered_declaring_recipes() {
        let a = exact_recipe("verify.a", "rev-1")
            .with_coverage_domain("d")
            .unwrap();
        let table = VerificationRecipes::new(vec![a]).unwrap();
        let missing = table.clone().with_domains(vec![VerificationCoverageDomain {
            domain_id: "d".into(),
            declaration_revision: 1,
            members: vec!["ghost".into()],
        }]);
        assert!(missing.is_err());
        let wrong = VerificationRecipes::new(vec![exact_recipe("verify.plain", "rev-1")])
            .unwrap()
            .with_domains(vec![VerificationCoverageDomain {
                domain_id: "d".into(),
                declaration_revision: 1,
                members: vec!["verify.plain".into()],
            }]);
        assert!(wrong.is_err());
    }

    #[test]
    fn task_scoped_recipes_cannot_declare_coverage_domains() {
        let plain =
            VerificationRecipe::new("plain", "desc", "r", vec!["cargo".into(), "test".into()])
                .unwrap();
        assert!(plain.with_coverage_domain("d").is_err());
    }

    #[test]
    fn offline_python_review_reconstructs_unittest_and_pytest_without_spawning() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(
            project.join("test_sample.py"),
            "import unittest\nclass T(unittest.TestCase):\n    def test_ok(self): pass\n",
        )
        .unwrap();
        std::fs::write(
            project.join("pyproject.toml"),
            "[tool.pytest.ini_options]\n",
        )
        .unwrap();
        // A non-executable dummy runtime layout proves reconstruction never spawns Python.
        let fake_py_dir = dir.path().join("fake-py");
        std::fs::create_dir_all(fake_py_dir.join("Lib").join("encodings")).unwrap();
        std::fs::create_dir_all(fake_py_dir.join("Lib").join("unittest")).unwrap();
        std::fs::write(fake_py_dir.join("python312.dll"), b"dll").unwrap();
        let fake_python = fake_py_dir.join("fake-python.exe");
        std::fs::write(&fake_python, b"not-a-real-binary").unwrap();
        let fake_str = fake_python.to_string_lossy().to_string();

        let base = VerificationRecipes::discover_without_processes(&project).unwrap();
        assert!(base.offline_python_review_enabled());
        assert!(base.get("python.unittest").is_none());

        // Pin the fixture explicitly because the host may set AGENT_PYTHON.
        let with_unittest = base
            .clone()
            .with_offline_python_review(true, Some(fake_str.clone()))
            .with_discovered_python_for_review(&project, "python.unittest", None)
            .unwrap();
        let unittest = with_unittest
            .get("python.unittest")
            .expect("python.unittest reconstructed");
        assert_eq!(unittest.argv[0], fake_str);

        let with_pytest = with_unittest
            .with_discovered_python_for_review(&project, "python.pytest", None)
            .unwrap();
        let pytest = with_pytest
            .get("python.pytest")
            .expect("python.pytest reconstructed");
        assert_eq!(
            pytest.argv,
            vec![fake_str.clone(), "-m".into(), "pytest".into()]
        );

        // An explicit missing override must be authoritative and never fall back.
        let missing_override = base
            .clone()
            .with_offline_python_review(
                true,
                Some(dir.path().join("missing-py").to_string_lossy().to_string()),
            )
            .with_discovered_python_for_review(&project, "python.unittest", Some(&fake_str))
            .unwrap();
        assert!(missing_override.get("python.unittest").is_none());

        // When offline review discovery is disabled (pinned-only profile), nothing is added.
        let disabled = base
            .clone()
            .with_offline_python_review(false, None)
            .with_discovered_python_for_review(&project, "python.unittest", Some(&fake_str))
            .unwrap();
        assert!(disabled.get("python.unittest").is_none());

        // Removing the test file stops python.unittest from matching.
        std::fs::remove_file(project.join("test_sample.py")).unwrap();
        let removed = base
            .with_discovered_python_for_review(&project, "python.unittest", Some(&fake_str))
            .unwrap();
        assert!(removed.get("python.unittest").is_none());
    }
}
