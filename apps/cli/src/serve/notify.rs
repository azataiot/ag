// What a person should hear about as it happens: unread mail that names
// them, and questions they may answer on the approvals page. The API's
// `/notify` answers with these, and `ag mail watch` turns each into a
// desktop notification. Each person's own settings decide what counts.

use super::{App, Viewer};
use ag_core::docs;
use ag_core::server::Actor;
use ag_core::server::db::{MailFilter, MailNotify, Notice, NoticeCursor, Notices, NotifyPrefs};

// How much of a message's text a notice carries.
const BODY_CHARS: usize = 240;
// How many messages one look reads per project, at most.
const PER_PROJECT: usize = 50;
// At most this many pages of one project's unread mail per check.
const MAX_PAGES: usize = 40;

// The person behind a request: notifications are theirs, never an agent's.
pub(super) fn person(viewer: &Viewer) -> ag_core::Result<&Actor> {
    match &viewer.0 {
        Some(actor) if actor.agent.is_none() => Ok(actor),
        Some(_) => Err(ag_core::Error::permission(
            "notifications are for people: an agent hears of its mail with ag mail",
        )),
        None => Err(ag_core::Error::permission("this request needs a token")),
    }
}

// What came for the viewer after `after`. With no cursor, nothing is old
// news yet: the answer only says where the cursor stands now.
pub(super) fn since(
    app: &App,
    viewer: &Viewer,
    after: Option<NoticeCursor>,
) -> ag_core::Result<Notices> {
    let by = person(viewer)?.clone();
    let mode = &app.server;
    // The cursor is read first, and nothing newer than it is told now, so
    // a message written during this look is told on the next one.
    let (now, prefs) = {
        let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
        (db.notice_cursor()?, db.notify_prefs(&by)?)
    };
    let Some(after) = after else {
        return Ok(Notices {
            cursor: now.to_string(),
            notices: Vec::new(),
            prefs,
        });
    };
    let notices = between(app, viewer, &by, prefs, after, now)?;
    Ok(Notices {
        cursor: NoticeCursor {
            mail: now.mail.max(after.mail),
            approval: now.approval.max(after.approval),
        }
        .to_string(),
        notices,
        prefs,
    })
}

// What came for `by` after `after` and up to `upto`, by their settings.
pub(super) fn between(
    app: &App,
    viewer: &Viewer,
    by: &Actor,
    prefs: NotifyPrefs,
    after: NoticeCursor,
    upto: NoticeCursor,
) -> ag_core::Result<Vec<Notice>> {
    let now = upto;
    let mut notices = Vec::new();
    if prefs.mail != MailNotify::Off && now.mail > after.mail {
        notices.extend(mail(app, viewer, by, prefs, after.mail, now.mail)?);
    }
    if prefs.approvals && now.approval > after.approval {
        let (open, _) = super::approvals::rows(app, viewer, None)?;
        for row in open {
            if !row.may_decide || row.id <= after.approval || row.id > now.approval {
                continue;
            }
            notices.push(Notice {
                kind: "approval".into(),
                id: row.id,
                title: if row.project.is_empty() {
                    format!("{} asks for your yes", row.asked_by.full)
                } else {
                    format!("{} asks for a yes in {}", row.asked_by.full, row.project)
                },
                body: clip(&row.what),
                path: match &row.doc {
                    Some(doc) => doc.href(),
                    None => super::approvals::href(row.id),
                },
                project: row.project,
                at: ag_core::server::db::now(),
            });
        }
    }
    notices.sort_by_key(|n| n.at);
    Ok(notices)
}

fn mail(
    app: &App,
    viewer: &Viewer,
    by: &Actor,
    prefs: NotifyPrefs,
    after: i64,
    upto: i64,
) -> ag_core::Result<Vec<Notice>> {
    let mode = &app.server;
    let reach = app.reach(viewer)?;
    let projects = reach.readable(docs::projects(&app.home)?);
    let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
    let mut found = Vec::new();
    for project in projects {
        // The inbox comes a page at a time, oldest first, and the "to me"
        // test runs after it, so page through the whole window: fifty
        // channel posts must not hide the one message addressed to them.
        let mut items = Vec::new();
        let mut from = after;
        for _ in 0..MAX_PAGES {
            let filter = MailFilter {
                unread: true,
                after: Some(from),
                limit: Some(PER_PROJECT),
                ..MailFilter::default()
            };
            // A project whose mail this person cannot read is skipped, not
            // an error for the rest.
            let Ok(page) = db.inbox(by, &project, &filter) else {
                break;
            };
            let full = page.len() == PER_PROJECT;
            let Some(last) = page.last().map(|i| i.message.id) else {
                break;
            };
            items.extend(page);
            if !full || last >= upto {
                break;
            }
            from = last;
        }
        for item in items {
            let m = &item.message;
            if m.id > upto {
                continue;
            }
            // "To me" is narrower than a receipt's addressed flag: an
            // agent's post to a whole channel is addressed to everyone in
            // it, the person too, and would ring for every step.
            let to_me = m.channel_kind == ag_core::server::db::ChannelKind::Direct
                || m.to
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(&by.person));
            if prefs.mail == MailNotify::Addressed && !(item.addressed && to_me) {
                continue;
            }
            // Never one's own message, in case a receipt names its writer.
            if m.author_kind == "person" && m.person.as_deref() == Some(by.person.as_str()) {
                continue;
            }
            let place = if m.channel_kind == ag_core::server::db::ChannelKind::Direct {
                m.room.clone()
            } else {
                format!("{} #{}", m.room, m.channel)
            };
            let what = match m.kind {
                ag_core::server::db::MessageKind::Task => "A task from",
                _ => "Mail from",
            };
            found.push(Notice {
                kind: "mail".into(),
                id: m.id,
                title: format!("{what} {} in {}", m.author, place),
                body: clip(&m.body),
                path: format!("/p/{}/mail?m={}", m.project, m.id),
                project: m.project.clone(),
                at: m.created_at,
            });
        }
    }
    Ok(found)
}

// The start of a text on one line, short enough for a notification.
fn clip(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= BODY_CHARS {
        return flat;
    }
    let mut out: String = flat.chars().take(BODY_CHARS - 1).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::clip;

    #[test]
    fn a_notice_body_is_one_short_line() {
        assert_eq!(clip("Fix\n\n the  login"), "Fix the login");
        let long = "word ".repeat(100);
        let clipped = clip(&long);
        assert_eq!(clipped.chars().count(), 240);
        assert!(clipped.ends_with('…'));
    }
}
