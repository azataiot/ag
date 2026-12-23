// Reads the color that the browser paints for each part of every page, of a
// doc with code, a patch and diagrams, and of the skill editor. Each is a
// color of the palette, or a base color that is thinned. With AG_SCREENSHOTS
// set, it saves pictures of the doc.
const { chromium } = require("playwright");
const assert = require("node:assert/strict");
const path = require("node:path");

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
  // pages.cjs reads the contrast of the rest: the editor and the patch viewer
  // are here, where the parts of code stand on changed text.
  const light = (c) => {
    const [r, g, b] = c.map((v) => (v /= 255) <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  const numbers = (value) => value.match(/[\d.]+/g).map(Number);
  const readable = (el, color) => {
    const inShadow = el.getRootNode() instanceof ShadowRoot;
    if (!inShadow && !el.closest(".cm-editor") || el.closest(".cm-widgetBuffer, .cm-cursorLayer")) return;
    for (let up = el; up; up = up.parentElement || up.getRootNode().host) {
      const ground = numbers(getComputedStyle(up).backgroundColor);
      if ((ground[3] ?? 1) === 0) continue;
      const [a, b] = [light(numbers(color).slice(0, 3)), light(ground.slice(0, 3))].sort((x, y) => y - x);
      const ratio = (a + 0.05) / (b + 0.05);
      compared += 1;
      if (ratio < 4.5) faults.add("pale: " + el.tagName.toLowerCase() + "." + el.className + " '" + el.textContent.slice(0, 20) + "' has " + ratio.toFixed(2));
      return;
    }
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
      if (text && !part) readable(el, style.color);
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
  const [base, token, list, doc, pages] = process.argv.slice(2);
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
        await page.locator(".cm-diagnostic, .cm-lint-marker").first().waitFor();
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
