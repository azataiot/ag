// `ag remote`: point this machine at an ag server, and the doc commands
// that then go to the server instead of the store.

use crate::agents_cmd::MemoryAction;
use crate::docs_cmd::{
    self, CommentAction, DocsAction, ReviewRequest, comment_lines, doc_project, ended_lines, flag,
    read_input, request_lines, round_lines, timed_out_lines, written_line,
};
use ag_core::docs::Field;
use ag_core::remote::{self, Config, Remote, Review};
use ag_core::{Error, Result};
use clap::Subcommand;
use std::io::IsTerminal;
use std::path::Path;
use std::time::{Duration, Instant};

#[derive(Subcommand)]
pub enum RemoteAction {
    /// Use the ag server at this address for docs, comments and review
    Set {
        url: String,
        /// This machine's name in the server's history, such as `dev`
        #[arg(long)]
        machine: Option<String>,
    },
    /// Save your token for the server: paste it when asked, or pipe it in
    Login,
    /// Show the server and who it takes this machine for
    Status,
    /// Forget this machine's tokens for the server
    Logout,
    /// Stop using the server: the commands for shared data then say how to set one
    Unset,
    /// Print a token for an agent that cannot read ~/.ag, such as one in a
    /// sandbox: it goes in the agent's AG_TOKEN and acts as that agent alone
    #[command(after_help = AGENT_TOKEN_HELP)]
    AgentToken {
        /// The agent's name on the server, such as `agy`, `codex` or `claude`
        agent: String,
        /// Tie the agent's session to this project
        #[arg(long)]
        project: Option<String>,
        /// How long the token works: 24h, 3d or 1w, at most 7 days
        #[arg(long = "for", value_name = "TIME", default_value = "24h")]
        lasts: String,
    },
}

// The environment of an agent that may not read ~/.ag, shown by
// `ag remote --help` and `ag remote agent-token --help`.
pub const SANDBOX_HELP: &str = "\
Environment (for a shell or a sandboxed agent that may not read ~/.ag):
  AG_SERVER_URL   the server's address, in place of client.toml
  AG_TOKEN        the token: a person's, or an agent's from `ag remote agent-token`
  AG_MACHINE      this machine's name in the server's history
  AG_CLIENT_HOME  a folder in place of ~/.ag
With AG_SERVER_URL set, a client.toml that cannot be read is passed over.
See docs/server.md#sandboxed-agents.";

const AGENT_TOKEN_HELP: &str = "\
Run it yourself, in your own terminal, and hand the token to the agent in its
environment, never in a file inside the repo:
  AG_SERVER_URL=https://ag.example
  AG_TOKEN=$(ag remote agent-token agy --project myapp --for 3d)
  AG_MACHINE=laptop
The token prints alone on stdout; its session and expiry go to stderr. End
the session early with `ag sessions` and the web view's Sessions page.";

