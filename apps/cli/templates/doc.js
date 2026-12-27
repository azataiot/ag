import { createAnchors } from "./doc/anchors.js";
import { initComments } from "./doc/comments.js";
import { initDiff } from "./doc/diff.js";
import { initQuestions, syncQuestionCards } from "./doc/questions.js";
import { isEditable, layerOpen, loadScript, whenNear } from "./doc/shared.js";
import { initToc } from "./doc/toc.js";
import { initMermaidAndZoom } from "./doc/zoom.js";

var doc = document.getElementById("a3t_doc");
if (doc) {
  var docUrl = doc.dataset.docUrl || location.pathname;
  var diffUrl = doc.dataset.diffUrl || (docUrl + "/diff");
  var revUrl = doc.dataset.revUrl || (docUrl + "/rev");
  var isCoarse = matchMedia("(pointer: coarse)").matches;
  var toast = window.a3t.toast;
  var copyText = window.a3t.copyText;
  var revBanner = document.getElementById("a3t_rev-banner");
  var mutations = { reads: 0, inFlightMutations: 0, mutationSeq: 0 };

  var anchors = createAnchors(doc);
  initMermaidAndZoom(anchors.layoutComments);
  // The patch viewer is a large module: it loads only when a patch block
  // comes near the screen, and turns every patch on the page into a view.
  if (doc.dataset.pierre) {
    whenNear(doc.querySelectorAll("[data-pierre-patch]"), function () {
      loadScript(doc.dataset.pierre, true).then(anchors.layoutComments, function () {});
    });
  }

  doc.querySelectorAll("h1[id], h2[id], h3[id], h4[id]").forEach(function (h) {
    if (h.querySelector(".h-anchor")) return;
    var a = document.createElement("a");
    a.className = "h-anchor";
    a.href = "#" + h.id;
    a.textContent = "#";
    a.setAttribute("aria-label", "Copy section link");
    a.addEventListener("click", function (e) {
      e.preventDefault();
      var url = location.origin + docUrl + "#" + h.id;
      history.replaceState(null, "", "#" + h.id);
      copyText(url, "Section link copied");
    });
    h.appendChild(a);
  });

  document.addEventListener("click", function (e) {
    var copyBtn = e.target.closest("[data-copy-code]");
    if (copyBtn) {
      var pre = copyBtn.closest(".code-block") && copyBtn.closest(".code-block").querySelector("pre code");
      if (pre) {
        copyText(pre.textContent, "Code copied", function () {
          copyBtn.textContent = "Copied";
          setTimeout(function () { copyBtn.textContent = "Copy"; }, 1400);
        });
      }
      return;
    }
    var valueBtn = e.target.closest("[data-copy-value]");
    if (valueBtn) {
      copyText(valueBtn.dataset.copyValue, valueBtn.dataset.copyToast);
      return;
    }
    var linkBtn = e.target.closest("[data-copy-link]");
    if (linkBtn) {
      var hash = linkBtn.dataset.copyLink;
      copyText(location.origin + docUrl + hash, "Comment link copied");
    }
  });

  var diff = initDiff(diffUrl, toast, anchors.layoutComments);
  var toc = initToc(doc, isCoarse, diff.isActive);
  var comments = initComments(doc, {
    docUrl: docUrl,
    isCoarse: isCoarse,
    toast: toast,
    copyText: copyText,
    anchors: anchors,
    syncQuestionCards: function (page, submitted) { syncQuestionCards(doc, page, submitted); },
    onRevStale: function () { if (revBanner) revBanner.hidden = false; },
    mutations: mutations
  });
  initQuestions(doc, {
    toast: toast,
    mutations: mutations,
    swapDocSections: comments.swapDocSections
  });

  if (revBanner && window.fetch) {
    revBanner.addEventListener("click", function () { location.reload(); });
    var pollTimer = setInterval(function () {
      if (document.visibilityState !== "visible" || mutations.inFlightMutations > 0) return;
      var pollMutation = mutations.mutationSeq;
      fetch(revUrl)
        .then(function (r) {
          if (r.status === 404) { clearInterval(pollTimer); return null; }
          return r.ok ? r.json() : null;
        })
        .then(function (d) {
          if (!d || mutations.inFlightMutations > 0 || pollMutation !== mutations.mutationSeq) return;
          var knownBlob = doc.dataset.blob || "";
          var knownRounds = parseInt(doc.dataset.rounds || "0", 10);
          var knownOpen = parseInt(doc.dataset.open || "0", 10);
          var knownSent = doc.dataset.sent === "true";
          if (
            (knownBlob && d.blob && d.blob !== knownBlob) ||
            d.round_count !== knownRounds ||
            d.open !== knownOpen ||
            Boolean(d.sent) !== knownSent ||
            d.asks !== (doc.dataset.asks || "")
          ) {
            revBanner.hidden = false;
          }
        })
        .catch(function () {});
    }, 10000);
  }

  var scDlg = document.getElementById("a3t_shortcuts-dlg");
  if (scDlg) {
    scDlg.addEventListener("click", function (e) {
      if (e.target === scDlg || e.target.closest("[data-sc-close]")) scDlg.close();
    });
  }

  var threadCursor = -1;
  function stepOpenThread(delta) {
    var openThreads = anchors.readThreadsFromDOM().filter(function (t) { return t.open; });
    if (!openThreads.length) { toast("No open comments"); return; }
    threadCursor = (threadCursor + delta + openThreads.length) % openThreads.length;
    var t = openThreads[threadCursor];
    anchors.focusThread(t.id, true);
    if (!doc.querySelector("mark.hl[data-thread-id=\"" + t.id + "\"]")) {
      var el = document.getElementById(t.id);
      if (el) el.scrollIntoView({ behavior: "smooth", block: "center" });
    }
  }

  document.addEventListener("keydown", function (e) {
    if (e.metaKey || e.ctrlKey || e.altKey) return;
    if (isEditable(e.target)) return;

    if (e.key === "]") { e.preventDefault(); stepOpenThread(1); }
    else if (e.key === "[") { e.preventDefault(); stepOpenThread(-1); }
    else if (e.key === "n" && diff.isActive()) { e.preventDefault(); diff.stepDiffHunk(1); }
    else if (e.key === "N" && diff.isActive()) { e.preventDefault(); diff.stepDiffHunk(-1); }
    else if (e.key === "c") {
      var sel = comments.selectedRange();
      if (sel) {
        e.preventDefault();
        comments.openCommentCard({ text: sel.text, rect: sel.rect, anchor: anchors.captureAnchor(sel.range, sel.text), intent: "" });
      }
    } else if (e.key === "t") {
      if (toc.tocBars.length) {
        e.preventDefault();
        if (diff.isActive()) diff.closeDiff();
        document.dispatchEvent(new Event("a3t-show-reader"));
        (toc.tocBars.find(b => b.classList.contains("is-here")) || toc.tocBars[0]).focus();
      }
    } else if (e.key === "d") {
      if (diff.isActive()) { e.preventDefault(); diff.closeDiff(); }
      else if (diff.diffToggle) { e.preventDefault(); diff.diffToggle.click(); }
    } else if (e.key === "h") {
      var tr = document.getElementById("a3t_toggle-resolved");
      if (tr) { e.preventDefault(); tr.click(); }
    } else if (e.key === "?") {
      if (scDlg && scDlg.showModal) { e.preventDefault(); if (scDlg.open) scDlg.close(); else scDlg.showModal(); }
    } else if (e.key === "Escape") {
      if (layerOpen()) return;
      if (comments.hasCard()) comments.closeCard();
      else if (comments.isBarOpen()) comments.hideBar();
      else if (diff.isActive()) diff.closeDiff();
    }
  });

  // Initial pass after paint.
  anchors.applyHighlightsAndMargin();
  window.addEventListener("load", anchors.schedulePlace);
  if (location.hash && location.hash.startsWith("#c-")) {
    var hashId = location.hash.slice(1);
    anchors.setExpanded(document.getElementById(hashId), true);
    anchors.layoutComments();
    anchors.focusThread(hashId, false);
    var hashEl = document.getElementById(hashId);
    if (hashEl) hashEl.scrollIntoView({ block: "center" });
  }
}
