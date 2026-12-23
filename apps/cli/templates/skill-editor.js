// The skill editor: a skill's files in CodeMirror, checked as you type by
// the same checker the server and the CLI run (built for the browser), with
// what changed against the version you opened, and the skill's history.
// Saving sends every file with the version it was based on, so a change
// someone else saved meanwhile is never lost without a look. A Markdown file
// shows as text, as the page it reads as, or both side by side, and the
// file list folds away; both choices stay in the browser.
import {
  EditorState, Compartment, EditorView, keymap, lineNumbers, highlightActiveLine,
  highlightActiveLineGutter, drawSelection, highlightSpecialChars, defaultKeymap, history as undoHistory,
  historyKeymap, indentWithTab, searchKeymap, highlightSelectionMatches, syntaxHighlighting,
  HighlightStyle, tags, bracketMatching, indentOnInput, linter, lintGutter, markdown,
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

// Choices that stay in the browser between skills.
const store = (() => { try { return window.localStorage; } catch (_) { return null; } })();
function load(key) { try { return store && store.getItem(key); } catch (_) { return null; } }
function keep(key, value) { try { if (store) store.setItem(key, value); } catch (_) { /* private mode */ } }
const FILES_KEY = "ag.skill.files";
const MODE_KEY = "ag.skill.mode";
const MODES = ["edit", "split", "preview"];
const isMac = /Mac|iPhone|iPad/.test(navigator.platform || navigator.userAgent);
const grid = $("[data-skill-grid]");
const previewBox = $("[data-skill-preview]");
// The pane, not the page: the body carries data-skill-editor once ready.
const editorPane = $("div[data-skill-editor]");
let mode = MODES.includes(load(MODE_KEY)) ? load(MODE_KEY) : "edit";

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
  ".cm-gutters": { backgroundColor: "var(--sunk)", color: "var(--muted)", border: "none" },
  ".cm-activeLine": { backgroundColor: "var(--surface-2)" },
  ".cm-activeLineGutter": { backgroundColor: "var(--accent-soft)", color: "var(--ink)" },
  "&.cm-focused": { outline: "none" },
  ".cm-scroller": { overflow: "auto" },
  ".cm-cursor, .cm-dropCursor": { borderLeftColor: "var(--ink)" },
  // The rest replaces the colors that CodeMirror brings with its own.
  ".cm-selectionBackground, &.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground": { background: "var(--accent-soft)" },
  ".cm-specialChar": { color: "var(--no)" },
  ".cm-selectionMatch": { backgroundColor: "var(--accent-soft)" },
  "&.cm-focused .cm-matchingBracket": { backgroundColor: "var(--accent-line)" },
  "&.cm-focused .cm-nonmatchingBracket": { backgroundColor: "var(--no-bg)" },
  ".cm-searchMatch": { backgroundColor: "var(--mark)" },
  ".cm-searchMatch-selected": { backgroundColor: "var(--mark-on)" },
  ".cm-panels": { backgroundColor: "var(--surface-2)", color: "var(--ink)" },
  ".cm-panels-top": { borderBottomColor: "var(--line)" },
  ".cm-panels-bottom": { borderTopColor: "var(--line)" },
  ".cm-button, .cm-button:active": { backgroundImage: "none", backgroundColor: "var(--surface)", borderColor: "var(--line-strong)", color: "var(--ink)" },
  ".cm-textfield": { backgroundColor: "var(--surface)", borderColor: "var(--line-strong)" },
  ".cm-dialog-close, .cm-panel.cm-search [name=close]": { color: "var(--ink)" },
  ".cm-tooltip": { backgroundColor: "var(--surface)", borderColor: "var(--line-strong)" },
  ".cm-tooltip-section:not(:first-child)": { borderTopColor: "var(--line)" },
  ".cm-diagnostic-error": { borderLeftColor: "var(--no)" },
  ".cm-diagnostic-warning": { borderLeftColor: "var(--attn-dot)" },
  ".cm-lintRange-error": { backgroundImage: "none", textDecoration: "underline wavy var(--no)" },
  ".cm-lintRange-warning": { backgroundImage: "none", textDecoration: "underline wavy var(--attn-dot)" },
  ".cm-lintRange-active": { backgroundColor: "var(--attn-bg)" },
  ".cm-lintPoint-error:after": { borderBottomColor: "var(--no)" },
  ".cm-lintPoint-warning:after": { borderBottomColor: "var(--attn-dot)" },
  // An error is a circle and a warning a triangle, so color is not alone.
  ".cm-lint-marker": { content: '""' },
  ".cm-lint-marker-error": { backgroundColor: "var(--no)", borderRadius: "50%" },
  ".cm-lint-marker-warning": { backgroundColor: "var(--attn-dot)", clipPath: "polygon(50% 6%, 100% 94%, 0 94%)" },
  "&.cm-merge-b .cm-changedText": { background: "var(--diff-ins)" },
  "&.cm-merge-b .cm-changedText, &.cm-merge-b .cm-changedText *": { color: "var(--diff-ins-ink) !important" },
  ".cm-deletedChunk .cm-deletedText, &.cm-merge-b .cm-deletedText": { background: "var(--diff-cut)" },
  ".cm-deletedText, .cm-deletedText *": { color: "var(--diff-cut-ink) !important" },
  "&.cm-merge-b .cm-changedLineGutter": { background: "var(--ok)" },
  ".cm-deletedLineGutter": { background: "var(--no)" }
});

