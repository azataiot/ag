// `ag server`: the data folder of an ag server, its people and their tokens.
// These commands work on the folder itself, on the machine that hosts it.

use crate::secrets_cmd::Outcome;
use ag_core::Result;
use ag_core::server::{self, Server};
use clap::Subcommand;
use std::path::PathBuf;

#[derive(Subcommand)]
pub enum ServerAction {
    /// Make the server's data folder: store folders, database and history
    Init,
    /// Serve the data folder: the web view and the API, for people and agents
    Start {
        /// Address to listen on
        #[arg(long, default_value = "127.0.0.1:3420")]
        listen: String,
        /// A host name the server answers, such as ag.example. Repeat for more
        #[arg(long = "allow-host")]
        allow_hosts: Vec<String>,
        /// Optional separate host name for /pages/, so pages run on their own origin
        #[arg(long = "pages-host")]
        pages_host: Option<String>,
    },
    /// Copy a machine's store and its vault's ciphertext into the server
    Import {
        /// The store to copy (default: AG_HOME, else ~/.ag/store, or ~/.a3t where that is missing)
        #[arg(long)]
        from: Option<PathBuf>,
        /// Take the store's version of files that differ on the server
        #[arg(long, conflicts_with = "docs")]
        replace: bool,
        /// Only docs: copy the ones the server lacks and list the ones it has at another revision
        #[arg(long)]
        docs: bool,
        /// The person whose lists of allowed global secrets the store holds (default: the server's only person)
        #[arg(long, conflicts_with = "docs")]
        person: Option<String>,
    },
    /// Make each flat doc that an import brought in a folder
    Fold,
    /// List every doc's type, status, work and disposition, and with --apply bring each into the fixed sets, an old status kept as _status
    Statuses {
        /// Change the docs: stop the server first. Without it, only report
        #[arg(long)]
        apply: bool,
    },
    /// Read every doc again into the search index and the doc list, after files changed by hand
    Reindex,
    /// People who use this server, each with their own tokens
    Person {
        #[command(subcommand)]
        action: PersonAction,
    },
    /// A person's tokens: add one, list them, revoke one
    Token {
        #[command(subcommand)]
        action: TokenAction,
    },
    /// Who may read or write each project: a project that names no one is open to everyone
    Access {
        #[command(subcommand)]
        action: AccessAction,
    },
    /// The admins, who change the settings of the whole server, such as the hub for datasets. Until one is named, the first person is the admin
    Admin {
        #[command(subcommand)]
        action: AdminAction,
    },
    /// A project on this server: stage a new name, see where a rename stands, and rename it with the server stopped
    Project {
        #[command(subcommand)]
        action: ProjectAction,
    },
    /// The agent sessions that have not ended
    Sessions,
    /// The shared browser pool that runs use: its address, with no secret
    Browser {
        #[command(subcommand)]
        action: BrowserAction,
    },
    /// The newest writes, with who made each
    Log {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
}

#[derive(Subcommand)]
pub enum ProjectAction {
    /// Close a new name to the people of a project before its secrets are copied there: copy its grants and approval rules
    Stage { old: String, new: String },
    /// Where each part of a rename is, and what still stops it. Needs no stop of the server
    State { old: String, new: String },
    /// Move a staged project's folder and every row that names it to the new name. It waits until a machine has copied the project's secrets
    Rename { old: String, new: String },
}

#[derive(Subcommand)]
pub enum BrowserAction {
    /// Name the pool's CDP address, such as wss://browsers.example/chromium. Each runner adds its own token
    Set { endpoint: String },
    /// The pool's address, if one is set
    Show,
    /// Forget the pool: runs start with no shared browser
    Unset,
}

#[derive(Subcommand)]
pub enum PersonAction {
    /// Add a person and print their first token, once
    Add {
        name: String,
        /// A note on the token, such as the machine it is for
        #[arg(long, default_value = "")]
        label: String,
    },
    /// List the people of this server
    List,
    /// Remove a person: their tokens and agent sessions stop working
    Remove { name: String },
}

#[derive(Subcommand)]
pub enum AccessAction {
    /// Let a person write in a project, or only read it with --read. The project then closes to anyone not named
    Grant {
        person: String,
        project: String,
        /// Read only
        #[arg(long)]
        read: bool,
    },
    /// Take a person's access to a project away
    Revoke { person: String, project: String },
    /// The grants of every project, or of one
    List { project: Option<String> },
}

#[derive(Subcommand)]
pub enum AdminAction {
    /// Make a person an admin
    Add { name: String },
    /// Make a person no longer an admin
    Remove { name: String },
    /// List the admins
    List,
}

#[derive(Subcommand)]
pub enum TokenAction {
    /// Make another token for a person and print it, once
    Add {
        person: String,
        #[arg(long, default_value = "")]
        label: String,
    },
    /// List every token, without the tokens themselves
    List,
    /// Revoke a token by the number `token list` shows
    Revoke { id: i64 },
}

pub fn run(data: Option<PathBuf>, action: ServerAction) -> Result<Outcome> {
    if matches!(action, ServerAction::Start { .. }) {
        server::malloc::keep_less();
    }
    let server = Server::locate(data.as_deref())?;
    let lines = match action {
        ServerAction::Init => {
            let made = server.init()?;
            let state = if made { "ready" } else { "already set up" };
            vec![
                format!("{}: {state}", server.root().display()),
                "add a person with `ag server person add <name>`".to_string(),
            ]
        }
        ServerAction::Start {
            listen,
            allow_hosts,
            pages_host,
        } => {
            let _lock = server.take_lock()?;
            server::rename::check_settled(&server)?;
            let home = server.home.clone();
            crate::serve::serve(home, &listen, &allow_hosts, pages_host.as_deref(), server)?;
            vec![]
        }
        ServerAction::Import {
            from,
            replace,
            docs,
            person,
        } => {
            let from = match from {
                Some(dir) => ag_core::Home {
                    root: std::path::absolute(dir)?,
                },
                None => ag_core::Home::locate()?,
            };
            if docs {
                import_docs(&server, &from)?
            } else {
                let report =
                    server::import::import(&server, &from, &server::import::Options { replace })?;
                if !report.copied.is_empty() {
                    ag_core::search::rebuild(&server.home)?;
                }
                let mut lines = Vec::new();
                if report.copied.is_empty() {
                    lines.push(format!(
                        "nothing new to copy from {}: {} files already match",
                        from.root.display(),
                        report.same
                    ));
                } else {
                    let counts: Vec<String> = report
                        .copied
                        .iter()
                        .map(|(folder, n)| format!("{n} in {folder}"))
                        .collect();
                    lines.push(format!(
                        "copied from {}: {}",
                        from.root.display(),
                        counts.join(", ")
                    ));
                }
                if !report.skipped.is_empty() {
                    lines.push(format!(
                        "left behind {} links or other entries that are not files: {}",
                        report.skipped.len(),
                        report.skipped.join(", ")
                    ));
                }
                for s in &report.fields {
                    lines.push(format!("field {s}"));
                }
                if report.copied.contains_key("vault") {
                    lines.push(
                        "the vault's ciphertext is kept in the data folder as a backup. The server's secrets come from machines: run `ag migrate --vault --yes` on a machine that holds a key, and it registers itself and seals every version again to the devices of the people who write in each project"
                            .to_string(),
                    );
                }
                if let Some(history) = report.history {
                    lines.push(format!("the store's history is kept at {history}"));
                }
                lines.extend(import_allow_lists(&server, &from, person.as_deref())?);
                lines
            }
        }
        ServerAction::Fold => {
            let lines = server.fold()?;
            ag_core::search::rebuild(&server.home)?;
            lines
        }
        ServerAction::Statuses { apply } => {
            let report = server::statuses::statuses(&server, apply)?;
            if apply && report.commit.is_some() {
                ag_core::search::rebuild(&server.home)?;
            }
            report.lines(apply)
        }
        ServerAction::Reindex => {
            server.open()?;
            let started = std::time::Instant::now();
            let rebuilt = ag_core::search::rebuild(&server.home)?;
            let mut lines: Vec<String> = rebuilt
                .unreadable
                .iter()
                .map(|u| format!("cannot read {u}"))
                .collect();
            lines.push(format!(
                "indexed {} docs in {:.1} s",
                rebuilt.docs,
                started.elapsed().as_secs_f64()
            ));
            let notes = ag_core::notes::index::rebuild(&server.home)?;
            lines.push(format!("indexed {notes} notes"));
            lines
        }
        ServerAction::Project { action } => match action {
            ProjectAction::Stage { old, new } => {
                let staged = server::rename::stage_project(&server, &old, &new)?;
                let rules = if staged.rules {
                    " and its approval rules"
                } else {
                    ""
                };
                vec![
                    format!(
                        "staged {new} for {old}: {} grants{rules} copied, so {new} is closed to the people of {old}",
                        staged.grants
                    ),
                    format!(
                        "{old} now takes no new secret value, only a delete. Copy the secrets of {old} into {new} from a machine once `ag secrets copy-check {old}` in a checkout of {new} says yes, delete them in {old}, then stop the server and run `ag server project rename {old} {new}`"
                    ),
                ]
            }
            ProjectAction::State { old, new } => {
                state_lines(&server::rename::project_state(&server, &old, &new)?)
            }
            ProjectAction::Rename { old, new } => renamed_lines(
                &old,
                &new,
                &server::rename::rename_project(&server, &old, &new)?,
            ),
        },
        ServerAction::Browser { action } => {
            let db = server.open()?;
            match action {
                BrowserAction::Set { endpoint } => {
                    let endpoint = server::db::check_browser_endpoint(&endpoint)?;
                    db.set_setting(server::db::BROWSER, Some(&endpoint))?;
                    vec![format!(
                        "runs use the browser pool at {endpoint}, with each runner's AG_BROWSER_TOKEN"
                    )]
                }
                BrowserAction::Show => match db.setting(server::db::BROWSER)? {
                    Some(endpoint) => vec![endpoint],
                    None => {
                        vec!["no browser pool: set one with `ag server browser set <url>`".into()]
                    }
                },
                BrowserAction::Unset => {
                    db.set_setting(server::db::BROWSER, None)?;
                    vec!["runs start with no shared browser".into()]
                }
            }
        }
        ServerAction::Person { action } => {
            let db = server.open()?;
            match action {
                PersonAction::Add { name, label } => {
                    let person = db.add_person(&name)?;
                    let token = db.add_person_token(&person.name, &label)?;
                    shown_once(&person.name, token)
                }
                PersonAction::List => {
                    let people = db.people()?;
                    if people.is_empty() {
                        vec!["no people yet: add one with `ag server person add <name>`".into()]
                    } else {
                        people
                            .into_iter()
                            .map(|p| format!("{}\tsince {}", p.name, server::utc(p.created_at)))
                            .collect()
                    }
                }
                PersonAction::Remove { name } => {
                    db.remove_person(&name)?;
                    vec![format!(
                        "{name} removed: their tokens and agent sessions no longer work"
                    )]
                }
            }
        }
        ServerAction::Token { action } => {
            let db = server.open()?;
            match action {
                TokenAction::Add { person, label } => {
                    let found = db.person(&person)?;
                    let token = db.add_person_token(&found.name, &label)?;
                    shown_once(&found.name, token)
                }
                TokenAction::List => db
                    .tokens()?
                    .into_iter()
                    .map(|t| {
                        let kind = match &t.session {
                            Some(session) => format!("agent session {session}"),
                            None => "person".to_string(),
                        };
                        let state = if t.revoked {
                            "revoked".to_string()
                        } else {
                            match t.expires_at {
                                Some(at) if at <= server::db::now() => "expired".to_string(),
                                Some(at) => format!("until {}", server::utc(at)),
                                None => "live".to_string(),
                            }
                        };
                        let label = if t.label.is_empty() {
                            String::new()
                        } else {
                            format!("\t{}", t.label)
                        };
                        format!("{}\t{}\t{kind}\t{state}{label}", t.id, t.person)
                    })
                    .collect(),
                TokenAction::Revoke { id } => {
                    db.revoke_token(id)?;
                    vec![format!("token {id} revoked")]
                }
            }
        }
        ServerAction::Access { action } => {
            let db = server.open()?;
            match action {
                AccessAction::Grant {
                    person,
                    project,
                    read,
                } => {
                    let level = if read {
                        server::db::Level::Read
                    } else {
                        server::db::Level::Write
                    };
                    let first = db.grants(Some(&project))?.is_empty();
                    let grant = db.grant(&person, &project, level)?;
                    let mut lines = vec![format!(
                        "{} may {} in {}",
                        grant.person,
                        match grant.level {
                            server::db::Level::Read => "read",
                            server::db::Level::Write => "read and write",
                        },
                        grant.project
                    )];
                    if first {
                        lines.push(format!(
                            "{} is now closed to everyone it does not name",
                            grant.project
                        ));
                    }
                    lines
                }
                AccessAction::Revoke { person, project } => {
                    let open = db.revoke_access(&person, &project)?;
                    let mut lines = vec![format!(
                        "{person} no longer has access of their own to {project}"
                    )];
                    if open {
                        lines.push(format!(
                            "{project} names no one now, so every person may read and write it"
                        ));
                    }
                    lines
                }
                AccessAction::List { project } => {
                    let grants = db.grants(project.as_deref())?;
                    if grants.is_empty() {
                        vec![match project {
                            Some(p) => format!("{p} names no one: every person may read and write it"),
                            None => "no project names anyone: every person may read and write every project".to_string(),
                        }]
                    } else {
                        grants
                            .into_iter()
                            .map(|g| {
                                format!(
                                    "{}\t{}\t{}\tsince {}{}",
                                    g.project,
                                    g.person,
                                    g.level,
                                    server::utc(g.granted_at),
                                    if g.removed { "\tremoved" } else { "" }
                                )
                            })
                            .collect()
                    }
                }
            }
        }
        ServerAction::Admin { action } => {
            let db = server.open()?;
            match action {
                AdminAction::Add { name } => {
                    let changed = db.set_admin(&name, true)?;
                    vec![if changed {
                        format!("{name} is an admin: they change the server's hub settings")
                    } else {
                        format!("{name} is an admin already: nothing changed")
                    }]
                }
                AdminAction::Remove { name } => {
                    let changed = db.set_admin(&name, false)?;
                    let mut lines = vec![if changed {
                        format!("{name} is no longer an admin")
                    } else {
                        format!("{name} is not an admin: nothing changed")
                    }];
                    if db.admins()?.is_empty() {
                        lines.push(
                            "the server has no admin now: name one with `ag server admin add <name>`"
                                .to_string(),
                        );
                    }
                    lines
                }
                AdminAction::List => {
                    let admins = db.admins()?;
                    if admins.is_empty() {
                        vec!["no admins: name one with `ag server admin add <name>`".to_string()]
                    } else {
                        admins.into_iter().map(|p| p.name).collect()
                    }
                }
            }
        }
        ServerAction::Sessions => {
            let sessions = server.open()?.live_sessions()?;
            if sessions.is_empty() {
                vec!["no agent sessions".to_string()]
            } else {
                sessions
                    .into_iter()
                    .map(|s| {
                        let mut line = format!(
                            "{}\t{}, started by {}, on {}\tsince {}\tseen {}",
                            s.id,
                            s.agent,
                            s.person,
                            s.machine,
                            server::utc(s.started_at),
                            server::utc(s.last_seen_at)
                        );
                        for part in [&s.project, &s.branch, &s.worktree].into_iter().flatten() {
                            line.push('\t');
                            line.push_str(part);
                        }
                        line
                    })
                    .collect()
            }
        }
        ServerAction::Log { limit } => server
            .open()?
            .events(limit)?
            .into_iter()
            .map(|e| {
                format!(
                    "{}\t{}\t{} {}",
                    server::utc(e.at),
                    e.actor,
                    e.action,
                    e.target
                )
            })
            .collect(),
    };
    Ok(lines.into())
}

fn renamed_lines(old: &str, new: &str, renamed: &server::rename::Renamed) -> Vec<String> {
    let counts = |list: &[(String, usize)]| {
        list.iter()
            .map(|(column, n)| format!("{column} {n}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let rows: usize = renamed.rows.iter().map(|(_, n)| n).sum();
    let folder = if renamed.folder {
        "its folder and "
    } else {
        ""
    };
    let mut first = format!("renamed project {old} to {new}: {folder}{rows} rows");
    if !renamed.rows.is_empty() {
        first.push_str(&format!(" ({})", counts(&renamed.rows)));
    }
    let mut lines = vec![first];
    if !renamed.mentions.is_empty() {
        lines.push(format!(
            "text that still names {old} inside a longer value, left as it is: {}",
            counts(&renamed.mentions)
        ));
    }
    if renamed.kept_grants > 0 {
        lines.push(format!(
            "{old} keeps its {} grants and its approval rules, so its old secret versions stay closed to the same people",
            renamed.kept_grants
        ));
    }
    lines.push(format!(
        "start the server again, and set [project] name = \"{new}\" in the ag.toml of the project's repo"
    ));
    lines
}

fn state_lines(state: &server::rename::State) -> Vec<String> {
    use server::rename::Phase;
    let (old, new) = (&state.from, &state.to);
    let same = |yes: bool| if yes { "the same" } else { "different" };
    let list = |items: &[String]| {
        if items.is_empty() {
            "none".to_string()
        } else {
            items.join(", ")
        }
    };
    let phase = match &state.pending {
        Some(p) if p.from == *old && p.to == *new => p.phase.word().to_string(),
        Some(p) => format!(
            "not staged (a rename of {} to {} is {})",
            p.from,
            p.to,
            p.phase.word()
        ),
        None => "not staged".to_string(),
    };
    let folder = match (state.folder_at_old, state.folder_at_new) {
        (true, true) => format!("at {old} and at {new}"),
        (true, false) => format!("at {old}"),
        (false, true) => format!("at {new}"),
        (false, false) => "none".to_string(),
    };
    let mut lines = vec![
        format!("rename {old} to {new}: {phase}"),
        format!("folder: {folder}"),
        format!(
            "rows that move: {old} {}, {new} {}",
            state.rows_at_old, state.rows_at_new
        ),
        format!(
            "grants: {old} {}, {new} {}, {}",
            state.grants_old,
            state.grants_new,
            same(state.same_grants)
        ),
        format!("approval rules: {}", same(state.same_rules)),
        format!(
            "devices that secrets are sealed to: {old} {}, {new} {}, {}",
            state.recipients_old.len(),
            state.recipients_new.len(),
            same(state.recipients_old == state.recipients_new)
        ),
        format!("live secrets of {old}: {}", list(&state.live_old)),
        format!("secrets of {new}: {}", list(&state.secrets_new)),
        format!("stale secret versions of {new}: {}", state.stale_new),
        format!(
            "rows of {new} besides grants, rules and agents: {}",
            state.content_new
        ),
    ];
    let ready = |what: &str, problems: Vec<String>| {
        if problems.is_empty() {
            format!("ready to {what}: yes")
        } else {
            format!("ready to {what}: no: {}", problems.join("; "))
        }
    };
    match &state.pending {
        Some(p) if p.phase != Phase::Staged => lines.push(format!(
            "the rename is {}: run `ag server project rename {} {}` to finish it",
            p.phase.word(),
            p.from,
            p.to
        )),
        _ => {
            lines.push(ready("copy", state.copy_problems()));
            lines.push(ready("rename", state.problems()));
        }
    }
    lines
}

// The token goes to standard output alone on its line, so a script can take
// it; the note around it says it is not shown again.
fn shown_once(person: &str, token: String) -> Vec<String> {
    vec![
        format!("token for {person} (shown once, keep it somewhere safe):"),
        token,
    ]
}

// The store's lists of the global secrets each project may use, added to
// the lists of the person whose store it is. A store belongs to one person,
// and global secrets are each person's own, so the lists go to that person
// alone, added to what the server holds already.
fn import_allow_lists(
    server: &server::Server,
    from: &ag_core::Home,
    person: Option<&str>,
) -> ag_core::Result<Vec<String>> {
    let lists = from.all_allowed_globals()?;
    if lists.is_empty() {
        return Ok(Vec::new());
    }
    let db = server.open()?;
    let owner = match person {
        Some(name) => db.person(name)?,
        None => {
            let mut people = db.people()?;
            if people.len() != 1 {
                return Ok(vec![
                    "the store's lists of allowed global secrets were not copied: name the person whose store it is with --person <name>"
                        .to_string(),
                ]);
            }
            people.remove(0)
        }
    };
    let mut added = Vec::new();
    for (project, names) in &lists {
        if db.merge_allowed_globals(&owner, project, names)? {
            added.push(project.as_str());
        }
    }
    Ok(vec![if added.is_empty() {
        format!(
            "the store's lists of allowed global secrets were on the server already, as {}'s",
            owner.name
        )
    } else {
        format!(
            "added the store's lists of allowed global secrets of {} to {}'s lists",
            added.join(", "),
            owner.name
        )
    }])
}

fn import_docs(server: &server::Server, from: &ag_core::Home) -> ag_core::Result<Vec<String>> {
    let report = server::import::import_docs(server, from)?;
    if !report.imported.is_empty() {
        ag_core::search::rebuild(&server.home)?;
    }
    let mut lines = Vec::new();
    let place = from.root.display();
    if report.imported.is_empty() {
        lines.push(format!("no doc to copy from {place}"));
    } else {
        lines.push(format!(
            "copied {} docs from {place}: {}",
            report.imported.len(),
            report.imported.join(", ")
        ));
    }
    if report.same > 0 {
        lines.push(format!(
            "{} docs are already on the server as they are",
            report.same
        ));
    }
    for c in &report.conflicts {
        lines.push(format!(
            "{} is on the server at another revision, so the server's copy stays (store {}, server {})",
            c.doc,
            short(&c.store),
            short(&c.server)
        ));
    }
    if !report.conflicts.is_empty() {
        lines.push(
            "to keep a store's version, read both and write the one you want with `ag docs put --base <server revision>`"
                .to_string(),
        );
    }
    for s in &report.fields {
        lines.push(format!("field {s}"));
    }
    for u in &report.unreadable {
        lines.push(format!("cannot read {u}"));
    }
    if let Some(history) = report.history {
        lines.push(format!("the store's history is kept at {history}"));
    }
    Ok(lines)
}

fn short(revision: &str) -> &str {
    revision.get(..12).unwrap_or(revision)
}
