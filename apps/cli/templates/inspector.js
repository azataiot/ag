(function () {
  "use strict";
  const doc = document.getElementById("a3t_doc");
  const shell = document.getElementById("a3t_doc-shell");
  const inspector = document.getElementById("a3t_inspector");
  const title = document.getElementById("a3t_inspector-title");
  const panels = Array.from(inspector.querySelectorAll("[data-panel]"));
  const buttons = Array.from(document.querySelectorAll("[data-open-panel]"));
  // Wide: the inspector sits beside the doc. shell.js sets data-roomy from
  // the width the sidebar leaves.
  const wide = { get matches() { return document.documentElement.hasAttribute("data-roomy"); } };
  const preview = document.querySelector(".file-preview");
  const paths = new Map();
  const folders = new Map();
  const tree = inspector.querySelector(".file-tree");
  const search = inspector.querySelector(".file-search");
  const key = "a3t-reader:" + doc.dataset.docUrl;
  let readingPosition = null;
  let saved = {};
  try { saved = JSON.parse(sessionStorage.getItem(key)) || {}; } catch {}
  function save() {
    try { sessionStorage.setItem(key, JSON.stringify(saved)); } catch {}
  }
  function element(tag, text, cls) {
    const node = document.createElement(tag);
    if (text) node.textContent = text;
    if (cls) node.className = cls;
    return node;
  }
  function directory(path) {
    if (!path) return tree;
    if (folders.has(path)) return folders.get(path);
    const bits = path.split("/");
    const name = bits.pop();
    const parent = directory(bits.join("/"));
    const folder = element("details");
    folder.append(element("summary", name));
    folder.open = (saved.folders || []).includes(path) || !!preview?.dataset.file.startsWith(path + "/");
    parent.append(folder);
    folders.set(path, folder);
    folder.addEventListener("toggle", () => {
      if (!search.value) {
        saved.folders = Array.from(folders).filter(([, node]) => node.open).map(([p]) => p);
        save();
      }
    });
    return folder;
  }
  if (tree) {
    for (const link of tree.querySelectorAll("a")) {
      const path = link.dataset.filePath;
      paths.set(path, link);
      const bits = path.split("/");
      const mark = link.querySelector(".file-mark");
      link.textContent = bits.pop();
      if (mark) link.append(mark);
      link.title = path;
      if (path === preview?.dataset.file) link.setAttribute("aria-current", "page");
      directory(bits.join("/")).append(link);
    }
    const empty = element("p", "No matching files.");
    tree.after(empty);
    function filter() {
      const term = search.value.trim().toLowerCase();
      let matches = 0;
      for (const [path, link] of paths) {
        link.hidden = !path.toLowerCase().includes(term);
        if (!link.hidden) matches++;
      }
      for (const [path, folder] of folders) {
        folder.hidden = !folder.querySelector("a:not([hidden])");
        folder.open = term ? !folder.hidden : (saved.folders || []).includes(path) || !!preview?.dataset.file.startsWith(path + "/");
      }
      empty.hidden = matches > 0;
    }
    search.value = saved.search || "";
    if (preview && !preview.dataset.file.toLowerCase().includes(search.value.trim().toLowerCase())) search.value = "";
    filter();
    search.addEventListener("input", () => { saved.search = search.value; save(); filter(); });
    for (const mention of doc.querySelectorAll("code, .code-path")) {
      if (mention.closest("a, pre, .q-card")) continue;
      const file = paths.get(mention.textContent);
      if (!file) continue;
      const link = element("a");
      link.href = file.href;
      link.className = "file-mention";
      mention.replaceWith(link);
      link.append(mention);
    }
  }

  const graph = inspector.querySelector("[data-graph]");
  async function loadGraph() {
    if (graph.dataset.loading) return;
    graph.dataset.loading = "true";
    graph.textContent = "Loading connections…";
    try {
      const response = await fetch(doc.dataset.docUrl + "/connections");
      if (!response.ok) throw Error();
      const data = await response.json();
      graph.replaceChildren();
      function group(label, edges) {
        const section = element("section", "", "graph-group");
        section.append(element("h3", label));
        if (edges.length) {
          const list = element("ul");
          for (const edge of edges) {
            const item = element("li");
            const a = element("a", edge.label);
            a.href = edge.href;
            item.append(a);
            list.append(item);
          }
          section.append(list);
        } else section.append(element("p", "None"));
        graph.append(section);
      }
      group("Links to this document", data.incoming);
      const center = element("div", "", "graph-center");
      if (data.incoming.length) center.append(element("span", "↓"));
      center.append(element("strong", document.querySelector(".crumbs .here")?.textContent || "This document"));
      if (data.outgoing.length || data.external.length) center.append(element("span", "↓"));
      graph.append(center);
      group("Links from this document", data.outgoing);
      if (data.external.length) group("External links", data.external);
      if (data.incomplete) graph.append(element("p", "Some documents could not be read."));
    } catch {
      graph.textContent = "Could not load connections. ";
      const retry = element("button", "Retry");
      retry.addEventListener("click", loadGraph);
      graph.append(retry);
    } finally { delete graph.dataset.loading; }
  }

  function defaultPanel() {
    if (location.hash === "#a3t_comments" || location.hash.startsWith("#c-")) return "comments";
    if (!wide.matches) return "";
    if (preview) return "files";
    return Number(doc.dataset.open) ? "comments" : paths.size ? "files" : "";
  }
  function show(name, focus) {
    const button = buttons.find(b => b.dataset.openPanel === name);
    const wasOpen = !!shell.dataset.panel;
    if (!wide.matches && !wasOpen && button) readingPosition = window.scrollY;
    shell.dataset.panel = button ? name : "";
    inspector.hidden = !button;
    for (const panel of panels) panel.hidden = panel.dataset.panel !== name;
    for (const b of buttons) b.setAttribute("aria-expanded", String(b === button));
    if (button) {
      title.textContent = button.title;
      if (focus) inspector.querySelector(name === "files" && search ? ".file-search" : name === "comments" ? "#a3t_comments [data-close-panel]" : ".inspector-head [data-close-panel]")?.focus({preventScroll:true});
    }
    if (!wide.matches && button && !wasOpen) window.scrollTo(0, 0);
    if (!wide.matches && !button && wasOpen && readingPosition !== null) window.scrollTo(0, readingPosition);
    if (name === "connections") loadGraph();
    window.dispatchEvent(new Event("resize"));
  }
  function statePanel() {
    const requested = new URLSearchParams(location.search).get("panel");
    show(requested ?? defaultPanel(), false);
  }
  function change(name, focus = true) {
    if (shell.dataset.panel === name) return;
    const old = buttons.find(b => b.dataset.openPanel === shell.dataset.panel);
    const url = new URL(location.href);
    url.searchParams.set("panel", name || "closed");
    history.pushState(null, "", url);
    show(name, focus);
    if (!name && focus) old?.focus({preventScroll:true});
  }
  for (const button of buttons) button.addEventListener("click", () => {
    const name = button.dataset.openPanel;
    change(shell.dataset.panel === name ? "" : name);
  });
  // The comments' close button comes back with each refresh of the list,
  // so the inspector listens for any close button inside it.
  inspector.addEventListener("click", e => { if (e.target.closest("[data-close-panel]")) change(""); });
  window.addEventListener("popstate", statePanel);
  window.addEventListener("ag-roomy", statePanel);
  document.addEventListener("keydown", e => {
    if (e.defaultPrevented || e.key !== "Escape" || inspector.hidden || document.querySelector("dialog[open], :popover-open") || !inspector.contains(document.activeElement)) return;
    change("");
  });
  document.addEventListener("click", e => {
    const a = e.target.closest("a");
    if (!a || e.ctrlKey || e.metaKey || e.shiftKey || e.altKey) return;
    if (!preview && (a.matches(".file-mention,[data-file-path]"))) {
      saved.returnTo = location.pathname + location.search + location.hash;
      saved.scroll = !wide.matches && shell.dataset.panel ? readingPosition ?? 0 : window.scrollY;
      save();
    }
    if (a.matches("[data-back-report]") && saved.returnTo && new URL(saved.returnTo, location.origin).pathname === doc.dataset.docUrl) {
      saved.restore = true;
      save();
      const report = new URL(saved.returnTo, location.origin);
      if (!wide.matches) report.searchParams.set("panel", "closed");
      a.href = report.href;
    }
    if (a.hash === "#a3t_comments" || a.hash.startsWith("#c-")) {
      if (a.pathname !== location.pathname || a.origin !== location.origin) return;
      const target = document.getElementById(a.hash.slice(1));
      if (!target) return;
      e.preventDefault();
      const url = new URL(location.href);
      url.hash = a.hash;
      url.searchParams.set("panel", "comments");
      history.pushState(null, "", url);
      show("comments", false);
      const action = target.querySelector("[data-thread-reply], [data-page-comment]");
      action?.focus({preventScroll:true});
      target.scrollIntoView({block: "center"});
    }
  });
  document.addEventListener("a3t-open-comments", () => change("comments", false));
  document.addEventListener("a3t-show-reader", () => { if (!wide.matches) change("", false); });
  statePanel();
  if (!preview && saved.restore) {
    delete saved.restore;
    save();
    requestAnimationFrame(() => window.scrollTo(0, saved.scroll || 0));
  }
}());