// The parts of a file, in the classes that style.css gives to code.
const parts = HighlightStyle.define([
  { tag: [tags.comment, tags.meta, tags.punctuation, tags.operator, tags.contentSeparator, tags.processingInstruction], class: "syn-quiet" },
  { tag: tags.keyword, class: "syn-keyword" },
  { tag: [tags.string, tags.special(tags.string), tags.monospace], class: "syn-string" },
  { tag: tags.number, class: "syn-number" },
  { tag: [tags.atom, tags.bool, tags.null, tags.escape, tags.regexp, tags.labelName, tags.character], class: "syn-constant" },
  { tag: [tags.function(tags.variableName), tags.macroName], class: "syn-function" },
  { tag: [tags.typeName, tags.namespace, tags.className], class: "syn-type" },
  { tag: [tags.variableName, tags.propertyName, tags.attributeName, tags.tagName], class: "syn-name" },
  { tag: tags.inserted, class: "syn-added" },
  { tag: tags.deleted, class: "syn-removed" },
  { tag: tags.invalid, class: "syn-invalid" },
  { tag: tags.heading, fontWeight: "bold" },
  { tag: tags.strong, fontWeight: "bold" },
  { tag: tags.emphasis, fontStyle: "italic" },
  { tag: tags.strikethrough, textDecoration: "line-through" },
  { tag: [tags.link, tags.url], color: "var(--accent)", textDecoration: "underline" }
]);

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
      indentOnInput(), syntaxHighlighting(parts), bracketMatching(),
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
  watchScroll();
  drawFiles();
  showMode();
}

// The file list: open or folded. Without a choice made, it is open only
// when the skill has more files than its SKILL.md.
function filesShown() {
  const chosen = load(FILES_KEY);
  if (chosen === "shown" || chosen === "hidden") return chosen === "shown";
  return states.size > 1;
}

function showFiles(shown) {
  grid.dataset.files = shown ? "shown" : "hidden";
  $("#ag_skill-files").hidden = !shown;
  $('[data-skill-action="files"]').setAttribute("aria-expanded", String(shown));
}

function toggleFiles() {
  const shown = grid.dataset.files !== "shown";
  keep(FILES_KEY, shown ? "shown" : "hidden");
  showFiles(shown);
  if (shown) {
    const on = $(".skill-file.on") || $('[data-skill-action="add"]');
    if (on && !view.hasFocus) on.focus();
  }
  view.requestMeasure();
}

