use crate::docs::{check_part, is_link, kind_dir};
use crate::{Error, Home, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const CLIENT: [&str; 5] = [
    "uvx",
    "--quiet",
    "--from",
    "huggingface_hub[hf_xet]==2.5.0",
    "hf",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Dataset {
    #[serde(skip)]
    pub name: String,
    pub repo: String,
    pub kind: String,
    pub revision: String,
    pub pushed_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep: Option<Keep>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Keep {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub other_form: bool,
}

pub struct Hub {
    pub endpoint: String,
    pub namespace: String,
    pub second_copy: bool,
    pub token: String,
}

pub fn hub(access: crate::user_settings::HubAccess, token: String) -> Hub {
    Hub {
        endpoint: access.endpoint,
        namespace: access.namespace,
        second_copy: access.second_copy,
        token,
    }
}

fn check_kind(kind: &str) -> Result<()> {
    match kind {
        "dataset" | "model" => Ok(()),
        _ => Err(Error::new(format!(
            "kind must be dataset or model, not {kind:?}"
        ))),
    }
}

fn is_repo_name(n: &str) -> bool {
    n.len() <= 96
        && n.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && !n.ends_with(['-', '.'])
        && !n.ends_with(".git")
        && !n.contains("--")
        && !n.contains("..")
        && n.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '.' | '_'))
}

// The hub client's own repo id rules, so a3t never records a repo that every
// later pull would fail on. A write names the namespace of this user's hub.
// A read has none: a machine with no hub settings, such as a web host, still
// lists the datasets.
fn check_repo(repo: &str, namespace: Option<&str>) -> Result<()> {
    let ok = repo.split_once('/').is_some_and(|(space, name)| {
        namespace.map_or(is_repo_name(space), |wanted| space == wanted) && is_repo_name(name)
    });
    if ok {
        Ok(())
    } else {
        Err(Error::new(format!(
            "{repo:?} must be {}/<name>: at most 96 lowercase letters, digits, `-`, `.` and `_`, starting with a letter or digit, not ending in `-`, `.` or `.git`, with no `--` or `..`",
            namespace.unwrap_or("<namespace>")
        )))
    }
}

fn is_commit(id: &str) -> bool {
    id.len() == 40
        && id
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

pub fn repo_for(namespace: &str, project: &str, name: &str) -> String {
    format!("{namespace}/{project}-{name}").to_ascii_lowercase()
}

fn datasets_dir(home: &Home, project: &str) -> Result<PathBuf> {
    let dir = kind_dir(home, project, "datasets")?;
    if is_link(&dir) {
        return Err(Error::new(format!("{} is a symlink", dir.display())));
    }
    Ok(dir)
}

fn file(home: &Home, project: &str, name: &str) -> Result<PathBuf> {
    check_part(name)?;
    let path = datasets_dir(home, project)?.join(format!("{name}.toml"));
    if is_link(&path) {
        return Err(Error::new(format!("{} is a symlink", path.display())));
    }
    Ok(path)
}

// None only when no pointer exists. A pointer that cannot be read or does
// not hold a valid pin is an error, so no command takes it for a new dataset.
fn find(home: &Home, project: &str, name: &str) -> Result<Option<Dataset>> {
    let path = file(home, project, name)?;
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Error::new(format!("{}: {e}", path.display()))),
    };
    let bad = |e: String| Error::new(format!("{}: {e}", path.display()));
    let mut d: Dataset = toml::from_str(&text).map_err(|e| bad(e.to_string()))?;
    check_repo(&d.repo, None).map_err(|e| bad(e.to_string()))?;
    check_kind(&d.kind).map_err(|e| bad(e.to_string()))?;
    if !is_commit(&d.revision) {
        return Err(bad(format!("{:?} is not a full commit id", d.revision)));
    }
    d.name = name.to_string();
    Ok(Some(d))
}

pub fn load(home: &Home, project: &str, name: &str) -> Result<Dataset> {
    find(home, project, name)?
        .ok_or_else(|| Error::new(format!("{project} has no dataset {name:?}")))
}

