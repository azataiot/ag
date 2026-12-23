import { FileDiff, parsePatchFiles, registerCustomTheme } from "@pierre/diffs";

// The colors come from the page's stylesheet, whose variables reach into the
// viewer. The parts of code have the colors that its .syn- classes give them.
const part = (color, ...scope) => ({ scope, settings: { foreground: `var(--${color})` } });
registerCustomTheme("ag", async () => ({
  name: "ag",
  type: "light",
  colors: {
    "editor.background": "var(--surface-2)",
    "editor.foreground": "var(--ink)",
    "gitDecoration.addedResourceForeground": "var(--ok)",
    "gitDecoration.deletedResourceForeground": "var(--no)",
    "gitDecoration.modifiedResourceForeground": "var(--accent)",
  },
  tokenColors: [
    part("muted", "comment", "punctuation", "keyword.operator"),
    part("k6", "keyword", "storage"),
    part("k1", "string", "punctuation.definition.string", "markup.inline.raw"),
    part("k4", "constant.numeric"),
    part("k2", "constant", "support.constant", "variable.language"),
    part("attn", "entity.name.function", "support.function", "support.macro"),
    part("k3", "entity.name", "entity.other.inherited-class", "support.type", "support.class"),
    part("k0", "variable", "entity.name.tag", "entity.other.attribute-name"),
    part("ok", "markup.inserted"),
    part("no", "markup.deleted", "invalid"),
  ],
}));

// The viewer blends the colors of a changed line on its own. These rules
// give each ground the one that ag's own changes have.
const LOOK = `
:host {
  --diffs-bg-buffer-override: var(--sunk);
  --diffs-bg-context-override: var(--surface-2);
  --diffs-bg-context-gutter-override: var(--surface-2);
  --diffs-bg-separator-override: var(--sunk);
  --diffs-bg-hover-override: var(--sunk);
  --diffs-fg-number-override: var(--muted);
  --diffs-fg-number-addition-override: var(--ok);
  --diffs-fg-number-deletion-override: var(--no);
  --diffs-bg-addition-override: var(--diff-add);
  --diffs-bg-deletion-override: var(--diff-del);
  --diffs-bg-addition-emphasis-override: var(--diff-ins);
  --diffs-bg-deletion-emphasis-override: var(--diff-cut);
}
[data-background] [data-line-type=change-addition] { --diffs-computed-diff-line-bg: var(--diff-add); }
[data-background] [data-line-type=change-deletion] { --diffs-computed-diff-line-bg: var(--diff-del); }
[data-line-type=change-addition] :is([data-diff-span], [data-diff-span] *) { color: var(--diff-ins-ink) !important; }
[data-line-type=change-deletion] :is([data-diff-span], [data-diff-span] *) { color: var(--diff-cut-ink) !important; }
`;

function enhance(block) {
  const raw = block.querySelector("pre");
  const files = parsePatchFiles(raw.textContent, { throwOnError: true }).flatMap(patch => patch.files);
  if (!files.length) return;
  const view = document.createElement("div");
  view.className = "patch-view";
  const controls = document.createElement("div");
  controls.className = "patch-controls";
  controls.setAttribute("role", "group");
  controls.setAttribute("aria-label", "Patch layout");
  const options = { diffStyle: "unified", theme: "ag", themeType: "light", unsafeCSS: LOOK, overflow: "wrap", disableErrorHandling: true };
  const instances = [];
  const buttons = new Map();
  let layout;
  function show(mode) {
    raw.hidden = mode !== "raw";
    view.hidden = mode === "raw";
    for (const [name, button] of buttons) button.setAttribute("aria-pressed", String(mode === name));
    if (mode !== "raw" && layout !== mode) {
      for (const instance of instances) {
        instance.setOptions({ ...options, diffStyle: mode });
        instance.rerender();
      }
    }
    layout = mode;
    window.dispatchEvent(new Event("resize"));
  }
  for (const mode of ["unified", "split", "raw"]) {
    const button = document.createElement("button");
    button.type = "button";
    button.dataset.patchMode = mode;
    button.textContent = mode[0].toUpperCase() + mode.slice(1);
    button.addEventListener("click", () => show(mode));
    controls.append(button);
    buttons.set(mode, button);
  }
  try {
    for (const file of files) {
      const instance = new FileDiff(options);
      instances.push(instance);
      instance.render({ fileDiff: file, containerWrapper: view });
    }
    raw.after(view);
    block.querySelector(".code-copy").before(controls);
    layout = "unified";
    show(location.hash.startsWith("#c-") && raw.querySelector("mark") ? "raw" : "unified");
    const observer = new ResizeObserver(() => {
      const split = buttons.get("split");
      split.hidden = block.clientWidth < 680;
      if (split.hidden && layout === "split") show("unified");
    });
    observer.observe(block);
  } catch (error) {
    instances.forEach(instance => instance.cleanUp());
    view.remove();
    controls.remove();
    raw.hidden = false;
    throw error;
  }
}

for (const block of document.querySelectorAll("[data-pierre-patch]")) {
  try {
    enhance(block);
  } catch {
    // A partial patch stays readable in the server-rendered fence.
  }
}
