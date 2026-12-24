use super::docs::Shelf;
use super::{App, Shared, Viewer, home_crumb, render, shown};
use crate::view::{self, Crumb, Layout};
use ag_core::docs::Scope;
use ag_core::server::db::{Message, TagState, Task, channel_label};
use ag_core::{hub, kit, search};
use askama::Template;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

const SEARCH_LIMIT: usize = 20;

#[derive(Deserialize)]
pub(super) struct SearchQuery {
    #[serde(default)]
    q: String,
    // `legacy` searches the old stores alone.
    #[serde(default, rename = "in")]
    within: String,
    // The palette's filter: all, docs, mail, tasks or skills.
    #[serde(default)]
    kind: String,
}

// The server's hits, and below them the old stores' hits, which never mix
// with them.
struct Hits {
    hits: Vec<search::Hit>,
    legacy: Vec<search::Hit>,
}

// The index is SQLite and may wait on another writer, so it runs off the
// async workers.
async fn find(
    app: &Arc<App>,
    viewer: Viewer,
    text: &str,
    legacy_only: bool,
) -> ag_core::Result<Hits> {
    let app = app.clone();
    let text = text.to_string();
    tokio::task::spawn_blocking(move || {
        let filter = search::Filter {
            hidden: app.reach(&viewer)?.hidden(),
            ..search::Filter::everything()
        };
        let hits = if legacy_only {
            Vec::new()
        } else {
            app.search(&text, SEARCH_LIMIT, &filter)?
        };
        let legacy = if text.trim().is_empty() {
            Vec::new()
        } else {
            super::legacy::search(&app, &text, SEARCH_LIMIT, &filter)
        };
        Ok(Hits { hits, legacy })
    })
    .await
    .map_err(|e| ag_core::Error::new(e.to_string()))?
}

struct SearchRow {
    href: String,
    title: String,
    place: String,
    kind: view::Kind,
    tags: Vec<view::TagChip>,
    status: Option<view::Badge>,
    work: Option<view::Badge>,
    snippet: Vec<search::Segment>,
}

#[derive(Template)]
#[template(path = "search.html")]
struct SearchPage {
    layout: Layout,
    q: String,
    hits: Vec<SearchRow>,
    legacy: Vec<SearchRow>,
    legacy_only: bool,
    // This server mounts old stores, so the page offers to search them.
    has_legacy: bool,
    // The tags the search names, each with what it is for.
    named: Vec<NamedTag>,
    // The tasks that hold the words, or carry the tags.
    tasks: Vec<super::work::TaskRow>,
    // The sheets and pages that carry the tags, for a search of tags alone.
    items: Vec<SearchRow>,
    // What the page lists before a search.
    shelf: Option<Shelf>,
}

// A `#name` of the search, as the head of the results says it.
struct NamedTag {
    name: String,
    description: String,
    // How many items the viewer may read carry it, as "2 docs, 1 task".
    counts: String,
    pending: bool,
    // No tag or alias has this name. An older doc can still carry it.
    unknown: bool,
}

// The `#names` of a search, an alias as its tag, with their descriptions
// and counts.
fn named_tags(app: &App, viewer: &Viewer, q: &str) -> Vec<NamedTag> {
    let (_, names) = search::query_tags(q);
    if names.is_empty() {
        return Vec::new();
    }
    let tags = super::api::tags::list_tags(app, viewer).unwrap_or_default();
    let mut out: Vec<NamedTag> = Vec::new();
    for name in names {
        let found = tags
            .iter()
            .find(|t| t.name == name || t.aliases.contains(&name));
        let named = match found {
            Some(t) => NamedTag {
                name: t.name.clone(),
                description: t.description.clone(),
                counts: view::carried(t.docs, t.tasks, t.sheets, t.pages),
                pending: t.state == TagState::Pending,
                unknown: false,
            },
            None => NamedTag {
                name,
                description: String::new(),
                counts: String::new(),
                pending: false,
                unknown: true,
            },
        };
        if !out.iter().any(|n| n.name == named.name) {
            out.push(named);
        }
    }
    out
}

