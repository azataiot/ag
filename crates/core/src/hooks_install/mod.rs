mod agy;
mod events;
mod grok;
pub mod mail;

use crate::{Error, Result};
use std::path::{Path, PathBuf};

pub const GUARD_COMMAND: &str = "ag guard # ag-guard";
pub const GUARD_MARKER: &str = "# ag-guard";
// The marker an older ag wrote. An entry that ends with it is ag's too, so
// an install replaces it in place of adding a second guard.
pub const LEGACY_GUARD_MARKER: &str = "# a3t-guard";
/// pi's guard is an extension that ag writes whole.
pub const PI_GUARD_FILE: &str = "extensions/ag-guard.ts";
pub const PI_GUARD: &str = include_str!("pi_guard.ts");
const PI_GUARD_MARKER: &str = "# ag-guard-pi";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Agent {
    Claude,
    Codex,
    Agy,
    Grok,
    Pi,
}

pub const AGENTS: [Agent; 5] = [
    Agent::Claude,
    Agent::Codex,
    Agent::Agy,
    Agent::Grok,
    Agent::Pi,
];

impl Agent {
    pub fn parse(name: &str) -> Result<Agent> {
        AGENTS
            .into_iter()
            .find(|a| a.name() == name)
            .ok_or_else(|| {
                Error::new(format!(
                    "unknown agent {name:?}: use claude, codex, agy, grok, pi or --all"
                ))
            })
    }

    pub fn name(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
            Agent::Agy => "agy",
            Agent::Grok => "grok",
            Agent::Pi => "pi",
        }
    }

    /// The agent's top-level config folder on this machine.
    pub fn config_dir(self, user_home: &Path) -> PathBuf {
        match self {
            Agent::Claude => crate::home::claude_home(user_home),
            Agent::Codex => crate::home::codex_home(user_home),
            Agent::Agy => user_home.join(".gemini"),
            Agent::Grok => user_home.join(".grok"),
            Agent::Pi => crate::home::pi_home(user_home),
        }
    }

    pub fn file(self, user_home: &Path) -> PathBuf {
        let dir = self.config_dir(user_home);
        match self {
            Agent::Claude => dir.join("settings.json"),
            Agent::Codex => dir.join("hooks.json"),
            Agent::Agy => dir.join("config/hooks.json"),
            Agent::Grok => dir.join("config.toml"),
            // pi has no hooks file: its guard is an extension.
            Agent::Pi => dir.join(PI_GUARD_FILE),
        }
    }

    fn updated(self, text: &str) -> std::result::Result<String, String> {
        match self {
            Agent::Claude => events::updated(text, true),
            Agent::Codex => events::updated(text, false),
            Agent::Agy => agy::updated(text),
            Agent::Grok => grok::updated(text),
            Agent::Pi => pi_guard(text),
        }
    }
}

// ag writes the pi guard whole. A file of that name that ag did not write is
// the user's, so it stays.
fn pi_guard(text: &str) -> std::result::Result<String, String> {
    if text.is_empty()
        || text
            .lines()
            .next()
            .is_some_and(|l| l.contains(PI_GUARD_MARKER))
    {
        Ok(PI_GUARD.to_string())
    } else {
        Err("a file of that name that ag did not write is there, so it stays".into())
    }
}

pub fn install(agent: Agent, user_home: &Path) -> Result<String> {
    let mut edits = Edits::default();
    let line = plan(&mut edits, agent, user_home)?;
    edits.write()?;
    Ok(line)
}

pub const TRUST_HINT: &str =
    "run /hooks in Codex and trust the ag hooks, they do not run until then";

/// Puts the hook entries of one agent into `edits` and says what changes.
pub fn plan(edits: &mut Edits, agent: Agent, user_home: &Path) -> Result<String> {
    let file = agent.file(user_home);
    Ok(if edits.apply(&file, &|text| agent.updated(text))? {
        let hint = match agent {
            // Codex skips a new or changed hook until the owner trusts it.
            Agent::Codex => format!(". Next: {TRUST_HINT}"),
            Agent::Pi => ". pi loads it in a new session, or after /reload".to_string(),
            _ => String::new(),
        };
        format!(
            "{}: installed the ag hook entries in {}{hint}",
            agent.name(),
            file.display()
        )
    } else {
        format!(
            "{}: hook entries already present in {}",
            agent.name(),
            file.display()
        )
    })
}