// Where the pointers of a project are kept: the store on this machine, or
// an ag server. The hub work of a push, an add or a pull runs on this
// machine either way, since it needs the local files; only the pointer is
// read and written through this.
pub trait Pointers {
    // None only when no pointer exists, as `find` answers.
    fn pointer(&self, project: &str, name: &str) -> Result<Option<Dataset>>;
    fn save_pointer(&self, project: &str, d: &Dataset) -> Result<()>;
    // The name a kept copy records as the machine that holds it.
    fn machine(&self) -> Result<String>;
    // The source itself, when it is a file in a doc folder of the store,
    // which stays in place and so is the kept copy of its push.
    fn kept_in_place(&self, _source: &Path) -> Option<PathBuf> {
        None
    }
}

impl Pointers for Home {
    fn pointer(&self, project: &str, name: &str) -> Result<Option<Dataset>> {
        find(self, project, name)
    }

    fn save_pointer(&self, project: &str, d: &Dataset) -> Result<()> {
        save(self, project, d)
    }

    fn machine(&self) -> Result<String> {
        Ok(self.settings()?.machine)
    }

    fn kept_in_place(&self, source: &Path) -> Option<PathBuf> {
        doc_file(self, source)
    }
}

fn load_from(store: &dyn Pointers, project: &str, name: &str) -> Result<Dataset> {
    store
        .pointer(project, name)?
        .ok_or_else(|| Error::new(format!("{project} has no dataset {name:?}")))
}

// A pointer and its name together, as the ag server lists and reads them:
// the name is the file's, so the pointer file itself does not hold it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    #[serde(flatten)]
    pub dataset: Dataset,
}

// The same checks as a read, so the ag server records only a pointer that
// every later read takes.
fn check_pointer(d: &Dataset) -> Result<()> {
    check_repo(&d.repo, None)?;
    check_kind(&d.kind)?;
    if !is_commit(&d.revision) {
        return Err(Error::invalid(format!(
            "{:?} is not a full commit id",
            d.revision
        )));
    }
    Ok(())
}

// Writes a pointer that a machine sent, as the ag server does for `ag data
// push` and `ag data add`. The file it replaces must itself read, so a
// pointer left broken by hand is never written over unseen.
pub fn put(home: &Home, project: &str, name: &str, d: &Dataset) -> Result<PathBuf> {
    check_part(name)?;
    check_pointer(d).map_err(|e| Error::invalid(e.to_string()))?;
    find(home, project, name)?;
    let d = Dataset {
        name: name.to_string(),
        ..d.clone()
    };
    save(home, project, &d)?;
    file(home, project, name)
}

fn replace_file(path: &Path, bytes: &[u8]) -> Result<()> {
    crate::fs_util::write_atomic(path, bytes, None, true)
}

fn save(home: &Home, project: &str, d: &Dataset) -> Result<()> {
    let path = file(home, project, &d.name)?;
    std::fs::create_dir_all(datasets_dir(home, project)?)?;
    let text = toml::to_string(d).map_err(|e| Error::new(e.to_string()))?;
    replace_file(&path, text.as_bytes())
}

fn names(home: &Home, project: &str) -> Result<Vec<String>> {
    let dir = datasets_dir(home, project)?;
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(Error::new(format!("{}: {e}", dir.display()))),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| Error::new(format!("{}: {e}", dir.display())))?;
        if let Some(name) = entry.file_name().to_string_lossy().strip_suffix(".toml")
            && check_part(name).is_ok()
        {
            out.push(name.to_string());
        }
    }
    out.sort();
    Ok(out)
}

// The pointers that load, and the names of those that do not, such as one
// left with conflict markers.
#[derive(Debug, Default)]
pub struct Listing {
    pub datasets: Vec<Dataset>,
    pub unreadable: Vec<String>,
}

pub fn list(home: &Home, project: &str) -> Result<Listing> {
    let mut out = Listing::default();
    for name in names(home, project)? {
        match load(home, project, &name) {
            Ok(d) => out.datasets.push(d),
            Err(_) => out.unreadable.push(name),
        }
    }
    Ok(out)
}

