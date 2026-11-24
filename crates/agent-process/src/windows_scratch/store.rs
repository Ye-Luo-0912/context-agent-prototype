//! Volatile scratch data. Allocations stay charged until the last handle to
//! a deleted file closes. Every size change uses the same quota transaction.
use std::collections::BTreeMap;

pub(super) type Status = i32;
pub(super) const INVALID: Status = 0xc000000d_u32 as i32;
pub(super) const DENIED: Status = 0xc0000022_u32 as i32;
pub(super) const MISSING: Status = 0xc0000034_u32 as i32;
pub(super) const EXISTS: Status = 0xc0000035_u32 as i32;
pub(super) const MISSING_PARENT: Status = 0xc000003a_u32 as i32;
pub(super) const DISK_FULL: Status = 0xc000007f_u32 as i32;
pub(super) const FILE_TOO_LARGE: Status = 0xc0000904_u32 as i32;
pub(super) const NOT_EMPTY: Status = 0xc0000101_u32 as i32;
pub(super) const NOT_DIR: Status = 0xc0000103_u32 as i32;
pub(super) const IS_DIR: Status = 0xc00000ba_u32 as i32;
const NO_MEMORY: Status = 0xc0000017_u32 as i32;

// Directory and handle metadata are bounded independently of file bytes.
const MAX_NODES: usize = 16_384;

pub(super) struct Node {
    pub name: Vec<u16>,
    pub directory: bool,
    pub size: usize,
    pub data: Vec<u8>,
    pub attributes: u32,
    pub times: [windows_sys::Win32::Foundation::FILETIME; 3],
    pub path: Option<String>,
    opens: u32,
}

impl Node {
    pub fn new(path: &str, name: Vec<u16>, directory: bool) -> Self {
        Self {
            name,
            directory,
            size: 0,
            data: Vec::new(),
            attributes: if directory { 16 } else { 128 },
            times: [windows_sys::Win32::Foundation::FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            }; 3],
            path: Some(path.to_owned()),
            opens: 0,
        }
    }
}

pub(super) struct Store {
    paths: BTreeMap<String, u64>,
    pub nodes: BTreeMap<u64, Node>,
    next: u64,
    total: usize,
    used: usize,
    file: usize,
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(prefix, _)| prefix)
}

impl Store {
    pub fn new(file: usize, total: usize) -> Self {
        Self {
            paths: BTreeMap::from([(String::new(), 1)]),
            nodes: BTreeMap::from([(1, Node::new("", Vec::new(), true))]),
            next: 2,
            total,
            used: 0,
            file,
        }
    }

    pub fn open(
        &mut self,
        key: &str,
        name: Vec<u16>,
        disposition: u32,
        options: u32,
        attributes: u32,
    ) -> Result<(u64, bool), Status> {
        if disposition > 5 {
            return Err(INVALID);
        }
        let want_dir = options & 1 != 0;
        let want_file = options & 0x40 != 0;
        let truncate = matches!(disposition, 0 | 4 | 5);
        if let Some(&id) = self.paths.get(key) {
            let node = &self.nodes[&id];
            if want_dir && !node.directory {
                return Err(NOT_DIR);
            }
            if (want_file || truncate) && node.directory {
                return Err(IS_DIR);
            }
            if disposition == 2 {
                return Err(EXISTS);
            }
            if truncate {
                self.resize(id, 0, true)?;
            }
            let node = self.nodes.get_mut(&id).ok_or(INVALID)?;
            node.opens = node.opens.checked_add(1).ok_or(NO_MEMORY)?;
            Ok((id, matches!(disposition, 3 | 5)))
        } else {
            if matches!(disposition, 1 | 4) {
                return Err(MISSING);
            }
            self.check_parent(key)?;
            if self.nodes.len() >= MAX_NODES {
                return Err(DISK_FULL);
            }
            let id = self.next;
            self.next = self.next.checked_add(1).ok_or(NO_MEMORY)?;
            let mut node = Node::new(key, name, want_dir);
            node.set_attributes(attributes);
            node.opens = 1;
            self.nodes.insert(id, node);
            self.paths.insert(key.to_owned(), id);
            Ok((id, false))
        }
    }

    fn check_parent(&self, path: &str) -> Result<(), Status> {
        let id = self.paths.get(parent(path)).ok_or(MISSING_PARENT)?;
        if self.nodes[id].directory {
            Ok(())
        } else {
            Err(NOT_DIR)
        }
    }

    pub fn size(&self, id: u64) -> Result<usize, Status> {
        self.nodes.get(&id).map(|node| node.size).ok_or(INVALID)
    }

    pub fn capacity(&self) -> (u64, u64) {
        (self.total as u64, (self.total - self.used) as u64)
    }

    pub fn resize(&mut self, id: u64, size: usize, eof: bool) -> Result<(), Status> {
        let node = self.nodes.get_mut(&id).ok_or(INVALID)?;
        if node.directory {
            return Err(IS_DIR);
        }
        if size > self.file {
            return Err(FILE_TOO_LARGE);
        }
        let prior = node.data.len();
        let used = (self.used - prior)
            .checked_add(size)
            .filter(|used| *used <= self.total)
            .ok_or(DISK_FULL)?;
        if size > prior {
            node.data
                .try_reserve_exact(size - prior)
                .map_err(|_| NO_MEMORY)?;
        }
        node.data.resize(size, 0);
        if eof {
            // Discard bytes between the old and new EOF even if the caller
            // previously reserved an allocation larger than the old EOF.
            if size > node.size {
                node.data[node.size..].fill(0);
            }
            node.size = size;
        } else {
            node.size = node.size.min(size);
        }
        if size < prior {
            node.data.shrink_to_fit();
        }
        self.used = used;
        Ok(())
    }

