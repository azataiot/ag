// A run's page: while the run goes, its output grows at the end of the log
// without a reload. The page asks for the part after the one it has on each
// change the console's event stream announces, when the tab shows again,
// and every few seconds besides, since output from a runner on another
// server process does not wake the stream. The log stays at its end only
// when the reader was there. Once the run's state changes, the page loads
// again to show how it ended.
(function () {
  var log = document.getElementById("ag_run-log");
  if (!log || !window.fetch || log.hasAttribute("data-ended")) return;
  var url = log.getAttribute("data-log");
  var next = Number(log.getAttribute("data-next")) || 0;
  var state = log.getAttribute("data-state");
  var asking = false, again = false, done = false;
  function atEnd() { return log.scrollHeight - log.scrollTop - log.clientHeight < 24; }
  log.scrollTop = log.scrollHeight;
  function took(part) {
    if (typeof part.from === "number" && part.from > next) log.appendChild(document.createTextNode("\n[…]\n"));
    if (part.text) {
      var pinned = atEnd();
      log.appendChild(document.createTextNode(part.text));
      if (pinned) log.scrollTop = log.scrollHeight;
    }
    if (typeof part.next === "number") next = part.next;
    if (part.state && part.state !== state) { done = true; location.reload(); }
  }
  function ask() {
    if (done || document.hidden) return;
    if (asking) { again = true; return; }
    asking = true;
    fetch(url + "?from=" + next, { headers: { Accept: "application/json" }, cache: "no-store" })
      .then(function (r) { if (!r.ok) throw new Error(); return r.json(); })
      .then(took)
      .catch(function () { /* the log keeps what it has */ })
      .then(function () { asking = false; if (again) { again = false; ask(); } });
  }
  document.addEventListener("ag-changed", ask);
  document.addEventListener("visibilitychange", ask);
  setInterval(ask, 5000);
})();
