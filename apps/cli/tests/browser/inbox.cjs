const { chromium } = require("playwright");
const assert = require("node:assert/strict");
const path = require("node:path");

// Opens the Inbox without scripts at a phone width: the menu, the projects,
// the count and the fold work. Then with scripts: the menu is the drawer it
// was, the keys walk what is in sight, and a filter and an opened fold hold
// when a write from outside patches the page. Last, a second person signs in
// in the same tab. With AG_SCREENSHOTS set, it saves pictures.
async function check() {
  const [base, token, other] = process.argv.slice(2);
  const shots = process.env.AG_SCREENSHOTS || "";
  const launchOpts = process.env.CHROME_CHANNEL === "bundled"
    ? {}
    : { channel: process.env.CHROME_CHANNEL || "chrome" };
  const browser = await chromium.launch(launchOpts);
  const failures = [];
  const open = async (options) => {
    const context = await browser.newContext({ colorScheme: "light", ...options });
    const page = await context.newPage();
    page.on("pageerror", (e) => failures.push(e.message));
    await page.goto(base + "/?ag_token=" + token);
    return page;
  };
  const shot = async (page, name) => {
    if (shots) await page.screenshot({ path: path.join(shots, "inbox-" + name + ".png") });
  };
  const inside = (page) => page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth);
  const phone = { width: 390, height: 844 };
  try {
    const plain = await open({ viewport: phone, javaScriptEnabled: false });
    const menu = plain.locator("#ag_side"), opener = plain.locator("#ag_side-open");
    assert.equal(await menu.isVisible(), false);
    assert.equal(await plain.locator("[data-needs-filter]").first().isVisible(), false);
    await shot(plain, "phone-no-scripts");
    await opener.click();
    await menu.locator('a[href="/p/demo"]').waitFor({ state: "visible" });
    await plain.waitForTimeout(300);
    await shot(plain, "phone-no-scripts-menu");
    assert.equal(await menu.locator('[data-count="inbox"]').innerText(), "4");
    assert.equal(await menu.locator("#ag_side-close").isVisible(), false, "a button that needs scripts does not show without them");
    await menu.locator("a.side-close").click();
    await menu.waitFor({ state: "hidden" });
    const old = plain.locator('#needs-still a.row[data-page="/p/demo/docs/old"]');
    assert.equal(await old.isVisible(), false);
    await plain.locator("#needs-still > summary").click();
    assert.equal(await old.isVisible(), true);

    const bare = await open({ viewport: { width: 1280, height: 900 }, javaScriptEnabled: false });
    assert.equal(await bare.locator('#ag_side a[href="/p/demo"]').isVisible(), true);
    assert.equal(await bare.locator('#ag_side [data-count="inbox"]').innerText(), "4");
    assert.equal(await bare.locator('#ag_side a[href="/approvals"] [data-count]').innerText(), "1");
    await shot(bare, "wide-no-scripts");

    const small = await open({ viewport: phone });
    const drawer = () => small.evaluate(() => document.documentElement.hasAttribute("data-side-open"));
    assert.ok(await inside(small), "the page fits a phone");
    await shot(small, "phone");
    await small.locator("#ag_side-open").click();
    assert.equal(await drawer(), true);
    assert.equal(new URL(small.url()).hash, "", "the drawer is no address");
    assert.equal(await small.locator("#ag_side-open").getAttribute("aria-expanded"), "true");
    await small.keyboard.press("Escape");
    assert.equal(await drawer(), false);
    await small.locator("#ag_side-open").focus();
    await small.keyboard.press("Space");
    assert.equal(await drawer(), true);
    await small.locator("#ag_side-close").click();
    assert.equal(await drawer(), false);

    const page = await open({ viewport: { width: 1280, height: 900 } });
    await page.waitForFunction(() => window.agConsole.nav && window.agConsole.nav.counts);
    await shot(page, "wide");
    const count = page.locator('#ag_side [data-count="inbox"]');
    assert.equal(await count.innerText(), "4");
    assert.equal(await page.locator("#ag_side-projects li").count(), 1);
    await page.keyboard.press("\\");
    assert.equal(await page.evaluate(() => document.documentElement.getAttribute("data-side")), "hidden");
    await page.locator("#ag_side").waitFor({ state: "hidden" });
    await page.keyboard.press("\\");
    await page.locator("#ag_side").waitFor({ state: "visible" });

    // The keys stop at the last row in sight and leave out the fold.
    assert.equal(await page.locator("#needs-soon > li").count(), 1);
    assert.equal(await page.locator("#needs-list > li").count(), 2);
    for (let i = 0; i < 4; i++) await page.keyboard.press("j");
    assert.equal(await page.locator("#needs-still .is-cursor").count(), 0, "a folded row takes no cursor");
    assert.equal(await page.locator("#needs-list > li:last-child .is-cursor").count(), 1);

    // A type alone leaves only its rows, and the fold opens once all show again.
    await page.locator('[data-needs-filter="mail"]').click();
    assert.equal(await page.locator("#needs-list > li:visible").count(), 1);
    assert.equal(await page.locator("#needs-soon").isVisible(), false);
    assert.equal(await page.locator("#needs-still").isVisible(), false);
    await page.locator('[data-needs-filter="all"]').click();
    await page.locator("#needs-still > summary").click();
    await page.locator('[data-needs-filter="review"]').click();
    assert.equal(await page.locator("#needs-list > li:visible").count(), 1);
    await shot(page, "wide-filtered");

    await page.evaluate(() => { window.__sameLoad = true; });
    const wrote = await fetch(base + "/api/v1/p/demo/docs/fresh", {
      method: "PUT",
      headers: { Authorization: "Bearer " + token, "Content-Type": "application/json" },
      body: JSON.stringify({ text: "---\ntitle: Fresh plan\ntype: plan\nstatus: awaiting_approval\n---\n\nText.\n", base: "new" }),
    });
    assert.ok(wrote.ok, "the write failed: " + wrote.status);
    await page.waitForSelector('#needs-list a.row[data-page="/p/demo/docs/fresh"]', { timeout: 15000 });
    await page.waitForFunction(() => document.querySelector('#ag_side [data-count="inbox"]').textContent === "5");
    assert.equal(await page.evaluate(() => window.__sameLoad), true, "the page reloaded");
    assert.equal(await page.locator("#needs-list > li:visible").count(), 2, "the filter holds");
    assert.equal(await page.locator('[data-needs-filter="review"]').getAttribute("aria-pressed"), "true");
    assert.equal(await page.locator("#needs-still").evaluate((d) => d.open), true, "the fold stays open");

    // Another person signs in in this tab while the counts are held back:
    // no page shows a count of the person before. The server writes Sam's
    // own count of approvals into every page.
    assert.ok(await page.locator('#ag_side [data-count="mail"]').isVisible(), "Ana has mail");
    await page.route("**/events", () => {});
    await page.route("**/nav", () => {});
    await page.goto(base + "/?ag_token=" + other);
    const counts = page.locator("#ag_side [data-count]:visible");
    assert.deepEqual(await counts.allInnerTexts(), [(await page.locator("#needs").innerText()).match(/\d+/)[0], "1"]);
    await page.goto(base + "/work/tasks");
    assert.deepEqual(await counts.allInnerTexts(), ["1"]);
    assert.equal(await page.evaluate(() => sessionStorage.length), 0, "the tab keeps no counts");
    await page.keyboard.press("/");
    await page.locator("#a3t_find-q").fill("demo");
    await page.locator('#a3t_find-list a.find-cmd[href="/p/demo"]').waitFor();
    assert.deepEqual(failures, []);
  } finally {
    await browser.close();
  }
}

check().catch((e) => {
  console.error(e);
  process.exit(1);
});