pub fn run(action: RemoteAction) -> Result<Vec<String>> {
    let dir = remote::dir()?;
    match action {
        RemoteAction::Set { url, machine } => {
            let url = remote::check_url(&url)?;
            let machine = match machine {
                Some(machine) => machine,
                None => ag_core::Home::locate()
                    .and_then(|home| Ok(home.settings()?.machine))
                    .map_err(|_| {
                        Error::invalid("name this machine with --machine, such as --machine dev")
                    })?,
            };

            remote::write_config(
                &dir,
                &Config {
                    url: url.clone(),
                    machine: machine.clone(),
                },
            )?;
            Ok(vec![
                format!("this machine ({machine}) now uses the ag server at {url}"),
                "next: run `ag remote login` and paste your token".to_string(),
            ])
        }
        RemoteAction::Login => {
            if remote::read_config(&dir)?.is_none() && std::env::var(remote::URL_ENV).is_err() {
                return Err(Error::new(
                    "no ag server yet: run `ag remote set <url>` first",
                ));
            }
            let token = if std::io::stdin().is_terminal() {
                rpassword::prompt_password("token: ")?
            } else {
                let mut line = String::new();
                std::io::stdin().read_line(&mut line)?;
                line
            };
            remote::save_token(&dir, &token)?;
            let remote = configured()?;
            match remote.whoami() {
                Ok(me) => Ok(vec![format!(
                    "signed in to {} as {}",
                    remote.url, me.person
                )]),
                Err(e) => {
                    remote::forget_tokens(&dir)?;
                    Err(Error::new(format!("the token was not saved: {e}")))
                }
            }
        }
        RemoteAction::Status => {
            // The server may come from AG_SERVER_URL alone, as in a sandbox
            // that keeps the shell out of client.toml.
            let Some(remote) = Remote::configured()? else {
                return Ok(vec![
                    "no ag server: the doc commands use the store".to_string(),
                ]);
            };
            let me = remote.whoami()?;
            Ok(vec![
                format!("server: {}", remote.url),
                format!("machine: {}", remote.machine),
                format!("you: {}", me.person),
                format!("this shell writes as: {}", me.actor),
            ])
        }
        RemoteAction::Logout => Ok(vec![if remote::forget_tokens(&dir)? {
            "forgot this machine's tokens for the ag server".to_string()
        } else {
            "this machine had no token for the ag server".to_string()
        }]),
        RemoteAction::AgentToken {
            agent,
            project,
            lasts,
        } => {
            let ttl = ag_core::secrets::expiry::parse_in(&lasts, 0)?;
            let remote = configured()?;
            let given = remote.agent_token(&agent, project.as_deref(), ttl)?;
            eprintln!(
                "agent session {} for {agent} on {}, until {}: put the token in the agent's AG_TOKEN",
                given.session,
                remote.machine,
                crate::hub_cmd::utc(given.expires_at)
            );
            Ok(vec![given.token])
        }
        RemoteAction::Unset => {
            remote::forget_tokens(&dir)?;
            Ok(vec![if remote::remove_config(&dir)? {
                "this machine no longer uses an ag server".to_string()
            } else {
                "this machine had no ag server".to_string()
            }])
        }
    }
}

fn configured() -> Result<Remote> {
    Remote::configured()?.ok_or_else(|| Error::new("no ag server is configured"))
}

// The ag server, for a command that has no work without one. `what` says
// what lives there, as "secrets live".
pub fn require(what: &str) -> Result<Remote> {
    Remote::configured()?.ok_or_else(|| {
        Error::invalid(format!(
            "{what} on an ag server: set one with `ag remote set <url>`, or run `ag server init` on this machine"
        ))
    })
}

// The session-start hook of an agent: tell the server this session began,
// so its writes carry the agent's own token from the first one.
pub fn register(remote: &Remote) -> Vec<String> {
    match remote.register_session() {
        Ok(Some(_)) | Ok(None) => Vec::new(),
        Err(e) => vec![format!(
            "ag: cannot start this session on {}: {e}",
            remote.url
        )],
    }
}

// The hooks say where the session works when it starts and each time the
// agent stops, so the server knows the branch it is on now.
pub fn place(remote: &Remote, dir: &Path) -> Vec<String> {
    match remote.place(&ag_core::remote::place_of(dir)) {
        Ok(_) => Vec::new(),
        Err(e) => vec![format!(
            "ag: cannot tell {} where this session works: {e}",
            remote.url
        )],
    }
}

#[derive(Subcommand)]
pub enum SessionsAction {
    /// The sessions that work now, and where (the default)
    List,
    /// End an agent session, which frees the mail names it holds
    ///
    /// Run it in your own terminal, outside any agent's session, to end a
    /// session of yours that stopped without ending, such as one that held
    /// its name when the agent restarted: the agent's next session then takes
    /// the name with `ag mail name <name>`. An agent ends only its own
    /// session, with no id. The session's page in the web console can
    /// end it too.
    End {
        /// The session, as `ag sessions` lists it, such as s-622e4ab4160a6ae8
        session: Option<String>,
    },
}

// `ag sessions`: who works now, and where. Only a server knows.
pub fn sessions(action: Option<SessionsAction>) -> Result<Vec<String>> {
    let Some(remote) = Remote::configured()? else {
        return Err(Error::invalid(
            "only an ag server knows the agent sessions: set one with `ag remote set <url>`",
        ));
    };
    if let Some(SessionsAction::End { session }) = action {
        let ended = remote.end_session(session.as_deref())?;
        return Ok(vec![format!(
            "ended {} ({}): its names are free for the next session",
            ended.id, ended.actor
        )]);
    }
    let sessions = remote.sessions()?;
    if sessions.is_empty() {
        return Ok(vec!["no agent sessions".to_string()]);
    }
    Ok(sessions.iter().map(session_line).collect())
}

