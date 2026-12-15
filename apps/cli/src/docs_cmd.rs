use ag_core::docs::{Field, Scope};
use ag_core::{Home, Project, Result, sync};
use clap::Subcommand;
use std::path::Path;

#[derive(Subcommand)]
pub enum CommentAction {
    /// Add a comment, on the words it quotes (with an ag server)
    Add {
        text: String,
        /// The words of the doc that the comment is about
        #[arg(long, default_value = "")]
        quote: String,
    },
    /// Answer a comment and set its status
    Reply {
        id: String,
        #[arg(long)]
        status: String,
        text: String,
    },
}

#[derive(Subcommand)]
pub enum DocsAction {
    /// Check a doc's typed questions and mermaid diagrams, or with `--path`
    /// every Markdown file in a file or folder, without writing anything
    Check {
        #[arg(required_unless_present = "path", conflicts_with = "path")]
        doc: Option<String>,
        /// A Markdown file, or a folder whose Markdown files are all checked
        #[arg(long)]
        path: Option<std::path::PathBuf>,
        #[arg(long, conflicts_with = "project")]
        user: bool,
        #[arg(long)]
        project: Option<String>,
    },
    /// Make each flat doc `<name>.md` a folder `<name>/index.md`, with its comments and records
    Fold,
    /// List a scope's docs: with a server, the server's, kept on this machine to read offline
    List {
        #[arg(long, conflicts_with = "project")]
        user: bool,
        #[arg(long)]
        project: Option<String>,
        /// The docs of this machine's old stores (`~/.a3t`, the store behind
        /// `./a3t`), read-only and apart from the server's
        #[arg(long)]
        legacy: bool,
    },
    /// Print a doc's text, and its revision on stderr for `ag docs put --base`
    Get {
        doc: String,
        #[arg(long, conflicts_with = "project")]
        user: bool,
        #[arg(long)]
        project: Option<String>,
        /// Read the doc from this machine's old stores, never from the server
        #[arg(long)]
        legacy: bool,
    },
    /// Set where a doc stands: draft, in_discussion, awaiting_approval, approved, declined or superseded
    ///
    /// Only the status line changes. in_discussion is for a doc that agents
    /// still shape together; awaiting_approval asks the owner to decide.
    /// Only the owner's Approve in the web view makes a doc approved. Work
    /// under way on an approved doc, or finished, is not a status: keep it
    /// approved and set `ag docs work <doc> in_progress` or `done`.
    Status {
        doc: String,
        status: String,
        #[arg(long, conflicts_with = "project")]
        user: bool,
        #[arg(long)]
        project: Option<String>,
    },
    /// Set where the doc's work stands: none, todo, in_progress, in_review, done or dropped
    ///
    /// Only the work line changes. Set in_progress when the work starts,
    /// in_review while it waits on a review such as a pull request, and done
    /// when it has landed. none is for a doc with nothing to build.
    Work {
        doc: String,
        work: String,
        #[arg(long, conflicts_with = "project")]
        user: bool,
        #[arg(long)]
        project: Option<String>,
    },
    /// Write a doc's whole text from a file, or from stdin with `-`
    Put {
        doc: String,
        file: std::path::PathBuf,
        #[arg(long, conflicts_with = "project")]
        user: bool,
        #[arg(long)]
        project: Option<String>,
        /// The revision you read, or `new` for a doc that must not exist yet
        #[arg(long)]
        base: Option<String>,
    },
}

pub struct ReviewRequest {
    pub doc: String,
    pub user: bool,
    pub project: Option<String>,
    pub done: bool,
    pub poll: u64,
    pub timeout: u64,
}