// The tasks of the projects the viewer reads that the search finds. An
// unsigned viewer sees none.
fn task_rows(app: &App, viewer: &Viewer, q: &str) -> Vec<super::work::TaskRow> {
    let Some(by) = &viewer.0 else {
        return Vec::new();
    };
    let found = {
        let db = app.server.db.lock().unwrap_or_else(|e| e.into_inner());
        db.search_tasks(by, q, SEARCH_LIMIT).unwrap_or_default()
    };
    let look = app.tag_look();
    let now = view::now();
    found
        .iter()
        .map(|t| super::work::task_row(now, t, &look))
        .collect()
}

// The sheets and pages of the projects the viewer reads that carry every
// tag of a search of tags alone; they hold no words the index searches.
fn tagged_items(app: &App, viewer: &Viewer, q: &str) -> Vec<SearchRow> {
    let (words, names) = search::query_tags(q);
    if !words.trim().is_empty() || names.is_empty() || viewer.0.is_none() {
        return Vec::new();
    }
    let Ok(reach) = app.reach(viewer) else {
        return Vec::new();
    };
    let found = {
        let db = app.server.db.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(tags) = db.search_tags(&names) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for kind in ["sheet", "page"] {
            for (project, name) in db.items_with_tags(kind, &tags).unwrap_or_default() {
                let carried = db.item_tags(kind, &project, &name).unwrap_or_default();
                found.push((kind, project, name, carried));
            }
        }
        found
    };
    let look = app.tag_look();
    let pages_base = app
        .pages_host
        .as_deref()
        .map(super::pages::pages_origin)
        .unwrap_or_default();
    found
        .into_iter()
        .filter(|(_, project, _, _)| reach.reads(project))
        .map(|(kind, project, name, carried)| SearchRow {
            href: match kind {
                "sheet" => format!("/p/{project}/sheets/{name}"),
                _ => format!("{pages_base}/p/{project}/pages/{name}/"),
            },
            title: name,
            place: project,
            kind: view::kind(kind),
            tags: look.chips(&carried),
            status: None,
            work: None,
            snippet: Vec::new(),
        })
        .collect()
}

fn row(h: search::Hit, look: &view::TagLook) -> SearchRow {
    SearchRow {
        place: h.place(),
        kind: view::kind(&h.kind),
        tags: look.chips(&h.tags),
        status: view::doc_badge(&h.status),
        work: view::work_badge(&h.work),
        href: h.url,
        title: h.title,
        snippet: h.snippet,
    }
}