// Follows symlinks, as the hub client does for linked files, so a link whose
// target is gone counts as a missing copy. A push refuses linked folders.
pub fn measure(path: &Path) -> Result<(u64, u64)> {
    let mut seen = std::collections::HashSet::new();
    measure_in(path, &mut seen)
}

fn measure_in(path: &Path, seen: &mut std::collections::HashSet<(u64, u64)>) -> Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path)?;
    if meta.is_file() {
        return Ok((1, meta.len()));
    }
    if !meta.is_dir() {
        return Ok((0, 0));
    }
    let id = (meta.dev(), meta.ino());
    if !seen.insert(id) {
        return Err(Error::new(format!(
            "{} contains a cyclic symlink",
            path.display()
        )));
    }
    let res = (|| -> Result<(u64, u64)> {
        let mut files = 0;
        let mut bytes = 0;
        for entry in std::fs::read_dir(path)? {
            let path = entry?.path();
            let meta = std::fs::metadata(&path)?;
            if meta.is_dir() {
                let (f, b) = measure_in(&path, seen)?;
                files += f;
                bytes += b;
            } else if meta.is_file() {
                files += 1;
                bytes += meta.len();
            }
        }
        Ok((files, bytes))
    })();
    seen.remove(&id);
    res
}

// The hub client lists a folder with a glob that does not descend into a
// linked folder, so its files would count as removed.
fn linked_folder(dir: &Path) -> Result<Option<PathBuf>> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_symlink() && path.is_dir() {
            return Ok(Some(path));
        }
        if kind.is_dir()
            && let Some(link) = linked_folder(&path)?
        {
            return Ok(Some(link));
        }
    }
    Ok(None)
}

pub enum KeepState {
    Ok,
    Changed,
    Missing,
    Unverified,
    Note,
    OtherForm,
    None,
}

impl KeepState {
    pub fn label(&self) -> &'static str {
        match self {
            KeepState::Ok => "kept copy ok",
            KeepState::Changed => "kept copy changed",
            KeepState::Missing => "kept copy missing",
            KeepState::Unverified => "kept copy unverified",
            KeepState::Note => "kept copy unverified (a note)",
            KeepState::OtherForm => "kept copy unverified (other form)",
            KeepState::None => "no kept copy",
        }
    }
}

pub fn keep_state(d: &Dataset, machine: &str) -> KeepState {
    let Some(keep) = &d.keep else {
        return KeepState::None;
    };
    let (Some(on), Some(path)) = (&keep.machine, &keep.path) else {
        return KeepState::Note;
    };
    let same = if keep.other_form {
        KeepState::OtherForm
    } else {
        KeepState::Ok
    };
    if on != machine {
        return match same {
            KeepState::OtherForm => KeepState::OtherForm,
            _ => KeepState::Unverified,
        };
    }
    match measure(Path::new(path)) {
        Ok((files, bytes)) if Some(files) == keep.files && Some(bytes) == keep.bytes => same,
        Ok(_) => KeepState::Changed,
        Err(_) => KeepState::Missing,
    }
}

fn mask(text: &str, token: &str) -> String {
    if token.is_empty() {
        text.to_string()
    } else {
        text.replace(token, "***")
    }
}

// The hub client runs with the token in its environment only, and its output
// is masked, because an error from it can echo a request with the token.
fn client(hub: &Hub, args: &[&str]) -> Result<String> {
    let custom = if cfg!(debug_assertions) {
        std::env::var("A3T_HF_COMMAND").ok()
    } else {
        None
    };
    let mut cmd = match &custom {
        Some(program) => std::process::Command::new(program),
        None => {
            let mut c = std::process::Command::new(CLIENT[0]);
            c.args(&CLIENT[1..]);
            c
        }
    };
    let out = cmd
        .args(args)
        // The client sends the token to its staging host, not HF_ENDPOINT,
        // when this is set.
        .env_remove("HUGGINGFACE_CO_STAGING")
        .env("HF_ENDPOINT", &hub.endpoint)
        .env("HF_TOKEN", &hub.token)
        .env("HF_HUB_DISABLE_TELEMETRY", "1")
        .env("HF_HUB_OFFLINE", "0")
        .output()
        .map_err(|e| Error::new(format!("cannot run the hub client: {e}")))?;
    let text = mask(
        &format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
        &hub.token,
    );
    if out.status.success() {
        Ok(text)
    } else {
        Err(Error::new(format!(
            "the hub client failed: {}",
            text.trim()
        )))
    }
}

