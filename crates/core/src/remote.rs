// The client side of an ag server: where it is, the person's token, and
// the short-lived token of each agent session on this machine.
//
// Everything lives under ~/.ag (or AG_CLIENT_HOME): `client.toml` names the
// server and this machine, `token` holds the person's token, and
// `sessions/` keeps one file per agent session. The token files are 0600
// and never enter a store. `waits/` says who waits on the person in each
// Claude Code session. AG_SERVER_URL and AG_TOKEN override the files,
// for a machine that keeps no token on disk, and AG_MACHINE names the
// machine. An agent in a sandbox that keeps it out of ~/.ag reaches the
// server with those three alone: with AG_SERVER_URL set, an unreadable
// client.toml only loses the machine name, and an agent token in AG_TOKEN
// needs no file at all.

use crate::agent::Detected;
use crate::comments::{QuestionAnswer, Round, Thread};
use crate::memory::files;
use crate::review::RequestNow;
use crate::server::db::{
    Approval, Claimed, Feedback, NewApproval, NewFeedback, NewRun, NewRunner, Place, Run, RunEnd,
    RunLog, Runner, Task, TaskStep,
};
use crate::{Error, ErrorKind, Home, Result};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

mod data;
mod hub_settings;
mod mail;
mod memory;
mod notes;
mod notify;
mod tags;
mod vault;
pub use data::{
    BriefLines, DatasetFound, DatasetList, DocFileWritten, DocFilesWritten, PageEntry, PageList,
    PageUpload, PageUploadFile, SheetEntry, SheetList, TabText,
};
pub use mail::OpenedMail;
pub use memory::MemoryWritten;
pub use notes::{
    ExpandedNote, Expansion, NewNoteProposal, NoteAcceptance, NoteProposalView, NoteRenamed,
    NoteWritten,
};
pub use tags::{DocTagged, TagRenamed};
pub use vault::{Rotated, Stale};

// The second part says that this client reads every kind of approval. The
// server leaves the questions about docs out of a list for an `ag` that does
// not say so: one unknown kind makes its whole list fail.
const READS_APPROVALS: &str = "approvals/2";

pub fn user_agent() -> String {
    format!("ag/{} {READS_APPROVALS}", env!("CARGO_PKG_VERSION"))
}

pub fn reads_doc_approvals(user_agent: &str) -> bool {
    !user_agent.starts_with("ag/") || user_agent.split(' ').any(|part| part == READS_APPROVALS)
}

pub const HOME_ENV: &str = "AG_CLIENT_HOME";
pub const URL_ENV: &str = "AG_SERVER_URL";
pub const TOKEN_ENV: &str = "AG_TOKEN";
pub const MACHINE_ENV: &str = "AG_MACHINE";
// Where the setup for a sandboxed agent is written up, named in the errors
// of a client file the agent may not read or write.
const SANDBOX_DOC: &str =
    "https://github.com/azataiot/ag/blob/main/docs/server.md#sandboxed-agents";
const CONFIG: &str = "client.toml";
const TOKEN: &str = "token";
// How long a fetch of the rules and skills waits for another one on this
// machine: a session start waits on it.
const MIRROR_WAIT: Duration = Duration::from_secs(10);
const SESSIONS: &str = "sessions";
// A session token is renewed this long before it dies, so a long wait does
// not end with a refused answer.
const RENEW_BEFORE: i64 = 10 * 60;
// How long the client asks the server to hold one look of a long wait open,
// in seconds. Proxies in front of a server often give up on a request after
// 30 or 60 seconds and answer 502 or 504 themselves, so a look ends well
// before that and a wait reads again.
pub const LONG_POLL: u64 = 25;
// The round of each doc that a session read last, which its `--done` closes.
const READ_ROUNDS: &str = "read-rounds";
// The last approval rules read from the server, per project, and how many
// seconds such a copy is used before the server is read again.
const RULES_CACHE: &str = "approval-rules";
const RULES_FRESH: i64 = 60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    pub url: String,
    pub machine: String,
}

// The folder of this machine's client files.
pub fn dir() -> Result<PathBuf> {
    match std::env::var_os(HOME_ENV).filter(|v| !v.is_empty()) {
        Some(dir) => Ok(PathBuf::from(dir)),
        None => Ok(crate::home::user_home()?.join(".ag")),
    }
}

// A token travels in a header, so it goes only over https, or plain http
// to this machine itself.
pub fn check_url(url: &str) -> Result<String> {
    let url = url.trim().trim_end_matches('/');
    let parsed = url::Url::parse(url)
        .map_err(|e| Error::invalid(format!("{url:?} is not a web address: {e}")))?;
    let local = matches!(
        parsed.host_str(),
        Some("localhost" | "127.0.0.1" | "[::1]" | "::1")
    );
    match parsed.scheme() {
        "https" => {}
        "http" if local => {}
        _ => {
            return Err(Error::invalid(format!(
                "{url} must start with https:// (plain http only reaches this machine)"
            )));
        }
    }
    if parsed.query().is_some() || parsed.fragment().is_some() || !parsed.username().is_empty() {
        return Err(Error::invalid(format!(
            "{url} must be the server's address alone"
        )));
    }
    Ok(url.to_string())
}