pub fn review(home: &Home, cwd: &Path, req: ReviewRequest) -> Result<Vec<String>> {
    let ReviewRequest {
        doc,
        user,
        project: named,
        done,
        poll,
        timeout,
    } = req;
    let project = doc_project(cwd, user, named.as_deref())?;
    let scope = project.as_deref().map_or(Scope::User, Scope::Project);
    let flag = flag(user, named.as_deref());
    if done {
        let author = format!("agent@{}", home.settings()?.machine);
        let by = detected_agent();
        let round = ag_core::review::done(home, scope, &doc, &author, by.as_ref())?;
        let mut lines = vec![format!("answered round {round}")];
        lines.extend(sync::sync(home)?);
        return Ok(lines);
    }
    record_handoff(home, scope, &doc, cwd, named.as_deref());
    use ag_core::review::{Outcome, wait};
    let outcome = wait(
        home,
        scope,
        &doc,
        std::time::Duration::from_secs(poll),
        std::time::Duration::from_secs(timeout),
        |e| eprintln!("a3t: sync while waiting failed: {e}"),
    )?;
    let lines = match outcome {
        Outcome::Round {
            round,
            threads,
            questions,
            warnings,
        } => {
            for warning in &warnings {
                eprintln!("a3t: cannot read {warning}");
            }
            round_lines(&flag, &doc, &round, &threads, &questions)
        }
        Outcome::Ended(status) => ended_lines(&doc, &status),
        Outcome::TimedOut => timed_out_lines(&doc),
    };
    Ok(lines)
}

// The typed questions and mermaid diagrams of a doc's text, read from a
// store, a server or a file: an error names every one that is wrong.
pub(crate) fn checked(doc: &str, text: &str) -> Result<Vec<String>> {
    let (line, errors) = check_text(doc, text);
    if !errors.is_empty() {
        return Err(ag_core::Error::invalid(errors.join("\n")));
    }
    Ok(vec![line])
}

// One doc's check: the line that sums it up, and what is wrong in it.
fn check_text(doc: &str, text: &str) -> (String, Vec<String>) {
    let parsed = ag_core::docs::document_questions(text);
    let diagrams = crate::mermaid::check(text);
    let mut errors: Vec<String> = parsed
        .errors
        .iter()
        .map(|e| format!("{doc}: {e}"))
        .collect();
    errors.extend(
        diagrams
            .problems
            .iter()
            .map(|p| format!("{doc}: {}", p.describe())),
    );
    let mut line = format!(
        "{doc}: {} questions and {} mermaid diagrams checked",
        parsed.blocks.len(),
        diagrams.diagrams
    );
    for why in &diagrams.unchecked {
        line.push_str(&format!("; {why}, so it is unchecked"));
    }
    (line, errors)
}

// `ag docs check --path`: a Markdown file, or every one in a folder and the
// folders under it, checked like a doc before it is written.
pub(crate) fn check_path(cwd: &Path, path: &Path) -> Result<Vec<String>> {
    let root = cwd.join(path);
    let mut files = Vec::new();
    if root.is_dir() {
        markdown_files(&root, &mut files)?;
        files.sort();
    } else if root.is_file() {
        files.push(root.clone());
    } else {
        return Err(ag_core::Error::not_found(format!(
            "no file or folder {}",
            path.display()
        )));
    }
    let mut lines = Vec::new();
    let mut errors = Vec::new();
    for file in &files {
        let shown = file.strip_prefix(cwd).unwrap_or(file).display().to_string();
        let text = std::fs::read_to_string(file)
            .map_err(|e| ag_core::Error::new(format!("cannot read {shown}: {e}")))?;
        let (line, wrong) = check_text(&shown, &text);
        lines.push(line);
        errors.extend(wrong);
    }
    if !errors.is_empty() {
        return Err(ag_core::Error::invalid(errors.join("\n")));
    }
    if files.is_empty() {
        lines.push(format!("no Markdown file in {}", path.display()));
    }
    Ok(lines)
}

fn markdown_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) -> Result<()> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| ag_core::Error::new(format!("cannot read {}: {e}", dir.display())))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        match entry.file_type() {
            Ok(t) if t.is_dir() => markdown_files(&path, out)?,
            Ok(t) if t.is_file() && path.extension().is_some_and(|e| e == "md") => out.push(path),
            _ => {}
        }
    }
    Ok(())
}

