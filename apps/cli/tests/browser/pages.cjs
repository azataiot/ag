const { chromium } = require("playwright");
const assert = require("node:assert/strict");
const path = require("node:path");

// Opens every page at the width of a phone, a tablet and a desktop. None
// scrolls sideways, no text is too pale to read, and where a finger points
// no title or control is cut off and every control is high enough for it. With
// AG_SCREENSHOTS set, it saves a picture of each. A page whose address
// carries a filter shows the choice that is on.

// The doc page and the skill editor have controls of their own, for a
// pointer and for keys.
const OWN_CONTROLS = ["doc", "skill"];

function look({ phone, controls }) {
  const faults = [];
  const name = (el) => el.tagName.toLowerCase() + (el.id ? "#" + el.id : "") + "." + String(el.className.baseVal ?? el.className).replace(/ /g, ".") + " '" + (el.innerText || el.name || "").slice(0, 30) + "'";
  const seen = (el) => el.checkVisibility({ visibilityProperty: true, opacityProperty: true }) && el.getBoundingClientRect().width > 1;
  const all = (selector) => Array.from(document.querySelectorAll(selector)).filter(seen);

  const width = innerWidth, over = document.documentElement.scrollWidth - width;
  if (over > 0) {
    const worst = all("main *, .top *").filter((el) => el.getBoundingClientRect().right > width + 1).slice(0, 3);
    faults.push("scrolls sideways by " + over + "px: " + worst.map(name).join(", "));
  }

  // Text against the ground it stands on, by the WCAG formula.
  const rgba = (value) => {
    const n = (value.match(/[\d.]+/g) || []).map(Number);
    return value.startsWith("rgb") ? [n[0], n[1], n[2], n[3] ?? 1] : null;
  };
  const light = (c) => {
    const [r, g, b] = c.map((v) => (v /= 255) <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  const ground = (el) => {
    for (; el; el = el.parentElement) {
      const c = rgba(getComputedStyle(el).backgroundColor);
      if (!c) return null;
      if (c[3] === 1) return c;
      if (c[3] > 0) return null;
    }
    return [255, 255, 255, 1];
  };
  const pale = new Set();
  const texts = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  while (texts.nextNode()) {
    const el = texts.currentNode.parentElement;
    if (!texts.currentNode.textContent.trim() || !seen(el) || el.closest("script, style, noscript, .cm-editor, .sep, [aria-hidden=true]:not(.side-dot, .side-mark), :disabled, .mail-off")) continue;
    const ink = rgba(getComputedStyle(el).color), paper = ground(el);
    if (!ink || !paper || ink[3] < 1) continue;
    const [a, b] = [light(ink.slice(0, 3)), light(paper.slice(0, 3))].sort((x, y) => y - x);
    const ratio = (a + 0.05) / (b + 0.05);
    if (ratio < 4.5) pale.add(name(el) + " has contrast " + ratio.toFixed(2));
  }
  faults.push(...pale);
  if (!phone) return faults;

  for (const el of all(".row-title, .mail-subject, h1, h2, h3, .side-text, .badge, .chip, button, .crumbs *, .sub, .calm, p.snippet, .act")) {
    if (!controls && el.closest(".inspector, .skill-tools, .doc-shell")) continue;
    const style = getComputedStyle(el);
    if (style.overflowX === "visible" && style.overflowY === "visible") continue;
    if (el.scrollWidth > el.clientWidth + 1 || el.scrollHeight > el.clientHeight + 2) faults.push(name(el) + " is cut off");
  }
  const pen = document.createElement("canvas").getContext("2d");
  for (const el of all("select")) {
    const style = getComputedStyle(el);
    pen.font = style.font;
    const room = el.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight) - 18;
    const needs = pen.measureText(el.selectedOptions[0]?.text || "").width;
    if (needs > room) faults.push(name(el) + " cuts off its choice: " + Math.round(needs) + " in " + Math.round(room));
  }
  if (!controls) return faults;

  // A link inside a sentence or a line of details is text, as WCAG has it.
  const inText = "p a, .row-meta a, .snippet a, .row-title a, .mail-thread-meta a, h2 a, .legacy-banner a, .prose *, td *";
  for (const el of all("a[href], button, summary, select, textarea, input:not([type=hidden])")) {
    if (el.matches(inText) || el.closest(".q-card, .sr-only")) continue;
    el.scrollIntoView({ block: "center", behavior: "instant" });
    const box = el.getBoundingClientRect(), mid = box.top + box.height / 2;
    const target = el.closest("label") || el;
    const hit = (y) => {
      const at = document.elementFromPoint(Math.min(box.left + box.width / 2, width - 2), y);
      return !!at && (target.contains(at) || at.contains(el) && at.matches("a, button, label"));
    };
    if (box.height < 43.5 && !(hit(mid - 21) && hit(mid + 21))) faults.push(name(el) + " is " + Math.round(box.height) + "px high");
  }
  scrollTo(0, 0);
  return faults;
}

function shows(choice) {
  return Array.from(document.querySelectorAll("main .chip.on, main .tabs-line .on, main .mail-picker.on select")).some((el) => {
    const box = el.getBoundingClientRect(), text = el.selectedOptions ? el.selectedOptions[0].text : el.innerText;
    return text.toLowerCase().startsWith(choice.toLowerCase()) && el.checkVisibility({ visibilityProperty: true }) && box.width > 1 && box.left >= 0 && box.right <= innerWidth;
  });
}

async function check() {
  const [base, token, list] = process.argv.slice(2);
  const pages = JSON.parse(list);
  const shots = process.env.AG_SCREENSHOTS || "";
  const launchOpts = process.env.CHROME_CHANNEL === "bundled"
    ? {}
    : { channel: process.env.CHROME_CHANNEL || "chrome" };
  const browser = await chromium.launch(launchOpts);
  const faults = [];
  const sweep = async (label, options) => {
    const context = await browser.newContext({ colorScheme: "light", ...options });
    const page = await context.newPage();
    page.on("pageerror", (e) => faults.push(label + ": " + e.message));
    await page.goto(base + "/?ag_token=" + token);
    for (const [name, url, choice] of pages) {
      await page.goto(base + url);
      await page.waitForTimeout(150);
      if (shots && !choice) await page.screenshot({ path: path.join(shots, name + "-" + label + ".png"), fullPage: true });
      const asked = { phone: !!options.isMobile, controls: !OWN_CONTROLS.includes(name) };
      for (const fault of await page.evaluate(look, asked)) faults.push(name + " at " + label + ": " + fault);
      if (choice && !(await page.evaluate(shows, choice))) faults.push(name + " at " + label + ": does not show that " + choice + " is on");
    }
    if (options.viewport.width < 900) {
      await page.goto(base + "/");
      await page.locator("#ag_side-open").click();
      await page.waitForTimeout(300);
      if (shots) await page.screenshot({ path: path.join(shots, "menu-" + label + ".png") });
      for (const link of await page.locator("#ag_side :is(a, button):visible").all()) {
        const box = await link.boundingBox();
        if (box.height < 43.5) faults.push("menu: " + (await link.innerText()) + " is " + box.height + "px high");
      }
    }
    await context.close();
  };
  try {
    await Promise.all([
      sweep("390", { viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true }),
      sweep("1024", { viewport: { width: 1024, height: 768 }, hasTouch: true, isMobile: true }),
      sweep("1280", { viewport: { width: 1280, height: 900 } }),
    ]);
    assert.deepEqual(faults, []);
  } finally {
    await browser.close();
  }
}

check().catch((e) => {
  console.error(e);
  process.exit(1);
});
