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

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .build()
        .new_agent()
}

// What a browser sends: its sign-in cookie, if it has one, and the fetch
// metadata of the load.
struct Load<'a> {
    cookie: Option<&'a str>,
    mode: &'a str,
    dest: &'a str,
}

const OPEN: Load = Load {
    cookie: None,
    mode: "navigate",
    dest: "document",
};
const IMAGE: Load = Load {
    cookie: None,
    mode: "no-cors",
    dest: "image",
};

// A load's status, its Location and its body.
fn load(server: &TestServer, path: &str, how: &Load) -> (u16, String, Vec<u8>) {
    let mut req = agent()
        .get(&format!("{}{path}", server.base))
        .header("Sec-Fetch-Mode", how.mode)
        .header("Sec-Fetch-Dest", how.dest)
        .header("Accept", "text/html,*/*;q=0.8");
    if let Some(cookie) = how.cookie {
        req = req.header("Cookie", &format!("ag_session={cookie}"));
    }
    let mut resp = req.call().unwrap();
    let status = resp.status().as_u16();
    let location = resp
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let mut body = Vec::new();
    std::io::Read::read_to_end(&mut resp.body_mut().as_reader(), &mut body).unwrap();
    (status, location, body)
}

// Signs a browser in with Ana's link and returns its cookie.
fn sign_in(server: &TestServer) -> String {
    let resp = agent()
        .get(&format!("{}/?ag_token={}", server.base, server.token))
        .call()
        .unwrap();
    let set = resp
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .unwrap()
        .to_string();
    set.split(';')
        .next()
        .unwrap()
        .strip_prefix("ag_session=")
        .unwrap()
        .to_string()
}

fn grant_of(location: &str) -> &str {
    location
        .strip_prefix("/grant/")
        .and_then(|rest| rest.split('/').next())
        .unwrap_or_else(|| panic!("not a granted address: {location}"))
}

#[test]
fn a_signed_in_browser_opens_a_page_under_a_grant_that_loads_its_files_alone() {
    let sb = Sandbox::new();
    let server = sb.server_seeded(seed);
    let cookie = sign_in(&server);
    let me = Load {
        cookie: Some(&cookie),
        ..OPEN
    };

    // Without a grant the page's image is refused, as the browser sends
    // a sandboxed page's load without its cookie.
    let (status, _, _) = load(&server, "/p/demo/pages/maps/o1-001.png", &IMAGE);
    assert_eq!(status, 401);

    // Opening the page sends the browser on to it under a grant.
    let (status, location, _) = load(&server, "/p/demo/pages/maps/", &me);
    assert_eq!(status, 303);
    let grant = grant_of(&location).to_string();
    assert_eq!(location, format!("/grant/{grant}/p/demo/pages/maps/"));

    // There the page shows, still in its sandbox, and opening it again
    // sends the browser nowhere else.
    let resp = agent()
        .get(&format!("{}{location}", server.base))
        .header("Cookie", &format!("ag_session={cookie}"))
        .header("Sec-Fetch-Mode", "navigate")
        .header("Sec-Fetch-Dest", "document")
        .call()
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let csp = resp
        .headers()
        .get("content-security-policy")
        .and_then(|v| v.to_str().ok())
        .unwrap();
    assert_eq!(csp, "sandbox allow-scripts allow-forms allow-popups");
    assert_eq!(
        resp.headers()
            .get("referrer-policy")
            .and_then(|v| v.to_str().ok()),
        Some("no-referrer")
    );

    // Its images load with no cookie, in a subfolder too.
    for file in ["o1-001.png", "img/o1-002.png"] {
        let (status, _, body) = load(
            &server,
            &format!("/grant/{grant}/p/demo/pages/maps/{file}"),
            &IMAGE,
        );
        assert_eq!(status, 200, "{file}");
        assert_eq!(body, PNG, "{file}");
    }

    // The grant reads that page's folder alone.
    for path in [
        "/p/demo/pages/other/secret.png",
        "/p/demo/docs/gazetteer/files/o1-003.png",
    ] {
        let (status, _, _) = load(&server, &format!("/grant/{grant}{path}"), &IMAGE);
        assert_eq!(status, 401, "{path}");
    }
    let (status, location, _) = load(&server, &format!("/grant/{grant}/p/demo/mail"), &IMAGE);
    assert_eq!((status, location.as_str()), (303, "/p/demo/mail"));
    let (status, _, _) = load(
        &server,
        "/grant/made-up/p/demo/pages/maps/o1-001.png",
        &IMAGE,
    );
    assert_eq!(status, 401);

    // A copied address shows the page to no one who is not signed in.
    let (status, _, body) = load(
        &server,
        &format!("/grant/{grant}/p/demo/pages/maps/"),
        &OPEN,
    );
    assert_eq!(status, 401);
    assert!(!String::from_utf8_lossy(&body).contains("o1-001"));

    // A grant only reads.
    let status = agent()
        .post(&format!("{}/grant/{grant}/p/demo/pages/maps/", server.base))
        .send_form([("a", "b")])
        .unwrap()
        .status()
        .as_u16();
    assert_eq!(status, 405);
}

#[test]
fn a_docs_html_file_gets_a_grant_for_the_docs_files() {
    let sb = Sandbox::new();
    let server = sb.server_seeded(seed);
    let cookie = sign_in(&server);
    let me = Load {
        cookie: Some(&cookie),
        ..OPEN
    };
    let (status, location, _) = load(&server, "/p/demo/docs/gazetteer/files/maps.html", &me);
    assert_eq!(status, 303);
    let grant = grant_of(&location).to_string();
    assert_eq!(
        location,
        format!("/grant/{grant}/p/demo/docs/gazetteer/files/maps.html")
    );
    let (status, _, body) = load(
        &server,
        &format!("/grant/{grant}/p/demo/docs/gazetteer/files/o1-003.png"),
        &IMAGE,
    );
    assert_eq!(status, 200);
    assert_eq!(body, PNG);

    // An image the browser opens by itself needs no grant.
    let (status, location, _) = load(&server, "/p/demo/docs/gazetteer/files/o1-003.png", &me);
    assert_eq!((status, location.as_str()), (200, ""));
}

#[test]
fn a_grant_ends_with_the_sign_in_behind_it() {
    let sb = Sandbox::new();
    let server = sb.server_seeded(seed);
    let cookie = sign_in(&server);
    let me = Load {
        cookie: Some(&cookie),
        ..OPEN
    };
    let (_, location, _) = load(&server, "/p/demo/pages/maps/", &me);
    let grant = grant_of(&location).to_string();
    let image = format!("/grant/{grant}/p/demo/pages/maps/o1-001.png");
    assert_eq!(load(&server, &image, &IMAGE).0, 200);
    // Once Ana is removed, her sign-in and the grant behind it end.
    assert_ok(&sb.server_cmd(&server.data, &["person", "remove", "Ana"]));
    assert_eq!(load(&server, &image, &IMAGE).0, 401);
}

#[test]
fn a_script_gets_the_page_as_before() {
    let sb = Sandbox::new();
    let server = sb.server_seeded(seed);
    // A client that does not navigate, such as a script, gets the page.
    let (status, _, body) = server.fetch("/p/demo/pages/maps/");
    assert_eq!(status, 200);
    assert!(body.contains("o1-001.png"), "{body}");
}
