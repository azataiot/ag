use crate::docs::check_part;
use crate::{Error, Result};
use std::path::{Path, PathBuf};
use toml::Table;

// Whether ag owns a repo's session hooks. ag knows only its own names,
// `ag` and the former `a3t`: a repo with no key, or with the name of another
// tool, is not ag's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Store {
    Ag,
    Other(Option<String>),
}

// The `[project] store` values that name ag.
pub const STORE_NAMES: [&str; 2] = ["ag", "a3t"];

// The project file. `az.toml` was its name before ag: ag no longer reads
// it, and a folder that has one and no `ag.toml` is an error that says to
// rename it, so that a project is never silently left without its file.
pub const CONFIG_FILE: &str = "ag.toml";
pub const FORMER_CONFIG_FILE: &str = "az.toml";

// The error for a folder whose project file still has its former name.
pub fn former_file_error(file: &Path) -> Error {
    Error::new(format!(
        "{} has the former name of the project file, which ag no longer reads: rename it to {CONFIG_FILE} (git mv {FORMER_CONFIG_FILE} {CONFIG_FILE})",
        file.display()
    ))
}

#[derive(Debug)]
pub struct Project {
    pub name: String,
    pub root: PathBuf,
    pub table: Table,
    // The file that was read: `ag.toml`, or `az.toml` in a folder without one.
    pub file: PathBuf,
}

// The project file of one folder: `ag.toml`, or the error for an `az.toml`
// with no `ag.toml` beside it.
fn file_in(dir: &Path) -> Result<Option<PathBuf>> {
    let file = dir.join(CONFIG_FILE);
    if file.is_file() {
        return Ok(Some(file));
    }
    let former = dir.join(FORMER_CONFIG_FILE);
    if former.is_file() {
        return Err(former_file_error(&former));
    }
    Ok(None)
}

impl Project {
    pub fn find(start: &Path) -> Result<Project> {
        Project::find_optional(start)?.ok_or_else(|| {
            Error::new(format!(
                "no {CONFIG_FILE} in {} or any parent folder",
                start.display()
            ))
        })
    }

    pub fn find_optional(start: &Path) -> Result<Option<Project>> {
        Self::find_file(start)?
            .map(|path| Self::load(&path))
            .transpose()
    }

    // The nearest folder with a project file wins. An `az.toml` alone in a
    // folder stops the search with the error that says to rename it.
    pub fn find_file(start: &Path) -> Result<Option<PathBuf>> {
        for dir in start.ancestors() {
            if let Some(file) = file_in(dir)? {
                return Ok(Some(file));
            }
        }
        Ok(None)
    }

    // A note for a project that keeps an `az.toml` beside its `ag.toml`,
    // where ag reads only `ag.toml`.
    pub fn file_notice(&self) -> Option<String> {
        let former = self.root.join(FORMER_CONFIG_FILE);
        former.is_file().then(|| {
            format!(
                "{} is not read, as ag reads only {}: delete it once nothing in it is missing from {CONFIG_FILE}",
                former.display(),
                self.file.display()
            )
        })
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
                Some(name) if STORE_NAMES.contains(&name) => Ok(Store::Ag),
                Some(other) => Ok(Store::Other(Some(other.to_string()))),
                None => Err(Error::new(format!(
                    "{}: [project] store must be text, such as \"ag\"",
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