// How a file shows: its text, its preview, or both. Only Markdown has a
// preview; any other file shows as text whatever the choice.
function markdownFile(path) {
  return /\.(md|markdown)$/i.test(path);
}

function shownMode() {
  return markdownFile(current) ? mode : "edit";
}

function setMode(next, remembered = true) {
  if (!MODES.includes(next)) return;
  const hadFocus = view.hasFocus || previewBox.contains(document.activeElement);
  mode = next;
  if (remembered) keep(MODE_KEY, next);
  showMode();
  if (!hadFocus) return;
  if (shownMode() === "preview") previewBox.focus();
  else view.focus();
}

function showMode() {
  const md = markdownFile(current);
  const shown = shownMode();
  grid.dataset.mode = shown;
  $("[data-skill-modes]").hidden = !md;
  for (const b of document.querySelectorAll("[data-skill-mode]")) {
    b.setAttribute("aria-pressed", String(b.dataset.skillMode === mode));
  }
  editorPane.hidden = shown === "preview";
  previewBox.hidden = shown === "edit";
  view.requestMeasure();
  if (shown !== "edit") renderPreview();
}

// Back to the text, for what only the text shows, such as a line the check
// points at or the changes. The choice that stays is not changed.
function showText() {
  if (shownMode() === "preview") setMode("edit", false);
}

// The preview: the server renders the Markdown as it renders a doc, so it
// reads the same, and none of the file's HTML runs. A newer edit wins over
// an answer still on its way.
let previewTimer = 0;
let previewAsked = 0;
let previewShown = null;

function schedulePreview() {
  if (shownMode() === "edit") return;
  clearTimeout(previewTimer);
  previewTimer = setTimeout(renderPreview, 250);
}

async function renderPreview() {
  clearTimeout(previewTimer);
  const path = current;
  const text = textOf(path);
  const key = path + "\u0000" + text;
  if (previewShown === key) return;
  const asked = ++previewAsked;
  if (previewShown === null) previewBox.dataset.state = "loading";
  let answer = null;
  let problem = "";
  try {
    const { status, answer: got } = await post(data.page + "/preview", { path, text });
    if (status === 200) answer = got;
    else problem = got && got.error ? got.error : "the server answered " + status;
  } catch (e) {
    problem = "the server could not be reached: " + e.message;
  }
  if (asked !== previewAsked || path !== current) return;
  delete previewBox.dataset.state;
  if (!answer) {
    previewShown = null;
    previewBox.textContent = "";
    const p = document.createElement("p");
    p.className = "calm skill-preview-error";
    p.textContent = "The preview could not be made: " + problem + ". Your text is still here; switch to Edit to go on.";
    previewBox.append(p);
    return;
  }
  previewShown = key;
  drawPreview(answer);
  previewBox.dataset.rendered = String(asked);
}

function drawPreview(answer) {
  const top = previewBox.scrollTop;
  previewBox.textContent = "";
  const fields = answer.fields || [];
  if (answer.name || answer.description || fields.length) {
    const head = document.createElement("header");
    head.className = "skill-front";
    if (answer.name) {
      const name = document.createElement("p");
      name.className = "skill-front-name";
      name.textContent = answer.name;
      name.dir = "auto";
      head.append(name);
    }
    if (answer.description) {
      const desc = document.createElement("p");
      desc.className = "skill-front-desc";
      desc.textContent = answer.description;
      desc.dir = "auto";
      head.append(desc);
    }
    if (fields.length) {
      const dl = document.createElement("dl");
      for (const [k, v] of fields) {
        const dt = document.createElement("dt");
        dt.textContent = k;
        const dd = document.createElement("dd");
        dd.textContent = v;
        dd.dir = "auto";
        dl.append(dt, dd);
      }
      head.append(dl);
    }
    previewBox.append(head);
  }
  const body = document.createElement("div");
  body.className = "prose skill-prose";
  // Rendered by the server, which shows any HTML in the file as text and
  // empties links to unsafe schemes; the page's policy runs no inline script.
  body.innerHTML = answer.html;
  if (!body.childElementCount) {
    const empty = document.createElement("p");
    empty.className = "skill-preview-empty";
    empty.textContent = "Nothing to show yet.";
    body.append(empty);
  }
  previewBox.append(body);
  previewBox.scrollTop = top;
}

