//! One operator-owned profile per canonical project, outside source and session state.

use crate::operator_settings::{Settings, effective_path};
use agent_compose::sessions::{default_session_home, project_storage_key};
use agent_workspace::ConfinedDir;
use anyhow::{Context, bail};
use std::{
    ffi::{OsStr, OsString},
    io::{ErrorKind, Write},
    path::PathBuf,
};
use tool_runtime::{MAX_VERIFICATION_RECIPES, VerificationRecipe, VerificationRecipes};

const PROFILES: &str = ".focus-agent-profiles";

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
        if self.project.join("package.json").is_file()
            && settings.recipe_table()?.as_slice().len() < MAX_VERIFICATION_RECIPES
            && !settings
                .recipes
                .iter()
                .any(|recipe| recipe.id == "node.compare")
            && let Some(recipe) = VerificationRecipe::node_comparison()
        {
            settings.recipes.push(recipe);
        }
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
        let recipes = VerificationRecipes::discover_at(&self.project)?;
        let value = serde_json::json!({
            "schema": "agent.session.v1",
            "workspace": self.project.to_str().context("operator profiles require a UTF-8 project path")?,
            "state_dir": self.sessions.to_str().context("operator profiles require a UTF-8 state path")?,
            "max_decisions": 24,
            "timeout_secs": 600,
            "auto_name_sessions": true,
            "terminal_approvals": true,
            "recipes": recipes.as_slice(),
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
}