// The commit at the head of main, or an empty string for a repo that does
// not exist yet.
fn head(hub: &Hub, kind: &str, repo: &str) -> Result<String> {
    let url = format!("{}/api/{kind}s/{repo}/revision/main", hub.endpoint);
    let mut resp = ureq::get(&url)
        .header("Authorization", &format!("Bearer {}", hub.token))
        .header("User-Agent", "a3t/1")
        .config()
        .http_status_as_error(false)
        .build()
        .call()
        .map_err(|e| Error::new(mask(&format!("cannot reach the hub: {e}"), &hub.token)))?;
    let status = resp.status().as_u16();
    if status == 404 {
        return Ok(String::new());
    }
    if status != 200 {
        return Err(Error::new(format!("the hub answered {status} for {repo}")));
    }
    let body = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| Error::new(format!("cannot read the hub answer: {e}")))?;
    serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| v.get("sha").and_then(|s| s.as_str()).map(str::to_string))
        .filter(|s| is_commit(s))
        .ok_or_else(|| Error::new(format!("the hub gave no commit id for {repo}")))
}

// `hf upload` prints the URL of the commit it made, ending in /commit/<id>.
fn uploaded_commit(output: &str, repo: &str) -> Result<String> {
    let marker = format!("{repo}/commit/");
    output
        .lines()
        .filter_map(|l| l.split_once(&marker).map(|(_, rest)| rest))
        .map(|rest| rest.chars().take(40).collect::<String>())
        .find(|id| is_commit(id))
        .ok_or_else(|| Error::new("the hub client did not report the commit it made"))
}

pub struct KeepArg {
    pub path: Option<PathBuf>,
    pub note: Option<String>,
    pub any: bool,
}

// Equal file count and bytes is a plausibility check, not proof of the same
// content. A copy in another form, such as an archive, cannot pass it, so it
// is recorded as such and never reported as verified.
fn keep_record(
    arg: &KeepArg,
    machine: &str,
    hub: &Hub,
    source: Option<&Path>,
) -> Result<Option<Keep>> {
    if arg.any && arg.path.is_none() {
        return Err(Error::new("--keep-any needs --keep PATH"));
    }
    if arg.note.as_deref().is_some_and(|n| n.trim().is_empty()) {
        return Err(Error::new(
            "--keep-note is blank: say where the copy is or what form it has",
        ));
    }
    match (&arg.path, &arg.note) {
        (Some(path), _) => {
            let path = std::path::absolute(path)?;
            let (files, bytes) = measure(&path)
                .map_err(|_| Error::new(format!("--keep {} does not exist", path.display())))?;
            if files == 0 || bytes == 0 {
                return Err(Error::new(format!(
                    "--keep {} is empty: a kept copy needs at least one file with bytes",
                    path.display()
                )));
            }
            if arg.any && arg.note.is_none() {
                return Err(Error::new(
                    "--keep-any needs --keep-note with the form of the copy, such as \"a tar.zst archive\"",
                ));
            }
            if !arg.any
                && let Some(source) = source
            {
                let (source_files, source_bytes) = measure(source)
                    .map_err(|_| Error::new(format!("{} does not exist", source.display())))?;
                if (files, bytes) != (source_files, source_bytes) {
                    return Err(Error::new(format!(
                        "--keep {} holds {files} files and {bytes} bytes, but {} holds {source_files} files and {source_bytes} bytes. Name the same copy, or record a copy in another form with --keep-any and --keep-note",
                        path.display(),
                        source.display()
                    )));
                }
            }
            Ok(Some(Keep {
                machine: Some(machine.to_string()),
                path: Some(path.display().to_string()),
                files: Some(files),
                bytes: Some(bytes),
                note: arg.note.clone(),
                other_form: arg.any,
            }))
        }
        (None, Some(note)) => Ok(Some(Keep {
            machine: None,
            path: None,
            files: None,
            bytes: None,
            note: Some(note.clone()),
            other_form: false,
        })),
        (None, None) if hub.second_copy => Ok(None),
        (None, None) => Err(Error::new(
            "the hub keeps no second copy yet: name the copy you keep with --keep PATH, or --keep-note TEXT",
        )),
    }
}