pub(super) async fn search_page(
    State(app): Shared,
    viewer: Viewer,
    Query(query): Query<SearchQuery>,
    Query(place): Query<HashMap<String, String>>,
) -> Response {
    let q = query.q.trim().to_string();
    let legacy_only = query.within == "legacy";
    let shelf = if q.is_empty() && !legacy_only {
        let (held, viewer) = (app.clone(), viewer.clone());
        let read = move || Shelf::read(&held, &viewer, &place);
        match tokio::task::spawn_blocking(read).await {
            Ok(Ok(shelf)) => Some(shelf),
            Ok(Err(refused)) => return refused,
            Err(e) => return app.fail(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
        }
    } else {
        None
    };
    let found = match find(&app, viewer.clone(), &q, legacy_only).await {
        Ok(found) => found,
        Err(e) => return app.fail(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    let (named, tasks, items, look) = {
        let app = app.clone();
        let q = q.clone();
        let searched = !q.is_empty() && !legacy_only;
        tokio::task::spawn_blocking(move || {
            if !searched {
                return (Vec::new(), Vec::new(), Vec::new(), view::TagLook::default());
            }
            (
                named_tags(&app, &viewer, &q),
                {
                    let mut tasks = task_rows(&app, &viewer, &q);
                    view::tell_apart(tasks.iter_mut().map(|t| &mut t.who));
                    tasks
                },
                tagged_items(&app, &viewer, &q),
                app.tag_look(),
            )
        })
        .await
        .unwrap_or_default()
    };
    render(SearchPage {
        layout: Layout::new("Docs", vec![home_crumb(), Crumb::here("Docs")])
            .headed()
            .with_section("search"),
        q,
        hits: found.hits.into_iter().map(|h| row(h, &look)).collect(),
        legacy: found.legacy.into_iter().map(|h| row(h, &look)).collect(),
        legacy_only,
        has_legacy: !app.legacy.is_empty(),
        named,
        tasks,
        items,
        shelf,
    })
}

#[derive(Serialize)]
struct Found {
    url: String,
    title: String,
    place: String,
    kind: String,
    kind_letter: String,
    kind_class: &'static str,
    status: String,
    snippet: Vec<Part>,
    tags: Vec<String>,
}

#[derive(Serialize)]
struct Part {
    text: String,
    matched: bool,
}

// What `/search/results` answers: the server's docs, and beside them the
// mail, tasks and skills the viewer may open, each its own group. Old
// stores' hits are read only and never mix with the server's docs.
#[derive(Serialize, Default)]
struct Results {
    // The tags whose name starts with the `#name` being typed last.
    tags: Vec<TagFound>,
    hits: Vec<Found>,
    legacy: Vec<Found>,
    mail: Vec<Found>,
    tasks: Vec<Found>,
    skills: Vec<Found>,
    // The signed-in person's own notes, found only under the Notes chip.
    notes: Vec<Found>,
}

// A tag the palette offers while a `#name` is typed, with how many docs
// and tasks the viewer may read carry it.
#[derive(Serialize)]
struct TagFound {
    name: String,
    description: String,
    docs: usize,
    tasks: usize,
}

// Tags offered at most, beside the other groups.
const TAG_LIMIT: usize = 8;

// The tag being typed: the search's last word, when it starts with #.
fn typing_tag(text: &str) -> Option<&str> {
    text.split_whitespace().last()?.strip_prefix('#')
}

// The approved tags whose name or an alias starts with `partial`, the most
// used first, and whether `partial` is a whole tag or alias already.
fn suggest_tags(
    app: &App,
    viewer: &Viewer,
    partial: &str,
) -> ag_core::Result<(Vec<TagFound>, bool)> {
    let partial = partial.to_lowercase();
    let mut whole = false;
    let mut found: Vec<TagFound> = Vec::new();
    for tag in super::api::tags::list_tags(app, viewer)? {
        if tag.state != TagState::Approved {
            continue;
        }
        let names = std::iter::once(&tag.name).chain(&tag.aliases);
        let mut starts = false;
        for name in names {
            whole |= *name == partial;
            starts |= name.starts_with(&partial);
        }
        if starts {
            found.push(TagFound {
                name: tag.name,
                description: tag.description,
                docs: tag.docs,
                tasks: tag.tasks,
            });
        }
    }
    found.sort_by(|a, b| {
        (b.docs + b.tasks)
            .cmp(&(a.docs + a.tasks))
            .then_with(|| a.name.cmp(&b.name))
    });
    found.truncate(TAG_LIMIT);
    Ok((found, whole))
}

fn found(h: search::Hit) -> Found {
    let kind = view::kind(&h.kind);
    Found {
        place: h.place(),
        url: h.url,
        title: h.title,
        kind: kind.label,
        kind_letter: kind.letter,
        kind_class: kind.class,
        status: h.status.replace('_', " "),
        tags: h.tags,
        snippet: h
            .snippet
            .into_iter()
            .map(|s| Part {
                text: s.text,
                matched: s.matched,
            })
            .collect(),
    }
}

// Which group of results a search wants: `kind` in the query.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Want {
    All,
    Docs,
    Mail,
    Tasks,
    Skills,
    // A person's own notes: never part of All, which is shared search.
    Notes,
}

impl Want {
    fn parse(text: &str) -> Option<Want> {
        Some(match text.trim() {
            "" | "all" => Want::All,
            "docs" => Want::Docs,
            "mail" => Want::Mail,
            "tasks" => Want::Tasks,
            "skills" => Want::Skills,
            "notes" => Want::Notes,
            _ => return None,
        })
    }

    // How many of a group to find: a few beside the others, more alone.
    fn limit(self, group: Want) -> usize {
        if self == group {
            SEARCH_LIMIT
        } else if self == Want::All && group != Want::Notes {
            if group == Want::Docs {
                DOCS_BESIDE
            } else {
                GROUP_LIMIT
            }
        } else {
            0
        }
    }
}

// Each group beside the others holds this many hits at most, and docs
// this many.
const GROUP_LIMIT: usize = 5;
const DOCS_BESIDE: usize = 10;
// How much of a text a snippet shows around the first match, in letters.
const SNIPPET_BEFORE: usize = 40;
const SNIPPET_LENGTH: usize = 160;
const TITLE_LENGTH: usize = 90;
// A SKILL.md larger than this is not read for its description.
const MAX_SKILL_FILE: u64 = 256 * 1024;

// The words of a search, lowercased letter by letter for matching.
fn words_of(text: &str) -> Vec<Vec<char>> {
    text.split_whitespace()
        .take(8)
        .map(|w| w.chars().map(lower).collect())
        .collect()
}

fn lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

// Where a word starts in `hay` at or after `from`.
fn position(hay: &[char], word: &[char], from: usize) -> Option<usize> {
    if word.is_empty() || word.len() > hay.len() {
        return None;
    }
    (from..=hay.len() - word.len()).find(|&i| hay[i..i + word.len()] == *word)
}

fn holds_all(text: &str, words: &[Vec<char>]) -> bool {
    let hay: Vec<char> = text.chars().map(lower).collect();
    words.iter().all(|w| position(&hay, w, 0).is_some())
}

// A short piece of `text` on one line around the first word it holds,
// with the words marked; the start of the text when it holds none.
fn snippet(text: &str, words: &[Vec<char>]) -> Vec<Part> {
    let flat: Vec<char> = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .collect();
    let hay: Vec<char> = flat.iter().copied().map(lower).collect();
    let first = words.iter().filter_map(|w| position(&hay, w, 0)).min();
    let start = first.map_or(0, |at| at.saturating_sub(SNIPPET_BEFORE));
    let end = (start + SNIPPET_LENGTH).min(flat.len());
    let mut parts: Vec<Part> = Vec::new();
    let mut push = |text: String, matched: bool| {
        if text.is_empty() {
            return;
        }
        match parts.last_mut() {
            Some(last) if last.matched == matched => last.text.push_str(&text),
            _ => parts.push(Part { text, matched }),
        }
    };
    if start > 0 {
        push("…".to_string(), false);
    }
    let mut at = start;
    while at < end {
        let hit = words
            .iter()
            .filter(|w| !w.is_empty() && at + w.len() <= end && hay[at..at + w.len()] == **w)
            .map(Vec::len)
            .max();
        match hit {
            Some(len) => {
                push(flat[at..at + len].iter().collect(), true);
                at += len;
            }
            None => {
                push(flat[at].to_string(), false);
                at += 1;
            }
        }
    }
    if end < flat.len() {
        push("…".to_string(), false);
    }
    parts
}

// The first line of a text with something on it, cut to fit a title.
fn first_line(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty());
    let line = line.unwrap_or_default();
    if line.chars().count() <= TITLE_LENGTH {
        return line.to_string();
    }
    let mut cut: String = line.chars().take(TITLE_LENGTH - 1).collect();
    cut.push('…');
    cut
}

fn encode(part: &str) -> String {
    percent_encoding::utf8_percent_encode(part, percent_encoding::NON_ALPHANUMERIC).to_string()
}

// A message, opened in its room's channel on the mail page.
fn mail_found(m: &Message, words: &[Vec<char>]) -> Found {
    let title = first_line(&m.body);
    let flat = m.body.split_whitespace().collect::<Vec<_>>().join(" ");
    Found {
        url: format!(
            "/p/{}/mail?room={}&channel={}&m={}",
            m.project,
            encode(&m.room),
            encode(&m.channel),
            m.id
        ),
        title: if title.is_empty() {
            format!("Message #{}", m.id)
        } else {
            title.clone()
        },
        place: format!("{}/{} {}", m.project, m.room, channel_label(m)),
        kind: "mail".to_string(),
        kind_letter: "M".to_string(),
        kind_class: "k6",
        status: m.author.clone(),
        tags: Vec::new(),
        snippet: if flat == title {
            Vec::new()
        } else {
            snippet(&m.body, words)
        },
    }
}

fn task_found(t: &Task, words: &[Vec<char>]) -> Found {
    Found {
        url: format!("/p/{}/tasks/{}", t.project, t.id),
        title: format!("#{} {}", t.id, t.title),
        place: t.project.clone(),
        kind: "task".to_string(),
        kind_letter: "T".to_string(),
        kind_class: "k2",
        status: t.state.as_str().to_string(),
        tags: t.tags.clone(),
        snippet: if t.body.trim().is_empty() {
            Vec::new()
        } else {
            snippet(&t.body, words)
        },
    }
}

// The mail and tasks of an ag server that the viewer may open. Mail is
// for people, as on the mail page; an agent's token finds none.
fn mail_and_tasks(
    app: &App,
    viewer: &Viewer,
    text: &str,
    want: Want,
    out: &mut Results,
) -> ag_core::Result<()> {
    let mode = &app.server;
    let Some(by) = &viewer.0 else {
        return Ok(());
    };
    let words = words_of(text);
    let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
    let mail_limit = want.limit(Want::Mail);
    if mail_limit > 0 && by.agent.is_none() {
        out.mail = db
            .search_mail(by, text, mail_limit)?
            .iter()
            .map(|m| mail_found(m, &words))
            .collect();
    }
    let task_limit = want.limit(Want::Tasks);
    if task_limit > 0 {
        out.tasks = db
            .search_tasks(by, text, task_limit)?
            .iter()
            .map(|t| task_found(t, &words))
            .collect();
    }
    Ok(())
}

// A skill's description, read from its SKILL.md alone.
fn description(dir: &std::path::Path, name: &str) -> String {
    let path = dir.join(name).join("SKILL.md");
    let small = std::fs::symlink_metadata(&path)
        .is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_SKILL_FILE);
    if !small {
        return String::new();
    }
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| hub::name_and_description(&text).1)
        .unwrap_or_default()
}

