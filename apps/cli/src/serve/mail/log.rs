// A room's captain's log in the browser: what the room decided, the rules
// it keeps and what it waits on, beside its conversations. People read it,
// add entries, and pin, strike and confirm what the lead wrote. Every write
// is a form post from this site's own pages, made as the signed-in person.

use super::super::{App, Shared, Viewer, blocking, home_crumb, project_crumb, render, same_origin};
use super::{View, foreign, in_project, no_server, person, room_badge};
use crate::view::{self, Ago, Badge, Crumb, Layout};
use ag_core::ErrorKind;
use ag_core::server::Actor;
use ag_core::server::db::{
    Db, LogEntry, LogKind, LogState, MAX_LOG_ACTIVE, MAX_LOG_ENTRY, NewLogEntry, RoomLog,
    RoomState, log_entry_number, parse_log_entry_number,
};
use askama::Template;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;
use std::collections::HashMap;

// A mail an entry rests on, and where to read it.
pub(in crate::serve) struct Cite {
    id: i64,
    href: String,
}

pub(in crate::serve) struct EntryRow {
    id: i64,
    number: String,
    kind: &'static str,
    text: String,
    author: String,
    // person, agent with who started it, or server.
    author_note: String,
    by_person: bool,
    when: Ago,
    cites: Vec<Cite>,
    replaces: Vec<String>,
    replaced_by: Option<String>,
    pinned: bool,
    // A rule an agent wrote that no person confirmed yet: it does not bind.
    waiting: bool,
    confirmed_by: Option<String>,
    active: bool,
    // closed, struck or superseded, by whom, why and when.
    state: &'static str,
    state_by: Option<String>,
    state_note: Option<String>,
    state_when: Option<Ago>,
}

#[derive(Template)]
#[template(path = "mail-log.html")]
struct LogPage {
    layout: Layout,
    project: String,
    room: String,
    purpose: String,
    badge: Badge,
    mail_href: String,
    // The room takes no new entries: archived.
    archived: bool,
    pinned: Vec<EntryRow>,
    rules: Vec<EntryRow>,
    open: Vec<EntryRow>,
    decisions: Vec<EntryRow>,
    history: Vec<EntryRow>,
    active: usize,
    waiting: usize,
    max_active: usize,
    max_entry: usize,
    may_write: bool,
    may_judge: bool,
    // The add form, filled from "Log this" on a mail.
    cite: String,
    kind: String,
    text: String,
    // A strike or close the server turned down: its form opens again
    // on the entry, with the note as it was typed.
    note_for: i64,
    note_action: String,
    note: String,
    error: Option<String>,
}

#[derive(Deserialize, Default)]
pub(in crate::serve) struct LogQuery {
    // A mail to cite in the add form.
    #[serde(default)]
    cite: Option<String>,
}

#[derive(Deserialize, Default)]
pub(in crate::serve) struct EntryForm {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    cites: String,
    // Why it is struck, or how an open item ended.
    #[serde(default)]
    note: String,
}

// "#412, 415 #9" as mail numbers.
fn cite_list(text: &str) -> ag_core::Result<Vec<i64>> {
    text.split(|c: char| c == ',' || c.is_whitespace())
        .filter(|w| !w.is_empty())
        .map(|w| {
            w.trim_start_matches('#')
                .parse::<i64>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| {
                    ag_core::Error::invalid(format!(
                        "{w:?} is not a mail number: cite mails as #412"
                    ))
                })
        })
        .collect()
}

fn author_note(entry: &LogEntry) -> String {
    match (entry.author_kind.as_str(), &entry.person) {
        ("person", _) => "person".to_string(),
        ("agent", Some(person)) if person != &entry.author => {
            format!("agent, started by {person}")
        }
        ("agent", _) => "agent".to_string(),
        _ => "server".to_string(),
    }
}

fn entry_row(
    now: i64,
    project: &str,
    room: &str,
    rooms: &HashMap<i64, String>,
    entry: &LogEntry,
) -> EntryRow {
    let mail = in_project(project);
    EntryRow {
        id: entry.id,
        number: log_entry_number(entry.id),
        kind: entry.kind.as_str(),
        text: entry.text.clone(),
        author: entry.author.clone(),
        author_note: author_note(entry),
        by_person: entry.by_person(),
        when: view::ago(now, entry.created_at),
        cites: entry
            .cites
            .iter()
            .map(|&id| Cite {
                id,
                href: format!(
                    "{}#m{id}",
                    View {
                        m: Some(id),
                        // The mail's own room: a cite can reach
                        // mail that was sent in another room.
                        ..mail.to(
                            Some(rooms.get(&id).map(String::as_str).unwrap_or(room)),
                            None,
                            None
                        )
                    }
                    .href()
                ),
            })
            .collect(),
        replaces: entry
            .supersedes
            .iter()
            .map(|&n| log_entry_number(n))
            .collect(),
        replaced_by: entry.superseded_by.map(log_entry_number),
        pinned: entry.pinned,
        waiting: !entry.binds(),
        confirmed_by: entry
            .confirmed_by
            .clone()
            .filter(|_| entry.kind == LogKind::Rule && !entry.by_person()),
        active: entry.active(),
        state: entry.state.as_str(),
        state_by: entry.state_by.clone(),
        state_note: entry.state_note.clone(),
        state_when: entry.state_at.map(|at| view::ago(now, at)),
    }
}

