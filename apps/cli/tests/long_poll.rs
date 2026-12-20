// Long waits through a proxy that gives up on some looks, as nginx or a load
// balancer in front of an ag server does when a long poll runs past its own
// timeout: the wait sits the failed look out and finds the answer.
mod common;

use common::{Sandbox, start};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

fn text(out: &std::process::Output) -> String {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

// What the proxy does with the next look of a wait instead of passing it on.
#[derive(Clone, Copy)]
enum Fail {
    Status(u16),
    // Closes the connection with no answer.
    Drop,
}

struct Proxy {
    base: String,
    fails: Arc<Mutex<VecDeque<Fail>>>,
    // Every request fails with a 502, as when the server is down.
    down: Arc<AtomicBool>,
}

impl Proxy {
    fn fail_next(&self, fails: &[Fail]) {
        self.fails.lock().unwrap().extend(fails.iter().copied());
    }

    fn go_down(&self) {
        self.down.store(true, Ordering::SeqCst);
    }

    fn left(&self) -> usize {
        self.fails.lock().unwrap().len()
    }
}

// A proxy in front of `upstream` that passes every request on, one per
// connection, but fails the looks of a long wait (a request with `wait=`
// in its address) while it has failures queued.
fn proxy(upstream: &str) -> Proxy {
    let upstream = upstream.strip_prefix("http://").unwrap().to_string();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let fails: Arc<Mutex<VecDeque<Fail>>> = Arc::default();
    let down: Arc<AtomicBool> = Arc::default();
    let (queued, is_down) = (fails.clone(), down.clone());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let upstream = upstream.clone();
            let (queued, is_down) = (queued.clone(), is_down.clone());
            std::thread::spawn(move || {
                pass(stream, &upstream, &queued, is_down.load(Ordering::SeqCst))
            });
        }
    });
    Proxy { base, fails, down }
}

fn pass(mut client: TcpStream, upstream: &str, fails: &Mutex<VecDeque<Fail>>, down: bool) {
    let Some((head, body)) = read_request(&mut client) else {
        return;
    };
    let target = head.lines().next().unwrap_or_default().to_string();
    if down || target.contains("wait=") {
        let fail = if down {
            Some(Fail::Status(502))
        } else {
            fails.lock().unwrap().pop_front()
        };
        match fail {
            Some(Fail::Status(status)) => {
                let page = format!("<html><body>{status} Bad Gateway</body></html>");
                let _ = write!(
                    client,
                    "HTTP/1.1 {status} Bad Gateway\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
                    page.len()
                );
                return;
            }
            Some(Fail::Drop) => return,
            None => {}
        }
    }
    // One request a connection: the server is asked to close its end once
    // it has answered, so the answer is read to its end and passed back.
    // The request names the server's own host, as a proxy sets it.
    let mut request: String = head
        .split("\r\n")
        .filter(|line| {
            let line = line.to_ascii_lowercase();
            !line.starts_with("connection:") && !line.starts_with("host:")
        })
        .filter(|line| !line.is_empty())
        .map(|line| format!("{line}\r\n"))
        .collect();
    request.push_str(&format!("Host: {upstream}\r\nConnection: close\r\n\r\n"));
    let mut server = TcpStream::connect(upstream).unwrap();
    server.write_all(request.as_bytes()).unwrap();
    server.write_all(&body).unwrap();
    let mut answer = Vec::new();
    let _ = server.read_to_end(&mut answer);
    let _ = client.write_all(&answer);
}

fn read_request(stream: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    let mut read = Vec::new();
    let mut buf = [0u8; 8192];
    let end = loop {
        if let Some(at) = read.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
        let n = stream.read(&mut buf).ok()?;
        if n == 0 {
            return None;
        }
        read.extend_from_slice(&buf[..n]);
    };
    let head = String::from_utf8_lossy(&read[..end]).to_string();
    let length: usize = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse().ok())?
        })
        .unwrap_or(0);
    let mut body = read[end..].to_vec();
    while body.len() < length {
        let n = stream.read(&mut buf).ok()?;
        if n == 0 {
            return None;
        }
        body.extend_from_slice(&buf[..n]);
    }
    Some((head, body))
}