pub fn read_config(dir: &Path) -> Result<Option<Config>> {
    let path = dir.join(CONFIG);
    match std::fs::read_to_string(&path) {
        Ok(text) => toml::from_str(&text)
            .map(Some)
            .map_err(|e| Error::new(format!("{} is not valid: {e}", path.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(client_file_error(&path, e)),
    }
}

// A client file that cannot be read or written. When the system refused it,
// as a sandbox refuses an agent the files of ~/.ag, the error says how such
// an agent reaches the server without them.
fn client_file_error(path: &Path, e: std::io::Error) -> Error {
    let refused = e.kind() == std::io::ErrorKind::PermissionDenied
        || e.kind() == std::io::ErrorKind::ReadOnlyFilesystem;
    let error = Error::io(path, e);
    if !refused {
        return error;
    }
    Error::permission(format!(
        "{error}. A sandboxed agent reaches the ag server without the client files: set {URL_ENV}, {TOKEN_ENV} (an agent token from `ag remote agent-token`) and {MACHINE_ENV} in its environment, or {HOME_ENV} to a folder it may read and write. See {SANDBOX_DOC}"
    ))
}

pub fn write_config(dir: &Path, config: &Config) -> Result<()> {
    crate::server::actor::check_machine_name(&config.machine)?;
    let url = check_url(&config.url)?;
    std::fs::create_dir_all(dir).map_err(|e| Error::io(dir, e))?;
    let text = toml::to_string(&Config {
        url,
        machine: config.machine.clone(),
    })
    .map_err(|e| Error::new(e.to_string()))?;
    crate::fs_util::write_atomic(&dir.join(CONFIG), text.as_bytes(), Some(0o644), true)
}

pub fn remove_config(dir: &Path) -> Result<bool> {
    remove(&dir.join(CONFIG))
}

fn remove(path: &Path) -> Result<bool> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(Error::io(path, e)),
    }
}

pub fn save_token(dir: &Path, token: &str) -> Result<()> {
    let token = token.trim();
    if crate::server::token::kind_of(token) != Some(crate::server::token::Kind::Person) {
        return Err(Error::invalid(
            "that is not a person's token: it starts with agp_",
        ));
    }
    std::fs::create_dir_all(dir).map_err(|e| Error::io(dir, e))?;
    crate::fs_util::write_atomic(
        &dir.join(TOKEN),
        format!("{token}\n").as_bytes(),
        Some(0o600),
        true,
    )
}

// Signing out forgets the person's token and every agent session's token
// on this machine.
pub fn forget_tokens(dir: &Path) -> Result<bool> {
    let had = remove(&dir.join(TOKEN))?;
    let sessions = dir.join(SESSIONS);
    if let Ok(entries) = std::fs::read_dir(&sessions) {
        for entry in entries.flatten() {
            remove(&entry.path())?;
        }
    }
    Ok(had)
}

fn read_token(dir: &Path) -> Result<Option<String>> {
    if let Some(token) = std::env::var(TOKEN_ENV).ok().filter(|t| !t.is_empty()) {
        return Ok(Some(token));
    }
    let path = dir.join(TOKEN);
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(Some(text.trim().to_string()).filter(|t| !t.is_empty())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(client_file_error(&path, e)),
    }
}

// The machine's name: AG_MACHINE, else client.toml's, else "unknown".
fn machine_name(config: Option<&Config>) -> Result<String> {
    if let Some(machine) = std::env::var(MACHINE_ENV).ok().filter(|m| !m.is_empty()) {
        crate::server::actor::check_machine_name(&machine)
            .map_err(|e| Error::invalid(format!("{MACHINE_ENV}: {e}")))?;
        return Ok(machine);
    }
    Ok(config
        .map(|c| c.machine.clone())
        .unwrap_or_else(|| "unknown".into()))
}

#[derive(Serialize, Deserialize)]
struct ReadRound {
    url: String,
    round: String,
}

#[derive(Serialize, Deserialize)]
struct CachedRules {
    url: String,
    project: String,
    read_at: i64,
    rules: crate::gate::Rules,
}

// The rules a guard goes by, and why the server could not be read when it
// could not.
pub struct GuardRules {
    pub rules: crate::gate::Rules,
    pub unread: Option<String>,
    // False when the server could not be read and no copy was at hand, so
    // the rules are a guess.
    pub known: bool,
}

// An agent session's token that a person hands to an agent.
#[derive(Debug, Clone)]
pub struct AgentToken {
    pub session: String,
    pub token: String,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedSession {
    session: String,
    token: String,
    expires_at: i64,
}

// A client of one ag server. An agent with its own session id writes with
// that session's token, which the client starts with the person's token
// the first time; anything else writes as the person.
#[derive(Clone)]
pub struct Remote {
    pub url: String,
    pub machine: String,
    dir: PathBuf,
    person_token: String,
    agent: Option<Detected>,
    http: ureq::Agent,
    // When set, no request of this client runs past it.
    deadline: Option<Instant>,
}

impl Remote {
    // The configured server, if this machine has one.
    pub fn configured() -> Result<Option<Remote>> {
        let dir = dir()?;
        let env_url = std::env::var(URL_ENV).ok().filter(|u| !u.is_empty());
        // With the server named in the environment, client.toml gives only
        // the machine's name, so a file the agent may not read, as in a
        // sandbox, is passed over.
        let config = match &env_url {
            Some(_) => read_config(&dir).ok().flatten(),
            None => read_config(&dir)?,
        };
        let url = match (env_url, &config) {
            (Some(url), _) => url,
            (None, Some(config)) => config.url.clone(),
            (None, None) => return Ok(None),
        };
        let machine = machine_name(config.as_ref())?;
        let url = check_url(&url)?;
        let person_token = read_token(&dir)?.ok_or_else(|| {
            Error::new(format!(
                "this machine uses the ag server at {url}, but has no token: run `ag remote login`"
            ))
        })?;
        Ok(Some(Remote {
            url,
            machine,
            dir,
            person_token,
            agent: crate::agent::from_env().agent,
            http: ureq::Agent::config_builder()
                .http_status_as_error(false)
                .timeout_connect(Some(Duration::from_secs(15)))
                .timeout_global(Some(Duration::from_secs(120)))
                .user_agent(user_agent())
                .build()
                .new_agent(),
            deadline: None,
        }))
    }

    // A hook's client: when the agent's variables name no session, the
    // session id that the hook's input gives stands in for it, so the hook
    // acts as the session the person typed into.
    pub fn in_hook_session(mut self, harness: Option<&str>) -> Remote {
        if let (Some(agent), Some(id)) = (self.agent.as_mut(), harness)
            && agent.session.is_none()
            && crate::agent::valid_session(id)
        {
            agent.session = Some(id.to_string());
        }
        self
    }

    // Who waits on the person in this Claude Code session. Another harness
    // names no process, so there it holds nothing.
    pub fn waits(&self, by: Instant) -> crate::waits::Waits {
        let pid = std::env::var("CLAUDE_PID")
            .ok()
            .and_then(|p| p.parse().ok());
        match (self.agent_session(), pid) {
            (Some((agent, session)), Some(pid)) if agent == "claude" => {
                crate::waits::Waits::of(&self.dir, &session, pid).by(by)
            }
            _ => crate::waits::Waits::nowhere(),
        }
    }

    // Who the server takes this client for.
    pub fn whoami(&self) -> Result<Whoami> {
        self.get("/whoami")
    }

    pub fn search(
        &self,
        text: &str,
        limit: usize,
        kind: Option<&str>,
        all: bool,
    ) -> Result<Vec<Hit>> {
        let mut path = format!("/search?q={}&limit={limit}", encode(text));
        if let Some(kind) = kind {
            path.push_str(&format!("&kind={}", encode(kind)));
        }
        if all {
            path.push_str("&all=true");
        }
        self.get(&path)
    }

    pub fn doc(&self, project: Option<&str>, doc: &str) -> Result<DocText> {
        self.get(&doc_path(project, doc)?)
    }

    // A scope's docs as the server lists them, each with its revision.
    pub fn doc_list(&self, project: Option<&str>) -> Result<DocList> {
        self.get(&format!("{}/docs", scope_path(project)?))
    }

    // This machine's read-only copy of the server's docs, laid out as a
    // store, so a doc can still be read when the server cannot be reached.
    pub fn docs_mirror(&self) -> Home {
        Home {
            root: self.dir.join("mirror").join("docs"),
        }
    }

    // Brings a scope's docs into the mirror: only the docs whose revision
    // changed are fetched, and docs the server no longer lists are removed.
    pub fn fetch_docs(&self, project: Option<&str>) -> Result<DocsFetched> {
        let listed = self.doc_list(project)?;
        let dir = mirror_docs_dir(&self.docs_mirror(), project)?;
        let mut out = DocsFetched {
            listed: listed.docs.len(),
            ..DocsFetched::default()
        };
        let mut names = std::collections::HashSet::new();
        for entry in &listed.docs {
            crate::docs::check_part(&entry.name)?;
            names.insert(entry.name.clone());
            let file = dir.join(&entry.name).join("index.md");
            let held = std::fs::read_to_string(&file)
                .ok()
                .map(|t| crate::docs::revision(&t));
            if !entry.revision.is_empty() && held.as_deref() == Some(entry.revision.as_str()) {
                continue;
            }
            let doc = match self.doc(project, &entry.name) {
                Ok(doc) => doc,
                // Removed between the list and the read.
                Err(e) if e.kind() == crate::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            mirror_write(&file, &doc.text)?;
            out.fetched += 1;
        }
        match std::fs::read_dir(&dir) {
            Ok(entries) => {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if names.contains(&name) || name.starts_with('.') {
                        continue;
                    }
                    let path = entry.path();
                    if path.join("index.md").is_file() {
                        std::fs::remove_dir_all(&path).map_err(|e| Error::io(&path, e))?;
                        out.removed += 1;
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(Error::io(&dir, e)),
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        std::fs::create_dir_all(&dir).map_err(|e| Error::io(&dir, e))?;
        crate::fs_util::write_atomic(&dir.join(FETCHED), now.to_string().as_bytes(), None, true)?;
        Ok(out)
    }

    // Keeps one doc's mirror copy as the server just sent it.
    pub fn mirror_doc(&self, project: Option<&str>, doc: &DocText) -> Result<()> {
        crate::docs::check_part(&doc.name)?;
        let dir = mirror_docs_dir(&self.docs_mirror(), project)?;
        mirror_write(&dir.join(&doc.name).join("index.md"), &doc.text)
    }

    // A doc from the mirror, with when its scope was last fetched in
    // seconds since the epoch, for a machine that cannot reach the server.
    pub fn mirrored_doc(
        &self,
        project: Option<&str>,
        name: &str,
    ) -> Result<(DocText, Option<u64>)> {
        crate::docs::check_part(name)?;
        let dir = mirror_docs_dir(&self.docs_mirror(), project)?;
        let file = dir.join(name).join("index.md");
        let text = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(Error::not_found(format!(
                    "this machine has no copy of {name}: it is fetched from the server at the start of a session and by `ag docs list`"
                )));
            }
            Err(e) => return Err(Error::io(&file, e)),
        };
        let doc = DocText {
            project: project.map(str::to_string),
            name: name.to_string(),
            title: crate::docs::frontmatter(&text)
                .get("title")
                .cloned()
                .unwrap_or_else(|| name.to_string()),
            revision: crate::docs::revision(&text),
            text,
        };
        Ok((doc, fetched_at(&dir)))
    }

    // The mirror's docs of a scope, as a list, for a machine that cannot
    // reach the server.
    pub fn mirrored_list(&self, project: Option<&str>) -> Result<(Vec<DocEntry>, Option<u64>)> {
        let dir = mirror_docs_dir(&self.docs_mirror(), project)?;
        let mut docs = Vec::new();
        match std::fs::read_dir(&dir) {
            Ok(entries) => {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    let Ok(text) = std::fs::read_to_string(entry.path().join("index.md")) else {
                        continue;
                    };
                    let meta = crate::docs::frontmatter(&text);
                    docs.push(DocEntry {
                        title: meta.get("title").cloned().unwrap_or_else(|| name.clone()),
                        kind: meta.get("type").cloned(),
                        status: meta.get("status").cloned(),
                        revision: crate::docs::revision(&text),
                        changed_at: 0,
                        tags: crate::tags::doc_tags(&text),
                        name,
                    });
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(Error::io(&dir, e)),
        }
        docs.sort_by(|a, b| a.name.cmp(&b.name));
        Ok((docs, fetched_at(&dir)))
    }

    // Whether the server has a project of this name. One that this person may
    // not read is an error, never a no.
    pub fn has_project(&self, project: &str) -> Result<bool> {
        match self.memory_files(Some(project)) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == crate::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    // Agents' memory files, of a project or of the person's own.
    pub fn memory_files(&self, project: Option<&str>) -> Result<crate::memory::files::MemoryFiles> {
        self.get(&memory_path(project, None)?)
    }

    pub fn memory_file(
        &self,
        project: Option<&str>,
        path: &str,
    ) -> Result<crate::memory::files::MemoryFile> {
        self.get(&memory_path(project, Some(path))?)
    }

    // The web address of a doc's page on the server.
    pub fn doc_url(&self, project: Option<&str>, doc: &str) -> Result<String> {
        Ok(format!("{}{}", self.url, doc_path(project, doc)?))
    }

    pub fn put_doc(
        &self,
        project: Option<&str>,
        doc: &str,
        text: &str,
        base: Option<&str>,
    ) -> Result<DocWritten> {
        #[derive(Serialize)]
        struct Body<'a> {
            text: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            base: Option<&'a str>,
        }
        self.send("PUT", &doc_path(project, doc)?, &Body { text, base })
    }

    // Sets a doc's status, its work or both, and nothing else.
    pub fn set_doc_state(
        &self,
        project: Option<&str>,
        doc: &str,
        status: Option<&str>,
        work: Option<&str>,
    ) -> Result<StateWritten> {
        #[derive(Serialize)]
        struct Body<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            status: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            work: Option<&'a str>,
        }
        let path = format!("{}/state", doc_path(project, doc)?);
        self.send("PUT", &path, &Body { status, work })
    }

    // A scope's rules: the global rules, or a project's AGENTS.md.
    pub fn rules(&self, project: Option<&str>) -> Result<crate::kit::Rules> {
        self.get(&format!("{}/rules", scope_path(project)?))
    }

    // Writes a scope's rules whole. An agent's change to the global rules
    // comes back waiting for its person's yes, with nothing written.
    pub fn put_rules(
        &self,
        project: Option<&str>,
        text: &str,
        base: Option<&str>,
    ) -> Result<RulesAnswer> {
        #[derive(Serialize)]
        struct Body<'a> {
            text: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            base: Option<&'a str>,
        }
        let path = format!("{}/rules", scope_path(project)?);
        self.send("PUT", &path, &Body { text, base })
    }

    // A scope's skills with their files: the hub skills, or a project's.
    pub fn skills(&self, project: Option<&str>) -> Result<crate::kit::Skills> {
        self.get(&format!("{}/skills", scope_path(project)?))
    }

    // The folder where this machine keeps the rules and skills it fetched
    // from the server, laid out as a store.
    pub fn mirror(&self) -> Home {
        Home {
            root: self.dir.join("mirror"),
        }
    }

    // Held by all that writes the mirror, from the read of the server's answer
    // until it is published: an answer that is older than the lock could undo
    // a newer one. None when another ag holds it for too long.
    pub fn lock_mirror(&self) -> Result<Option<std::fs::File>> {
        crate::kit::lock_mirror(&self.mirror(), MIRROR_WAIT)
    }

    // Fetches the user scope's rules and skills, and a project's when one
    // is named, into the mirror. A server that keeps an index of its skills
    // sends only the skills that changed since the mirror last held them.
    // The lines name skill files the server left out, and a scope whose
    // skills could not be fetched, which keeps its copies.
    pub fn fetch_kit(&self, project: Option<&str>) -> Result<Vec<String>> {
        let mirror = self.mirror();
        let mut lines = Vec::new();
        let mut scopes = vec![None];
        if project.is_some() {
            scopes.push(project);
        }
        let Some(_lock) = self.lock_mirror()? else {
            lines.push(format!(
                "ag: another ag still fetches the rules and skills from {}, so the copies here stay as they are",
                self.url
            ));
            for scope in scopes {
                let at = scope.map_or(crate::docs::Scope::User, crate::docs::Scope::Project);
                if crate::kit::holds_nothing(&mirror, at) {
                    lines.push(format!(
                        "ag: this machine has no copy yet, so no rules and no skills {} are available in this session",
                        scope.map_or("for every project".to_string(), |p| format!("of {p}"))
                    ));
                }
            }
            return Ok(lines);
        };
        for scope in scopes {
            let rules = self.rules(scope)?;
            let at = match scope {
                Some(p) => crate::docs::Scope::Project(p),
                None => crate::docs::Scope::User,
            };
            let (skills, listed) = match self.changed_skills(&mirror, scope, at) {
                Ok(found) => found,
                // The rules do not wait for a skill that the server cannot read.
                Err(e) => {
                    crate::kit::mirror_rules_files(&mirror, at, &rules)?;
                    let whose = scope.map_or("hub".to_string(), |p| format!("{p}'s"));
                    lines.push(format!(
                        "ag: cannot fetch the {whose} skills from {}, so the copies here stay: {e}",
                        self.url
                    ));
                    continue;
                }
            };
            for skipped in &skills.skipped {
                lines.push(format!("ag: the server left out the skill file {skipped}"));
            }
            crate::kit::mirror(&mirror, at, &rules, &skills)?;
            if let Some(listed) = listed {
                crate::hub::mirror_manifest(&mirror, at, listed.as_deref())?;
            }
            // Tell the hub which versions this machine holds. An older
            // server, or one that cannot record it, does not stop the fetch.
            let held: Vec<SyncedSkill> = skills
                .skills
                .iter()
                .filter_map(|s| {
                    Some(SyncedSkill {
                        name: s.name.clone(),
                        revision: s.revision.clone()?,
                    })
                })
                .collect();
            let _ = self.report_synced(scope, &held);
        }
        Ok(lines)
    }

    // A scope's skills, of which only those that differ from the mirror's are
    // fetched, and its list of hub skills when the server sends one.
    fn changed_skills(
        &self,
        mirror: &Home,
        scope: Option<&str>,
        at: crate::docs::Scope,
    ) -> Result<(crate::kit::Skills, Option<Option<Vec<String>>>)> {
        let Ok(index) = self.skill_index(scope) else {
            // An older server has no index: take every skill whole.
            return Ok((self.skills(scope)?, None));
        };
        let held = crate::kit::scan_skills(mirror, at, u64::MAX)
            .map(|s| s.skills)
            .unwrap_or_default();
        let mut skills = Vec::new();
        for entry in &index.skills {
            let same = held.iter().find(|h| {
                h.name == entry.name && h.revision.as_deref() == Some(entry.revision.as_str())
            });
            match same {
                Some(held) => skills.push(held.clone()),
                None => skills.push(self.skill(scope, &entry.name)?),
            }
        }
        let listed = match scope {
            None => index.global,
            Some(_) => Some(index.installed),
        };
        let found = crate::kit::Skills {
            skills,
            skipped: index.skipped,
        };
        Ok((found, Some(listed)))
    }

    // Each skill of a scope with its revision, and the hub's lists.
    pub fn skill_index(&self, project: Option<&str>) -> Result<crate::hub::Index> {
        self.get(&format!("{}/skills?index=true", scope_path(project)?))
    }

    pub fn skill(&self, project: Option<&str>, name: &str) -> Result<crate::kit::Skill> {
        self.get(&skill_path(project, name)?)
    }

    // Writes one whole skill against the revision it was based on. An
    // agent's change to a hub skill may come back waiting for a yes.
    pub fn put_skill(
        &self,
        project: Option<&str>,
        name: &str,
        files: &[crate::kit::SkillFile],
        base: Option<&str>,
    ) -> Result<SkillAnswer> {
        #[derive(Serialize)]
        struct Body<'a> {
            files: &'a [crate::kit::SkillFile],
            #[serde(skip_serializing_if = "Option::is_none")]
            base: Option<&'a str>,
        }
        self.send("PUT", &skill_path(project, name)?, &Body { files, base })
    }

    pub fn delete_skill(
        &self,
        project: Option<&str>,
        name: &str,
        base: &str,
    ) -> Result<SkillAnswer> {
        let path = format!("{}?base={}", skill_path(project, name)?, encode(base));
        let answer: Option<SkillAnswer> = self.call("DELETE", &path, None)?;
        Ok(answer.unwrap_or_default())
    }

    // Makes a hub skill global (no project), or installs it in a project;
    // `yes` false takes it out again.
    pub fn install_skill(
        &self,
        project: Option<&str>,
        name: &str,
        yes: bool,
    ) -> Result<SkillAnswer> {
        crate::docs::check_part(name)?;
        let path = format!("{}/installs/{name}", scope_path(project)?);
        let method = if yes { "PUT" } else { "DELETE" };
        self.call(method, &path, None)
    }

    pub fn skill_history(
        &self,
        project: Option<&str>,
        name: &str,
    ) -> Result<Vec<crate::hub::Change>> {
        self.get(&format!("{}/history", skill_path(project, name)?))
    }

    pub fn skill_at(
        &self,
        project: Option<&str>,
        name: &str,
        commit: &str,
    ) -> Result<crate::kit::Skill> {
        if !commit.bytes().all(|b| b.is_ascii_hexdigit()) || commit.is_empty() {
            return Err(Error::invalid(format!("{commit:?} is not a commit")));
        }
        self.get(&format!("{}/at/{commit}", skill_path(project, name)?))
    }

    fn report_synced(&self, project: Option<&str>, skills: &[SyncedSkill]) -> Result<()> {
        #[derive(Serialize)]
        struct Body<'a> {
            machine: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            project: Option<&'a str>,
            skills: &'a [SyncedSkill],
        }
        let _: Option<serde_json::Value> = self.send(
            "POST",
            "/skills/synced",
            &Body {
                machine: &self.machine,
                project,
                skills,
            },
        )?;
        Ok(())
    }

    pub fn comments(&self, project: Option<&str>, doc: &str) -> Result<Comments> {
        self.get(&format!("{}/comments", doc_path(project, doc)?))
    }

    pub fn add_comment(
        &self,
        project: Option<&str>,
        doc: &str,
        quote: &str,
        body: &str,
    ) -> Result<String> {
        #[derive(Serialize)]
        struct Body<'a> {
            id: &'a str,
            quote: &'a str,
            body: &'a str,
        }
        #[derive(Deserialize)]
        struct Added {
            id: String,
        }
        // The id is made here, so a comment sent again after a lost
        // answer is the same comment.
        let id = crate::comments::new_id();
        let path = format!("{}/comments", doc_path(project, doc)?);
        self.send::<Added>(
            "POST",
            &path,
            &Body {
                id: &id,
                quote,
                body,
            },
        )
        .map(|a| a.id)
    }

    pub fn reply(
        &self,
        project: Option<&str>,
        doc: &str,
        to: &str,
        status: &str,
        body: &str,
    ) -> Result<()> {
        crate::comments::check_id(to)?;
        #[derive(Serialize)]
        struct Body<'a> {
            status: &'a str,
            body: &'a str,
        }
        let path = format!("{}/comments/{to}/replies", doc_path(project, doc)?);
        self.send::<serde_json::Value>("POST", &path, &Body { status, body })
            .map(drop)
    }

    // One look for a round, which the server holds open for up to `wait`.
    pub fn review(&self, project: Option<&str>, doc: &str, wait: Duration) -> Result<Reviewed> {
        let path = format!("{}/review?wait={}", doc_path(project, doc)?, wait.as_secs());
        self.get(&path)
    }

    // Keeps which round this session read, for its `--done`. When it cannot,
    // an older one goes, so that `--done` does not send that.
    pub fn keep_read_round(&self, project: Option<&str>, doc: &str, round: &str) -> Result<()> {
        let path = self.read_round_file(project, doc)?;
        let read = ReadRound {
            url: self.url.clone(),
            round: round.to_string(),
        };
        let text = serde_json::to_string(&read).map_err(|e| Error::new(e.to_string()))?;
        let folder = path.parent().unwrap_or(&self.dir);
        std::fs::create_dir_all(folder)
            .map_err(|e| Error::io(folder, e))
            .and_then(|()| crate::fs_util::write_atomic(&path, text.as_bytes(), Some(0o600), true))
            .inspect_err(|_| {
                let _ = remove(&path);
            })
    }

    // A sandboxed agent may have no client folder at all, so a file that
    // cannot be read is the same as none.
    fn read_round(&self, project: Option<&str>, doc: &str) -> Result<Option<String>> {
        let path = self.read_round_file(project, doc)?;
        let read = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<ReadRound>(&text).ok());
        Ok(read.filter(|r| r.url == self.url).map(|r| r.round))
    }

    fn read_round_file(&self, project: Option<&str>, doc: &str) -> Result<PathBuf> {
        let reader = match self.agent_session() {
            Some((agent, harness)) => session_name(&agent, &harness),
            None => "no-session".to_string(),
        };
        let doc = doc_path(project, doc)?;
        let folder = self.dir.join(READ_ROUNDS).join(reader);
        Ok(folder.join(format!("{}.json", doc.trim_start_matches('/'))))
    }

    // Closes the round that is named, else the one that this session read
    // last, and never a later one that came since. With none kept here, the
    // server takes the oldest open one.
    pub fn review_done(
        &self,
        project: Option<&str>,
        doc: &str,
        round: Option<String>,
    ) -> Result<String> {
        #[derive(Serialize)]
        struct Body {
            #[serde(skip_serializing_if = "Option::is_none")]
            round: Option<String>,
        }
        #[derive(Deserialize)]
        struct Answered {
            round: String,
        }
        let path = format!("{}/review/done", doc_path(project, doc)?);
        let round = match round {
            Some(round) => Some(round),
            None => self.read_round(project, doc)?,
        };
        self.send::<Answered>("POST", &path, &Body { round })
            .map(|a| a.round)
    }

    // Records where this machine waits on a doc. False when the server
    // already held the same hand-off.
    pub fn handoff(
        &self,
        project: Option<&str>,
        doc: &str,
        handoff: &crate::provenance::Handoff,
    ) -> Result<bool> {
        #[derive(Deserialize)]
        struct Recorded {
            recorded: bool,
        }
        let path = format!("{}/handoff", doc_path(project, doc)?);
        self.send::<Recorded>("POST", &path, handoff)
            .map(|r| r.recorded)
    }

    fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        self.call("GET", path, None)
    }

    fn send<T: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        body: &impl Serialize,
    ) -> Result<T> {
        let body = serde_json::to_string(body).map_err(|e| Error::new(e.to_string()))?;
        self.call(method, path, Some(body))
    }

    fn call<T: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        body: Option<String>,
    ) -> Result<T> {
        let token = self.token()?;
        let (status, text) = self.raw(method, path, &token, body.clone())?;
        // A session token the server no longer takes, such as one whose
        // session a person ended, is dropped and started again once.
        let (status, text) = if status == 401 && token != self.person_token {
            self.drop_session();
            let token = self.token()?;
            self.raw(method, path, &token, body)?
        } else {
            (status, text)
        };
        if (200..300).contains(&status) {
            let text = if status == 204 || text.trim().is_empty() {
                "null"
            } else {
                text.as_str()
            };
            return serde_json::from_str(text).map_err(|e| {
                Error::new(format!(
                    "the ag server at {} sent an answer ag cannot read: {e}",
                    self.url
                ))
            });
        }
        Err(answer_error(status, &text, &self.url))
    }

    fn raw(
        &self,
        method: &str,
        path: &str,
        token: &str,
        body: Option<String>,
    ) -> Result<(u16, String)> {
        let url = format!("{}/api/v1{path}", self.url);
        let mut request = ureq::http::Request::builder()
            .method(method)
            .uri(&url)
            .header("Authorization", format!("Bearer {token}"))
            .header("Accept", "application/json");
        let size = body.as_ref().map_or(0, String::len);
        if body.is_some() {
            request = request.header("Content-Type", "application/json");
        }
        // A large body waits for the server's go, so a server that refuses
        // it, as too large or for any other reason, says why before ag
        // sends it.
        if size >= EXPECT_FROM {
            request = request.header("Expect", "100-continue");
        }
        let mut request = request
            .body(body.unwrap_or_default())
            .map_err(|e| Error::new(e.to_string()))?;
        if let Some(deadline) = self.deadline {
            request = self
                .http
                .configure_request(request)
                .timeout_global(Some(deadline.saturating_duration_since(Instant::now())))
                .build();
        }
        let mut response = self
            .http
            .run(request)
            .map_err(|e| send_error(&e, size, &self.url))?;
        let status = response.status().as_u16();
        let body = response.body_mut();
        let text = match (method, path) {
            ("GET", "/u/memory") => {
                // The user list includes both files alongside the usual 10 MiB.
                let limit = 10 * 1024 * 1024 + 2 * files::CODEX_FILE_BODY_LIMIT;
                body.with_config().limit(limit).read_to_string()
            }
            ("GET", p)
                if p.strip_prefix("/u/memory/")
                    .is_some_and(files::large_codex_file) =>
            {
                body.with_config()
                    .limit(files::CODEX_FILE_BODY_LIMIT)
                    .read_to_string()
            }
            _ => body.read_to_string(),
        }
        .map_err(|e| {
            // The connection dropped mid-answer, as when a proxy gives
            // up on a long poll: asking again may well work.
            Error::transient(format!("cannot read the answer of {}: {e}", self.url))
        })?;
        Ok((status, text))
    }

    // The token for this call: the agent session's, started when needed,
    // or the person's.
    fn token(&self) -> Result<String> {
        // A run's harness gets its agent session's token itself, and uses it
        // as it is.
        if self.has_session_token() {
            return Ok(self.person_token.clone());
        }
        let Some((agent, harness)) = self.agent_session() else {
            return Ok(self.person_token.clone());
        };
        let path = self.session_file(&agent, &harness);
        let now = crate::server::db::now();
        if let Ok(text) = std::fs::read_to_string(&path)
            && let Ok(cached) = serde_json::from_str::<CachedSession>(&text)
            && cached.expires_at - RENEW_BEFORE > now
        {
            return Ok(cached.token);
        }
        // A folder this shell may not write, as in a sandbox, is found
        // before a session is started that could not be kept.
        let sessions = self.dir.join(SESSIONS);
        std::fs::create_dir_all(&sessions).map_err(|e| client_file_error(&sessions, e))?;
        let started = self.start_session(&agent, &harness, None, None)?;
        let text = serde_json::to_string(&started).map_err(|e| Error::new(e.to_string()))?;
        crate::fs_util::write_atomic(&path, text.as_bytes(), Some(0o600), true)?;
        Ok(started.token)
    }

    // The configured token is an agent session's, not a person's: a runner
    // gave it to the harness of a run.
    pub fn has_session_token(&self) -> bool {
        crate::server::token::kind_of(&self.person_token) == Some(crate::server::token::Kind::Agent)
    }

    fn agent_session(&self) -> Option<(String, String)> {
        let agent = self.agent.as_ref()?;
        let harness = agent.session.clone()?;
        Some((agent.name.clone(), harness))
    }

    fn session_file(&self, agent: &str, harness: &str) -> PathBuf {
        let name = session_name(agent, harness);
        self.dir.join(SESSIONS).join(format!("{name}.json"))
    }

    fn drop_session(&self) {
        if let Some((agent, harness)) = self.agent_session() {
            let _ = remove(&self.session_file(&agent, &harness));
        }
    }

    fn start_session(
        &self,
        agent: &str,
        harness: &str,
        project: Option<&str>,
        ttl: Option<i64>,
    ) -> Result<CachedSession> {
        #[derive(Serialize)]
        struct Body<'a> {
            agent: &'a str,
            machine: &'a str,
            #[serde(skip_serializing_if = "str::is_empty")]
            harness_session: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            project: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            ttl: Option<i64>,
        }
        let body = serde_json::to_string(&Body {
            agent,
            machine: &self.machine,
            harness_session: harness,
            project,
            ttl,
        })
        .map_err(|e| Error::new(e.to_string()))?;
        let (status, text) = self.raw("POST", "/sessions", &self.person_token, Some(body))?;
        if status != 201 {
            return Err(answer_error(status, &text, &self.url));
        }
        serde_json::from_str(&text).map_err(|e| Error::new(e.to_string()))
    }

    // A person starts an agent session for an agent that cannot keep its
    // own, such as one in a sandbox, and gets the session's token to hand to
    // it in AG_TOKEN. The token lives for `ttl` seconds and acts as that
    // agent alone, never as the person.
    pub fn agent_token(&self, agent: &str, project: Option<&str>, ttl: i64) -> Result<AgentToken> {
        if self.has_session_token() {
            return Err(Error::permission(
                "an agent token cannot start another agent's session: run this with your own token, in your own terminal",
            ));
        }
        crate::server::actor::check_agent_name(agent)?;
        if let Some(project) = project {
            crate::docs::check_part(project)?;
        }
        let started = self.start_session(agent, "", project, Some(ttl))?;
        Ok(AgentToken {
            session: started.session,
            token: started.token,
            expires_at: started.expires_at,
        })
    }

    // Starts this agent's session now, so the server lists it from the
    // start. Nothing to do outside an agent's session.
    // The tasks of one project, or of every project this person reads.
    pub fn tasks(&self, project: Option<&str>, state: &str) -> Result<Vec<Task>> {
        let state = encode(state);
        match project {
            Some(project) => self.get(&format!(
                "{}/tasks?state={state}",
                scope_path(Some(project))?
            )),
            None => self.get(&format!("/tasks?state={state}")),
        }
    }

    pub fn add_task(
        &self,
        project: &str,
        title: &str,
        body: &str,
        tags: &[String],
    ) -> Result<Task> {
        self.send(
            "POST",
            &format!("{}/tasks", scope_path(Some(project))?),
            &serde_json::json!({"title": title, "body": body, "tags": tags}),
        )
    }

    pub fn task(&self, project: &str, id: i64) -> Result<TaskShown> {
        self.get(&format!("{}/tasks/{id}", scope_path(Some(project))?))
    }

    // claim, release, hand, done or reopen.
    pub fn task_action(
        &self,
        project: &str,
        id: i64,
        action: &str,
        to: Option<&str>,
        note: Option<&str>,
    ) -> Result<Task> {
        self.send(
            "POST",
            &format!("{}/tasks/{id}/{action}", scope_path(Some(project))?),
            &serde_json::json!({"to": to, "note": note}),
        )
    }

    // This shell's agent session asks a person to approve files of a doc.
    pub fn ask_doc_request(
        &self,
        project: Option<&str>,
        doc: &str,
        ask: &DocAsk,
    ) -> Result<RequestNow> {
        self.send(
            "POST",
            &format!("{}/requests", doc_path(project, doc)?),
            ask,
        )
        .map_err(|e| too_old(e, "approval requests"))
    }

    // The request on a doc that an approval holds, and whether its yes counts.
    pub fn doc_request(&self, project: &str, id: i64) -> Result<RequestNow> {
        self.get(&format!("{}/request", approval_path(project, id)?))
            .map_err(|e| too_old(e, "approval requests"))
    }

    pub fn approvals(&self, project: Option<&str>, state: &str) -> Result<Vec<Approval>> {
        let state = encode(state);
        match project {
            Some(project) => self.get(&format!(
                "{}/approvals?state={state}",
                scope_path(Some(project))?
            )),
            None => self.get(&format!("/approvals?state={state}")),
        }
    }

    // This shell's agent session asks for a yes in a project.
    pub fn ask_approval(&self, project: &str, ask: &NewApproval) -> Result<Approval> {
        self.send(
            "POST",
            &format!("{}/approvals", scope_path(Some(project))?),
            ask,
        )
    }

    // Reads a question, waiting up to `wait` seconds while it is pending.
    pub fn approval(&self, project: &str, id: i64, wait: u64) -> Result<Approval> {
        self.get(&format!("{}?wait={wait}", approval_path(project, id)?))
    }

    // A question by its number alone, for one that no list has.
    pub fn approval_by_number(&self, id: i64) -> Result<Approval> {
        self.get(&format!("/approvals/{id}"))
    }

    // approve, deny, use or withdraw; or always, for a question to open a room: a yes
    // that also lets the agent open rooms from now on.
    pub fn approval_action(
        &self,
        project: &str,
        id: i64,
        action: &str,
        note: Option<&str>,
    ) -> Result<Approval> {
        self.send(
            "POST",
            &format!("{}/{action}", approval_path(project, id)?),
            &serde_json::json!({"note": note}),
        )
        .map_err(|e| no_such_action(e, action, &self.url))
    }

    // Sends feedback on ag itself, from this CLI.
    pub fn send_feedback(&self, feedback: &NewFeedback) -> Result<Feedback> {
        #[derive(Serialize)]
        struct Sent<'a> {
            #[serde(flatten)]
            feedback: &'a NewFeedback,
            via: &'static str,
        }
        self.send(
            "POST",
            "/feedback",
            &Sent {
                feedback,
                via: "cli",
            },
        )
    }

    // The feedback this person may see: open, handled, dismissed or all,
    // and of one kind or project when named.
    pub fn feedback(
        &self,
        state: &str,
        kind: Option<&str>,
        project: Option<&str>,
    ) -> Result<Vec<Feedback>> {
        let mut path = format!("/feedback?state={}", encode(state));
        if let Some(kind) = kind {
            path.push_str(&format!("&kind={}", encode(kind)));
        }
        if let Some(project) = project {
            path.push_str(&format!("&project={}", encode(project)));
        }
        self.get(&path)
    }

    pub fn feedback_item(&self, id: i64) -> Result<Feedback> {
        self.get(&format!("/feedback/{id}"))
    }

    // handle, dismiss or reopen. The server takes this from a person only.
    pub fn feedback_action(&self, id: i64, action: &str, note: Option<&str>) -> Result<Feedback> {
        self.send(
            "POST",
            &format!("/feedback/{id}/{action}"),
            &serde_json::json!({"note": note}),
        )
    }

    // A project's approval rules on the server.
    pub fn approval_rules(&self, project: &str) -> Result<crate::server::db::ProjectRules> {
        self.get(&format!("{}/approval-rules", scope_path(Some(project))?))
    }

    // Sets a project's approval rules, all at once. The server takes this
    // from a person's token only.
    pub fn put_approval_rules(
        &self,
        project: &str,
        rules: &crate::gate::Rules,
    ) -> Result<crate::server::db::ProjectRules> {
        let set = self.send(
            "PUT",
            &format!("{}/approval-rules", scope_path(Some(project))?),
            rules,
        )?;
        // This machine's guards read the new rules at once.
        let _ = remove(&self.dir.join(RULES_CACHE).join(format!("{project}.json")));
        Ok(set)
    }

    // The rules an agent's guard goes by in a project: the server's, read
    // at most once a minute and kept in this machine's client folder in
    // between. When the server cannot be read, the last copy counts, and
    // with none, main is protected, so a push to main waits rather than
    // slipping through.
    pub fn guard_rules(&self, project: &str) -> GuardRules {
        let path = self.dir.join(RULES_CACHE).join(format!("{project}.json"));
        let cached = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<CachedRules>(&text).ok())
            .filter(|c| c.url == self.url && c.project == project);
        let at = crate::server::db::now();
        if let Some(c) = &cached
            && (0..RULES_FRESH).contains(&(at - c.read_at))
        {
            return GuardRules {
                rules: c.rules.clone(),
                unread: None,
                known: true,
            };
        }
        let unread = match crate::docs::check_part(project)
            .and_then(|()| self.approval_rules(project))
        {
            Ok(found) => {
                let copy = CachedRules {
                    url: self.url.clone(),
                    project: project.to_string(),
                    read_at: at,
                    rules: found.rules.clone(),
                };
                if let Ok(text) = serde_json::to_string(&copy)
                    && std::fs::create_dir_all(self.dir.join(RULES_CACHE)).is_ok()
                {
                    let _ = crate::fs_util::write_atomic(&path, text.as_bytes(), Some(0o600), true);
                }
                return GuardRules {
                    rules: found.rules,
                    unread: None,
                    known: true,
                };
            }
            Err(e) => e.to_string(),
        };
        GuardRules {
            known: cached.is_some(),
            rules: cached
                .map(|c| c.rules)
                .unwrap_or_else(|| crate::gate::Rules {
                    branches: vec!["main".to_string()],
                    ..Default::default()
                }),
            unread: Some(unread),
        }
    }

    // The same client with short timeouts, for a hook that an agent waits on.
    pub fn quick(mut self) -> Remote {
        self.http = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(3)))
            .timeout_global(Some(Duration::from_secs(5)))
            .user_agent(user_agent())
            .build()
            .new_agent();
        self
    }

    // The same client, for requests that must all end by `deadline`.
    pub fn until(&self, deadline: Instant) -> Remote {
        Remote {
            deadline: Some(deadline),
            ..self.clone()
        }
    }

    // The agent sessions that still work, and where.
    pub fn sessions(&self) -> Result<Vec<SessionInfo>> {
        self.get("/sessions")
    }

    // Ends an agent session, which frees the names it holds for the next
    // session of the same person. A person ends any of their own sessions
    // with their own token; an agent ends only its own, named or as None.
    pub fn end_session(&self, id: Option<&str>) -> Result<SessionInfo> {
        if let Some(id) = id
            && (id.is_empty()
                || !id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')))
        {
            return Err(Error::invalid(format!(
                "{id:?} is not a session id: `ag sessions` lists them, such as s-622e4ab4160a6ae8"
            )));
        }
        let own = self.cached_session_id();
        if id.is_none() && own.is_none() && !self.has_session_token() {
            return Err(Error::invalid(
                "this shell has no agent session to end: name the session, as `ag sessions` lists it",
            ));
        }
        let path = format!("/sessions/{}", id.unwrap_or("current"));
        let ended: SessionInfo = self.call("DELETE", &path, None)?;
        // Its token died with it: the next call starts a new session.
        if own.as_deref() == Some(ended.id.as_str()) {
            self.drop_session();
        }
        Ok(ended)
    }

    // The session this shell's agent keeps a token for, if any.
    fn cached_session_id(&self) -> Option<String> {
        let (agent, harness) = self.agent_session()?;
        let text = std::fs::read_to_string(self.session_file(&agent, &harness)).ok()?;
        serde_json::from_str::<CachedSession>(&text)
            .ok()
            .map(|cached| cached.session)
    }

    // This shell's agent session says where it works. A shell with no agent
    // has no session to place, and says nothing.
    pub fn place(&self, place: &Place) -> Result<bool> {
        if self.agent_session().is_none() && !self.has_session_token() {
            return Ok(false);
        }
        let _: SessionInfo = self.send("PUT", "/sessions/current", place)?;
        Ok(true)
    }

    pub fn register_session(&self) -> Result<Option<String>> {
        if self.has_session_token() {
            return Ok(self.whoami()?.session);
        }
        let Some((agent, harness)) = self.agent_session() else {
            return Ok(None);
        };
        self.token()?;
        let path = self.session_file(&agent, &harness);
        let text = std::fs::read_to_string(&path).map_err(|e| Error::io(&path, e))?;
        let cached: CachedSession =
            serde_json::from_str(&text).map_err(|e| Error::new(e.to_string()))?;
        Ok(Some(cached.session))
    }

    // The calls of a runner, which act as the person always, whatever agent
    // the shell that started it belongs to.
    fn as_person<T: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        body: Option<String>,
    ) -> Result<Option<T>> {
        if self.has_session_token() {
            return Err(Error::permission(
                "a runner works with a person's token, not an agent session's",
            ));
        }
        let (status, text) = self.raw(method, path, &self.person_token, body)?;
        match status {
            204 => Ok(None),
            200..=299 => serde_json::from_str(&text).map(Some).map_err(|e| {
                Error::new(format!(
                    "the ag server at {} sent an answer ag cannot read: {e}",
                    self.url
                ))
            }),
            _ => Err(answer_error(status, &text, &self.url)),
        }
    }

    fn json(body: &impl Serialize) -> Result<Option<String>> {
        serde_json::to_string(body)
            .map(Some)
            .map_err(|e| Error::new(e.to_string()))
    }

    pub fn register_runner(&self, runner: &NewRunner) -> Result<Runner> {
        self.as_person("POST", "/runners", Self::json(runner)?)?
            .ok_or_else(|| Error::new("the ag server sent no runner"))
    }

    // Waits up to `wait` seconds for a run this runner can do.
    pub fn claim_run(&self, runner: &str, wait: u64) -> Result<Option<Claimed>> {
        crate::server::actor::check_machine_name(runner)?;
        self.as_person(
            "POST",
            &format!("/runners/{runner}/claim?wait={wait}"),
            None,
        )
    }

    // Sends more of a run's output; the answer says whether to stop it.
    pub fn run_output(&self, id: i64, text: String) -> Result<bool> {
        #[derive(Deserialize)]
        struct Pushed {
            stop: bool,
        }
        let pushed: Option<Pushed> =
            self.as_person("POST", &format!("/runs/{id}/output"), Some(text))?;
        Ok(pushed.is_some_and(|p| p.stop))
    }

    pub fn end_run(&self, id: i64, end: &RunEnd) -> Result<Run> {
        self.as_person("POST", &format!("/runs/{id}/end"), Self::json(end)?)?
            .ok_or_else(|| Error::new("the ag server sent no run"))
    }

    pub fn runners(&self) -> Result<Vec<Runner>> {
        self.get("/runners")
    }

    pub fn start_run(&self, run: &NewRun) -> Result<Run> {
        self.send("POST", "/runs", run)
    }

    pub fn runs(&self, project: Option<&str>, state: &str) -> Result<Vec<Run>> {
        let mut path = format!("/runs?state={}", encode(state));
        if let Some(project) = project {
            path.push_str(&format!("&project={}", encode(project)));
        }
        self.get(&path)
    }

    pub fn run(&self, id: i64) -> Result<Run> {
        self.get(&format!("/runs/{id}"))
    }

    pub fn run_log(&self, id: i64, from: i64) -> Result<RunLog> {
        self.get(&format!("/runs/{id}/log?from={from}"))
    }

    pub fn stop_run(&self, id: i64) -> Result<Run> {
        self.send("POST", &format!("/runs/{id}/stop"), &serde_json::json!({}))
    }
}

