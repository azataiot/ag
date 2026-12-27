use ag_core::docs::{ATTACH_LIMIT, AttachFile, Field, INDEX, Scope, TOOL_FOLDERS, is_reserved};
use ag_core::{Project, Result};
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
        /// The docs of this machine's old stores (`~/.ag/store` or `~/.a3t`, the store behind
        /// `./.ag` or `./a3t`), read-only and apart from the server's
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
    /// approved and set `ag docs work <doc> in_progress` or `done`. An agent's
    /// session never sets an approved doc back to draft, in_discussion or
    /// awaiting_approval; only its person does.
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
    /// Put tags on a doc and take some off: `ag docs tag plan +macos -rust`
    ///
    /// Only the `tags:` line changes. Each tag must be one `ag tags` lists;
    /// an alias is saved as its tag.
    Tag {
        doc: String,
        /// +name puts a tag on, -name takes one off; a bare name puts it on
        #[arg(required = true, allow_hyphen_values = true)]
        tags: Vec<String>,
        #[arg(long, conflicts_with = "project")]
        user: bool,
        #[arg(long)]
        project: Option<String>,
    },
    /// Put files into a doc's folder beside its text, such as the images it links
    ///
    /// A file keeps its name: `ag docs attach plan map.png` serves it as
    /// map.png, which the doc shows with `![map](map.png)`. A folder keeps
    /// its name and what is under it: `ag docs attach plan maps` serves
    /// maps/o1.png. A folder that holds an index.md is the doc's own: its
    /// other files go in at the top, and its index.md, comments/ and
    /// provenance/ stay out. Hidden files are left out. A file of the same
    /// path is replaced. Write the doc's text first with `ag docs put`.
    Attach {
        doc: String,
        /// Files and folders to attach
        #[arg(required = true)]
        files: Vec<std::path::PathBuf>,
        /// The path in the doc's folder for the one file given, such as maps/o1.png
        #[arg(long = "as", value_name = "PATH")]
        as_path: Option<String>,
        #[arg(long, conflicts_with = "project")]
        user: bool,
        #[arg(long)]
        project: Option<String>,
    },
    /// Ask a person to approve one thing in a doc: its text, or files beside it
    ///
    /// The question waits on the doc's page, and `ag review <doc>` brings the
    /// answer. A yes covers only the files that the question named, as the
    /// person read them. Ask one question for each thing. The same files
    /// asked again update the open question. Only an agent's session asks.
    Ask {
        doc: String,
        /// A file in the doc's folder, such as adr/001.md; repeat it for more.
        /// Without it, the doc's own text
        #[arg(long = "file", value_name = "PATH")]
        files: Vec<String>,
        /// The thing in "Do you approve this ...?", such as "storage decision".
        /// Without it, the doc's type or the file's name
        #[arg(long = "as", value_name = "LABEL")]
        label: Option<String>,
        /// Why you need the yes
        #[arg(long, default_value = "")]
        why: String,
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
    pub round: Option<String>,
    pub user: bool,
    pub project: Option<String>,
    pub done: bool,
    pub poll: u64,
    pub timeout: u64,
}

// `--done` takes the doc and the round in both orders. The documented one,
// the doc first, wins when both could be a round.
pub(crate) fn doc_and_round(first: String, second: String) -> Result<(String, String)> {
    use ag_core::comments::is_round_id;
    if is_round_id(&second) {
        Ok((first, second))
    } else if is_round_id(&first) {
        Ok((second, first))
    } else {
        Err(ag_core::Error::invalid(format!(
            "{second:?} is not a round id: close a round with `ag review <doc> --done <id>`, as `ag review <doc>` prints it"
        )))
    }
}

