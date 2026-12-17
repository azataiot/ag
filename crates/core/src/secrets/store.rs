use crate::{Error, Home, Result};
use std::path::{Path, PathBuf};

pub const BASE: &str = "base";
const PIN: &str = "pin";

#[derive(Debug, Clone, PartialEq)]
pub enum Layer {
    Global,
    Project { project: String, env: String },
}

impl Layer {
    pub fn project(project: &str, env: Option<&str>) -> Result<Layer> {
        crate::docs::check_part(project)?;
        let env = env.unwrap_or(BASE);
        check_env(env)?;
        Ok(Layer::Project {
            project: project.to_string(),
            env: env.to_string(),
        })
    }

    pub fn dir(&self, home: &Home) -> PathBuf {
        match self {
            Layer::Global => home.vault().join("global"),
            Layer::Project { project, env } => {
                home.vault().join("projects").join(project).join(env)
            }
        }
    }

    pub fn label(&self) -> String {
        match self {
            Layer::Global => "global".to_string(),
            Layer::Project { env, .. } => env.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Value,
    File,
    Deleted,
}

#[derive(Debug, Clone)]
pub struct Version {
    pub file: String,
    pub kind: Kind,
}

impl Version {
    pub fn machine(&self) -> &str {
        self.file
            .split_once('-')
            .map(|(_, rest)| rest.split('.').next().unwrap_or(""))
            .unwrap_or("")
    }

    pub fn time(&self) -> &str {
        self.file.split_once('-').map(|(t, _)| t).unwrap_or("")
    }
}

pub fn check_name(name: &str) -> Result<()> {
    let mut chars = name.chars();
    let ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_uppercase() || c == '_')
        && chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    if ok {
        Ok(())
    } else {
        Err(Error::new(format!(
            "secret name {name:?} must match ^[A-Z_][A-Z0-9_]*$"
        )))
    }
}

pub fn check_env(env: &str) -> Result<()> {
    let mut chars = env.chars();
    let ok = chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if !ok || env == "global" {
        return Err(Error::new(format!(
            "environment {env:?} must match ^[a-z][a-z0-9_]*$ and not be global"
        )));
    }
    Ok(())
}

pub fn machine_tag(machine: &str) -> String {
    let tag: String = machine
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_lowercase();
    if tag.is_empty() {
        "mac".to_string()
    } else {
        tag
    }
}

pub fn versions(item: &Path) -> Result<Vec<Version>> {
    let entries = match std::fs::read_dir(item) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(Error::new(format!("cannot read {}: {e}", item.display()))),
    };
    let mut out = Vec::new();
    for entry in entries {
        let Ok(file) = entry?.file_name().into_string() else {
            continue;
        };
        let kind = if file.ends_with(".value.age") {
            Kind::Value
        } else if file.ends_with(".file.age") {
            Kind::File
        } else if file.ends_with(".deleted") {
            Kind::Deleted
        } else {
            continue;
        };
        out.push(Version { file, kind });
    }
    out.sort_by(|a, b| a.file.cmp(&b.file));
    Ok(out)
}

fn deleted_after(all: &[Version], v: &Version) -> bool {
    all.iter()
        .any(|d| d.kind == Kind::Deleted && d.file > v.file)
}

pub fn current(item: &Path) -> Result<Option<Version>> {
    let all = versions(item)?;
    // A pin holds only until a newer delete arrives, so a pin made offline
    // never brings back a secret another Mac deleted.
    if let Ok(pinned) = std::fs::read_to_string(item.join(PIN))
        && let Some(v) = all
            .iter()
            .find(|v| v.file == pinned.trim() && v.kind != Kind::Deleted)
        && !deleted_after(&all, v)
    {
        return Ok(Some(v.clone()));
    }
    Ok(all.last().cloned())
}

pub fn names(dir: &Path) -> Result<Vec<String>> {
    Ok(subfolders(dir)?
        .into_iter()
        .filter(|n| check_name(n).is_ok())
        .collect())
}