// A request body from this size on is sent only once the server says so.
const EXPECT_FROM: usize = 1024 * 1024;

// Why a request got no answer. A server that refuses a large body can close
// the connection while ag still sends it, as one without the go of
// `Expect: 100-continue` does, so ag sees a broken pipe or a reset and
// never the server's answer: that is named for what it most likely is.
fn send_error(e: &ureq::Error, size: usize, url: &str) -> Error {
    use std::io::ErrorKind::{BrokenPipe, ConnectionAborted, ConnectionReset};
    match e {
        ureq::Error::Io(io)
            if size >= EXPECT_FROM
                && matches!(io.kind(), BrokenPipe | ConnectionReset | ConnectionAborted) =>
        {
            Error::new(format!(
                "the ag server at {url} closed the connection while ag sent a request of {}: \
                 it most likely refused it as too large (413) before it could say so ({e})",
                megabytes(size)
            ))
        }
        _ => Error::unreachable(format!("cannot reach the ag server at {url}: {e}")),
    }
}

fn megabytes(bytes: usize) -> String {
    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
}

fn answer_error(status: u16, text: &str, url: &str) -> Error {
    #[derive(Deserialize)]
    struct Problem {
        error: String,
    }
    let problem = serde_json::from_str::<Problem>(text).map(|p| p.error).ok();
    if status == 413 {
        let mut message = format!("the ag server at {url} refused the request as too large (413)");
        if let Some(problem) = problem {
            message = format!("{message}: {problem}");
        }
        return Error::invalid(message);
    }
    let message = problem.unwrap_or_else(|| format!("the ag server at {url} answered {status}"));
    match status {
        400 => Error::invalid(message),
        401 => Error::permission(format!(
            "the ag server at {url} does not take this machine's token: run `ag remote login` with a new one"
        )),
        403 => Error::permission(message),
        404 => Error::not_found(message),
        409 => Error::conflict(message),
        // A proxy that gave up on the server, or a server that is starting
        // or busy: the same request may well work a moment later.
        502..=504 => Error::transient(message),
        _ => Error::new(message),
    }
}

