use super::crypto::{self, Payload};
use super::keys;
use super::stamp;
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

pub fn set(
    home: &Home,
    layer: &Layer,
    name: &str,
    payload: &Payload,
    machine: &str,
) -> Result<String> {
    check_name(name)?;
    if let Payload::Value(bytes) = payload
        && (bytes.contains(&0) || std::str::from_utf8(bytes).is_err())
    {
        return Err(Error::new(format!(
            "{name}: a value must be UTF-8 text with no NUL byte, store it with --file"
        )));
    }
    let recipients = keys::recipients(&home.vault())?;
    let item = layer.dir(home).join(name);
    std::fs::create_dir_all(&item)?;
    let kind = match payload {
        Payload::Value(_) => "value",
        Payload::File { .. } => "file",
    };
    let file = format!("{}-{}.{kind}.age", next_stamp(&item)?, machine_tag(machine));
    crate::fs_util::write_atomic(
        &item.join(&file),
        &crypto::seal(&recipients, payload)?,
        None,
        true,
    )?;
    let _ = std::fs::remove_file(item.join(PIN));
    Ok(format!("{name} set in {} as {file}", layer.label()))
}

pub fn delete(home: &Home, layer: &Layer, name: &str, machine: &str) -> Result<String> {
    check_name(name)?;
    let item = layer.dir(home).join(name);
    std::fs::create_dir_all(&item)?;
    crate::fs_util::write_atomic(
        &item.join(format!(
            "{}-{}.deleted",
            next_stamp(&item)?,
            machine_tag(machine)
        )),
        b"",
        None,
        true,
    )?;
    let _ = std::fs::remove_file(item.join(PIN));
    Ok(format!("{name} deleted in {}", layer.label()))
}

fn next_stamp(item: &Path) -> Result<String> {
    let all = versions(item)?;
    let last = all
        .last()
        .and_then(|v| v.file.split_once('-').map(|(s, _)| s));
    Ok(stamp::now_after(last))
}

pub fn pin(home: &Home, layer: &Layer, name: &str, version: &str) -> Result<String> {
    check_name(name)?;
    let item = layer.dir(home).join(name);
    let all = versions(&item)?;
    let exact = all.iter().find(|v| v.file == version).cloned();
    let prefixed: Vec<Version> = all
        .iter()
        .filter(|v| v.file.starts_with(version))
        .cloned()
        .collect();
    if exact.is_none() && prefixed.len() > 1 {
        return Err(Error::new(format!(
            "{version:?} matches {} versions of {name}: give the full name from history",
            prefixed.len()
        )));
    }
    match exact.or_else(|| prefixed.into_iter().next()) {
        Some(v) if v.kind != Kind::Deleted && deleted_after(&all, &v) => Err(Error::new(format!(
            "{name} was deleted after {} in {}: set a new value instead",
            v.file,
            layer.label()
        ))),
        Some(v) if v.kind != Kind::Deleted => {
            crate::fs_util::write_atomic(
                &item.join(PIN),
                format!("{}\n", v.file).as_bytes(),
                None,
                true,
            )?;
            Ok(format!("{name} in {} now uses {}", layer.label(), v.file))
        }
        _ => Err(Error::new(format!(
            "{name} has no usable version {version:?} in {}",
            layer.label()
        ))),
    }
}

