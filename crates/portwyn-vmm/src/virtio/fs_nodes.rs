//! The files and folders Linux has looked up. A node names its parent, so
//! renaming a folder changes one node and leaves everything inside alone.
//!
//! Linux keeps a node until it drops its own cached name, which it does only
//! when it runs short of memory; closing a file doesn't release it, and
//! virtio-fs has no way to ask for it back.

use std::{
    collections::HashMap,
    ffi::OsStr,
    path::{Path, PathBuf},
    sync::Arc,
};

use super::{ENOENT, ENOMEM, EOVERFLOW, ROOT_NODE};

/// Enough for a few large game folders. A hash table grows by doubling when
/// it is 7/8 full, so this fills a 2^19 table without starting the next one.
pub(super) const MAX_NODES: usize = (1 << 19) / 8 * 7;

struct Node {
    parent: u64,
    name: Arc<OsStr>,
    /// Zero only while Linux still knows something inside this folder.
    lookups: u64,
    #[allow(clippy::box_collection)] // Most nodes are files and have none.
    children: Option<Box<HashMap<Arc<OsStr>, u64>>>,
    /// The name was removed or replaced; the node then only serves open
    /// handles, and nothing below it can be reached.
    unlinked: bool,
}

pub(super) struct Nodes {
    table: HashMap<u64, Node>,
    next: u64,
    pub limit: usize,
}

fn root() -> Node {
    Node {
        parent: ROOT_NODE,
        name: Arc::from(OsStr::new("")),
        lookups: 1,
        children: None,
        unlinked: false,
    }
}

impl Nodes {
    pub fn new() -> Self {
        Self {
            table: HashMap::from([(ROOT_NODE, root())]),
            next: ROOT_NODE + 1,
            limit: MAX_NODES,
        }
    }

    /// Forget everything. Numbers are not used again.
    pub fn clear(&mut self) {
        self.table = HashMap::from([(ROOT_NODE, root())]);
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.table.len()
    }

    #[cfg(test)]
    pub fn contains(&self, node: u64) -> bool {
        self.table.contains_key(&node)
    }

    fn child(&self, parent: u64, name: &OsStr) -> Option<u64> {
        let children = self.table.get(&parent)?.children.as_ref()?;
        children.get(name).copied()
    }

    /// `<share>/<path>`; empty for the synthetic root.
    pub fn path(&self, mut node: u64) -> Result<PathBuf, i32> {
        let mut names = Vec::new();
        while node != ROOT_NODE {
            let entry = self.table.get(&node).ok_or(ENOENT)?;
            if entry.unlinked {
                return Err(ENOENT);
            }
            names.push(&entry.name);
            node = entry.parent;
        }
        let bytes = names.iter().map(|name| name.len() + 1).sum();
        let mut path = PathBuf::with_capacity(bytes);
        path.extend(names.into_iter().rev().map(|name| Path::new(&**name)));
        Ok(path)
    }

    /// Refuse a new name when the table is full, before the Mac creates it.
    pub fn check_room(&self, parent: u64, name: &OsStr) -> Result<(), i32> {
        if self.table.len() >= self.limit && self.child(parent, name).is_none() {
            return Err(ENOMEM);
        }
        Ok(())
    }

    /// The node for a name in a folder, adding one lookup reference.
    pub fn remember(&mut self, parent: u64, name: &OsStr) -> Result<u64, i32> {
        if let Some(node) = self.child(parent, name) {
            let entry = self.table.get_mut(&node).expect("indexed node exists");
            entry.lookups = entry.lookups.checked_add(1).ok_or(EOVERFLOW)?;
            return Ok(node);
        }
        self.check_room(parent, name)?;
        let node = self.next;
        let next = node.checked_add(1).ok_or(EOVERFLOW)?;
        let name: Arc<OsStr> = Arc::from(name);
        let folder = self.table.get_mut(&parent).ok_or(ENOENT)?;
        folder
            .children
            .get_or_insert_default()
            .insert(Arc::clone(&name), node);
        self.next = next;
        self.table.insert(
            node,
            Node {
                parent,
                name,
                lookups: 1,
                children: None,
                unlinked: false,
            },
        );
        Ok(node)
    }

    pub fn forget(&mut self, node: u64, count: u64) {
        if node == ROOT_NODE {
            return;
        }
        if let Some(entry) = self.table.get_mut(&node) {
            entry.lookups = entry.lookups.saturating_sub(count);
            self.release(node);
        }
    }

    /// The name is gone from its folder. Its node stays for open handles.
    pub fn detach(&mut self, parent: u64, name: &OsStr) {
        if let Some(node) = self.child(parent, name) {
            self.table
                .get_mut(&node)
                .expect("indexed node exists")
                .unlinked = true;
            self.unlist(parent, name);
            self.release(parent);
        }
    }