// A server that has no such route answers 404 with no reason, unlike one that
// does not find the thing.
fn too_old(e: Error, for_what: &str) -> Error {
    match e.to_string().strip_suffix(" answered 404") {
        Some(server) if e.kind() == ErrorKind::NotFound => Error::invalid(format!(
            "{server} is too old for {for_what}: update the server first"
        )),
        _ => e,
    }
}

// A server from before doc requests knows the route and not `withdraw`.
fn no_such_action(e: Error, action: &str, url: &str) -> Error {
    if e.kind() == ErrorKind::NotFound
        && e.to_string()
            .starts_with(&format!("no approval action {action}"))
    {
        return Error::invalid(format!(
            "the ag server at {url} is too old for `ag approvals {action}`: update the server first"
        ));
    }
    e
}

// The harness id is checked by the agent detection: letters, digits and
// - _ . : only.
fn session_name(agent: &str, harness: &str) -> String {
    format!("{agent}-{harness}").replace(':', "_")
}

fn doc_path(project: Option<&str>, doc: &str) -> Result<String> {
    crate::docs::check_part(doc)?;
    Ok(match project {
        Some(project) => {
            crate::docs::check_part(project)?;
            format!("/p/{project}/docs/{doc}")
        }
        None => format!("/u/docs/{doc}"),
    })
}

