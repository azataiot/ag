// The Skills list: the search and the filters narrow it as you type or
// pick, without a reload, and the address keeps them, so a skill opened
// from the list comes back to the same list. The arrow keys move between
// the rows, and Enter in the search opens the first match.

const list = document.querySelector("[data-sk-list]");
if (list) {
  const search = list.querySelector("[data-sk-q]");
  const form = list.querySelector("[data-sk-find]");
  const rows = [...list.querySelectorAll("[data-sk-row]")];
  const chips = [...list.querySelectorAll("[data-sk-in]")];
  const none = list.querySelector("[data-sk-none]");
  const on = chips.find((c) => c.classList.contains("on"));
  let at = on ? on.dataset.skIn : "";

  const terms = () => search.value.toLowerCase().split(/\s+/).filter(Boolean);
  const matches = (row, words) => words.every((w) => row.dataset.words.includes(w));
  const under = (row, key) => !key || row.dataset.under.split(" ").includes(key);
  const links = () => rows.filter((r) => !r.hidden).map((r) => r.querySelector("a"));

  // The filter and search as a query, for the address and each row's link.
  function query() {
    const q = new URLSearchParams();
    if (at) q.set("in", at);
    const typed = search.value.trim();
    if (typed) q.set("q", typed);
    const text = q.toString();
    return text ? "?" + text : "";
  }

  function apply() {
    const words = terms();
    let shown = 0;
    for (const row of rows) {
      row.hidden = !(under(row, at) && matches(row, words));
      if (!row.hidden) shown += 1;
      const link = row.querySelector("a");
      link.href = new URL(link.getAttribute("href"), location.href).pathname + query();
    }
    for (const chip of chips) {
      const key = chip.dataset.skIn;
      const count = rows.filter((r) => under(r, key) && matches(r, words)).length;
      chip.querySelector(".chip-count").textContent = String(count);
      chip.classList.toggle("on", key === at);
      if (key === at) chip.setAttribute("aria-current", "true");
      else chip.removeAttribute("aria-current");
    }
    if (none) none.hidden = shown > 0;
    let hidden = form.querySelector("[data-sk-at]");
    if (at && !hidden) {
      hidden = Object.assign(document.createElement("input"), { type: "hidden", name: "in" });
      hidden.dataset.skAt = "";
      form.append(hidden);
    }
    if (hidden) {
      if (at) hidden.value = at;
      else hidden.remove();
    }
    history.replaceState(history.state, "", location.pathname + query());
  }

  search.addEventListener("input", apply);
  for (const chip of chips) {
    chip.addEventListener("click", (e) => {
      if (e.metaKey || e.ctrlKey || e.shiftKey || e.altKey || e.button !== 0) return;
      e.preventDefault();
      at = chip.dataset.skIn;
      apply();
      chip.scrollIntoView({ block: "nearest", inline: "nearest" });
    });
  }

  form.addEventListener("submit", (e) => {
    e.preventDefault();
    const first = links()[0];
    if (first) first.click();
  });

  search.addEventListener("keydown", (e) => {
    if (e.key === "ArrowDown") {
      const first = links()[0];
      if (first) { e.preventDefault(); first.focus(); }
    } else if (e.key === "Escape" && search.value) {
      e.preventDefault();
      e.stopPropagation();
      search.value = "";
      apply();
    }
  });

  list.querySelector("[data-sk-rows]").addEventListener("keydown", (e) => {
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    const all = links();
    const i = all.indexOf(document.activeElement);
    if (i < 0) return;
    e.preventDefault();
    if (e.key === "ArrowUp" && i === 0) search.focus();
    else (all[Math.min(all.length - 1, Math.max(0, i + (e.key === "ArrowDown" ? 1 : -1)))]).focus();
  });

  // The open skill stays in sight in a long list.
  const open = list.querySelector(".sk-row.is-on");
  if (open) open.scrollIntoView({ block: "nearest" });

  // New: the name field takes the focus; Escape or a click elsewhere
  // closes it.
  const fresh = list.querySelector("[data-sk-new]");
  if (fresh) {
    fresh.addEventListener("toggle", () => {
      if (fresh.open) fresh.querySelector("input[name=name]").focus();
    });
    fresh.addEventListener("keydown", (e) => {
      if (e.key === "Escape" && fresh.open) {
        e.stopPropagation();
        fresh.open = false;
        fresh.querySelector("summary").focus();
      }
    });
    document.addEventListener("click", (e) => {
      if (fresh.open && !fresh.contains(e.target)) fresh.open = false;
    });
  }
}

// A change to who gets a skill comes back with that panel open.
const reach = document.querySelector("[data-skill-reach]");
if (reach && location.hash === "#reach") reach.open = true;
