const { chromium } = require("playwright");
const assert = require("node:assert/strict");

// What the Inbox says when its live line starts late or not at all. The
// page was laid out before something came to wait, and the first event is
// the only one that tells of it. Mode "partial" opens a server that cannot
// read its approvals.
async function check() {
  const [base, token, agent, mode] = process.argv.slice(2);
  const launchOpts = process.env.CHROME_CHANNEL === "bundled"
    ? {}
    : { channel: process.env.CHROME_CHANNEL || "chrome" };
  const browser = await chromium.launch(launchOpts);
  const failures = [];
  const open = async () => {
    const context = await browser.newContext({ viewport: { width: 1280, height: 900 } });
    const page = await context.newPage();
    page.on("pageerror", (e) => failures.push(e.message));
    await page.goto(base + "/sign-in");
    return page;
  };
  const enter = (page, path) => page.goto(base + path + (path.includes("?") ? "&" : "?") + "ag_token=" + token);
  // The first word of the server comes on `line`, after something came to
  // wait with `subject`.
  const late = async (line, subject, page) => {
    page = page || await open();
    let go;
    const held = new Promise((done) => { go = done; });
    await page.route("**" + line, async (route) => { await held; await route.continue(); });
    await enter(page, "/");
    assert.equal(await page.locator("main .need", { hasText: subject }).count(), 0);
    await page.evaluate(() => { window.__sameLoad = true; });
    const asked = await fetch(base + "/api/v1/p/demo/approvals", {
      method: "POST",
      headers: { Authorization: "Bearer " + agent, "Content-Type": "application/json" },
      body: JSON.stringify({ kind: "step", subject }),
    });
    assert.ok(asked.ok, "the question failed: " + asked.status);
    go();
    await page.locator("main .need", { hasText: subject }).waitFor({ timeout: 10000 });
    assert.doesNotMatch(await page.locator("main").innerText(), /Nothing waits for you/);
    assert.equal(await page.evaluate(() => window.__sameLoad), true, "the page reloaded");
    await page.close();
  };
  // A browser that has no stream asks instead.
  const asking = async () => {
    const page = await open();
    await page.context().addInitScript(() => { delete window.EventSource; });
    await late("/nav", "publish the notes", page);
  };
  // A line that opens and never says a word is a lost one.
  const silent = async () => {
    const page = await open();
    await page.clock.install();
    await page.route("**/events", () => {});
    await enter(page, "/");
    assert.equal(await page.locator("#ag_lost").isVisible(), false);
    await page.clock.runFor(60000);
    await page.locator("#ag_lost").waitFor({ state: "visible", timeout: 5000 });
    await page.close();
  };
  // A page that nothing moved under does not fetch itself.
  const calm = async () => {
    const page = await open();
    await enter(page, "/");
    let again = 0;
    page.on("request", (r) => { if (r.resourceType() === "fetch" && new URL(r.url()).pathname === "/") again++; });
    await page.goto(base + "/");
    await page.waitForFunction(() => window.agConsole.nav.counts);
    await page.waitForTimeout(500);
    assert.equal(again, 0, "a fresh page fetched itself again");
    await page.close();
  };
  const fragment = async () => {
    const page = await open();
    await enter(page, "/");
    for (const [from, id] of [["/tags", "recent"], ["/", "yours"]]) {
      await page.goto(base + from);
      await page.goto(base + "/#" + id);
      await page.waitForURL("**/search#" + id, { timeout: 5000 });
    }
    await page.close();
  };
  const partial = async () => {
    const page = await open();
    await enter(page, "/");
    const count = page.locator('#ag_side-projects a[href="/p/demo"] .side-count');
    await count.waitFor({ state: "visible", timeout: 10000 });
    assert.equal(await count.innerText(), "!");
    await page.close();
  };
  const stream = async () => {
    const page = await open();
    await enter(page, "/");
    assert.match(await page.locator("main").innerText(), /Nothing waits for you/);
    await page.close();
    await late("/events", "deploy the site");
  };
  const parts = mode === "partial" ? { partial } : { calm, fragment, silent, stream, asking };
  try {
    // One after the other: a write of one part would move another's page.
    for (const [name, part] of Object.entries(parts)) {
      await part().catch((e) => failures.push(name + ": " + e.message));
    }
    assert.deepEqual(failures, []);
  } finally {
    await browser.close();
  }
}

check().catch((e) => {
  console.error(e);
  process.exit(1);
});