pub(crate) fn session_line(s: &ag_core::remote::SessionInfo) -> String {
    let dash = |v: &Option<String>| v.clone().unwrap_or_else(|| "-".to_string());
    let branch = match (&s.branch, &s.head) {
        (Some(branch), Some(head)) => format!("{branch}@{}", short(head)),
        (None, Some(head)) => short(head).to_string(),
        (Some(branch), None) => branch.clone(),
        (None, None) => "-".to_string(),
    };
    format!(
        "{}\t{}\t{}\t{}\t{}\tseen {}",
        s.id,
        s.actor,
        dash(&s.project),
        branch,
        dash(&s.worktree),
        ag_core::server::utc(s.last_seen_at)
    )
}

fn short(head: &str) -> &str {
    head.get(..7).unwrap_or(head)
}

pub fn review(remote: &Remote, cwd: &Path, req: ReviewRequest) -> Result<Vec<String>> {
    let project = doc_project(cwd, req.user, req.project.as_deref())?;
    let flag = flag(req.user, req.project.as_deref());
    let (doc, round) = match req.round {
        Some(round) => {
            let (doc, round) = docs_cmd::doc_and_round(req.doc, round)?;
            (doc, Some(round))
        }
        None => (req.doc, None),
    };
    let missing = |e| not_on_server(e, remote, cwd, project.as_deref(), &doc, &flag);
    if req.done {
        // Neither text names the open round: that would invite closing it
        // unread.
        let read = format!(
            "Run `ag review{flag} {doc}`: it prints the open round and the command that closes it."
        );
        let round = match round {
            Some(round) => round,
            None => remote
                .read_round(project.as_deref(), &doc)?
                .ok_or_else(|| {
                    Error::invalid(format!(
                        "no round of {doc} is kept as read by this session, so `--done` without an id closes nothing. {read}"
                    ))
                })?,
        };
        let round = remote
            .review_done(project.as_deref(), &doc, &round)
            .map_err(|e| match e.kind() {
                ag_core::ErrorKind::Conflict => Error::conflict(format!("{e}. {read}")),
                _ => missing(e),
            })?;
        return Ok(vec![format!("answered round {round}")]);
    }
    record_handoff(
        remote,
        cwd,
        project.as_deref(),
        &doc,
        req.project.as_deref(),
    );
    let start = Instant::now();
    let timeout = Duration::from_secs(req.timeout);
    let poll = Duration::from_secs(req.poll.max(1));
    // The first look comes before the timeout is read, so a wait of 0 still
    // says whether the doc is there and what state it is in.
    let mut told = false;
    loop {
        let left = timeout.saturating_sub(start.elapsed());
        // The server holds each look open for a while, so a wait costs one
        // request every LONG_POLL seconds rather than one a poll; a look
        // ends before a proxy in front of the server would give up on it.
        let window = Duration::from_secs(ag_core::remote::LONG_POLL);
        let mut requests = None;
        let looked = remote
            .review(project.as_deref(), &doc, left.min(window))
            .map(|looked| {
                requests = looked.requests;
                looked.review
            });
        let with_requests = |mut lines: Vec<String>| {
            lines.extend(request_lines(requests.as_ref()));
            if requests.as_ref().is_some_and(|r| !r.open) {
                lines.push(docs_cmd::no_request_line(&flag, &doc));
            }
            Ok(lines)
        };
        match looked {
            Ok(Review::Round {
                round,
                threads,
                questions,
                warnings,
            }) => {
                for warning in &warnings {
                    eprintln!("ag: cannot read {warning}");
                }
                if let Err(e) = remote.keep_read_round(project.as_deref(), &doc, &round.id) {
                    eprintln!("ag: cannot keep which round you read, so give `--done` its id: {e}");
                }
                return with_requests(round_lines(&flag, &doc, &round, &threads, &questions));
            }
            Ok(Review::Ended { status }) => {
                // Nobody waits on it any more, so it needs no question.
                let mut lines = ended_lines(&doc, &status);
                lines.extend(request_lines(requests.as_ref()));
                return Ok(lines);
            }
            Ok(Review::Waiting) => {
                if !told && requests.as_ref().is_some_and(|r| !r.open) {
                    eprintln!("ag: {}", docs_cmd::no_request_line(&flag, &doc));
                    told = true;
                }
            }
            // A server that is down for a moment is waited out, as a
            // failed sync is.
            Err(e) if e.kind() == ag_core::ErrorKind::Other => {
                eprintln!("ag: the wait could not reach the server: {e}");
                std::thread::sleep(poll.min(timeout.saturating_sub(start.elapsed())));
            }
            Err(e) => return Err(missing(e)),
        }
        if timeout.saturating_sub(start.elapsed()).is_zero() {
            return with_requests(timed_out_lines(&doc));
        }
    }
}