pub fn history(home: &Home, layer: &Layer, name: &str) -> Result<Vec<String>> {
    check_name(name)?;
    let item = layer.dir(home).join(name);
    let now = current(&item)?.map(|v| v.file);
    Ok(versions(&item)?
        .into_iter()
        .map(|v| {
            let mark = if Some(&v.file) == now.as_ref() {
                "*"
            } else {
                " "
            };
            format!("{mark} {}  {}  {:?}", v.time(), v.machine(), v.kind)
        })
        .collect())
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

fn all_layers(home: &Home, project: Option<&str>) -> Result<Vec<Layer>> {
    let mut layers = vec![Layer::Global];
    let projects = match project {
        Some(p) => vec![p.to_string()],
        None => subfolders(&home.vault().join("projects"))?,
    };
    for project in projects {
        for env in environments(home, &project)? {
            layers.push(Layer::Project {
                project: project.clone(),
                env,
            });
        }
    }
    Ok(layers)
}

// `allowed` names the global items that the project may use: their lines
// end with `allowed`.
pub fn list(
    home: &Home,
    project: Option<&str>,
    pattern: Option<&str>,
    allowed: &[String],
) -> Result<Vec<String>> {
    let mut layers = vec![Layer::Global];
    if let Some(p) = project {
        layers = all_layers(home, Some(p))?;
    }
    let mut lines = Vec::new();
    for layer in layers {
        let dir = layer.dir(home);
        for name in names(&dir)? {
            if pattern.is_some_and(|p| !glob_match(p, &name)) {
                continue;
            }
            let item = dir.join(&name);
            let count = versions(&item)?.len();
            let kind = current(&item)?
                .map(|v| format!("{:?}", v.kind))
                .unwrap_or_default();
            let mark = if project.is_some() && layer == Layer::Global && allowed.contains(&name) {
                "  allowed"
            } else {
                ""
            };
            lines.push(format!(
                "{name}  {}  {kind}  {count} version(s){mark}",
                layer.label()
            ));
        }
    }
    Ok(lines)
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

// True when the global layer holds a value or a file under this name.
pub fn global_is_set(home: &Home, name: &str) -> Result<bool> {
    check_name(name)?;
    Ok(current(&Layer::Global.dir(home).join(name))?.is_some_and(|v| v.kind != Kind::Deleted))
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

fn stored_digest(identity: &age::pq::Identity, item: &Path) -> Result<Option<Vec<u8>>> {
    use sha2::{Digest, Sha256};
    match current(item)? {
        Some(v) if v.kind == Kind::Value => {
            match crypto::open(identity, &std::fs::read(item.join(&v.file))?)? {
                Payload::Value(bytes) => Ok(Some(Sha256::digest(bytes.as_slice()).to_vec())),
                Payload::File { .. } => Ok(None),
            }
        }
        _ => Ok(None),
    }
}

pub struct Imported {
    pub lines: Vec<String>,
    pub ok: bool,
    // The names that the import wrote.
    pub changed: Vec<String>,
}

// Writes each value that differs from the one in use in the layer, then
// reads every value back from disk and compares its SHA-256 with the file.
// With check, it compares and writes nothing. It never prints a value.
pub fn import(
    home: &Home,
    layer: &Layer,
    entries: &[super::dotenv::Entry],
    machine: &str,
    check: bool,
) -> Result<Imported> {
    use sha2::{Digest, Sha256};
    let values: Vec<(&str, &str)> = entries
        .iter()
        .filter_map(|e| e.value.as_deref().map(|v| (e.name.as_str(), v)))
        .collect();
    let skipped = entries.len() - values.len();
    if values.is_empty() {
        return Err(Error::new("the file holds no value to import"));
    }
    for (name, value) in &values {
        check_name(name)?;
        if value.contains('\0') {
            return Err(Error::new(format!("{name}: a value must have no NUL byte")));
        }
    }
    let identity = keys::load_identity()?;
    if !check {
        keys::recipients(&home.vault())?;
    }
    let dir = layer.dir(home);
    let mut differ = Vec::new();
    for (name, value) in &values {
        let want = Sha256::digest(value.as_bytes()).to_vec();
        if stored_digest(&identity, &dir.join(name))? != Some(want) {
            differ.push(*name);
        }
    }
    let read = values.len();
    let unchanged = read - differ.len();
    let mut lines = Vec::new();
    if check {
        lines.extend(differ.iter().map(|n| format!("{n} differs")));
        lines.push(format!(
            "read {read}, skipped {skipped}, unchanged {unchanged}, differ {}",
            differ.len()
        ));
        return Ok(Imported {
            ok: differ.is_empty(),
            lines,
            changed: Vec::new(),
        });
    }
    for name in &differ {
        let (_, value) = values.iter().find(|(n, _)| n == name).expect("listed");
        set(
            home,
            layer,
            name,
            &Payload::value(value.as_bytes().to_vec()),
            machine,
        )?;
    }
    let mut proven = 0;
    for (name, value) in &values {
        let want = Sha256::digest(value.as_bytes()).to_vec();
        if stored_digest(&identity, &dir.join(name))? == Some(want) {
            proven += 1;
        } else {
            lines.push(format!("{name} differs after the import"));
        }
    }
    lines.push(format!(
        "read {read}, skipped {skipped}, set {}, unchanged {unchanged}, proven {proven}",
        differ.len()
    ));
    Ok(Imported {
        ok: proven == read,
        lines,
        changed: differ.iter().map(|n| n.to_string()).collect(),
    })
}

// Re-encrypts every version in place: the same file name, the same
// content, new recipients. Order and pins stay as they are.
pub fn rotate(home: &Home) -> Result<Vec<String>> {
    let identity = keys::load_identity()?;
    let recipients = keys::recipients(&home.vault())?;
    let mut rotated = Vec::new();
    let mut files = 0;
    for layer in all_layers(home, None)? {
        let dir = layer.dir(home);
        for name in names(&dir)? {
            let item = dir.join(&name);
            let live: Vec<Version> = versions(&item)?
                .into_iter()
                .filter(|v| v.kind != Kind::Deleted)
                .collect();
            for v in &live {
                let path = item.join(&v.file);
                let payload = crypto::open(&identity, &std::fs::read(&path)?)?;
                let sealed = crypto::seal(&recipients, &payload)?;
                crate::fs_util::write_atomic(&path, &sealed, None, true)?;
                files += 1;
            }
            if !live.is_empty() {
                rotated.push(format!("{name} ({})", layer.label()));
            }
        }
    }
    let mut report = vec![format!(
        "re-encrypted {files} version(s) of {} secret(s) to the current recipients",
        rotated.len()
    )];
    if !rotated.is_empty() {
        report.push(format!(
            "if a machine was removed, change these values at their source too: {}",
            rotated.join(", ")
        ));
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::{Kind, Layer, current, delete, glob_match, history, pin};
    use crate::Home;
    use std::path::PathBuf;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "a3t-store-test-{}-{tag}",
            crate::fs_util::unique_tag()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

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

    #[test]
    fn pin_and_history_reject_invalid_secret_names_without_touching_outside_paths() {
        let root = scratch("name-check");
        let home = Home {
            root: root.join("store"),
        };
        let layer = Layer::project("myapp", None).unwrap();
        let outside = layer.dir(&home).parent().unwrap().join("OTHER");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("20261203T000000.000Z-mac.value.age"), b"x").unwrap();

        for bad in ["../OTHER", "/tmp/OTHER", "lower", "A/B", ""] {
            assert!(pin(&home, &layer, bad, "20261203").is_err(), "pin {bad:?}");
            assert!(history(&home, &layer, bad).is_err(), "history {bad:?}");
        }
        assert!(!outside.join("pin").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn delete_in_same_millisecond_beats_existing_value_version() {
        let root = scratch("same-ms-delete");
        let home = Home {
            root: root.join("store"),
        };
        let layer = Layer::project("myapp", None).unwrap();
        let item = layer.dir(&home).join("API_KEY");
        std::fs::create_dir_all(&item).unwrap();
        // Pre-populate a value version stamped at or slightly ahead of now so
        // delete() sees a same-millisecond (or later) existing version.
        let future_stamp = "20990101T000000.000Z";
        let existing = format!("{future_stamp}-alpha.value.age");
        std::fs::write(item.join(&existing), b"cipher").unwrap();

        delete(&home, &layer, "API_KEY", "alpha").unwrap();
        let cur = current(&item).unwrap().expect("version present");
        assert_eq!(
            cur.kind,
            Kind::Deleted,
            "expected Deleted to sort after {existing}, got {}",
            cur.file
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