// The typed questions and mermaid diagrams of a doc's text, read from a
// the server or a file: an error names every one that is wrong.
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
            "next: approved. Run `ag review{flag} {doc} --done {}` and proceed.",
            round.id
        ));
    } else {
        if round.verdict == ag_core::comments::FEEDBACK {
            lines.push(
                "decision: none. This round neither gives nor takes back an approval, and an approval holds only for the text it was sent on."
                    .to_string(),
            );
        }
        lines.push(format!(
            "next: answer each comment with `ag comments{flag} {doc} reply <id> --status addressed|done|declined|open \"<text>\"`, then run `ag review{flag} {doc} --done {}` and `ag review{flag} {doc}` again.",
            round.id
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

// The approval requests of a doc, after what a review look returned.
pub(crate) fn request_lines(requests: Option<&ag_core::remote::Requests>) -> Vec<String> {
    requests
        .iter()
        .flat_map(|r| r.all.iter().map(request_line))
        .collect()
}

pub(crate) fn no_request_line(flag: &str, doc: &str) -> String {
    format!(
        "no open request: the page of {doc} shows no Approve. `ag docs ask{flag} {doc}` asks for one."
    )
}

// "request 42: approved: storage decision (adr/001.md)"
fn request_line(now: &ag_core::review::RequestNow) -> String {
    let request = &now.request;
    let files: Vec<&str> = request.files.iter().map(|f| f.path.as_str()).collect();
    let mut line = format!(
        "request {}: {}: {} ({})",
        request.id,
        request.outcome(),
        request.label,
        files.join(", ")
    );
    if request.outcome() == "approved" && !now.holds {
        line.push_str(&format!(", does not hold: {}", now.gaps.join(", ")));
    }
    let said = request.note.as_ref().or(request.closed.as_ref());
    if let Some(said) = said.filter(|s| !s.is_empty()) {
        line.push_str(&format!(". {}", said.replace('\n', " ")));
    }
    line
}

pub(crate) fn comment_lines(
    questions: &[ag_core::comments::QuestionAnswer],
    threads: &[ag_core::comments::Thread],
) -> Vec<String> {
    let mut out: Vec<String> = questions.iter().map(question_text).collect();
    out.extend(threads.iter().map(thread_text));
    out
}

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
            "this machine has no old store: neither ~/.ag/store, ~/.a3t nor a store behind ./.ag or ./a3t",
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
    // The person's notes the comment and its replies reference, as they
    // were copied when written.
    let notes: String = t
        .notes
        .iter()
        .chain(t.replies.iter().flat_map(|r| &r.notes))
        .map(|n| format!("\n{}", n.envelope()))
        .collect();
    format!(
        "{} [{}]{intent} {}\n{context}\n  {}{replies}{notes}",
        t.id, t.status, t.author, t.body
    )
}

// The files that `ag docs attach` sends, read with the checks the server
// makes, so a wrong path or too many bytes fails before anything is sent.
pub(crate) fn attach_files(
    paths: &[std::path::PathBuf],
    as_path: Option<&str>,
) -> Result<Vec<AttachFile>> {
    let mut files = Vec::new();
    for path in paths {
        let meta = std::fs::symlink_metadata(path).map_err(|e| ag_core::Error::io(path, e))?;
        let named = |p: &Path| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(str::to_string)
                .ok_or_else(|| {
                    ag_core::Error::invalid(format!("{} has no name to serve", p.display()))
                })
        };
        if meta.file_type().is_symlink() {
            return Err(ag_core::Error::invalid(format!(
                "{} is a symlink: attach the file it points to",
                path.display()
            )));
        } else if meta.is_dir() {
            if path.join(INDEX).is_file() {
                read_folder(path, "", true, &mut files)?;
            } else {
                let name = named(&path.canonicalize().unwrap_or_else(|_| path.clone()))?;
                read_folder(path, &format!("{name}/"), false, &mut files)?;
            }
        } else {
            let bytes = std::fs::read(path).map_err(|e| ag_core::Error::io(path, e))?;
            files.push(AttachFile {
                path: named(path)?,
                bytes,
            });
        }
    }
    if let Some(as_path) = as_path {
        let single = paths.len() == 1 && files.len() == 1 && !paths[0].is_dir();
        if !single {
            return Err(ag_core::Error::invalid(
                "--as names the path of one file: give exactly one file, not a folder",
            ));
        }
        files[0].path = as_path.trim_matches('/').to_string();
    }
    if files.is_empty() {
        return Err(ag_core::Error::invalid("no file to attach"));
    }
    let mut seen: Vec<&str> = Vec::new();
    for file in &files {
        ag_core::docs::check_file_path(&file.path)?;
        if seen.contains(&file.path.as_str()) {
            return Err(ag_core::Error::invalid(format!(
                "{} is given twice",
                file.path
            )));
        }
        seen.push(&file.path);
    }
    let total: u64 = files.iter().map(|f| f.bytes.len() as u64).sum();
    if total > ATTACH_LIMIT {
        return Err(ag_core::Error::invalid(format!(
            "these files hold {total} bytes, more than the {} MiB one attach takes: attach them in several",
            ATTACH_LIMIT / 1024 / 1024
        )));
    }
    Ok(files)
}

// The files under `dir`, each path starting with `prefix`. Hidden entries
// and tool folders are left out; in a doc's own folder, so are the names
// that ag owns.
fn read_folder(dir: &Path, prefix: &str, own: bool, out: &mut Vec<AttachFile>) -> Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| ag_core::Error::io(dir, e))?
        .collect::<std::io::Result<_>>()
        .map_err(|e| ag_core::Error::io(dir, e))?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || TOOL_FOLDERS.contains(&name.as_str()) {
            continue;
        }
        if own && is_reserved(&name) {
            continue;
        }
        let path = entry.path();
        let kind = entry
            .file_type()
            .map_err(|e| ag_core::Error::io(&path, e))?;
        let rel = format!("{prefix}{name}");
        if kind.is_symlink() {
            return Err(ag_core::Error::invalid(format!(
                "{} is a symlink, which a doc may not hold",
                path.display()
            )));
        } else if kind.is_dir() {
            read_folder(&path, &format!("{rel}/"), false, out)?;
        } else {
            let bytes = std::fs::read(&path).map_err(|e| ag_core::Error::io(&path, e))?;
            out.push(AttachFile { path: rel, bytes });
        }
    }
    Ok(())
}

// What `ag docs attach` prints: a line for each file, then how the doc's
// text shows the first.
pub(crate) fn attached_lines(doc: &str, written: &ag_core::remote::DocFilesWritten) -> Vec<String> {
    let mut lines: Vec<String> = written
        .files
        .iter()
        .map(|f| {
            if f.changed {
                format!("attached {} to {doc} ({} bytes)", f.path, f.bytes)
            } else {
                format!("no change to {} of {doc}", f.path)
            }
        })
        .collect();
    if let Some(first) = written.files.first() {
        lines.push(format!(
            "the doc shows it with ![...]({}), served at {}",
            first.path, first.url
        ));
    }
    lines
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

pub(crate) fn state_line(doc: &str, field: Field, value: &str, changed: bool) -> String {
    let what = match field {
        Field::Type => format!("the type of {doc} is"),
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