// A link in the preview: a heading of the file, a file of the skill, or the
// web. A relative link means the skill's folder, not this page.
previewBox.addEventListener("click", (e) => {
  const a = e.target.closest && e.target.closest("a[href]");
  if (!a || !previewBox.contains(a)) return;
  const href = a.getAttribute("href") || "";
  if (/^[a-z][a-z0-9+.-]*:/i.test(href)) return;
  e.preventDefault();
  if (href.startsWith("#")) {
    let id = href.slice(1);
    try { id = decodeURIComponent(id); } catch (_) { /* as written */ }
    const target = previewBox.querySelector("#" + CSS.escape(id));
    if (target) target.scrollIntoView({ block: "start" });
    return;
  }
  const path = linkedFile(href);
  if (path && states.has(path)) {
    open(path);
    return;
  }
  note("That link leads to " + href + ", which is not a file of this skill.");
});

function linkedFile(href) {
  let path = href.split(/[?#]/)[0];
  try { path = decodeURIComponent(path); } catch (_) { return null; }
  if (!path || path.startsWith("/")) return null;
  const parts = current.split("/").slice(0, -1);
  for (const part of path.split("/")) {
    if (part === "" || part === ".") continue;
    if (part === "..") {
      if (!parts.length) return null;
      parts.pop();
    } else parts.push(part);
  }
  return parts.join("/");
}

// Side by side, the preview follows the text as it scrolls.
let scrolled = null;
function watchScroll() {
  if (scrolled) return;
  scrolled = view.scrollDOM;
  scrolled.addEventListener("scroll", () => {
    if (grid.dataset.mode !== "split") return;
    const room = scrolled.scrollHeight - scrolled.clientHeight;
    const share = room > 0 ? scrolled.scrollTop / room : 0;
    previewBox.scrollTop = share * (previewBox.scrollHeight - previewBox.clientHeight);
  }, { passive: true });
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
  $("[data-skill-file-count]").textContent = String(states.size);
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
  schedulePreview();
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
        showText();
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
        // The list's filter and search stay; "new" goes.
        const kept = new URLSearchParams(location.search);
        kept.delete("new");
        const query = kept.toString();
        location.replace(data.page + (query ? "?" + query : ""));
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
  if (on) showText();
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
  showText();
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

// Deleting asks for the skill's name typed in full, as GitHub asks before
// a repository goes, after saying who has the skill now.
const deleteDialog = document.getElementById("ag_skill-delete");

function askDelete() {
  if (!base || !deleteDialog) return;
  const reach = data.reach || {};
  const list = deleteDialog.querySelector("[data-skill-delete-reach]");
  list.textContent = "";
  const line = (text) => {
    const li = document.createElement("li");
    li.textContent = text;
    list.append(li);
  };
  const names = (all) => all.length === 1 ? all[0] : all.slice(0, -1).join(", ") + " and " + all[all.length - 1];
  if (data.project) {
    line("The agents of " + data.project + " lose it.");
  } else {
    if (reach.global) line("Every agent gets it now, in every repo, and loses it.");
    const installed = reach.installed_in || [];
    if (installed.length) {
      line((installed.length === 1 ? "The project " : "The projects ") + names(installed) + (installed.length === 1 ? " installs it" : " install it") + " and lose" + (installed.length === 1 ? "s" : "") + " it.");
    }
    if (!reach.global && !installed.length) line("No agent gets it now: it is in no project and not in the global list.");
  }
  const machines = reach.machines || 0;
  line(machines ? (machines === 1 ? "1 machine holds it" : machines + " machines hold it") + " and drop" + (machines === 1 ? "s" : "") + " it at the next sync." : "No machine has fetched it yet.");
  remember();
  if (dirty()) line("Your changes that are not saved go with it.");
  line("Its history stays on the server.");
  const input = deleteDialog.querySelector("[data-skill-delete-name]");
  input.value = "";
  deleteDialog.querySelector("[data-skill-delete-go]").disabled = true;
  deleteError("");
  deleteDialog.showModal();
  input.focus();
}

function deleteError(text) {
  const box = deleteDialog.querySelector("[data-skill-delete-error]");
  box.textContent = text || "";
  box.hidden = !text;
}

if (deleteDialog) {
  const input = deleteDialog.querySelector("[data-skill-delete-name]");
  const go = deleteDialog.querySelector("[data-skill-delete-go]");
  input.addEventListener("input", () => {
    go.disabled = input.value.trim() !== data.name;
  });
  deleteDialog.querySelector("[data-skill-delete-close]").addEventListener("click", () => deleteDialog.close());
  deleteDialog.addEventListener("click", (e) => { if (e.target === deleteDialog) deleteDialog.close(); });
  deleteDialog.querySelector("[data-skill-delete-form]").addEventListener("submit", (e) => {
    e.preventDefault();
    if (input.value.trim() !== data.name) {
      deleteError("Type " + data.name + " exactly to delete it.");
      return;
    }
    remove(input.value.trim());
  });
}

async function remove(confirmed) {
  if (!base || busy) return;
  busy = true;
  const go = deleteDialog.querySelector("[data-skill-delete-go]");
  go.disabled = true;
  deleteError("");
  try {
    const { status, answer } = await post(data.page + "/delete", { base, confirm: confirmed });
    if (status === 204) {
      deleted = true;
      location.href = data.list || "/skills";
      return;
    }
    if (status === 202) {
      deleteDialog.close();
      note(answer.error, { href: "/approvals", label: "Open the approvals" });
    } else {
      deleteError(answer && answer.error ? answer.error : "The server answered " + status + ".");
      go.disabled = false;
    }
  } catch (e) {
    deleteError("The server could not be reached, so nothing was deleted: " + e.message);
    go.disabled = false;
  } finally {
    busy = false;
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
  else if (what === "delete") askDelete();
  else if (what === "files") toggleFiles();
});

document.addEventListener("click", (e) => {
  const button = e.target.closest && e.target.closest("[data-skill-mode]");
  if (button) setMode(button.dataset.skillMode);
});

// ⌘ on a Mac and Ctrl elsewhere, so a Mac keeps Ctrl+B and Ctrl+E for the
// cursor in the text.
document.addEventListener("keydown", (e) => {
  if ((e.metaKey || e.ctrlKey) && !e.altKey && e.key.toLowerCase() === "s") {
    e.preventDefault();
    save();
    return;
  }
  const mod = isMac ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey;
  if (!mod || e.altKey || e.isComposing || document.querySelector("dialog[open]")) return;
  const key = e.key.toLowerCase();
  if (key === "b" && !e.shiftKey) {
    e.preventDefault();
    toggleFiles();
  } else if (key === "e" && !e.shiftKey && markdownFile(current)) {
    e.preventDefault();
    setMode(mode === "preview" ? "edit" : "preview");
  } else if ((e.key === "\\" || e.code === "Backslash") && !e.shiftKey && markdownFile(current)) {
    e.preventDefault();
    setMode(mode === "split" ? "edit" : "split");
  }
});

let deleted = false;
window.addEventListener("beforeunload", (e) => {
  remember();
  if (!deleted && dirty()) e.preventDefault();
});

showFiles(filesShown());
watchScroll();
showMode();
drawFiles();
if (!base) state("Not saved");
ready.then(runCheck);
document.body.dataset.skillEditor = "ready";
