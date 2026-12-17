// The Tags page: every tag in use with what it is for, how many docs and
// tasks the viewer may read carry it, and its aliases; then the tags that
// agents proposed and that wait on a person, with their reasons; then the
// retired ones. A person adds and changes tags with `ag tags`, and decides
// a proposal on the approvals page.

use super::{App, Shared, Viewer, blocking, home_crumb, render};
use crate::view::{self, Ago, Crumb, Layout, TagChip};
use ag_core::server::db::{Tag, TagState};
use askama::Template;
use axum::extract::State;
use axum::response::Response;

struct TagView {
    chip: TagChip,
    docs: usize,
    tasks: usize,
    aliases: Vec<String>,
    created_by: String,
    when: Ago,
}

struct ReasonView {
    by: String,
    reason: String,
    when: Ago,
}

struct ProposalView {
    chip: TagChip,
    project: String,
    approval: i64,
    reasons: Vec<ReasonView>,
    // Items that carry it already, from the sessions on the proposal.
    docs: usize,
    tasks: usize,
}

#[derive(Template)]
#[template(path = "tags.html")]
struct TagsPage {
    layout: Layout,
    tags: Vec<TagView>,
    proposals: Vec<ProposalView>,
    retired: Vec<TagView>,
    // The viewer is a person, who may add and change tags.
    person: bool,
}

fn tag_view(now: i64, t: Tag) -> TagView {
    TagView {
        chip: TagChip {
            pending: t.state == TagState::Pending,
            name: t.name,
            description: t.description,
        },
        docs: t.docs,
        tasks: t.tasks,
        aliases: t.aliases,
        created_by: t.created_by,
        when: view::ago(now, t.updated_at),
    }
}

pub(super) async fn page(State(app): Shared, viewer: Viewer) -> Response {
    blocking(move || render_page(&app, &viewer)).await
}

fn render_page(app: &App, viewer: &Viewer) -> Response {
    let all = match super::api::tags::list_tags(app, viewer) {
        Ok(all) => all,
        Err(e) => return app.fail_error(&e),
    };
    let reach = match app.reach(viewer) {
        Ok(reach) => reach,
        Err(e) => return app.fail_error(&e),
    };
    let open = match super::api::tags::proposals(app) {
        Ok(open) => open,
        Err(e) => return app.fail_error(&e),
    };
    let now = view::now();
    let mut tags = Vec::new();
    let mut retired = Vec::new();
    let mut pending: Vec<Tag> = Vec::new();
    for t in all {
        match t.state {
            TagState::Approved => tags.push(tag_view(now, t)),
            TagState::Retired => retired.push(tag_view(now, t)),
            TagState::Pending => pending.push(t),
        }
    }
    let proposals = open
        .into_iter()
        .filter(|p| reach.reads(&p.project))
        .map(|p| {
            let counted = pending.iter().find(|t| t.name == p.tag);
            ProposalView {
                chip: TagChip {
                    description: p
                        .reasons
                        .first()
                        .map(|r| r.reason.clone())
                        .unwrap_or_default(),
                    name: p.tag,
                    pending: true,
                },
                docs: counted.map_or(0, |t| t.docs),
                tasks: counted.map_or(0, |t| t.tasks),
                project: p.project,
                approval: p.approval,
                reasons: p
                    .reasons
                    .into_iter()
                    .map(|r| ReasonView {
                        by: r.by,
                        reason: r.reason,
                        when: view::ago(now, r.at),
                    })
                    .collect(),
            }
        })
        .collect();
    render(TagsPage {
        layout: Layout::new("Tags", vec![home_crumb(), Crumb::here("Tags")]).with_section("tags"),
        tags,
        proposals,
        retired,
        person: viewer.0.as_ref().is_some_and(|by| by.agent.is_none()),
    })
}