// A hand-off with no record is a state the web view shows, so a failed
// write never stops the wait, and a doc that is not there yet is left to the
// wait, which says so. With --project the record names that project, and
// the checkout only when the current folder belongs to it.
fn record_handoff(
    remote: &Remote,
    cwd: &Path,
    doc_project: Option<&str>,
    doc: &str,
    named: Option<&str>,
) {
    let here = ag_core::Project::find_optional(cwd).ok().flatten();
    let here_name = here.as_ref().map(|p| p.name.as_str());
    let (project, checkout) = match named {
        None => (here_name, true),
        Some(named) => (Some(named), here_name == Some(named)),
    };
    let handoff = ag_core::provenance::handoff(
        &remote.machine,
        checkout.then_some(cwd),
        project,
        here.as_ref().map(|p| p.root.as_path()),
    );
    match remote.handoff(doc_project, doc, &handoff) {
        Ok(_) => {}
        Err(e) if e.kind() == ag_core::ErrorKind::NotFound => {}
        Err(e) => eprintln!("ag: cannot record the hand-off of {doc}: {e}"),
    }
}

pub fn comments(
    remote: &Remote,
    cwd: &Path,
    doc: &str,
    user: bool,
    project: Option<String>,
    action: Option<CommentAction>,
) -> Result<Vec<String>> {
    let flag = flag(user, project.as_deref());
    let project = doc_project(cwd, user, project.as_deref())?;
    let missing = |e| not_on_server(e, remote, cwd, project.as_deref(), doc, &flag);
    match action {
        None => {
            let found = remote.comments(project.as_deref(), doc).map_err(missing)?;
            for bad in &found.unreadable {
                eprintln!("ag: cannot read {bad}");
            }
            Ok(comment_lines(&found.questions, &found.threads))
        }
        Some(CommentAction::Add { text, quote }) => {
            let id = remote
                .add_comment(project.as_deref(), doc, &quote, &text)
                .map_err(missing)?;
            Ok(vec![format!("added comment {id}")])
        }
        Some(CommentAction::Reply { id, status, text }) => {
            remote
                .reply(project.as_deref(), doc, &id, &status, &text)
                .map_err(missing)?;
            Ok(vec![format!("replied to {id} ({status})")])
        }
    }
}

pub fn search(
    remote: &Remote,
    words: Vec<String>,
    limit: usize,
    kind: Option<String>,
    all: bool,
) -> Result<Vec<String>> {
    let hits = remote.search(&words.join(" "), limit, kind.as_deref(), all)?;
    if hits.is_empty() {
        return Ok(vec!["No matches".to_string()]);
    }
    Ok(hits
        .iter()
        .flat_map(|h| {
            let place = format!("{}/{}", h.project.as_deref().unwrap_or("user"), h.name);
            let tags: String = h.tags.iter().map(|t| format!("  #{t}")).collect();
            [
                format!("{place}  {}{tags}", h.title),
                format!("  {}", h.snippet.replace(['[', ']'], "").replace('\n', " ")),
            ]
        })
        .collect())
}

