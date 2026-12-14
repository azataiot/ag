// The secrets page and the admin page of an ag server's console.
//
// The secrets page lists, for each scope the viewer may write in, the names
// of its secrets by layer, who wrote the newest version, the versions a
// rotation still has to seal again, and the latest reads. It never shows a
// value: the server holds ciphertext only.
//
// The admin page shows the people of the server, the viewer's own tokens,
// who reaches the projects the viewer reads, the devices that secrets are
// sealed to, and the log of writes. It changes nothing: people, tokens and
// access are managed with `ag server` on the host, and devices with
// `ag devices` on a machine.

use super::{App, Shared, Viewer, blocking, home_crumb, render};
use crate::view::{self, Ago, Badge, Crumb, Layout};
use ag_core::server::Actor;
use ag_core::server::db::{
    Db, Device, DeviceKind, Level, Reach, SecretKind, SecretScope, SecretVersion,
};
use askama::Template;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use std::collections::BTreeMap;

const READS_SHOWN: usize = 30;
const EVENTS_SHOWN: usize = 100;

pub(crate) struct SecretRow {
    pub(crate) env: String,
    pub(crate) name: String,
    pub(crate) badge: Badge,
    pub(crate) versions: usize,
    pub(crate) by: String,
    pub(crate) when: Ago,
}

pub(super) struct ReadRow {
    pub(super) who: String,
    pub(super) machine: String,
    pub(super) env: String,
    pub(super) names: String,
    pub(super) approval: Option<i64>,
    pub(super) when: Ago,
}

pub(super) struct ScopeRow {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) href: Option<String>,
    pub(super) secrets: Vec<SecretRow>,
    pub(super) stale: usize,
    pub(super) reads: Vec<ReadRow>,
}

#[derive(Template)]
#[template(path = "secrets.html")]
struct SecretsPage {
    layout: Layout,
    scopes: Vec<ScopeRow>,
}

pub(super) struct PersonRow {
    pub(super) name: String,
    pub(super) since: Ago,
    pub(super) devices: usize,
    pub(super) tokens: usize,
}

pub(super) struct TokenRow {
    pub(super) id: i64,
    pub(super) label: String,
    pub(super) badge: Badge,
    pub(super) made: Ago,
}

pub(super) struct GrantRow {
    pub(super) project: String,
    pub(super) person: String,
    pub(super) level: &'static str,
    pub(super) removed: bool,
}

pub(super) struct DeviceRow {
    pub(super) id: i64,
    pub(super) label: String,
    pub(super) kind: &'static str,
    pub(super) badge: Badge,
    pub(super) fingerprint: String,
    pub(super) vouched: String,
    pub(super) made: Ago,
}

pub(super) struct EventRow {
    pub(super) actor: String,
    pub(super) action: String,
    pub(super) target: String,
    pub(super) when: Ago,
}

#[derive(Template)]
#[template(path = "admin.html")]
struct AdminPage {
    layout: Layout,
    people: Vec<PersonRow>,
    tokens: Vec<TokenRow>,
    grants: Vec<GrantRow>,
    devices: Vec<DeviceRow>,
    events: Vec<EventRow>,
}

fn kind_badge(kind: SecretKind) -> Badge {
    let (label, class) = match kind {
        SecretKind::Value => ("value", "ok"),
        SecretKind::File => ("file", "ok"),
        SecretKind::Deleted => ("deleted", "no"),
        SecretKind::Pin => ("older version in use", "attn"),
    };
    Badge {
        label: label.to_string(),
        class,
    }
}

// One row per name of a layer: the newest version says what is in use,
// a pin that an older version is, a delete that the name is gone.
pub(crate) fn secret_rows(versions: &[SecretVersion], now: i64) -> Vec<SecretRow> {
    let mut by_name: BTreeMap<(&str, &str), Vec<&SecretVersion>> = BTreeMap::new();
    for v in versions {
        by_name.entry((&v.env, &v.name)).or_default().push(v);
    }
    by_name
        .into_iter()
        .filter_map(|((env, name), mut all)| {
            all.sort_by(|a, b| a.version.cmp(&b.version));
            let newest = *all.last()?;
            Some(SecretRow {
                env: env.to_string(),
                name: name.to_string(),
                badge: kind_badge(newest.kind),
                versions: all
                    .iter()
                    .filter(|v| matches!(v.kind, SecretKind::Value | SecretKind::File))
                    .count(),
                by: newest.device_name.clone(),
                when: view::ago(now, newest.created_at),
            })
        })
        .collect()
}

