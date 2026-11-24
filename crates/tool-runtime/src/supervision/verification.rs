//! Durable ownership of Linux verification cgroups and scratch directories.
//! A reservation precedes allocation. Binding the actual kernel objects is
//! the last durable step before a target may be spawned.

use std::fs::{self, DirBuilder, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::Instant;

use agent_contracts::{AgentError, AgentResult, RunId};
use agent_process::{
    CgroupIdentity, ProcessState, VerificationCgroupParent, capture_process_identity,
    inspect_process,
};
use serde::{Deserialize, Serialize};

const DIRECTORY: &str = "verification-resources";
const MAX_RECORD_BYTES: u64 = 16 * 1024;
const MAX_RECORDS: usize = 256;
const CANDIDATE: &str = "delivery-candidate";

pub(super) fn directory_path(state_dir: &Path) -> PathBuf {
    state_dir.join("authority").join(DIRECTORY)
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    device: u64,
    inode: u64,
}

impl From<CgroupIdentity> for Identity {
    fn from(identity: CgroupIdentity) -> Self {
        Self {
            device: identity.device,
            inode: identity.inode,
        }
    }
}

impl From<&Metadata> for Identity {
    fn from(metadata: &Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    cgroup: Identity,
    scratch: Identity,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u8,
    owner_pid: u32,
    owner_identity: String,
    parent: PathBuf,
    parent_identity: Identity,
    binding: Option<Binding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delivery_candidate: Option<Identity>,
}

pub(crate) struct Reservation {
    directory: PathBuf,
    name: String,
    record: Record,
}

impl Reservation {
    pub(crate) fn create(state_dir: &Path, parent: &VerificationCgroupParent) -> AgentResult<Self> {
        let create = || -> io::Result<Self> {
            let directory = directory_path(state_dir);
            prepare_directory(&directory)?;
            if fs::read_dir(&directory)?.take(MAX_RECORDS * 2).count() == MAX_RECORDS * 2 {
                return Err(io::Error::other("verification resource ledger is full"));
            }
            let pid = std::process::id();
            let owner = capture_process_identity(pid).map_err(io::Error::other)?;
            Self::publish_new(
                directory,
                Record {
                    version: 1,
                    owner_pid: pid,
                    owner_identity: owner.identity_token,
                    parent: parent.path().to_path_buf(),
                    parent_identity: parent.identity()?.into(),
                    binding: None,
                    delivery_candidate: None,
                },
            )
        };
        create().map_err(|error| {
            AgentError::Storage(format!("reserve verification resources: {error}"))
        })
    }

    fn publish_new(directory: PathBuf, record: Record) -> io::Result<Self> {
        let name = format!("verification-{}", RunId::new().0.simple());
        let reservation = Self {
            directory,
            name,
            record,
        };
        reservation.publish(false)?;
        Ok(reservation)
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn scratch(&self) -> PathBuf {
        self.directory.join(&self.name)
    }

    pub(crate) fn create_scratch(&self) -> io::Result<()> {
        DirBuilder::new().mode(0o700).create(self.scratch())?;
        sync_parent(&self.scratch())
    }

    fn expected_cgroup(&self) -> Option<CgroupIdentity> {
        self.record.binding.map(|binding| CgroupIdentity {
            device: binding.cgroup.device,
            inode: binding.cgroup.inode,
        })
    }

    pub(crate) fn bind(
        &mut self,
        cgroup: CgroupIdentity,
        candidate: Option<&Path>,
    ) -> AgentResult<()> {
        let result = (|| -> io::Result<()> {
            let scratch = require_directory(&self.scratch())?;
            self.record.binding = Some(Binding {
                cgroup: cgroup.into(),
                scratch: (&scratch).into(),
            });
            if let Some(candidate) = candidate {
                if candidate != self.directory.join(CANDIDATE) {
                    return Err(io::Error::other(
                        "invalid acceptance candidate recovery path",
                    ));
                }
                self.record.delivery_candidate =
                    Some(Identity::from(&require_directory(candidate)?));
            }
            self.publish(true)
        })();
        result.map_err(|error| {
            AgentError::Storage(format!(
                "bind verification resources before launch: {error}"
            ))
        })
    }

    fn path(&self) -> PathBuf {
        self.directory.join(format!("{}.json", self.name))
    }

    fn publish(&self, replace: bool) -> io::Result<()> {
        let mut file = tempfile::Builder::new()
            .prefix(".record-")
            .tempfile_in(&self.directory)?;
        let payload = serde_json::to_vec(&self.record)?;
        if payload.len() as u64 > MAX_RECORD_BYTES {
            return Err(io::Error::other(
                "verification resource record exceeds its size bound",
            ));
        }
        file.write_all(&payload)?;
        file.as_file().sync_all()?;
        if replace {
            file.persist(self.path())?;
        } else {
            file.persist_noclobber(self.path())?;
        }
        sync_parent(&self.path())
    }

    pub(crate) fn finish(&self, deadline: Instant) -> io::Result<()> {
        self.reclaim_cgroup(deadline)?;
        self.finish_scratch()
    }

    fn recover(&self, deadline: Instant) -> io::Result<()> {
        self.reclaim_cgroup(deadline)?;
        if let Some(identity) = self.record.delivery_candidate {
            remove_directory(&self.directory.join(CANDIDATE), Some(identity))?;
        }
        self.finish_scratch()
    }

    fn reclaim_cgroup(&self, deadline: Instant) -> io::Result<()> {
        if self.record.binding.is_some() {
            let current = capture_process_identity(std::process::id()).map_err(io::Error::other)?;
            if boot_identity(&self.record.owner_identity)?
                != boot_identity(&current.identity_token)?
            {
                // A leaf from a previous kernel boot is gone even if its
                // path was allocated again in this boot.
                return Ok(());
            }
        }
        match VerificationCgroupParent::open(&self.record.parent) {
            Ok(parent) => {
                if Identity::from(parent.identity()?) != self.record.parent_identity {
                    return Err(io::Error::other("verification cgroup parent was replaced"));
                }
                parent.reclaim(&self.name, self.expected_cgroup(), deadline)?;
            }
            Err(error)
                if error.kind() == io::ErrorKind::NotFound && self.record.binding.is_none() => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                // A different mount namespace can hide the recorded parent
                // without terminating its members.
                return Err(io::Error::other(
                    "recorded verification cgroup parent is unavailable in this boot",
                ));
            }
            Err(error) => return Err(error),
        }
        Ok(())
    }

    pub(crate) fn finish_scratch(&self) -> io::Result<()> {
        self.remove_scratch()?;
        self.clear_record()
    }

    fn remove_scratch(&self) -> io::Result<()> {
        remove_directory(
            &self.scratch(),
            self.record.binding.map(|binding| binding.scratch),
        )
    }

    fn clear_record(&self) -> io::Result<()> {
        fs::remove_file(self.path())?;
        sync_parent(&self.path())
    }

    fn owner_is_live(&self) -> io::Result<bool> {
        let status = inspect_process(self.record.owner_pid).map_err(io::Error::other)?;
        match status {
            ProcessState::Exited => Ok(false),
            ProcessState::Running(owner) if owner.identity_token.is_empty() => Err(
                io::Error::other("cannot identify verification resource owner"),
            ),
            ProcessState::Running(owner) => Ok(owner.identity_token == self.record.owner_identity),
        }
    }
}

fn boot_identity(token: &str) -> io::Result<&str> {
    let Some((boot, timestamp)) = token.split_once(':') else {
        return Err(io::Error::other("invalid verification owner boot identity"));
    };
    if boot.is_empty() || timestamp.parse::<u64>().is_err() {
        return Err(io::Error::other("invalid verification owner boot identity"));
    }
    Ok(boot)
}

pub(super) fn reconcile(
    state_dir: &Path,
    deadline: Instant,
    include_candidate: bool,
) -> io::Result<usize> {
    let directory = directory_path(state_dir);
    match require_directory(&directory) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error),
    }
    let mut records = Vec::new();
    let mut staged = Vec::new();
    for (index, entry) in fs::read_dir(&directory)?.enumerate() {
        if index >= MAX_RECORDS * 3 {
            return Err(io::Error::other(
                "too many entries in verification resource ledger",
            ));
        }
        let entry = entry?;
        let name = entry.file_name();
        if name
            .to_str()
            .is_some_and(|name| name.starts_with(".record-"))
        {
            staged.push(entry.path());
            continue;
        }
        let Some(name) = name.to_str().and_then(|name| name.strip_suffix(".json")) else {
            continue;
        };
        if !name.strip_prefix("verification-").is_some_and(|suffix| {
            suffix.len() == 32
                && suffix
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        }) {
            return Err(io::Error::other(
                "invalid verification resource record filename",
            ));
        }
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(entry.path())
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() > MAX_RECORD_BYTES {
            return Err(io::Error::other(
                "invalid verification resource record file",
            ));
        }
        let mut payload = Vec::new();
        file.take(MAX_RECORD_BYTES + 1).read_to_end(&mut payload)?;
        if payload.len() as u64 > MAX_RECORD_BYTES {
            return Err(io::Error::other(
                "verification resource record exceeds its size bound",
            ));
        }
        let record: Record = serde_json::from_slice(&payload)?;
        if record.version != 1
            || record.owner_pid <= 1
            || boot_identity(&record.owner_identity).is_err()
            || !record.parent.is_absolute()
            || record
                .parent
                .components()
                .any(|part| part == Component::ParentDir)
        {
            return Err(io::Error::other(
                "invalid verification resource ownership record",
            ));
        }
        records.push(Reservation {
            directory: directory.clone(),
            name: name.into(),
            record,
        });
    }
    let mut reclaimed = 0;
    let mut live = false;
    for record in records {
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "verification resource recovery deadline elapsed",
            ));
        }
        if record.owner_is_live()? {
            live = true;
            continue;
        }
        if !include_candidate && record.record.delivery_candidate.is_some() {
            continue;
        }
        record
            .recover(deadline)
            .map_err(|error| io::Error::other(format!("{}: {error}", record.name())))?;
        reclaimed += 1;
    }
    if include_candidate && !live {
        // The named session lock covers the candidate even while it is
        // being reconstructed, before a command reservation exists.
        remove_candidate(&directory.join(CANDIDATE))?;
        for path in staged {
            // Atomic publication may leave a staging file after SIGKILL.
            // It is never interpreted as provenance for any resource.
            match fs::remove_file(path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(reclaimed)
}

pub(super) fn create_delivery_candidate(state_dir: &Path) -> io::Result<PathBuf> {
    let directory = directory_path(state_dir);
    prepare_directory(&directory)?;
    let candidate = directory.join(CANDIDATE);
    DirBuilder::new().mode(0o700).create(&candidate)?;
    sync_parent(&candidate)?;
    Ok(candidate)
}

fn remove_candidate(path: &Path) -> io::Result<()> {
    match require_directory(path) {
        Ok(_) => fs::remove_dir_all(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn prepare_directory(directory: &Path) -> io::Result<()> {
    let authority = directory
        .parent()
        .expect("verification authority directory");
    match DirBuilder::new().mode(0o700).create(authority) {
        Ok(()) => sync_parent(authority)?,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    require_directory(authority)?;
    match DirBuilder::new().mode(0o700).create(directory) {
        Ok(()) => sync_parent(directory)?,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    require_directory(directory).map(|_| ())
}

fn require_directory(path: &Path) -> io::Result<Metadata> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() {
        return Err(io::Error::other(
            "expected an ordinary verification resource directory",
        ));
    }
    Ok(metadata)
}

fn remove_directory(path: &Path, expected: Option<Identity>) -> io::Result<()> {
    match require_directory(path) {
        Ok(metadata) => match expected {
            Some(identity) if Identity::from(&metadata) != identity => Err(io::Error::other(
                "verification scratch directory was replaced",
            )),
            Some(_) => fs::remove_dir_all(path),
            // A reservation without a binding never started a command.
            None => fs::remove_dir(path),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn sync_parent(path: &Path) -> io::Result<()> {
    super::sync_ledger_directory(path.parent().expect("resource path parent"))
}

#[cfg(test)]
mod tests;
