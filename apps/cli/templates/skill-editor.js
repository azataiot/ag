// The skill editor: a skill's files in CodeMirror, checked as you type by
// the same checker the server and the CLI run (built for the browser), with
// what changed against the version you opened, and the skill's history.
// Saving sends every file with the version it was based on, so a change
// someone else saved meanwhile is never lost without a look.
import {
  EditorState, Compartment, EditorView, keymap, lineNumbers, highlightActiveLine,
  highlightActiveLineGutter, drawSelection, highlightSpecialChars, defaultKeymap, history as undoHistory,
  historyKeymap, indentWithTab, searchKeymap, highlightSelectionMatches, syntaxHighlighting,
  defaultHighlightStyle, bracketMatching, indentOnInput, linter, lintGutter, markdown,
  yamlFrontmatter, unifiedMergeView
} from "./codemirror.js";

const data = JSON.parse(document.getElementById("ag_skill-data").textContent);
const $ = (sel) => document.querySelector(sel);
const MAIN = "SKILL.md";

// The files as the server last had them, the version to save on, and the
// version the changes view compares with.
let saved = new Map(data.files.map((f) => [f.path, f.text]));
let base = data.revision;
let compare = { label: null, files: saved };
const executable = new Map(data.files.map((f) => [f.path, !!f.executable]));
const states = new Map();
let current = MAIN;
let changesOn = false;
let report = null;
let busy = false;

// The checker: the server's own, compiled to WebAssembly.
let checker = null;
const ready = (async () => {
  try {
    const response = await fetch(data.wasm);
    const { instance } = WebAssembly.instantiateStreaming
      ? await WebAssembly.instantiateStreaming(response)
      : await WebAssembly.instantiate(await response.arrayBuffer());
    checker = instance.exports;
  } catch (e) {
    checker = null;
    showCheck(null, "The check could not load here; the server still checks the skill when you save it.");
  }
})();

function check(text) {
  if (!checker) return null;
  const enc = new TextEncoder();
  const put = (s) => {
    const bytes = enc.encode(s);
    const ptr = checker.alloc(bytes.length);
    new Uint8Array(checker.memory.buffer, ptr, bytes.length).set(bytes);
    return [ptr, bytes.length];
  };
  const [tp, tl] = put(text);
  const [fp, fl] = put(data.name);
  const packed = BigInt(checker.check(tp, tl, fp, fl));
  checker.dealloc(tp, tl);
  checker.dealloc(fp, fl);
  const ptr = Number(packed >> 32n), len = Number(packed & 0xffffffffn);
  const json = new TextDecoder().decode(new Uint8Array(checker.memory.buffer, ptr, len));
  checker.dealloc(ptr, len);
  return JSON.parse(json);
}

const language = new Compartment();
const merge = new Compartment();
const lint = new Compartment();

const theme = EditorView.theme({
  "&": { fontSize: "13.5px", backgroundColor: "var(--surface)", color: "var(--ink)", height: "100%" },
  ".cm-content": { fontFamily: "var(--mono)", caretColor: "var(--ink)", padding: "10px 0" },
  ".cm-gutters": { backgroundColor: "var(--sunk)", color: "var(--faint)", border: "none" },
  ".cm-activeLine": { backgroundColor: "color-mix(in srgb, var(--accent-soft) 55%, transparent)" },
  ".cm-activeLineGutter": { backgroundColor: "var(--accent-soft)", color: "var(--ink)" },
  "&.cm-focused": { outline: "none" },
  ".cm-scroller": { overflow: "auto" },
  ".cm-cursor": { borderLeftColor: "var(--ink)" }
});

function textOf(path) {
  const state = states.get(path);
  return state ? state.doc.toString() : "";
}

function filesNow() {
  return [...states.keys()].sort(order).map((path) => ({ path, text: textOf(path), executable: !!executable.get(path) }));
}

function order(a, b) {
  if (a === MAIN) return -1;
  if (b === MAIN) return 1;
  return a < b ? -1 : a > b ? 1 : 0;
}

function dirty() {
  if (states.size !== saved.size) return true;
  for (const path of states.keys()) {
    if (!saved.has(path) || saved.get(path) !== textOf(path)) return true;
  }
  return false;
}

function mergeFor(path) {
  if (!changesOn) return [];
  return unifiedMergeView({ original: compare.files.get(path) ?? "", mergeControls: false, gutter: true });
}

