// Reads the color that the browser paints for each part of every page, of a
// doc with code, a patch and diagrams, and of the skill editor. Each is a
// color of the palette, or a base color that is thinned, and no text is too
// pale to read. With AG_SCREENSHOTS set, it saves pictures.
const { chromium } = require("playwright");
const assert = require("node:assert/strict");
const path = require("node:path");
const contrast = require("./contrast.cjs");

function paints(palette) {
  const known = new Map(palette.map(([name, hex]) => [[1, 3, 5].map((at) => parseInt(hex.slice(at, at + 2), 16)).join(), name]));
  const faults = new Set();
  let read = 0, compared = 0;
  const check = (el, what, value) => {
    for (const [color] of value.matchAll(/(?:rgba?|color|lab|lch|oklab|oklch|hsla?)\([^()]*\)|#[0-9a-f]{3,8}/gi)) {
      let n = (color.match(/-?[\d.]+(?:e-?\d+)?/g) || []).map(Number);
      if (color.startsWith("color(srgb")) n = n.map((v, i) => i < 3 ? Math.round(v * 255) : v);
      else if (!color.startsWith("rgb")) n = [-1, -1, -1];
      const alpha = n[3] ?? 1;
      if (alpha === 0) continue;
      read += 1;
      const name = known.get(n.slice(0, 3).join());
      if (name && (alpha === 1 || name === "paper" || name === "black")) continue;
      const at = el.closest("svg[aria-roledescription]")?.getAttribute("aria-roledescription") || "";
      faults.add([at, el.tagName.toLowerCase() + "." + String(el.className.baseVal ?? el.className).trim().replace(/\s+/g, "."), what, color].join(" "));
    }
  };
  const readable = (el) => {
    // A label of a diagram stands on a drawn shape, which is no background.
    if (el.closest("foreignObject, .cm-widgetBuffer, .cm-cursorLayer, .sep, [aria-hidden=true]:not(.side-dot, .side-mark)")) return;
    const ratio = contrastOf(el);
    if (ratio === null) return;
    if (el.getRootNode() instanceof ShadowRoot || el.closest(".cm-editor")) compared += 1;
    if (ratio < 4.5) faults.add("pale: " + el.tagName.toLowerCase() + "." + el.className + " '" + el.textContent.slice(0, 20) + "' has " + ratio.toFixed(2));
  };
  const visit = (el) => {
    if (el.shadowRoot) el.shadowRoot.querySelectorAll("*").forEach(visit);
    const svg = el instanceof SVGElement;
    if (el.closest("defs, head, script, style, noscript, template") && el.tagName !== "path") return;
    if (!el.checkVisibility({ visibilityProperty: true }) && !(svg && el.closest("marker"))) return;
    const drawn = svg && /^(path|rect|circle|ellipse|polygon|polyline|line|text|tspan)$/i.test(el.tagName);
    if (svg && !drawn) return;
    for (const part of svg ? [null] : [null, "::before", "::after"]) {
      const style = getComputedStyle(el, part);
      if (part && ["none", "normal"].includes(style.content)) continue;
      const what = (name) => (part || "") + " " + name;
      if (drawn) {
        const line = el.tagName === "line";
        if (style.fill !== "none" && !line && +style.fillOpacity > 0) check(el, "fill", style.fill);
        if (style.stroke !== "none" && parseFloat(style.strokeWidth) > 0) check(el, "stroke", style.stroke);
        for (let up = el; up instanceof SVGElement; up = up.parentElement) {
          if (/brightness|contrast|hue|invert|saturate|sepia|gray/.test(getComputedStyle(up).filter)) faults.add("a filter changes " + el.tagName + "." + el.className.baseVal);
          check(up, "filter", getComputedStyle(up).filter);
        }
        continue;
      }
      const text = part || Array.from(el.childNodes).some((node) => node.nodeType === 3 && node.data.trim()) || el.matches("textarea, select, input:not([type=checkbox], [type=radio])");
      if (text) check(el, what("color"), style.color);
      if (text && !part) readable(el);
      if (!part && el.placeholder) check(el, "placeholder", getComputedStyle(el, "::placeholder").color);
      check(el, what("background"), style.backgroundColor + style.backgroundImage.replace(/url\("[^"]*"\)/g, ""));
      check(el, what("shadow"), style.boxShadow + style.filter);
      for (const side of ["Top", "Right", "Bottom", "Left"]) {
        if (style["border" + side + "Style"] !== "none" && parseFloat(style["border" + side + "Width"]) > 0) check(el, what("border"), style["border" + side + "Color"]);
      }
      if (style.textDecorationLine !== "none") check(el, what("decoration"), style.textDecorationColor);
    }
  };
  document.querySelectorAll("body, body *").forEach(visit);
  return { faults: Array.from(faults), read, compared };
}

async function run() {
  const [base, token, list, doc, pages, changed] = process.argv.slice(2);
  const palette = Object.entries(JSON.parse(list));
  const shots = process.env.AG_SCREENSHOTS || "";
  const launchOpts = process.env.CHROME_CHANNEL === "bundled"
    ? {}
    : { channel: process.env.CHROME_CHANNEL || "chrome" };
  const browser = await chromium.launch(launchOpts);
  const faults = [];
  try {
    const page = await browser.newPage({ viewport: { width: 1280, height: 900 }, colorScheme: "light" });
    page.on("pageerror", (e) => faults.push("error: " + e.message));
    await contrast(page.context());
    const look = async (name) => {
      // A color that fades is read when it has arrived.
      await page.addStyleTag({ content: "*, *::before, *::after { transition: none !important; animation: none !important; }" });
      const got = await page.evaluate(paints, palette);
      assert.ok(got.read > 40, name + " has " + got.read + " colors");
      if (/skills\/|the doc/.test(name)) assert.ok(got.compared > 10, name + " has " + got.compared + " parts of code");
      for (const fault of got.faults) faults.push(name + ": " + fault);
    };
    await page.goto(base + "/?ag_token=" + token);
    for (const url of JSON.parse(pages)) {
      await page.goto(base + url);
      if (url.includes("/skills/")) {
        await page.waitForSelector("body[data-skill-editor=ready]");
        const editor = page.locator(".cm-content");
        await editor.click();
        await page.keyboard.press("ControlOrMeta+a");
        await page.keyboard.insertText("---\nname: \"release\"\nready: true\nsize: 12 # a note\n---\n\n# Release\n\nTag `it` [now](https://example.com/). *Then* **send** (it) <b>out</b>.\n\n> A quote\n\n- [ ] One\n");
        // An error and a warning differ in more than their color.
        const shapes = [];
        for (const level of ["error", "warning"]) {
          const mark = page.locator(".cm-lint-marker-" + level).first();
          await mark.waitFor();
          shapes.push(await mark.evaluate((el) => {
            const { width, height, borderRadius, clipPath } = getComputedStyle(el);
            return { size: [width, height], shape: [borderRadius, clipPath] };
          }));
        }
        assert.deepEqual(shapes[0].size, shapes[1].size);
        if (String(shapes[0].shape) === String(shapes[1].shape)) faults.push(url + ": an error and a warning have one shape: " + shapes[0].shape);
        if (shots) await page.locator(".cm-editor").first().screenshot({ path: path.join(shots, "editor-gutter.png") });
        await page.locator("[data-skill-action=changes]").click();
        await page.locator(".cm-changedLine").first().waitFor();
        await look(url + " with changes");
        await editor.click();
        await page.keyboard.press("ControlOrMeta+f");
        await page.locator(".cm-search input").first().fill("Release");
        await page.keyboard.press("Enter");
        await page.locator(".cm-searchMatch").first().waitFor();
        await page.locator(".cm-lint-marker").first().hover();
        await page.locator(".cm-tooltip").first().waitFor();
      }
      await look(url);
    }

    // The changes of a doc, as a page and as lines.
    await page.goto(base + changed);
    await page.locator(".diff-removed p a").waitFor();
    await look("the changes");
    if (shots) await page.screenshot({ path: path.join(shots, "changes-1280.png") });
    await page.locator("[data-diff-mode=raw]").click();
    await page.locator(".diff-line.diff-del").first().waitFor();
    await look("the changed lines");

    await page.goto(base + doc);
    for (const block of await page.locator("#a3t_doc :is(.mermaid, [data-pierre-patch])").all()) {
      await block.scrollIntoViewIfNeeded();
      await block.locator("svg[aria-roledescription], .patch-view").first().waitFor({ timeout: 20000 });
    }
    await page.waitForFunction(() => {
      const view = document.querySelector(".patch-view > *");
      return view?.shadowRoot?.querySelectorAll("[data-line] span").length > 5;
    });
    await page.waitForTimeout(300);
    assert.equal(await page.locator(".mermaid-broken").count(), 0);
    await look("the doc");
    if (shots) {
      await page.evaluate(() => scrollTo(0, 0));
      await page.screenshot({ path: path.join(shots, "colors-1280.png") });
      await page.screenshot({ path: path.join(shots, "colors-full-1280.png"), fullPage: true });
    }
    assert.deepEqual(faults, []);
  } finally {
    await browser.close();
  }
}

run().catch((e) => {
  console.error(e.name === "AssertionError" && Array.isArray(e.actual) ? e.actual.join("\n") : e);
  process.exit(1);
});