/// The new text of each settings file, judged in full before the first
/// write. Each file has one name in a plan: a second name for it is refused,
/// because two agents that share a file would undo each other's entries.
#[derive(Default)]
pub struct Edits {
    files: Vec<Planned>,
}

struct Planned {
    name: PathBuf,
    real: PathBuf,
    first: String,
    last: String,
    // The plan deletes the file in place of writing `last`.
    gone: bool,
}

// The file behind `file`, with each link followed, also for a file that does
// not exist yet.
fn real_path(file: &Path) -> std::result::Result<PathBuf, String> {
    if std::fs::canonicalize(file).is_err()
        && std::fs::symlink_metadata(file).is_ok_and(|m| m.file_type().is_symlink())
    {
        return Err("the link points to a file that does not exist".into());
    }
    // A link to a missing folder makes the write fail after other files
    // changed, so it stops the install before the first write.
    if let Some(folder) = file.ancestors().skip(1).find(|a| {
        std::fs::symlink_metadata(a).is_ok_and(|m| m.file_type().is_symlink())
            && std::fs::metadata(a).is_err()
    }) {
        return Err(format!(
            "{} is a link to a folder that does not exist",
            folder.display()
        ));
    }
    Ok(crate::secrets::guard::resolve_with_ancestor(file).unwrap_or_else(|| file.to_path_buf()))
}

impl Edits {
    /// Applies `update` to the text of `file` as this plan has it, and tells
    /// whether the text changed.
    pub(crate) fn apply(
        &mut self,
        file: &Path,
        update: &dyn Fn(&str) -> std::result::Result<String, String>,
    ) -> Result<bool> {
        let refuse = refusal(file);
        let index = self.slot(file)?;
        if self.files[index].gone {
            return Err(refuse("the plan already deletes it".into()));
        }
        let before = self.files[index].last.clone();
        let after = update(&before).map_err(&refuse)?;
        if after == before {
            return Ok(false);
        }
        // A broken settings file stops every session of that agent, so the
        // new text must pass the same parser before it replaces the old file.
        if update(&after).as_deref() != Ok(after.as_str()) {
            return Err(refuse("the new file did not read back as written".into()));
        }
        self.files[index].last = after;
        Ok(true)
    }

    /// Plans to delete `file`, a file that ag wrote whole, and tells whether
    /// it is there to delete. `owned` refuses a file that is not ag's.
    pub(crate) fn remove(
        &mut self,
        file: &Path,
        owned: &dyn Fn(&str) -> std::result::Result<(), String>,
    ) -> Result<bool> {
        let index = self.slot(file)?;
        let planned = &mut self.files[index];
        if planned.gone || (planned.last.is_empty() && !planned.real.exists()) {
            return Ok(false);
        }
        owned(&planned.last).map_err(refusal(file))?;
        planned.last = String::new();
        planned.gone = true;
        Ok(true)
    }

    // The place of `file` in the plan, read the first time it is named.
    fn slot(&mut self, file: &Path) -> Result<usize> {
        let refuse = refusal(file);
        // A settings file can be a link into a dotfiles repo. The write goes
        // to the file behind it, so the link stays.
        let real = real_path(file).map_err(&refuse)?;
        Ok(match self.files.iter().position(|p| p.real == real) {
            Some(i) if self.files[i].name != file => {
                return Err(refuse(format!(
                    "it is one file with {}, and two agents cannot share it",
                    self.files[i].name.display()
                )));
            }
            Some(i) => i,
            None => {
                let text = match std::fs::read_to_string(&real) {
                    Ok(text) => text,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
                    Err(e) => {
                        return Err(Error::new(format!("cannot read {}: {e}", file.display())));
                    }
                };
                self.files.push(Planned {
                    name: file.to_path_buf(),
                    real,
                    first: text.clone(),
                    last: text,
                    gone: false,
                });
                self.files.len() - 1
            }
        })
    }