// A path segment keeps the characters names use, so a room's log reads
// /rooms/sanduq-search/log and not sanduq%2Dsearch.
const SEGMENT: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

fn log_path(project: &str, room: &str) -> String {
    let enc = |s: &str| percent_encoding::utf8_percent_encode(s, SEGMENT).to_string();
    format!("/p/{}/mail/rooms/{}/log", enc(project), enc(room))
}

#[derive(Default)]
struct Filled {
    cite: String,
    kind: String,
    text: String,
    note_for: i64,
    note_action: String,
    note: String,
}

fn render_log(
    app: &App,
    viewer: &Viewer,
    project: &str,
    room: &str,
    filled: Filled,
    error: Option<String>,
) -> Response {
    let Some(mode) = &app.server else {
        return no_server(app);
    };
    let by = match person(viewer) {
        Ok(by) => by.clone(),
        Err((status, why)) => return app.fail(status, why),
    };
    let built = (|| -> ag_core::Result<LogPage> {
        let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
        let found = db.room(&by, project, room)?;
        if found.state == RoomState::Deleted {
            return Err(ag_core::Error::not_found(format!(
                "no room {room} in {project}"
            )));
        }
        let log: RoomLog = db.room_log(&by, project, room, true)?;
        let unread = db.unread_mail(&by, project).unwrap_or(0);
        let cited: Vec<i64> = log
            .entries
            .iter()
            .flat_map(|e| e.cites.iter().copied())
            .collect();
        let rooms = db.cited_rooms(project, &cited)?;
        drop(db);
        let now = view::now();
        let (mut pinned, mut rules, mut open, mut decisions, mut history) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for entry in &log.entries {
            let row = entry_row(now, project, room, &rooms, entry);
            if entry.state != LogState::Active {
                history.push((entry.state_at.unwrap_or(entry.created_at), row));
            } else if entry.pinned {
                pinned.push(row);
            } else {
                match entry.kind {
                    LogKind::Rule => rules.push(row),
                    LogKind::Open => open.push(row),
                    _ => decisions.push(row),
                }
            }
        }
        // The history reads newest change first: by when the entry was
        // struck, closed or replaced, the later entry first on a tie.
        history.sort_by_key(|(at, r)| std::cmp::Reverse((*at, r.id)));
        let history: Vec<EntryRow> = history.into_iter().map(|(_, r)| r).collect();
        let waiting = pinned
            .iter()
            .chain(rules.iter())
            .filter(|r| r.waiting)
            .count();
        let mail_href = in_project(project).to(Some(room), None, None).href();
        let layout = Layout::new(
            &format!("{room}'s log"),
            vec![
                home_crumb(),
                project_crumb(project),
                Crumb::link("Mail", in_project(project).href()),
                Crumb::link(room, mail_href.clone()),
                Crumb::here("Log"),
            ],
        )
        .with_section("mail")
        .with_badge(unread as usize);
        Ok(LogPage {
            layout,
            project: project.to_string(),
            room: room.to_string(),
            purpose: found.purpose.clone(),
            badge: room_badge(found.state),
            mail_href,
            archived: found.state == RoomState::Archived,
            pinned,
            rules,
            open,
            decisions,
            history,
            active: log.active,
            waiting,
            max_active: MAX_LOG_ACTIVE,
            max_entry: MAX_LOG_ENTRY,
            may_write: log.may_write,
            may_judge: log.may_judge,
            cite: filled.cite,
            kind: filled.kind,
            text: filled.text,
            note_for: filled.note_for,
            note_action: filled.note_action,
            note: filled.note,
            error: error.clone(),
        })
    })();
    match built {
        Ok(page) => {
            let mut response = render(page);
            if error.is_some() {
                *response.status_mut() = StatusCode::CONFLICT;
            }
            response
        }
        Err(e) => app.fail_error(&e),
    }
}