// A missing folder is empty. A folder that cannot be read is an error, so
// a lookup never falls through to a lower layer by accident.
fn subfolders(dir: &Path) -> Result<Vec<String>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(Error::new(format!("cannot read {}: {e}", dir.display()))),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir()
            && let Ok(name) = entry.file_name().into_string()
        {
            out.push(name);
        }
    }
    out.sort();
    Ok(out)
}

pub fn projects(home: &Home) -> Result<Vec<String>> {
    subfolders(&home.vault().join("projects"))
}

pub fn environments(home: &Home, project: &str) -> Result<Vec<String>> {
    Ok(subfolders(&home.vault().join("projects").join(project))?
        .into_iter()
        .filter(|n| check_env(n).is_ok())
        .collect())
}

// Linear-time wildcard matching (`*` matches any sequence of characters).
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ti));
            pi += 1;
        } else if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, ti));
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

#[derive(Debug)]
pub struct Resolved {
    pub name: String,
    pub layer: String,
    pub path: PathBuf,
    pub kind: Kind,
}

pub struct Resolution {
    pub items: Vec<Resolved>,
    pub hidden: Vec<String>,
}

// Lookup order: the environment, then base, then the global items the
// project may use. A delete marker in a higher layer hides the
// lower layers for that name, and `run` also removes that name from the
// environment the command inherits.
pub fn resolve(
    home: &Home,
    project: &str,
    env: Option<&str>,
    globals: &[String],
) -> Result<Resolution> {
    let mut layers = Vec::new();
    if let Some(env) = env.filter(|e| *e != BASE) {
        let layer = Layer::project(project, Some(env))?;
        if !layer.dir(home).is_dir() {
            return Err(Error::new(format!("{project} has no environment {env:?}")));
        }
        layers.push(layer);
    }
    layers.push(Layer::project(project, None)?);
    let mut seen = std::collections::BTreeSet::new();
    let mut items = Vec::new();
    let mut hidden = Vec::new();
    for layer in &layers {
        let dir = layer.dir(home);
        for name in names(&dir)? {
            if !seen.insert(name.clone()) {
                continue;
            }
            match current(&dir.join(&name))? {
                Some(v) if v.kind != Kind::Deleted => items.push(Resolved {
                    path: dir.join(&name).join(&v.file),
                    name,
                    layer: layer.label(),
                    kind: v.kind,
                }),
                _ => hidden.push(name),
            }
        }
    }
    let global = Layer::Global.dir(home);
    for name in globals {
        check_name(name)?;
        if !seen.insert(name.clone()) {
            continue;
        }
        match current(&global.join(name))? {
            Some(v) if v.kind != Kind::Deleted => items.push(Resolved {
                path: global.join(name).join(&v.file),
                name: name.clone(),
                layer: "global".to_string(),
                kind: v.kind,
            }),
            _ => {
                return Err(Error::new(format!(
                    "{name} is a global secret this project may use, but it is not set: set it with `ag secrets set --global {name}`"
                )));
            }
        }
    }
    Ok(Resolution { items, hidden })
}

#[cfg(test)]
mod tests {
    use super::{Layer, glob_match};

    #[test]
    fn glob_matches_prefixes_and_infixes() {
        assert!(glob_match("S3_*", "S3_ACCESS_KEY"));
        assert!(glob_match("*_KEY", "S3_ACCESS_KEY"));
        assert!(glob_match("SMTP_HOST", "SMTP_HOST"));
        assert!(!glob_match("S3_*", "SMTP_HOST"));
        assert!(glob_match("*é*", "café_key"));
        assert!(!glob_match("*a*a*a*a*a*a*a*a*a*a*b", &"a".repeat(60)));
    }

    #[test]
    fn layer_project_rejects_path_traversal_and_invalid_names() {
        for bad in ["", ".", "..", "../escape", "a/b", ".hidden", "/abs"] {
            assert!(Layer::project(bad, None).is_err(), "{bad:?}");
        }
        assert!(Layer::project("myapp", None).is_ok());
        assert!(Layer::project("my.app_1-x", Some("prod")).is_ok());
    }
}