fn skill_path(project: Option<&str>, name: &str) -> Result<String> {
    crate::docs::check_part(name)?;
    Ok(format!("{}/skills/{name}", scope_path(project)?))
}

#[derive(Serialize)]
struct SyncedSkill {
    name: String,
    revision: String,
}

// What the server answers a write of rules: what it did, or the approval
// the change waits for.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RulesAnswer {
    #[serde(default)]
    pub revision: Option<String>,
    #[serde(default)]
    pub created: bool,
    #[serde(default)]
    pub changed: bool,
    #[serde(default)]
    pub approval: Option<Approval>,
    #[serde(default)]
    pub error: Option<String>,
}

// What the server answers a write of a skill or an install: what it did, or
// the approval the change waits for.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SkillAnswer {
    #[serde(default)]
    pub revision: Option<String>,
    #[serde(default)]
    pub created: bool,
    #[serde(default)]
    pub changed: bool,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub approval: Option<Approval>,
    #[serde(default)]
    pub error: Option<String>,
}

fn scope_path(project: Option<&str>) -> Result<String> {
    Ok(match project {
        Some(project) => {
            crate::docs::check_part(project)?;
            format!("/p/{project}")
        }
        None => "/u".to_string(),
    })
}

// A question about a doc in the user scope names no project.
fn approval_path(project: &str, id: i64) -> Result<String> {
    let scope = scope_path(Some(project).filter(|p| !p.is_empty()))?;
    Ok(format!("{scope}/approvals/{id}"))
}

