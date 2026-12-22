// The pages about ag itself, one link each: what a person sets, checks or
// reports now and then, which the sidebar keeps behind one entry.

use super::{home_crumb, render};
use crate::view::{Crumb, Layout};
use askama::Template;
use axum::response::Response;

const LINKS: [(&str, &str, &str); 8] = [
    (
        "/approvals",
        "Approvals",
        "What agents asked, what was answered, and the rules on when they must ask",
    ),
    (
        "/secrets",
        "Secrets",
        "The names of the secrets that each project keeps",
    ),
    (
        "/notifications",
        "Notifications",
        "What ag tells you about, and on which devices",
    ),
    (
        "/admin",
        "Admin",
        "The people, tokens, access and devices of this server",
    ),
    (
        "/tags",
        "Tags",
        "The tags in use and those that agents propose",
    ),
    ("/feedback", "Feedback", "What agents report about ag"),
    (
        "/ui-feedback",
        "UI feedback",
        "The comments that you left on parts of a page",
    ),
    ("/legacy", "Legacy", "The docs of old stores, read-only"),
];

#[derive(Template)]
#[template(path = "settings.html")]
struct SettingsPage {
    layout: Layout,
    links: Vec<(&'static str, &'static str, &'static str)>,
}

pub(super) async fn page() -> Response {
    let layout = Layout::new("Settings", vec![home_crumb(), Crumb::here("Settings")])
        .with_section("settings")
        .headed();
    let links = LINKS
        .into_iter()
        .filter(|(href, _, _)| *href != "/legacy" || layout.legacy)
        .collect();
    render(SettingsPage { layout, links })
}