// A file in a doc folder stays in place, so the source of its push is the
// kept copy, and sync leaves it out of git. The path is canonical, as the
// screen of sync compares it so.
fn doc_file(home: &Home, source: &Path) -> Option<PathBuf> {
    let root = home.root.canonicalize().ok()?;
    let source = source.canonicalize().ok()?;
    let parts: Vec<String> = source
        .strip_prefix(&root)
        .ok()?
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();
    let in_doc = match parts.as_slice() {
        [p, _, d, _, _, ..] if p == "projects" && d == "docs" => true,
        [u, d, _, _, ..] => u == "user" && d == "docs",
        _ => false,
    };
    in_doc.then_some(source)
}

pub fn push(
    store: &dyn Pointers,
    hub: &Hub,
    project: &str,
    name: &str,
    source: &Path,
    kind: Option<&str>,
    keep: &KeepArg,
) -> Result<String> {
    check_part(name)?;
    let existing = store.pointer(project, name)?;
    let kind = match (&existing, kind) {
        (Some(d), Some(k)) if d.kind != k => {
            return Err(Error::new(format!(
                "{name} is a {} on the hub: a push cannot make it a {k}",
                d.kind
            )));
        }
        (Some(d), _) => d.kind.clone(),
        (None, k) => k.unwrap_or("dataset").to_string(),
    };
    check_kind(&kind)?;
    let machine = store.machine()?;
    let source = std::path::absolute(source)?;
    if !source.exists() {
        return Err(Error::new(format!("{} does not exist", source.display())));
    }
    let source_arg = source.display().to_string();
    let file_name = if source.is_dir() {
        if let Some(link) = linked_folder(&source)? {
            return Err(Error::new(format!(
                "{} links to a folder, which the hub client skips, so a push would delete its files on the hub: copy the folder in instead",
                link.display()
            )));
        }
        None
    } else {
        let file = source
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        if file.starts_with('-') || check_part(&file).is_err() {
            return Err(Error::new(format!(
                "{file:?} cannot be a file name on the hub: rename it"
            )));
        }
        Some(file)
    };
    let in_doc = KeepArg {
        path: store.kept_in_place(&source),
        note: None,
        any: false,
    };
    let keep = match (&keep.path, &keep.note, &in_doc.path) {
        (None, None, Some(_)) => &in_doc,
        _ => keep,
    };
    let keep = keep_record(keep, &machine, hub, Some(&source))?;
    let repo = existing
        .as_ref()
        .map(|d| d.repo.clone())
        .unwrap_or_else(|| repo_for(&hub.namespace, project, name));
    check_repo(&repo, existing.is_none().then_some(hub.namespace.as_str()))?;
    let before = head(hub, &kind, &repo)?;
    // A push mirrors into the repo, so it never takes over one this project
    // has not recorded, such as another project's repo of the same name.
    if existing.is_none() && !before.is_empty() {
        let kind_arg = if kind == "dataset" {
            String::new()
        } else {
            format!(" --kind {kind}")
        };
        return Err(Error::new(format!(
            "{repo} already exists on the hub: record it first with ag data add {name} {repo}{kind_arg}"
        )));
    }
    // A folder push mirrors the folder: files removed from it are removed on
    // the hub too, so a pull of the new commit gives exactly the folder.
    let output = match &file_name {
        None => client(
            hub,
            &[
                "upload",
                &repo,
                &source_arg,
                ".",
                "--repo-type",
                &kind,
                "--delete",
                "*",
            ],
        )?,
        Some(file) => client(
            hub,
            &["upload", &repo, &source_arg, file, "--repo-type", &kind],
        )?,
    };
    let revision = uploaded_commit(&output, &repo)?;
    let d = Dataset {
        name: name.to_string(),
        repo: repo.clone(),
        kind,
        revision: revision.clone(),
        pushed_at: crate::secrets::stamp::now(),
        keep,
    };
    store.save_pointer(project, &d)?;
    if revision == before {
        return Ok(format!(
            "{name}: nothing changed on {repo}, still at {}",
            &revision[..12]
        ));
    }
    Ok(format!("{name}: pushed to {repo} at {}", &revision[..12]))
}