// How a doc command names the doc's scope again, for the next command.
pub(crate) fn flag(user: bool, named: Option<&str>) -> String {
    match named {
        _ if user => " --user".to_string(),
        Some(p) => format!(" --project {p}"),
        None => String::new(),
    }
}

pub(crate) fn round_lines(
    flag: &str,
    doc: &str,
    round: &ag_core::comments::Round,
    threads: &[ag_core::comments::Thread],
    questions: &[ag_core::comments::QuestionAnswer],
) -> Vec<String> {
    let mut lines = vec![
        format!("round {}", round.id),
        format!("verdict: {}", round.verdict),
    ];
    if !round.note.is_empty() {
        lines.push(format!("note: {}", round.note));
    }
    if round.verdict == "approve" {
        lines.push(format!(
            "next: approved. Run `ag review{flag} {doc} --done` and proceed."
        ));
    } else {
        lines.push(format!(
            "next: answer each comment with `ag comments{flag} {doc} reply <id> --status addressed|done|declined|open \"<text>\"`, then run `ag review{flag} {doc} --done` and `ag review{flag} {doc}` again."
        ));
    }
    if !questions.is_empty() {
        lines.push(String::new());
        lines.extend(questions.iter().map(question_text));
    }
    if !threads.is_empty() {
        lines.push(String::new());
        lines.extend(threads.iter().map(thread_text));
    }
    lines
}

pub(crate) fn ended_lines(doc: &str, status: &str) -> Vec<String> {
    vec![format!("ended: status {status}. Stop waiting on {doc}.")]
}

pub(crate) fn timed_out_lines(doc: &str) -> Vec<String> {
    vec![format!("timed out: no Send on {doc}. Stop waiting on it.")]
}

pub(crate) fn comment_lines(
    questions: &[ag_core::comments::QuestionAnswer],
    threads: &[ag_core::comments::Thread],
) -> Vec<String> {
    let mut out: Vec<String> = questions.iter().map(question_text).collect();
    out.extend(threads.iter().map(thread_text));
    out
}

pub fn brief(home: &Home, address: &str) -> Result<Vec<String>> {
    let brief = ag_core::brief::brief(home, address)?;
    for warning in &brief.warnings {
        eprintln!("a3t: {warning}");
    }
    Ok(brief.lines)
}

