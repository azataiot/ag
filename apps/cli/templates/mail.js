// The mail page: the Compose and Open a room dialogs, the order picker,
// and in a conversation open to read, its keys, marking what you open
// read, replies to any message, diagrams, held images and code copy.
(function () {
  "use strict";
  var main = document.querySelector("main.mail-page");
  if (!main) return;
  var ag = window.agConsole || {};
  var reading = main.querySelector("[data-reading]");

  // Brings el into view inside the pane that scrolls it, and only there.
  // scrollIntoView would scroll the page too, and the page then carried
  // the open conversation's header, with its Close, up out of sight. On a
  // narrow screen the page itself scrolls, so there it moves the page,
  // keeping el clear of the top bar and the conversation's pinned header.
  function reveal(el, block) {
    var pane = el.closest(".mail-pane");
    var pinned = 0;
    var head = reading && reading.contains(el) ? reading.querySelector(".mail-read-top") : null;
    if (head && head !== el && !head.contains(el)) pinned = head.getBoundingClientRect().height;
    var box = el.getBoundingClientRect();
    if (pane && /auto|scroll/.test(getComputedStyle(pane).overflowY)) {
      var view = pane.getBoundingClientRect();
      var top = box.top - view.top - pinned, bottom = box.bottom - view.bottom;
      if (block === "start" || top < 0) pane.scrollTop += top - 8;
      else if (bottom > 0) pane.scrollTop += Math.min(bottom + 8, top - 8);
      return;
    }
    var bar = document.querySelector("header.top");
    var cover = (bar ? bar.getBoundingClientRect().height : 0) + pinned;
    var above = box.top - cover, below = box.bottom - window.innerHeight;
    if (block === "start" || above < 0) window.scrollBy(0, above - 8);
    else if (below > 0) window.scrollBy(0, Math.min(below + 8, above - 8));
  }

  // The conversation open beside the list stays in sight in the list.
  var picked = main.querySelector(".mail-row.is-on");
  if (picked && picked.offsetParent) reveal(picked, "nearest");

  function openDialog(id) {
    var dlg = document.getElementById(id);
    if (!dlg || dlg.open) return;
    dlg.showModal();
    var field = dlg.querySelector("textarea, input:not([type=hidden]):not([type=checkbox])");
    if (id === "ag_compose-dlg") field = dlg.querySelector("textarea") || field;
    if (field) field.focus();
  }

  // A filter, the order or the grouping applies when picked. The order
  // and the grouping are also kept, in a cookie, as how Mail opens next.
  function remember(form) {
    var sort = form.querySelector("select[data-remember=sort]");
    var group = form.querySelector("select[data-remember=group]");
    if (!sort || !group) return;
    var value = (sort.value || "newest") + "." + (group.value || "none");
    document.cookie = "ag_mail_view=" + value + "; path=/; max-age=31536000; samesite=lax";
  }
  main.querySelectorAll("select[data-auto-submit]").forEach(function (sel) {
    sel.addEventListener("change", function () {
      if (sel.hasAttribute("data-remember")) remember(sel.form);
      sel.form.requestSubmit();
    });
  });

  // On a narrow screen the pickers scroll sideways: bring the last one in
  // use into sight, so a filter or grouping never hides off the edge.
  var view = main.querySelector("form.mail-view");
  var used = view && view.querySelectorAll(".mail-picker.on");
  if (used && used.length && view.scrollWidth > view.clientWidth) {
    var last = used[used.length - 1];
    var edge = last.offsetLeft + last.offsetWidth - view.clientWidth + 8;
    if (edge > view.scrollLeft) view.scrollLeft = edge;
  }

  // Groups fold, and stay folded on this device. The one that holds the
  // conversation open to read stays open.
  var FOLDED = "ag.mail.folded";
  function folded() {
    try { return JSON.parse(localStorage.getItem(FOLDED) || "[]"); } catch (e) { return []; }
  }
  main.querySelectorAll("details.mail-group[data-group]").forEach(function (group) {
    var id = group.getAttribute("data-group");
    if (folded().indexOf(id) >= 0 && !group.querySelector(".mail-row.is-on")) group.open = false;
    group.addEventListener("toggle", function () {
      var list = folded().filter(function (g) { return g !== id; });
      if (!group.open) list.push(id);
      try { localStorage.setItem(FOLDED, JSON.stringify(list.slice(-200))); } catch (e) { /* private mode */ }
    });
  });

  function replyTo(button) {
    var form = document.getElementById("ag_reply");
    if (!form) return;
    var id = button.getAttribute("data-reply-to");
    form.action = form.getAttribute("data-reply-base") + id + "/reply";
    var name = form.querySelector("[data-reply-name]"), num = form.querySelector("[data-reply-id]");
    if (name) name.textContent = button.getAttribute("data-reply-author");
    if (num) num.textContent = "#" + id;
    var text = form.querySelector("textarea");
    reveal(form, "nearest");
    if (text) text.focus({ preventScroll: true });
  }

  // One Forward dialog serves every message: it takes the one pressed.
  function forward(button) {
    var dlg = document.getElementById("ag_forward-dlg");
    var form = dlg && dlg.querySelector("form");
    if (!form) return;
    var id = button.getAttribute("data-forward");
    form.action = form.getAttribute("data-forward-base") + id + "/forward";
    var num = dlg.querySelector("[data-forward-id]"), name = dlg.querySelector("[data-forward-author]");
    if (num) num.textContent = "#" + id;
    if (name) name.textContent = button.getAttribute("data-forward-author");
    openDialog("ag_forward-dlg");
  }

  // Held images: the server never loads another site's image by itself.
  function loadImage(btn) {
    var img = document.createElement("img");
    img.src = btn.getAttribute("data-img-src");
    img.referrerPolicy = "no-referrer";
    img.loading = "lazy";
    var alt = btn.querySelector(".mail-img-alt");
    img.alt = alt ? alt.textContent : "";
    btn.replaceWith(img);
  }
  function showImagesButtons() {
    main.querySelectorAll(".mail-msg").forEach(function (msg) {
      var b = msg.querySelector("[data-show-images]");
      if (b) b.hidden = !msg.querySelector(".mail-img-off");
    });
  }

  function copyCode(btn) {
    var block = btn.closest(".code-block"), code = block && block.querySelector("pre code");
    if (!code || !navigator.clipboard) return;
    navigator.clipboard.writeText(code.textContent).then(function () {
      btn.textContent = "Copied";
      setTimeout(function () { btn.textContent = "Copy"; }, 1400);
    });
  }

  document.addEventListener("click", function (e) {
    var t = e.target;
    if (!t.closest) return;
    var opener = t.closest("[data-dialog]");
    if (opener) { e.preventDefault(); openDialog(opener.getAttribute("data-dialog")); return; }
    var closer = t.closest("[data-dialog-close]");
    if (closer) { closer.closest("dialog").close(); return; }
    var reply = t.closest("[data-reply-to]");
    if (reply) { replyTo(reply); return; }
    var fwd = t.closest("[data-forward]");
    if (fwd) { forward(fwd); return; }
    var held = t.closest(".mail-img-off");
    if (held) { e.preventDefault(); loadImage(held); showImagesButtons(); return; }
    var all = t.closest("[data-show-images]");
    if (all) {
      all.closest(".mail-msg").querySelectorAll(".mail-img-off").forEach(loadImage);
      showImagesButtons();
      return;
    }
    var copy = t.closest("[data-copy-code]");
    if (copy) { copyCode(copy); }
  });

  // A dialog closes on a click on its backdrop.
  main.parentNode.querySelectorAll("dialog.mail-dlg").forEach(function (dlg) {
    dlg.addEventListener("click", function (e) {
      if (e.target !== dlg) return;
      var r = dlg.getBoundingClientRect();
      if (e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom) dlg.close();
    });
  });

  function editable(t) {
    return t && (t.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName));
  }
  function layerOpen() { return !!document.querySelector("dialog[open], [popover]:popover-open"); }
  function follow(sel) {
    var a = main.querySelector(sel);
    if (a) { location.href = a.href; return true; }
    return false;
  }

  // The page's own keys run before the console's: c writes anywhere, and
  // in a conversation j and k step through the list, u goes back to it,
  // and r replies.
  document.addEventListener("keydown", function (e) {
    if (e.defaultPrevented || e.metaKey || e.ctrlKey || e.altKey || e.isComposing) return;
    if (editable(e.target) || layerOpen()) return;
    if (document.documentElement.hasAttribute("data-chord")) return;
    var key = e.key, done = false;
    if (key === "c" && document.getElementById("ag_compose-dlg")) { openDialog("ag_compose-dlg"); done = true; }
    else if (reading) {
      if (key === "j") done = follow("[data-mail-next]");
      else if (key === "k") done = follow("[data-mail-prev]");
      else if (key === "u" || key === "Escape") done = follow("[data-mail-back]");
      else if (key === "r") {
        var form = document.getElementById("ag_reply"), text = form && form.querySelector("textarea");
        if (text) { reveal(form, "nearest"); text.focus({ preventScroll: true }); done = true; }
      }
    }
    if (done) { e.preventDefault(); e.stopImmediatePropagation(); }
  }, true);

  if (!reading) return;

  // The message the address names comes into view, under the header. The
  // first message already sits there, so the page stays where it is.
  var focus = document.getElementById("m" + reading.getAttribute("data-reading"));
  var named = location.hash ? document.getElementById(decodeURIComponent(location.hash.slice(1))) : null;
  if (named && reading.contains(named)) reveal(named, "start");
  else if (focus && !location.hash && focus !== reading.querySelector(".mail-msg")) reveal(focus, "start");

  // Opening a conversation reads it: each unread message in it is marked
  // read, as a mail client does. A task handed to you waits for your own
  // Mark read, which takes the task.
  var marks = Array.prototype.slice.call(reading.querySelectorAll("[data-auto-read]"));
  if (marks.length && window.fetch) {
    Promise.all(marks.map(function (msg) {
      return fetch(msg.getAttribute("data-auto-read"), {
        method: "POST",
        headers: { "Content-Type": "application/x-www-form-urlencoded" },
        body: "",
        redirect: "manual",
        credentials: "same-origin"
      }).then(function (r) {
        if (r.type !== "opaqueredirect" && !r.ok) return;
        msg.classList.remove("is-unread");
        var badge = msg.querySelector("[data-unread-badge]"), form = msg.querySelector("form[data-mark-read]");
        if (badge) badge.remove();
        if (form) form.remove();
      }, function () { /* it stays unread */ });
    })).then(function () { if (ag.settle) ag.settle(); });
  }

  showImagesButtons();

  // Diagrams: Mermaid blocks draw in place; one that does not parse keeps
  // its source with the parser's error under it.
  function broken(div, err) {
    var msg = String(err && err.message || err).split("\n").map(function (l) { return l.trim(); })
      .filter(function (l) { return l && l.indexOf("...") !== 0 && !/^[-^]+$/.test(l); })
      .join(" ").replace(/^Parsing failed:\s*/, "");
    var fig = document.createElement("figure"), pre = document.createElement("pre"), code = document.createElement("code");
    fig.className = "mermaid-broken";
    code.textContent = div.textContent;
    pre.appendChild(code);
    var cap = document.createElement("figcaption");
    cap.setAttribute("role", "note");
    cap.textContent = "This diagram does not parse: " + msg;
    fig.appendChild(pre);
    fig.appendChild(cap);
    div.replaceWith(fig);
  }
  function draw(scope) {
    if (!window.mermaid) return;
    var divs = Array.prototype.slice.call(scope.querySelectorAll(".mermaid:not([data-processed])"));
    if (!divs.length) return;
    Promise.all(divs.map(function (div) {
      return window.mermaid.parse(div.textContent).then(function () { return div; }, function (err) { broken(div, err); return null; });
    })).then(function (ok) {
      var nodes = ok.filter(Boolean);
      if (nodes.length) return window.mermaid.run({ nodes: nodes });
    }).catch(function () { /* the source stays */ });
  }
  // Typing an answer of one's own picks it.
  reading.addEventListener("input", function (e) {
    var t = e.target;
    if (!t.classList || !t.classList.contains("q-custom-text") || !t.value.trim()) return;
    var own = t.parentNode.querySelector("input[value='']");
    if (own && !own.checked) own.checked = true;
  });
  var codes = reading.querySelectorAll(".mail-prose pre code.language-mermaid");
  if (codes.length && window.mermaid) {
    codes.forEach(function (c) {
      var d = document.createElement("div");
      d.className = "mermaid";
      d.textContent = c.textContent;
      c.parentNode.replaceWith(d);
    });
    var dark = document.documentElement.getAttribute("data-theme") === "dark";
    window.mermaid.initialize({ startOnLoad: false, theme: dark ? "dark" : "neutral", securityLevel: "strict" });
    // A folded message draws its diagrams when it opens, so they get its width.
    reading.querySelectorAll(".mail-msg").forEach(function (msg) {
      if (msg.open) draw(msg);
      msg.addEventListener("toggle", function () { if (msg.open) draw(msg); });
    });
  }
})();
