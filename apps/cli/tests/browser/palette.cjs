const { chromium } = require("playwright");
const assert = require("node:assert/strict");

// Signs in, opens the command palette and checks its search: one letter
// sends nothing, fast typing sends one request, a newer search cancels the
// one before, a chip narrows the answer to one kind, and a failed search
// says what happened and what to do.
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
    const sent = [];
    const failed = [];
    page.on("request", (r) => { if (r.url().includes("/search/results")) sent.push(r.url()); });
    page.on("requestfailed", (r) => { if (r.url().includes("/search/results")) failed.push(r.failure() && r.failure().errorText); });

    await page.goto(base + "/sign-in?next=/");
    await page.locator("#ag_sign-in-token").fill(token);
    await page.locator("form.sign-in-form").evaluate((f) => f.requestSubmit());
    await page.waitForURL(base + "/");

    await page.keyboard.press("Control+k");
    await page.waitForSelector("#a3t_find[open]");
    const input = page.locator("#a3t_find-q");
    const list = page.locator("#a3t_find-list");
    const groups = async () => list.locator(".find-group").allInnerTexts();

    // One letter filters the commands and sends no request.
    await input.pressSequentially("z");
    await page.waitForTimeout(600);
    assert.equal(sent.length, 0, "one letter sent " + sent.join(", "));

    // Fast typing sends one request, after the pause.
    await input.pressSequentially("ebra", { delay: 40 });
    await list.locator(".find-group", { hasText: "Mail" }).waitFor();
    await page.waitForTimeout(400);
    assert.equal(sent.length, 1, "fast typing sent " + sent.join(", "));
    assert.match(sent[0], /q=zebra/);
    assert.ok(!sent[0].includes("kind="), sent[0]);
    const all = await groups();
    for (const want of ["Docs", "Mail", "Tasks"]) assert.ok(all.some((g) => g.toLowerCase() === want.toLowerCase()), want + " in " + all);
    assert.equal(await list.locator('a[href^="/p/demo/mail?room=fix"]').count(), 1);
    assert.equal(await list.locator('a[href="/p/demo/tasks/1"]').count(), 1);

    // A chip narrows the answer to mail, at once.
    const mail = page.locator('[data-find-kind="mail"]');
    await mail.click();
    assert.equal(await mail.getAttribute("aria-pressed"), "true");
    assert.equal(await page.locator('[data-find-kind="all"]').getAttribute("aria-pressed"), "false");
    await page.waitForFunction(() => {
      const names = Array.from(document.querySelectorAll("#a3t_find-list .find-group")).map((g) => g.textContent.trim().toLowerCase());
      return names.length === 1 && names[0] === "mail";
    });
    assert.match(sent[sent.length - 1], /kind=mail/);

    // A newer search cancels the request of the one before, and the
    // cancelled one shows nothing.
    await page.route("**/search/results**", async (route) => {
      await new Promise((r) => setTimeout(r, 800));
      await route.continue().catch(() => {});
    });
    const before = sent.length;
    await input.fill("zeb");
    await page.waitForTimeout(350);
    await input.pressSequentially("r");
    await list.locator(".find-group", { hasText: "Mail" }).waitFor({ timeout: 5000 });
    assert.equal(sent.length - before, 2, "expected two requests: " + sent.slice(before).join(", "));
    assert.ok(failed.length >= 1, "the first request was not cancelled");
    assert.equal(await list.locator(".find-none").count(), 0, await list.innerText());
    await page.unrouteAll({ behavior: "ignoreErrors" });

    // A server error says so, and Enter opens the full search page.
    await page.route("**/search/results**", (route) => route.fulfill({ status: 500, body: "boom" }));
    await page.locator('[data-find-kind="all"]').click();
    await list.getByText("The server could not search just now").waitFor();
    const picked = list.locator('[aria-selected="true"] a');
    assert.match(await picked.getAttribute("href"), /^\/search\?q=zebr/);
    await page.unrouteAll({ behavior: "ignoreErrors" });

    // Signed out: a way to sign in again.
    await page.route("**/search/results**", (route) => route.fulfill({ status: 401, body: "sign in" }));
    await page.locator('[data-find-kind="docs"]').click();
    await list.getByText("You are signed out").waitFor();
    assert.match(await list.locator('[aria-selected="true"] a').getAttribute("href"), /^\/sign-in\?next=%2F/);
    await page.unrouteAll({ behavior: "ignoreErrors" });

    // Out of reach: says to check the connection.
    await page.route("**/search/results**", (route) => route.abort("internetdisconnected"));
    await page.locator('[data-find-kind="tasks"]').click();
    await list.getByText("The server cannot be reached").waitFor();
    await page.unrouteAll({ behavior: "ignoreErrors" });

    assert.equal(await list.getByText("Search failed").count(), 0);
    assert.deepEqual(failures, []);
  } finally {
    await browser.close();
  }
}

check().catch((e) => {
  console.error(e);
  process.exit(1);
});
