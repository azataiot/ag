import { isWide, makeCommentId, normWS, parseHtml, placeFloating } from "./shared.js";

export function initComments(doc, deps) {
  var docUrl = deps.docUrl;
  var isCoarse = deps.isCoarse;
  var toast = deps.toast;
  var copyText = deps.copyText;
  var anchors = deps.anchors;
  var syncQuestionCards = deps.syncQuestionCards;
  var onRevStale = deps.onRevStale;
  var mutations = deps.mutations;

  var bar = document.getElementById("a3t_comment-bar");
  var tpl = document.getElementById("a3t_comment-card");
  var bottomQuote = document.getElementById("a3t_quote");
  var pageCompose = document.getElementById("a3t_page-compose");
  var card = null, picked = null, selTimer = 0;

  function draftKey(quote) {
    return "a3t-draft:" + location.pathname + ":" + normWS(quote).slice(0, 60);
  }

  function selectedRange() {
    var s = getSelection();
    if (!s || s.isCollapsed || !s.rangeCount || !doc.contains(s.anchorNode) || !doc.contains(s.focusNode)) return null;
    var text = normWS(String(s));
    if (!text) return null;
    var range = s.getRangeAt(0);
    var rects = range.getClientRects();
    var first = rects.length ? rects[0] : range.getBoundingClientRect();
    var last = rects.length ? rects[rects.length - 1] : first;
    return {
      text: text,
      range: range.cloneRange(),
      rect: range.getBoundingClientRect(),
      first: first,
      last: last
    };
  }

  function closeCard() {
    if (card) { card.remove(); card = null; }
  }

  function setPageCompose(open, keepFocus) {
    if (!pageCompose) return;
    pageCompose.hidden = !open;
    document.querySelectorAll("[data-page-comment]").forEach(function (b) {
      b.setAttribute("aria-expanded", String(open));
    });
    anchors.layoutComments();
    if (open && !keepFocus) pageCompose.querySelector("textarea").focus();
  }

  function wireHideResolved() {
    var btn = document.getElementById("a3t_toggle-resolved");
    if (!btn) return;
    var hideResolved = anchors.getHideResolved();
    btn.setAttribute("aria-pressed", String(hideResolved));
    btn.textContent = hideResolved ? "Show resolved" : "Hide resolved";
    btn.onclick = function () {
      anchors.setHideResolved(!anchors.getHideResolved());
      wireHideResolved();
      anchors.applyHighlightsAndMargin();
    };
  }

  function wireDecisionControl() {
    document.querySelectorAll("[data-decision]").forEach(function (wrap) {
      var caret = wrap.querySelector("[data-dec-caret]");
      var pop = wrap.querySelector("[data-dec-pop]");
      var menu = wrap.querySelector("[data-dec-menu]");
      var comp = wrap.querySelector("[data-dec-composer]");
      if (!caret || !pop || !menu || !comp) return;
      var ta = comp.querySelector("textarea");
      // A button that opens the note itself has no menu to go back to.
      var straight = caret.dataset.decCaret === "note";

      function closePop() {
        pop.hidden = true;
        menu.hidden = false;
        comp.hidden = true;
        caret.setAttribute("aria-expanded", "false");
      }

      caret.onclick = function (e) {
        e.stopPropagation();
        var open = pop.hidden;
        pop.hidden = !open;
        menu.hidden = straight;
        comp.hidden = !straight;
        caret.setAttribute("aria-expanded", String(open));
        if (open && straight) ta.focus();
      };

      wrap.querySelectorAll("[data-dec-note]").forEach(function (item) {
        item.onclick = function () {
          menu.hidden = true;
          comp.hidden = false;
          ta.focus();
        };
      });

      var back = comp.querySelector("[data-dec-back]");
      function goBack() {
        if (straight) { closePop(); caret.focus(); return; }
        comp.hidden = true;
        menu.hidden = false;
      }
      if (back) back.onclick = goBack;

      comp.onsubmit = function (e) {
        if (!ta.value.trim()) {
          e.preventDefault();
          ta.focus();
        }
      };

      comp.onkeydown = function (e) {
        if (e.key === "Escape") {
          e.stopPropagation();
          goBack();
        } else if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) {
          e.preventDefault();
          comp.requestSubmit();
        }
      };
    });
  }

  // The hash of each file and the question of each card, as this page showed
  // them when it opened. A yes is for what is on screen. So a card that is
  // patched in later keeps these, and it offers no answer when it is about
  // another text, a file that this page never showed or another question.
  var shown = new Map([["index.md", doc.dataset.subject]]);
  var questions = new Map();
  var fileView = document.querySelector(".file-preview");
  if (fileView && fileView.dataset.sha) shown.set(fileView.dataset.file, fileView.dataset.sha);

  // Whether this browser draws the image at an address. Bytes that pass for
  // an image can still hold no picture, and a person cannot approve that.
  var pictures = new Map();
  function draws(src) {
    if (!pictures.has(src)) {
      var image = new Image();
      image.src = src;
      pictures.set(src, image.decode().then(
        function () { return image.naturalWidth > 0 && image.naturalHeight > 0; },
        function () { return false; }));
    }
    return pictures.get(src);
  }

  function holdPictures(ask, forms) {
    var files = Array.from(ask.querySelectorAll("[data-picture]"));
    if (!files.length) return;
    Promise.all(files.map(function (file) { return draws(file.dataset.picture); })).then(function (drawn) {
      var lost = files.filter(function (_, i) { return !drawn[i]; });
      forms.forEach(function (form) {
        form.querySelectorAll("[value=approve]").forEach(function (button) {
          if (lost.length) button.remove();
          else button.disabled = false;
        });
      });
      var wait = ask.querySelector("[data-picture-wait]");
      if (!wait) return;
      if (!lost.length) return wait.remove();
      wait.removeAttribute("data-picture-wait");
      wait.className = "ask-blocked";
      wait.textContent = "Your browser did not draw " + lost.map(function (file) { return file.dataset.path; }).join(", ") +
        ", so you cannot approve this here. You can reload the page to try again.";
    });
  }

  function holdShown(opening) {
    document.querySelectorAll("#a3t_requests [data-request]").forEach(function (ask) {
      var key = ask.dataset.request, behind = false;
      var seen = Array.from(ask.querySelectorAll("[data-path]")).map(function (file) {
        var path = file.dataset.path;
        if (opening && !shown.has(path)) shown.set(path, file.dataset.sha);
        if (shown.get(path) !== file.dataset.sha) behind = true;
        return shown.get(path) || "";
      }).join(" ");
      var forms = Array.from(document.querySelectorAll("[data-seen]")).filter(function (input) {
        return input.dataset.seen === key;
      }).map(function (input) { return input.form; });
      if (!forms.length) return;
      // A browser can fill in what a field held before a reload.
      var asked = forms[0].elements.asked.defaultValue;
      if (!questions.has(key) && !behind) questions.set(key, asked);
      if (questions.get(key) !== asked) behind = true;
      forms.forEach(function (form) {
        form.elements.seen.value = seen;
        form.elements.asked.value = questions.get(key) || "";
        if (!behind) return;
        form.querySelectorAll("[value=approve]").forEach(function (button) { button.remove(); });
        form.querySelectorAll("[value=send_back]").forEach(function (button) { button.disabled = true; });
      });
      if (!behind) return holdPictures(ask, forms);
      var waits = ask.querySelector("[data-picture-wait]");
      if (waits) waits.remove();
      var why = document.createElement("p");
      why.className = "ask-blocked";
      why.textContent = "This changed after you opened the page. Reload the page to answer it.";
      ask.querySelector("form").before(why);
      onRevStale();
    });
  }

  // What is typed in a card stays when the card is patched.
  function swapRequests(page) {
    var now = document.getElementById("a3t_requests"), next = page.getElementById("a3t_requests");
    if (!now || !next) return;
    now.querySelectorAll("[data-request]").forEach(function (ask) {
      var same = Array.from(next.querySelectorAll("[data-request]")).find(function (n) {
        return n.dataset.request === ask.dataset.request;
      });
      var from = ask.querySelector("details"), to = same && same.querySelector("details");
      if (!from || !to) return;
      to.open = from.open;
      to.querySelector("textarea").value = from.querySelector("textarea").value;
    });
    var typing = now.contains(document.activeElement) && document.activeElement.matches("textarea")
      ? document.activeElement : null;
    var at = typing && [typing.closest("[data-request]").dataset.request, typing.selectionStart, typing.selectionEnd];
    now.replaceWith(next);
    if (!at) return;
    var again = document.querySelector("[data-request=\"" + at[0] + "\"] textarea");
    if (again) { again.focus(); again.setSelectionRange(at[1], at[2]); }
  }

  function swapDocSections(page, submitted) {
    // A page of a file has cards of its own, which only that page can give.
    if (fileView && !page.querySelector(".file-preview")) { refreshPage(); return; }
    anchors.disconnectCardSizes();
    var nextDoc = page.getElementById("a3t_doc");
    var sections = ["#a3t_thread-list", "#a3t_hdr-decision", "#a3t_mobile-bar"];
    if (nextDoc && nextDoc.dataset.blob === doc.dataset.blob) {
      syncQuestionCards(page, submitted);
      sections.push(".doc-meta");
    } else {
      onRevStale();
    }
    sections.forEach(function (sel) {
      var now = document.querySelector(sel), next = page.querySelector(sel);
      if (now && next) now.replaceWith(next);
    });
    swapRequests(page);
    holdShown();
    // A round is for the text on screen: the server refuses it on a newer one.
    document.querySelectorAll("#a3t_hdr-decision [name=subject], #a3t_mobile-bar [name=subject]").forEach(function (input) {
      input.value = doc.dataset.subject;
    });
    if (nextDoc) {
      doc.dataset.open = nextDoc.dataset.open;
      doc.dataset.sent = nextDoc.dataset.sent;
      doc.dataset.rounds = nextDoc.dataset.rounds;
      doc.dataset.asks = nextDoc.dataset.asks;
    }
    wireDecisionControl();
    wireHideResolved();
    if (pageCompose) setPageCompose(!pageCompose.hidden, true);
    anchors.applyHighlightsAndMargin();
  }

  function refreshPage() {
    var mine = ++mutations.reads;
    return fetch(location.pathname)
      .then(function (r) { return r.ok ? r.text() : Promise.reject(); })
      .then(parseHtml)
      .then(function (page) {
        if (page && mine === mutations.reads && page.getElementById("a3t_doc")) swapDocSections(page);
      })
      .catch(function () {});
  }

  function applyFetchedPage(page, mine) {
    if (mine === mutations.reads && page && page.getElementById("a3t_doc")) {
      swapDocSections(page);
      return Promise.resolve();
    }
    if (mutations.inFlightMutations > 1) return Promise.resolve();
    return refreshPage();
  }

  function openCommentCard(opts) {
    if (!tpl || !window.fetch) return;
    var commentId = makeCommentId();
    if (!commentId) return;
    if (bar) bar.hidden = true;
    closeCard();

    card = tpl.content.firstElementChild.cloneNode(true);
    card.querySelector("[name=id]").value = commentId;
    card.querySelector("[name=quote]").value = opts.text;
    card.querySelector("[name=before]").value = opts.anchor.before || "";
    card.querySelector("[name=after]").value = opts.anchor.after || "";
    card.querySelector("[name=nth]").value = String(opts.anchor.nth || 1);
    card.querySelector("[name=section]").value = opts.anchor.section || "";
    card.querySelector("[name=intent]").value = opts.intent || "";

    var qEl = card.querySelector(".quote");
    qEl.textContent = opts.text;
    if (opts.intent === "delete") qEl.classList.add("is-strike");

    var ta = card.querySelector("textarea");
    var key = draftKey(opts.text);
    var saved = "";
    try { saved = localStorage.getItem(key) || ""; } catch (_) {}
    if (saved) {
      ta.value = saved;
    } else if (opts.intent === "delete") {
      ta.value = "Remove this.";
    }

    ta.addEventListener("input", function () {
      try {
        if (ta.value.trim()) localStorage.setItem(key, ta.value);
        else localStorage.removeItem(key);
      } catch (_) {}
    });

    document.body.appendChild(card);
    placeFloating(card, opts.rect, true, false);
    ta.focus({ preventScroll: true });
    if (opts.intent === "delete" && !saved) ta.select();

    card.addEventListener("submit", function (e) {
      e.preventDefault();
      var form = e.target;
      var button = form.querySelector("[type=submit]");
      var error = form.querySelector(".card-error");
      button.disabled = true;
      error.hidden = true;
      var mine = ++mutations.reads;
      mutations.inFlightMutations++;
      mutations.mutationSeq++;
      fetch(docUrl, { method: "POST", body: new URLSearchParams(new FormData(form)) })
        .then(function (r) { return r.text().then(function (t) { return { ok: r.ok, page: parseHtml(t) }; }); })
        .then(function (res) {
          if (!res.ok) {
            var why = res.page.querySelector(".oops p");
            throw new Error(why ? why.textContent : "");
          }
          try { localStorage.removeItem(key); } catch (_) {}
          if (isWide()) document.dispatchEvent(new Event("a3t-open-comments"));
          if (card === form) {
            closeCard();
            getSelection().removeAllRanges();
          }
          return applyFetchedPage(res.page, mine);
        })
        .catch(function (x) {
          error.textContent = x.message || "The comment was not saved. Try again.";
          error.hidden = false;
          button.disabled = false;
        })
        .finally(function () {
          mutations.inFlightMutations = Math.max(0, mutations.inFlightMutations - 1);
        });
    });

    card.querySelector("[data-card=cancel]").addEventListener("click", closeCard);
    card.addEventListener("keydown", function (e) {
      if (e.key === "Escape") { e.stopPropagation(); closeCard(); }
      else if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) { e.preventDefault(); card.requestSubmit(); }
    });
  }

  document.addEventListener("selectionchange", function () {
    clearTimeout(selTimer);
    selTimer = setTimeout(function () {
      if (card) return;
      picked = selectedRange();
      if (picked && bottomQuote) bottomQuote.value = picked.text;
      if (!bar) return;
      bar.hidden = !picked;
      if (picked) {
        placeFloating(bar, isCoarse ? picked.last : picked.first, isCoarse, true);
      }
    }, 120);
  });

  if (bar) {
    bar.addEventListener("mousedown", function (e) { e.preventDefault(); });
    bar.addEventListener("click", function (e) {
      var btn = e.target.closest("[data-sel]");
      if (!btn || !picked) return;
      var action = btn.dataset.sel;
      if (action === "copy") {
        copyText(picked.text, "Selection copied");
        bar.hidden = true;
        return;
      }
      var anchor = anchors.captureAnchor(picked.range, picked.text);
      openCommentCard({
        text: picked.text,
        rect: picked.rect,
        anchor: anchor,
        intent: action === "delete" ? "delete" : ""
      });
    });
  }

  document.addEventListener("click", function (e) {
    var expandBtn = e.target.closest("[data-thread-expand]");
    if (expandBtn) {
      var th = expandBtn.closest(".thread");
      anchors.setExpanded(th, !th.classList.contains("is-expanded"));
      anchors.layoutComments();
      return;
    }
    var replyBtn = e.target.closest("[data-thread-reply]");
    if (replyBtn) {
      var f = document.querySelector("[data-reply-form=\"" + replyBtn.dataset.threadReply + "\"]");
      if (f) {
        f.hidden = !f.hidden;
        if (!f.hidden) anchors.setExpanded(f.closest(".thread"), true);
        anchors.layoutComments();
        if (!f.hidden) f.querySelector("textarea").focus();
      }
      return;
    }
    var pageBtn = e.target.closest("[data-page-comment]");
    if (pageBtn) {
      setPageCompose(pageCompose && pageCompose.hidden);
      return;
    }
    var shut = e.target.closest("#a3t_thread-list .thread.is-open:not(.is-expanded)");
    if (shut && !e.target.closest("a, button, input, textarea, select, label, form")) {
      var sel = getSelection();
      if (sel && !sel.isCollapsed) return;
      anchors.setExpanded(shut, true);
      anchors.layoutComments();
      // Below the doc, the quote is far from the card, so the card stays in view.
      var beside = isWide();
      anchors.focusThread(shut.id, beside);
      if (!beside) shut.scrollIntoView({ behavior: "smooth", block: "nearest" });
      return;
    }
    var editBtn = e.target.closest("[data-thread-edit]");
    if (editBtn) {
      var ef = document.querySelector("[data-edit-form=\"" + editBtn.dataset.threadEdit + "\"]");
      if (ef) { ef.hidden = !ef.hidden; if (!ef.hidden) ef.querySelector("textarea").focus(); }
      return;
    }
    var cancelBtn = e.target.closest("[data-cancel-inline]");
    if (cancelBtn) {
      var form = cancelBtn.closest("form");
      if (form) form.hidden = true;
    }
  });

  document.addEventListener("submit", function (e) {
    var form = e.target.closest("[data-async-form]");
    if (!form || !window.fetch) return;
    e.preventDefault();
    var btn = form.querySelector("[type=submit]");
    if (btn) btn.disabled = true;
    var body = new URLSearchParams();
    new FormData(form).forEach(function (val, key) { body.append(key, String(val)); });
    var mine = ++mutations.reads;
    mutations.inFlightMutations++;
    mutations.mutationSeq++;
    fetch(form.action, { method: "POST", body: body })
      .then(function (r) { return r.text().then(function (t) { return { ok: r.ok, page: parseHtml(t) }; }); })
      .then(function (res) {
        if (!res.ok) throw new Error();
        return applyFetchedPage(res.page, mine);
      })
      .catch(function () {
        if (btn) btn.disabled = false;
        toast("Action failed. Try again.");
      })
      .finally(function () {
        mutations.inFlightMutations = Math.max(0, mutations.inFlightMutations - 1);
      });
  });

  if (pageCompose) {
    var typed = Array.from(pageCompose.querySelectorAll("input[type=text], textarea")).some(function (f) { return f.value.trim(); });
    setPageCompose(typed, true);
  }

  wireHideResolved();
  holdShown(true);

  // An answer is given once. A second press while the first is on its way
  // would show its refusal in place of the page.
  var answering = false;
  document.addEventListener("submit", function (e) {
    if (!e.target.querySelector("[name=decision]")) return;
    if (answering) e.preventDefault();
    answering = true;
  });
  window.addEventListener("pageshow", function () { answering = false; });

  document.addEventListener("click", function (e) {
    document.querySelectorAll(".ask-ways[open]").forEach(function (ways) {
      if (!ways.contains(e.target) || e.target.closest("a")) ways.open = false;
    });
    document.querySelectorAll("[data-decision]").forEach(function (wrap) {
      var pop = wrap.querySelector("[data-dec-pop]");
      var menu = wrap.querySelector("[data-dec-menu]");
      var comp = wrap.querySelector("[data-dec-composer]");
      var caret = wrap.querySelector("[data-dec-caret]");
      if (pop && !pop.hidden && !wrap.contains(e.target)) {
        pop.hidden = true;
        if (menu) menu.hidden = false;
        if (comp) comp.hidden = true;
        if (caret) caret.setAttribute("aria-expanded", "false");
      }
    });
  });
  wireDecisionControl();

  return {
    swapDocSections: swapDocSections,
    openCommentCard: openCommentCard,
    selectedRange: selectedRange,
    closeCard: closeCard,
    hasCard: function () { return !!card; },
    isBarOpen: function () { return !!(bar && !bar.hidden); },
    hideBar: function () { if (bar) bar.hidden = true; }
  };
}