    pub fn write(
        &mut self,
        id: u64,
        offset: usize,
        bytes: &[u8],
        paging: bool,
    ) -> Result<usize, Status> {
        let size = self.size(id)?;
        let count = if paging {
            bytes.len().min(size.saturating_sub(offset))
        } else {
            bytes.len()
        };
        if count == 0 {
            return Ok(0);
        }
        let end = offset.checked_add(count).ok_or(FILE_TOO_LARGE)?;
        if end > self.nodes[&id].data.len() {
            self.resize(id, end, false)?;
        }
        let node = self.nodes.get_mut(&id).ok_or(INVALID)?;
        if offset > node.size {
            node.data[node.size..offset].fill(0);
        }
        node.data[offset..end].copy_from_slice(&bytes[..count]);
        node.size = node.size.max(end);
        Ok(count)
    }

    pub fn children<'a>(&'a self, path: &'a str) -> impl Iterator<Item = &'a Node> {
        self.paths
            .iter()
            .filter(move |(key, _)| !key.is_empty() && parent(key) == path)
            .filter_map(|(_, id)| self.nodes.get(id))
    }

    pub fn can_delete(&self, id: u64) -> Result<(), Status> {
        let node = self.nodes.get(&id).ok_or(INVALID)?;
        match node.path.as_deref() {
            Some("") => Err(DENIED),
            Some(path) if node.directory && self.children(path).next().is_some() => Err(NOT_EMPTY),
            _ => Ok(()),
        }
    }

    pub fn unlink(&mut self, id: u64) -> Result<(), Status> {
        self.can_delete(id)?;
        if let Some(path) = self.nodes.get_mut(&id).ok_or(INVALID)?.path.take() {
            self.paths.remove(&path);
        }
        self.release_unlinked(id);
        Ok(())
    }

    pub fn close(&mut self, id: u64) {
        if let Some(node) = self.nodes.get_mut(&id) {
            node.opens = node.opens.saturating_sub(1);
            self.release_unlinked(id);
        }
    }

    fn release_unlinked(&mut self, id: u64) {
        if self
            .nodes
            .get(&id)
            .is_some_and(|node| node.opens == 0 && node.path.is_none())
            && let Some(removed) = self.nodes.remove(&id)
        {
            self.used -= removed.data.len();
        }
    }

    pub fn rename(
        &mut self,
        id: u64,
        dest: &str,
        name: Vec<u16>,
        replace: bool,
    ) -> Result<(), Status> {
        let node = self.nodes.get(&id).ok_or(INVALID)?;
        let old = node.path.as_ref().ok_or(MISSING)?.clone();
        if old.is_empty() || dest.is_empty() {
            return Err(DENIED);
        }
        if old == dest {
            self.nodes.get_mut(&id).ok_or(INVALID)?.name = name;
            return Ok(());
        }
        let prefix = format!("{old}/");
        if dest.starts_with(&prefix) {
            return Err(DENIED);
        }
        self.check_parent(dest)?;
        if let Some(&other) = self.paths.get(dest) {
            if !replace || node.directory || self.nodes[&other].directory {
                return Err(EXISTS);
            }
            self.unlink(other)?;
        }
        let moves: Vec<_> = self
            .paths
            .range(prefix.clone()..)
            .take_while(|(path, _)| path.starts_with(&prefix))
            .map(|(path, id)| (path.clone(), *id))
            .collect();
        for (path, child) in moves {
            self.paths.remove(&path);
            let updated = format!("{dest}{}", &path[old.len()..]);
            self.nodes.get_mut(&child).ok_or(INVALID)?.path = Some(updated.clone());
            self.paths.insert(updated, child);
        }
        self.paths.remove(&old);
        self.paths.insert(dest.to_owned(), id);
        let node = self.nodes.get_mut(&id).ok_or(INVALID)?;
        node.path = Some(dest.to_owned());
        node.name = name;
        Ok(())
    }
}

impl Node {
    pub fn set_attributes(&mut self, attributes: u32) {
        // Plain regular files/directories only. No sparse, reparse or
        // alternate-stream behavior is advertised by this filesystem.
        let attribute = attributes & (1 | 2 | 4 | 32 | 256);
        self.attributes = if self.directory {
            attribute | 16
        } else if attribute == 0 {
            128
        } else {
            attribute
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn charges_reserved_bytes_and_open_deleted_files() {
        let mut store = Store::new(8, 10);
        let (one, _) = store.open("one", vec![], 2, 0, 0).unwrap();
        let (two, _) = store.open("two", vec![], 2, 0, 0).unwrap();
        assert_eq!(store.resize(one, 9, true), Err(FILE_TOO_LARGE));
        store.resize(one, 6, false).unwrap();
        assert_eq!(store.size(one).unwrap(), 0);
        assert_eq!(store.write(two, 0, b"12345", false), Err(DISK_FULL));
        store.unlink(one).unwrap();
        assert_eq!(store.resize(two, 5, true), Err(DISK_FULL));
        store.close(one);
        assert_eq!(store.write(two, 1, b"1234567", false).unwrap(), 7);
        assert_eq!(store.nodes[&two].data, b"\x001234567");
    }
}
