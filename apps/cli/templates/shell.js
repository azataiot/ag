// Runs in the head, before the first paint: whether the sidebar shows comes
// from this browser's last choice, so the page never jumps.
(function () {
  var d = document.documentElement, hidden = false;
  try { hidden = window.localStorage.getItem("ag.side") === "hidden"; } catch (e) { /* private mode */ }
  // The style shows what works without a script until this says there is one.
  d.setAttribute("data-scripts", "");
  if (hidden) d.setAttribute("data-side", "hidden");
  // data-roomy: the page beside the sidebar has room for a doc's three
  // zones. It counts the sidebar's width, which docks from 900px wide, so
  // a docked sidebar never squeezes the reader. base.js calls it again
  // when the sidebar hides or shows.
  function roomy() {
    var w = window.innerWidth;
    var side = w >= 900 && d.getAttribute("data-side") !== "hidden" ? 232 : 0;
    var on = w - side >= 1000;
    if (on === d.hasAttribute("data-roomy")) return;
    if (on) d.setAttribute("data-roomy", ""); else d.removeAttribute("data-roomy");
    window.dispatchEvent(new Event("ag-roomy"));
  }
  window.agRoomy = roomy;
  roomy();
  window.addEventListener("resize", roomy);
}());
