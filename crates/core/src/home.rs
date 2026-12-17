use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// The store folders that agents write in. The vault and the files of this
/// machine are not in the list.
pub const AGENT_FOLDERS: [&str; 4] = ["projects", "user", "skills", "memory"];
pub const PROJECT_FOLDERS: [&str; 5] = ["docs", "sheets", "pages", "skills", "memory"];
// Each project's folder for files that stay on one machine. Git ignores it,
// and sync never stages it, also when a changed ignore lets it in.
pub const LOCAL_FOLDER: &str = "local";
pub const LOCAL_PATHS: &str = "projects/*/local";
// The negations re-include folders named a3t, such as projects/a3t, in case an
// older global rule like `a3t/` would hide them.
// The vault tracks only ciphertext, delete markers, pins and key files. A
// plain file dropped into the vault, such as the JSON passed to
// `secrets set --file`, never reaches git.
pub const VAULT_IGNORES: [&str; 12] = [
    "!a3t",
    "!a3t/",
    "/global/**",
    "/projects/**",
    "!/global/**/",
    "!/projects/**/",
    "!/global/**/*.age",
    "!/projects/**/*.age",
    "!/global/**/*.deleted",
    "!/projects/**/*.deleted",
    "!/global/**/pin",
    "!/projects/**/pin",
];
// Under memory/ git tracks markdown only: the agents' SQLite state, scripts
// and caches stay beside it on the machine that owns them.
pub const STORE_IGNORES: [&str; 17] = [
    ".a3t-pending-*",
    "/vault/",
    "/index.sqlite",
    "/index.sqlite-wal",
    "/index.sqlite-shm",
    "/config.toml",
    "!a3t",
    "!a3t/",
    "!/projects/*/AGENTS.md",
    "!/user/AGENTS.md",
    "/memory/**",
    "!/memory/**/",
    "!/memory/**/*.md",
    "/projects/*/memory/**",
    "!/projects/*/memory/**/",
    "!/projects/*/memory/**/*.md",
    "/projects/*/local/",
];

#[derive(Debug, Clone)]
pub struct Home {
    pub root: PathBuf,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    pub machine: String,
    pub remotes: RemoteSettings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_url: Option<String>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct RemoteSettings {
    pub store: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
}

// What every machine of one store shares. It syncs with the store.
const STORE_SETTINGS: &str = "user/settings.toml";
const WEB_URL: &str = "web_url";

const SECRETS: &str = "secrets";
const ALLOW: &str = "allow";

fn not_a_table(key: &str) -> Error {
    Error::new(format!(
        "{key} in {STORE_SETTINGS} of the store is not a table: fix or remove it"
    ))
}

// `[secrets.allow]` of the store settings, if there is one.
fn allow_table(table: &toml::Table) -> Result<Option<&toml::Table>> {
    let Some(secrets) = table.get(SECRETS) else {
        return Ok(None);
    };
    let secrets = secrets.as_table().ok_or_else(|| not_a_table(SECRETS))?;
    match secrets.get(ALLOW) {
        None => Ok(None),
        Some(allow) => allow
            .as_table()
            .map(Some)
            .ok_or_else(|| not_a_table(&format!("{SECRETS}.{ALLOW}"))),
    }
}

// False when the list of the project stays as it was.
fn change_list(
    table: &mut toml::Table,
    project: &str,
    add: &[String],
    remove: &[String],
) -> Result<bool> {
    check_allow_lists(table)?;
    let mut before = allowed_in(table, project)?;
    let mut names: Vec<String> = before
        .iter()
        .chain(add)
        .filter(|n| !remove.contains(n))
        .cloned()
        .collect();
    names.sort();
    names.dedup();
    before.sort();
    if names == before {
        return Ok(false);
    }
    let secrets = table_in(table, SECRETS, SECRETS)?;
    let allow = table_in(secrets, ALLOW, &format!("{SECRETS}.{ALLOW}"))?;
    if names.is_empty() {
        allow.remove(project);
    } else {
        allow.insert(
            project.to_string(),
            toml::Value::Array(names.into_iter().map(toml::Value::String).collect()),
        );
    }
    Ok(true)
}

// Another machine wrote these lists, so they are checked like a flag.
fn check_allow_lists(table: &toml::Table) -> Result<()> {
    for project in allow_table(table)?.into_iter().flat_map(|t| t.keys()) {
        allowed_in(table, project)?;
    }
    Ok(())
}

fn allowed_in(table: &toml::Table, project: &str) -> Result<Vec<String>> {
    let Some(list) = allow_table(table)?.and_then(|t| t.get(project)) else {
        return Ok(Vec::new());
    };
    let wrong = || {
        Error::new(format!(
            "{SECRETS}.{ALLOW}.{project} in {STORE_SETTINGS} of the store is not a list of secret names: fix or remove it"
        ))
    };
    let mut out = Vec::new();
    for name in list.as_array().ok_or_else(wrong)? {
        let name = name.as_str().ok_or_else(wrong)?;
        crate::secrets::store::check_name(name).map_err(|e| {
            Error::new(format!(
                "{SECRETS}.{ALLOW}.{project} in {STORE_SETTINGS} of the store: {e}"
            ))
        })?;
        if !out.iter().any(|n| n == name) {
            out.push(name.to_string());
        }
    }
    Ok(out)
}

fn table_in<'a>(
    parent: &'a mut toml::Table,
    key: &str,
    label: &str,
) -> Result<&'a mut toml::Table> {
    match parent
        .entry(key)
        .or_insert_with(|| toml::Value::Table(toml::Table::new()))
    {
        toml::Value::Table(table) => Ok(table),
        _ => Err(not_a_table(label)),
    }
}