    /// Tells whether this plan writes the file behind `path`.
    pub fn touches(&self, path: &Path) -> bool {
        real_path(path).is_ok_and(|real| self.files.iter().any(|p| p.real == real))
    }

    /// Writes each file whose text changed, one time, in the order the plan
    /// first read them. The hook files come first in a plan, so a failure
    /// partway leaves a guard without its grants, never grants without a
    /// guard.
    pub fn write(self) -> Result<()> {
        self.write_with(&|| {})
    }

    // `between` runs after each file is replaced, so a test can save a file
    // in the middle of an install.
    fn write_with(self, between: &dyn Fn()) -> Result<()> {
        let changed: Vec<&Planned> = self.files.iter().filter(|p| p.changes()).collect();
        // A file the plan read but does not write still counts: the grants
        // of a plan rely on the guard in a hooks file that is already right.
        let kept: Vec<&Planned> = self.files.iter().filter(|p| !p.changes()).collect();
        // An agent can save its settings while the plan runs. That save must
        // not be lost, so a file that is no longer as the plan read it stops
        // every write.
        for planned in self.files.iter() {
            planned.unchanged()?;
        }
        // Every folder and every new text is ready before the first file is
        // replaced, so a write error stops the install with nothing changed.
        let mut staged = Vec::new();
        for planned in &changed {
            if planned.gone {
                staged.push(None);
                continue;
            }
            if let Some(parent) = planned.real.parent() {
                std::fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
            }
            staged.push(Some(stage(&planned.real, &planned.last)?));
        }
        let mut written = Vec::new();
        let mut published: Vec<&Planned> = Vec::new();
        for (planned, staged) in changed.iter().zip(staged) {
            // The check just before the rename makes the window small. It
            // cannot close it: a save between the check and the rename is
            // still replaced. A file this run already wrote must still hold
            // what it wrote, so a later grant never lands without its guard.
            kept.iter()
                .chain(std::iter::once(planned))
                .try_for_each(|p| p.unchanged())
                .and_then(|()| published.iter().try_for_each(|p| p.as_written()))
                .map_err(|e| {
                    if written.is_empty() {
                        e
                    } else {
                        Error::new(format!("{e}. Already written: {}", written.join(", ")))
                    }
                })?;
            match staged {
                Some(staged) => staged.publish()?,
                None => planned.delete()?,
            }
            written.push(planned.name.display().to_string());
            published.push(planned);
            between();
        }
        Ok(())
    }
}

fn refusal(file: &Path) -> impl Fn(String) -> Error + '_ {
    move |why| Error::new(format!("{}: {why}. Nothing was written", file.display()))
}

impl Planned {
    fn changes(&self) -> bool {
        self.first != self.last || (self.gone && self.real.exists())
    }

    // The file goes, and a link to it too, so the agent finds neither.
    fn delete(&self) -> Result<()> {
        match std::fs::remove_file(&self.real) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(Error::io(&self.real, e));
            }
            _ => {}
        }
        if self.name != self.real
            && std::fs::symlink_metadata(&self.name).is_ok_and(|m| m.file_type().is_symlink())
        {
            std::fs::remove_file(&self.name).map_err(|e| Error::io(&self.name, e))?;
        }
        Ok(())
    }

    fn unchanged(&self) -> Result<()> {
        self.holds(&self.first)
    }

    fn as_written(&self) -> Result<()> {
        self.holds(&self.last)
    }

    fn holds(&self, text: &str) -> Result<()> {
        let now = match std::fs::read_to_string(&self.real) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => {
                return Err(Error::new(format!(
                    "cannot read {}: {e}",
                    self.name.display()
                )));
            }
        };
        if now != text {
            return Err(Error::new(format!(
                "{}: the file changed during the install, so it was not written. Run the command again",
                self.name.display()
            )));
        }
        Ok(())
    }
}

// The new text goes to a file that this call creates, with the mode of the
// file it replaces: a settings file can hold tokens and be private.
fn stage(real: &Path, text: &str) -> Result<crate::fs_util::Staged> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(real)
        .map(|m| m.permissions().mode() & 0o777)
        .unwrap_or(0o600);
    crate::fs_util::stage(real, text.as_bytes(), Some(mode))
}

