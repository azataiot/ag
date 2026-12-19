// Pages and the HTML files of a doc run in a browser sandbox on the main
// host, so the browser sends them no sign-in cookie for the images,
// styles and scripts they load. A signed-in browser that opens one is sent
// to the same address under a grant of the server, and what the page loads
// from its own folder carries that grant.

mod common;

use common::*;
use std::path::Path;

// A 1x1 PNG.
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x04, 0x00, 0x00, 0x00, 0xb5, 0x1c, 0x0c,
    0x02, 0x00, 0x00, 0x00, 0x0b, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0x64, 0x60, 0x00, 0x00,
    0x00, 0x06, 0x00, 0x02, 0x30, 0x81, 0xd0, 0x2f, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44,
    0xae, 0x42, 0x60, 0x82,
];

fn put(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

// A page with two maps, one in a subfolder, and a doc whose HTML file
// shows a map beside it.
fn seed(data: &Path) {
    let page = data.join("projects/demo/pages/maps");
    put(
        &page.join("index.html"),
        b"<!doctype html><title>Maps</title><img alt=\"Map of o1-001\" src=\"o1-001.png\"><img alt=\"Map of o1-002\" src=\"img/o1-002.png\">",
    );
    put(&page.join("o1-001.png"), PNG);
    put(&page.join("img/o1-002.png"), PNG);
    put(&data.join("projects/demo/pages/other/secret.png"), PNG);
    put(
        &data.join("projects/demo/pages/other/index.html"),
        b"<p>other</p>",
    );
    let doc = data.join("projects/demo/docs/gazetteer");
    put(
        &doc.join("index.md"),
        b"---\ntitle: Gazetteer\n---\n\nWhich township?\n",
    );
    put(
        &doc.join("maps.html"),
        b"<!doctype html><title>Doc maps</title><img alt=\"Map of o1-003\" src=\"o1-003.png\">",
    );
    put(&doc.join("o1-003.png"), PNG);
}

#[test]
#[ignore = "needs Node with Playwright and Chromium; CI's browser job runs it"]
fn a_sandboxed_page_and_a_docs_html_file_show_their_images_in_a_browser() {
    let sb = Sandbox::new();
    let server = sb.server_seeded(seed);
    let status = std::process::Command::new("node")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/browser/page-images.cjs"))
        .arg(&server.base)
        .arg(&server.token)
        .arg("/p/demo/pages/maps/")
        .arg("/p/demo/docs/gazetteer/files/maps.html")
        .status()
        .unwrap();
    assert!(status.success());
}
