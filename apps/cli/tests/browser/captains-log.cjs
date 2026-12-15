const { chromium } = require("playwright");
const assert = require("node:assert/strict");
const path = require("node:path");

// Signs in and looks at a room's captain's log at a desktop and a phone
// width, light and dark: the room's Mail and Log tabs, the pinned rule,
// the agent's rule that waits for a person, the open item, the decisions,
// the folded history, and the form to add an entry, filled from Log this
// on a mail. With AG_SCREENSHOTS set, it saves a picture of each.
async function check() {
  const [base, token, mail] = process.argv.slice(2);
  const shots = process.env.AG_SCREENSHOTS || "";
  const launchOpts = process.env.CHROME_CHANNEL === "bundled"
    ? {}
    : { channel: process.env.CHROME_CHANNEL || "chrome" };
  const browser = await chromium.launch(launchOpts);
  try {
    const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
    const failures = [];
    page.on("pageerror", (e) => failures.push(e.message));
    const shot = async (name) => {
      if (shots) await page.screenshot({ path: path.join(shots, "log-" + name + ".png"), fullPage: true });
    };
    const log = "/p/demo/mail/rooms/sanduq-search/log";

    await page.goto(base + "/sign-in?next=" + log);
    await page.locator("#ag_sign-in-token").fill(token);
    await page.locator("form.sign-in-form").evaluate((f) => f.requestSubmit());
    await page.waitForURL(base + log);

    const look = async (suffix, wide) => {
      await page.goto(base + log);
      for (const part of ["pinned", "rules", "open", "decisions"]) {
        assert.ok(await page.locator("#ag_log-" + part).isVisible(), suffix + ": " + part);
      }
      assert.equal(await page.locator(".log-entry.is-waiting").count(), 1, suffix + ": the waiting rule");
      assert.ok(await page.locator(".log-entry.is-waiting .badge.attn").isVisible(), suffix);
      const side = await page.locator(".log-add").boundingBox();
      const main = await page.locator(".log-main").boundingBox();
      // Wide, the form sits beside the log; narrow, under it.
      assert.equal(side.x > main.x + main.width - 1, wide, suffix + ": form beside the log");
      const overflow = await page.evaluate(() => document.documentElement.scrollWidth - innerWidth);
      assert.ok(overflow <= 0, suffix + ": the page is wider than the screen by " + overflow);
      await page.locator(".log-history > summary").click();
      await shot(suffix);
      // Strike asks why, in place.
      await page.locator(".log-entry.is-waiting .log-ask > summary", { hasText: "Strike" }).click();
      assert.ok(await page.locator(".log-entry.is-waiting .log-ask[open] input[name=note]").isVisible(), suffix);
      await page.locator(".log-entry.is-waiting").screenshot(
        shots ? { path: path.join(shots, "log-strike-" + suffix + ".png") } : {},
      );
    };

    // The room's mail leads to its log, and Log this fills the form.
    await page.goto(base + "/p/demo/mail?room=sanduq-search&m=" + mail);
    assert.ok(await page.locator(".mail-room-tabs a", { hasText: "Log" }).isVisible());
    await page.locator("#m" + mail + " .log-this").click();
    await page.waitForURL(base + log + "?cite=" + mail + "#ag_log-add");
    assert.equal(await page.locator(".log-add input[name=cites]").inputValue(), "#" + mail);
    await page.locator("#ag_log-text").fill("Search stays in one SQLite file per archive");
    const [added] = await Promise.all([
      page.waitForResponse((r) => r.request().method() === "POST"),
      page.locator(".log-add button[type=submit]").click(),
    ]);
    if (added.status() !== 303) {
      throw new Error("adding an entry answered " + added.status() + ": " + (await added.text()).slice(0, 3000));
    }
    await page.waitForURL((u) => !u.href.includes("cite="), { timeout: 10000 }).catch(() => {});
    await page.waitForLoadState("load");
    assert.match(page.url(), new RegExp(log.replace(/\//g, "\\/") + "#L\\d+$"), "landed on " + page.url() + " after " + added.headers()["location"]);
    assert.ok(await page.locator(".log-entry:target", { hasText: "one SQLite file" }).isVisible());

    await look("desktop", true);
    await page.evaluate(() => localStorage.setItem("ag.theme", "dark"));
    await look("desktop-dark", true);
    await page.setViewportSize({ width: 390, height: 844 });
    await look("phone-dark", false);
    await page.evaluate(() => localStorage.removeItem("ag.theme"));
    await look("phone", false);

    // Confirming the rule takes it out of waiting.
    await page.locator(".log-entry.is-waiting form[action$=confirm] button").click();
    await page.waitForURL(/#L\d+$/);
    assert.equal(await page.locator(".log-entry.is-waiting").count(), 0);

    assert.deepEqual(failures, []);
  } finally {
    await browser.close();
  }
}

check().catch((e) => {
  console.error(e);
  process.exit(1);
});