// The web address in the settings of this machine.
pub enum OwnWebUrl<'a> {
    Keep,
    Set(&'a str),
    Drop,
}

impl Home {
    // Sync refuses a link in the store, but only at the next sync. A link
    // here would send this read and write to a file outside the store.
    fn store_settings_file(&self) -> Result<PathBuf> {
        let path = self.root.join(STORE_SETTINGS);
        for part in [path.parent(), Some(path.as_path())].into_iter().flatten() {
            if crate::docs::is_link(part) {
                return Err(Error::new(format!(
                    "{} is a link: ag does not read or write the store settings through it",
                    part.display()
                )));
            }
        }
        Ok(path)
    }

    fn store_settings(&self) -> Result<toml::Table> {
        let path = self.store_settings_file()?;
        match std::fs::read_to_string(&path) {
            Ok(text) => text.parse::<toml::Table>().map_err(|e| {
                Error::new(format!(
                    "{} is not valid, fix or remove it: {e}",
                    path.display()
                ))
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(toml::Table::new()),
            Err(e) => Err(Error::new(format!("cannot read {}: {e}", path.display()))),
        }
    }

    // The address of the web view. The value of this machine wins, for a
    // machine that reaches the host by another address.
    pub fn web_url(&self) -> Result<Option<String>> {
        if let Some(url) = self.settings()?.web_url {
            return Ok(Some(url));
        }
        // Another machine wrote this value, so it is checked like a flag.
        match self.store_settings()?.get(WEB_URL) {
            None => Ok(None),
            Some(toml::Value::String(url)) => {
                crate::setup::check_web_url(url).map(Some).map_err(|e| {
                    Error::new(format!("{WEB_URL} in {STORE_SETTINGS} of the store: {e}"))
                })
            }
            Some(other) => Err(Error::new(format!(
                "{WEB_URL} in {STORE_SETTINGS} of the store is {other}, not an address"
            ))),
        }
    }

    // False when the store already holds the address.
    pub fn set_store_web_url(&self, url: &str) -> Result<bool> {
        self.update_store_settings(|table| {
            if table.get(WEB_URL).and_then(|v| v.as_str()) == Some(url) {
                return Ok(false);
            }
            table.insert(WEB_URL.into(), toml::Value::String(url.to_string()));
            Ok(true)
        })
    }

    // Reads, changes and writes the store settings under a lock on their
    // folder, so two commands that run at once never undo each other.
    // `change` returns false when it changed nothing: then nothing is written.
    fn update_store_settings(
        &self,
        change: impl FnOnce(&mut toml::Table) -> Result<bool>,
    ) -> Result<bool> {
        self.update_store_settings_then(change, || Ok(()))
    }

    // As update_store_settings, and `after` runs still under the lock, once
    // the store settings are written.
    fn update_store_settings_then(
        &self,
        change: impl FnOnce(&mut toml::Table) -> Result<bool>,
        after: impl FnOnce() -> Result<()>,
    ) -> Result<bool> {
        let path = self.store_settings_file()?;
        let dir = path
            .parent()
            .ok_or_else(|| Error::new(format!("{} has no folder", path.display())))?;
        std::fs::create_dir_all(dir).map_err(|e| Error::io(dir, e))?;
        let lock = std::fs::File::open(dir).map_err(|e| Error::io(dir, e))?;
        lock.lock().map_err(|e| Error::io(dir, e))?;
        let mut table = self.store_settings()?;
        let changed = change(&mut table)?;
        if changed {
            let text = toml::to_string(&table).map_err(|e| Error::new(e.to_string()))?;
            crate::docs::write_atomic(&path, &text)?;
        }
        after()?;
        Ok(changed)
    }

    // The global secrets that a project may use. The list lives in the store
    // and not in the project file, which a repo commits: a name there would
    // tell every reader of the repo which keys the project holds.
    pub fn allowed_globals(&self, project: &str) -> Result<Vec<String>> {
        allowed_in(&self.store_settings()?, project)
    }

    // Every project's list, for a move of the lists to the ag server. A
    // store with no settings file has none.
    pub fn all_allowed_globals(&self) -> Result<std::collections::BTreeMap<String, Vec<String>>> {
        let table = self.store_settings()?;
        let mut lists = std::collections::BTreeMap::new();
        for project in allow_table(&table)?.into_iter().flat_map(|t| t.keys()) {
            let names = allowed_in(&table, project)?;
            if !names.is_empty() {
                lists.insert(project.clone(), names);
            }
        }
        Ok(lists)
    }

    // Adds or removes names in the list of a project. False when nothing
    // changed. A list that does not parse, of any project, is never
    // overwritten.
    pub fn change_allowed_globals(
        &self,
        project: &str,
        add: &[String],
        remove: &[String],
    ) -> Result<bool> {
        self.update_store_settings(|table| change_list(table, project, add, remove))
    }

    // Adds the names that `read` gives to the list of a project. `read` runs
    // and `after` ends under the lock of the store settings, so a change of
    // the list in the meantime is never undone.
    pub fn add_allowed_globals_then(
        &self,
        project: &str,
        read: impl FnOnce() -> Result<Vec<String>>,
        after: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        self.update_store_settings_then(|table| change_list(table, project, &read()?, &[]), after)
            .map(|_| ())
    }

    pub fn locate() -> Result<Home> {
        let raw = match std::env::var_os("A3T_HOME") {
            Some(dir) => PathBuf::from(dir),
            None => {
                let home = std::env::var_os("HOME").ok_or_else(|| Error::new("HOME is not set"))?;
                PathBuf::from(home).join(".a3t")
            }
        };
        Ok(Home {
            root: std::path::absolute(raw)?,
        })
    }

    pub fn vault(&self) -> PathBuf {
        self.root.join("vault")
    }

    pub fn projects(&self) -> PathBuf {
        self.root.join("projects")
    }

    pub fn project(&self, name: &str) -> PathBuf {
        self.projects().join(name)
    }

    pub fn user(&self) -> PathBuf {
        self.root.join("user")
    }

    pub fn config_file(&self) -> PathBuf {
        self.root.join("config.toml")
    }

    // Setup writes config.toml last, so its presence means every clone finished.
    pub fn settings(&self) -> Result<Settings> {
        let path = self.config_file();
        let text = std::fs::read_to_string(&path).map_err(|_| {
            Error::new(format!(
                "{} is not set up: run `ag setup` first",
                self.root.display()
            ))
        })?;
        toml::from_str(&text)
            .map_err(|e| Error::new(format!("{} is not valid: {e}", path.display())))
    }

    // Updates only the keys setup owns and keeps every other key as it is. A
    // config.toml that does not parse is never overwritten.
    pub fn update_settings(
        &self,
        default_machine: &str,
        store: &str,
        vault: Option<&str>,
        web_url: OwnWebUrl,
    ) -> Result<Option<String>> {
        let path = self.config_file();
        let mut table = match std::fs::read_to_string(&path) {
            Ok(text) => text.parse::<toml::Table>().map_err(|e| {
                Error::new(format!(
                    "{} is not valid, fix or remove it: {e}",
                    path.display()
                ))
            })?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => toml::Table::new(),
            Err(e) => return Err(Error::new(format!("cannot read {}: {e}", path.display()))),
        };
        let before = table.clone();
        table
            .entry("machine")
            .or_insert_with(|| toml::Value::String(default_machine.to_string()));
        let remotes = table
            .entry("remotes")
            .or_insert_with(|| toml::Value::Table(toml::Table::new()))
            .as_table_mut()
            .ok_or_else(|| Error::new(format!("{}: remotes must be a table", path.display())))?;
        remotes.insert("store".into(), toml::Value::String(store.to_string()));
        match vault {
            Some(v) => remotes.insert("vault".into(), toml::Value::String(v.to_string())),
            None => remotes.remove("vault"),
        };
        match web_url {
            OwnWebUrl::Keep => {}
            OwnWebUrl::Set(url) => {
                table.insert(WEB_URL.into(), toml::Value::String(url.to_string()));
            }
            OwnWebUrl::Drop => {
                table.remove(WEB_URL);
            }
        }
        if table == before && path.exists() {
            return Ok(None);
        }
        let text = toml::to_string(&table).map_err(|e| Error::new(e.to_string()))?;
        crate::fs_util::write_atomic(&path, text.as_bytes(), None, true)?;
        Ok(table
            .get("machine")
            .and_then(|m| m.as_str())
            .map(str::to_string))
    }
}

pub fn user_home() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| Error::new("HOME is not set"))
}