pub fn docs(home: &Home, cwd: &Path, action: DocsAction) -> Result<Vec<String>> {
    if let Some(lines) = legacy(cwd, &action)? {
        return Ok(lines);
    }
    match action {
        DocsAction::Check {
            path: Some(path), ..
        } => check_path(cwd, &path),
        DocsAction::Check {
            doc, user, project, ..
        } => {
            let doc = doc.unwrap_or_default();
            use ag_core::docs;
            let project = doc_project(cwd, user, project.as_deref())?;
            let scope = project.as_deref().map_or(Scope::User, Scope::Project);
            let found = docs::find(home, scope, &doc)?;
            checked(&doc, &docs::read(&found)?)
        }
        DocsAction::Fold => ag_core::docs::fold(home),
        DocsAction::List { user, project, .. } => {
            let project = doc_project(cwd, user, project.as_deref())?;
            let scope = project.as_deref().map_or(Scope::User, Scope::Project);
            let listed = ag_core::docs::docs(home, scope)?;
            let mut lines: Vec<String> = listed
                .items
                .iter()
                .map(|d| {
                    list_line(
                        &d.name,
                        &d.title(),
                        d.meta.get("status").map(String::as_str),
                    )
                })
                .collect();
            if lines.is_empty() {
                lines.push("no docs".to_string());
            }
            lines.extend(listed.unreadable.iter().map(|u| format!("cannot read {u}")));
            Ok(lines)
        }
        DocsAction::Get {
            doc, user, project, ..
        } => {
            use ag_core::docs;
            let project = doc_project(cwd, user, project.as_deref())?;
            let scope = project.as_deref().map_or(Scope::User, Scope::Project);
            let found = docs::find(home, scope, &doc).map_err(|e| docs::rules_not_doc(&doc, e))?;
            let text = docs::read(&found)?;
            eprintln!("revision: {}", docs::revision(&text));
            print!("{text}");
            Ok(Vec::new())
        }
        DocsAction::Status {
            doc,
            status,
            user,
            project,
        } => set_state(home, cwd, &doc, user, project, Field::Status, status.trim()),
        DocsAction::Work {
            doc,
            work,
            user,
            project,
        } => set_state(home, cwd, &doc, user, project, Field::Work, work.trim()),
        DocsAction::Put {
            doc,
            file,
            user,
            project,
            base,
        } => {
            use ag_core::docs;
            let project = doc_project(cwd, user, project.as_deref())?;
            let scope = project.as_deref().map_or(Scope::User, Scope::Project);
            let text = read_input(&file)?;
            let base = match base.as_deref() {
                None => docs::Base::Any,
                Some("new") => docs::Base::New,
                Some(revision) => docs::Base::Revision(revision),
            };
            if let Some(refused) = crate::mermaid::refusal(&doc, &crate::mermaid::check(&text)) {
                return Err(ag_core::Error::invalid(refused));
            }
            let put = docs::put(home, scope, &doc, &text, base)?;
            let mut lines = vec![written_line(&doc, put.created, put.changed, &put.revision)];
            if put.changed {
                lines.extend(sync::sync(home)?);
            }
            Ok(lines)
        }
    }
}

// The docs this machine's store has changed and not pushed yet: new or
// edited files in a doc folder, and docs in commits ahead of the remote.
// Read before a sync, so that a doc the sync pushes can be looked up on the
// server after it. Each entry is (project, doc); a user doc has no project.
pub fn outgoing_docs(home: &Home) -> Vec<(Option<String>, String)> {
    let run = |args: &[&str]| ag_core::git::run_offline(&home.root, args).unwrap_or_default();
    let mut paths: Vec<String> = run(&["status", "--porcelain=v1", "-uall", "--no-renames"])
        .lines()
        .filter_map(|line| line.get(3..).map(|p| p.trim_matches('"').to_string()))
        .collect();
    paths.extend(
        run(&["log", "@{upstream}..HEAD", "--name-only", "--format="])
            .lines()
            .map(str::to_string),
    );
    let mut docs: Vec<(Option<String>, String)> = paths.iter().filter_map(|p| doc_of(p)).collect();
    docs.sort();
    docs.dedup();
    docs
}

// What is wrong in the docs a sync pushes, as warnings: the sync still
// pushes them, since a person's edit must not wait on a diagram, but the
// writer learns which diagram the web view will not draw.
pub fn outgoing_problems(home: &Home, docs: &[(Option<String>, String)]) -> Vec<String> {
    let mut out = Vec::new();
    for (project, name) in docs {
        let scope = project.as_deref().map_or(Scope::User, Scope::Project);
        let Ok(text) = ag_core::docs::find(home, scope, name).and_then(|d| ag_core::docs::read(&d))
        else {
            continue;
        };
        let shown = match project {
            Some(p) => format!("{p}/{name}"),
            None => name.clone(),
        };
        if let Err(e) = ag_core::docs::check_status(&shown, &text, None) {
            out.push(format!(
                "warning: {e}. It was pushed as it is: `ag docs status {name} <status>{}` and `ag docs work` set them",
                flag(project.is_none(), project.as_deref())
            ));
        }
        let (_, errors) = check_text(&shown, &text);
        if errors.is_empty() {
            continue;
        }
        out.extend(errors.into_iter().map(|e| format!("warning: {e}")));
        out.push(format!(
            "warning: {shown} was pushed as it is, and the web view shows an error where it is wrong: fix it, then `ag docs check{} {name}` checks it again",
            flag(project.is_none(), project.as_deref())
        ));
    }
    out
}

