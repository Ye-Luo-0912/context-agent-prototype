//! Bounded observations of explicitly selected, non-recursive directories.
//! Listing and hashing are separate so the runtime can ask Core about each
//! operation. Neither a name nor a digest is a file body or a tool receipt.
use crate::{Workspace, confined::ConfinedDir, isolation::file_identity_and_links};
use agent_contracts::ContentDigest;
use std::{ffi::OsStr, io::Read, path::Path};

pub const MAX_DIRECTORIES: usize = 4;
pub const MAX_FILES: usize = 16;
const MAX_ENTRIES: usize = 128;
const MAX_FILE_BYTES: u64 = 64 * 1024;
const MAX_DIRECTORY_BYTES: u64 = 128 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unavailable {
    Limit,
    Unstable,
    Unreadable,
}

impl From<std::io::Error> for Unavailable {
    fn from(_: std::io::Error) -> Self {
        Self::Unreadable
    }
}

fn component(name: &str) -> bool {
    if name.is_empty()
        || name.starts_with('.')
        || name.ends_with([' ', '.'])
        || name.trim() != name
        || name.len() > 96
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ' '))
    {
        return false;
    }
    let lower = name.to_lowercase();
    ![
        "secret",
        "credential",
        "passwd",
        "password",
        "private",
        "token",
        "apikey",
        "api_key",
        "api-key",
        "id_rsa",
        "id_ed25519",
        "keystore",
        "cookie",
        "vault",
        "密钥",
        "密码",
        "令牌",
    ]
    .iter()
    .any(|s| lower.contains(s))
        && !lower.split(['.', '-', '_', ' ']).any(|s| {
            matches!(
                s,
                "key" | "auth" | "env" | "pem" | "pfx" | "ssh" | "gpg" | "pgp"
            )
        })
}

/// Only explicit relative folders. Watch policy is intentionally narrower
/// than interactive file navigation. No globs, automatic roots or traversal.
pub fn valid_directory(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 128
        && path.split('/').count() <= 5
        && path.split('/').all(component)
        && agent_contracts::canonical_workspace_relative_path(path).as_deref() == Some(path)
}

fn eligible(name: &str) -> bool {
    component(name)
        && name.rsplit_once('.').is_some_and(|(_, ext)| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "txt"
                    | "md"
                    | "csv"
                    | "tsv"
                    | "json"
                    | "jsonl"
                    | "yaml"
                    | "yml"
                    | "toml"
                    | "rs"
                    | "py"
                    | "go"
                    | "js"
                    | "ts"
                    | "tsx"
                    | "cs"
                    | "java"
                    | "c"
                    | "h"
                    | "cpp"
            )
        })
}

pub struct Listing {
    scope: String,
    root: ContentDigest,
    directory: Option<ConfinedDir>,
    names: Vec<String>,
}