    pub fn rename(&mut self, parent: u64, name: &OsStr, new_parent: u64, new_name: &OsStr) {
        self.detach(new_parent, new_name);
        let Some(node) = self.child(parent, name) else {
            return;
        };
        // macOS refuses to move a folder into itself. A loop here would never
        // reach the root, so don't rely on that.
        let mut above = new_parent;
        while above != ROOT_NODE {
            if above == node {
                return self.detach(parent, name);
            }
            let Some(entry) = self.table.get(&above) else {
                return self.detach(parent, name);
            };
            above = entry.parent;
        }
        let new_name: Arc<OsStr> = Arc::from(new_name);
        self.table
            .get_mut(&new_parent)
            .expect("walked above")
            .children
            .get_or_insert_default()
            .insert(Arc::clone(&new_name), node);
        self.unlist(parent, name);
        let entry = self.table.get_mut(&node).expect("indexed node exists");
        entry.parent = new_parent;
        entry.name = new_name;
        self.release(parent);
    }

    fn unlist(&mut self, parent: u64, name: &OsStr) {
        if let Some(folder) = self.table.get_mut(&parent)
            && let Some(children) = folder.children.as_mut()
        {
            children.remove(name);
            if children.is_empty() {
                folder.children = None;
            } else {
                give_back(children);
            }
        }
    }

    /// Drop a node nobody knows any more, and its folders that were only kept
    /// for it.
    fn release(&mut self, mut node: u64) {
        while node != ROOT_NODE
            && let Some(entry) = self.table.get(&node)
            && entry.lookups == 0
            && entry.children.is_none()
        {
            let entry = self.table.remove(&node).expect("found above");
            if entry.unlinked {
                break;
            }
            self.unlist(entry.parent, &entry.name);
            node = entry.parent;
        }
        give_back(&mut self.table);
    }
}

/// Return memory once a table is mostly empty.
fn give_back<K: std::hash::Hash + Eq, V>(table: &mut HashMap<K, V>) {
    if table.capacity() > 1024 && table.len() < table.capacity() / 8 {
        table.shrink_to(table.len() * 2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(value: &str) -> &OsStr {
        OsStr::new(value)
    }

    #[test]
    fn a_folder_outlives_its_own_forget_while_something_inside_is_known() {
        let mut nodes = Nodes::new();
        let folder = nodes.remember(ROOT_NODE, name("s")).unwrap();
        let file = nodes.remember(folder, name("a")).unwrap();
        nodes.forget(folder, 1);
        assert_eq!(nodes.path(file).unwrap(), Path::new("s/a"));
        assert_eq!(nodes.remember(ROOT_NODE, name("s")), Ok(folder));
        nodes.forget(folder, 1);
        nodes.forget(file, 1);
        assert_eq!(nodes.len(), 1, "only the root is left");
    }

    #[test]
    fn nothing_below_a_removed_folder_can_be_reached() {
        let mut nodes = Nodes::new();
        let folder = nodes.remember(ROOT_NODE, name("s")).unwrap();
        let file = nodes.remember(folder, name("a")).unwrap();
        nodes.detach(ROOT_NODE, name("s"));
        let again = nodes.remember(ROOT_NODE, name("s")).unwrap();
        assert_ne!(again, folder);
        assert_eq!(nodes.path(file), Err(ENOENT));
        assert_ne!(nodes.remember(again, name("a")).unwrap(), file);
        nodes.forget(folder, 1);
        nodes.forget(file, 1);
        assert!(!nodes.contains(folder) && !nodes.contains(file));
        assert_eq!(nodes.len(), 3);
    }

    #[test]
    fn a_folder_moved_into_itself_is_dropped() {
        let mut nodes = Nodes::new();
        let outer = nodes.remember(ROOT_NODE, name("a")).unwrap();
        let inner = nodes.remember(outer, name("b")).unwrap();
        nodes.rename(ROOT_NODE, name("a"), inner, name("c"));
        assert_eq!(nodes.path(outer), Err(ENOENT));
        assert_eq!(nodes.path(inner), Err(ENOENT));
    }

    #[test]
    fn a_table_gives_its_memory_back() {
        let mut nodes = Nodes::new();
        let known: Vec<u64> = (0..20_000)
            .map(|i| nodes.remember(ROOT_NODE, name(&i.to_string())).unwrap())
            .collect();
        for node in known {
            nodes.forget(node, 1);
        }
        assert_eq!(nodes.len(), 1);
        assert!(nodes.table.capacity() <= 1024);
        assert!(nodes.table[&ROOT_NODE].children.is_none());
    }
}