// The docs of store paths, each once.
// One doc in `ag docs list`: its name, its title when that says more, and
// its status.
// `ag docs list --legacy` and `ag docs get --legacy`: the old stores of
// this machine, read and never written, and never mixed with the server's
// docs or the store's own listing.
pub(crate) fn legacy(cwd: &Path, action: &DocsAction) -> Result<Option<Vec<String>>> {
    use ag_core::legacy;
    let (doc, user, project) = match action {
        DocsAction::List {
            user,
            project,
            legacy: true,
        } => (None, *user, project.as_deref()),
        DocsAction::Get {
            doc,
            user,
            project,
            legacy: true,
        } => (Some(doc.as_str()), *user, project.as_deref()),
        _ => return Ok(None),
    };
    let project = doc_project(cwd, user, project)?;
    let scope = project.as_deref().map_or(Scope::User, Scope::Project);
    let stores = legacy::on_this_machine(cwd)?;
    if stores.is_empty() {
        return Err(ag_core::Error::not_found(
            "this machine has no old store: neither ~/.a3t nor a store behind ./a3t",
        ));
    }
    if let Some(name) = doc {
        let Some((store, found)) = legacy::find_anywhere(&stores, scope, name) else {
            let places: Vec<String> = stores
                .iter()
                .map(|s| s.home.root.display().to_string())
                .collect();
            return Err(ag_core::Error::not_found(format!(
                "no old store on this machine has the doc {name:?} in {}: looked in {}",
                match scope {
                    Scope::Project(p) => p.to_string(),
                    Scope::User => "the user scope".to_string(),
                },
                places.join(", ")
            )));
        };
        let text = ag_core::docs::read(&found)?;
        eprintln!(
            "ag: this is the read-only copy in the old store at {}, not a doc on the server",
            store.home.root.display()
        );
        print!("{text}");
        return Ok(Some(Vec::new()));
    }
    let mut lines = Vec::new();
    for store in &stores {
        lines.push(format!(
            "old store {} (read-only):",
            store.home.root.display()
        ));
        let listed = legacy::docs(store, Some(scope))?;
        if listed.items.is_empty() {
            lines.push("  no docs".to_string());
        }
        lines.extend(listed.items.iter().map(|d| {
            format!(
                "  {}",
                list_line(
                    &d.doc.name,
                    &d.doc.title(),
                    d.doc.meta.get("status").map(String::as_str)
                )
            )
        }));
        lines.extend(
            listed
                .unreadable
                .iter()
                .map(|u| format!("  cannot read {u}")),
        );
    }
    Ok(Some(lines))
}

pub(crate) fn list_line(name: &str, title: &str, status: Option<&str>) -> String {
    let mut line = name.to_string();
    if title != name {
        line.push_str(&format!("  {title}"));
    }
    if let Some(status) = status.filter(|s| !s.is_empty()) {
        line.push_str(&format!("  [{status}]"));
    }
    line
}

pub fn docs_of(paths: &[String]) -> Vec<(Option<String>, String)> {
    let mut docs: Vec<(Option<String>, String)> = paths.iter().filter_map(|p| doc_of(p)).collect();
    docs.sort();
    docs.dedup();
    docs
}

// The doc of a store path: `projects/<p>/docs/<name>/…` or
// `projects/<p>/docs/<name>.md`, and `user/docs/…` for the person's own.
fn doc_of(path: &str) -> Option<(Option<String>, String)> {
    let parts: Vec<&str> = path.split('/').collect();
    let (project, rest) = match parts.as_slice() {
        ["projects", project, "docs", rest @ ..] => (Some(project.to_string()), rest),
        ["user", "docs", rest @ ..] => (None, rest),
        _ => return None,
    };
    let name = match rest {
        [file] => file.strip_suffix(".md")?,
        [dir, _, ..] => dir,
        [] => return None,
    };
    if name.starts_with('.') || name.is_empty() {
        return None;
    }
    Some((project, name.to_string()))
}

