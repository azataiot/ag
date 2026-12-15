const { chromium } = require("playwright");
const assert = require("node:assert/strict");
const path = require("node:path");

// Signs in and checks that every page shares one shell: the sidebar docks
// beside each page, docs included, and the main column and the top bar
// share one width. Then it checks the doc's comments: one header row with
// its own close button, an empty list that says how to start, cards beside
// the doc once there are comments, the dark theme, and the narrow reader
// beside a docked sidebar, and the mail inbox wide and narrow, light and
// dark. With AG_SCREENSHOTS set, it saves a picture of
// each step there.
async function check() {
  const [base, token, docPath] = process.argv.slice(2);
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
      if (shots) await page.screenshot({ path: path.join(shots, name + ".png") });
    };

    await page.goto(base + "/sign-in?next=/");
    await page.locator("#ag_sign-in-token").fill(token);
    await page.locator("form.sign-in-form").evaluate((f) => f.requestSubmit());
    await page.waitForURL(base + "/");

    // One shell on every page.
    const box = (sel) => page.locator(sel).first().evaluate((el) => {
      const r = el.getBoundingClientRect();
      return { left: Math.round(r.left), width: Math.round(r.width) };
    });
    let widths = null;
    for (const [name, url] of [["inbox", "/"], ["project", "/p/demo"], ["search", "/search"], ["board", "/board"], ["tasks", "/tasks"], ["mail", "/mail"], ["doc", docPath]]) {
      await page.goto(base + url);
      const side = await page.locator("#ag_side").evaluate((el) => {
        const r = el.getBoundingClientRect();
        return { width: Math.round(r.width), visible: getComputedStyle(el).visibility !== "hidden" && r.right > 0 };
      });
      assert.ok(side.visible && side.width > 200, name + ": the sidebar docks beside the page, " + JSON.stringify(side));
      const main = await box("main");
      const top = await box(".top-in");
      assert.equal(main.width, top.width, name + ": main and the top bar share one width");
      assert.equal(main.left, top.left, name + ": main and the top bar line up");
      if (widths) assert.deepEqual(main, widths, name + ": the same page width as the inbox");
      else widths = main;
      await shot("page-" + name);
    }

    // The doc reads in three zones beside the docked sidebar.
    assert.equal(await page.evaluate(() => document.documentElement.hasAttribute("data-roomy")), true);
    const comments = page.locator("#a3t_comments");
    const tab = page.locator('[data-open-panel="comments"]');
    if (await comments.isHidden()) await tab.click();
    await comments.waitFor();
    assert.equal(await page.locator(".inspector-head").isVisible(), false, "the comments have one header");
    const head = comments.locator(".col-head");
    assert.equal(await head.locator("h2").innerText(), "Comments");
    assert.ok(await comments.locator(".col-close").isVisible(), "the header closes the panel");
    assert.ok(await comments.locator(".comments-empty").isVisible(), "an empty list says how to start");
    await shot("doc-comments-empty");

    // A page comment and an anchored one: cards sit beside the doc.
    for (const [quote, body] of [["", "Say who runs the check."], ["Stripes", "Name the colour of the stripes."]]) {
      await comments.locator("[data-page-comment]").click();
      const form = page.locator("#a3t_page-compose");
      await form.waitFor();
      await form.locator("#a3t_quote").fill(quote);
      await form.locator("#a3t_body").fill(body);
      await Promise.all([page.waitForNavigation(), form.locator("button[type=submit]").click()]);
    }
    if (await comments.isHidden()) await tab.click();
    await comments.locator(".thread").nth(1).waitFor();
    assert.equal(await comments.locator(".comments-empty").count(), 0);
    const doc = await box(".doc-center");
    const card = await box("#a3t_comments .thread");
    assert.ok(card.left >= doc.left + doc.width, "cards sit beside the doc, " + JSON.stringify({ doc, card }));
    await page.evaluate(() => window.scrollTo(0, 0));
    const order = await comments.evaluate((el) => {
      const head = el.querySelector(".col-head").getBoundingClientRect().top;
      const first = el.querySelector(".thread").getBoundingClientRect().top;
      return head < first;
    });
    assert.ok(order, "the header comes before the cards");
    await shot("doc-comments");

    // Dark: the panel takes the page's colours, no white box.
    await page.evaluate(() => localStorage.setItem("ag.theme", "dark"));
    await page.reload();
    if (await comments.isHidden()) await tab.click();
    await comments.locator(".thread").first().waitFor();
    const colours = await page.evaluate(() => {
      const bg = (el) => getComputedStyle(el).backgroundColor;
      return { body: bg(document.body), head: bg(document.querySelector("#a3t_comments .col-head")), inspector: bg(document.getElementById("a3t_inspector")) };
    });
    assert.equal(colours.head, colours.body, "the header takes the page colour, " + JSON.stringify(colours));
    assert.notEqual(colours.inspector, "rgb(255, 255, 255)", "no white box in the dark");
    await shot("doc-comments-dark");
    await page.evaluate(() => localStorage.removeItem("ag.theme"));

    // The close button in the header closes the panel.
    await comments.locator(".col-close").click();
    await page.waitForFunction(() => document.getElementById("a3t_inspector").hidden);

    // Narrow beside a docked sidebar: one column, the review bar clears
    // the sidebar.
    await page.setViewportSize({ width: 1120, height: 820 });
    await page.reload();
    assert.equal(await page.evaluate(() => document.documentElement.hasAttribute("data-roomy")), false);
    const bar = page.locator("#a3t_mobile-bar");
    const sideWidth = await page.locator("#ag_side").evaluate((el) => Math.round(el.getBoundingClientRect().width));
    const barLeft = await bar.evaluate((el) => Math.round(el.getBoundingClientRect().left));
    assert.equal(barLeft, sideWidth, "the review bar starts beside the sidebar");
    await shot("doc-narrow");

    // Mail: one inbox for every project. Wide, the conversation opens
    // beside the list; narrow, it takes the screen.
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto(base + "/mail");
    const rows = page.locator(".mail-list .mail-row");
    assert.equal(await rows.count(), 3, "the inbox lists every project's conversations");
    assert.ok(await page.locator(".mail-pick").isVisible(), "the reading pane waits for a pick");
    await shot("mail-inbox");
    await rows.first().click();
    await page.waitForURL(/\/mail\?m=/);
    const listPane = await page.locator(".mail-list-pane").evaluate((el) => el.getBoundingClientRect().right);
    const readPane = await page.locator(".mail-read-pane").evaluate((el) => el.getBoundingClientRect().left);
    assert.ok(readPane >= listPane, "the conversation opens beside the list");
    assert.ok(await page.locator(".mail-row.is-on").isVisible(), "the open conversation is marked in the list");
    await shot("mail-reading");
    await page.evaluate(() => localStorage.setItem("ag.theme", "dark"));
    await page.reload();
    await shot("mail-reading-dark");
    await page.evaluate(() => localStorage.removeItem("ag.theme"));
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto(base + "/mail");
    await shot("mail-phone-inbox");
    await rows.first().click();
    await page.waitForURL(/\/mail\?m=/);
    assert.equal(await page.locator(".mail-list-pane").isVisible(), false, "on a phone the conversation takes the screen");
    await shot("mail-phone-reading");
    await page.evaluate(() => localStorage.setItem("ag.theme", "dark"));
    await page.goto(base + "/mail");
    await shot("mail-phone-inbox-dark");
    await page.evaluate(() => localStorage.removeItem("ag.theme"));

    assert.deepEqual(failures, []);
  } finally {
    await browser.close();
  }
}

check().catch((e) => {
  console.error(e);
  process.exit(1);
});
