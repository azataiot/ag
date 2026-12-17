const { chromium } = require("playwright");
const assert = require("node:assert/strict");
const path = require("node:path");

// Signs in and looks at Mail with its pickers: a tag, a project, a room,
// the order by mail number and groups by project and by room, and a
// conversation open to read, whose header and Close stay in sight however
// far it and the page scroll, at a desktop and a phone width, light and
// dark. With AG_SCREENSHOTS set, it saves a picture of each.
async function check() {
  const [base, token] = process.argv.slice(2);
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
      if (shots) await page.screenshot({ path: path.join(shots, "mail-" + name + ".png") });
    };

    await page.goto(base + "/sign-in?next=/mail");
    await page.locator("#ag_sign-in-token").fill(token);
    await page.locator("form.sign-in-form").evaluate((f) => f.requestSubmit());
    await page.waitForURL(base + "/mail");

    const subjects = () => page.locator(".mail-row .mail-subject").allInnerTexts();
    const numbers = async () =>
      (await page.locator(".mail-row .mail-num").allInnerTexts()).map((n) => Number(n.slice(1)));
    const pick = async (name, value) => {
      await Promise.all([
        page.waitForNavigation(),
        page.locator(`form.mail-view select[name=${name}]`).selectOption(value),
      ]);
    };

    // A tag keeps only what carries it.
    await pick("tag", "task");
    assert.equal(new URL(page.url()).search, "?tag=task");
    for (const s of await subjects()) assert.ok(["Ship the search page", "Run the login test"].includes(s), s);
    // A room across projects picks its project too, and keeps the tag.
    await pick("room", "demo/fix");
    assert.equal(new URL(page.url()).pathname, "/p/demo/mail");
    assert.equal(new URL(page.url()).search, "?room=fix&tag=task");
    assert.deepEqual(await subjects(), ["Run the login test"]);
    await page.locator(".mail-clear").click();
    await page.waitForURL(base + "/mail");

    // The mail's numbers order the list, highest or lowest first, and the
    // choice is kept for the next visit.
    await pick("sort", "number");
    const high = await numbers();
    assert.deepEqual(high, [...high].sort((a, b) => b - a));
    await pick("sort", "oldest");
    const low = await numbers();
    assert.deepEqual(low, [...low].sort((a, b) => a - b));
    await page.goto(base + "/mail");
    assert.equal(await page.locator("select[name=sort]").inputValue(), "oldest");
    await pick("sort", "newest");

    // Groups by project and by room, each folding and counting.
    await pick("group", "project");
    // Groups come in the order of their newest conversation.
    assert.deepEqual(await page.locator("details.mail-group > summary h3").allInnerTexts(), ["web", "demo"]);
    await pick("group", "room");
    const rooms = await page.locator("details.mail-group > summary h3").allInnerTexts();
    assert.equal(rooms.length, 3, rooms.join());
    const first = page.locator("details.mail-group").first();
    await first.locator("summary").click();
    assert.equal(await first.evaluate((d) => d.open), false);
    // The fold is kept when its toggle event runs, a moment after the click.
    await page.waitForFunction(() => (localStorage.getItem("ag.mail.folded") || "").includes("g-"));
    await page.reload();
    assert.equal(await page.locator("details.mail-group").first().evaluate((d) => d.open), false);
    await page.locator("details.mail-group").first().locator("summary").click();
    await pick("group", "");

    // An open conversation keeps its header, with Close, in sight: wide at
    // the top of its own pane, narrow pinned under the top bar, however far
    // the conversation and the page scroll. Scrolling back up over the pane
    // brings the page head back.
    const open = async () => {
      await page.goto(base + "/mail");
      await Promise.all([
        page.waitForNavigation(),
        page.locator(".mail-row", { hasText: "Login fails on Safari" }).click(),
      ]);
      assert.ok(await page.locator(".mail-read").isVisible(), "the conversation opens");
    };
    const subject = () => page.locator("#ag_subject").innerText();
    const inSight = async (label) => {
      const r = await page.evaluate(() => {
        const bar = document.querySelector("header.top").getBoundingClientRect().bottom;
        const back = document.querySelector(".mail-back").getBoundingClientRect();
        const subject = document.querySelector("#ag_subject").getBoundingClientRect();
        const hit = document.elementFromPoint(back.left + back.width / 2, back.top + back.height / 2);
        const box = (sel) => { const e = document.querySelector(sel); if (!e) return sel + " none"; const b = e.getBoundingClientRect(); return sel + " " + Math.round(b.top) + ".." + Math.round(b.bottom) + " sh" + e.scrollHeight + " ch" + e.clientHeight + " st" + Math.round(e.scrollTop) + " " + getComputedStyle(e).position + "/" + getComputedStyle(e).overflowY; };
        const debug = ["scrollY " + Math.round(scrollY) + " doc " + document.documentElement.scrollHeight + " vh " + innerHeight,
          box("body"), box("header.top"), box("main"), box(".mail-split"), box(".mail-list-pane"), box(".mail-read-pane"), box(".mail-read"), box(".mail-read-top")].join("; ");
        return { bar, back: back.top, backBottom: back.bottom, subject: subject.top, h: innerHeight, onTop: !!(hit && hit.closest(".mail-back")), debug };
      });
      const where = label + ": Close at " + Math.round(r.back) + ", subject at " + Math.round(r.subject) + ", top bar ends at " + Math.round(r.bar) + " [" + r.debug + "]";
      assert.ok(r.back >= r.bar - 1 && r.backBottom <= r.h, where);
      assert.ok(r.subject >= r.bar - 1, where);
      assert.ok(r.onTop, label + ": something covers Close");
    };
    const toTheEnd = () => page.evaluate(() => {
      const pane = document.querySelector(".mail-read-pane");
      pane.scrollTop = pane.scrollHeight;
      window.scrollTo(0, document.documentElement.scrollHeight);
    });

    await open();
    await inSight("desktop, opened");
    assert.ok(await page.locator(".mail-read-pane").evaluate((p) => p.scrollHeight > p.clientHeight + 200),
      "the conversation is long enough to scroll in its pane");
    await toTheEnd();
    assert.ok(await page.evaluate(() => scrollY > 0), "the page scrolled");
    await inSight("desktop, scrolled to the end");
    await shot("open-desktop");
    // The wheel over the pane scrolls it, then the page, both ways.
    const pane = await page.locator(".mail-read-pane").boundingBox();
    await page.mouse.move(pane.x + pane.width / 2, Math.max(pane.y, 80) + 100);
    const atTop = () => page.evaluate(() => scrollY === 0 && document.querySelector(".mail-read-pane").scrollTop === 0);
    for (let i = 0; i < 40 && !(await atTop()); i++) {
      await page.mouse.wheel(0, -1500);
      await page.waitForTimeout(250);
    }
    assert.ok(await atTop(), "the wheel brings the pane and the page back to the top");
    await inSight("desktop, scrolled back");
    // Keys: J and K step, U goes back to the list, Enter opens the picked row.
    const opened = await subject();
    await Promise.all([page.waitForNavigation(), page.keyboard.press("j")]);
    assert.notEqual(await subject(), opened, "J opens the next conversation");
    await inSight("desktop, after J");
    const prev = new URL(await page.locator("[data-mail-prev]").getAttribute("href"), base).href;
    await Promise.all([page.waitForNavigation(), page.keyboard.press("k")]);
    assert.equal(page.url(), prev, "K opens the previous conversation");
    await Promise.all([page.waitForNavigation(), page.keyboard.press("u")]);
    assert.equal(await page.locator(".mail-read").count(), 0, "U goes back to the list");
    await page.keyboard.press("j");
    await Promise.all([page.waitForNavigation(), page.keyboard.press("Enter")]);
    assert.ok(await page.locator(".mail-read").isVisible(), "Enter opens the picked row");
    await Promise.all([page.waitForNavigation(), page.locator(".mail-back").click()]);
    assert.equal(await page.locator(".mail-read").count(), 0, "Close goes back to the list");
    // Narrow, the conversation takes the screen and its header stays pinned.
    for (const [w, h] of [[1024, 700], [390, 844]]) {
      await page.setViewportSize({ width: w, height: h });
      await open();
      await inSight(w + ", opened");
      await toTheEnd();
      await inSight(w + ", scrolled to the end");
      await shot("open-" + w);
      await Promise.all([page.waitForNavigation(), page.locator(".mail-back").click()]);
      assert.equal(await page.locator(".mail-read").count(), 0, w + ": Close goes back to the list");
    }
    await page.setViewportSize({ width: 1440, height: 900 });

    const look = async (suffix) => {
      await page.goto(base + "/mail?group=room");
      await shot("grouped-" + suffix);
      await page.goto(base + "/p/demo/mail?tag=questions&sort=number");
      await shot("filtered-" + suffix);
      await page.goto(base + "/mail");
      await shot("inbox-" + suffix);
      // The pickers stay on one row and the page no wider than the screen.
      const overflow = await page.evaluate(() => document.documentElement.scrollWidth - innerWidth);
      const wide = overflow <= 0 ? "" : await page.evaluate(() =>
        [...document.querySelectorAll("body *")]
          .filter((e) => e.getBoundingClientRect().right > innerWidth + 1 && e.offsetParent)
          .slice(0, 8)
          .map((e) => e.tagName + "." + e.className + " " + Math.round(e.getBoundingClientRect().right))
          .join(", "));
      assert.ok(overflow <= 0, suffix + ": the page is wider than the screen by " + overflow + ": " + wide);
      const tops = await page.locator("form.mail-view select").evaluateAll((all) =>
        all.map((s) => Math.round(s.getBoundingClientRect().top)));
      assert.equal(new Set(tops).size, 1, suffix + ": pickers on one row " + tops);
    };
    await look("desktop");
    await page.evaluate(() => localStorage.setItem("ag.theme", "dark"));
    await look("desktop-dark");
    await page.setViewportSize({ width: 390, height: 844 });
    await look("phone-dark");
    await page.evaluate(() => localStorage.removeItem("ag.theme"));
    await look("phone");

    assert.deepEqual(failures, []);
  } finally {
    await browser.close();
  }
}

check().catch((e) => {
  console.error(e);
  process.exit(1);
});