pub struct HubRepo<'a> {
    pub repo: &'a str,
    pub kind: &'a str,
    pub revision: Option<&'a str>,
}

pub fn add(
    store: &dyn Pointers,
    hub: &Hub,
    project: &str,
    name: &str,
    source: HubRepo,
    keep: &KeepArg,
) -> Result<String> {
    let HubRepo {
        repo,
        kind,
        revision,
    } = source;
    check_kind(kind)?;
    check_part(name)?;
    check_repo(repo, Some(&hub.namespace))?;
    store.pointer(project, name)?;
    let machine = store.machine()?;
    let keep = keep_record(keep, &machine, hub, None)?;
    let revision = match revision {
        Some(r) if is_commit(r) => r.to_string(),
        Some(r) => return Err(Error::new(format!("{r:?} is not a full commit id"))),
        None => {
            let id = head(hub, kind, repo)?;
            if id.is_empty() {
                return Err(Error::new(format!("the hub has no {kind} {repo}")));
            }
            id
        }
    };
    let d = Dataset {
        name: name.to_string(),
        repo: repo.to_string(),
        kind: kind.to_string(),
        revision: revision.clone(),
        pushed_at: crate::secrets::stamp::now(),
        keep,
    };
    store.save_pointer(project, &d)?;
    Ok(format!("{name}: {repo} pinned at {}", &revision[..12]))
}

// A pull marks the folder it made with a file beside it, outside the tree
// the hub client reads or writes, so a later pull replaces only that folder.
fn mark_of(target: &Path) -> Result<PathBuf> {
    let leaf = target
        .file_name()
        .ok_or_else(|| Error::new(format!("{} names no folder", target.display())))?;
    Ok(target.with_file_name(format!(".{}.a3t-pulled", leaf.to_string_lossy())))
}

// The mark names the folder it covers by device and inode, so a folder moved
// away and replaced by another of the same name is not covered.
fn folder_id(path: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(path)
        .ok()
        .filter(|m| m.is_dir())
        .map(|m| format!("folder {}:{}", m.dev(), m.ino()))
}

fn is_marked(target: &Path) -> Result<bool> {
    let mark = mark_of(target)?;
    if !std::fs::symlink_metadata(&mark).is_ok_and(|m| m.is_file()) {
        return Ok(false);
    }
    let text = std::fs::read_to_string(&mark).unwrap_or_default();
    Ok(folder_id(target).is_some_and(|id| text.lines().any(|l| l == id)))
}

// A pull replaces a folder whole. It may replace only a real folder it made
// itself, or an empty one, and never the checkout or a folder that holds it.
fn check_target(target: &Path, repo_root: &Path) -> Result<()> {
    let parent = target.parent().unwrap_or(target);
    if is_link(target) || is_link(parent) {
        return Err(Error::new(format!(
            "{} or its folder is a symlink: pull writes only into a real folder",
            target.display()
        )));
    }
    if let (Ok(t), Ok(r)) = (target.canonicalize(), repo_root.canonicalize())
        && r.starts_with(&t)
    {
        return Err(Error::new(format!(
            "{} holds the checkout: pull into a folder of its own",
            target.display()
        )));
    }
    let mut entries = match std::fs::read_dir(target) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(Error::new(format!("{}: {e}", target.display()))),
    };
    if entries.next().is_none() || is_marked(target)? {
        return Ok(());
    }
    Err(Error::new(format!(
        "{} holds files that ag data pull did not put there: move them away, or pull with --to an empty folder",
        target.display()
    )))
}