// The hub's skills and those of the projects the viewer reads whose name
// or description holds every word, hub first.
fn skills(app: &App, viewer: &Viewer, text: &str, limit: usize) -> ag_core::Result<Vec<Found>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let words = words_of(text);
    if words.is_empty() {
        return Ok(Vec::new());
    }
    let reach = app.reach(viewer)?;
    let projects = reach.readable(ag_core::docs::projects(&app.home)?);
    let scopes = std::iter::once(None).chain(projects.iter().map(|p| Some(p.as_str())));
    let mut out = Vec::new();
    for project in scopes {
        let scope = match project {
            Some(p) => Scope::Project(p),
            None => Scope::User,
        };
        let dir = kit::skills_dir(&app.home, scope);
        for name in ag_core::skills::listed(&dir).unwrap_or_default().names {
            let about = description(&dir, &name);
            if !holds_all(&format!("{name} {about}"), &words) {
                continue;
            }
            out.push(Found {
                url: super::skills::skill_href(project, &name),
                place: project.unwrap_or("hub").to_string(),
                kind: "skill".to_string(),
                kind_letter: "S".to_string(),
                kind_class: "k4",
                status: String::new(),
                tags: Vec::new(),
                snippet: snippet(&about, &words),
                title: name,
            });
            if out.len() == limit {
                return Ok(out);
            }
        }
    }
    Ok(out)
}