// `ag docs get`, `ag docs put` and `ag docs attach` against the server. The other docs
// actions work on a store only.
pub fn docs(remote: &Remote, cwd: &Path, action: DocsAction) -> Result<Vec<String>> {
    if let Some(lines) = docs_cmd::legacy(cwd, &action)? {
        return Ok(lines);
    }
    match action {
        DocsAction::Get {
            doc, user, project, ..
        } => {
            let flag = flag(user, project.as_deref());
            let project = doc_project(cwd, user, project.as_deref())?;
            let found = match remote.doc(project.as_deref(), &doc) {
                Ok(found) => {
                    if let Err(e) = remote.mirror_doc(project.as_deref(), &found) {
                        eprintln!("ag: this machine's copy of {doc} was not updated: {e}");
                    }
                    found
                }
                Err(e) if e.is_unreachable() => {
                    let (found, at) = remote
                        .mirrored_doc(project.as_deref(), &doc)
                        .map_err(|m| Error::new(format!("{e}, and {m}")))?;
                    eprintln!("ag: {e}");
                    eprintln!("ag: {}", offline_note(at));
                    found
                }
                Err(e) => {
                    return Err(not_on_server(
                        e,
                        remote,
                        cwd,
                        project.as_deref(),
                        &doc,
                        &flag,
                    ));
                }
            };
            eprintln!("revision: {}", found.revision);
            print!("{}", found.text);
            Ok(Vec::new())
        }
        DocsAction::List { user, project, .. } => {
            let project = doc_project(cwd, user, project.as_deref())?;
            let mut lines = Vec::new();
            let entries = match remote.doc_list(project.as_deref()) {
                Ok(listed) => {
                    if let Err(e) = remote.fetch_docs(project.as_deref()) {
                        lines.push(format!(
                            "ag: this machine's copy of the docs was not updated: {e}"
                        ));
                    }
                    lines.extend(
                        listed
                            .unreadable
                            .iter()
                            .map(|u| format!("the server cannot read {u}")),
                    );
                    listed.docs
                }
                Err(e) if e.is_unreachable() => {
                    let (docs, at) = remote.mirrored_list(project.as_deref())?;
                    lines.push(format!("ag: {e}"));
                    lines.push(format!("ag: {}", offline_note(at)));
                    docs
                }
                Err(e) => return Err(e),
            };
            let mut shown: Vec<String> = entries
                .iter()
                .map(|d| {
                    let tags: String = d.tags.iter().map(|t| format!("  #{t}")).collect();
                    let line = docs_cmd::list_line(&d.name, &d.title, d.status.as_deref());
                    format!("{line}{tags}")
                })
                .collect();
            if shown.is_empty() {
                shown.push("no docs".to_string());
            }
            shown.extend(lines);
            Ok(shown)
        }
        DocsAction::Put {
            doc,
            file,
            user,
            project,
            base,
        } => {
            let project = doc_project(cwd, user, project.as_deref())?;
            let text = read_input(&file)?;
            let put = remote.put_doc(project.as_deref(), &doc, &text, base.as_deref())?;
            Ok(vec![written_line(
                &doc,
                put.created,
                put.changed,
                &put.revision,
            )])
        }
        DocsAction::Attach {
            doc,
            files,
            as_path,
            user,
            project,
        } => {
            let project = doc_project(cwd, user, project.as_deref())?;
            let files = docs_cmd::attach_files(&files, as_path.as_deref())?;
            let written = remote.attach_doc_files(project.as_deref(), &doc, &files)?;
            Ok(docs_cmd::attached_lines(&doc, &written))
        }
        DocsAction::Ask {
            doc,
            files,
            label,
            why,
            user,
            project,
        } => {
            let flag = flag(user, project.as_deref());
            let project = doc_project(cwd, user, project.as_deref())?;
            let ask = ag_core::remote::DocAsk { files, label, why };
            let asked = remote
                .ask_doc_request(project.as_deref(), &doc, &ask)?
                .request;
            let files: Vec<&str> = asked.files.iter().map(|f| f.path.as_str()).collect();
            Ok(vec![
                format!("request {}: {}", asked.id, asked.question()),
                format!("files: {}", files.join(", ")),
                format!("address: {}", remote.doc_url(project.as_deref(), &doc)?),
                format!("next: `ag review{flag} {doc}` waits for the answer."),
            ])
        }
        DocsAction::Status {
            doc,
            status,
            user,
            project,
        } => {
            let project = doc_project(cwd, user, project.as_deref())?;
            let set = remote.set_doc_state(project.as_deref(), &doc, Some(status.trim()), None)?;
            Ok(vec![docs_cmd::state_line(
                &doc,
                Field::Status,
                &set.status,
                set.changed,
            )])
        }
        DocsAction::Work {
            doc,
            work,
            user,
            project,
        } => {
            let project = doc_project(cwd, user, project.as_deref())?;
            let set = remote.set_doc_state(project.as_deref(), &doc, None, Some(work.trim()))?;
            Ok(vec![docs_cmd::state_line(
                &doc,
                Field::Work,
                &set.work,
                set.changed,
            )])
        }
        DocsAction::Tag {
            doc,
            tags,
            user,
            project,
        } => {
            let (tags, project, user) = crate::tags_cmd::split_flags(tags, project, user)?;
            let change = ag_core::tags::Change::parse(&tags)?;
            let project = doc_project(cwd, user, project.as_deref())?;
            let tagged = remote.tag_doc(project.as_deref(), &doc, &change.add, &change.remove)?;
            Ok(vec![crate::tasks_cmd::tags_line(
                &doc,
                &tagged.tags,
                tagged.changed,
            )])
        }
        DocsAction::Check {
            path: Some(path), ..
        } => docs_cmd::check_path(cwd, &path),
        DocsAction::Check {
            doc, user, project, ..
        } => {
            let doc = doc.unwrap_or_default();
            let flag = flag(user, project.as_deref());
            let project = doc_project(cwd, user, project.as_deref())?;
            let found = remote
                .doc(project.as_deref(), &doc)
                .map_err(|e| not_on_server(e, remote, cwd, project.as_deref(), &doc, &flag))?;
            docs_cmd::checked(&doc, &found.text)
        }
        DocsAction::Fold => Err(Error::invalid(
            "this machine uses an ag server, which folds its own docs: run `ag server fold` where the server runs",
        )),
    }
}

