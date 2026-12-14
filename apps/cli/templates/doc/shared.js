// The doc reads in three zones, comments beside the text, when the page
// beside the sidebar is roomy (shell.js sets data-roomy on the root).
export function isWide() {
  return document.documentElement.hasAttribute("data-roomy");
}

export function isEditable(el) {
  if (!el || el.nodeType !== 1) return false;
  var tag = el.tagName;
  return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || el.isContentEditable;
}

export function normWS(s) {
  return String(s || "").replace(/\s+/g, " ").trim();
}

export function parseHtml(t) {
  return new DOMParser().parseFromString(t, "text/html");
}

// An open modal dialog or popover takes Escape itself, so one press
// closes only the topmost control.
export function layerOpen() {
  if (document.querySelector("dialog[open]")) return true;
  try { return !!document.querySelector(":popover-open"); } catch (_) { return false; }
}

export function placeFloating(el, rect, under, centre) {
  var w = el.offsetWidth, h = el.offsetHeight, view = document.documentElement.clientWidth;
  var x = rect.left + scrollX + (centre ? rect.width / 2 - w / 2 : 0);
  var y = under ? rect.bottom + scrollY + 8 : rect.top + scrollY - h - 8;
  if (!under && y < scrollY + 60) y = rect.bottom + scrollY + 8;
  el.style.left = Math.max(scrollX + 8, Math.min(x, scrollX + view - w - 8)) + "px";
  el.style.top = Math.max(scrollY + 8, y) + "px";
}

export function makeCommentId() {
  if (window.crypto && crypto.randomUUID) {
    return "c-" + crypto.randomUUID().replace(/-/g, "");
  }
  if (window.crypto && crypto.getRandomValues) {
    var bytes = new Uint8Array(16);
    crypto.getRandomValues(bytes);
    return "c-" + Array.from(bytes, function (b) {
      return b.toString(16).padStart(2, "0");
    }).join("");
  }
  return "";
}

// Big viewers (mermaid, the patch viewer) load only when a page needs
// them: once the first of `els` comes within a screen or so of view.
// Without IntersectionObserver they load at once.
export function whenNear(els, fn) {
  els = Array.prototype.slice.call(els);
  if (!els.length) return;
  if (!("IntersectionObserver" in window)) { fn(); return; }
  var done = false;
  var io = new IntersectionObserver(function (entries) {
    if (done || !entries.some(function (e) { return e.isIntersecting; })) return;
    done = true;
    io.disconnect();
    fn();
  }, { rootMargin: "800px 0px" });
  els.forEach(function (el) { io.observe(el); });
}

var loading = new Map();
export function loadScript(src, module) {
  if (!loading.has(src)) {
    loading.set(src, new Promise(function (resolve, reject) {
      var s = document.createElement("script");
      if (module) s.type = "module";
      s.src = src;
      s.onload = function () { resolve(); };
      s.onerror = function () { loading.delete(src); reject(new Error("could not load " + src)); };
      document.head.appendChild(s);
    }));
  }
  return loading.get(src);
}
