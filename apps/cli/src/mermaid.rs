// Mermaid diagrams are checked with the parser the web view draws them
// with: the same mermaid build that the server serves, run in an embedded
// JavaScript engine. An agent that writes a diagram that does not parse is
// told which diagram, which line and what the parser expected, instead of
// learning nothing while the page shows an error in its place.
//
// The engine runs on its own thread, loaded once (about a second), and
// checks a diagram in a few milliseconds after that. It has no page, so a
// few browser functions the parser touches are stood in for: none of them
// decides whether a diagram parses. When the engine itself fails, for
// instance on a function it lacks, the diagram counts as unchecked, never as
// broken, so a gap here never blocks a write.

use ag_core::docs::mermaid_blocks;
use rquickjs::{CatchResultExt, Context, Promise, Runtime};
use std::cell::Cell;
use std::io::Read;
use std::rc::Rc;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

// The build the web view loads, kept here once for both.
pub(crate) const VERSION: &str = "11.17.2";
pub(crate) const GZ: &[u8] = include_bytes!("../assets/mermaid-11.17.2.min.js.gz");

// A diagram that runs longer than this is left unchecked.
const TIMEOUT: Duration = Duration::from_secs(10);
const MEMORY: usize = 512 << 20;

// What the browser has and the engine lacks, as far as parsing needs it.
// DOMPurify, which mermaid bundles to clean labels before drawing, refuses
// to start without a document; it gets no-op hooks so parsing goes on.
const SHIM: &str = r#"
var window = globalThis, self = globalThis;
globalThis.setTimeout = function (f) { f(); return 0; };
globalThis.clearTimeout = function () {};
globalThis.console = { log() {}, warn() {}, error() {}, info() {}, debug() {}, trace() {} };
globalThis.TextEncoder = function () {};
TextEncoder.prototype.encode = function (s) {
  s = String(s || ""); var out = [];
  for (var i = 0; i < s.length; i++) {
    var c = s.codePointAt(i); if (c > 0xffff) i++;
    if (c < 0x80) out.push(c);
    else if (c < 0x800) out.push(0xc0 | c >> 6, 0x80 | c & 63);
    else if (c < 0x10000) out.push(0xe0 | c >> 12, 0x80 | c >> 6 & 63, 0x80 | c & 63);
    else out.push(0xf0 | c >> 18, 0x80 | c >> 12 & 63, 0x80 | c >> 6 & 63, 0x80 | c & 63);
  }
  return new Uint8Array(out);
};
globalThis.TextDecoder = function () {};
TextDecoder.prototype.decode = function (b) {
  var s = ""; b = b || [];
  for (var i = 0; i < b.length;) {
    var c = b[i++];
    if (c >= 0xf0) c = (c & 7) << 18 | (b[i++] & 63) << 12 | (b[i++] & 63) << 6 | b[i++] & 63;
    else if (c >= 0xe0) c = (c & 15) << 12 | (b[i++] & 63) << 6 | b[i++] & 63;
    else if (c >= 0xc0) c = (c & 31) << 6 | b[i++] & 63;
    s += String.fromCodePoint(c);
  }
  return s;
};
globalThis.structuredClone = function clone(v) {
  if (v === null || typeof v !== "object") return v;
  if (v instanceof Date) return new Date(v.getTime());
  if (v instanceof Map) return new Map(Array.from(v, function (e) { return [clone(e[0]), clone(e[1])]; }));
  if (v instanceof Set) return new Set(Array.from(v, clone));
  if (Array.isArray(v)) return v.map(clone);
  var o = {}; for (var k in v) if (Object.prototype.hasOwnProperty.call(v, k)) o[k] = clone(v[k]);
  return o;
};
globalThis.URL = function (u, base) {
  var m = /^([a-zA-Z][a-zA-Z0-9+.-]*:)(?:\/\/([^\/?#]*))?(.*)$/.exec(String(u));
  if (!m) {
    if (base === undefined) throw new TypeError("Invalid URL");
    return new URL(String(base).replace(/[?#].*$/, "").replace(/\/[^\/]*$/, "/") + u);
  }
  this.protocol = m[1]; this.hostname = this.host = m[2] || ""; this.rest = m[3]; this.href = String(u);
};
URL.prototype.toString = function () { return this.protocol + (this.hostname ? "//" + this.hostname : "") + this.rest; };
URL.canParse = function (u, b) { try { new URL(u, b); return true; } catch (e) { return false; } };
"#;

const DOMPURIFY_STOP: &str = "return t.isSupported=!1,t;";
const DOMPURIFY_STUB: &str = "return t.isSupported=!1,t.addHook=t.removeHook=t.removeHooks=t.removeAllHooks=t.setConfig=t.clearConfig=function(){},t.sanitize=function(x){return typeof x==\"string\"?x:\"\"},t.isValidAttribute=function(){return!0},t;";

// Parses one diagram and says how it went, as JSON. An error the engine
// raises about itself (a missing function, a stack too deep) is `internal`:
// the diagram may well be fine in a browser.
const CHECK: &str = r#"
globalThis.__agCheck = function (src) {
  return mermaid.parse(src).then(function () { return JSON.stringify({ ok: true }); }, function (e) {
    var internal = e instanceof TypeError || e instanceof ReferenceError || e instanceof RangeError
      || (typeof InternalError !== "undefined" && e instanceof InternalError);
    var line = null;
    if (e && e.hash && e.hash.loc && typeof e.hash.loc.first_line === "number") line = e.hash.loc.first_line;
    else { var m = /line (\d+)/.exec(String(e && e.message || e)); if (m) line = +m[1]; }
    return JSON.stringify({ ok: false, internal: internal, line: line, message: String(e && e.message || e) });
  });
};
"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Problem {
    // The diagram's number in the doc, from 1, and the doc's line its code
    // starts on.
    pub block: usize,
    pub start: usize,
    // The line of the diagram the parser names, and the doc's line that is,
    // when the parser names one.
    pub line: Option<usize>,
    pub doc_line: Option<usize>,
    pub message: String,
}

impl Problem {
    pub(crate) fn describe(&self) -> String {
        let place = match (self.line, self.doc_line) {
            (Some(line), Some(doc_line)) => {
                format!("line {line} of the diagram, line {doc_line} of the doc")
            }
            _ => format!("the diagram starts on line {} of the doc", self.start),
        };
        format!("mermaid diagram {} ({place}): {}", self.block, self.message)
    }
}

#[derive(Debug, Default)]
pub(crate) struct Checked {
    pub diagrams: usize,
    pub problems: Vec<Problem>,
    // Diagrams the engine could not check, with why.
    pub unchecked: Vec<String>,
}

enum Verdict {
    Ok,
    Broken {
        line: Option<usize>,
        message: String,
    },
    Unchecked(String),
}

type Job = (String, Sender<Verdict>);

// Checks every mermaid diagram of a doc's markdown text.
pub(crate) fn check(text: &str) -> Checked {
    let blocks = mermaid_blocks(text);
    let mut out = Checked {
        diagrams: blocks.len(),
        ..Checked::default()
    };
    for block in &blocks {
        match verdict(&block.code) {
            Verdict::Ok => {}
            Verdict::Broken { line, message } => out.problems.push(Problem {
                block: block.number,
                start: block.line,
                line,
                doc_line: line.map(|l| block.line + dropped_lines(&block.code) + l - 1),
                message,
            }),
            Verdict::Unchecked(why) => out
                .unchecked
                .push(format!("mermaid diagram {}: {why}", block.number)),
        }
    }
    out
}

// The refusal for a write whose diagrams do not parse, or None.
pub(crate) fn refusal(doc: &str, checked: &Checked) -> Option<String> {
    if checked.problems.is_empty() {
        return None;
    }
    let mut lines = vec![format!(
        "{doc}: {} of its mermaid diagrams {} not parse, so the web view would show an error in {} place. Nothing was written:",
        checked.problems.len(),
        if checked.problems.len() == 1 {
            "does"
        } else {
            "do"
        },
        if checked.problems.len() == 1 {
            "its"
        } else {
            "their"
        },
    )];
    lines.extend(
        checked
            .problems
            .iter()
            .map(|p| format!("- {}", p.describe())),
    );
    lines.push(format!(
        "Fix the diagram and write the doc again. `ag docs check --path <file>` checks a file without writing it (mermaid {VERSION})."
    ));
    Some(lines.join("\n"))
}

// Mermaid drops a diagram's front matter, its `%%{init}%%` lines and the
// blank lines before its first statement, and counts lines from there.
fn dropped_lines(code: &str) -> usize {
    let lines: Vec<&str> = code.lines().collect();
    let mut i = 0;
    loop {
        match lines.get(i).map(|l| l.trim()) {
            Some("") => i += 1,
            Some(l) if l.starts_with("%%{") && l.ends_with("}%%") => i += 1,
            Some("---") if i == 0 || lines[..i].iter().all(|l| l.trim().is_empty()) => {
                match lines[i + 1..].iter().position(|l| l.trim() == "---") {
                    Some(end) => i += end + 2,
                    None => return i,
                }
            }
            _ => return i,
        }
    }
}

fn verdict(code: &str) -> Verdict {
    static ENGINE: OnceLock<Mutex<Option<Sender<Job>>>> = OnceLock::new();
    let engine = ENGINE.get_or_init(|| Mutex::new(start()));
    let sender = match engine.lock() {
        Ok(guard) => guard.clone(),
        Err(_) => None,
    };
    let Some(sender) = sender else {
        return Verdict::Unchecked("the mermaid checker could not start".to_string());
    };
    let (reply, answer) = channel();
    if sender.send((code.to_string(), reply)).is_err() {
        return Verdict::Unchecked("the mermaid checker stopped".to_string());
    }
    answer
        .recv()
        .unwrap_or_else(|_| Verdict::Unchecked("the mermaid checker stopped".to_string()))
}

// Starts the engine's thread, which loads mermaid and then checks one
// diagram after another.
fn start() -> Option<Sender<Job>> {
    let (jobs, inbox) = channel::<Job>();
    let (ready, loaded) = channel::<bool>();
    std::thread::Builder::new()
        .name("mermaid-check".into())
        .stack_size(16 << 20)
        .spawn(move || {
            let deadline = Rc::new(Cell::new(None::<Instant>));
            let Some((_runtime, context)) = load(deadline.clone()) else {
                let _ = ready.send(false);
                return;
            };
            let _ = ready.send(true);
            for (code, reply) in inbox {
                deadline.set(Some(Instant::now() + TIMEOUT));
                let verdict = run(&context, &code);
                deadline.set(None);
                let _ = reply.send(verdict);
            }
        })
        .ok()?;
    loaded.recv().ok()?.then_some(jobs)
}

fn load(deadline: Rc<Cell<Option<Instant>>>) -> Option<(Runtime, Context)> {
    let mut js = String::new();
    flate2::read::GzDecoder::new(GZ)
        .read_to_string(&mut js)
        .ok()?;
    let js = js.replacen(DOMPURIFY_STOP, DOMPURIFY_STUB, 1);
    let runtime = Runtime::new().ok()?;
    runtime.set_memory_limit(MEMORY);
    runtime.set_max_stack_size(8 << 20);
    runtime.set_interrupt_handler(Some(Box::new(move || {
        deadline.get().is_some_and(|at| Instant::now() > at)
    })));
    let context = Context::full(&runtime).ok()?;
    let loaded = context.with(|ctx| {
        ctx.eval::<(), _>(SHIM).catch(&ctx).is_ok()
            && ctx.eval::<(), _>(js.as_str()).catch(&ctx).is_ok()
            && ctx.eval::<(), _>(CHECK).catch(&ctx).is_ok()
    });
    loaded.then_some((runtime, context))
}

fn run(context: &Context, code: &str) -> Verdict {
    let answer: Result<String, String> = context.with(|ctx| {
        let check: rquickjs::Function = ctx
            .globals()
            .get("__agCheck")
            .catch(&ctx)
            .map_err(|e| e.to_string())?;
        let promise: Promise = check.call((code,)).catch(&ctx).map_err(|e| e.to_string())?;
        promise
            .finish::<String>()
            .catch(&ctx)
            .map_err(|e| e.to_string())
    });
    let answer = match answer {
        Ok(answer) => answer,
        Err(e) => return Verdict::Unchecked(format!("the mermaid checker failed: {e}")),
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&answer) else {
        return Verdict::Unchecked("the mermaid checker gave no answer".to_string());
    };
    if json["ok"].as_bool() == Some(true) {
        return Verdict::Ok;
    }
    let message = json["message"].as_str().unwrap_or("").to_string();
    if json["internal"].as_bool() == Some(true) {
        return Verdict::Unchecked(format!("the mermaid checker failed: {message}"));
    }
    Verdict::Broken {
        line: json["line"].as_u64().map(|l| l as usize),
        message: tidy(&message),
    }
}

// The parser's message on one line: jison adds a copy of the line with a
// caret under it, which reads badly away from a terminal.
fn tidy(message: &str) -> String {
    let kept: Vec<&str> = message
        .lines()
        .map(str::trim)
        .filter(|l| {
            !l.is_empty() && !l.starts_with("...") && !l.chars().all(|c| c == '-' || c == '^')
        })
        .collect();
    kept.join(" ")
        .trim_start_matches("Parsing failed: ")
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagrams_of_every_kind_parse() {
        let doc = [
            "flowchart TD\n  A[\"<b>bold</b>\"] -->|yes| B{Decide}\n  click A href \"https://example.com\"\n",
            "sequenceDiagram\n  Alice->>Bob: Hi\n",
            "classDiagram\n  class A\n  A <|-- B : inherits\n",
            "stateDiagram-v2\n  [*] --> Still\n",
            "erDiagram\n  CUSTOMER ||--o{ ORDER : places\n",
            "gantt\n  dateFormat YYYY-MM-DD\n  section S\n  Task :a1, 2024-01-01, 30d\n",
            "pie title Pets\n  \"Dogs\" : 386\n",
            "mindmap\n  root((map))\n    Origins\n",
            "gitGraph\n  commit\n  branch dev\n  commit\n",
            "journey\n  title Day\n  section Go\n    Tea: 5: Me\n",
            "timeline\n  2002 : LinkedIn\n",
            "xychart-beta\n  x-axis [jan, feb]\n  bar [5, 6]\n",
            "architecture-beta\n  service db(database)[DB]\n",
            "---\ntitle: Hi\n---\nflowchart LR\n  A --> B\n",
        ]
        .iter()
        .map(|d| format!("```mermaid\n{d}```\n\n"))
        .collect::<String>();
        let checked = check(&doc);
        assert_eq!(checked.diagrams, 14);
        assert!(checked.problems.is_empty(), "{:?}", checked.problems);
        assert!(checked.unchecked.is_empty(), "{:?}", checked.unchecked);
    }

    #[test]
    fn a_broken_diagram_names_its_line_in_the_doc() {
        let doc = "# Plan\n\n```mermaid\nflowchart LR\n  A --> B\n```\n\nText.\n\n```mermaid\n---\ntitle: Flow\n---\nflowchart LR\n  A --> B\n  B -->> C[\n```\n\n```mermaid\npie title Pets\n  \"Dogs\" 386\n```\n";
        let checked = check(doc);
        assert_eq!(checked.diagrams, 3);
        assert!(checked.unchecked.is_empty(), "{:?}", checked.unchecked);
        assert_eq!(checked.problems.len(), 2, "{:?}", checked.problems);
        let flow = &checked.problems[0];
        assert_eq!(flow.block, 2);
        assert_eq!(flow.start, 11);
        assert_eq!(flow.line, Some(3));
        assert_eq!(flow.doc_line, Some(16));
        assert!(
            flow.message.starts_with("Parse error on line 3:"),
            "{}",
            flow.message
        );
        assert!(flow.message.contains("got 'TAGEND'"), "{}", flow.message);
        let pie = &checked.problems[1];
        assert_eq!(pie.block, 3);
        assert_eq!(pie.doc_line, Some(21));
        assert!(
            pie.message.contains("Expecting token of type ':'"),
            "{}",
            pie.message
        );
        let said = refusal("plan", &checked).unwrap();
        assert!(
            said.starts_with("plan: 2 of its mermaid diagrams do not parse"),
            "{said}"
        );
        assert!(
            said.contains("mermaid diagram 2 (line 3 of the diagram, line 16 of the doc)"),
            "{said}"
        );
        assert!(refusal("plan", &check("# no diagrams\n")).is_none());
    }

    #[test]
    fn an_unknown_diagram_type_is_broken_too() {
        let checked = check("```mermaid\nflowchat LR\n  A --> B\n```\n");
        assert_eq!(checked.problems.len(), 1, "{checked:?}");
        assert!(
            checked.problems[0]
                .message
                .contains("No diagram type detected")
        );
        assert!(
            checked.problems[0]
                .describe()
                .contains("starts on line 2 of the doc")
        );
    }
}