// The address of a doc's page on the server: the one to hand a person, since
// a review there reaches `ag review` at once. The doc must be on the server.
pub fn url(
    remote: &Remote,
    cwd: &Path,
    doc: &str,
    user: bool,
    project: Option<String>,
) -> Result<Vec<String>> {
    let flag = flag(user, project.as_deref());
    let project = doc_project(cwd, user, project.as_deref())?;
    remote
        .doc(project.as_deref(), doc)
        .map_err(|e| not_on_server(e, remote, cwd, project.as_deref(), doc, &flag))?;
    Ok(vec![remote.doc_url(project.as_deref(), doc)?])
}

// The brief of a doc or a sheet on the server. The server words it for a
// machine without its files and leaves out the address, which is the one
// this machine reaches the server at; it goes second, as in a store's brief.
pub fn brief(remote: &Remote, address: &str) -> Result<Vec<String>> {
    let route = ag_core::brief::doc_or_sheet(address)?;
    let answer = remote.brief(&route)?;
    for warning in &answer.warnings {
        eprintln!("ag: {}", ag_core::brief::plain(warning));
    }
    let mut lines: Vec<String> = answer
        .lines
        .iter()
        .map(|l| ag_core::brief::plain(l))
        .collect();
    // The stored path, so a doc asked for in another case is named as kept.
    let path = match &answer.path {
        Some(p) if p.starts_with('/') && !p.chars().any(char::is_control) => p.clone(),
        _ => route.path(),
    };
    let at = ag_core::brief::line("address", format!("{}{path}", remote.url));
    lines.insert(lines.len().min(1), at);
    Ok(lines)
}

// What a reader learns from a doc or list that came from this machine's
// copy: that it may be behind, and since when.
fn offline_note(at: Option<u64>) -> String {
    match at {
        Some(at) => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(at);
            let minutes = now.saturating_sub(at) / 60;
            format!(
                "this is this machine's read-only copy, fetched {minutes} minutes ago, so it may be behind the server"
            )
        }
        None => "this is this machine's read-only copy, so it may be behind the server".to_string(),
    }
}