pub fn search(
    home: &Home,
    words: Vec<String>,
    limit: usize,
    kind: Option<String>,
    disposition: Option<String>,
    all: bool,
) -> Result<Vec<String>> {
    let filter = ag_core::search::Filter {
        kind,
        disposition,
        all,
        ..Default::default()
    };
    let hits = ag_core::search::search(home, &words.join(" "), limit, &filter)?;
    if hits.is_empty() {
        Ok(vec!["No matches".to_string()])
    } else {
        Ok(hits
            .iter()
            .flat_map(|h| {
                let snippet: String = h.snippet.iter().map(|s| s.text.as_str()).collect();
                let label = match h.disposition.as_str() {
                    "" => String::new(),
                    d => format!("  [{d}]"),
                };
                [
                    format!("{}  {}{label}", h.place(), h.title),
                    format!("  {}", snippet.replace('\n', " ")),
                ]
            })
            .collect())
    }
}

pub fn url(
    home: &Home,
    cwd: &Path,
    doc: &str,
    user: bool,
    project: Option<String>,
) -> Result<Vec<String>> {
    let project = doc_project(cwd, user, project.as_deref())?;
    let scope = project.as_deref().map_or(Scope::User, Scope::Project);
    Ok(vec![ag_core::docs::url(home, scope, doc)?])
}

pub fn comments(
    home: &Home,
    cwd: &Path,
    doc: &str,
    user: bool,
    project: Option<String>,
    action: Option<CommentAction>,
) -> Result<Vec<String>> {
    let project = doc_project(cwd, user, project.as_deref())?;
    let scope = project.as_deref().map_or(Scope::User, Scope::Project);
    let found = ag_core::docs::find(home, scope, doc)?;
    let path = found.comments_dir();
    match action {
        None => {
            let loaded = ag_core::comments::load(&path)?;
            for bad in &loaded.unreadable {
                eprintln!("a3t: cannot read {bad}");
            }
            Ok(comment_lines(&loaded.questions, &loaded.threads))
        }
        Some(CommentAction::Add { .. }) => Err(ag_core::Error::invalid(
            "`ag comments add` needs an ag server: comment on the doc's page instead",
        )),
        Some(CommentAction::Reply { id, status, text }) => {
            let author = format!("agent@{}", home.settings()?.machine);
            let by = detected_agent();
            ag_core::comments::reply(&path, &id, &author, by.as_ref(), &status, &text)?;
            Ok(vec![format!("replied to {id} ({status})")])
        }
    }
}

fn question_text(q: &ag_core::comments::QuestionAnswer) -> String {
    let mut parts = Vec::new();
    if !q.choices.is_empty() {
        parts.push(q.choices.join(", "));
    }
    if !q.note.is_empty() {
        parts.push(format!("note: {}", q.note));
    }
    format!(
        "question {} [{}]: {}",
        q.question,
        q.author,
        parts.join(" · ")
    )
}

fn thread_text(t: &ag_core::comments::Thread) -> String {
    let context = match &t.ui_target {
        Some(target) => {
            let mut line = format!("  UI: {} on {}", target.label, target.page());
            for value in [&target.key, &target.item] {
                if !value.is_empty() {
                    line.push_str(&format!(" [{value}]"));
                }
            }
            line
        }
        None => format!("  > {}", t.quote),
    };
    let replies: String = t
        .replies
        .iter()
        .map(|r| {
            let agent = r
                .agent
                .as_deref()
                .map(|a| format!(" ({a})"))
                .unwrap_or_default();
            format!("\n    {}{agent} ({}): {}", r.author, r.status, r.body)
        })
        .collect();
    let intent = match t.intent.as_deref() {
        Some("delete") => " [suggest-delete]",
        _ => "",
    };
    format!(
        "{} [{}]{intent} {}\n{context}\n  {}{replies}",
        t.id, t.status, t.author, t.body
    )
}