// The scopes the viewer may read secrets of: their own global secrets, and
// each project they write in.
fn scopes(app: &App, actor: &Actor, reach: &Reach) -> ag_core::Result<Vec<SecretScope>> {
    let mut out = vec![SecretScope::person(&actor.person)?];
    for project in reach.readable(ag_core::docs::projects(&app.home)?) {
        if reach.can(&project, Level::Write) {
            out.push(SecretScope::project(&project)?);
        }
    }
    Ok(out)
}

fn scope_rows(app: &App, viewer: &Viewer) -> ag_core::Result<Vec<ScopeRow>> {
    let (Some(mode), Some(actor)) = (&app.server, &viewer.0) else {
        return Ok(Vec::new());
    };
    let reach = app.reach(viewer)?;
    let wanted = scopes(app, actor, &reach)?;
    let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
    let now = view::now();
    let mut rows = Vec::new();
    for scope in wanted {
        let listed = db.list_secrets(actor, &scope, None)?;
        let reads = db.reads_of(actor, &scope, READS_SHOWN)?;
        if listed.versions.is_empty() && reads.is_empty() {
            continue;
        }
        let stale = db.stale_versions(&scope)?.len();
        let (title, href) = match &scope {
            SecretScope::Project(p) => (p.clone(), Some(format!("/p/{p}"))),
            SecretScope::Person(_) => ("Your global secrets".to_string(), None),
        };
        rows.push(ScopeRow {
            id: scope.to_string().replace('/', "-"),
            title,
            href,
            secrets: secret_rows(&listed.versions, now),
            stale,
            reads: reads
                .into_iter()
                .map(|r| ReadRow {
                    who: r.actor,
                    machine: r.machine,
                    env: r.env,
                    names: r.names.join(", "),
                    approval: r.approval,
                    when: view::ago(now, r.at),
                })
                .collect(),
        });
    }
    Ok(rows)
}

fn server_only(app: &App, what: &str) -> Option<Response> {
    app.server.is_none().then(|| {
        app.fail(
            StatusCode::NOT_FOUND,
            &format!("{what} live on an ag server, and this is a store's web view"),
        )
    })
}

pub(super) async fn secrets(State(app): Shared, viewer: Viewer) -> Response {
    blocking(move || {
        if let Some(refused) = server_only(&app, "secrets") {
            return refused;
        }
        let scopes = match scope_rows(&app, &viewer) {
            Ok(found) => found,
            Err(e) => return app.fail_error(&e),
        };
        let layout = Layout::new("Secrets", vec![home_crumb(), Crumb::here("Secrets")])
            .with_section("secrets");
        render(SecretsPage { layout, scopes })
    })
    .await
}