// A doc the server lacks. When an old store of this machine has one of that
// name, the message says so and how to read or copy it: the old copy never
// stands in for the server's.
fn not_on_server(
    e: Error,
    remote: &Remote,
    cwd: &Path,
    project: Option<&str>,
    doc: &str,
    flag: &str,
) -> Error {
    if e.kind() != ag_core::ErrorKind::NotFound || !e.to_string().contains("has no doc") {
        return e;
    }
    // AGENTS.md is the rules, which `ag rules` reads and writes.
    if ag_core::docs::names_rules(doc) {
        let global = project.is_none();
        let named = flag.strip_prefix(" --project ");
        let rules_flag = crate::rules_cmd::flag(global && !flag.is_empty(), named);
        return Error::not_found(format!(
            "{doc} is not a doc: AGENTS.md is {}, which ag keeps apart from the docs. Read them with `ag rules get{rules_flag}`, and write them with `ag rules put{rules_flag} <file> --base <revision>`, or use the read_rules and write_rules tools",
            crate::rules_cmd::label(project)
        ));
    }
    let scope = project.map_or(ag_core::docs::Scope::User, ag_core::docs::Scope::Project);
    let stores = ag_core::legacy::on_this_machine(cwd).unwrap_or_default();
    if let Some((store, found)) = ag_core::legacy::find_anywhere(&stores, scope, doc) {
        return Error::not_found(format!(
            "{e} on the ag server at {}. {doc} is only in the old store at {}, which ag reads but never uses in the server's place: read it with `ag docs get --legacy{flag} {doc}`, or copy it to the server with `ag docs put{flag} {doc} {} --base new`",
            remote.url,
            store.home.root.display(),
            found.path.display()
        ));
    }
    Error::not_found(format!(
        "{e} on the ag server at {}. A doc written as a file under ./.ag is not on the server: create it with `ag docs put{flag} {doc} <file> --base new`, or the write_doc tool",
        remote.url
    ))
}

// `ag memory` on a machine that uses a server: the memory files the server
// holds for the person and for this project.
pub fn memory(remote: &Remote, cwd: &Path, action: MemoryAction) -> Result<Vec<String>> {
    match action {
        MemoryAction::List => {
            let here = ag_core::Project::find_optional(cwd)?.map(|p| p.name);
            let mut lines = Vec::new();
            for project in std::iter::once(None).chain(here.map(Some)) {
                let found = remote.memory_files(project.as_deref())?;
                let label = project.as_deref().unwrap_or("user");
                let count = found.files.len();
                let plural = if count == 1 { "" } else { "s" };
                lines.push(format!("{label}: {count} file{plural}"));
                lines.extend(found.files.iter().map(|n| format!("  {}", n.path)));
                lines.extend(found.skipped.iter().map(|s| format!("  left out: {s}")));
            }
            Ok(lines)
        }
        MemoryAction::Read {
            path,
            user,
            project,
        } => {
            let project = doc_project(cwd, user, project.as_deref())?;
            let file = remote.memory_file(project.as_deref(), &path)?;
            print!("{}", file.text);
            Ok(Vec::new())
        }
        MemoryAction::Rm {
            path,
            base,
            user,
            project,
        } => {
            let project = doc_project(cwd, user, project.as_deref())?;
            let base = match base {
                Some(base) => base,
                None => remote.memory_file(project.as_deref(), &path)?.revision,
            };
            remote.delete_memory_file(project.as_deref(), &path, &base)?;
            let place = project.as_deref().unwrap_or("your own memory");
            Ok(vec![format!("deleted {path} of {place}")])
        }
        MemoryAction::Show { .. } => Err(Error::invalid(
            "the ag server keeps memory as files, not per agent folder: list them with `ag memory list` and print one with `ag memory read <path>`",
        )),
        MemoryAction::Restore { agent, machine } => Ok(vec![ag_core::memory::served::restore(
            remote,
            ag_core::memory::Agent::parse(&agent)?,
            &machine,
        )?]),
        // The agent's folder links to this machine's cache of the server's
        // memory files, and needs no store.
        MemoryAction::Link {
            agent,
            adopt_link,
            renamed_from,
        } => {
            let agent = ag_core::memory::Agent::parse(&agent)?;
            let home = ag_core::Home::locate()?;
            let project = ag_core::Project::find_optional(cwd)?;
            ag_core::memory::served::link(
                &home,
                remote,
                agent,
                project.as_ref(),
                adopt_link,
                renamed_from.as_deref(),
            )
        }
    }
}