#[test]
fn long_waits_sit_out_a_proxy_that_gives_up_on_a_look() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let ana = text(&ag(&["person", "add", "Ana"]))
        .lines()
        .nth(1)
        .unwrap()
        .to_string();
    std::fs::create_dir_all(data_dir.join("projects/demo/docs")).unwrap();
    let server = start(&sb, data);
    let flaky = proxy(&server.base);

    // Ana's agents work on dev and box, and box reaches the server through
    // the proxy; Ana herself works on home.
    let run = |machine: &str, args: &[&str], input: &str| {
        let mut command = sb.command(env!("CARGO_BIN_EXE_ag"), machine, &sb.root, args);
        match machine {
            "dev" => {
                command.env("CLAUDE_CODE_SESSION_ID", "c-1");
            }
            "box" => {
                command.env("CLAUDE_CODE_SESSION_ID", "c-2");
            }
            _ => {}
        }
        let mut child = command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    for machine in ["dev", "box", "home"] {
        let url = if machine == "box" {
            &flaky.base
        } else {
            &server.base
        };
        text(&run(
            machine,
            &["remote", "set", url, "--machine", machine],
            "",
        ));
        text(&run(machine, &["remote", "login"], &format!("{ana}\n")));
    }
    let mail = |machine: &str, args: &[&str]| {
        let mut all = vec!["mail"];
        all.extend_from_slice(args);
        all.extend_from_slice(&["--project", "demo"]);
        run(machine, &all, "")
    };
    text(&mail("dev", &["name", "lead"]));
    text(&mail("box", &["name", "helper"]));

    // The proxy answers the first look of the mail wait with a 502 and
    // drops the second; the third finds the mail.
    text(&mail("home", &["allow-rooms", "lead"]));
    text(&mail(
        "dev",
        &[
            "room",
            "open",
            "fix",
            "--purpose",
            "Fix login",
            "--member",
            "@helper",
        ],
    ));
    let sent = text(&mail(
        "dev",
        &["send", "--to", "@helper", "Check the login test"],
    ));
    let mail_id = sent.split_whitespace().nth(1).unwrap().to_string();
    flaky.fail_next(&[Fail::Status(502), Fail::Drop]);
    let waited = mail("box", &["wait", "--timeout", "60"]);
    let err = String::from_utf8_lossy(&waited.stderr).to_string();
    assert!(text(&waited).contains("Check the login test"));
    assert!(err.contains("answered 502"), "{err}");
    assert!(err.contains("tries again"), "{err}");
    assert_eq!(flaky.left(), 0);

    // An approval wait sits out a 504 and a 503 the same way.
    let asked = text(&run(
        "box",
        &[
            "approvals",
            "ask",
            "git push origin main",
            "--project",
            "demo",
        ],
        "",
    ));
    let id = asked.split('\t').next().unwrap().to_string();
    text(&run(
        "home",
        &["approvals", "approve", &id, "--note", "go"],
        "",
    ));
    flaky.fail_next(&[Fail::Status(504), Fail::Status(503)]);
    let waited = text(&run(
        "box",
        &[
            "approvals",
            "wait",
            &id,
            "--timeout",
            "60",
            "--project",
            "demo",
        ],
        "",
    ));
    assert_eq!(waited.trim(), format!("approval {id} approved by Ana: go"));
    assert_eq!(flaky.left(), 0);

    // When the server cannot be reached until the wait's timeout, the wait
    // says what failed rather than that no mail came.
    text(&mail("box", &["read", &mail_id]));
    flaky.go_down();
    let gone = mail("box", &["wait", "--timeout", "3"]);
    assert!(!gone.status.success());
    let err = String::from_utf8_lossy(&gone.stderr).to_string();
    assert!(err.contains("answered 502"), "{err}");
    assert!(!err.contains("no new mail"), "{err}");
}
