// `ag approvals`: the questions agents ask people on the ag server. An agent
// asks before a risky step, a merge into a protected branch, or the use of
// guarded secrets; a person approves or denies it here or in the web view;
// the agent waits for the answer and then tries again.

use ag_core::gate::Rules;
use ag_core::remote::Remote;
use ag_core::server::db::ProjectRules;
use ag_core::server::db::{Approval, ApprovalKind, ApprovalState, NewApproval};
use ag_core::{Error, ErrorKind, Result};
use clap::Subcommand;
use std::path::Path;
use std::time::Duration;

use crate::tasks_cmd::here;

#[derive(Subcommand)]
pub enum ApprovalsAction {
    /// The questions still open: of this folder's project, or of every project
    List {
        /// open (pending and approved, the default), pending, approved,
        /// denied, used, expired or all
        #[arg(long, default_value = "open")]
        state: String,
        #[arg(long)]
        project: Option<String>,
        /// Every project, even inside one
        #[arg(long, conflicts_with = "project")]
        everywhere: bool,
    },
    /// One question and its answer
    Show {
        id: i64,
        #[arg(long)]
        project: Option<String>,
    },
    /// Wait for a person to answer a question; fails if they deny it
    Wait {
        id: i64,
        /// Seconds to wait at most
        #[arg(long, default_value_t = 600)]
        timeout: u64,
        #[arg(long)]
        project: Option<String>,
    },
    /// Say yes to a question (people only, not agents)
    Approve {
        id: i64,
        #[arg(long)]
        note: Option<String>,
        /// For a question to open a room: also let the agent open rooms on
        /// its own from now on, as `ag mail allow-rooms` does
        #[arg(long)]
        always: bool,
        #[arg(long)]
        project: Option<String>,
    },
    /// Say no to a question (people only, not agents)
    Deny {
        id: i64,
        #[arg(long)]
        note: Option<String>,
        #[arg(long)]
        project: Option<String>,
    },
    /// Take back a question about a doc that no longer applies
    Withdraw {
        id: i64,
        #[arg(long)]
        project: Option<String>,
    },
    /// The approval rules of this folder's project: what makes its agents
    /// wait for a yes. They live on the server; only a person changes them
    Rules {
        #[command(subcommand)]
        action: Option<RulesAction>,
        #[arg(long, global = true)]
        project: Option<String>,
    },
    /// Ask a person for a yes, from an agent's session
    Ask {
        /// What to do, exactly: the command, or the secrets layer
        subject: String,
        /// secret, merge, step or skill
        #[arg(long, default_value = "step")]
        kind: String,
        /// Why, for the person who decides
        #[arg(long, default_value = "")]
        details: String,
        /// Wait this many seconds for the answer
        #[arg(long)]
        wait: Option<u64>,
        #[arg(long)]
        project: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum RulesAction {
    /// The rules on the server, and what the project file adds (the default)
    Show,
    /// Protect more: a branch, a command pattern or a secrets layer (people only)
    Add {
        #[command(flatten)]
        entries: RuleEntries,
    },
    /// Protect less (people only)
    Remove {
        #[command(flatten)]
        entries: RuleEntries,
    },
    /// Copy the rules in this project's ag.toml to the server, where an agent
    /// cannot remove them (people only)
    Import,
}

#[derive(clap::Args)]
pub struct RuleEntries {
    /// A branch, or a glob like release/*: a push or merge into it waits
    #[arg(long = "branch")]
    branches: Vec<String>,
    /// A command pattern, like "terraform apply*": running it waits
    #[arg(long = "command")]
    commands: Vec<String>,
    /// A secrets layer (an --env of `ag secrets run`): an agent's use waits
    #[arg(long = "secret")]
    secrets: Vec<String>,
    /// Green merges: an agent's `gh pr merge` needs no yes once every check
    /// on the pull request's head commit has passed and someone other than
    /// its author approved that commit in a review
    #[arg(long)]
    green_merges: bool,
}

impl RuleEntries {
    fn rules(self) -> Result<Rules> {
        let rules = Rules {
            branches: self.branches,
            commands: self.commands,
            secrets: self.secrets,
            green_merges: self.green_merges,
        }
        .dedup();
        if rules.is_empty() {
            return Err(Error::invalid(
                "name at least one --branch, --command, --secret or --green-merges",
            ));
        }
        Ok(rules)
    }
}

fn server() -> Result<Remote> {
    Remote::configured()?.ok_or_else(|| {
        Error::invalid("approvals live on an ag server: set one with `ag remote set <url>`")
    })
}

// The project of a question: the one named, else the one the server knows
// it by, so a question is reached by its number from anywhere. It is empty
// for a question about a doc in the user scope.
fn project_of(remote: &Remote, id: i64, named: Option<String>) -> Result<String> {
    if let Some(project) = named {
        return Ok(project);
    }
    match remote.approval_by_number(id) {
        Ok(approval) => return Ok(approval.project),
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        Err(_) => {}
    }
    // An older server finds a question only by a list.
    remote
        .approvals(None, "all")?
        .into_iter()
        .find(|a| a.id == id)
        .map(|a| a.project)
        .ok_or_else(|| Error::not_found(format!("no approval {id} that you can read")))
}

// A doc is answered where its text shows, and this shell does not show it.
fn check_not_doc(remote: &Remote, project: &str, id: i64) -> Result<()> {
    if remote.approval(project, id, 0)?.kind != ApprovalKind::Doc {
        return Ok(());
    }
    let request = remote.doc_request(project, id)?.request;
    Err(Error::invalid(format!(
        "approval {id} asks about a doc: read it and answer on its page, {}{}",
        remote.url,
        request.page()
    )))
}

// The files that a question about a doc names, and whether its yes counts
// for them as they are now.
fn request_lines(remote: &Remote, project: &str, id: i64) -> Result<Vec<String>> {
    let now = remote.doc_request(project, id)?;
    let files: Vec<&str> = now.request.files.iter().map(|f| f.path.as_str()).collect();
    let mut lines = vec![
        String::new(),
        now.request.question(),
        format!("files: {}", files.join(", ")),
        format!("address: {}{}", remote.url, now.request.page()),
        format!("holds: {}", if now.holds { "yes" } else { "no" }),
    ];
    if !now.holds {
        lines.extend(now.gaps.iter().map(|g| format!("  {g}")));
    }
    if let Some(why) = &now.request.closed {
        lines.push(format!("closed: {why}"));
    }
    Ok(lines)
}

// An agent never decides. The server refuses an agent session's token; this
// also stops an agent's shell that would fall back to its person's token.
fn check_person(remote: &Remote) -> Result<()> {
    only_people(remote, "approves")
}

fn only_people(remote: &Remote, does: &str) -> Result<()> {
    let agent_vars = ag_core::agent::present(|name| std::env::var(name).ok());
    if remote.has_session_token() || !agent_vars.is_empty() {
        return Err(Error::permission(format!(
            "an agent never {does}: a person does, in the web view or in their own terminal"
        )));
    }
    Ok(())
}

pub fn run(cwd: &Path, action: ApprovalsAction) -> Result<Vec<String>> {
    let remote = server()?;
    let lines = match action {
        ApprovalsAction::List {
            state,
            project,
            everywhere,
        } => {
            let project = if everywhere {
                None
            } else {
                project.or_else(|| here(cwd))
            };
            let found = remote.approvals(project.as_deref(), &state)?;
            if found.is_empty() {
                vec!["no approvals".to_string()]
            } else {
                found.iter().map(line).collect()
            }
        }
        ApprovalsAction::Show { id, project } => {
            let project = project_of(&remote, id, project)?;
            let approval = remote.approval(&project, id, 0)?;
            let mut lines = shown(&approval);
            if approval.kind == ApprovalKind::Doc {
                lines.extend(request_lines(&remote, &project, id)?);
            }
            if approval.kind == ApprovalKind::Note {
                // The proposed text, as a word diff against the note now.
                if let Ok(view) = remote.note_proposal_of(id) {
                    lines.push(String::new());
                    lines.extend(crate::note_cmd::proposal_lines(&view));
                }
            }
            lines
        }
        ApprovalsAction::Wait {
            id,
            timeout,
            project,
        } => {
            let project = project_of(&remote, id, project)?;
            answered(wait(&remote, &project, id, timeout)?)?
        }
        ApprovalsAction::Approve {
            id,
            note,
            always,
            project,
        } => {
            check_person(&remote)?;
            let project = project_of(&remote, id, project)?;
            check_not_doc(&remote, &project, id)?;
            let action = if always { "always" } else { "approve" };
            vec![line(&remote.approval_action(
                &project,
                id,
                action,
                note.as_deref(),
            )?)]
        }
        ApprovalsAction::Deny { id, note, project } => {
            check_person(&remote)?;
            let project = project_of(&remote, id, project)?;
            check_not_doc(&remote, &project, id)?;
            vec![line(&remote.approval_action(
                &project,
                id,
                "deny",
                note.as_deref(),
            )?)]
        }
        ApprovalsAction::Withdraw { id, project } => {
            let project = project_of(&remote, id, project)?;
            vec![line(
                &remote.approval_action(&project, id, "withdraw", None)?,
            )]
        }
        ApprovalsAction::Rules { action, project } => {
            rules_cmd(&remote, cwd, action.unwrap_or(RulesAction::Show), project)?
        }
        ApprovalsAction::Ask {
            subject,
            kind,
            details,
            wait: wait_for,
            project,
        } => {
            let project = project.or_else(|| here(cwd)).ok_or_else(|| {
                Error::invalid("name the project with --project, or run this in a project")
            })?;
            let asked = remote.ask_approval(
                &project,
                &NewApproval {
                    kind: Some(ApprovalKind::parse(&kind)?),
                    subject,
                    details,
                    ..Default::default()
                },
            )?;
            match wait_for {
                Some(timeout) if asked.state == ApprovalState::Pending => {
                    answered(wait(&remote, &project, asked.id, timeout)?)?
                }
                _ => vec![
                    line(&asked),
                    format!(
                        "a person answers it in the web view; `ag approvals wait {}` waits for them",
                        asked.id
                    ),
                ],
            }
        }
    };
    Ok(lines)
}

fn rules_cmd(
    remote: &Remote,
    cwd: &Path,
    action: RulesAction,
    named: Option<String>,
) -> Result<Vec<String>> {
    let file = ag_core::Project::find_optional(cwd)?;
    let project = named
        .or_else(|| file.as_ref().map(|p| p.name.clone()))
        .ok_or_else(|| {
            Error::invalid("name the project with --project, or run this in a project")
        })?;
    // The project file counts only when it is this project's.
    let local = file
        .filter(|f| f.name == project)
        .map(|f| Rules::from_table(&f.table))
        .unwrap_or_default();
    let now = remote.approval_rules(&project)?;
    let changed = match action {
        RulesAction::Show => return Ok(rules_lines(&now, &local)),
        RulesAction::Add { entries } => {
            only_people(remote, "changes approval rules")?;
            now.rules.union(&entries.rules()?)
        }
        RulesAction::Remove { entries } => {
            only_people(remote, "changes approval rules")?;
            let gone = entries.rules()?;
            let missing = gone.without(&now.rules);
            if !missing.is_empty() {
                return Err(Error::not_found(format!(
                    "the server's rules of {project} do not hold {}",
                    listed(&missing)
                )));
            }
            now.rules.without(&gone)
        }
        RulesAction::Import => {
            only_people(remote, "changes approval rules")?;
            if local.is_empty() {
                return Err(Error::invalid(format!(
                    "the project file of {project} lists no approval rules to import"
                )));
            }
            now.rules.union(&local)
        }
    };
    if changed == now.rules {
        let mut lines = vec!["nothing changed".to_string()];
        lines.extend(rules_lines(&now, &local));
        return Ok(lines);
    }
    let set = remote.put_approval_rules(&project, &changed)?;
    let mut lines = vec![format!(
        "the approval rules of {project} are set on the server"
    )];
    lines.extend(rules_lines(&set, &local));
    Ok(lines)
}

// "branches main, release/*; secrets production"
fn listed(rules: &Rules) -> String {
    let mut out: Vec<String> = [
        ("branches", &rules.branches),
        ("commands", &rules.commands),
        ("secrets", &rules.secrets),
    ]
    .iter()
    .filter(|(_, items)| !items.is_empty())
    .map(|(what, items)| format!("{what} {}", items.join(", ")))
    .collect();
    if rules.green_merges {
        out.push("green merges".to_string());
    }
    out.join("; ")
}

const GREEN_MERGES: &str = "  green merges: an agent merges a pull request with `gh pr merge` and no yes once every check on its head commit passed and someone other than its author approved that commit";

fn rules_lines(on_server: &ProjectRules, local: &Rules) -> Vec<String> {
    let mut lines = Vec::new();
    if on_server.rules.is_empty() {
        lines.push(format!(
            "{}: no approval rules on the server",
            on_server.project
        ));
    } else {
        let by = match (&on_server.changed_by, on_server.changed_at) {
            (Some(who), Some(at)) => format!(", set by {who} at {}", ag_core::server::utc(at)),
            _ => String::new(),
        };
        lines.push(format!(
            "{}: approval rules on the server{by}",
            on_server.project
        ));
        for (what, items) in [
            ("branches", &on_server.rules.branches),
            ("commands", &on_server.rules.commands),
            ("secrets", &on_server.rules.secrets),
        ] {
            if !items.is_empty() {
                lines.push(format!("  {what}: {}", items.join(", ")));
            }
        }
        if on_server.rules.green_merges {
            lines.push(GREEN_MERGES.to_string());
        }
    }
    let extra = local.without(&on_server.rules);
    if !extra.is_empty() {
        lines.push(format!(
            "ag.toml adds {}. An agent can edit that file: `ag approvals rules import` keeps them on the server",
            listed(&extra)
        ));
    }
    lines
}

// Reads a question until it is no longer pending or `timeout` runs out.
fn wait(remote: &Remote, project: &str, id: i64, timeout: u64) -> Result<Approval> {
    let mut pending = None;
    let answered = crate::long_poll::wait_for(Duration::from_secs(timeout), |window| {
        let approval = remote.approval(project, id, window)?;
        if approval.state != ApprovalState::Pending {
            return Ok(Some(approval));
        }
        pending = Some(approval);
        Ok(None)
    })?;
    // With no answer, the last look says the question still waits.
    answered
        .or(pending)
        .ok_or_else(|| Error::new(format!("approval {id} was never read")))
}

// The answer as lines, or an error when it is not a yes, so a script that
// waits stops there.
fn answered(approval: Approval) -> Result<Vec<String>> {
    let note = approval
        .note
        .as_deref()
        .map(|n| format!(": {n}"))
        .unwrap_or_default();
    let who = approval.decided_by.clone().unwrap_or_default();
    match approval.state {
        ApprovalState::Approved | ApprovalState::Used => Ok(vec![format!(
            "approval {} approved by {who}{note}",
            approval.id
        )]),
        ApprovalState::Denied => Err(Error::conflict(format!(
            "approval {} denied by {who}{note}",
            approval.id
        ))),
        ApprovalState::Expired => Err(Error::conflict(format!(
            "approval {} expired with no answer",
            approval.id
        ))),
        ApprovalState::Pending => Err(Error::conflict(format!(
            "approval {} still waits for a person",
            approval.id
        ))),
    }
}

fn shown(approval: &Approval) -> Vec<String> {
    let mut lines = vec![line(approval)];
    lines.push(format!("asked by {}", approval.asked_by));
    let asked = ag_core::server::utc(approval.created_at);
    // A question that waits with no time limit has no date to give.
    lines.push(match (approval.expires_at, approval.state) {
        (i64::MAX, _) => format!("asked at {asked}"),
        (at, ApprovalState::Pending) => {
            format!("asked at {asked}, lapses at {}", ag_core::server::utc(at))
        }
        (at, _) => format!("asked at {asked}, good until {}", ag_core::server::utc(at)),
    });
    if approval.subject.contains('\n') {
        lines.push(String::new());
        lines.extend(approval.subject.lines().map(str::to_string));
    }
    if !approval.details.is_empty() {
        lines.push(String::new());
        lines.extend(approval.details.lines().map(str::to_string));
    }
    if let (Some(who), Some(at)) = (&approval.decided_by, approval.decided_at) {
        let note = approval
            .note
            .as_deref()
            .map(|n| format!(": {n}"))
            .unwrap_or_default();
        lines.push(String::new());
        lines.push(format!(
            "{} by {who} at {}{note}",
            if approval.state == ApprovalState::Denied {
                "denied"
            } else {
                "approved"
            },
            ag_core::server::utc(at)
        ));
    }
    lines
}

// "4  pending  demo  merge  run git push origin main  claude, started by Ana, on dev"
fn line(approval: &Approval) -> String {
    format!(
        "{}\t{}\t{}\t{}\t{}\t{}",
        approval.id,
        approval.state.as_str(),
        if approval.project.is_empty() {
            "your docs"
        } else {
            &approval.project
        },
        approval.kind.as_str(),
        approval.what(),
        approval.asked_by
    )
}

// The guard hook's part in approvals. For an agent's shell command in a
// project whose approval rules (the server's, and any its ag.toml adds)
// protect something, a push or merge into a protected branch, or a listed
// command, asks the server for a yes and spends it at once when a person
// already gave one. The command is refused until then, and when the server
// cannot be asked. Returns why it is refused.
pub fn gate(input: &str, process_cwd: &Path) -> Option<String> {
    let event: serde_json::Value = serde_json::from_str(input).ok()?;
    let command = command_of(&event)?;
    if ag_core::agent::present(|name| std::env::var(name).ok()).is_empty() {
        return None;
    }
    if ag_core::gate::answers_approval(command) {
        return Some(
            "ag guard: an agent may not answer an approval. A person answers it in the web view, or with `ag approvals approve` in their own shell."
                .to_string(),
        );
    }
    if ag_core::gate::changes_rules(command) {
        return Some(
            "ag guard: an agent may not change approval rules. A person changes them in the web view, or with `ag approvals rules` in their own shell."
                .to_string(),
        );
    }
    let cwd = event
        .get("cwd")
        .and_then(|c| c.as_str())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| process_cwd.to_path_buf());
    let project = ag_core::Project::find_optional(&cwd).ok().flatten()?;
    // The server's rules, with what the project file adds: a file can
    // protect more, never less.
    let local = ag_core::gate::Rules::from_table(&project.table);
    let remote = Remote::configured().map(|r| r.map(Remote::quick));
    let (rules, unread) = match &remote {
        Ok(Some(remote)) => {
            let found = remote.guard_rules(&project.name);
            (local.union(&found.rules), found.unread)
        }
        _ => (local, None),
    };
    let current = ag_core::git::branch(&cwd).ok();
    let kind = ag_core::gate::needs_yes(command, current.as_deref(), &rules)?;
    let what = match kind {
        ApprovalKind::Merge => "merge",
        _ => "step",
    };
    // Under green merges, a person already said yes to merging a pull
    // request whose checks and review passed. When the server could not be
    // read, the copy kept from an earlier read does not loosen anything.
    let mut not_green = None;
    if matches!(kind, ApprovalKind::Merge)
        && rules.green_merges
        && unread.is_none()
        && let Some(merge) = ag_core::gate::gh_merge(command)
    {
        match green_merge(&cwd, &merge) {
            Green::Go => return None,
            Green::Refuse(why) => return Some(why),
            Green::Ask(why) => not_green = Some(why),
        }
    }
    let asked = |why: String| match &not_green {
        Some(note) => Some(format!("{why} Green merges do not cover it yet: {note}.")),
        None => Some(why),
    };
    if let Some(why) = unread {
        return Some(format!(
            "ag guard: this {what} may need a person's yes, and the ag server could not be read: {why}"
        ));
    }
    let remote = match remote {
        Ok(Some(remote)) => remote,
        Ok(None) => {
            return Some(format!(
                "ag guard: this {what} needs a person's yes on an ag server, and none is set. Set one with `ag remote set <url>`."
            ));
        }
        Err(e) => {
            return Some(format!(
                "ag guard: this {what} needs a person's yes, and the ag server could not be read: {e}"
            ));
        }
    };
    let ask = NewApproval {
        kind: Some(kind),
        subject: clip(command.trim(), 2000),
        details: format!("Asked by the guard hook in {}.", cwd.display()),
        ttl: None,
        consume: true,
    };
    spend_yes(&remote, &project.name, &ask, "ag guard", what).and_then(asked)
}

enum Green {
    // Every check passed and a review approved the commit the command pins.
    Go,
    // Green, but the command must pin the commit that was checked.
    Refuse(String),
    // Not green yet: a person is asked as before, and told why.
    Ask(String),
}

// Reads the pull request with gh, as the agent's own shell would, and says
// whether this merge needs no yes. The merge has to pin the head commit
// that was checked with --match-head-commit, so a push after the check
// makes GitHub refuse the merge rather than merge commits no one checked.
fn green_merge(cwd: &Path, merge: &ag_core::gate::GhMerge) -> Green {
    let mut gh = std::process::Command::new("gh");
    gh.current_dir(cwd).args(["pr", "view"]);
    if let Some(select) = &merge.select {
        gh.arg(select);
    }
    if let Some(repo) = &merge.repo {
        gh.args(["--repo", repo]);
    }
    gh.args([
        "--json",
        "number,state,isDraft,headRefOid,author,reviews,statusCheckRollup",
    ]);
    let view = match gh.stdin(std::process::Stdio::null()).output() {
        Ok(out) if out.status.success() => {
            serde_json::from_slice::<serde_json::Value>(&out.stdout).ok()
        }
        _ => None,
    };
    let Some(view) = view else {
        return Green::Ask("gh could not read the pull request".to_string());
    };
    if let Some(why) = ag_core::gate::not_green(&view) {
        return Green::Ask(why);
    }
    let head = view
        .get("headRefOid")
        .and_then(|h| h.as_str())
        .unwrap_or_default();
    let number = view.get("number").and_then(|n| n.as_i64()).unwrap_or(0);
    match &merge.head {
        Some(pinned) if pinned == head => Green::Go,
        Some(pinned) => Green::Refuse(format!(
            "ag guard: pull request {number} moved: its head is {head}, not {pinned}. Check it again before you merge."
        )),
        None => Green::Refuse(format!(
            "ag guard: pull request {number} is green, so this merge needs no yes once it names the commit that was checked. Run it again with `--match-head-commit {head}`."
        )),
    }
}

// Asks for a yes and spends it when a person already gave one. Returns why
// the agent has to wait, or None when it may go ahead now.
fn spend_yes(
    remote: &Remote,
    project: &str,
    ask: &NewApproval,
    who: &str,
    what: &str,
) -> Option<String> {
    match remote.ask_approval(project, ask) {
        Ok(a) if a.state == ApprovalState::Used => None,
        Ok(a) => Some(format!(
            "{who}: this {what} waits for a person's yes: approval {id} in project {project}, on the approvals page of the ag web view. Run `ag approvals wait {id}`, then run the same command again.",
            id = a.id,
        )),
        Err(e) => Some(format!(
            "{who}: this {what} needs a person's yes, and the ag server could not be asked, so it is refused: {e}"
        )),
    }
}

// An agent's `ag secrets run` on an env that the approval rules guard (on
// the server, or in `[secrets] approve` of the project file) needs a yes
// from the person who started the agent, each time. People run as before.
// When the vault is on the server, the yes is left for the server's read to
// use (`use_on_read`), so the gate only checks that one is there. The
// answer says whether the env is guarded, as far as this machine knows.
pub fn secrets_gate(
    project: &ag_core::Project,
    env: Option<&str>,
    command: &[String],
    use_on_read: bool,
) -> Result<bool> {
    let Some(env) = env else {
        return Ok(false);
    };
    let agent = !ag_core::agent::present(|name| std::env::var(name).ok()).is_empty();
    let in_file = ag_core::gate::Rules::from_table(&project.table).guards_secrets(env);
    let remote = match Remote::configured() {
        Ok(remote) => remote,
        Err(e) if in_file => return Err(e),
        // With no way to read the server's rules, a person runs as before;
        // an agent is refused, since the layer may be guarded there.
        Err(e) if agent => {
            return Err(Error::permission(format!(
                "ag secrets: the ag server's approval rules could not be read, so an agent's use of the {env} secrets is refused: {e}"
            )));
        }
        Err(_) => return Ok(in_file),
    };
    if !agent && !remote.as_ref().is_some_and(Remote::has_session_token) {
        let guarded = in_file
            || remote.as_ref().is_some_and(|r| {
                let found = r.guard_rules(&project.name);
                found.known && found.rules.guards_secrets(env)
            });
        return Ok(guarded);
    }
    let guarded = in_file
        || match &remote {
            Some(remote) => {
                let found = remote.guard_rules(&project.name);
                if !found.known {
                    return Err(Error::permission(format!(
                        "ag secrets: the ag server's approval rules could not be read, so an agent's use of the {env} secrets is refused: {}",
                        found.unread.unwrap_or_default()
                    )));
                }
                found.rules.guards_secrets(env)
            }
            None => false,
        };
    if !guarded {
        return Ok(false);
    }
    let what = format!("use of the {env} secrets");
    let Some(remote) = remote else {
        return Err(Error::permission(format!(
            "ag secrets: this {what} needs a person's yes on an ag server, and none is set. Set one with `ag remote set <url>`."
        )));
    };
    let ask = NewApproval {
        kind: Some(ApprovalKind::Secret),
        subject: env.to_string(),
        details: clip(&format!("To run: {}", command.join(" ")), 2000),
        ttl: None,
        consume: !use_on_read,
    };
    if use_on_read
        && let Ok(a) = remote.ask_approval(&project.name, &ask)
        && a.state == ApprovalState::Approved
    {
        return Ok(true);
    }
    match spend_yes(&remote, &project.name, &ask, "ag secrets", &what) {
        None => Ok(true),
        Some(why) => Err(Error::permission(why)),
    }
}

// The shell command of a tool call: Claude Code's and Codex's tool_input,
// or agy's toolCall args.
fn command_of(event: &serde_json::Value) -> Option<&str> {
    let input = ag_core::secrets::guard::tool_call(event).1?;
    ["command", "cmd", "CommandLine"]
        .iter()
        .find_map(|field| input.get(*field)?.as_str())
}

fn clip(text: &str, max: usize) -> String {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}
