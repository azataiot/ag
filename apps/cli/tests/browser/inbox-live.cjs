const { chromium } = require("playwright");
const assert = require("node:assert/strict");
const http = require("node:http");

// What the Inbox says when its live line starts late or not at all. The
// page was laid out before something came to wait, and the first event is
// the only one that tells of it. Mode "partial" opens a server that cannot
// read its approvals. Mode "draft" is what a live page does with news while
// a person is in the middle of something, and when its rows do not come.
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
  const call = async (holder, path, body) => {
    const answer = await fetch(base + "/api/v1/p/demo/approvals" + path, {
      method: "POST",
      headers: { Authorization: "Bearer " + holder, "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
    assert.ok(answer.ok, path + ": " + answer.status);
    return answer.json();
  };
  const ask = async (subject) => (await call(agent, "", { kind: "step", subject })).id;
  const deny = (id) => call(token, "/" + id + "/deny", {});
  // The first word of the server comes on `line`, after something came to
  // wait with `subject`.
  const late = async (line, subject, page) => {
    page = page || await open();
    let go;
    const held = new Promise((done) => { go = done; });
    await page.route("**" + line, async (route) => { await held; await route.continue(); });
    await enter(page, "/");
    assert.equal(await page.locator("main .split-row", { hasText: subject }).count(), 0);
    await page.evaluate(() => { window.__sameLoad = true; });
    await ask(subject);
    go();
    await page.locator("main .split-row", { hasText: subject }).waitFor({ timeout: 10000 });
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
    assert.equal(await page.locator('#ag_side [data-count="approvals"]').innerText(), "!");
    await page.close();
  };
  const stream = async () => {
    const page = await open();
    await enter(page, "/");
    assert.match(await page.locator("main").innerText(), /Nothing waits for you/);
    await page.close();
    await late("/events", "deploy the site");
  };
  // The sidebar's count of approvals follows each write on a page that is
  // not a list of them, and no zero shows.
  const counted = async () => {
    const page = await open();
    await enter(page, "/settings");
    const count = page.locator('#ag_side [data-count="approvals"]');
    await page.waitForFunction(() => window.agConsole.nav.counts);
    const before = await count.isVisible() ? Number(await count.innerText()) : 0;
    const id = await ask("ship the docs");
    const reads = (n) => page.waitForFunction((n) => {
      const el = document.querySelector('#ag_side [data-count="approvals"]');
      return el.hidden ? n === 0 : el.textContent === String(n);
    }, n, { timeout: 10000 });
    await reads(before + 1);
    await deny(id);
    await reads(before);
    await page.close();
  };
  const waits = (id) => ".split-list li#a" + id;
  // Opens Approvals, or its rules, with one question that waits. With `held`, the first
  // word of the server waits for the function that comes back.
  const approvals = async (held, path = "/approvals") => {
    const first = await ask("first question");
    const page = await open();
    await enter(page, "/approvals");
    let go = () => {};
    if (held) {
      const wait = new Promise((done) => { go = done; });
      await page.route("**/events", async (route) => { await wait; await route.continue(); });
    }
    await page.goto(base + path);
    if (!held) await page.waitForFunction(() => window.agConsole.nav.counts);
    await page.evaluate(() => { window.__sameLoad = true; });
    return { page, first, go };
  };
  const news = (page) => page.locator("#ag_fresh").waitFor({ state: "visible", timeout: 10000 });
  // What the person put in a form stays while news comes, with no focus in
  // it, and the news comes by itself once the form is as it was. The rules
  // are such a page, and its news is the count of what waits.
  const draft = (held, fill, holds, clear) => async () => {
    const { page, first, go } = await approvals(held, "/approvals/rules");
    const row = page.locator("#rules-demo"), tab = page.locator(".tabs-line .tab-n");
    await row.locator("summary").click();
    await fill(row, page);
    await page.evaluate(() => document.activeElement.blur());
    const second = await ask("second question");
    go();
    await news(page);
    await page.waitForTimeout(1500);
    assert.equal(await holds(row, page), true, "the draft is gone");
    assert.equal(await tab.innerText(), "1");
    await clear(row, page);
    await page.evaluate(() => document.activeElement.blur());
    await tab.filter({ hasText: "2" }).waitFor({ timeout: 10000 });
    assert.equal(await page.locator("#ag_fresh").isVisible(), false);
    assert.equal(await page.evaluate(() => window.__sameLoad), true, "the page reloaded");
    await page.close();
    await deny(first);
    await deny(second);
  };
  const note = [
    (row) => row.locator("[name=commands]").fill("Only after lunch"),
    async (row) => await row.locator("[name=commands]").inputValue() === "Only after lunch",
    (row) => row.locator("[name=commands]").fill(""),
  ];
  const box = (page) => page.locator("#rules-demo [name=green_merges]");
  const checked = [
    (row, page) => box(page).check(),
    (row, page) => box(page).isChecked(),
    (row, page) => box(page).uncheck(),
  ];
  // No live page has a list to choose from in a form now, so one is put in.
  const choice = [
    (row) => row.locator("form").evaluate((form) => {
      form.insertAdjacentHTML("beforeend", "<select name=way><option>one<option>two</select>");
      form.way.value = "two";
    }),
    (row) => row.locator("form").evaluate((form) => !!form.way && form.way.value === "two"),
    (row) => row.locator("form").evaluate((form) => { form.way.value = "one"; }),
  ];
  // The rows come back while the palette is open: they wait for its close.
  const palette = async () => {
    const { page, first } = await approvals(false);
    let go, seen;
    const held = new Promise((done) => { go = done; });
    const fetched = new Promise((done) => { seen = done; });
    await page.route(base + "/approvals/" + first, async (route) => {
      seen();
      await held;
      await route.continue();
    });
    const second = await ask("second question");
    await fetched;
    await page.keyboard.press("/");
    await page.locator("#a3t_find[open]").waitFor();
    const answered = page.waitForResponse(base + "/approvals/" + first);
    go();
    await answered;
    await news(page);
    assert.equal(await page.locator(waits(second)).count(), 0);
    await page.keyboard.press("Escape");
    await page.locator(waits(second)).waitFor({ timeout: 10000 });
    await page.close();
    await deny(first);
    await deny(second);
  };
  // One question goes and another comes, so only the rows differ. Rows with
  // no key of their own, as `bare` makes them, come as a whole list.
  const swap = (bare) => async () => {
    const other = await ask("other question");
    const { page, first, go } = await approvals(true);
    if (bare) await page.locator('[aria-labelledby="open"] .list > li').evaluateAll((all) => all.forEach((li) => {
      li.removeAttribute("id");
      li.firstElementChild.removeAttribute("data-ui-item");
    }));
    await deny(other);
    const second = await ask("second question");
    go();
    await page.locator(waits(second)).waitFor({ timeout: 10000 });
    const ids = await page.locator('[aria-labelledby="open"] .list > li').evaluateAll((all) => all.map((li) => li.id));
    assert.deepEqual(ids.sort(), ["a" + first, "a" + second].sort());
    await page.close();
    await deny(first);
    await deny(second);
  };
  // Older rows come under the ones that are there, with no new page.
  const older = async () => {
    const page = await open();
    await enter(page, "/search");
    await page.evaluate(() => { window.__sameLoad = true; });
    const rows = page.locator("#docs-list > li a.row");
    assert.equal(await rows.count(), 100);
    await page.locator('a[data-older="docs-list"]').click();
    await page.waitForURL(/through=/, { timeout: 10000 });
    assert.equal(await page.evaluate(() => window.__sameLoad), true, "the page loaded again");
    const names = await rows.evaluateAll((all) => all.map((a) => a.getAttribute("href")));
    assert.equal(names.length, 130);
    assert.equal(new Set(names).size, 130);
    await page.close();
  };
  // A proxy that holds the first refresh of the Inbox, before its headers
  // or in the middle of its body. The live line and the rest pass.
  const stalling = async (inBody) => {
    const seen = { refreshes: 0, release: () => {} };
    const server = http.createServer((req, res) => {
      const refresh = /^\/(\?on=|$)/.test(req.url) && req.headers["sec-fetch-dest"] === "empty";
      const held = refresh && ++seen.refreshes === 1;
      const up = http.request(base + req.url, { method: req.method, headers: { ...req.headers, host: new URL(base).host } }, (from) => {
        if (!held) {
          res.writeHead(from.statusCode, from.headers);
          from.pipe(res);
          return;
        }
        const parts = [];
        from.on("data", (part) => parts.push(part));
        from.on("end", () => {
          const body = Buffer.concat(parts), half = inBody ? body.length >> 1 : 0;
          const head = () => res.writeHead(from.statusCode, from.headers);
          if (inBody) { head(); res.write(body.subarray(0, half)); }
          seen.release = () => { if (!inBody) head(); res.end(body.subarray(half)); };
        });
      });
      up.on("error", () => res.destroy());
      res.on("error", () => {});
      res.on("close", () => up.destroy());
      req.pipe(up);
    });
    await new Promise((done) => server.listen(0, "127.0.0.1", done));
    seen.base = "http://127.0.0.1:" + server.address().port;
    seen.close = () => { server.closeAllConnections(); server.close(); };
    return seen;
  };
  const stalled = (inBody) => async () => {
    const proxy = await stalling(inBody);
    try {
      const page = await open();
      await page.goto(proxy.base + "/?ag_token=" + token);
      await page.goto(proxy.base + "/");
      await page.waitForFunction(() => window.agConsole.nav.counts);
      await page.evaluate(() => { window.__sameLoad = true; });
      const id = await ask("deploy the site");
      const lost = page.locator("#ag_lost"), row = page.locator("main .split-row", { hasText: "deploy the site" });
      await lost.waitFor({ state: "visible", timeout: 20000 });
      assert.equal(proxy.refreshes, 1);
      assert.equal(await row.count(), 0);
      // The next word of the live line, with no write, brings the rows.
      await row.waitFor({ timeout: 20000 });
      assert.equal(await lost.isVisible(), false);
      proxy.release();
      // The line speaks each 15 seconds.
      await page.waitForTimeout(17000);
      assert.equal(await row.count(), 1);
      assert.equal(proxy.refreshes, 2);
      assert.equal(await page.evaluate(() => window.__sameLoad), true, "the page reloaded");
      await page.close();
      await deny(id);
    } finally {
      proxy.close();
    }
  };
  const parts = {
    late: { calm, fragment, silent, stream, asking, counted },
    partial: { partial },
    draft: {
      "late note": draft(true, ...note),
      "live note": draft(false, ...note),
      "live check": draft(false, ...checked),
      "live choice": draft(false, ...choice),
      palette,
      swap: swap(false),
      "swap bare": swap(true),
      older,
      "stalled head": stalled(false),
      "stalled body": stalled(true),
    },
  }[mode];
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
