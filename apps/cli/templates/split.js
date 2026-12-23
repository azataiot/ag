// A page with a list beside the item that is open: Approvals and the Inbox.
// Each item has an address, and without this script each row is a link to it
// and each answer is a form. With it, the pane changes in place, an answer
// goes on to the next item, and what a person types is kept.
(function () {
  "use strict";
  var main = document.querySelector("main[data-split]");
  var ag = window.agConsole;
  if (!main || !ag || !window.fetch || !window.URL) return;

  // Links from before each question had an address of its own.
  if (location.pathname === "/approvals") {
    var old = /^#a(\d+)$/.exec(location.hash);
    if (old) { location.replace("/approvals/" + old[1]); return; }
    if (/^#rules/.test(location.hash)) { location.replace("/approvals/rules" + location.hash); return; }
  }

  // The keys and clicks of one answer never reach the next question.
  var SETTLE = 600, DEADLINE = 15000;
  var said = document.getElementById("ag_said");
  var drafts = new Map();
  var turn = 0, loading = false, settling = 0, listTop = 0;

  function list(of) { return (of || main).querySelector(".split-list"); }
  function pane(of) { return (of || main).querySelector("[data-pane]"); }
  function item(of) { return pane(of).querySelector("[data-item]"); }
  function shows(el) { return !!el && el.getClientRects().length > 0; }
  function wide() { return shows(list()) && shows(pane()); }
  function pathOf(href) {
    var url = new URL(href, location.href);
    url.searchParams.delete("answered");
    var query = url.searchParams.toString();
    return url.pathname + (query && "?" + query);
  }
  function address() { return pathOf(location.href); }
  function openRow() { return list().querySelector('.row[aria-current="true"]'); }

  // What a person put in the forms of the pane.
  function unsent(field) {
    if (field.type === "hidden") return false;
    if (field.type === "checkbox") return field.checked !== field.defaultChecked;
    return "defaultValue" in field && field.value !== field.defaultValue;
  }
  function fields(of) { return Array.prototype.filter.call(of.querySelectorAll("form input, form textarea"), function (f) { return f.id || f.name; }); }
  function nameOf(field) { return field.form.getAttribute("action") + " " + field.name; }
  function keepDraft() {
    var now = item();
    if (!now) return;
    var kept = fields(now).filter(unsent).map(function (f) { return [nameOf(f), f.type === "checkbox" ? f.checked : f.value]; });
    if (kept.length) drafts.set(now.dataset.item, new Map(kept)); else drafts.delete(now.dataset.item);
  }
  function giveDraft() {
    var now = item(), kept = now && drafts.get(now.dataset.item);
    if (!kept) return;
    fields(now).forEach(function (f) {
      if (!kept.has(nameOf(f))) return;
      if (f.type === "checkbox") f.checked = kept.get(nameOf(f)); else f.value = kept.get(nameOf(f));
      var fold = f.closest("details");
      if (fold) fold.open = true;
    });
  }

  function patchList(next) {
    var focused = document.activeElement && document.activeElement.closest && document.activeElement.closest(".split-list li[id]");
    var count = ag.patchInto(list(), list(next));
    if (focused && !document.contains(document.activeElement.closest(".split-list li[id]"))) {
      var li = document.getElementById(focused.id);
      if (li) ag.select(li.querySelector(".row"));
    }
    return count;
  }

  // A part without what this script put in it. A part that did not change is
  // not replaced, so a click on it is never lost.
  function asSent(part) {
    var copy = part.cloneNode(true);
    copy.removeAttribute("inert");
    copy.querySelectorAll("[data-more], [data-left]").forEach(function (el) { el.hidden = true; el.textContent = ""; });
    return copy.outerHTML;
  }

  // Changes the pane to how the same item stands now. A part that a person
  // is in stays. When no answer counts any more, it says so and its buttons
  // are off, and the text can still be copied.
  function patchItem(now, next) {
    var count = 0, over = !next.querySelector("[data-decide]");
    now.dataset.state = next.dataset.state;
    now.querySelectorAll("[data-part]").forEach(function (part) {
      var news = next.querySelector('[data-part="' + part.dataset.part + '"]');
      if (!news || asSent(part) === asSent(news)) return;
      var active = part.contains(document.activeElement) ? document.activeElement : null;
      var heading = active && active.id === "ag_request";
      if ((active && !heading) || fields(part).some(unsent)) {
        if (over) end(part, news);
        return;
      }
      var alert = part.querySelector(":scope > [role=alert]");
      if (alert && !news.querySelector("[role=alert]")) news.prepend(alert);
      news.inert = part.inert;
      part.replaceWith(news);
      if (heading) news.querySelector("#ag_request").focus({ preventScroll: true });
      count++;
    });
    return count;
  }
  function end(part, news) {
    var active = document.activeElement;
    part.querySelectorAll("form button").forEach(function (b) { b.disabled = true; });
    var how = news.querySelector(".request-over");
    if (how && !part.querySelector(".request-over")) part.prepend(how);
    if (active && active.disabled) focusHeading();
  }

  function focusHeading() {
    var at = pane().querySelector("#ag_request") || main.querySelector(".split-said");
    if (at && shows(at)) at.focus({ preventScroll: true });
  }

  // Puts a fetched page in place of this one, but for the item when it is
  // the same.
  function place(next, how) {
    var now = item(), then = item(next), same = now && then && now.dataset.item === then.dataset.item;
    if (!same) keepDraft();
    main.className = next.className;
    ag.carry.forEach(function (f) { f(main, next); });
    patchList(next);
    if (same) patchItem(now, then);
    else {
      pane().replaceChildren.apply(pane(), Array.prototype.slice.call(pane(next).childNodes));
      pane().scrollTop = 0;
      giveDraft();
    }
    var line = main.querySelector(".split-said"), news = next.querySelector(".split-said");
    if (line) line.remove();
    if (news) {
      main.querySelector(".split").prepend(news);
      if (said) said.textContent = news.textContent;
    }
    if (how.focus) focusHeading();
    tick();
    below();
  }

  // The lines of a text that end under `edge`. A long line that wraps is one.
  function linesUnder(code, edge) {
    var text = code.firstChild;
    if (!text || text.nodeType !== 3) return 0;
    var ends = [], at = -1, all = text.data.replace(/\n+$/, "");
    while ((at = all.indexOf("\n", at + 1)) >= 0) ends.push(at);
    ends.push(all.length);
    var low = 0, high = ends.length, range = document.createRange();
    while (low < high) {
      var mid = (low + high) >> 1;
      range.setStart(text, 0);
      range.setEnd(text, ends[mid]);
      if (range.getBoundingClientRect().bottom > edge + 1) high = mid; else low = mid + 1;
    }
    return ends.length - low;
  }

  // How much of the item is under the edge of its pane, so that nobody
  // answers what they did not see. The answer covers that edge.
  function below() {
    var now = item(), more = now && now.querySelector("[data-more]");
    if (!more) return;
    var body = now.querySelector(".request-body"), foot = now.querySelector(".request-answer");
    watch([now.querySelector(".request-head"), body, foot].concat(Array.prototype.slice.call(body.children)));
    function edge() { return Math.min(body.getBoundingClientRect().bottom, foot.getBoundingClientRect().top); }
    more.hidden = !shows(now) || body.getBoundingClientRect().top + body.scrollHeight - body.scrollTop - edge() < 8;
    if (more.hidden) return;
    // It takes room itself, so the lines are counted once it shows.
    var code = body.querySelector(".ask code"), lines = code ? linesUnder(code, edge()) : 0;
    var words = lines > 0 ? lines + (lines === 1 ? " more line below" : " more lines below") : "More below";
    if (more.textContent !== words) more.textContent = words;
  }
  // A font that comes late or a fold that opens moves the text too.
  var watched = [], sizes = window.ResizeObserver && new ResizeObserver(function () { below(); });
  function watch(all) {
    if (!sizes || (all.length === watched.length && all.every(function (el, i) { return el === watched[i]; }))) return;
    sizes.disconnect();
    watched = all;
    all.forEach(function (el) { sizes.observe(el); });
  }
  document.addEventListener("scroll", below, { capture: true, passive: true });
  window.addEventListener("resize", below);

  function read(response) {
    return response.text().then(function (html) {
      var doc = new DOMParser().parseFromString(html, "text/html");
      return { url: response.url, status: response.status, title: doc.title, main: doc.querySelector("main[data-split]") };
    });
  }
  function lock(on) {
    loading = on;
    pane().inert = on;
    main.toggleAttribute("aria-busy", on);
  }
  function write(href, how) {
    var url = new URL(href, location.href);
    url.searchParams.delete("answered");
    if (how === "push") history.pushState({ list: true }, "", url);
    else if (how === "replace") history.replaceState(history.state, "", url);
  }

  function open(href, how) {
    var mine = ++turn;
    lock(true);
    fetch(href, { headers: { Accept: "text/html" }, cache: "no-store", signal: AbortSignal.timeout(DEADLINE) })
      .then(read)
      .then(function (page) {
        if (mine !== turn) return;
        if (!page.main) throw new Error();
        write(href, how.history);
        lock(false);
        place(page.main, how);
        if (how.settle) settle();
        document.title = page.title;
        if (!wide()) window.scrollTo(0, shows(list()) ? listTop : 0);
        if (how.row && shows(list())) {
          var row = document.getElementById(how.row);
          if (row) row.querySelector(".row").focus({ preventScroll: true });
        }
      })
      // The page in full is the way when this one does not come.
      .catch(function () { if (mine === turn) location.href = href; });
  }

  function refuse(text) {
    var body = pane().querySelector('[data-part="body"]');
    if (!body) return;
    var alert = body.querySelector(":scope > [role=alert]");
    if (!alert) {
      alert = document.createElement("p");
      alert.className = "sign-in-error";
      alert.setAttribute("role", "alert");
      body.prepend(alert);
    }
    alert.textContent = text;
    body.scrollTop = 0;
  }

  function answer(form, button) {
    var data = new URLSearchParams(new FormData(form, button));
    var href = button && button.hasAttribute("formaction") ? button.formAction : form.action;
    var mine = ++turn, from = item().dataset.item;
    lock(true);
    fetch(href, { method: "POST", headers: { Accept: "text/html" }, body: data, signal: AbortSignal.timeout(DEADLINE) })
      .then(read)
      .then(function (page) {
        if (mine !== turn) return;
        lock(false);
        if (!page.main) return refuse("The server refused this answer (" + page.status + "). Reload the page to see how the question stands.");
        if (page.status >= 400) {
          var why = page.main.querySelector("[data-pane] [role=alert]");
          if (why) why = why.textContent;
          place(page.main, { focus: true });
          return why && refuse(why);
        }
        // The answer took the draft with it.
        fields(item()).forEach(function (f) { if (f.type === "checkbox") f.checked = f.defaultChecked; else if (f.type !== "hidden") f.value = f.defaultValue; });
        drafts.delete(from);
        write(page.url, "replace");
        place(page.main, { focus: true });
        document.title = page.title;
        // A filter of the list may hide the item that came next.
        var row = openRow(), seen = !row || row.closest("li").hidden ? list().querySelector("li:not([hidden]) > a.split-row") : null;
        if (row && seen) open(seen.href, { history: "replace", focus: true, settle: true });
        if (!wide()) window.scrollTo(0, 0);
        settle();
      })
      .catch(function () {
        if (mine !== turn) return;
        lock(false);
        refuse("No word came from the server, so this answer may or may not count. The page shows how the question stands once the server is back.");
        ag.settle();
      });
  }
  function hold(on) {
    var part = pane().querySelector('[data-part="answer"]');
    if (part) part.inert = on;
  }
  function settle() {
    hold(true);
    clearTimeout(settling);
    settling = setTimeout(hold, SETTLE, false);
  }

  main.addEventListener("submit", function (e) {
    var form = e.target;
    if (e.defaultPrevented || !form.closest("[data-pane]") || !/^\/approvals\/\d+\//.test(new URL(form.action).pathname)) return;
    e.preventDefault();
    if (!loading) answer(form, e.submitter);
  });
  main.addEventListener("click", function (e) {
    if (e.detail > 1 && e.target.closest("[data-pane] form button")) { e.preventDefault(); return; }
    if (e.defaultPrevented || e.button || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
    if (e.target.closest("[data-more]")) {
      var body = pane().querySelector(".request-body"), own = body.scrollHeight > body.clientHeight + 1;
      (own ? body : window).scrollBy({ top: (own ? body.clientHeight : window.innerHeight * 0.7) - 40, behavior: "smooth" });
      return;
    }
    var back = e.target.closest("[data-back]");
    if (back) {
      e.preventDefault();
      if (history.state && history.state.list) history.back();
      else open(back.href, { history: "replace", row: item() && item().dataset.item });
      return;
    }
    var row = e.target.closest(".split-list a.split-row");
    if (!row) return;
    e.preventDefault();
    // Enter on a doc or a mail that is open beside the list goes to its page.
    if (!e.detail && row.dataset.page && (row === openRow() || !wide())) { location.href = row.dataset.page; return; }
    var narrow = !wide();
    if (narrow) listTop = window.scrollY;
    if (!narrow && row === openRow() && !loading) { if (!e.detail) focusHeading(); return; }
    open(row.href, { history: narrow ? "push" : "replace", focus: narrow || !e.detail });
  });

  // J and K open the row they come to when it shows beside the list, and in
  // the item alone they go to the one below or above.
  document.addEventListener("ag-select", function (e) {
    var row = e.detail;
    if (!wide() || !row.matches(".split-list a.split-row")) return;
    if (pathOf(row.href) !== address() || loading) open(row.href, { history: "replace" });
  });
  var step = ag.step;
  ag.step = function (delta) {
    if (shows(list())) return step(delta);
    var rows = Array.prototype.slice.call(list().querySelectorAll("li:not([hidden]) > a.split-row"));
    var to = rows[rows.indexOf(openRow()) + delta];
    if (to && !loading) open(to.href, { history: "replace", focus: true });
    return true;
  };
  document.addEventListener("keydown", function (e) {
    if (e.defaultPrevented || e.metaKey || e.ctrlKey || e.altKey || (e.key !== "u" && e.key !== "Escape")) return;
    if (/^(INPUT|TEXTAREA|SELECT)$/.test(e.target.tagName) || document.querySelector("dialog[open], [popover]:popover-open")) return;
    var back = main.querySelector("[data-back]");
    if (shows(back)) { e.preventDefault(); back.click(); }
  });
  window.addEventListener("popstate", function () {
    var was = item() && item().dataset.item;
    open(address(), { history: "", focus: true, row: was });
  });

  // The time left counts down by the server's clock. At its end the server
  // says how the item stands.
  var ahead = Number(main.querySelector(".split").dataset.now) - Date.now() / 1000;
  function tick() {
    var now = Date.now() / 1000 + ahead, ended = false;
    main.querySelectorAll("[data-left]").forEach(function (el) {
      var s = Number(el.dataset.left) - now;
      if (s <= 0) ended = true;
      var label = s < 60 ? "under 1 min left" : s < 3600 ? Math.floor(s / 60) + " min left" : Math.floor(s / 3600) + " h left";
      if (el.textContent !== label) el.textContent = label;
    });
    return ended;
  }
  setInterval(function () { if (tick() && !document.hidden) ag.settle(); }, 5000);

  ag.split = {
    wide: wide,
    openRow: openRow,
    loading: function () { return loading; },
    patch: function (next) {
      var now = item(), then = item(next);
      if (now && then && now.dataset.item === then.dataset.item) {
        var count = patchList(next) + patchItem(now, then);
        tick();
        below();
        return count;
      }
      place(next, {});
      pin();
      return 1;
    }
  };

  // Beside the list, the page of no item in particular shows the first one.
  // Its address then names it, so a reload does not open another.
  function pin() {
    var now = item();
    if (now && openRow() && wide() && !main.classList.contains("is-reading")) write(openRow().href, "replace");
    else write(address(), "replace");
  }
  pin();
  tick();
  below();
}());