// Every file the client wrote records the commit it came from. A pull that
// got any other commit, for example from an offline cache, is refused.
fn check_downloaded(dir: &Path, revision: &str) -> Result<()> {
    let root = dir.join(".cache/huggingface/download");
    let mut seen = 0;
    let mut stack = match std::fs::read_dir(&root) {
        Ok(_) => vec![root],
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
        Err(e) => return Err(Error::new(format!("cannot check {}: {e}", root.display()))),
    };
    while let Some(d) = stack.pop() {
        let unreadable =
            |e: std::io::Error| Error::new(format!("cannot check {}: {e}", d.display()));
        for entry in std::fs::read_dir(&d).map_err(unreadable)? {
            let entry = entry.map_err(unreadable)?;
            let path = entry.path();
            if entry.file_type().map_err(unreadable)?.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "metadata") {
                let text = std::fs::read_to_string(&path).map_err(unreadable)?;
                if text.lines().next().map(str::trim) != Some(revision) {
                    return Err(Error::new(
                        "the hub client returned files of another revision, so the pull was discarded",
                    ));
                }
                seen += 1;
            }
        }
    }
    if seen == 0 {
        return Err(Error::new(
            "the hub client returned no files, so the pull was discarded",
        ));
    }
    Ok(())
}

fn discard(staging: &Path, e: Error) -> Error {
    match std::fs::remove_dir_all(staging) {
        Ok(()) => e,
        Err(left) => Error::new(format!(
            "{e} (the download stays at {}: {left})",
            staging.display()
        )),
    }
}

pub fn pull(
    store: &dyn Pointers,
    hub: &Hub,
    project: &str,
    repo_root: &Path,
    name: &str,
    to: Option<&Path>,
) -> Result<String> {
    let d = load_from(store, project, name)?;
    let target = match to {
        Some(dir)
            if dir
                .components()
                .any(|c| c == std::path::Component::ParentDir) =>
        {
            return Err(Error::new(format!(
                "{}: name the folder without `..`",
                dir.display()
            )));
        }
        Some(dir) => std::path::absolute(dir)?,
        None => repo_root.join("data").join(name),
    };
    let parent = target
        .parent()
        .ok_or_else(|| Error::new("the target has no parent folder"))?
        .to_path_buf();
    check_target(&target, repo_root)?;
    if to.is_none() {
        crate::ignore::add_repo_exclude(repo_root, &format!("data/{name}"))?;
        crate::ignore::add_repo_exclude(repo_root, &format!("data/.{name}.a3t-pulled"))?;
    }
    std::fs::create_dir_all(&parent)?;
    let tag = crate::fs_util::unique_tag();
    let staging = parent.join(format!(".{name}.a3t-pull-{tag}"));
    let old = parent.join(format!(".{name}.a3t-old-{tag}"));
    let staging_arg = staging.display().to_string();
    // The download lands in a fresh folder and replaces the old one whole,
    // so no file of an earlier revision survives a pull.
    let result = client(
        hub,
        &[
            "download",
            &d.repo,
            "--repo-type",
            &d.kind,
            "--revision",
            &d.revision,
            "--local-dir",
            &staging_arg,
        ],
    )
    .and_then(|_| check_downloaded(&staging, &d.revision))
    // Again just before the swap: the target may have changed during the
    // download.
    .and_then(|_| check_target(&target, repo_root));
    if let Err(e) = result {
        return Err(discard(&staging, e));
    }
    if let Err(e) = crate::fs_util::replace_dir_atomic(&staging, &target, &old) {
        return Err(discard(&staging, e));
    }
    let id = folder_id(&target).unwrap_or_default();
    replace_file(
        &mark_of(&target)?,
        format!("{}\n{}\n{id}\n", d.repo, d.revision).as_bytes(),
    )?;
    Ok(format!(
        "{name}: {} at {} in {}",
        d.repo,
        &d.revision[..12],
        target.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::measure;

    #[test]
    fn measure_rejects_cyclic_symlink_without_stack_overflow() {
        let root = std::env::temp_dir().join(format!(
            "a3t-dataset-cycle-{}",
            crate::fs_util::unique_tag()
        ));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("data.bin"), b"abc").unwrap();
        std::os::unix::fs::symlink(&root, root.join("loop")).unwrap();

        let err = measure(&root).unwrap_err();
        assert!(err.to_string().contains("cyclic symlink"), "got: {err}");

        let _ = std::fs::remove_dir_all(&root);
    }
}