fn device_row(d: &Device, now: i64) -> DeviceRow {
    let vouched = d
        .vouched
        .iter()
        .map(|s| s.by_name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let badge = if d.revoked_at.is_some() {
        Badge {
            label: "revoked".to_string(),
            class: "no",
        }
    } else {
        Badge {
            label: "live".to_string(),
            class: "ok",
        }
    };
    DeviceRow {
        id: d.id,
        label: d.label(),
        kind: match d.kind {
            DeviceKind::Device => "machine",
            DeviceKind::Recovery => "recovery key",
        },
        badge,
        fingerprint: ag_core::secrets::device::fingerprint(&d.signer)
            .unwrap_or_else(|_| "unknown".to_string()),
        vouched,
        made: view::ago(now, d.created_at),
    }
}

// An event names a project first in its target ("app/run-3", "app#a2",
// "app@room"), or a person, a device or a runner. Events of a project the
// viewer does not read stay off the page.
fn event_shown(target: &str, reach: &Reach, projects: &[String]) -> bool {
    let head = target
        .split(['/', '#', '@'])
        .next()
        .unwrap_or(target)
        .trim_start_matches("p/");
    !projects.iter().any(|p| p == head) || reach.reads(head)
}

fn admin_page(app: &App, viewer: &Viewer) -> ag_core::Result<AdminPage> {
    let (Some(mode), Some(actor)) = (&app.server, &viewer.0) else {
        return Err(ag_core::Error::permission("sign in to see the admin page"));
    };
    let reach = app.reach(viewer)?;
    let projects = ag_core::docs::projects(&app.home)?;
    let readable = reach.readable(projects.clone());
    let db: std::sync::MutexGuard<'_, Db> = mode.db.lock().unwrap_or_else(|e| e.into_inner());
    let now = view::now();
    let all_devices = db.devices(true)?;
    let tokens = db.tokens()?;
    let live =
        |t: &&ag_core::server::db::TokenInfo| !t.revoked && t.expires_at.is_none_or(|at| at > now);
    let people = db
        .people()?
        .into_iter()
        .map(|p| PersonRow {
            devices: all_devices
                .iter()
                .filter(|d| d.person == p.name && d.revoked_at.is_none())
                .count(),
            tokens: tokens
                .iter()
                .filter(live)
                .filter(|t| t.person == p.name && t.session.is_none())
                .count(),
            since: view::ago(now, p.created_at),
            name: p.name,
        })
        .collect();
    let own_tokens = tokens
        .iter()
        .filter(|t| t.person == actor.person && t.session.is_none())
        .rev()
        .map(|t| {
            let (label, class) = if t.revoked {
                ("revoked", "no")
            } else if !live(&t) {
                ("expired", "no")
            } else {
                ("live", "ok")
            };
            TokenRow {
                id: t.id,
                label: t.label.clone(),
                badge: Badge {
                    label: label.to_string(),
                    class,
                },
                made: view::ago(now, t.created_at),
            }
        })
        .collect();
    let grants = db
        .grants(None)?
        .into_iter()
        .filter(|g| readable.contains(&g.project))
        .map(|g| GrantRow {
            project: g.project,
            person: g.person,
            level: g.level.as_str(),
            removed: g.removed,
        })
        .collect();
    let devices = all_devices.iter().map(|d| device_row(d, now)).collect();
    let events = db
        .events(EVENTS_SHOWN * 2)?
        .into_iter()
        .filter(|e| event_shown(&e.target, &reach, &projects))
        .take(EVENTS_SHOWN)
        .map(|e| EventRow {
            actor: e.actor,
            action: e.action,
            target: e.target,
            when: view::ago(now, e.at),
        })
        .collect();
    Ok(AdminPage {
        layout: Layout::new("Admin", vec![home_crumb(), Crumb::here("Admin")])
            .with_section("admin"),
        people,
        tokens: own_tokens,
        grants,
        devices,
        events,
    })
}

pub(super) async fn admin(State(app): Shared, viewer: Viewer) -> Response {
    blocking(move || {
        if let Some(refused) = server_only(&app, "people and devices") {
            return refused;
        }
        match admin_page(&app, &viewer) {
            Ok(page) => render(page),
            Err(e) => app.fail_error(&e),
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(env: &str, name: &str, stamp: &str, kind: SecretKind) -> SecretVersion {
        SecretVersion {
            env: env.to_string(),
            name: name.to_string(),
            version: format!("{stamp}-east"),
            kind,
            target: None,
            ciphertext: None,
            signature: String::new(),
            device: 1,
            device_name: "Ana/east".to_string(),
            person: "Ana".to_string(),
            session: None,
            sealed_to: Vec::new(),
            revision: 1,
            created_at: 0,
        }
    }

    #[test]
    fn the_newest_version_says_what_is_in_use() {
        let rows = secret_rows(
            &[
                version("base", "A", "20261201T000000Z", SecretKind::Value),
                version("base", "A", "20261202T000000Z", SecretKind::Value),
                version("base", "B", "20261201T000000Z", SecretKind::Value),
                version("base", "B", "20261203T000000Z", SecretKind::Deleted),
                version("prod", "A", "20261201T000000Z", SecretKind::File),
            ],
            0,
        );
        let seen: Vec<_> = rows
            .iter()
            .map(|r| {
                (
                    r.env.as_str(),
                    r.name.as_str(),
                    r.badge.label.as_str(),
                    r.versions,
                )
            })
            .collect();
        assert_eq!(
            seen,
            [
                ("base", "A", "value", 2),
                ("base", "B", "deleted", 1),
                ("prod", "A", "file", 1)
            ]
        );
    }

    #[test]
    fn events_name_their_project_first() {
        let projects = vec!["app".to_string()];
        let reach = Reach::everything();
        assert!(event_shown("app/run-3", &reach, &projects));
        assert!(event_shown("app#a2", &reach, &projects));
        assert!(event_shown("Ana/east", &reach, &projects));
    }
}
