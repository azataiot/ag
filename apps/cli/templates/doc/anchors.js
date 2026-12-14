import { isWide, normWS } from "./shared.js";

export function createAnchors(doc) {
  var hideResolved = false;
  var anchoredMap = new Map();
  var expandedIds = new Set();

  function buildTextIndex(root) {
    var nodes = [];
    var full = "";
    var walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT, {
      acceptNode: function (node) {
        var p = node.parentElement;
        if (!p) return NodeFilter.FILTER_REJECT;
        if (p.closest(".q-card, .code-head, .patch-view, .h-anchor, .mermaid, .inline-peek")) return NodeFilter.FILTER_REJECT;
        return node.nodeValue ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_REJECT;
      }
    });
    var n;
    while ((n = walker.nextNode())) {
      var raw = n.nodeValue;
      var start = full.length;
      full += raw;
      nodes.push({ node: n, start: start, end: full.length });
    }
    // Build whitespace-collapsed index mapping back to raw offsets.
    var norm = "";
    var map = [];
    var inWs = false;
    for (var i = 0; i < full.length; i++) {
      var ch = full[i];
      if (/\s/.test(ch)) {
        if (!inWs && norm.length > 0) {
          norm += " ";
          map.push(i);
          inWs = true;
        }
      } else {
        norm += ch;
        map.push(i);
        inWs = false;
      }
    }
    return { nodes: nodes, full: full, norm: norm, map: map };
  }

  function nearestSectionId(node) {
    var el = node && node.nodeType === 1 ? node : node && node.parentElement;
    if (!el) return "";
    var headings = Array.from(doc.querySelectorAll("h1[id], h2[id], h3[id], h4[id]"));
    var best = "";
    for (var i = 0; i < headings.length; i++) {
      var rel = headings[i].compareDocumentPosition(el);
      if (headings[i] === el || (rel & Node.DOCUMENT_POSITION_FOLLOWING)) {
        best = headings[i].id;
      } else {
        break;
      }
    }
    return best;
  }

  function captureAnchor(range, text) {
    var idx = buildTextIndex(doc);
    var q = normWS(text);
    if (!q) return { before: "", after: "", nth: 1, section: "" };
    // Compute exact normalized position of the range start, including when
    // startContainer is an Element node (triple-click).
    var rawStart = -1;
    for (var i = 0; i < idx.nodes.length; i++) {
      var item = idx.nodes[i];
      if (item.node === range.startContainer) {
        rawStart = item.start + range.startOffset;
        break;
      }
      if (range.startContainer.nodeType !== Node.TEXT_NODE && range.intersectsNode(item.node)) {
        rawStart = item.start;
        break;
      }
    }
    var occurrences = [];
    var pos = 0;
    while ((pos = idx.norm.indexOf(q, pos)) !== -1) {
      occurrences.push(pos);
      pos += 1;
    }
    var chosenIdx = 0;
    if (occurrences.length > 1 && rawStart >= 0) {
      var bestDist = Infinity;
      occurrences.forEach(function (occ, k) {
        var dist = Math.abs(idx.map[occ] - rawStart);
        if (dist < bestDist) { bestDist = dist; chosenIdx = k; }
      });
    }
    var at = occurrences.length ? occurrences[chosenIdx] : -1;
    var before = at > 0 ? idx.norm.slice(Math.max(0, at - 48), at).trim() : "";
    var after = at >= 0 ? idx.norm.slice(at + q.length, at + q.length + 48).trim() : "";
    return {
      before: before,
      after: after,
      nth: chosenIdx + 1,
      section: nearestSectionId(range.startContainer)
    };
  }

  function findMatchInIndex(idx, quote, before, after, nth) {
    var q = normWS(quote);
    if (!q) return null;
    var matches = [];
    var pos = 0;
    while ((pos = idx.norm.indexOf(q, pos)) !== -1) {
      matches.push(pos);
      pos += 1;
    }
    if (!matches.length) return null;
    if (matches.length === 1) return { normStart: matches[0], normEnd: matches[0] + q.length };

    var bNorm = normWS(before);
    var aNorm = normWS(after);
    if (bNorm || aNorm) {
      var best = -1, bestScore = 0;
      matches.forEach(function (m) {
        var score = 0;
        var prev = idx.norm.slice(Math.max(0, m - 64), m).trim();
        var next = idx.norm.slice(m + q.length, m + q.length + 64).trim();
        if (bNorm && prev.endsWith(bNorm)) score += 3;
        else if (bNorm && prev.indexOf(bNorm.slice(-20)) !== -1) score += 1;
        if (aNorm && next.startsWith(aNorm)) score += 3;
        else if (aNorm && next.indexOf(aNorm.slice(0, 20)) !== -1) score += 1;
        if (score > bestScore) { bestScore = score; best = m; }
      });
      if (best !== -1) return { normStart: best, normEnd: best + q.length };
    }

    var pick = Math.max(0, Math.min((nth || 1) - 1, matches.length - 1));
    return { normStart: matches[pick], normEnd: matches[pick] + q.length };
  }

  function unwrapHighlights() {
    doc.querySelectorAll("mark.hl").forEach(function (m) {
      var parent = m.parentNode;
      while (m.firstChild) parent.insertBefore(m.firstChild, m);
      parent.removeChild(m);
      parent.normalize();
    });
    doc.querySelectorAll(".inline-peek").forEach(function (p) { p.remove(); });
  }

  function wrapRangeInTextIndex(idx, rawStart, rawEnd, thread) {
    var firstMark = null;
    var affected = [];
    for (var i = 0; i < idx.nodes.length; i++) {
      var item = idx.nodes[i];
      if (item.end <= rawStart || item.start >= rawEnd) continue;
      affected.push({
        node: item.node,
        from: Math.max(0, rawStart - item.start),
        to: Math.min(item.end - item.start, rawEnd - item.start)
      });
    }
    affected.forEach(function (seg) {
      if (seg.to <= seg.from) return;
      var range = document.createRange();
      range.setStart(seg.node, seg.from);
      range.setEnd(seg.node, seg.to);
      var mark = document.createElement("mark");
      mark.className = "hl" + (thread.open ? " is-open" : " is-closed") + (thread.intent === "delete" ? " is-strike" : "");
      mark.dataset.threadId = thread.id;
      mark.tabIndex = 0;
      mark.setAttribute("role", "button");
      mark.setAttribute("aria-label", "Comment by " + thread.author + ": " + thread.body.slice(0, 80));
      try {
        range.surroundContents(mark);
        if (!firstMark) firstMark = mark;
      } catch (_) {}
    });
    return firstMark;
  }

  function readThreadsFromDOM() {
    var list = [];
    document.querySelectorAll("#a3t_thread-list .thread[data-thread-id]").forEach(function (el) {
      var whoEl = el.querySelector(".who b");
      var sayEl = el.querySelector(".say");
      list.push({
        el: el,
        id: el.dataset.threadId,
        open: el.dataset.open === "true",
        status: el.dataset.status || "open",
        quote: el.dataset.quote || "",
        before: el.dataset.before || "",
        after: el.dataset.after || "",
        nth: parseInt(el.dataset.nth || "1", 10) || 1,
        section: el.dataset.section || "",
        intent: el.dataset.intent || "",
        canEdit: el.dataset.canEdit === "true",
        author: whoEl ? whoEl.textContent : "",
        body: sayEl ? sayEl.textContent : ""
      });
    });
    return list;
  }

  function markTocBars(sectionCounts) {
    document.querySelectorAll(".toc-bar").forEach(function (bar) {
      bar.classList.toggle("has-open", sectionCounts.has(bar.dataset.headingId));
    });
  }

  function setExpanded(el, on) {
    if (!el || !el.classList.contains("is-open")) return;
    el.classList.toggle("is-expanded", on);
    var b = el.querySelector("[data-thread-expand]");
    if (b) {
      b.setAttribute("aria-expanded", String(on));
      b.textContent = on ? "Close" : "Open";
    }
    if (on) expandedIds.add(el.id);
    else expandedIds.delete(el.id);
  }

  function restoreExpanded() {
    var col = document.getElementById("a3t_comments");
    if (col) col.classList.add("is-live");
    document.querySelectorAll("#a3t_thread-list .thread.is-open").forEach(function (el) {
      setExpanded(el, expandedIds.has(el.id));
    });
  }

  // Each card sits beside its anchor when the column is beside the doc. A card
  // with no anchor goes to the top. The DOM order follows, so Tab order matches.
  var placeFrame = 0;
  function schedulePlace() {
    if (placeFrame) return;
    placeFrame = requestAnimationFrame(function () { placeFrame = 0; layoutComments(); });
  }
  var cardSizes = "ResizeObserver" in window ? new ResizeObserver(schedulePlace) : null;

  function disconnectCardSizes() {
    if (cardSizes) cardSizes.disconnect();
  }

  function layoutComments() {
    var list = document.querySelector("#a3t_thread-list .threads");
    if (!list) return;
    var items = Array.from(list.children).filter(function (el) { return el.dataset.threadId; });
    var base = list.getBoundingClientRect().top;
    var placed = items.map(function (el, i) {
      var t = anchoredMap.get(el.dataset.threadId);
      var a = t && t.anchorEl;
      var y = a && a.getClientRects().length ? a.getBoundingClientRect().top - base : null;
      return { el: el, y: y, i: i };
    });
    placed.sort(function (a, b) {
      if ((a.y === null) !== (b.y === null)) return a.y === null ? -1 : 1;
      return (a.y || 0) - (b.y || 0) || a.i - b.i;
    });
    var moved = placed.some(function (p, i) { return p.el !== items[i]; });
    if (moved && !list.contains(document.activeElement)) {
      placed.forEach(function (p) { list.appendChild(p.el); });
    }
    if (cardSizes) items.forEach(function (el) { cardSizes.observe(el); });

    if (!isWide()) {
      list.classList.remove("is-placed");
      list.style.height = "";
      items.forEach(function (el) { el.style.top = ""; });
      return;
    }
    list.classList.add("is-placed");
    var cursor = 0;
    placed.forEach(function (p) {
      if (!p.el.offsetParent) return;
      var y = Math.max(p.y || 0, cursor);
      p.el.style.top = y + "px";
      cursor = y + p.el.offsetHeight + 10;
    });
    list.style.height = cursor + "px";
  }

  function applyHighlightsAndMargin() {
    unwrapHighlights();
    anchoredMap.clear();
    var threads = readThreadsFromDOM();
    var sectionCounts = new Map();

    threads.forEach(function (t) {
      var orphanBadge = t.el.querySelector("[data-orphan-badge]");
      var isOrphan = false;
      var anchorEl = null;

      if (t.quote) {
        var idx = buildTextIndex(doc);
        var match = findMatchInIndex(idx, t.quote, t.before, t.after, t.nth);
        if (match && match.normEnd > match.normStart) {
          var rawStart = idx.map[match.normStart];
          var rawEnd = idx.map[match.normEnd - 1] + 1;
          anchorEl = wrapRangeInTextIndex(idx, rawStart, rawEnd, t);
        }
        if (!anchorEl) {
          isOrphan = true;
          if (t.section) {
            anchorEl = document.getElementById(t.section);
          }
        }
      } else if (t.section) {
        anchorEl = document.getElementById(t.section);
      }

      if (orphanBadge) orphanBadge.hidden = !isOrphan;
      t.isOrphan = isOrphan;
      t.anchorEl = anchorEl;
      anchoredMap.set(t.id, t);

      if (t.open) {
        var sec = t.section || (anchorEl ? nearestSectionId(anchorEl) : "");
        if (sec) sectionCounts.set(sec, (sectionCounts.get(sec) || 0) + 1);
      }
    });

    markTocBars(sectionCounts);

    document.body.classList.toggle("hide-resolved", hideResolved);
    restoreExpanded();
    layoutComments();
  }

  function focusThread(id, scrollToMark) {
    if (!/^c-[A-Za-z0-9-]+$/.test(String(id || ""))) return;
    if (isWide() || scrollToMark) document.dispatchEvent(new Event("a3t-open-comments"));
    document.querySelectorAll("mark.hl.is-active, .thread.is-active").forEach(function (el) {
      el.classList.remove("is-active");
    });
    var marks = doc.querySelectorAll("mark.hl[data-thread-id=\"" + id + "\"]");
    marks.forEach(function (m) { m.classList.add("is-active"); });
    var tEl = document.getElementById(id);
    if (tEl) tEl.classList.add("is-active");

    if (scrollToMark && marks.length) {
      var raw = marks[0].closest("[data-pierre-patch] > pre[hidden]");
      if (raw) raw.parentElement.querySelector('[data-patch-mode="raw"]')?.click();
      marks[0].scrollIntoView({ behavior: "smooth", block: "center" });
    } else if (tEl && isWide()) {
      tEl.scrollIntoView({ behavior: "smooth", block: "nearest" });
    }
  }

  function openMobilePeek(mark, id) {
    doc.querySelectorAll(".inline-peek").forEach(function (p) { p.remove(); });
    var t = anchoredMap.get(id);
    if (!t) return;
    var block = mark.closest("p, li, blockquote, td, th, h1, h2, h3, h4, pre") || mark;
    var peek = document.createElement("div");
    peek.className = "inline-peek";
    var top = document.createElement("div");
    top.className = "m-head";
    var b = document.createElement("strong");
    b.textContent = t.author;
    top.appendChild(b);
    var closeBtn = document.createElement("button");
    closeBtn.type = "button";
    closeBtn.className = "m-act";
    closeBtn.textContent = "Close";
    closeBtn.addEventListener("click", function () { peek.remove(); });
    top.appendChild(closeBtn);
    peek.appendChild(top);
    var p = document.createElement("p");
    p.className = "m-body";
    p.dir = "auto";
    p.textContent = t.body;
    peek.appendChild(p);
    var link = document.createElement("a");
    link.className = "m-act";
    link.href = "#" + id;
    link.textContent = "Reply or resolve in thread ↓";
    link.addEventListener("click", function () { peek.remove(); });
    peek.appendChild(link);
    block.insertAdjacentElement("afterend", peek);
  }

  doc.addEventListener("click", function (e) {
    var mark = e.target.closest("mark.hl");
    if (!mark) return;
    var id = mark.dataset.threadId;
    if (!isWide()) {
      focusThread(id, false);
      openMobilePeek(mark, id);
      return;
    }
    setExpanded(document.getElementById(id), true);
    layoutComments();
    focusThread(id, false);
  });

  var resizeTimer = 0;
  window.addEventListener("resize", function () {
    clearTimeout(resizeTimer);
    resizeTimer = setTimeout(layoutComments, 120);
  });

  return {
    captureAnchor: captureAnchor,
    readThreadsFromDOM: readThreadsFromDOM,
    applyHighlightsAndMargin: applyHighlightsAndMargin,
    layoutComments: layoutComments,
    schedulePlace: schedulePlace,
    disconnectCardSizes: disconnectCardSizes,
    setExpanded: setExpanded,
    focusThread: focusThread,
    getHideResolved: function () { return hideResolved; },
    setHideResolved: function (on) { hideResolved = on; }
  };
}
