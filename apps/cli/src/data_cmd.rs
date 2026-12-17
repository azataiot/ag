use crate::secrets_cmd;
use ag_core::docs::Listed;
use ag_core::remote::Remote;
use ag_core::{Home, Project, Result, datasets, pages, sheets};
use clap::{Args, Subcommand};
use std::path::{Path, PathBuf};

#[derive(Subcommand)]
pub enum SheetsAction {
    /// Write one tab from a CSV file, and add the tab to the sheet
    Set {
        name: String,
        #[arg(long)]
        tab: String,
        file: PathBuf,
    },
    /// Sheet names and their tabs, in order
    List,
    /// Print one tab as CSV
    Get {
        name: String,
        #[arg(long)]
        tab: String,
    },
}

#[derive(Args)]
pub struct KeepArgs {
    /// An existing path that holds the copy kept off the hub
    #[arg(long)]
    keep: Option<PathBuf>,
    /// Where the kept copy is, when it is not a path on this machine
    #[arg(long)]
    keep_note: Option<String>,
    /// Record a --keep copy in another form, such as an archive. Needs --keep-note
    #[arg(long)]
    keep_any: bool,
}

#[derive(Subcommand)]
pub enum DataAction {
    /// Upload a folder or file and pin the new revision
    Push {
        name: String,
        path: PathBuf,
        /// dataset or model, for a new repo. An existing one keeps its kind
        #[arg(long)]
        kind: Option<String>,
        #[command(flatten)]
        keep: KeepArgs,
    },
    /// Record a repo that is already on the hub
    Add {
        name: String,
        repo: String,
        #[arg(long, default_value = "dataset")]
        kind: String,
        #[arg(long)]
        revision: Option<String>,
        #[command(flatten)]
        keep: KeepArgs,
    },
    /// Download the pinned revision, by default into ./data/NAME
    Pull {
        name: String,
        #[arg(long)]
        to: Option<PathBuf>,
    },
    /// Datasets of this project and the state of their kept copies
    List,
    /// The hub on the ag server: print it, or as an admin set what is given
    Hub(crate::data_hub::HubArgs),
}

#[derive(Subcommand)]
pub enum PagesAction {
    /// Copy an HTML file, or a folder with index.html, into the project's pages
    Add { name: String, path: PathBuf },
    /// Page names and sizes
    List,
}

pub fn sheets(home: &Home, cwd: &Path, action: SheetsAction) -> Result<Vec<String>> {
    let project = Project::find(cwd)?;
    match action {
        SheetsAction::Set { name, tab, file } => {
            let csv = std::fs::read_to_string(&file)
                .map_err(|e| ag_core::Error::new(format!("{}: {e}", file.display())))?;
            sheets::set(home, &project.name, &name, &tab, &csv)?;
            Ok(vec![format!("{name}: tab {tab} written")])
        }
        SheetsAction::List => Ok(warned(sheets::list(home, &project.name)?)
            .into_iter()
            .map(|s| format!("{}: {}", s.name, s.tabs.join(", ")))
            .collect()),
        SheetsAction::Get { name, tab } => {
            let csv = sheets::read_tab(home, &project.name, &name, &tab)?;
            std::io::Write::write_all(&mut std::io::stdout(), csv.as_bytes())?;
            Ok(vec![])
        }
    }
}

pub fn pages(home: &Home, cwd: &Path, action: PagesAction) -> Result<Vec<String>> {
    let project = Project::find(cwd)?;
    match action {
        PagesAction::Add { name, path } => {
            pages::add(home, &project.name, &name, &path)?;
            Ok(vec![format!("{name}: added")])
        }
        PagesAction::List => Ok(warned(pages::list(home, &project.name)?)
            .into_iter()
            .map(|p| format!("{} {} bytes", p.name, p.bytes))
            .collect()),
    }
}

// `ag sheets` on a machine with an ag server: the sheets are the server's.
pub fn sheets_served(remote: &Remote, cwd: &Path, action: SheetsAction) -> Result<Vec<String>> {
    let project = Project::find(cwd)?;
    match action {
        SheetsAction::Set { name, tab, file } => {
            let csv = std::fs::read_to_string(&file)
                .map_err(|e| ag_core::Error::new(format!("{}: {e}", file.display())))?;
            remote.put_sheet_tab(&project.name, &name, &tab, &csv)?;
            Ok(vec![format!("{name}: tab {tab} written")])
        }
        SheetsAction::List => {
            let listed = remote.sheets(&project.name)?;
            warn_server(&listed.unreadable);
            Ok(listed
                .sheets
                .into_iter()
                .map(|s| format!("{}: {}", s.name, s.tabs.join(", ")))
                .collect())
        }
        SheetsAction::Get { name, tab } => {
            let csv = remote.sheet_tab(&project.name, &name, &tab)?;
            std::io::Write::write_all(&mut std::io::stdout(), csv.as_bytes())?;
            Ok(vec![])
        }
    }
}