impl Listing {
    pub fn paths(&self) -> impl Iterator<Item = String> + '_ {
        self.names
            .iter()
            .map(|name| format!("{}/{name}", self.scope))
    }

    /// Bind the scope to this physical workspace, not to its display path.
    pub fn root(&self) -> ContentDigest {
        self.root
    }

    /// Call only after all paths from this listing have been approved.
    /// A failed or unstable member invalidates the directory as a whole.
    pub fn fingerprints(
        self,
        workspace: &Workspace,
    ) -> Result<Vec<(String, ContentDigest)>, Unavailable> {
        let mut entries = Vec::with_capacity(self.names.len());
        let mut identities = Vec::new();
        let mut bytes_left = MAX_DIRECTORY_BYTES;
        if let Some(parent) = &self.directory {
            for (name, path) in self.names.iter().zip(self.paths()) {
                let mut file = parent.child_file(OsStr::new(name))?;
                let (identity, links) =
                    file_identity_and_links(&file).map_err(|_| Unavailable::Unreadable)?;
                if links != 1 {
                    return Err(Unavailable::Unreadable);
                }
                let before = file.metadata()?;
                let bound = bytes_left.min(MAX_FILE_BYTES);
                if before.len() > bound {
                    return Err(Unavailable::Limit);
                }
                let mut data = Vec::with_capacity(before.len() as usize);
                file.by_ref().take(bound + 1).read_to_end(&mut data)?;
                let after = file.metadata()?;
                if data.len() as u64 > bound
                    || data.len() as u64 != before.len()
                    || after.len() != before.len()
                    || after.modified()? != before.modified()?
                {
                    return Err(Unavailable::Unstable);
                }
                bytes_left -= after.len();
                entries.push((path, ContentDigest::sha256_bytes(&data)));
                identities.push((identity, after.len(), after.modified()?));
            }
        }
        // Re-open the path and verify the inventory and owners. Names from
        // read_dir are never trusted to open a file through a display path.
        let retry = workspace.watch_listing(&self.scope)?;
        if retry.root != self.root
            || retry.names != self.names
            || retry
                .directory
                .as_ref()
                .map(ConfinedDir::entry_identity)
                .transpose()?
                != self
                    .directory
                    .as_ref()
                    .map(ConfinedDir::entry_identity)
                    .transpose()?
        {
            return Err(Unavailable::Unstable);
        }
        if let Some(parent) = retry.directory {
            for (name, (identity, size, modified)) in retry.names.iter().zip(identities) {
                let file = parent.child_file(OsStr::new(name))?;
                let meta = file.metadata()?;
                if file_identity_and_links(&file).map_err(|_| Unavailable::Unreadable)?
                    != (identity, 1)
                    || meta.len() != size
                    || meta.modified()? != modified
                {
                    return Err(Unavailable::Unstable);
                }
            }
        }
        Ok(entries)
    }
}

impl Workspace {
    /// Synchronous metadata pass for a bounded worker. Absence of a named
    /// directory can establish an empty inventory. Other failures cannot.
    pub fn watch_listing(&self, scope: &str) -> Result<Listing, Unavailable> {
        if !valid_directory(scope) {
            return Err(Unavailable::Unreadable);
        }
        let mut dir = ConfinedDir::open_root(self.root())?;
        let workspace_identity = dir.entry_identity()?;
        let state = self.state_handle.entry_identity()?;
        if workspace_identity == state {
            return Err(Unavailable::Unreadable);
        }
        for part in scope.split('/') {
            let next = dir.display().join(part);
            if self.is_runtime_state_path(&next) {
                return Err(Unavailable::Unreadable);
            }
            dir = match dir.child_directory(OsStr::new(part)) {
                Ok(d) => d,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    let root = ContentDigest::sha256_bytes(
                        format!("workspace-directory/v2\0{scope}\0missing").as_bytes(),
                    );
                    return Ok(Listing {
                        scope: scope.to_owned(),
                        root,
                        directory: None,
                        names: Vec::new(),
                    });
                }
                Err(e) => return Err(e.into()),
            };
            if dir.entry_identity()? == state {
                return Err(Unavailable::Unreadable);
            }
        }
        let root = ContentDigest::sha256_bytes(
            format!("workspace-directory/v2\0{scope}\0{}", dir.entry_identity()?).as_bytes(),
        );
        let mut names = Vec::new();
        for (index, entry) in std::fs::read_dir(dir.display())?.enumerate() {
            if index >= MAX_ENTRIES {
                return Err(Unavailable::Limit);
            }
            let entry = entry?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| Unavailable::Unreadable)?;
            if !eligible(&name) {
                continue;
            }
            let kind = entry.file_type()?;
            if kind.is_dir() {
                continue;
            }
            let relative = format!("{scope}/{name}");
            if !kind.is_file()
                || !agent_contracts::resource_path_has_exact_identity(&relative)
                || agent_contracts::canonical_workspace_relative_path(&relative).as_deref()
                    != Some(relative.as_str())
                || self.is_runtime_state_path(&self.root().join(Path::new(&relative)))
            {
                return Err(Unavailable::Unreadable);
            }
            if names.len() >= MAX_FILES {
                return Err(Unavailable::Limit);
            }
            names.push(name);
        }
        names.sort();
        Ok(Listing {
            scope: scope.to_owned(),
            root,
            directory: Some(dir),
            names,
        })
    }
}

#[cfg(test)]
mod tests;
