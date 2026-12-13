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
        let mut table = self.store_settings()?;
        if table.get(WEB_URL).and_then(|v| v.as_str()) == Some(url) {
            return Ok(false);
        }
        table.insert(WEB_URL.into(), toml::Value::String(url.to_string()));
        let path = self.store_settings_file()?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = toml::to_string(&table).map_err(|e| Error::new(e.to_string()))?;
        crate::docs::write_atomic(&path, &text)?;
        Ok(true)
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
