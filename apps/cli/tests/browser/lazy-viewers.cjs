// Mermaid and the patch viewer load only when their block comes near
// the screen, and then draw it. The page signs in to the ag server first,
// with the person token the test passes.
const { chromium } = require("playwright");
const assert = require("node:assert/strict");

async function check() {
  const [url, token] = process.argv.slice(2);
  const launchOpts = process.env.CHROME_CHANNEL === "bundled"
    ? {}
    : { channel: process.env.CHROME_CHANNEL || "chrome" };
  const browser = await chromium.launch(launchOpts);
  try {
    const page = await browser.newPage({ viewport: { width: 1200, height: 800 } });
    const errors = [];
    page.on("pageerror", e => errors.push(String(e)));
    const loaded = [];
    page.on("request", r => {
      const u = new URL(r.url());
      if (/^\/assets\/(mermaid|pierre)/.test(u.pathname)) loaded.push(u.pathname);
    });
    const target = new URL(url);
    await page.goto(target.origin + "/sign-in?next=" + encodeURIComponent(target.pathname));
    await page.locator("#ag_sign-in-token").fill(token);
    await page.locator("form.sign-in-form button[type=submit]").click();
    await page.waitForURL(url);
    await page.waitForLoadState("networkidle");
    assert.deepEqual(loaded, [], "nothing big loads while both blocks are far below");

    await page.locator("#a3t_doc .mermaid").scrollIntoViewIfNeeded();
    await page.locator("#a3t_doc .mermaid svg").waitFor({ timeout: 15000 });
    assert.ok(loaded.some(p => p.startsWith("/assets/mermaid")), loaded.join(","));
    assert.ok(!loaded.some(p => p.startsWith("/assets/pierre")), "the patch viewer waits");

    await page.locator("[data-pierre-patch]").scrollIntoViewIfNeeded();
    await page.locator("[data-pierre-patch] .patch-view").waitFor({ timeout: 15000 });
    assert.ok(loaded.some(p => p.startsWith("/assets/pierre")), loaded.join(","));
    assert.equal(loaded.filter(p => p.startsWith("/assets/mermaid")).length, 1);
    assert.deepEqual(errors, []);
  } finally {
    await browser.close();
  }
}

check().catch(e => { console.error(e); process.exit(1); });