/// Tells whether the Claude settings turn every hook off.
pub(crate) fn claude_off(text: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(text)
        .is_ok_and(|v| v.get("disableAllHooks") == Some(&serde_json::Value::Bool(true)))
}

/// Tells whether the Codex config turns the hooks feature off. The old
/// name `codex_hooks` still works, and `hooks` wins when both are set.
pub(crate) fn codex_off(text: &str) -> bool {
    text.parse::<toml::Table>().is_ok_and(|t| {
        let flag = |name: &str| {
            t.get("features")
                .and_then(|f| f.get(name))
                .and_then(|h| h.as_bool())
        };
        flag("hooks").or_else(|| flag("codex_hooks")) == Some(false)
    })
}

/// The setting and the file that turn the hooks of `agent` off, if any. A
/// guard in a file the agent does not run protects nothing.
pub fn turned_off(agent: Agent, user_home: &Path) -> Option<(&'static str, PathBuf)> {
    let read = |p: &Path| std::fs::read_to_string(p).unwrap_or_default();
    match agent {
        Agent::Claude => {
            let file = agent.file(user_home);
            claude_off(&read(&file)).then_some(("disableAllHooks", file))
        }
        Agent::Codex => {
            let file = agent.config_dir(user_home).join("config.toml");
            codex_off(&read(&file)).then_some(("features.hooks", file))
        }
        Agent::Agy | Agent::Grok | Agent::Pi => None,
    }
}

/// The a3t hooks that Codex has no trust record for. Codex keeps a hash
/// per hook in `hooks.state` of its config and skips a hook without one.
/// The hash itself is not checked: Codex does not publish how it is made.
pub fn codex_untrusted(user_home: &Path) -> Vec<&'static str> {
    let hooks = Agent::Codex.file(user_home);
    let config = Agent::Codex.config_dir(user_home).join("config.toml");
    let read = |p: &Path| std::fs::read_to_string(p).unwrap_or_default();
    let state = read(&config)
        .parse::<toml::Table>()
        .ok()
        .and_then(|t| t.get("hooks")?.get("state")?.as_table().cloned())
        .unwrap_or_default();
    events::places(&read(&hooks), false)
        .into_iter()
        .filter(|(_, place)| {
            let key = format!("{}:{place}", hooks.display());
            state
                .get(&key)
                .and_then(|v| v.get("trusted_hash"))
                .is_none()
        })
        .map(|(name, _)| name)
        .collect()
}