// A memory file's parts are plain names, so its path needs no escaping.
fn memory_path(project: Option<&str>, path: Option<&str>) -> Result<String> {
    let scope = format!("{}/memory", scope_path(project)?);
    Ok(match path {
        Some(path) => {
            crate::memory::files::file_path(path)?;
            format!("{scope}/{path}")
        }
        None => scope,
    })
}

fn encode(text: &str) -> String {
    url::form_urlencoded::byte_serialize(text.as_bytes()).collect()
}

#[derive(Debug, Deserialize)]
pub struct Whoami {
    pub person: String,
    pub agent: Option<String>,
    pub machine: Option<String>,
    pub session: Option<String>,
    pub actor: String,
    pub author: String,
}

#[derive(Debug, Deserialize)]
pub struct Hit {
    pub project: Option<String>,
    pub name: String,
    pub title: String,
    pub kind: String,
    pub status: String,
    pub url: String,
    pub snippet: String,
    // Empty from a server older than tags.
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TaskShown {
    #[serde(flatten)]
    pub task: Task,
    #[serde(default)]
    pub steps: Vec<TaskStep>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SessionInfo {
    pub id: String,
    pub actor: String,
    pub person: String,
    pub agent: String,
    pub machine: String,
    pub project: Option<String>,
    pub worktree: Option<String>,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub started_at: i64,
    pub last_seen_at: i64,
}

// Where the agent in `dir` works: the project, and the git worktree with its
// branch and commit. What git cannot tell, such as a branch on a detached
// head, stays out.
pub fn place_of(dir: &Path) -> Place {
    let git = |args: &[&str]| {
        crate::git::run(dir, args)
            .ok()
            .map(|out| out.trim().to_string())
            .filter(|out| !out.is_empty())
    };
    Place {
        project: crate::Project::find_optional(dir)
            .ok()
            .flatten()
            .map(|p| p.name),
        worktree: git(&["rev-parse", "--show-toplevel"]),
        branch: git(&["symbolic-ref", "--quiet", "--short", "HEAD"]),
        head: git(&["rev-parse", "--verify", "--quiet", "HEAD"]),
    }
}

#[derive(Debug, Deserialize)]
pub struct DocList {
    pub docs: Vec<DocEntry>,
    #[serde(default)]
    pub unreadable: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct DocEntry {
    pub name: String,
    pub title: String,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    // Empty from a server older than the docs mirror.
    #[serde(default)]
    pub revision: String,
    #[serde(default)]
    pub changed_at: i64,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Default)]
pub struct DocsFetched {
    pub listed: usize,
    pub fetched: usize,
    pub removed: usize,
}

const FETCHED: &str = ".fetched";

fn mirror_docs_dir(mirror: &Home, project: Option<&str>) -> Result<PathBuf> {
    Ok(match project {
        Some(p) => {
            crate::docs::check_part(p)?;
            mirror.root.join("projects").join(p).join("docs")
        }
        None => mirror.root.join("user").join("docs"),
    })
}

// Mirror copies are read-only, so a hand edit fails rather than being lost
// at the next fetch: docs are written with `ag docs put`.
fn mirror_write(file: &Path, text: &str) -> Result<()> {
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
    }
    crate::fs_util::write_atomic(file, text.as_bytes(), Some(0o444), true)
}

fn fetched_at(dir: &Path) -> Option<u64> {
    std::fs::read_to_string(dir.join(FETCHED))
        .ok()?
        .trim()
        .parse()
        .ok()
}

#[derive(Debug, Deserialize)]
pub struct DocText {
    pub project: Option<String>,
    pub name: String,
    pub title: String,
    pub revision: String,
    pub text: String,
}

#[derive(Debug, Deserialize)]
pub struct DocWritten {
    pub revision: String,
    pub created: bool,
    pub changed: bool,
}

/// A doc's status and work after `set_doc_state`; empty where it has none.
#[derive(Debug, Deserialize)]
pub struct StateWritten {
    pub status: String,
    pub work: String,
    pub revision: String,
    pub changed: bool,
}

#[derive(Debug, Deserialize)]
pub struct Comments {
    pub threads: Vec<Thread>,
    pub questions: Vec<QuestionAnswer>,
    pub unreadable: Vec<String>,
}

// What to ask approval for: files of a doc, its own text when none is named.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct DocAsk {
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default)]
    pub why: String,
}