// The person's own notes that hold every word of the search and carry its
// `#tags`. An agent's token finds none: its person's notes reach it only
// by a reference.
fn notes_found(app: &App, viewer: &Viewer, text: &str) -> ag_core::Result<Vec<Found>> {
    let Some(by) = viewer.0.as_ref().filter(|a| a.agent.is_none()) else {
        return Ok(Vec::new());
    };
    let (words, tags) = super::api::notes::search_words(text);
    let tags = super::api::notes::tags_meant(app, &tags)?;
    if words.trim().is_empty() && tags.is_empty() {
        return Ok(Vec::new());
    }
    let marked = words_of(&words);
    let hits = ag_core::notes::index::search(&app.home, by.person_id, &words, &tags, SEARCH_LIMIT)?;
    Ok(hits
        .into_iter()
        .map(|h| {
            let meta = &h.row.meta;
            let place = if meta.source.is_empty() {
                format!("[[{}]]", h.row.name)
            } else {
                format!("[[{}]] · {}", h.row.name, meta.source)
            };
            Found {
                url: super::notes_page::note_href(&h.row.name),
                title: if meta.title.is_empty() {
                    h.row.name.clone()
                } else {
                    meta.title.clone()
                },
                place,
                kind: "note".to_string(),
                kind_letter: "N".to_string(),
                kind_class: "k5",
                status: String::new(),
                tags: meta.tags.clone(),
                snippet: snippet(&h.snippet, &marked),
            }
        })
        .collect())
}

