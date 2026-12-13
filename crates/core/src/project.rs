use crate::docs::check_part;
use crate::{Error, Result};
use std::path::{Path, PathBuf};
use toml::Table;

// Whether a3t owns a repo's session hooks. a3t knows only its own name: a
// repo with no key, or with the name of another tool, is not a3t's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Store {
    A3t,
    Other(Option<String>),
}

// The project file. `az.toml` is its former name: a folder with no
// `ag.toml` still reads it, and `ag doctor` asks to rename it.
pub const CONFIG_FILE: &str = "ag.toml";
pub const LEGACY_CONFIG_FILE: &str = "az.toml";

#[derive(Debug)]
pub struct Project {
    pub name: String,
    pub root: PathBuf,
    pub table: Table,
    // The file that was read: `ag.toml`, or `az.toml` in a folder without one.
    pub file: PathBuf,
}

impl Project {
    pub fn find(start: &Path) -> Result<Project> {
        Project::find_optional(start)?.ok_or_else(|| {
            Error::new(format!(
                "no {CONFIG_FILE} (or {LEGACY_CONFIG_FILE}) in {} or any parent folder",
                start.display()
            ))
        })
    }

    pub fn find_optional(start: &Path) -> Result<Option<Project>> {
        Self::find_file(start)
            .map(|path| Self::load(&path))
            .transpose()
    }

    // The nearest folder with a project file wins. In one folder `ag.toml`
    // comes before `az.toml`.
    pub(crate) fn find_file(start: &Path) -> Option<PathBuf> {
        start.ancestors().find_map(|dir| {
            [CONFIG_FILE, LEGACY_CONFIG_FILE]
                .into_iter()
                .map(|name| dir.join(name))
                .find(|candidate| candidate.is_file())
        })
    }

    // Whether the project still reads its file under the former name.
    pub fn is_legacy(&self) -> bool {
        self.file
            .file_name()
            .is_some_and(|n| n == LEGACY_CONFIG_FILE)
    }

    // A note for a project that still uses `az.toml`, or that keeps both
    // files, where `az.toml` is ignored.
    pub fn file_notice(&self) -> Option<String> {
        if self.is_legacy() {
            Some(format!(
                "{} is the former name of the project file: run `ag migrate` to rename it to {CONFIG_FILE}",
                self.file.display()
            ))
        } else if self.root.join(LEGACY_CONFIG_FILE).is_file() {
            Some(format!(
                "{} is ignored because {} is beside it: delete it once nothing in it is missing from {CONFIG_FILE}",
                self.root.join(LEGACY_CONFIG_FILE).display(),
                self.file.display()
            ))
        } else {
            None
        }
    }

    // The global secrets that `[secrets] global` of the project file lists,
    // the former place of the list. The list now lives in the store.
    pub fn listed_globals(&self) -> Vec<String> {
        self.table
            .get("secrets")
            .and_then(|s| s.get("global"))
            .and_then(|g| g.as_array())
            .map(|items| {
                items
                    .iter()
                    .filter_map(|i| i.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn allow_list_notice(&self) -> Option<String> {
        (!self.listed_globals().is_empty()).then(|| {
            format!(
                "{} names global secrets in [secrets] global, a file the repo commits: run `ag migrate` to move the list into the store",
                self.file.display()
            )
        })
    }

    pub fn store(&self) -> Result<Store> {
        match self.table.get("project").and_then(|p| p.get("store")) {
            None => Ok(Store::Other(None)),
            Some(value) => match value.as_str() {
                Some("a3t") => Ok(Store::A3t),
                Some(other) => Ok(Store::Other(Some(other.to_string()))),
                None => Err(Error::new(format!(
                    "{}: [project] store must be text, such as \"a3t\"",
                    self.file.display()
                ))),
            },
        }
    }

    pub fn load(toml_path: &Path) -> Result<Project> {
        let text = std::fs::read_to_string(toml_path)?;
        let table: Table = text
            .parse()
            .map_err(|e| Error::new(format!("{} is not valid TOML: {e}", toml_path.display())))?;
        let name = table
            .get("project")
            .and_then(|p| p.get("name"))
            .and_then(|n| n.as_str())
            .filter(|n| !n.is_empty())
            .ok_or_else(|| Error::new(format!("{} has no [project] name", toml_path.display())))?
            .to_string();
        if check_part(&name).is_err() {
            return Err(Error::new(format!(
                "{}: project name {name:?} must be one plain folder name: \
                 letters, digits, '.', '_' and '-', not starting with '.'",
                toml_path.display()
            )));
        }
        let root = toml_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        Ok(Project {
            name,
            root,
            table,
            file: toml_path.to_path_buf(),
        })
    }

    pub fn workflow(&self, key: &str) -> Option<&toml::Value> {
        self.table.get("workflow").and_then(|w| w.get(key))
    }
}
