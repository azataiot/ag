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

/// The variable that names this machine's cache in place of ~/.ag/store.
pub const HOME_ENV: &str = "AG_HOME";
/// The cache's place in the home folder.
pub const FOLDER: &str = ".ag/store";
/// Its former place, which still works for one release.
pub const LEGACY_FOLDER: &str = ".a3t";

/// Where the cache is when AG_HOME is unset, and whether that is the former
/// place: `~/.a3t` counts only while `~/.ag/store` does not exist.
pub fn default_root(user_home: &std::path::Path) -> (PathBuf, bool) {
    let new = user_home.join(FOLDER);
    let old = user_home.join(LEGACY_FOLDER);
    if std::fs::symlink_metadata(&new).is_err() && std::fs::symlink_metadata(&old).is_ok() {
        (old, true)
    } else {
        (new, false)
    }
}

fn former_place_note(old: &std::path::Path) -> String {
    format!(
        "ag: this machine's cache is still at {}, its former place: run `ag migrate --yes` to move it to ~/{FOLDER}",
        old.display()
    )
}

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
            Some(toml::Value::String(url)) => check_web_url(url).map(Some).map_err(|e| {
                Error::new(format!("{WEB_URL} in {STORE_SETTINGS} of the store: {e}"))
            }),
            Some(other) => Err(Error::new(format!(
                "{WEB_URL} in {STORE_SETTINGS} of the store is {other}, not an address"
            ))),
        }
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

    // This machine's cache: AG_HOME, else ~/.ag/store. For one release a
    // machine that still has its cache at the former place, ~/.a3t, and none
    // at the new one keeps using it, and hears once that `ag migrate` moves
    // it.
    pub fn locate() -> Result<Home> {
        let raw = match crate::env::var_os(HOME_ENV) {
            Some(dir) => PathBuf::from(dir),
            None => {
                let (root, former) = default_root(&user_home()?);
                if former {
                    crate::env::note_once(LEGACY_FOLDER, &former_place_note(&root));
                }
                root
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

    // The config.toml of an old store, or of a server's data folder: the
    // machine's name and the store's remotes.
    pub fn settings(&self) -> Result<Settings> {
        let path = self.config_file();
        let text = std::fs::read_to_string(&path)
            .map_err(|_| Error::new(format!("{} has no config.toml", self.root.display())))?;
        toml::from_str(&text)
            .map_err(|e| Error::new(format!("{} is not valid: {e}", path.display())))
    }
}

// A web address as a store's settings name it: http or https, a host, an
// optional port and no path.
pub(crate) fn check_web_url(url: &str) -> Result<String> {
    let trimmed = url.trim_end_matches('/');
    let host = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"));
    let valid = |origin: &str| {
        let (host, port) = match origin.rsplit_once(':') {
            Some((host, port)) if !origin.ends_with(']') => (host, Some(port)),
            _ => (origin, None),
        };
        !host.is_empty()
            && !host.contains(['/', '?', '#', ' ', '@'])
            && port.is_none_or(|p| p.parse::<u16>().is_ok_and(|p| p > 0))
    };
    match host {
        Some(host) if valid(host) => Ok(trimmed.to_string()),
        _ => Err(Error::new(format!(
            "web url {url:?} must be http or https with a host, an optional port and no path"
        ))),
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
        ] {
            let home = store(bad);
            assert!(home.allowed_globals("myapp").is_err(), "{bad}");
            assert!(home.all_allowed_globals().is_err(), "{bad}");
            std::fs::remove_dir_all(&home.root).unwrap();
        }
    }

    #[test]
    fn every_list_is_read_for_a_move() {
        let home =
            store("[secrets.allow]\nmyapp = [\"B_TOKEN\", \"A_TOKEN\", \"B_TOKEN\"]\nempty = []\n");
        let lists = home.all_allowed_globals().unwrap();
        assert_eq!(lists.len(), 1);
        assert_eq!(lists["myapp"], ["B_TOKEN", "A_TOKEN"]);
        assert!(home.allowed_globals("other").unwrap().is_empty());
        std::fs::remove_dir_all(&home.root).unwrap();
        let none = Home {
            root: std::env::temp_dir().join(format!("ag-home-{}", unique_tag())),
        };
        assert!(none.all_allowed_globals().unwrap().is_empty());
    }

    #[test]
    fn the_former_cache_counts_only_while_the_new_one_is_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let user = tmp.path();
        assert_eq!(default_root(user), (user.join(FOLDER), false));
        std::fs::create_dir_all(user.join(LEGACY_FOLDER)).unwrap();
        assert_eq!(default_root(user), (user.join(LEGACY_FOLDER), true));
        std::fs::create_dir_all(user.join(FOLDER)).unwrap();
        assert_eq!(default_root(user), (user.join(FOLDER), false));
    }

    #[test]
    fn a_web_address_must_be_an_origin() {
        assert_eq!(
            check_web_url("https://ag.example/").unwrap(),
            "https://ag.example"
        );
        assert!(check_web_url("http://127.0.0.1:8080").is_ok());
        for bad in [
            "ag.example",
            "https://ag.example/path",
            "https://:80",
            "ftp://x",
        ] {
            assert!(check_web_url(bad).is_err(), "{bad}");
        }
    }
}