function lintFor(path) {
  if (path !== MAIN) return [];
  return [lintGutter(), linter((view) => {
    const found = check(view.state.doc.toString());
    if (!found) return [];
    return found.problems.map((p) => {
      const line = view.state.doc.line(Math.min(Math.max(p.line, 1), view.state.doc.lines));
      return { from: line.from, to: line.to, severity: p.level === "error" ? "error" : "warning", message: p.message };
    });
  }, { delay: 250 })];
}

function makeState(path, text) {
  return EditorState.create({
    doc: text,
    extensions: [
      lineNumbers(), highlightActiveLineGutter(), highlightSpecialChars(), undoHistory(), drawSelection(),
      indentOnInput(), syntaxHighlighting(defaultHighlightStyle, { fallback: true }), bracketMatching(),
      highlightActiveLine(), highlightSelectionMatches(), EditorView.lineWrapping, theme,
      keymap.of([{ key: "Mod-s", run: () => { save(); return true; } }, indentWithTab, ...defaultKeymap, ...searchKeymap, ...historyKeymap]),
      language.of(/\.(md|markdown)$/i.test(path) ? yamlFrontmatter({ content: markdown() }) : []),
      merge.of(mergeFor(path)),
      lint.of(lintFor(path)),
      EditorView.updateListener.of((u) => { if (u.docChanged) changed(); })
    ]
  });
}

for (const f of data.files) states.set(f.path, makeState(f.path, f.text));
if (!states.has(MAIN)) states.set(MAIN, makeState(MAIN, ""));

const view = new EditorView({ state: states.get(MAIN), parent: $("[data-skill-editor]") });

function remember() {
  states.set(current, view.state);
}

function open(path) {
  remember();
  current = path;
  view.setState(states.get(path));
  view.dispatch({ effects: [merge.reconfigure(mergeFor(path)), lint.reconfigure(lintFor(path))] });
  $("[data-skill-path]").textContent = path;
  $('[data-skill-action="remove"]').hidden = path === MAIN;
  drawFiles();
}

// Rebuilds every file's view of the changes, after the compared version
// or the switch changed.
function refreshMerge() {
  remember();
  for (const [path, state] of states) {
    states.set(path, state.update({ effects: merge.reconfigure(mergeFor(path)) }).state);
  }
  view.setState(states.get(current));
}

function drawFiles() {
  const list = $("[data-skill-files]");
  list.textContent = "";
  const paths = new Set([...states.keys(), ...saved.keys()]);
  for (const path of [...paths].sort(order)) {
    const li = document.createElement("li");
    const gone = !states.has(path);
    const button = document.createElement("button");
    button.type = "button";
    button.className = "skill-file" + (path === current ? " on" : "");
    button.textContent = path;
    if (path === current) button.setAttribute("aria-current", "true");
    if (gone) {
      button.disabled = true;
      button.title = "Removed: saving deletes it";
      li.className = "gone";
    } else {
      button.addEventListener("click", () => open(path));
    }
    const mark = !saved.has(path) ? "new" : gone ? "removed" : saved.get(path) !== textOf(path) ? "changed" : "";
    if (mark) {
      const tag = document.createElement("span");
      tag.className = "skill-mark " + mark;
      tag.textContent = mark;
      button.append(" ", tag);
    }
    li.append(button);
    list.append(li);
  }
}

let checkTimer = 0;
function changed() {
  remember();
  clearTimeout(checkTimer);
  checkTimer = setTimeout(runCheck, 200);
  drawFiles();
  state(dirty() ? "Not saved" : base ? "Saved" : "");
}

function state(text) {
  $("[data-skill-state]").textContent = text;
}

function showCheck(found, message) {
  const list = $("[data-skill-check]");
  list.textContent = "";
  const add = (cls, text, line) => {
    const li = document.createElement("li");
    li.className = cls;
    if (line) {
      const go = document.createElement("button");
      go.type = "button";
      go.className = "quiet skill-line";
      go.textContent = MAIN + ":" + line;
      go.addEventListener("click", () => {
        if (current !== MAIN) open(MAIN);
        const at = view.state.doc.line(Math.min(Math.max(line, 1), view.state.doc.lines));
        view.dispatch({ selection: { anchor: at.from }, scrollIntoView: true });
        view.focus();
      });
      li.append(go, " ");
    }
    li.append(text);
    list.append(li);
  };
  if (message) return add("calm", message);
  if (!found) return add("calm", "Checking…");
  if (!found.problems.length) return add("ok", MAIN + " passes the check.");
  for (const p of found.problems) add(p.level, p.level + ": " + p.message, p.line);
}

