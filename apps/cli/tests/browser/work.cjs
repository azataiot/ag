const { chromium } = require("playwright");
const assert = require("node:assert/strict");

// Overview while its sessions change: a project that the person folded stays
// folded, one they opened again stays open, and a session that gets blocked
// goes from its folded project to the top. A runner that stops brings the
// red line, though it writes nothing.
async function check() {
  const [base, token, agent] = process.argv.slice(2);
  const launchOpts = process.env.CHROME_CHANNEL === "bundled"
    ? {}
    : { channel: process.env.CHROME_CHANNEL || "chrome" };
  const browser = await chromium.launch(launchOpts);
  const failures = [];
  const says = async (state) => {
    const answer = await fetch(base + "/api/v1/agents/state", {
      method: "POST",
      headers: { Authorization: "Bearer " + agent, "Content-Type": "application/json" },
      body: JSON.stringify({ state }),
    });
    assert.ok(answer.ok, state + ": " + answer.status);
  };
  try {
    const page = await browser.newPage({ viewport: { width: 1280, height: 900 } });
    page.on("pageerror", (e) => failures.push(e.message));
    await page.goto(base + "/work?ag_token=" + token);
    await page.waitForFunction(() => window.agConsole.nav.counts);
    await page.evaluate(() => { window.__sameLoad = true; });
    const open = (project) => page.evaluate((p) => document.getElementById("project-" + p).open, project);
    const blocked = page.locator(".work-blocked .work-row", { hasText: "@builder" });
    const inAlpha = page.locator("#project-alpha .work-row", { hasText: "@builder" });
    const fold = (project) => page.locator("#project-" + project + " > summary").click();

    assert.equal(await open("alpha"), true);
    await fold("alpha");
    assert.equal(await inAlpha.isVisible(), false);

    await says("blocked");
    await blocked.waitFor({ state: "visible", timeout: 10000 });
    assert.equal(await inAlpha.count(), 0);
    assert.equal(await open("alpha"), false, "the update opened a folded project");
    assert.equal(await open("beta"), true, "the update folded a project");
    assert.match(await page.locator("#project-alpha > summary").innerText(), /2 sessions, 1 blocked/);

    await fold("alpha");
    await says("working");
    await blocked.waitFor({ state: "detached", timeout: 10000 });
    await inAlpha.waitFor({ state: "visible", timeout: 10000 });
    assert.equal(await open("alpha"), true, "the update folded an opened project");

    // The runner goes silent while the page is open. Nothing writes then, so
    // only the time brings the line.
    assert.equal(await page.locator(".alert").count(), 0);
    await page.locator(".alert", { hasText: "1 run is queued and no runner is online" }).waitFor({ timeout: 40000 });

    assert.equal(await page.evaluate(() => window.__sameLoad), true, "the page reloaded");
    assert.deepEqual(failures, []);
  } finally {
    await browser.close();
  }
}

check().catch((e) => {
  console.error(e);
  process.exit(1);
});
