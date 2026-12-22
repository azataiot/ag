const { chromium } = require("playwright");
const assert = require("node:assert/strict");

// Signs in, opens the docs page, writes a doc through the API from outside the
// page, and sees the page take the new row from its event stream without
// a reload, saying so to a screen reader.
async function check() {
  const [base, token] = process.argv.slice(2);
  const launchOpts = process.env.CHROME_CHANNEL === "bundled"
    ? {}
    : { channel: process.env.CHROME_CHANNEL || "chrome" };
  const browser = await chromium.launch(launchOpts);
  try {
    const page = await browser.newPage();
    const failures = [];
    page.on("pageerror", (e) => failures.push(e.message));

    await page.goto(base + "/sign-in?next=/search");
    await page.locator("#ag_sign-in-token").fill(token);
    await page.locator("form.sign-in-form").evaluate((f) => f.requestSubmit());
    await page.waitForURL(base + "/search");
    await page.waitForSelector("main[data-live]");
    // The sidebar comes from the stream.
    await page.waitForFunction(() => window.agConsole && window.agConsole.nav && window.agConsole.nav.counts);
    await page.evaluate(() => { window.__sameLoad = true; });

    const wrote = await fetch(base + "/api/v1/p/demo/docs/roadmap", {
      method: "PUT",
      headers: { Authorization: "Bearer " + token, "Content-Type": "application/json" },
      body: JSON.stringify({ text: "---\ntitle: Roadmap\nstatus: draft\n---\n\nNext quarter.\n", base: "new" }),
    });
    assert.ok(wrote.ok, "the write failed: " + wrote.status);

    await page.waitForSelector('main a.row[href="/p/demo/docs/roadmap"]', { timeout: 15000 });
    assert.equal(await page.evaluate(() => window.__sameLoad), true, "the page reloaded");
    assert.match(await page.locator("#ag_said").innerText(), /updated/);
    assert.equal(await page.locator("#ag_fresh").isHidden(), true);
    assert.deepEqual(failures, []);
  } finally {
    await browser.close();
  }
}

check().catch((e) => {
  console.error(e);
  process.exit(1);
});