function runCheck() {
  if (!states.has(MAIN)) return showCheck(null, "A skill needs a SKILL.md.");
  report = check(textOf(MAIN));
  if (report) showCheck(report);
}

function error(text) {
  const box = $("[data-skill-error]");
  box.textContent = text || "";
  box.hidden = !text;
}

function note(text, link) {
  const box = $("[data-skill-note]");
  box.textContent = text || "";
  if (link) {
    const a = document.createElement("a");
    a.href = link.href;
    a.textContent = link.label;
    box.append(" ", a);
  }
  box.hidden = !text;
}

async function post(url, body) {
  const response = await fetch(url, {
    method: "POST",
    headers: { "Content-Type": "application/json", Accept: "application/json" },
    credentials: "same-origin",
    body: JSON.stringify(body)
  });
  let answer = null;
  try { answer = await response.json(); } catch (_) { answer = null; }
  return { status: response.status, answer };
}

async function save() {
  if (busy) return;
  error("");
  remember();
  if (report && !report.ok) {
    error("Fix the errors the check found in " + MAIN + " first.");
    return;
  }
  busy = true;
  state("Saving…");
  const files = filesNow();
  try {
    const { status, answer } = await post(data.page, { files, base });
    if (status === 200 || status === 201) {
      saved = new Map(files.map((f) => [f.path, f.text]));
      if (compare.label === null) compare = { label: null, files: saved };
      base = answer.revision;
      const version = $("[data-skill-version]");
      if (version) version.textContent = base.slice(0, 12);
      note(answer.warnings && answer.warnings.length ? "Saved, with warnings: " + answer.warnings.join("; ") : "");
      state(answer.changed ? "Saved" : "Already saved");
      if (status === 201) {
        location.replace(data.page);
        return;
      }
      if (changesOn) refreshMerge();
      drawFiles();
      if (!$("[data-skill-history]").hidden) loadHistory();
    } else if (status === 202) {
      state("Waiting for a yes");
      note(answer.error, { href: "/approvals", label: "Open the approvals" });
    } else if (status === 409) {
      state("Not saved");
      error((answer && answer.error ? answer.error + ". " : "") + "Someone saved this skill since you opened it.");
      offerTheirs();
    } else {
      state("Not saved");
      error(answer && answer.error ? answer.error : "The server answered " + status + ".");
    }
  } catch (e) {
    state("Not saved");
    error("The server could not be reached, so nothing was saved: " + e.message);
  } finally {
    busy = false;
  }
}

// After a conflict: show what the other person saved against your edits,
// and save on their version from then on.
function offerTheirs() {
  const box = $("[data-skill-error]");
  const button = document.createElement("button");
  button.type = "button";
  button.className = "quiet";
  button.textContent = "Compare with theirs";
  button.addEventListener("click", async () => {
    const response = await fetch(data.api, { headers: { Accept: "application/json" }, credentials: "same-origin" });
    if (!response.ok) return error("Their version could not be read: the server answered " + response.status + ".");
    const theirs = await response.json();
    saved = new Map(theirs.files.map((f) => [f.path, f.text]));
    base = theirs.revision;
    compare = { label: null, files: saved };
    error("");
    note("The changes now show your edits against the version saved last. Save to put yours over it.");
    setChanges(true);
    drawFiles();
  });
  box.append(" ", button);
}

function setChanges(on) {
  changesOn = on;
  $('[data-skill-action="changes"]').setAttribute("aria-pressed", String(on));
  refreshMerge();
}

function utc(at) {
  return new Date(at * 1000).toISOString().slice(0, 16).replace("T", " ") + " UTC";
}

async function loadHistory() {
  const list = $("[data-skill-versions]");
  list.textContent = "";
  if (!base) {
    list.innerHTML = '<li class="calm">No versions yet.</li>';
    return;
  }
  const response = await fetch(data.api + "/history", { headers: { Accept: "application/json" }, credentials: "same-origin" });
  if (!response.ok) {
    list.innerHTML = '<li class="calm"></li>';
    list.firstChild.textContent = "The history could not be read: the server answered " + response.status + ".";
    return;
  }
  const changes = await response.json();
  for (const c of changes) {
    const li = document.createElement("li");
    const button = document.createElement("button");
    button.type = "button";
    button.className = "skill-version";
    const head = document.createElement("span");
    head.className = "skill-version-head";
    head.textContent = utc(c.at) + " · " + c.commit.slice(0, 8);
    const who = document.createElement("span");
    who.className = "skill-version-who";
    who.textContent = c.author;
    const what = document.createElement("span");
    what.className = "skill-version-what";
    what.textContent = c.subject;
    button.append(head, who, what);
    button.addEventListener("click", () => compareWith(c));
    li.append(button);
    list.append(li);
  }
  if (!changes.length) list.innerHTML = '<li class="calm">No versions yet.</li>';
}

