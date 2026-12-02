//! One operator-owned profile per canonical project, outside source and session state.

use crate::operator_settings::{RecipeDiscovery, Settings, effective_path};
use agent_compose::sessions::{default_session_home, project_storage_key};
use agent_contracts::{MAX_VERIFICATION_RECIPES, VerificationProbe};
use agent_workspace::ConfinedDir;
use anyhow::{Context, bail};
use serde_json::{Value, json};
use std::{
    ffi::{OsStr, OsString},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

const PROFILES: &str = ".focus-agent-profiles";
const MAX_CATALOG_BYTES: u64 = 16 * 1024;

pub(super) struct ProjectProfile {
    project: PathBuf,
    sessions: PathBuf,
    home: ConfinedDir,
    file_name: OsString,
}

impl ProjectProfile {
    pub fn current() -> anyhow::Result<Self> {
        let project = std::env::current_dir()?.canonicalize()?;
        let sessions = default_session_home()?;
        let home = sessions
            .parent()
            .context("session root needs a parent")?
            .canonicalize()?;
        let sessions = home.join(sessions.file_name().context("session root needs a name")?);
        for location in [home.join(PROFILES), sessions.clone()] {
            let location = effective_path(&location)?;
            if location.starts_with(&project) || project.starts_with(&location) {
                bail!(
                    "the default operator directories overlap this project; select a separate --settings file and state directory"
                );
            }
        }
        let file_name = format!("{}.json", project_storage_key(&project)).into();
        Ok(Self {
            project,
            sessions,
            home: ConfinedDir::open_root(&home)?,
            file_name,
        })
    }

    pub fn path(&self) -> PathBuf {
        self.home.display().join(PROFILES).join(&self.file_name)
    }

    fn read_profile(&self, directory: &ConfinedDir) -> anyhow::Result<Option<Settings>> {
        let file = match directory.child_file(&self.file_name) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let mut settings = Settings::from_file(&self.path(), file)?;
        if settings.workspace != self.project {
            bail!(
                "the operator profile at {} is bound to another workspace",
                self.path().display()
            );
        }
        settings.upgrade_default_recipe_discovery()?;
        Ok(Some(settings))
    }

    fn existing(&self) -> anyhow::Result<Option<Settings>> {
        match self.home.child_directory(OsStr::new(PROFILES)) {
            Ok(dir) => self.read_profile(&dir),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub fn load(&self) -> anyhow::Result<Settings> {
        self.existing()?.context(
            "give agent-session a new instruction, run --init to preview the project, or choose explicit settings",
        )
    }

    pub fn initialize(&self) -> anyhow::Result<(Settings, bool)> {
        if let Some(settings) = self.existing()? {
            return Ok((settings, false));
        }

        let directory = self.home.state_directory(OsStr::new(PROFILES))?;
        let value = serde_json::json!({
            "schema": "agent.session.v1",
            "workspace": self.project.to_str().context("operator profiles require a UTF-8 project path")?,
            "state_dir": self.sessions.to_str().context("operator profiles require a UTF-8 state path")?,
            "max_decisions": 24,
            "timeout_secs": 600,
            "auto_name_sessions": true,
            "terminal_approvals": true,
            "discover_project_recipes": true,
        });
        let mut temporary = tempfile::NamedTempFile::new_in(directory.display())?;
        serde_json::to_writer_pretty(temporary.as_file_mut(), &value)?;
        writeln!(temporary.as_file_mut())?;
        temporary.as_file().sync_all()?;
        Settings::load(temporary.path())?;

        let created = match temporary.persist_noclobber(self.path()) {
            Ok(_) => true,
            Err(error) if error.error.kind() == ErrorKind::AlreadyExists => false,
            Err(error) => return Err(error.error.into()),
        };
        #[cfg(unix)]
        std::fs::File::open(directory.display())?.sync_all()?;
        let settings = self
            .read_profile(&directory)?
            .context("project profile disappeared during initialization")?;
        Ok((settings, created))
    }

    fn catalog_file_name(workspace: &Path) -> PathBuf {
        format!("{}.recipes.json", project_storage_key(workspace)).into()
    }

    pub fn previous_catalog(&self, workspace: &Path) -> Option<Vec<VerificationProbe>> {
        let directory = self.home.child_directory(OsStr::new(PROFILES)).ok()?;
        let file = directory
            .child_file(Self::catalog_file_name(workspace).as_os_str())
            .ok()?;
        let mut bytes = Vec::new();
        file.take(MAX_CATALOG_BYTES + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > MAX_CATALOG_BYTES {
            return None;
        }
        let rows: Vec<VerificationProbe> = serde_json::from_slice(&bytes).ok()?;
        (rows.len() <= MAX_VERIFICATION_RECIPES
            && rows.iter().all(VerificationProbe::is_valid)
            && rows
                .windows(2)
                .all(|pair| pair[0].recipe_id < pair[1].recipe_id))
        .then_some(rows)
    }

    /// The inventory is advisory. The active tool table always comes from
    /// the current source and the operator settings, never this file.
    pub fn record_catalog(
        &self,
        workspace: &Path,
        discovery: &RecipeDiscovery,
    ) -> anyhow::Result<()> {
        if !discovery.enabled
            || self.previous_catalog(workspace).as_deref() == Some(discovery.discovered.as_slice())
        {
            return Ok(());
        }
        let directory = self.home.child_directory(OsStr::new(PROFILES))?;
        let mut temporary = tempfile::NamedTempFile::new_in(directory.display())?;
        serde_json::to_writer(temporary.as_file_mut(), &discovery.discovered)?;
        temporary.as_file().sync_all()?;
        temporary.persist(directory.display().join(Self::catalog_file_name(workspace)))?;
        #[cfg(unix)]
        std::fs::File::open(directory.display())?.sync_all()?;
        Ok(())
    }
}

pub(super) fn catalog_report(discovery: &RecipeDiscovery, previous: &[VerificationProbe]) -> Value {
    let mut added = Vec::new();
    let mut revised = Vec::new();
    let mut removed = Vec::new();
    if discovery.enabled {
        for current in &discovery.discovered {
            match previous
                .iter()
                .find(|old| old.recipe_id == current.recipe_id)
            {
                None => added.push(&current.recipe_id),
                Some(old) if old != current => revised.push(&current.recipe_id),
                Some(_) => {}
            }
        }
        removed.extend(
            previous
                .iter()
                .filter(|old| {
                    !discovery
                        .discovered
                        .iter()
                        .any(|row| row.recipe_id == old.recipe_id)
                })
                .map(|row| &row.recipe_id),
        );
    }
    json!({"enabled":discovery.enabled,"discovered":discovery.discovered,
        "added":added,"removed":removed,"revised":revised,"issues":discovery.issues})
}

pub(super) fn print_catalog_changes(report: &Value) {
    for key in ["added", "removed", "revised", "issues"] {
        if let Some(rows) = report[key].as_array().filter(|rows| !rows.is_empty()) {
            let rows: Vec<_> = rows.iter().filter_map(Value::as_str).collect();
            eprintln!("Verification recipes {key} {}", rows.join(", "));
        }
    }
}
