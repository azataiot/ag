// Runs in the head, before the first paint: the theme and the sidebar's
// width come from this browser's last choice, so the page never flashes.
(function () {
  var d = document.documentElement, store = null;
  try { store = window.localStorage; } catch (e) { store = null; }
  function read(key) { try { return store && store.getItem(key); } catch (e) { return null; } }
  var pref = read("ag.theme");
  if (pref !== "light" && pref !== "dark") pref = "system";
  var dark = pref === "dark" || (pref === "system" && window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches);
  d.setAttribute("data-theme", dark ? "dark" : "light");
  d.setAttribute("data-theme-pref", pref);
  if (read("ag.side") === "rail") d.setAttribute("data-side", "rail");
  // data-roomy: the page beside the sidebar has room for a doc's three
  // zones. It counts the sidebar's width, which docks from 900px wide, so
  // a docked sidebar never squeezes the reader. base.js calls it again
  // when the sidebar folds to a rail or opens out.
  function roomy() {
    var w = window.innerWidth;
    var side = w >= 900 ? (d.getAttribute("data-side") === "rail" ? 60 : 236) : 0;
    var on = w - side >= 1000;
    if (on === d.hasAttribute("data-roomy")) return;
    if (on) d.setAttribute("data-roomy", ""); else d.removeAttribute("data-roomy");
    window.dispatchEvent(new Event("ag-roomy"));
  }
  window.agRoomy = roomy;
  roomy();
  window.addEventListener("resize", roomy);
}());