/// The folder Codex reads its settings from: `CODEX_HOME` when it is set,
/// as Codex itself does, else `~/.codex`.
pub fn codex_home(user_home: &std::path::Path) -> PathBuf {
    config_dir("CODEX_HOME", user_home, ".codex")
}

/// The folder Claude reads its settings from: `CLAUDE_CONFIG_DIR` when it is
/// set, as Claude itself does, else `~/.claude`.
pub fn claude_home(user_home: &std::path::Path) -> PathBuf {
    config_dir("CLAUDE_CONFIG_DIR", user_home, ".claude")
}

/// The folder pi reads its settings, extensions and global rules from:
/// `PI_CODING_AGENT_DIR` when it is set, as pi itself does, else
/// `~/.pi/agent`.
pub fn pi_home(user_home: &std::path::Path) -> PathBuf {
    config_dir("PI_CODING_AGENT_DIR", user_home, ".pi/agent")
}

fn config_dir(var: &str, user_home: &std::path::Path, default: &str) -> PathBuf {
    match std::env::var_os(var).filter(|v| !v.is_empty()) {
        Some(dir) => {
            let dir = PathBuf::from(dir);
            std::path::absolute(&dir).unwrap_or(dir)
        }
        None => user_home.join(default),
    }
}

pub fn machine_name() -> String {
    if let Ok(name) = std::env::var("A3T_MACHINE") {
        return name;
    }
    std::process::Command::new("hostname")
        .arg("-s")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_util::unique_tag;

    fn store(settings: &str) -> Home {
        let root = std::env::temp_dir().join(format!("ag-home-{}", unique_tag()));
        std::fs::create_dir_all(root.join("user")).unwrap();
        std::fs::write(root.join(STORE_SETTINGS), settings).unwrap();
        Home { root }
    }

    #[test]
    fn the_allow_list_of_another_machine_is_checked() {
        for bad in [
            "[secrets]\nallow = 1\n",
            "secrets = \"x\"\n",
            "[secrets.allow]\nmyapp = \"SHARED_TOKEN\"\n",
            "[secrets.allow]\nmyapp = [1]\n",
            "[secrets.allow]\nmyapp = [\"lower\"]\n",
            "[secrets.allow]\nother = [1]\n",
        ] {
            let home = store(bad);
            if !bad.contains("other") {
                assert!(home.allowed_globals("myapp").is_err(), "{bad}");
            }
            assert!(
                home.change_allowed_globals("myapp", &["SHARED_TOKEN".into()], &[])
                    .is_err(),
                "{bad}"
            );
            assert_eq!(
                std::fs::read_to_string(home.root.join(STORE_SETTINGS)).unwrap(),
                bad,
                "a bad list is never overwritten"
            );
            std::fs::remove_dir_all(&home.root).unwrap();
        }
    }

    #[test]
    fn every_list_is_read_for_a_move() {
        let home = store("[secrets.allow]\nmyapp = [\"B_TOKEN\", \"A_TOKEN\"]\nempty = []\n");
        let lists = home.all_allowed_globals().unwrap();
        assert_eq!(lists.len(), 1);
        assert_eq!(lists["myapp"], ["B_TOKEN", "A_TOKEN"]);
        std::fs::remove_dir_all(&home.root).unwrap();
        let none = Home {
            root: std::env::temp_dir().join(format!("ag-home-{}", unique_tag())),
        };
        assert!(none.all_allowed_globals().unwrap().is_empty());
    }

    #[test]
    fn changes_that_run_at_once_lose_nothing() {
        let home = store("[secrets.allow]\nmyapp = [\"OLD_TOKEN\"]\n");
        std::thread::scope(|scope| {
            for t in 0..8 {
                let home = &home;
                scope.spawn(move || {
                    for i in 0..15 {
                        let name = format!("T{t}_TOKEN_{i}");
                        home.change_allowed_globals("myapp", &[name], &[]).unwrap();
                    }
                });
            }
            scope.spawn(|| {
                home.change_allowed_globals("myapp", &[], &["OLD_TOKEN".into()])
                    .unwrap()
            });
        });
        let names = home.allowed_globals("myapp").unwrap();
        assert_eq!(names.len(), 8 * 15, "{names:?}");
        assert!(!names.contains(&"OLD_TOKEN".to_string()));
        std::fs::remove_dir_all(&home.root).unwrap();
    }

    #[test]
    fn the_allow_list_is_sorted_without_duplicates_and_keeps_other_settings() {
        let home = store("web_url = \"https://ag.example\"\n");
        let add = |names: &[&str]| {
            let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
            home.change_allowed_globals("myapp", &names, &[]).unwrap()
        };
        assert!(add(&["ZED_TOKEN", "ALPHA_TOKEN", "ZED_TOKEN"]));
        assert!(!add(&["ALPHA_TOKEN"]));
        assert_eq!(
            home.allowed_globals("myapp").unwrap(),
            ["ALPHA_TOKEN", "ZED_TOKEN"]
        );
        assert!(home.allowed_globals("other").unwrap().is_empty());
        assert!(
            home.change_allowed_globals("myapp", &[], &["ALPHA_TOKEN".into(), "ZED_TOKEN".into()])
                .unwrap()
        );
        let text = std::fs::read_to_string(home.root.join(STORE_SETTINGS)).unwrap();
        assert!(text.contains("web_url"), "{text}");
        assert!(!text.contains("myapp"), "{text}");
        std::fs::remove_dir_all(&home.root).unwrap();
    }
}
