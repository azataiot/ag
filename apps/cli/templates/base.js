// The console around every page: the sidebar, its live counts, the command
// palette and the keys that work anywhere.
(function () {
  var root = document.documentElement, body = document.body;
  // These lists stood on the start page before Docs had a page of its own.
  function moveOld() { if (location.pathname === "/" && /^#(recent|yours)$/.test(location.hash)) location.replace("/search" + location.hash); }
  moveOld();
  window.addEventListener("hashchange", moveOld);
  var side = document.getElementById("ag_side");
  var store = null;
  try { store = window.localStorage; } catch (e) { store = null; }
  function save(key, value) { try { if (store) { if (value == null) store.removeItem(key); else store.setItem(key, value); } } catch (e) { /* private mode */ } }
  var listeners = [];
  var ag = window.agConsole = { nav: null, carry: [], onNav: function (f) { listeners.push(f); if (ag.nav) f(ag.nav); }, diagrams: diagrams };

  // The settings of Mermaid, with the colors of the page. Mermaid makes each
  // color it is not told from another one, so the list names them all.
  function diagrams(more) {
    var look = getComputedStyle(root);
    function color(name) { return look.getPropertyValue("--" + name).trim(); }
    var v = {};
    function set(name, keys) { keys.split(" ").forEach(function (key) { v[key] = color(name); }); }
    set("surface", "background edgeLabelBackground labelBackgroundColor labelBackground relationLabelBackground compositeBackground altSectionBkgColor quadrant1Fill quadrant3Fill sequenceNumberColor rowOdd attributeBackgroundColorOdd emUiFill commitLabelBackground");
    set("surface-2", "clusterBkg tertiaryColor altBackground compositeTitleBackground sectionBkgColor sectionBkgColor2 quadrant2Fill quadrant4Fill rectBkgColor rowEven attributeBackgroundColorEven emSwimlaneBackgroundOdd excludeBkgColor doneTaskBkgColor");
    set("accent-soft", "primaryColor mainBkg nodeBkg stateBkg actorBkg labelBoxBkgColor personBkg requirementBackground tagLabelBackground taskBkgColor");
    set("sunk", "secondaryColor activationBkgColor");
    set("attn-bg", "activeTaskBkgColor noteBkgColor emEventFill");
    set("no-bg", "critBkgColor errorBkgColor");
    set("accent-line", "primaryBorderColor nodeBorder actorBorder labelBoxBorderColor personBorder requirementBorderColor tagLabelBorder tagBorder taskBorderColor stateBorder");
    set("line-strong", "secondaryBorderColor tertiaryBorderColor border2 clusterBorder compositeBorder innerEndBackground activationBorderColor gridColor doneTaskBorderColor quadrantInternalBorderStrokeFill quadrantExternalBorderStrokeFill pieStrokeColor pieOuterStrokeColor archGroupBorderColor emUiStroke emSwimlaneBackgroundStroke");
    set("attn-dot", "noteBorderColor activeTaskBorderColor emEventStroke");
    set("no", "critBorderColor todayLineColor vertLineColor errorTextColor wardleyEvolutionColor");
    set("muted", "lineColor arrowheadColor defaultLinkColor actorLineColor signalColor transitionColor specialStateColor relationColor archEdgeColor archEdgeArrowColor emArrowhead emRelationStroke");
    set("accent", "taskTextClickableColor quadrantPointFill");
    set("ink", "primaryTextColor secondaryTextColor tertiaryTextColor textColor titleColor nodeTextColor noteTextColor actorTextColor labelTextColor loopTextColor signalTextColor taskTextColor taskTextOutsideColor taskTextLightColor taskTextDarkColor transitionLabelColor stateLabelColor classText relationLabelColor requirementTextColor commitLabelColor tagLabelColor branchLabelColor scaleLabelColor pieTitleTextColor pieSectionTextColor pieLegendTextColor vennTitleTextColor vennSetTextColor quadrant1TextFill quadrant2TextFill quadrant3TextFill quadrant4TextFill quadrantPointTextFill quadrantXAxisTextFill quadrantYAxisTextFill quadrantTitleFill");
    // The parts of a chart take the colors of the letter marks in turn.
    var soft = [], strong = [];
    for (var i = 0; i < 12; i++) {
      var k = "k" + [0, 6, 2, 4, 1, 3, 5][i % 7];
      soft.push(color(k + "-bg"));
      strong.push(color(k));
      v["cScale" + i] = v["pie" + (i + 1)] = v["fillType" + i] = soft[i];
      v["cScalePeer" + i] = v["cScaleInv" + i] = strong[i];
      v["actor" + i] = strong[i];
      v["cScaleLabel" + i] = color("ink");
      v["surface" + i] = v["surfacePeer" + i] = soft[i];
      v["git" + i] = v["gitInv" + i] = v["venn" + i] = strong[i];
      v["gitBranchLabel" + i] = color("on-ink");
    }
    v.pieOpacity = "1";
    v.useGradient = false;
    v.dropShadow = "none";
    v.xyChart = { plotColorPalette: strong.join(",") };
    ["titleColor", "dataLabelColor", "legendTextColor", "xAxisTitleColor", "xAxisLabelColor", "yAxisTitleColor", "yAxisLabelColor"].forEach(function (key) { v.xyChart[key] = color("ink"); });
    ["xAxisTickColor", "xAxisLineColor", "yAxisTickColor", "yAxisLineColor"].forEach(function (key) { v.xyChart[key] = color("muted"); });
    v.xyChart.backgroundColor = color("surface");
    v.radar = { axisColor: color("muted"), graticuleColor: color("line-strong") };
    // These parts have a color, or a filter over one, that no setting names.
    var css = [
      "marker path { stroke: var(--muted); }",
      ".labelBkg { background-color: var(--surface); }",
      ".face { fill: var(--surface); stroke: var(--muted); }",
      ".mouth, .journey-section, .task { stroke: var(--muted); }",
      ".face + g circle { fill: var(--muted); stroke: var(--muted); }",
      "circle[class^=actor-] { stroke: var(--muted); }",
      ".eventWrapper { filter: none; }"
    ].join("\n");
    return Object.assign({ startOnLoad: false, theme: "base", themeVariables: v, themeCSS: css }, more);
  }

  // The sidebar stays beside every page on wide screens, docs included,
  // and slides over the page on narrow ones.
  var wide = window.matchMedia ? window.matchMedia("(min-width: 900px)") : { matches: true };
  function docked() { return !!side && wide.matches; }
  var opener = document.getElementById("ag_side-open"), scrim = document.getElementById("ag_side-scrim");
  function setDrawer(open) {
    if (!side) return;
    root.toggleAttribute("data-side-open", open);
    if (scrim) scrim.hidden = !open;
    if (opener) opener.setAttribute("aria-expanded", String(open));
    if (open) { var first = side.querySelector("[aria-current=page]") || side.querySelector(".side-link"); if (first) first.focus(); }
    else if (opener && side.contains(document.activeElement)) opener.focus();
  }
  function setHidden(hidden) {
    var inside = side.contains(document.activeElement), onOpener = opener === document.activeElement;
    if (hidden) root.setAttribute("data-side", "hidden"); else root.removeAttribute("data-side");
    save("ag.side", hidden ? "hidden" : null);
    if (window.agRoomy) window.agRoomy();
    if (opener) {
      opener.setAttribute("aria-expanded", String(!hidden));
      if (hidden && inside) opener.focus();
      if (!hidden && onOpener) side.querySelector(".side-link").focus();
    }
  }
  ag.toggleSide = function () {
    if (!side) return;
    if (docked()) setHidden(root.getAttribute("data-side") !== "hidden");
    else setDrawer(!root.hasAttribute("data-side-open"));
  };
  if (side) {
    var close = document.getElementById("ag_side-close"), hide = document.getElementById("ag_side-hide");
    if (close) close.addEventListener("click", function () { setDrawer(false); });
    if (hide) hide.addEventListener("click", function () { hide.closest("[popover]").hidePopover(); ag.toggleSide(); });
    // Without this script the opener is a link to the sidebar, which the
    // style then shows. With it, it is a button.
    if (opener) {
      opener.setAttribute("role", "button");
      opener.setAttribute("aria-controls", "ag_side");
      opener.setAttribute("aria-expanded", "false");
      opener.addEventListener("click", function (e) { e.preventDefault(); ag.toggleSide(); });
      opener.addEventListener("keydown", function (e) { if (e.key === " ") { e.preventDefault(); ag.toggleSide(); } });
    }
    if (scrim) scrim.addEventListener("click", function () { setDrawer(false); });
    side.addEventListener("keydown", function (e) { if (e.key === "Escape" && root.hasAttribute("data-side-open")) { e.preventDefault(); setDrawer(false); } });
    if (wide.addEventListener) wide.addEventListener("change", function () { setDrawer(false); });
  }

  // Keyboard shortcuts help.
  var keysDlg = document.getElementById("ag_keys-dlg");
  ag.showKeys = function () {
    if (!keysDlg || !keysDlg.showModal) return;
    if (keysDlg.open) keysDlg.close(); else keysDlg.showModal();
  };
  if (keysDlg) keysDlg.addEventListener("click", function (e) { if (e.target === keysDlg || e.target.closest("[data-keys-close]")) keysDlg.close(); });
  var keysBtn = document.getElementById("ag_keys");
  if (keysBtn) keysBtn.addEventListener("click", function () { keysBtn.closest("[popover]").hidePopover(); ag.showKeys(); });

  // Projects and live counts.
  var projectList = document.getElementById("ag_side-projects");
  var fresh = document.getElementById("ag_fresh");
  function here(name) {
    var path = location.pathname, base = "/p/" + encodeURIComponent(name);
    if (path === base || path.indexOf(base + "/") === 0) return true;
    return (path === "/work" || path.indexOf("/work/") === 0) && new URLSearchParams(location.search).get("project") === name;
  }
  function projectNames() {
    return Array.prototype.map.call(projectList.querySelectorAll(".side-text"), function (el) { return el.textContent; });
  }
  function drawProjects(projects, marks) {
    if (!projectList) return;
    var shown = projectNames();
    if (projects.length && shown.join("/") === projects.join("/")) return;
    // An answer may come without marks: a project then keeps the one it has.
    var kept = {};
    projectList.querySelectorAll(".side-link").forEach(function (a, i) {
      var dot = a.querySelector(".side-dot");
      kept[shown[i]] = { tone: dot.className.replace("side-dot", "").trim(), initial: dot.textContent };
    });
    projectList.textContent = "";
    if (!projects.length) {
      var none = document.createElement("li");
      none.className = "side-none";
      none.textContent = "No projects yet";
      projectList.appendChild(none);
      return;
    }
    projects.forEach(function (name, i) {
      var li = document.createElement("li"), a = document.createElement("a"), dot = document.createElement("span"), label = document.createElement("span"), count = document.createElement("span");
      var mark = marks[i] || (Object.hasOwn(kept, name) ? kept[name] : null);
      a.className = "side-link";
      a.href = "/p/" + encodeURIComponent(name);
      a.title = i < 9 ? name + " (G " + (i + 1) + ")" : name;
      if (here(name)) a.setAttribute("aria-current", "page");
      dot.className = mark ? "side-dot " + mark.tone : "side-dot";
      dot.setAttribute("aria-hidden", "true");
      dot.textContent = mark ? mark.initial : "";
      label.className = "side-text";
      label.dir = "auto";
      label.textContent = name;
      count.className = "side-count attn";
      count.title = "What waits for you in this project";
      count.hidden = true;
      a.appendChild(dot); a.appendChild(label); a.appendChild(count);
      li.appendChild(a); projectList.appendChild(li);
    });
  }
  // How a count reads: one that may be too low ends in "+", and "!" stands
  // for one that is not known, as the server writes the counts.
  function counted(n, partial) { return n > 99 ? "99+" : partial ? (n ? n + "+" : "!") : String(n); }
  // What waits in each project, in the order of the list.
  function drawWaits(projects, waits, unsure) {
    if (!projectList) return;
    projectList.querySelectorAll(".side-count").forEach(function (el, i) {
      var n = waits[projects[i]] || 0, partial = unsure.indexOf(projects[i]) >= 0;
      el.textContent = counted(n, partial);
      el.hidden = n === 0 && !partial;
    });
  }
  function drawCounts(counts) {
    document.querySelectorAll("[data-count]").forEach(function (el) {
      var k = el.getAttribute("data-count"), n = counts ? counts[k] : 0;
      var partial = !!counts && (n === null || (k === "inbox" && counts.inbox_partial));
      n = n || 0;
      el.textContent = counted(n, partial);
      el.hidden = n === 0 && !partial;
    });
  }
  function took(nav) {
    ag.nav = nav;
    drawProjects(nav.projects || [], nav.marks || []);
    drawWaits(nav.projects || [], nav.waits || {}, nav.unsure || []);
    drawCounts(nav.counts);
    listeners.forEach(function (f) { f(nav); });
  }
  // The server wrote the projects into this page. The counts come fresh from
  // the stream, and no page keeps them: the next one may be another person's.
  if (projectList) ag.nav = { projects: projectNames() };
  function poll() {
    if (!window.fetch || !side) return;
    fetch("/nav", { headers: { Accept: "application/json" } })
      .then(function (r) { if (!r.ok) throw new Error(); return r.json(); })
      .then(function (nav) { took(nav); alive(nav.state); })
      .catch(lose);
  }
  // Each visible tab holds one event stream: it sends the
  // sidebar when it changes, and says when something was written so a live
  // page patches its rows. A hidden tab lets its stream go, since a browser
  // holds only a few connections to one server, and takes a fresh one when
  // it shows again. A browser with no streams falls back to asking.
  var stream = null, asking = 0;
  // The page says when it hears nothing more from the server, since old rows
  // look the same as fresh ones. A short cut, as a server that starts again,
  // stays quiet. The server says something every 15 seconds, so a longer
  // silence is a cut that the browser did not see.
  var GRACE = 4000, SILENCE = 45000, DEADLINE = 8000;
  var lostLine = document.getElementById("ag_lost"), lost = false, graceTimer = 0, silenceTimer = 0, retryTimer = 0;
  function lose() {
    if (!lost && !graceTimer) graceTimer = setTimeout(function () { lost = true; if (lostLine) lostLine.hidden = false; }, GRACE);
  }
  function heard() {
    clearTimeout(graceTimer); graceTimer = 0;
    lost = false;
    if (lostLine) lostLine.hidden = true;
  }
  function restart() { quiet(); listen(); }
  // The timer runs from the start of the wait, since a line that opens and
  // says nothing is cut too.
  function watch() {
    clearTimeout(silenceTimer);
    silenceTimer = setTimeout(function () { lose(); restart(); }, SILENCE);
  }
  // Each event names the state of the server it speaks of, and so does the
  // page. `shown` is the state of the rows on the page, and moves only when
  // they are in place. While it is not `state`, the page has news to show.
  var state = root.getAttribute("data-state") || "", shown = state;
  function alive(id) {
    watch();
    var moved = !!id && id !== state;
    if (moved) state = id;
    patch();
    // A page that asks for its rows hears from their answer.
    if (!patching) heard();
    if (moved) document.dispatchEvent(new CustomEvent("ag-changed"));
  }
  function listen() {
    if (stream || document.hidden) return;
    if (!window.EventSource) {
      watch();
      poll();
      if (!asking) asking = setInterval(function () { if (!document.hidden) poll(); }, 20000);
      return;
    }
    watch();
    stream = new EventSource("/events");
    stream.addEventListener("nav", function (e) {
      var nav;
      try { nav = JSON.parse(e.data); } catch (err) { return; }
      took(nav);
      alive(e.lastEventId);
    });
    ["still", "changed"].forEach(function (name) {
      stream.addEventListener(name, function (e) { alive(e.lastEventId); });
    });
    stream.addEventListener("error", function () {
      lose();
      // The browser tries again by itself, unless the server refused.
      if (stream && stream.readyState === 2) {
        quiet();
        retryTimer = setTimeout(listen, 5000);
      }
    });
  }
  function quiet() {
    clearTimeout(silenceTimer); clearTimeout(retryTimer);
    if (stream) { stream.close(); stream = null; }
  }
  window.addEventListener("offline", lose);
  window.addEventListener("online", function () { if (side) restart(); });
  // Every page with the sidebar listens; the sign-in page has none.
  if (side) listen();
  document.addEventListener("visibilitychange", function () {
    if (document.hidden) { quiet(); clearTimeout(graceTimer); graceTimer = 0; }
    else if (side) listen();
  });
  window.addEventListener("pagehide", quiet);

  // A live page patches itself: it fetches its own address and swaps in the
  // rows that differ, keeping the rest, the scroll and the cursor's row. A
  // person who types, has a dialog open or left something in a form is not
  // interrupted: the page offers a reload, and patches itself once they are
  // done. A screen reader hears how many rows changed.
  var said = document.getElementById("ag_said"), patching = false, idleTimer = 0;
  function unsent(el) {
    if (/^(checkbox|radio)$/.test(el.type)) return el.checked !== el.defaultChecked;
    if (!el.options) return "defaultValue" in el && el.value !== el.defaultValue;
    var set = Array.prototype.filter.call(el.options, function (o) { return o.defaultSelected; });
    if (!set.length && !el.multiple) return el.selectedIndex > 0;
    return Array.prototype.some.call(el.options, function (o) { return o.selected !== o.defaultSelected; });
  }
  // The forms of an item beside its list hold nothing back: split.js patches
  // around what is in them.
  function busy() {
    var a = document.activeElement, own = ag.split ? ":not([data-pane] form)" : "";
    return layerOpen() || (a && editable(a) && !(ag.split && a.closest("[data-pane] form"))) || !!document.querySelector("main form[data-mode]" + own)
      || Array.prototype.some.call(document.querySelectorAll("main form" + own), function (f) { return Array.prototype.some.call(f.elements, unsent); });
  }
  function key(li) {
    var row = li.querySelector("[data-ui-item], [data-row]");
    return li.id || (row && (row.getAttribute("data-ui-item") || row.getAttribute("data-row"))) || "";
  }
  // The rows of a list by their keys, or none when a row has no key of its
  // own.
  function keyed(list) {
    var rows = new Map(), all = Array.prototype.slice.call(list.children);
    all.forEach(function (li) { if (key(li)) rows.set(key(li), li); });
    return rows.size === all.length ? rows : null;
  }
  function patchList(now, next) {
    // Both lists are copied first: a row moved into the page leaves `next`,
    // and the live child lists would skip the rows after it.
    var keep = keyed(now), rows = keyed(next), count = 0, before = null;
    if (!keep || !rows) {
      now.replaceChildren.apply(now, Array.prototype.slice.call(next.children));
      return 1;
    }
    rows.forEach(function (li, k) {
      var old = keep.get(k);
      if (old) {
        keep.delete(k);
        if (old.outerHTML !== li.outerHTML) {
          var mine = cursor && old.contains(cursor);
          old.replaceWith(li);
          old = li;
          count++;
          if (mine) { var row = li.querySelector(".row, [data-row]") || li; cursor = row; row.classList.add("is-cursor"); }
        }
        var after = before ? before.nextSibling : now.firstChild;
        if (old !== after) now.insertBefore(old, after);
        before = old;
      } else {
        now.insertBefore(li, before ? before.nextSibling : now.firstChild);
        before = li;
        count++;
      }
    });
    keep.forEach(function (li) { li.remove(); count++; });
    return count;
  }
  function patchInto(now, next) {
    if (now.outerHTML === next.outerHTML) return 0;
    var lists = now.querySelectorAll(".list"), nextLists = next.querySelectorAll(".list");
    var same = now.children.length === next.children.length && lists.length === nextLists.length;
    if (same) {
      var count = 0, olds = Array.prototype.slice.call(now.children), news = Array.prototype.slice.call(next.children);
      for (var i = 0; i < olds.length; i++) {
        var a = olds[i], b = news[i];
        if (a.outerHTML === b.outerHTML) continue;
        var la = a.matches(".list") ? [a] : a.querySelectorAll(".list"), lb = b.matches(".list") ? [b] : b.querySelectorAll(".list");
        var shell = a.cloneNode(true), shellNext = b.cloneNode(true);
        Array.prototype.forEach.call(shell.matches(".list") ? [shell] : shell.querySelectorAll(".list"), function (l) { l.innerHTML = ""; });
        Array.prototype.forEach.call(shellNext.matches(".list") ? [shellNext] : shellNext.querySelectorAll(".list"), function (l) { l.innerHTML = ""; });
        if (la.length === lb.length && shell.outerHTML === shellNext.outerHTML) {
          for (var j = 0; j < la.length; j++) count += patchList(la[j], lb[j]);
        } else {
          a.replaceWith(b);
          count++;
        }
      }
      return count;
    }
    now.replaceChildren.apply(now, Array.prototype.slice.call(next.childNodes));
    return 1;
  }
  function wait() {
    if (fresh) fresh.hidden = false;
    clearTimeout(idleTimer);
    idleTimer = setTimeout(patch, 1000);
  }
  function later() {
    clearTimeout(idleTimer);
    idleTimer = setTimeout(patch, 300);
  }
  ag.patchInto = patchInto;
  function patch() {
    var main = document.querySelector("main[data-live]:not(.mail-page)");
    if (patching) return;
    if (!main) shown = state;
    if (shown === state) return;
    if (ag.split && ag.split.loading()) return later();
    if (busy()) return wait();
    var next = state, at = location.href;
    patching = true;
    fetch(location.href, { headers: { Accept: "text/html" }, cache: "no-store", signal: AbortSignal.timeout(DEADLINE) })
      // An item that is gone has a page that says so.
      .then(function (r) { if (!r.ok && !(ag.split && r.status === 404)) throw new Error(); return r.text(); })
      .then(function (html) {
        var page = new DOMParser().parseFromString(html, "text/html").querySelector("main[data-live]");
        if (!page) throw new Error();
        heard();
        patching = false;
        // The person went on to another item meanwhile.
        if (ag.split && (ag.split.loading() || location.href !== at)) return later();
        if (busy()) return wait();
        ag.carry.forEach(function (f) { f(main, page); });
        var count = ag.split ? ag.split.patch(page) : patchInto(main, page);
        if (count && said) said.textContent = count === 1 ? "1 row updated" : count + " rows updated";
        if (fresh) fresh.hidden = true;
        shown = next;
        patch();
      })
      // The stream is up but the page did not come, whole and in time: it is
      // old until it does, and the next event asks for it again.
      .catch(function () { patching = false; lose(); });
  }

  // What the person did to a live page goes into the fetched one before the
  // two are compared: a fold they opened stays open, and a
  // project of Work that they closed stays closed.
  ag.carry.push(function (main, next) {
    main.querySelectorAll("details[id]").forEach(function (d) {
      var same = next.querySelector("#" + CSS.escape(d.id));
      if (same && (d.open || d.matches(".work-group"))) same.open = d.open;
    });
  });

  // A tag chip inside a row's link searches by its tag instead of
  // opening the row: a link cannot hold another link, so it is a span.
  document.addEventListener("click", function (e) {
    var chip = e.target.closest && e.target.closest("[data-tag-href]");
    if (!chip) return;
    e.preventDefault();
    e.stopPropagation();
    var href = chip.getAttribute("data-tag-href");
    if (e.metaKey || e.ctrlKey) window.open(href, "_blank");
    else location.href = href;
  }, true);

  // "Load older" adds the next page's rows in place. The address then
  // names the window shown (`through` its last row), so a live patch and a
  // reload keep the rows that were added. Without a script it is a link.
  document.addEventListener("click", function (e) {
    var a = e.target.closest && e.target.closest("a[data-older]");
    var list = a && document.getElementById(a.getAttribute("data-older"));
    if (!list || !window.fetch || !window.URL || e.button || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
    e.preventDefault();
    if (a.getAttribute("aria-busy")) return;
    a.setAttribute("aria-busy", "true");
    fetch(a.href, { headers: { Accept: "text/html" } })
      .then(function (r) { if (!r.ok) throw new Error(); return r.text(); })
      .then(function (html) {
        var doc = new DOMParser().parseFromString(html, "text/html");
        var more = doc.getElementById(list.id), box = a.closest(".older"), next = box && doc.getElementById(box.id);
        if (!more || !next) throw new Error();
        var have = {}, added = 0;
        Array.prototype.forEach.call(list.children, function (li) { have[key(li)] = true; });
        Array.prototype.slice.call(more.children).forEach(function (li) { if (!have[key(li)]) { list.appendChild(li); added++; } });
        box.replaceWith(next);
        var url = new URL(location.href);
        if (next.getAttribute("data-last")) url.searchParams.set("through", next.getAttribute("data-last"));
        history.replaceState(history.state, "", url);
        if (said) said.textContent = added === 1 ? "1 older row added" : added + " older rows added";
      })
      .catch(function () { location.href = a.href; });
  });
  ag.reload = function () { location.reload(); };
  // A page that changes the counts itself, as mail marking what you open
  // read, asks for the counts after its change.
  ag.settle = poll;
  var freshGo = document.getElementById("ag_fresh-go");
  if (freshGo) freshGo.addEventListener("click", ag.reload);

  // Lists: j and k walk the rows of the page, Enter or o opens one.
  var cursor = null;
  function rows() {
    return Array.prototype.filter.call(document.querySelectorAll("main .list > li:not([hidden]) > .row, main [data-row]"), function (el) {
      // A row in a closed fold still has an offset parent.
      return el.checkVisibility ? el.checkVisibility() : el.offsetParent !== null;
    });
  }
  function select(el) {
    if (cursor) cursor.classList.remove("is-cursor");
    cursor = el;
    if (!el) return;
    el.classList.add("is-cursor");
    if (el.tagName !== "A" && !el.hasAttribute("tabindex")) el.setAttribute("tabindex", "-1");
    el.focus({ preventScroll: true });
    el.scrollIntoView({ block: "nearest" });
    document.dispatchEvent(new CustomEvent("ag-select", { detail: el }));
  }
  ag.select = select;
  ag.step = function (delta) {
    var list = rows();
    if (!list.length) return false;
    var i = list.indexOf(cursor);
    if (i < 0) i = list.indexOf(document.activeElement);
    if (i < 0 && ag.split && ag.split.wide()) i = list.indexOf(ag.split.openRow());
    select(list[i < 0 ? (delta > 0 ? 0 : list.length - 1) : Math.max(0, Math.min(list.length - 1, i + delta))]);
    return true;
  };
  ag.selected = function () { return cursor && document.contains(cursor) ? cursor : null; };
  function open(el, newTab) {
    var link = el.tagName === "A" ? el : el.querySelector("a[href]");
    if (!link) return;
    if (newTab) window.open(link.href, "_blank"); else link.click();
  }
  document.addEventListener("focusin", function (e) {
    if (cursor && e.target !== cursor && !cursor.contains(e.target)) { cursor.classList.remove("is-cursor"); cursor = null; }
  });

  function editable(t) {
    return t && (t.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName));
  }
  function layerOpen() { return !!document.querySelector("dialog[open], [popover]:popover-open"); }
  var chord = 0, chordTimer = 0;
  var go = { i: "/", b: "/work", t: "/work/tasks", r: "/work/runs", a: "/approvals", m: "/mail", f: "/feedback", k: "/skills", n: "/notes", y: "/memory", s: "/search", l: "/legacy" };
  document.addEventListener("keydown", function (e) {
    if (e.defaultPrevented || e.metaKey || e.ctrlKey || e.altKey || e.isComposing) return;
    if (editable(e.target)) {
      if (e.key === "Escape" && e.target.closest && !e.target.closest("dialog")) e.target.blur();
      return;
    }
    if (layerOpen()) return;
    var key = e.key;
    if (chord) {
      chord = 0; clearTimeout(chordTimer); root.removeAttribute("data-chord");
      if (key === "Shift") { chord = 1; return; }
      // The key after g belongs to the chord, never to the page.
      e.preventDefault(); e.stopImmediatePropagation();
      var lower = key.toLowerCase();
      // Legacy is there only when the server mounts old stores.
      if (lower === "l") { if (root.hasAttribute("data-legacy")) location.href = go.l; return; }
      if (go[lower]) { location.href = go[lower]; return; }
      if (/^[1-9]$/.test(key)) {
        var target = document.querySelectorAll("#ag_side-projects a")[Number(key) - 1];
        if (target) location.href = target.href;
      }
      return;
    }
    // A doc keeps its own keys: [ ] n N c t d h and ?.
    var doc = body.classList.contains("doc-page");
    if (key === "g" && !e.shiftKey) {
      chord = 1; root.setAttribute("data-chord", "g");
      chordTimer = setTimeout(function () { chord = 0; root.removeAttribute("data-chord"); }, 1200);
      e.preventDefault();
    } else if (key === "\\") { e.preventDefault(); ag.toggleSide(); }
    else if (key === "?" && !doc) { e.preventDefault(); ag.showKeys(); }
    else if (key === "/" && ag.find) { e.preventDefault(); ag.find(""); }
    else if (doc) { /* the reader's keys */ }
    else if (key === "j" || (key === "ArrowDown" && cursor)) { if (ag.step(1)) e.preventDefault(); }
    else if (key === "k" || (key === "ArrowUp" && cursor)) { if (ag.step(-1)) e.preventDefault(); }
    else if ((key === "Enter" || key === "o") && ag.selected() && document.activeElement === cursor) {
      if (key === "Enter" && cursor.tagName === "A") return;
      e.preventDefault(); open(cursor, false);
    }
    else if ((key === "a" || key === "d") && decideForm()) { e.preventDefault(); decide(decideForm(), key === "d" ? "deny" : "approve"); }
    else if (key === "r" && replyForm()) { e.preventDefault(); reply(replyForm()); }
    else if (key === "e" && document.querySelector("main form[data-archive]")) { e.preventDefault(); document.querySelector("main form[data-archive]").requestSubmit(); }
    else if (key === "r" && fresh && !fresh.hidden) { e.preventDefault(); ag.reload(); }
    else if (key === "Escape" && cursor) { select(null); }
  });

  // Mail: r opens the reply of the picked message, and ⌘ Enter sends
  // any mail form.
  function replyForm() {
    var picked = ag.selected();
    return picked && picked.querySelector("details.mail-reply");
  }
  function reply(box) {
    box.open = true;
    var text = box.querySelector("textarea");
    if (text) text.focus();
  }
  document.addEventListener("keydown", function (e) {
    if (e.key !== "Enter" || !(e.metaKey || e.ctrlKey) || !e.target.closest) return;
    var form = e.target.closest("form.mail-form");
    if (form) { e.preventDefault(); form.requestSubmit(); }
  });

  // Approvals: a and d answer the picked question (or the first open one)
  // through its note field, and Enter sends the answer.
  function decideForm() {
    var picked = ag.selected();
    var form = (picked && picked.querySelector("form.decide")) || document.querySelector("main form[data-decide]");
    return form && !form.closest("[inert]") && form.getClientRects().length ? form : null;
  }
  function decide(form, mode) {
    var note = form.querySelector("input[name=note]");
    if (!note) return;
    if (!note.dataset.hint) note.dataset.hint = note.placeholder;
    form.setAttribute("data-mode", mode);
    note.placeholder = mode === "deny" ? "Why not? (optional), then Enter to deny" : "Note (optional), then Enter to approve";
    var row = form.closest(".row");
    if (row) row.scrollIntoView({ block: "nearest" });
    note.focus();
  }
  function leave(form) {
    var note = form.querySelector("input[name=note]");
    form.removeAttribute("data-mode");
    if (note && note.dataset.hint) note.placeholder = note.dataset.hint;
  }
  document.addEventListener("keydown", function (e) {
    var form = e.target && e.target.closest && e.target.closest("form.decide");
    if (!form || e.isComposing) return;
    if (e.key === "Enter" && form.getAttribute("data-mode") === "deny") {
      e.preventDefault();
      var deny = form.querySelector("[data-deny]");
      if (form.requestSubmit && deny) form.requestSubmit(deny); else if (deny) deny.click();
    } else if (e.key === "Escape" && form.hasAttribute("data-mode")) {
      e.preventDefault();
      leave(form);
      var row = form.closest(".row");
      e.target.blur();
      if (row) select(row);
    }
  }, true);
  document.addEventListener("focusout", function (e) {
    var form = e.target && e.target.closest && e.target.closest("form.decide");
    if (form && !form.contains(e.relatedTarget)) leave(form);
  });
}());

// The command palette: jump to a section, a project or a command, or
// search the docs, mail, tasks and skills from one box.
// A search waits for two letters and a pause in the typing, and a newer
// one cancels the request of the one before.
(function () {
  var dlg = document.getElementById("a3t_find"), input = document.getElementById("a3t_find-q"), list = document.getElementById("a3t_find-list");
  if (!dlg || !dlg.showModal || !window.fetch) return;
  var ag = window.agConsole || { onNav: function () {} };
  var MIN = 2, WAIT = 200;
  var timer = 0, seq = 0, active = -1, items = [], entries = [], ctl = null, kind = "all";
  var chips = dlg.querySelectorAll("[data-find-kind]");
  // The groups of an answer, in the order shown. Old stores stay apart
  // from the server's docs.
  var GROUPS = [["hits", "Docs"], ["mail", "Mail"], ["tasks", "Tasks"], ["skills", "Skills"], ["notes", "Your notes"], ["legacy", "Old stores, read only"]];
  var NAMES = { docs: "docs", mail: "mail", tasks: "tasks", skills: "skills", notes: "notes" };
  function letters(q) { return Array.from ? Array.from(q).length : q.length; }
  function el(tag, cls, text) { var e = document.createElement(tag); if (cls) e.className = cls; if (text) e.textContent = text; return e; }
  function show(q) {
    if (!dlg.open) dlg.showModal();
    if (typeof q === "string") { input.value = q; }
    input.focus(); input.select();
    run(true);
  }
  ag.find = show;
  function commands() {
    var nav = ag.nav || {};
    var out = [
      { label: "Inbox", hint: "G I", href: "/", words: "home needs" },
      { label: "Work", hint: "G B", href: "/work", words: "board overview blocked sessions tasks runs runners agents" },
      { label: "Tasks", hint: "G T", href: "/work/tasks", words: "tasks claim hand off finish work" },
      { label: "Runs", hint: "G R", href: "/work/runs", words: "runs runners output log agents" },
      { label: "Approvals", hint: "G A", href: "/approvals", words: "questions yes deny approve" },
      { label: "Mail", hint: "G M", href: "/mail", words: "mail rooms channels messages inbox agents" },
      { label: "Feedback", hint: "G F", href: "/feedback", words: "feedback reports bugs missing docs agents ag" },
      { label: "Skills", hint: "G K", href: "/skills", words: "skills hub global install edit" },
      { label: "Notes", hint: "G N", href: "/notes", words: "notes snippets prompts quotes saved text" },
      { label: "New note", sub: "Save a prompt or a passage", href: "/notes#new", words: "note add capture save snippet prompt quote" },
      { label: "Memory", hint: "G Y", href: "/memory", words: "memory files agents history edit" },
      { label: "Tags", href: "/tags", words: "tags labels hashtag proposals aliases" },
      { label: "Sessions", href: "/work/sessions", words: "agents sessions working machines harness" },
      { label: "Docs", hint: "G S", href: "/search", words: "all docs search find" },
      { label: "Settings", href: "/settings", words: "settings options" },
      { label: "Secrets", href: "/secrets", words: "secrets keys names" },
      { label: "Notifications", href: "/notifications", words: "notifications push devices" },
      { label: "Admin", href: "/admin", words: "admin people tokens access devices" }
    ];
    if (document.documentElement.hasAttribute("data-legacy")) {
      out.push({ label: "Legacy", hint: "G L", href: "/legacy", words: "old store a3t read-only import" });
    }
    (nav.projects || []).forEach(function (p, i) {
      out.push({ label: p, sub: "Project", hint: i < 9 ? "G " + (i + 1) : "", href: "/p/" + encodeURIComponent(p), words: "project open" });
      out.push({ label: "Work in " + p, sub: "Work", href: "/work?project=" + encodeURIComponent(p), words: "project board tasks" });
    });
    out.push(
      { label: "Show or hide the sidebar", hint: "\\", run: function () { ag.toggleSide && ag.toggleSide(); }, words: "collapse expand navigation" },
      { label: "Keyboard shortcuts", hint: "?", run: function () { ag.showKeys && ag.showKeys(); }, words: "keys help" },
      { label: "Reload this page", run: function () { location.reload(); }, words: "refresh" }
    );
    if (document.getElementById("a3t_agent-prompt")) out.push({ label: "Copy agent prompt", run: function () { document.getElementById("a3t_agent-prompt").click(); }, words: "agent clipboard" });
    return out;
  }
  function matches(c, q) {
    var hay = (c.label + " " + (c.sub || "") + " " + (c.words || "")).toLowerCase();
    return q.toLowerCase().split(/\s+/).every(function (w) { return !w || hay.indexOf(w) >= 0; });
  }
  function pick(i) {
    active = i;
    items.forEach(function (li, j) { li.setAttribute("aria-selected", String(j === i)); });
    if (items[i]) { input.setAttribute("aria-activedescendant", items[i].id); items[i].scrollIntoView({ block: "nearest" }); }
    else input.removeAttribute("aria-activedescendant");
  }
  function note(text) { var li = el("li", "find-none", text); li.setAttribute("role", "presentation"); list.appendChild(li); }
  function group(text) { var li = el("li", "find-group", text); li.setAttribute("role", "presentation"); list.appendChild(li); }
  function add(entry) {
    var i = items.length, li = el("li"), a = el(entry.href ? "a" : "button", "find-hit" + (entry.hit ? "" : " find-cmd"));
    li.id = "find-" + i; li.setAttribute("role", "option");
    if (entry.href) a.href = entry.href; else a.type = "button";
    a.tabIndex = -1;
    if (entry.hit) {
      var h = entry.hit, main = el("span", "find-main"), meta = el("span", "find-meta"), snip = el("span", "snippet");
      var title = el("span", "find-title", h.title);
      title.dir = "auto";
      main.appendChild(title);
      meta.appendChild(el("span", "", h.place));
      if (h.status) meta.appendChild(el("span", "dot-sep", h.status));
      (h.tags || []).forEach(function (t) { meta.appendChild(el("span", "find-tag", "#" + t)); });
      main.appendChild(meta);
      snip.dir = "auto";
      h.snippet.forEach(function (s) { snip.appendChild(s.matched ? el("mark", "", s.text) : document.createTextNode(s.text)); });
      if (h.snippet.length) main.appendChild(snip);
      a.appendChild(main);
    } else {
      var label = el("span", "find-main");
      var t = el("span", "find-title", entry.label);
      t.dir = "auto";
      label.appendChild(t);
      if (entry.sub) label.appendChild(el("span", "find-meta", entry.sub));
      a.appendChild(label);
      if (entry.hint) a.appendChild(el("kbd", "find-kbd", entry.hint));
    }
    a.addEventListener("click", function (e) {
      if (entry.fill) { e.preventDefault(); entry.fill(); return; }
      if (entry.run) { e.preventDefault(); dlg.close(); entry.run(); }
    });
    li.appendChild(a); list.appendChild(li);
    li.addEventListener("mousemove", function () { if (active !== i) pick(i); });
    items.push(li); entries.push(entry);
  }
  function signInHref() { return "/sign-in?next=" + encodeURIComponent(location.pathname + location.search); }
  // `found` is null before a search, {wait} while one runs, {data} with
  // its answer, or {error}: offline, signed-out or server.
  function draw(q, found) {
    var done = found && (found.data || found.error);
    var keep = done && active >= 0 && entries[active] && !entries[active].hit ? active : -1;
    var lead = -1;
    list.textContent = ""; items = []; entries = [];
    // A filter asks for results, so commands show only under All.
    var cmds = kind !== "all" && q ? [] : commands().filter(function (c) { return !q || matches(c, q); });
    if (q) cmds = cmds.slice(0, 6);
    if (cmds.length) { group(q ? "Jump to" : "Jump to or run"); cmds.forEach(add); }
    var what = NAMES[kind] || "";
    if (found && found.data) {
      var any = false;
      // A `#name` typed last offers the tags that start so: picking one
      // puts it in the box, where it keeps only what carries the tag.
      var tags = found.data.tags || [];
      if (tags.length) {
        any = true;
        group("Tags");
        tags.forEach(function (t) {
          var used = [];
          if (t.docs) used.push(t.docs + (t.docs === 1 ? " doc" : " docs"));
          if (t.tasks) used.push(t.tasks + (t.tasks === 1 ? " task" : " tasks"));
          add({
            label: "#" + t.name,
            sub: [t.description].concat(used).filter(Boolean).join(" · "),
            fill: function () {
              var words = input.value.trim().split(/\s+/);
              words[words.length - 1] = "#" + t.name;
              input.value = words.join(" ") + " ";
              input.focus();
              run(true);
            }
          });
        });
      }
      GROUPS.forEach(function (g) {
        var hits = found.data[g[0]] || [];
        if (!hits.length) return;
        any = true;
        group(g[1]);
        hits.forEach(function (h) { add({ href: h.url, hit: h }); });
      });
      if (!any && !cmds.length) note(what ? "No " + what + " matches" : "No matches");
    } else if (found && found.wait) {
      note(what ? "Searching " + what + "…" : "Searching…");
    } else if (found && found.error === "signed-out") {
      note("You are signed out, so the server cannot search. Sign in again, then search here.");
      lead = items.length;
      add({ label: "Sign in again", sub: "Then come back to this page", href: signInHref() });
    } else if (found && found.error === "offline") {
      note("The server cannot be reached: you may be offline. Check the connection, then type again to search.");
    } else if (found && found.error) {
      note("The server could not search just now. Press Enter to open the full search page.");
      lead = items.length;
      add({ label: "Search for “" + q + "”", sub: "The full search page", href: "/search?q=" + encodeURIComponent(q) });
    } else if (q && letters(q) < MIN && !cmds.length) {
      note("Type one more letter to search.");
    }
    pick(lead >= 0 ? lead : keep >= 0 && keep < items.length ? keep : items.length ? 0 : -1);
  }
  // Drops the search that waits or runs: its answer is never drawn.
  function cancel() {
    seq++;
    clearTimeout(timer);
    if (ctl) { ctl.abort(); ctl = null; }
  }
  function search(q, mine) {
    var url = "/search/results?q=" + encodeURIComponent(q) + (kind !== "all" ? "&kind=" + kind : "");
    var own = window.AbortController ? new AbortController() : null;
    ctl = own;
    fetch(url, { signal: own ? own.signal : undefined, credentials: "same-origin", headers: { Accept: "application/json" } })
      .then(function (r) {
        if (r.status === 401 || r.status === 403) throw { why: "signed-out" };
        if (!r.ok) throw { why: "server" };
        return r.json().catch(function () { throw { why: "server" }; });
      })
      .then(function (d) {
        if (mine !== seq) return;
        if (ctl === own) ctl = null;
        draw(q, { data: d });
      }, function (e) {
        // An aborted request shows nothing: a newer search took its place.
        if (mine !== seq || (e && e.name === "AbortError")) return;
        if (ctl === own) ctl = null;
        // fetch rejects with no status when the server is out of reach.
        draw(q, { error: e && e.why ? e.why : "offline" });
      });
  }
  function run(now) {
    var q = input.value.trim();
    cancel();
    var mine = seq;
    // A lone # asks for the tags, so it searches at one letter.
    if (letters(q) < MIN && q !== "#") { draw(q, null); return; }
    draw(q, { wait: true });
    if (now) search(q, mine);
    else timer = setTimeout(function () { search(q, mine); }, WAIT);
  }
  function choose(next) {
    kind = next;
    chips.forEach(function (b) { b.setAttribute("aria-pressed", String(b.getAttribute("data-find-kind") === next)); });
  }
  chips.forEach(function (b, i) {
    b.addEventListener("click", function (e) {
      choose(b.getAttribute("data-find-kind"));
      // A click goes back to typing; a key press stays on the chips.
      if (e.detail) input.focus();
      run(true);
    });
    b.addEventListener("keydown", function (e) {
      if (e.key !== "ArrowRight" && e.key !== "ArrowLeft") return;
      e.preventDefault();
      chips[(i + (e.key === "ArrowRight" ? 1 : -1) + chips.length) % chips.length].focus();
    });
  });
  function go(e) {
    var entry = entries[active], q = input.value.trim();
    if (entry && entry.fill) { entry.fill(); return; }
    if (entry && entry.run) { dlg.close(); entry.run(); return; }
    var url = entry ? entry.href : q ? "/search?q=" + encodeURIComponent(q) : null;
    if (!url) return;
    if (e.metaKey || e.ctrlKey) window.open(url, "_blank"); else location.href = url;
  }
  input.addEventListener("input", function () { run(); });
  input.addEventListener("keydown", function (e) {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      if (items.length) pick((active + (e.key === "ArrowDown" ? 1 : -1) + items.length) % items.length);
    } else if (e.key === "Enter" && !e.isComposing) { e.preventDefault(); go(e); }
    else if (e.key === "Escape") { e.preventDefault(); dlg.close(); }
  });
  dlg.addEventListener("click", function (e) { if (e.target === dlg) dlg.close(); });
  dlg.addEventListener("close", cancel);
  document.addEventListener("keydown", function (e) {
    if ((e.metaKey || e.ctrlKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "k") { e.preventDefault(); if (dlg.open) dlg.close(); else show(); }
  });
  document.querySelectorAll("[data-find]").forEach(function (b) {
    b.addEventListener("click", function (e) { e.preventDefault(); show(); });
    if (b.tagName === "INPUT") b.addEventListener("input", function () {
      var q = b.value; b.value = ""; show(q);
    });
  });
  ag.onNav(function () { if (dlg.open) run(); });
}());


(function () {
  function toast(msg) {
    var t = document.getElementById("a3t_toast");
    if (!t) {
      t = document.createElement("div");
      t.id = "a3t_toast";
      t.className = "a3t-toast";
      t.setAttribute("role", "status");
      document.body.appendChild(t);
    }
    t.textContent = msg;
    t.classList.add("on");
    clearTimeout(t._tm);
    t._tm = setTimeout(function () { t.classList.remove("on"); }, 1800);
  }
  // `done` runs only after the text is on the clipboard. `failed` replaces
  // the failure toast.
  function copyText(text, label, done, failed) {
    function fail() { if (failed) failed(); else toast("Copy failed"); }
    if (navigator.clipboard && navigator.clipboard.writeText) {
      navigator.clipboard.writeText(text).then(function () {
        toast(label || "Copied");
        if (done) done();
      }, fail);
    } else {
      fail();
    }
  }
  window.a3t = { toast: toast, copyText: copyText };
  // A button that copies a fixed text, or the text of a <template>.
  document.addEventListener("click", function (e) {
    var b = e.target.closest && e.target.closest("[data-copy-text], [data-copy-from]");
    if (!b) return;
    var from = b.getAttribute("data-copy-from");
    var tpl = from ? document.getElementById(from) : null;
    var text = tpl ? tpl.content.textContent : b.getAttribute("data-copy-text");
    if (text != null) copyText(text, b.getAttribute("data-copied") || "Copied");
  });
  // "New note" from the palette lands on #new: open the form at its first field.
  function newNote() {
    var form = location.hash === "#new" && document.getElementById("new");
    if (!form || form.tagName !== "DETAILS") return;
    form.open = true;
    var first = form.querySelector("input[name=name]");
    if (first) first.focus();
  }
  newNote();
  window.addEventListener("hashchange", newNote);

  // A textarea marked data-note-suggest offers your notes after a typed
  // "[[": the names that start so, then titles that hold the words. Arrow
  // keys move, Enter or Tab picks, Escape closes.
  var noteList = null, noteFor = null, noteAt = -1, noteStart = -1, noteAsk = null, noteTimer = 0;
  function noteClose() {
    if (noteList) noteList.remove();
    if (noteFor) {
      noteFor.removeAttribute("aria-activedescendant");
      noteFor.setAttribute("aria-expanded", "false");
    }
    noteList = null; noteAt = -1; noteStart = -1;
    if (noteAsk) noteAsk.abort();
    noteAsk = null;
  }
  function noteTyped(area) {
    var before = area.value.slice(0, area.selectionStart);
    var m = /\[\[([\p{Ll}\p{Lo}\p{Nd}-]{0,60})$/u.exec(before);
    return m ? { start: before.length - m[1].length, text: m[1] } : null;
  }
  function noteMark(i) {
    if (!noteList) return;
    var items = noteList.children;
    if (!items.length) return;
    noteAt = (i + items.length) % items.length;
    for (var k = 0; k < items.length; k++) items[k].setAttribute("aria-selected", k === noteAt ? "true" : "false");
    noteFor.setAttribute("aria-activedescendant", items[noteAt].id);
  }
  function notePick(i) {
    var item = noteList && noteList.children[i];
    if (!item) return;
    var area = noteFor, name = item.getAttribute("data-name");
    var end = area.selectionStart, value = area.value;
    var after = value.slice(end).replace(/^[\p{Ll}\p{Lo}\p{Nd}-]*(\]\])?/u, "");
    var head = value.slice(0, noteStart) + name + "]]";
    area.value = head + after;
    area.setSelectionRange(head.length, head.length);
    noteClose();
    area.dispatchEvent(new Event("input", { bubbles: true }));
    area.focus();
  }
  function noteShow(area, notes) {
    noteClose();
    if (!notes.length) return;
    noteFor = area;
    noteList = document.createElement("ul");
    noteList.className = "note-suggest";
    noteList.id = (area.id || "ag_area") + "-notes";
    noteList.setAttribute("role", "listbox");
    noteList.setAttribute("aria-label", "Your notes");
    notes.forEach(function (n, i) {
      var li = document.createElement("li");
      li.id = noteList.id + "-" + i;
      li.setAttribute("role", "option");
      li.setAttribute("data-name", n.name);
      var code = document.createElement("code");
      code.textContent = "[[" + n.name + "]]";
      li.appendChild(code);
      if (n.title) {
        var t = document.createElement("span");
        t.textContent = n.title;
        t.dir = "auto";
        li.appendChild(t);
      }
      li.addEventListener("mousedown", function (e) { e.preventDefault(); notePick(i); });
      noteList.appendChild(li);
    });
    area.insertAdjacentElement("afterend", noteList);
    area.setAttribute("aria-controls", noteList.id);
    area.setAttribute("aria-expanded", "true");
    noteMark(0);
  }
  document.addEventListener("input", function (e) {
    var area = e.target;
    if (!area.matches || !area.matches("textarea[data-note-suggest]")) return;
    var typed = noteTyped(area);
    clearTimeout(noteTimer);
    if (!typed) { if (noteFor === area) noteClose(); return; }
    noteStart = typed.start;
    noteTimer = setTimeout(function () {
      if (noteAsk) noteAsk.abort();
      var ask = noteAsk = new AbortController();
      fetch("/suggest/notes?q=" + encodeURIComponent(typed.text), { signal: ask.signal, credentials: "same-origin" })
        .then(function (r) { return r.ok ? r.json() : { notes: [] }; })
        .then(function (body) {
          if (ask !== noteAsk) return;
          noteAsk = null;
          var still = noteTyped(area);
          if (!still || still.start !== typed.start) return;
          noteShow(area, body.notes || []);
          noteStart = typed.start;
        })
        .catch(function () {});
    }, 120);
  });
  document.addEventListener("keydown", function (e) {
    if (!noteList || e.target !== noteFor) return;
    if (e.key === "ArrowDown") { e.preventDefault(); noteMark(noteAt + 1); }
    else if (e.key === "ArrowUp") { e.preventDefault(); noteMark(noteAt - 1); }
    else if ((e.key === "Enter" && !e.metaKey && !e.ctrlKey) || e.key === "Tab") {
      if (noteAt < 0) return;
      e.preventDefault(); e.stopImmediatePropagation(); notePick(noteAt);
    } else if (e.key === "Escape") { e.preventDefault(); e.stopImmediatePropagation(); noteClose(); }
  }, true);
  document.addEventListener("focusout", function (e) {
    if (noteFor && e.target === noteFor) noteClose();
  });

  var btn = document.getElementById("a3t_agent-prompt"), tpl = document.getElementById("a3t_agent-prompt-text");
  var dlg = document.getElementById("a3t_agent-prompt-dlg"), area = document.getElementById("a3t_agent-prompt-area");
  if (!btn || !tpl) return;
  function show(text) {
    if (!dlg || !dlg.showModal) return toast("Copy failed");
    area.value = text;
    dlg.showModal();
    area.focus();
    area.select();
  }
  btn.addEventListener("click", function () {
    var text = tpl.content.textContent;
    copyText(text, "Agent prompt copied", null, function () { show(text); });
  });
  if (dlg) {
    document.getElementById("a3t_agent-prompt-close").addEventListener("click", function () { dlg.close(); });
    dlg.addEventListener("close", function () { btn.focus(); });
  }
}());

// The filters over what waits. The choice holds when the page patches itself.
(function () {
  var mode = "all";
  function filter(part) {
    var needs = part.querySelector("[data-needs]");
    if (!needs) return;
    var tabs = needs.querySelectorAll("[data-needs-filter]");
    var known = Array.prototype.some.call(tabs, function (b) { return b.dataset.needsFilter === mode; });
    if (!known) mode = "all";
    tabs.forEach(function (b) {
      var on = b.dataset.needsFilter === mode;
      b.classList.toggle("on", on);
      b.setAttribute("aria-pressed", String(on));
    });
    needs.querySelectorAll("li[data-reason]").forEach(function (li) {
      li.hidden = mode !== "all" && li.dataset.reason !== mode;
    });
    needs.querySelectorAll("[data-needs-group]").forEach(function (group) {
      group.hidden = !group.querySelector("li:not([hidden])");
    });
  }
  document.addEventListener("click", function (e) {
    var btn = e.target.closest && e.target.closest("[data-needs-filter]");
    if (!btn) return;
    mode = btn.dataset.needsFilter;
    filter(document);
  });
  window.agConsole.carry.push(function (main, next) { filter(next); });
}());
