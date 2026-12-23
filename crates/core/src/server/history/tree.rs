// A file tree that gives the id git gives it, so that the rows of the history
// prove themselves against the commit they came from. Only the folders that
// changed are counted again.

use super::{Entry, Kind, object_id};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Tree {
    files: BTreeMap<String, Entry>,
    folders: BTreeMap<String, Folder>,
    id: Option<String>,
}

type Folder = Box<Tree>;

impl Tree {
    pub fn of(files: &BTreeMap<String, Entry>) -> Tree {
        let mut tree = Tree::default();
        for (path, entry) in files {
            tree.set(path, Some(entry.clone()));
        }
        tree
    }

    pub fn get(&self, path: &str) -> Option<&Entry> {
        match path.split_once('/') {
            Some((folder, rest)) => self.folders.get(folder)?.get(rest),
            None => self.files.get(path),
        }
    }

    pub fn set(&mut self, path: &str, entry: Option<Entry>) {
        self.id = None;
        let Some((folder, rest)) = path.split_once('/') else {
            match entry {
                Some(entry) => self.files.insert(path.to_string(), entry),
                None => self.files.remove(path),
            };
            return;
        };
        let inner = self.folders.entry(folder.to_string()).or_default();
        inner.set(rest, entry);
        // Git holds no empty folder.
        if inner.files.is_empty() && inner.folders.is_empty() {
            self.folders.remove(folder);
        }
    }

    pub fn id(&mut self) -> String {
        if let Some(id) = &self.id {
            return id.clone();
        }
        // Git sorts a folder as if its name ended in `/`.
        let mut entries: Vec<(String, &str, &str, String)> = Vec::new();
        for (name, entry) in &self.files {
            let mode = match entry.kind {
                Kind::File { executable: false } => "100644",
                Kind::File { executable: true } => "100755",
                Kind::Link => "120000",
            };
            entries.push((name.clone(), mode, name, entry.text.clone()));
        }
        for (name, folder) in &mut self.folders {
            entries.push((format!("{name}/"), "40000", name, folder.id()));
        }
        entries.sort();
        let mut bytes = Vec::new();
        for (_, mode, name, id) in entries {
            bytes.extend_from_slice(format!("{mode} {name}\0").as_bytes());
            for at in (0..id.len()).step_by(2) {
                bytes.push(u8::from_str_radix(&id[at..at + 2], 16).unwrap_or_default());
            }
        }
        let id = object_id("tree", &bytes);
        self.id = Some(id.clone());
        id
    }
}
