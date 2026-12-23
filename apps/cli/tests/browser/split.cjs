const { chromium } = require("playwright");
const assert = require("node:assert/strict");

// Approvals and the Inbox as a list beside the question that is open: the keys, the mouse,
// a reload, a phone, no scripts, and what comes from outside while a person
// types. `lapsing` is a question that expires soon after the start.
async function check() {
  const [base, token, agent, lapsing] = process.argv.slice(2);
  const launchOpts = process.env.CHROME_CHANNEL === "bundled"
    ? {}
    : { channel: process.env.CHROME_CHANNEL || "chrome" };
  const browser = await chromium.launch(launchOpts);
  const failures = [];
  const WIDE = { width: 1280, height: 900 }, PHONE = { width: 390, height: 844 };
  const open = async (path, viewport = WIDE, options = {}) => {
    const context = await browser.newContext({ viewport, ...options });
    const page = await context.newPage();
    page.setDefaultTimeout(8000);
    page.on("pageerror", (e) => failures.push(e.message));
    await page.goto(base + "/settings?ag_token=" + token);
    await page.goto(base + path);
    if (options.javaScriptEnabled !== false) {
      await page.waitForFunction(() => window.agConsole.split && window.agConsole.nav.counts);
      await page.evaluate(() => { window.__sameLoad = true; });
    }
    return page;
  };
  const call = async (holder, path, body) => {
    const answer = await fetch(base + "/api/v1/p/demo/approvals" + path, {
      method: body ? "POST" : "GET",
      headers: { Authorization: "Bearer " + holder, "Content-Type": "application/json" },
      body: body && JSON.stringify(body),
    });
    assert.ok(answer.ok, path + ": " + answer.status);
    return answer.json();
  };
  const ask = async (subject, more = {}) => (await call(agent, "", { kind: "step", subject, ...more })).id;
  const stateOf = async (id) => (await call(token, "/" + id)).state;
  // Questions made in this order wait in this order.
  let ttl = 600;
  const three = async (name) => {
    const ids = [];
    for (const n of ["one", "two", "three"]) ids.push(await ask(name + " " + n, { ttl: ttl += 60 }));
    return ids;
  };
  const clear = async () => {
    for (const a of await call(token, "")) if (a.state === "pending") await call(token, "/" + a.id + "/deny", {});
  };
  const at = (page, id) => page.waitForURL(base + "/approvals/" + id, { timeout: 5000 });
  const shows = (page, id) => page.locator(`[data-pane] [data-item="a${id}"]`).waitFor({ timeout: 5000 });
  const reads = async (page, id) => { await at(page, id); await shows(page, id); };
  const ready = (page) => page.waitForFunction(() => {
    const part = document.querySelector('[data-part="answer"]');
    return part && !part.closest("[inert]");
  }, null, { timeout: 5000 });
  const focused = (page) => page.evaluate(() => document.activeElement.id || document.activeElement.tagName);
  const note = (page) => page.locator("[data-decide] [name=note]");
  const button = (page, name) => page.locator("[data-decide]").getByRole("button", { name });
  const same = async (page) => assert.equal(await page.evaluate(() => window.__sameLoad), true, "the page loaded again");

  const parts = {
    // It runs first: its time is short.
    "a question lapses under a note": async () => {
      const page = await open("/approvals/" + lapsing);
      await note(page).fill("Only after lunch");
      await page.locator('[data-pane] [data-item][data-state="expired"]').waitFor({ timeout: 30000 });
      assert.equal(await note(page).inputValue(), "Only after lunch");
      assert.equal(await button(page, "Approve").isDisabled(), true);
      assert.match(await page.locator(".request-head").innerText(), /expired/);
      assert.match(await page.locator(".request-answer").innerText(), /in time/);
      await same(page);
      await page.close();
    },
    "another answer comes under a note": async () => {
      const [first, second] = await three("foreign");
      const page = await open("/approvals/" + first);
      await note(page).fill("Wait for me");
      await call(token, "/" + first + "/approve", { note: "Go on" });
      await page.locator('[data-pane] [data-item][data-state="approved"]').waitFor({ timeout: 10000 });
      assert.equal(await note(page).inputValue(), "Wait for me");
      assert.equal(await button(page, "Deny").isDisabled(), true);
      assert.match(await page.locator(".request-answer").innerText(), /approved by Ana: Go on/);
      assert.equal(await focused(page), "ag_note-" + first, "the focus stays in the note");
      assert.equal(new URL(page.url()).pathname, "/approvals/" + first);
      await page.locator("#a" + second + " .row").click();
      await reads(page, second);
      await page.close();
    },
    "an answer on an old page does not count": async () => {
      const [first] = await three("stale");
      const page = await open("/approvals/" + first);
      await page.route("**/events", () => {});
      await page.reload();
      await note(page).fill("Too late");
      await call(token, "/" + first + "/deny", {});
      await button(page, "Approve").click();
      await page.locator('[data-pane] [role="alert"]').waitFor({ timeout: 5000 });
      assert.equal(await stateOf(first), "denied");
      assert.match(await page.locator(".request-head").innerText(), /denied/);
      assert.equal(new URL(page.url()).pathname, "/approvals/" + first);
      await page.close();
    },
    "the keys": async () => {
      const [first, second, third] = await three("keys");
      const page = await open("/approvals");
      await reads(page, first);
      await page.keyboard.press("j");
      await reads(page, second);
      await page.keyboard.press("j");
      await reads(page, third);
      await page.keyboard.press("k");
      await reads(page, second);
      assert.equal(await page.locator('[aria-current="true"]').count(), 1);
      await page.reload();
      await shows(page, second);
      await page.keyboard.press("j");
      await reads(page, third);
      await page.keyboard.press("k");
      await reads(page, second);
      await page.keyboard.press("Enter");
      await page.waitForFunction(() => document.activeElement.id === "ag_request");
      await page.keyboard.press("d");
      assert.equal(await focused(page), "ag_note-" + second);
      await page.keyboard.type("Not now");
      await page.keyboard.press("Enter");
      await reads(page, third);
      assert.equal(await stateOf(second), "denied");
      assert.equal(await focused(page), "ag_request", "never on Approve");
      assert.match(await page.locator(".split-said").innerText(), new RegExp("#" + second + " is denied"));
      await ready(page);
      await page.keyboard.press("a");
      await page.keyboard.press("Enter");
      await reads(page, first);
      assert.equal(await stateOf(third), "approved");
      await ready(page);
      await page.keyboard.press("a");
      await page.keyboard.press("Enter");
      await page.locator(".split-said", { hasText: "#" + first + " is approved" }).waitFor({ timeout: 5000 });
      await page.close();
    },
    "two fast answers by the keys": async () => {
      const [first, second] = await three("fast");
      const page = await open("/approvals/" + first);
      await page.keyboard.press("a");
      await page.keyboard.press("Enter");
      await page.keyboard.press("Enter");
      await page.keyboard.press("a");
      await page.keyboard.press("Enter");
      await reads(page, second);
      await page.keyboard.press("a");
      await page.keyboard.press("Enter");
      await page.waitForTimeout(300);
      assert.equal(await stateOf(first), "approved");
      assert.equal(await stateOf(second), "pending", "the keys of the last answer reached the next one");
      await ready(page);
      assert.equal(await note(page).inputValue(), "");
      await page.close();
    },
    "two fast answers by the mouse": async () => {
      const [first, second] = await three("mouse");
      const page = await open("/approvals/" + first);
      await button(page, "Approve").dblclick();
      await reads(page, second);
      const box = await button(page, "Approve").boundingBox();
      const spot = [box.x + box.width / 2, box.y + box.height / 2];
      await page.mouse.click(...spot);
      await page.waitForTimeout(100);
      await page.mouse.click(...spot, { clickCount: 2 });
      await page.waitForTimeout(300);
      assert.equal(await stateOf(second), "pending", "a click for the last answer reached the next one");
      await ready(page);
      await button(page, "Deny").click();
      await page.waitForURL((url) => !url.pathname.endsWith("/" + second));
      assert.equal(await stateOf(second), "denied");
      await same(page);
      await page.close();
    },
    "a slow server": async () => {
      const [first, second] = await three("slow");
      const page = await open("/approvals/" + first);
      let go;
      const held = new Promise((done) => { go = done; });
      await page.route("**/approvals/" + second, async (route) => { await held; await route.continue(); });
      await page.keyboard.press("j");
      await page.keyboard.press("a");
      await page.keyboard.press("Enter");
      await page.waitForTimeout(200);
      assert.equal(await stateOf(first), "pending", "an answer went to a question on its way out");
      go();
      await reads(page, second);
      assert.equal(await stateOf(second), "pending");
      await page.close();
    },
    "a draft": async () => {
      const [first, second] = await three("draft");
      const page = await open("/approvals/" + first);
      await note(page).fill("Kept");
      await page.locator("#a" + second + " .row").click();
      await reads(page, second);
      assert.equal(await note(page).inputValue(), "");
      // News comes beside a note that is being written.
      await page.locator("#a" + first + " .row").click();
      await reads(page, first);
      assert.equal(await note(page).inputValue(), "Kept");
      await note(page).fill("");
      await page.locator("#ag_request").focus();
      await page.evaluate(() => { window.__answer = document.querySelector('[data-part="answer"]'); });
      const other = await ask("draft first news", { ttl: ttl += 60 });
      await page.locator("#a" + other).waitFor({ timeout: 10000 });
      assert.ok(await page.evaluate(() => window.__answer.isConnected), "news replaced an answer that did not change");
      await note(page).fill("Kept");
      const fresh = await ask("draft news", { ttl: ttl += 60 });
      await page.locator("#a" + fresh).waitFor({ timeout: 10000 });
      assert.equal(await note(page).inputValue(), "Kept");
      assert.equal(await focused(page), "ag_note-" + first);
      await same(page);
      await page.close();
    },
    "a server that does not answer": async () => {
      const [first] = await three("cut");
      const page = await open("/approvals/" + first);
      await page.route("**/approve", (route) => route.abort());
      await note(page).fill("Hold this");
      await button(page, "Approve").click();
      await page.locator('[data-pane] [role="alert"]').waitFor({ timeout: 5000 });
      assert.equal(await note(page).inputValue(), "Hold this");
      assert.equal(await stateOf(first), "pending");
      await page.close();
    },
    "a low window and a long question": async () => {
      const id = await ask(Array.from({ length: 16 }, (_, i) => "copy build/part-" + i + " to the folder of the release " + "x".repeat(60)).join("\n"), { details: "Because. ".repeat(300), ttl: 120 });
      for (const size of [{ width: 1280, height: 620 }, { width: 1440, height: 700 }, PHONE]) {
        const page = await open("/approvals/" + id, size);
        for (const name of ["Approve", "Deny"]) {
          const box = await button(page, name).boundingBox();
          assert.ok(box.y >= 0 && box.y + box.height <= size.height, `${name} is out of view at ${size.width}: ${box.y}`);
        }
        const cut = await page.locator(".ask").evaluate((el) => el.scrollWidth > el.clientWidth || el.scrollHeight > el.clientHeight + 1);
        assert.equal(cut, false, "the command is cut");
        const more = page.locator("[data-more]");
        await page.evaluate(() => document.fonts.ready.then(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)))));
        const under = /^(\d+) more lines? below$/.exec(await more.innerText());
        assert.ok(under && under[1] <= 16, "at " + size.width + " it counts the lines of the text: " + await more.innerText());
        const hidden = await page.evaluate(() => {
          const code = document.querySelector(".ask code").firstChild, range = document.createRange();
          const edge = Math.min(...[[".request-body", "bottom"], [".request-answer", "top"]].map(([el, side]) => document.querySelector(el).getBoundingClientRect()[side]));
          let at = 0, count = 0;
          for (const line of code.data.split("\n")) {
            range.setStart(code, at);
            range.setEnd(code, at + line.length);
            if (range.getBoundingClientRect().bottom > edge + 1) count++;
            at += line.length + 1;
          }
          return count;
        });
        assert.equal(Number(under[1]), hidden, "a line that is cut counts as below");
        const [strip, text] = [await more.boundingBox(), await page.locator(".request-body").boundingBox()];
        if (size.width > 390) assert.ok(strip.y >= text.y + text.height - 1, "it covers the command");
        for (let i = 0; i < 20 && await more.isVisible(); i++) {
          await more.click();
          await page.waitForTimeout(500);
        }
        assert.equal(await more.isVisible(), false, "it stays at the end of the text");
        assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), "the page is too wide");
        await page.close();
      }
    },
    "a phone": async () => {
      const [first, second] = await three("phone");
      const page = await open("/approvals", PHONE);
      const list = page.locator(".split-list"), pane = page.locator("[data-pane]");
      assert.deepEqual([await list.isVisible(), await pane.isVisible()], [true, false]);
      assert.equal(new URL(page.url()).pathname, "/approvals");
      await page.locator("#a" + first + " .row").click();
      await reads(page, first);
      assert.deepEqual([await list.isVisible(), await pane.isVisible()], [false, true]);
      await page.locator("[data-back]").click();
      await page.waitForURL(base + "/approvals");
      await list.waitFor({ state: "visible" });
      await page.locator("#a" + first + " .row").click();
      await reads(page, first);
      await button(page, "Approve").click();
      await reads(page, second);
      assert.equal(await stateOf(first), "approved");
      await page.goBack();
      await page.waitForURL(base + "/approvals");
      await list.waitFor({ state: "visible" });
      await same(page);
      await page.close();
    },
    "the Inbox": async () => {
      const [first, second, third] = await three("inbox");
      const on = async (page, key) => {
        await page.waitForURL((url) => url.pathname === "/" && url.searchParams.get("on") === key, { timeout: 5000 });
        await page.locator(`[data-pane] [data-item="${key}"]`).waitFor({ timeout: 5000 });
      };
      const page = await open("/");
      await on(page, "a" + first);
      await page.keyboard.press("j");
      await on(page, "a" + second);
      await page.reload();
      await on(page, "a" + second);
      await page.waitForFunction(() => window.agConsole.split);
      await page.evaluate(() => { window.__sameLoad = true; });
      await page.keyboard.press("k");
      await on(page, "a" + first);
      await page.keyboard.press("a");
      await page.keyboard.press("Enter");
      await on(page, "a" + second);
      assert.equal(await stateOf(first), "approved");
      assert.equal(await focused(page), "ag_request");
      assert.match(await page.locator(".split-said").innerText(), new RegExp("#" + first + " is approved"));
      // Another answer comes while a person writes.
      await ready(page);
      await note(page).fill("Wait");
      await call(token, "/" + second + "/deny", {});
      await page.locator('[data-pane] [data-item][data-state="denied"]').waitFor({ timeout: 10000 });
      assert.equal(await note(page).inputValue(), "Wait");
      // A filter keeps what it shows open, and a doc has one way to its page.
      await page.locator('[data-needs-filter="review"]').click();
      const row = page.locator('.split-list .row[data-page="/p/demo/docs/plan"]');
      await row.click();
      await on(page, "p/demo/docs/plan");
      assert.equal(await page.locator("[data-pane] a:visible").count(), 1);
      assert.match(await page.locator(".request-start").innerText(), /First words/);
      await same(page);
      await page.keyboard.press("a");
      assert.equal(await stateOf(third), "pending");
      await row.focus();
      await page.keyboard.press("Enter");
      await page.waitForURL(base + "/p/demo/docs/plan");
      await page.close();
    },
    "a filter of the Inbox": async () => {
      // The list goes on below the last approval with a doc, which the
      // filter hides, and the first approval comes next.
      const [first, second, third] = await three("filter");
      const page = await open("/");
      const at = (id) => page.waitForFunction((key) => new URL(location.href).searchParams.get("on") === key
        && document.querySelector(`[data-pane] [data-item="${key}"]`), "a" + id, { timeout: 5000 });
      const holds = async (when) => {
        assert.equal(await page.locator('[data-needs-filter="approval"]').getAttribute("aria-pressed"), "true", when + ": the filter is off");
        assert.equal(await page.locator('.split-list li[data-reason]:not([data-reason="approval"]):visible').count(), 0, when + ": a row that the filter hides shows");
        assert.ok(await page.locator('.split-list li[data-reason="approval"]:visible').count() > 0, when + ": no row shows");
      };
      await at(first);
      await page.locator('[data-needs-filter="approval"]').click();
      await page.locator("#a" + second + " .row").click();
      await at(second);
      await holds("after a click");
      await page.keyboard.press("j");
      await at(third);
      await holds("after J");
      await page.keyboard.press("a");
      await page.keyboard.press("Enter");
      await at(first);
      await page.keyboard.press("a");
      await page.keyboard.press("Enter");
      await page.waitForTimeout(200);
      assert.equal(await stateOf(third), "approved");
      assert.equal(await stateOf(first), "pending", "a key for the last answer reached the next one");
      await holds("after an answer");
      await ready(page);
      await same(page);
      // On a phone J and K go past what the filter hides.
      await page.setViewportSize(PHONE);
      await page.keyboard.press("j");
      await at(second);
      await page.keyboard.press("j");
      await page.waitForTimeout(800);
      await at(second);
      await page.keyboard.press("k");
      await at(first);
      await page.close();
    },
    // News comes by itself beside an item, so the button that R stands for
    // is put in sight.
    "R loads the page again on the same item": async () => {
      const [, second] = await three("again");
      for (const path of ["/approvals/" + second, "/?on=a" + second]) {
        const page = await open(path);
        await page.locator(`[data-pane] [data-item="a${second}"]`).waitFor();
        await page.evaluate(() => { document.getElementById("ag_fresh").hidden = false; });
        await page.keyboard.press("r");
        await page.waitForFunction(() => !window.__sameLoad);
        await page.locator(`[data-pane] [data-item="a${second}"]`).waitFor();
        assert.equal(page.url(), base + path);
        await page.close();
      }
    },
    "the Inbox on a phone and with no scripts": async () => {
      const [first, second] = await three("small");
      const page = await open("/", PHONE);
      const list = page.locator(".split-list");
      assert.ok(await page.locator('[data-needs-filter="approval"]').isVisible());
      await page.locator("#a" + first + " .row").click();
      await page.locator(`[data-pane] [data-item="a${first}"]`).waitFor();
      assert.equal(await list.isVisible(), false);
      await page.locator("[data-back]").click();
      await list.waitFor({ state: "visible" });
      assert.equal(page.url(), base + "/");
      await page.close();
      const plain = await open("/", PHONE, { javaScriptEnabled: false });
      await plain.locator("#a" + second + " .row").click();
      await button(plain, "Deny").click();
      await plain.locator(".split-said", { hasText: "#" + second + " is denied" }).waitFor();
      assert.equal(new URL(plain.url()).pathname, "/");
      assert.equal(await stateOf(second), "denied");
      await plain.close();
    },
    "no scripts": async () => {
      const [first, second] = await three("plain");
      for (const size of [WIDE, PHONE]) {
        const page = await open("/approvals", size, { javaScriptEnabled: false });
        const id = size === WIDE ? first : second;
        await page.locator("#a" + id + " .row").click();
        await reads(page, id);
        await note(page).fill("Fine");
        await button(page, "Approve").click();
        await page.locator(".split-said", { hasText: "#" + id + " is approved" }).waitFor();
        assert.equal(await stateOf(id), "approved");
        await page.close();
      }
    },
    "old links": async () => {
      const [, second] = await three("old");
      const page = await open("/approvals");
      await page.goto(base + "/approvals#a" + second);
      await reads(page, second);
      await page.goto(base + "/settings");
      await page.goto(base + "/approvals#rules-demo");
      await page.waitForURL(base + "/approvals/rules#rules-demo");
      await page.close();
    },
  };
  try {
    // One after the other: an answer of one part would move another's page.
    for (const [name, part] of Object.entries(parts)) {
      await part().catch((e) => failures.push(name + ": " + e.message));
      if (!name.startsWith("a question lapses")) await clear();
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