pub(in crate::serve) async fn page(
    State(app): Shared,
    viewer: Viewer,
    Path((project, room)): Path<(String, String)>,
    Query(query): Query<LogQuery>,
) -> Response {
    let cite = query
        .cite
        .as_deref()
        .and_then(|c| c.trim_start_matches('#').parse::<i64>().ok())
        .filter(|n| *n > 0)
        .map(|n| format!("#{n}"))
        .unwrap_or_default();
    let filled = Filled {
        kind: if cite.is_empty() { "" } else { "decision" }.to_string(),
        cite,
        ..Filled::default()
    };
    blocking(move || render_log(&app, &viewer, &project, &room, filled, None)).await
}

// Runs one change to the log as the signed-in person and goes back to the
// log at the entry; a change the server refuses shows the page again with
// why, and with what was typed.
fn change<F>(
    app: &App,
    viewer: &Viewer,
    project: &str,
    room: &str,
    filled: Filled,
    act: F,
) -> Response
where
    F: FnOnce(&Db, &Actor) -> ag_core::Result<i64>,
{
    let Some(mode) = &app.server else {
        return no_server(app);
    };
    let by = match person(viewer) {
        Ok(by) => by.clone(),
        Err((status, why)) => return app.fail(status, why),
    };
    let done = {
        let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
        act(&db, &by)
    };
    match done {
        Ok(id) => Redirect::to(&format!("{}#L{id}", log_path(project, room))).into_response(),
        Err(e)
            if matches!(
                e.kind(),
                ErrorKind::Conflict | ErrorKind::Invalid | ErrorKind::Permission
            ) =>
        {
            let why = super::super::shown(&app.home, &e.to_string());
            render_log(app, viewer, project, room, filled, Some(why))
        }
        Err(e) => app.fail_error(&e),
    }
}

// A person adds an entry: a decision, a rule or an open item.
pub(in crate::serve) async fn add(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((project, room)): Path<(String, String)>,
    Form(form): Form<EntryForm>,
) -> Response {
    if !same_origin(&headers, &app.listen) {
        return foreign();
    }
    blocking(move || {
        let filled = Filled {
            cite: form.cites.clone(),
            kind: form.kind.clone(),
            text: form.text.clone(),
            ..Filled::default()
        };
        change(&app, &viewer, &project, &room, filled, |db, by| {
            let entry = db.add_log_entry(
                by,
                &project,
                &room,
                &NewLogEntry {
                    kind: form.kind.trim().to_string(),
                    text: form.text.trim_end().to_string(),
                    cites: cite_list(&form.cites)?,
                },
            )?;
            Ok(entry.id)
        })
    })
    .await
}

// Pin, unpin, strike, confirm or close one entry.
pub(in crate::serve) async fn on_entry(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((project, id, action)): Path<(String, String, String)>,
    Form(form): Form<EntryForm>,
) -> Response {
    if !same_origin(&headers, &app.listen) {
        return foreign();
    }
    let Some(id) = parse_log_entry_number(&id) else {
        return app.fail(StatusCode::NOT_FOUND, "no such log entry");
    };
    blocking(move || {
        // The room the entry is in, to come back to.
        let room = {
            let Some(mode) = &app.server else {
                return no_server(&app);
            };
            let by = match person(&viewer) {
                Ok(by) => by.clone(),
                Err((status, why)) => return app.fail(status, why),
            };
            let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
            match db.log_entry_room(&by, &project, id) {
                Ok(room) => room,
                Err(e) => return app.fail_error(&e),
            }
        };
        let filled = Filled {
            note_for: id,
            note_action: action.clone(),
            note: form.note.clone(),
            ..Filled::default()
        };
        let note = form.note.trim().to_string();
        let act = |db: &Db, by: &Actor| -> ag_core::Result<i64> {
            match action.as_str() {
                "pin" => db.pin_log_entry(by, &project, id, true),
                "unpin" => db.pin_log_entry(by, &project, id, false),
                "strike" => db.strike_log_entry(by, &project, id, &note),
                "confirm" => db.confirm_log_entry(by, &project, id),
                "close" => db.close_log_entry(by, &project, id, &note),
                _ => Err(ag_core::Error::not_found(
                    "no such action: pin, unpin, strike, confirm or close",
                )),
            }
            .map(|e| e.id)
        };
        change(&app, &viewer, &project, &room, filled, act)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_path_keeps_the_dashes_in_a_rooms_name() {
        assert_eq!(
            log_path("demo", "sanduq-search"),
            "/p/demo/mail/rooms/sanduq-search/log"
        );
        assert_eq!(log_path("demo", "a b"), "/p/demo/mail/rooms/a%20b/log");
    }

    #[test]
    fn cites_read_as_mail_numbers_with_or_without_their_mark() {
        assert_eq!(cite_list("#412, 415 #9").unwrap(), vec![412, 415, 9]);
        assert!(cite_list("").unwrap().is_empty());
        assert!(cite_list("#abc").is_err());
        assert!(cite_list("#0").is_err());
    }
}