// `ag pages` on a machine with an ag server: the page's files are read here
// and sent whole, and the server replaces the page with them.
pub fn pages_served(remote: &Remote, cwd: &Path, action: PagesAction) -> Result<Vec<String>> {
    let project = Project::find(cwd)?;
    match action {
        PagesAction::Add { name, path } => {
            ag_core::docs::check_part(&name)?;
            let files = pages::read_source(&path)?;
            remote.put_page(&project.name, &name, &files)?;
            Ok(vec![format!("{name}: added")])
        }
        PagesAction::List => {
            let listed = remote.pages(&project.name)?;
            warn_server(&listed.unreadable);
            Ok(listed
                .pages
                .into_iter()
                .map(|p| format!("{} {} bytes", p.name, p.bytes))
                .collect())
        }
    }
}

fn warn_server(unreadable: &[String]) {
    for bad in unreadable {
        eprintln!("ag: the server cannot read {bad}");
    }
}

pub fn data(home: &Home, cwd: &Path, action: DataAction) -> Result<Vec<String>> {
    let project = Project::find(cwd)?;
    if let DataAction::List = action {
        let machine = home.settings()?.machine;
        let listing = datasets::list(home, &project.name)?;
        return Ok(dataset_lines(
            listing.datasets,
            listing.unreadable,
            &machine,
            "fix or remove its file in the store",
        ));
    }
    hub_work(home, home, &project, action)
}

// `ag data` on a machine with an ag server: the pointers are the server's,
// and the hub work runs here, on the machine's own files.
pub fn data_served(remote: &Remote, cwd: &Path, action: DataAction) -> Result<Vec<String>> {
    let project = Project::find(cwd)?;
    if let DataAction::List = action {
        let listing = remote.datasets(&project.name)?;
        let found = listing
            .datasets
            .into_iter()
            .map(|e| datasets::Dataset {
                name: e.name,
                ..e.dataset
            })
            .collect();
        return Ok(dataset_lines(
            found,
            listing.unreadable,
            &remote.machine,
            "fix or remove its file on the ag server",
        ));
    }
    // Only the hub token is read through the vault, which the machine keeps
    // on the server; no store is made or read for it.
    hub_work(&Home::locate()?, remote, &project, action)
}

fn dataset_lines(
    found: Vec<datasets::Dataset>,
    unreadable: Vec<String>,
    machine: &str,
    fix: &str,
) -> Vec<String> {
    let unreadable = unreadable
        .into_iter()
        .map(|n| format!("{n}  unreadable: {fix}"));
    found
        .into_iter()
        .map(|d| {
            format!(
                "{}  {}  {}  {}  {}",
                d.name,
                d.repo,
                &d.revision[..d.revision.len().min(12)],
                d.pushed_at,
                datasets::keep_state(&d, machine).label()
            )
        })
        .chain(unreadable)
        .collect()
}

// The hub and its token. The hub settings are the ag server's when the
// machine has one; the token is read through the vault.
fn hub(home: &Home, project: &Project) -> Result<datasets::Hub> {
    let access = crate::data_hub::hub_access()?;
    let token_name = access.token_name.clone();
    let globals = secrets_cmd::globals(home, project)?;
    if !globals.contains(&token_name) {
        return Err(ag_core::Error::new(format!(
            "this project does not use the hub token: run `ag secrets allow {token_name}` in it"
        )));
    }
    let token = crate::vault_cmd::value(home, project, &token_name)?.ok_or_else(|| {
        ag_core::Error::new(format!(
            "no {token_name} in the vault: set it with `ag secrets set --global {token_name}`"
        ))
    })?;
    Ok(datasets::hub(access, token))
}

fn hub_work(
    home: &Home,
    store: &dyn datasets::Pointers,
    project: &Project,
    action: DataAction,
) -> Result<Vec<String>> {
    let hub = hub(home, project)?;
    let keep_arg = |k: KeepArgs| datasets::KeepArg {
        path: k.keep,
        note: k.keep_note,
        any: k.keep_any,
    };
    match action {
        DataAction::Push {
            name,
            path,
            kind,
            keep,
        } => Ok(vec![datasets::push(
            store,
            &hub,
            &project.name,
            &name,
            &path,
            kind.as_deref(),
            &keep_arg(keep),
        )?]),
        DataAction::Add {
            name,
            repo,
            kind,
            revision,
            keep,
        } => Ok(vec![datasets::add(
            store,
            &hub,
            &project.name,
            &name,
            datasets::HubRepo {
                repo: &repo,
                kind: &kind,
                revision: revision.as_deref(),
            },
            &keep_arg(keep),
        )?]),
        DataAction::Pull { name, to } => Ok(vec![datasets::pull(
            store,
            &hub,
            &project.name,
            &project.root,
            &name,
            to.as_deref(),
        )?]),
        DataAction::List => unreachable!("listed by the caller"),
        DataAction::Hub(_) => unreachable!("handled in main, with no project"),
    }
}

fn warned<T>(listing: Listed<T>) -> Vec<T> {
    for bad in &listing.unreadable {
        eprintln!("a3t: cannot read {bad}");
    }
    listing.items
}