// Everything a palette search finds, off the async workers since the
// index and the server's database are SQLite.
async fn results(
    app: &Arc<App>,
    viewer: Viewer,
    text: &str,
    want: Want,
    legacy_only: bool,
) -> ag_core::Result<Results> {
    let app = app.clone();
    let text = text.trim().to_string();
    tokio::task::spawn_blocking(move || {
        let mut out = Results::default();
        if want == Want::Notes {
            if !legacy_only {
                out.notes = notes_found(&app, &viewer, &text)?;
            }
            return Ok(out);
        }
        // A `#name` typed last offers the tags that start so. Until it is a
        // whole tag it filters nothing, so the rest of the search still shows.
        let mut text = text;
        if let Some(partial) = typing_tag(&text).filter(|_| !legacy_only) {
            let (tags, whole) = suggest_tags(&app, &viewer, partial)?;
            out.tags = tags;
            if !whole {
                let words: Vec<&str> = text.split_whitespace().collect();
                text = words[..words.len() - 1].join(" ");
            }
        }
        let docs = want.limit(Want::Docs);
        if docs > 0 || legacy_only {
            let filter = search::Filter {
                hidden: app.reach(&viewer)?.hidden(),
                ..search::Filter::everything()
            };
            if !legacy_only {
                out.hits = app
                    .search(&text, docs, &filter)?
                    .into_iter()
                    .map(found)
                    .collect();
            }
            if !text.is_empty() {
                let limit = if legacy_only { SEARCH_LIMIT } else { docs };
                out.legacy = super::legacy::search(&app, &text, limit, &filter)
                    .into_iter()
                    .map(found)
                    .collect();
            }
        }
        if legacy_only || text.is_empty() {
            return Ok(out);
        }
        mail_and_tasks(&app, &viewer, &text, want, &mut out)?;
        out.skills = skills(&app, &viewer, &text, want.limit(Want::Skills))?;
        Ok(out)
    })
    .await
    .map_err(|e| ag_core::Error::new(e.to_string()))?
}

pub(super) async fn search_results(
    State(app): Shared,
    viewer: Viewer,
    Query(query): Query<SearchQuery>,
) -> Response {
    let legacy_only = query.within == "legacy";
    let Some(want) = Want::parse(&query.kind) else {
        let message = format!(
            "{:?} is not a kind to search: use all, docs, mail, tasks, skills or notes",
            query.kind
        );
        return (StatusCode::BAD_REQUEST, message).into_response();
    };
    match results(&app, viewer, &query.q, want, legacy_only).await {
        Ok(results) => axum::Json(results).into_response(),
        Err(e) => {
            let message = shown(&app.home, &e.to_string());
            (StatusCode::INTERNAL_SERVER_ERROR, message).into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{first_line, holds_all, snippet, words_of};

    fn shown(parts: &[super::Part]) -> String {
        parts
            .iter()
            .map(|p| {
                if p.matched {
                    format!("[{}]", p.text)
                } else {
                    p.text.clone()
                }
            })
            .collect()
    }

    #[test]
    fn a_snippet_marks_the_words_around_the_first_match() {
        let words = words_of("Zebra cross");
        assert_eq!(
            shown(&snippet("The zebra\ncrossing is ZEBRA-striped.", &words)),
            "The [zebra] [cross]ing is [ZEBRA]-striped."
        );
        let long = format!("{} zebra {}", "a".repeat(100), "b".repeat(300));
        let cut = shown(&snippet(&long, &words));
        assert!(cut.starts_with('…') && cut.ends_with('…'), "{cut}");
        assert!(cut.contains("[zebra]"), "{cut}");
        assert_eq!(
            shown(&snippet("Ünïcode çase", &words_of("ÇASE"))),
            "Ünïcode [çase]"
        );
        assert_eq!(shown(&snippet("nothing here", &words)), "nothing here");
    }

    #[test]
    fn every_word_must_be_there() {
        let words = words_of("review DIFF");
        assert!(holds_all("review: reads the diff", &words));
        assert!(!holds_all("review: reads the patch", &words));
    }

    #[test]
    fn a_title_is_the_first_line_with_text() {
        assert_eq!(first_line("\n\n  Hello there \nmore"), "Hello there");
        let long = "x".repeat(200);
        assert_eq!(first_line(&long).chars().count(), 90);
    }
}