async function compareWith(change) {
  const response = await fetch(data.api + "/at/" + encodeURIComponent(change.commit), { headers: { Accept: "application/json" }, credentials: "same-origin" });
  if (!response.ok) return error("That version could not be read: the server answered " + response.status + ".");
  const old = await response.json();
  const files = new Map(old.files.map((f) => [f.path, f.text]));
  compare = { label: change, files };
  const box = $("[data-skill-viewing]");
  box.textContent = "The changes show your text against the version of " + utc(change.at) + " by " + change.author + ". ";
  const use = document.createElement("button");
  use.type = "button";
  use.className = "quiet";
  use.textContent = "Use that version";
  use.addEventListener("click", () => {
    remember();
    for (const path of [...states.keys()]) if (!files.has(path)) states.delete(path);
    for (const f of old.files) {
      executable.set(f.path, !!f.executable);
      const state = states.get(f.path);
      if (state) states.set(f.path, state.update({ changes: { from: 0, to: state.doc.length, insert: f.text } }).state);
      else states.set(f.path, makeState(f.path, f.text));
    }
    if (!states.has(current)) current = MAIN;
    view.setState(states.get(current));
    open(current);
    changed();
    note("That version is in the editor now. Save to make it the current one.");
  });
  const back = document.createElement("button");
  back.type = "button";
  back.className = "quiet";
  back.textContent = "Back to the saved version";
  back.addEventListener("click", () => {
    compare = { label: null, files: saved };
    box.hidden = true;
    refreshMerge();
  });
  box.append(use, back);
  box.hidden = false;
  setChanges(true);
}

function goodPath(path) {
  if (!path || path.startsWith("/") || path.includes("\\") || path.length > 200) return false;
  return path.split("/").every((part) => part && part !== "." && part !== ".." && !part.startsWith("."));
}

function addFile() {
  const path = (prompt("Name of the new file, inside the skill's folder (for example scripts/run.sh or reference.md):") || "").trim();
  if (!path) return;
  if (!goodPath(path)) return error("Use a plain relative path, with no leading slash, no .. and no hidden parts.");
  if (states.has(path)) return open(path);
  error("");
  states.set(path, makeState(path, ""));
  executable.set(path, /\.(sh|py|rb|pl)$/.test(path));
  open(path);
  changed();
  view.focus();
}

function removeFile() {
  if (current === MAIN) return;
  if (!confirm("Remove " + current + " from the skill? It is deleted when you save.")) return;
  states.delete(current);
  open(MAIN);
  changed();
}

async function remove() {
  if (!base) return;
  if (!confirm("Delete the skill " + data.name + "? Machines drop it at their next sync. Its history stays on the server.")) return;
  error("");
  const { status, answer } = await post(data.page + "/delete", { base });
  if (status === 204) {
    location.href = "/skills";
  } else if (status === 202) {
    note(answer.error, { href: "/approvals", label: "Open the approvals" });
  } else {
    error(answer && answer.error ? answer.error : "The server answered " + status + ".");
  }
}

document.addEventListener("click", (e) => {
  const action = e.target.closest && e.target.closest("[data-skill-action]");
  if (!action) return;
  const what = action.getAttribute("data-skill-action");
  if (what === "save") save();
  else if (what === "changes") setChanges(!changesOn);
  else if (what === "history") {
    const panel = $("[data-skill-history]");
    panel.hidden = !panel.hidden;
    action.setAttribute("aria-pressed", String(!panel.hidden));
    if (!panel.hidden) loadHistory();
  } else if (what === "add") addFile();
  else if (what === "remove") removeFile();
  else if (what === "delete") remove();
});

document.addEventListener("keydown", (e) => {
  if ((e.metaKey || e.ctrlKey) && !e.altKey && e.key.toLowerCase() === "s") {
    e.preventDefault();
    save();
  }
});

window.addEventListener("beforeunload", (e) => {
  remember();
  if (dirty()) e.preventDefault();
});

drawFiles();
if (!base) state("Not saved");
ready.then(runCheck);
document.body.dataset.skillEditor = "ready";