fn detected_agent() -> Option<ag_core::agent::Detected> {
    let found = ag_core::agent::from_env();
    if let Some(warning) = &found.warning {
        eprintln!("a3t: {warning}");
    }
    found.agent
}

// A file's text, or stdin's with `-`.
pub(crate) fn read_input(file: &Path) -> Result<String> {
    if file == Path::new("-") {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut text)?;
        return Ok(text);
    }
    std::fs::read_to_string(file).map_err(|e| ag_core::Error::io(file, e))
}

pub(crate) fn written_line(doc: &str, created: bool, changed: bool, revision: &str) -> String {
    let what = match (created, changed) {
        (true, _) => "created",
        (false, true) => "wrote",
        (false, false) => "no change to",
    };
    format!("{what} {doc} (revision {revision})")
}

// `ag docs status` and `ag docs work` on a store: one field, in place.
fn set_state(
    home: &Home,
    cwd: &Path,
    doc: &str,
    user: bool,
    project: Option<String>,
    field: Field,
    value: &str,
) -> Result<Vec<String>> {
    use ag_core::docs;
    let project = doc_project(cwd, user, project.as_deref())?;
    let scope = project.as_deref().map_or(Scope::User, Scope::Project);
    let found = docs::find(home, scope, doc)?;
    if field == Field::Status && value == "approved" {
        let loaded = ag_core::comments::load(&found.comments_dir())?;
        if !ag_core::review::approval_holds(home, &found, &loaded) {
            return Err(ag_core::Error::permission(format!(
                "{doc} has no approval of its text now: only the owner's Approve in the web view makes it approved"
            )));
        }
    }
    let (status, work) = match field {
        Field::Status => (Some(value), None),
        Field::Work => (None, Some(value)),
    };
    let changed = docs::set_state(&found, status, work)?;
    let mut lines = vec![state_line(doc, field, value, changed)];
    if changed {
        lines.extend(sync::sync(home)?);
    }
    Ok(lines)
}

pub(crate) fn state_line(doc: &str, field: Field, value: &str, changed: bool) -> String {
    let what = match field {
        Field::Status => format!("{doc} is"),
        Field::Work => format!("the work of {doc} is"),
    };
    let value = value.replace('_', " ");
    if changed {
        format!("{what} now {value}")
    } else {
        format!("{what} already {value}")
    }
}

// The project of a doc command: none with --user, the named one with
// --project, else the one of the current folder.
pub(crate) fn doc_project(cwd: &Path, user: bool, named: Option<&str>) -> Result<Option<String>> {
    match (user, named) {
        (true, _) => Ok(None),
        (false, Some(name)) => {
            ag_core::docs::check_part(name)?;
            Ok(Some(name.to_string()))
        }
        (false, None) => Ok(Some(Project::find(cwd)?.name)),
    }
}

// A hand-off with no record is a state the web view shows, so a failed
// write never stops the wait. A doc that is not there yet is left to the
// wait, which knows when that is fine. With --project the record names the
// doc project, and the checkout only when the current folder belongs to it.
fn record_handoff(home: &Home, scope: Scope, doc: &str, cwd: &Path, named: Option<&str>) {
    let Ok(found) = ag_core::docs::find(home, scope, doc) else {
        return;
    };
    let here = Project::find_optional(cwd).ok().flatten();
    let here_name = here.as_ref().map(|p| p.name.clone());
    let (project, checkout) = match named {
        None => (here_name, true),
        Some(_) => {
            let (stored, _) = ag_core::docs::stored_names(home, &found);
            let same = here_name.is_some() && here_name == stored;
            (stored, same)
        }
    };
    let by = detected_agent();
    if let Err(e) = ag_core::provenance::record(
        home,
        &found,
        checkout.then_some(cwd),
        project.as_deref(),
        here.as_ref().map(|p| p.root.as_path()),
        by.as_ref(),
    ) {
        eprintln!("a3t: cannot record the hand-off of {doc}: {e}");
    }
}