// A look for a round, with the approval requests of the doc.
#[derive(Debug, Deserialize)]
pub struct Reviewed {
    #[serde(flatten)]
    pub review: Review,
    // None from a server that has no requests yet.
    #[serde(default)]
    pub requests: Option<Requests>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Requests {
    // Whether the doc's page asks for an approval now.
    pub open: bool,
    // Every request of the doc, the oldest first.
    pub all: Vec<RequestNow>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Review {
    Round {
        round: Box<Round>,
        threads: Vec<Thread>,
        questions: Vec<QuestionAnswer>,
        warnings: Vec<String>,
    },
    Ended {
        status: String,
    },
    Waiting,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_client_file_the_system_refuses_says_how_a_sandboxed_agent_gets_in() {
        let path = Path::new("/home/u/.ag/client.toml");
        for kind in [
            std::io::ErrorKind::PermissionDenied,
            std::io::ErrorKind::ReadOnlyFilesystem,
        ] {
            let e = client_file_error(path, std::io::Error::from(kind));
            let text = e.to_string();
            assert_eq!(e.kind(), crate::ErrorKind::Permission);
            for named in [
                "/home/u/.ag/client.toml",
                URL_ENV,
                TOKEN_ENV,
                MACHINE_ENV,
                HOME_ENV,
                "ag remote agent-token",
                "#sandboxed-agents",
            ] {
                assert!(text.contains(named), "{named} missing from: {text}");
            }
        }
        let other = client_file_error(path, std::io::Error::other("disk on fire")).to_string();
        assert!(!other.contains(URL_ENV), "{other}");
    }

    #[test]
    fn a_proxy_that_gives_up_is_waited_out_and_a_refusal_is_not() {
        let url = "https://ag.example.org";
        for status in [502, 503, 504] {
            let e = answer_error(status, "<html>Bad Gateway</html>", url);
            assert!(e.is_transient(), "{status}");
            assert_eq!(e.kind(), crate::ErrorKind::Other);
            assert_eq!(
                e.to_string(),
                format!("the ag server at {url} answered {status}")
            );
        }
        for status in [400, 401, 403, 404, 409, 413, 500] {
            assert!(!answer_error(status, "", url).is_transient(), "{status}");
        }
        assert!(Error::unreachable("down").is_transient());
        assert!(!Error::new("broken").is_transient());
    }

    #[test]
    fn a_server_with_no_such_route_is_too_old_and_a_doc_that_is_not_there_is_not() {
        let url = "https://ag.example.org";
        let e = too_old(answer_error(404, "", url), "approval requests");
        assert_eq!(
            e.to_string(),
            format!(
                "the ag server at {url} is too old for approval requests: update the server first"
            )
        );
        for (status, text) in [(404, "{\"error\":\"demo has no doc plan\"}"), (502, "")] {
            let said = answer_error(status, text, url).to_string();
            let e = too_old(answer_error(status, text, url), "approval requests");
            assert_eq!(e.to_string(), said);
        }
    }

    #[test]
    fn a_server_that_cannot_take_a_question_back_is_too_old() {
        let url = "https://ag.example.org";
        let answered = |text| {
            let e = answer_error(404, &serde_json::json!({"error": text}).to_string(), url);
            no_such_action(e, "withdraw", url).to_string()
        };
        assert_eq!(
            answered("no approval action withdraw: use approve, always, deny, use"),
            format!(
                "the ag server at {url} is too old for `ag approvals withdraw`: update the server first"
            )
        );
        let missing = "no approval 4 in the project demo";
        assert_eq!(answered(missing), missing);
    }

    #[test]
    fn a_token_goes_only_over_https_or_to_this_machine() {
        assert_eq!(
            check_url("https://ag.example.org/").unwrap(),
            "https://ag.example.org"
        );
        assert!(check_url("http://127.0.0.1:3420").is_ok());
        assert!(check_url("http://localhost:3420").is_ok());
        assert!(check_url("http://ag.example.org").is_err());
        assert!(check_url("https://ag.example.org/?x=1").is_err());
        assert!(check_url("https://me@ag.example.org").is_err());
        assert!(check_url("ag.example.org").is_err());
    }

    #[test]
    fn only_a_persons_token_is_saved() {
        let tmp = tempfile::tempdir().unwrap();
        let token = format!("agp_{}", "a".repeat(64));
        assert!(save_token(tmp.path(), &format!("aga_{}", "a".repeat(64))).is_err());
        save_token(tmp.path(), &token).unwrap();
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(tmp.path().join(TOKEN))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        assert!(forget_tokens(tmp.path()).unwrap());
        assert!(!forget_tokens(tmp.path()).unwrap());
    }
}
