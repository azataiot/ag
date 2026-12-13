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
}());