// What the installer would leave unchanged is what is installed. A marker
// somewhere else in the file does not count.
pub fn present(agent: Agent, user_home: &Path) -> Vec<&'static str> {
    let text = std::fs::read_to_string(agent.file(user_home)).unwrap_or_default();
    match agent {
        Agent::Claude => events::installed(&text, true),
        Agent::Codex => events::installed(&text, false),
        Agent::Agy | Agent::Grok | Agent::Pi => {
            if !text.is_empty() && agent.updated(&text).as_deref() == Ok(text.as_str()) {
                vec!["guard"]
            } else {
                Vec::new()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Agent, Edits};

    // The hooks that an install from before the rename wrote, which call
    // `az` and end with the former markers.
    const OLD_CLAUDE: &str = r#"{"hooks":{
        "SessionStart":[{"hooks":[{"type":"command","command":"az hook session-start --file-pane-hint 2>&1 || true # a3t-hook-start","timeout":30}]}],
        "Stop":[{"hooks":[{"type":"command","command":"az hook stop >/dev/null 2>&1 || true # a3t-hook-stop"}]}],
        "PreToolUse":[{"matcher":"Bash|Read|Grep|Glob|Edit|Write|MultiEdit|NotebookEdit","hooks":[{"type":"command","command":"az guard # a3t-guard","timeout":10}]}]
    }}"#;

    #[test]
    fn an_install_replaces_the_az_hooks_with_ag_hooks() {
        // The old lines are found as ag's, but not as installed.
        assert_eq!(super::events::places(OLD_CLAUDE, true).len(), 3);
        assert!(super::events::installed(OLD_CLAUDE, true).is_empty());

        let new = Agent::Claude.updated(OLD_CLAUDE).unwrap();
        assert!(!new.contains("\"az "), "{new}");
        assert_eq!(new.matches("ag hook session-start").count(), 1, "{new}");
        assert_eq!(new.matches("ag hook stop").count(), 1, "{new}");
        assert_eq!(new.matches("\"ag guard # ag-guard\"").count(), 1, "{new}");
        assert!(!new.contains("a3t-"), "{new}");
        assert_eq!(
            super::events::installed(&new, true),
            ["session-start", "stop", "guard"]
        );
        assert_eq!(Agent::Claude.updated(&new).unwrap(), new);

        let grok = "[[hooks.PreToolUse]]\n  [[hooks.PreToolUse.hooks]]\n  type = \"command\"\n  command = \"az guard # a3t-guard\"\n  timeout = 10\n";
        let new = Agent::Grok.updated(grok).unwrap();
        assert_eq!(
            new,
            grok.replace("az guard # a3t-guard", "ag guard # ag-guard")
        );
        assert_eq!(Agent::Grok.updated(&new).unwrap(), new);

        let agy = r#"{"a3t-guard":{"PreToolUse":[{"matcher":"run_command|read_file|write_file|edit_file","hooks":[{"type":"command","command":"az guard # a3t-guard","timeout":10}]}]}}"#;
        let new = Agent::Agy.updated(agy).unwrap();
        assert!(new.contains("\"ag guard # ag-guard\""), "{new}");
        assert!(new.contains("\"ag-guard\""), "{new}");
        assert!(!new.contains("a3t-guard"), "{new}");
        assert!(!new.contains("az guard"), "{new}");
        assert_eq!(Agent::Agy.updated(&new).unwrap(), new);
    }

    #[test]
    fn a_file_that_changes_after_the_plan_read_it_is_not_replaced() {
        let dir = std::env::temp_dir().join(format!("a3t-edits-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.toml");
        std::fs::write(&file, "model = \"a\"\n").unwrap();

        let mut edits = Edits::default();
        let add = |t: &str| {
            Ok(if t.contains("x = 1") {
                t.to_string()
            } else {
                format!("{t}x = 1\n")
            })
        };
        assert!(edits.apply(&file, &add).unwrap());
        std::fs::write(&file, "model = \"b\"\n").unwrap();
        let error = edits.write().unwrap_err().to_string();
        assert!(error.contains("changed"), "{error}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "model = \"b\"\n");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_save_during_the_install_is_kept_and_named() {
        let dir = std::env::temp_dir().join(format!("a3t-edits-mid-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = dir.join("hooks.json");
        let second = dir.join("config.toml");
        std::fs::write(&first, "a\n").unwrap();
        std::fs::write(&second, "b\n").unwrap();

        let mut edits = Edits::default();
        let add = |t: &str| {
            Ok(if t.ends_with("x\n") {
                t.to_string()
            } else {
                format!("{t}x\n")
            })
        };
        edits.apply(&first, &add).unwrap();
        edits.apply(&second, &add).unwrap();
        let save = || {
            if std::fs::read_to_string(&second).unwrap() == "b\n" {
                std::fs::write(&second, "saved\n").unwrap();
            }
        };
        let error = edits.write_with(&save).unwrap_err().to_string();
        assert!(error.contains("config.toml: the file changed"), "{error}");
        assert!(error.contains("Already written:"), "{error}");
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "a\nx\n");
        assert_eq!(std::fs::read_to_string(&second).unwrap(), "saved\n");
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().collect();
        assert_eq!(left.len(), 2, "a staged file was left behind");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_save_to_a_file_written_earlier_stops_the_next_write() {
        let dir = std::env::temp_dir().join(format!("a3t-edits-pub-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let hooks = dir.join("hooks.json");
        let config = dir.join("config.toml");
        std::fs::write(&hooks, "a\n").unwrap();
        std::fs::write(&config, "b\n").unwrap();

        let mut edits = Edits::default();
        let add = |t: &str| {
            Ok(if t.ends_with("x\n") {
                t.to_string()
            } else {
                format!("{t}x\n")
            })
        };
        edits.apply(&hooks, &add).unwrap();
        edits.apply(&config, &add).unwrap();
        let drop_guard = || {
            if std::fs::read_to_string(&hooks).unwrap() == "a\nx\n" {
                std::fs::write(&hooks, "a\n").unwrap();
            }
        };
        let error = edits.write_with(&drop_guard).unwrap_err().to_string();
        assert!(error.contains("hooks.json: the file changed"), "{error}");
        assert_eq!(std::fs::read_to_string(&config).unwrap(), "b\n");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_save_to_a_file_that_needs_no_change_stops_the_write() {
        let dir = std::env::temp_dir().join(format!("a3t-edits-dep-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let hooks = dir.join("hooks.json");
        let config = dir.join("config.toml");
        std::fs::write(&hooks, "guard\n").unwrap();
        std::fs::write(&config, "b\n").unwrap();

        let mut edits = Edits::default();
        assert!(!edits.apply(&hooks, &|t: &str| Ok(t.to_string())).unwrap());
        assert!(
            edits
                .apply(&config, &|t: &str| Ok(if t.ends_with("x\n") {
                    t.to_string()
                } else {
                    format!("{t}x\n")
                }))
                .unwrap()
        );
        std::fs::write(&hooks, "no guard\n").unwrap();
        let error = edits.write().unwrap_err().to_string();
        assert!(error.contains("hooks.json: the file changed"), "{error}");
        assert_eq!(std::fs::read_to_string(&config).unwrap(), "b\n");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_pi_guard_is_an_extension_written_once_beside_the_mail_one() {
        let home = std::env::temp_dir().join(format!("ag-pi-guard-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let file = home.join(".pi/agent/extensions/ag-guard.ts");
        assert_eq!(Agent::Pi.file(&home), file);
        assert!(super::present(Agent::Pi, &home).is_empty());

        // One plan holds the guard and the mail hooks: two files, no clash.
        let mut edits = Edits::default();
        let line = super::plan(&mut edits, Agent::Pi, &home).unwrap();
        assert!(
            line.starts_with("pi: installed the ag hook entries in"),
            "{line}"
        );
        assert!(line.ends_with("/reload"), "{line}");
        super::mail::plan(&mut edits, Agent::Pi, &home, true).unwrap();
        edits.write().unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), super::PI_GUARD);
        assert_eq!(super::present(Agent::Pi, &home), vec!["guard"]);

        let line = super::install(Agent::Pi, &home).unwrap();
        assert!(line.contains("already present"), "{line}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), super::PI_GUARD);

        // An older copy is replaced; the user's own file of that name stays.
        std::fs::write(&file, "// ag guard for pi. # ag-guard-pi\nold\n").unwrap();
        assert!(super::present(Agent::Pi, &home).is_empty());
        super::install(Agent::Pi, &home).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), super::PI_GUARD);
        std::fs::write(&file, "export default function (pi) {}\n").unwrap();
        assert!(super::install(Agent::Pi, &home).is_err());
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "export default function (pi) {}\n"
        );
        std::fs::remove_dir_all(&home).unwrap();
    }

    // The extension hands `ag guard` pi's event under the names the guard
    // reads, and refuses the call when the guard does not answer.
    #[test]
    fn the_pi_guard_sends_what_the_guard_reads_and_fails_closed() {
        let guard = super::PI_GUARD;
        assert!(
            guard
                .lines()
                .next()
                .unwrap()
                .contains(super::PI_GUARD_MARKER)
        );
        assert!(guard.contains("pi.on(\"tool_call\""));
        assert!(guard.contains("spawn(\"ag\", [\"guard\"]"));
        assert!(guard.contains("toolName: event.toolName"));
        assert!(guard.contains("input: event.input"));
        assert!(guard.contains("block: true"));
        let event = serde_json::json!({"toolName": "bash", "input": {"command": "ls"}});
        assert_eq!(
            crate::secrets::guard::tool_call(&event),
            (Some("bash"), Some(&serde_json::json!({"command": "ls"})))
        );
    }
}
