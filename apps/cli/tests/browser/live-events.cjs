const { chromium } = require("playwright");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

// Signs in, opens the docs page, writes a doc through the API from outside the
// page, and sees the page take the new row from its event stream without
// a reload, saying so to a screen reader.
async function check() {
  const [base, token, data] = process.argv.slice(2);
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

    // A project that comes while the page is open gets the mark that the
    // server gives it on the next page, and so do the ones around it.
    const marks = (of = page) => of.locator("#ag_side-projects a").evaluateAll((all) => all.map((a) => {
      const mark = a.firstElementChild;
      return [a.getAttribute("href"), mark.className, mark.textContent, mark.getAttribute("aria-hidden")];
    }));
    for (const name of ["zinc", "9-lives"]) {
      fs.mkdirSync(path.join(data, "projects", name, "docs"), { recursive: true });
      const made = await fetch(base + "/api/v1/p/" + name + "/docs/first", {
        method: "PUT",
        headers: { Authorization: "Bearer " + token, "Content-Type": "application/json" },
        body: JSON.stringify({ text: "# First\n", base: "new" }),
      });
      assert.ok(made.ok, name + ": " + made.status);
      await page.waitForSelector('#ag_side-projects a[href="/p/' + name + '"]', { timeout: 15000 });
    }
    assert.equal(await page.evaluate(() => window.__sameLoad), true, "the page reloaded");
    const drawn = await marks();
    assert.equal(drawn.length, 3);
    await page.reload();
    assert.deepEqual(drawn, await marks());

    // An answer without marks leaves the marks that the page has, and the
    // counts still come.
    const known = await marks();
    const context = await browser.newContext({ storageState: await page.context().storageState() });
    const bare = await context.newPage();
    bare.on("pageerror", (e) => failures.push(e.message));
    await bare.addInitScript(() => { delete window.EventSource; });
    await bare.route("**/nav", async (route) => {
      const answer = await route.fetch(), nav = await answer.json();
      delete nav.marks;
      nav.projects.push("other");
      nav.counts.mail = 7;
      await route.fulfill({ json: nav });
    });
    await bare.goto(base + "/search");
    await bare.waitForSelector('#ag_side-projects a[href="/p/other"]', { timeout: 15000 });
    const kept = await marks(bare);
    assert.deepEqual(kept.slice(0, 3), known);
    assert.deepEqual(kept.slice(3), [["/p/other", "side-dot", "", "true"]]);
    assert.equal(await bare.locator('[data-count="mail"]').innerText(), "7");
    await context.close();

    // The icon of the page you are on has the accent color, and no other.
    const accent = await page.locator("#ag_side .side-link:has(> svg)").evaluateAll((all) => {
      const probe = document.body.appendChild(document.createElement("i"));
      probe.style.color = "var(--accent)";
      const color = getComputedStyle(probe).color;
      return all.filter((a) => getComputedStyle(a.querySelector("svg")).color === color).map((a) => a.getAttribute("href"));
    });
    assert.deepEqual(accent, ["/search"]);
    assert.deepEqual(failures, []);
  } finally {
    await browser.close();
  }
}

check().catch((e) => {
  console.error(e);
  process.exit(1);
});
