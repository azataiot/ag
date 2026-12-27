const { chromium } = require("playwright");
const { readFileSync, writeFileSync } = require("node:fs");
const assert = require("node:assert/strict");
const path = require("node:path");

// Signs in and answers the two approval requests of a doc: the menu in the
// top bar leads to each card, a patch of the page keeps a half-written note
// and the hashes of the text on screen, a page that shows an old text or an
// old question, or never showed a file, approves nothing, and the pages fit a
// phone. With AG_SCREENSHOTS set, it saves a picture of each step.
async function check() {
  const [base, token, docPath, folder, adr, plan, agent] = process.argv.slice(2);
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
    const fits = async (what) => {
      const [wide, view] = await page.evaluate(() => [document.documentElement.scrollWidth, innerWidth]);
      assert.ok(wide <= view, what + " scrolls sideways: " + wide + " over " + view);
    };
    const seen = (id) => page.evaluate(
      (id) => Array.from(document.querySelectorAll("[data-seen=\"" + id + "\"]"), (input) => input.value), id);

    await page.goto(base + "/sign-in?next=/");
    await page.evaluate((token) => {
      document.getElementById("ag_sign-in-token").value = token;
      document.querySelector("form.sign-in-form").requestSubmit();
    }, token);
    await page.waitForFunction(() => location.pathname === "/" && document.querySelector("main"));

    // The menu in the top bar leads to each card, and closes behind the click.
    await page.goto(base + docPath);
    assert.equal(await page.evaluate(() => document.querySelector(".ask-ways summary").textContent.trim()), "Approvals 2 ▾");
    await page.evaluate(() => document.querySelector(".ask-ways summary").click());
    await shot("doc-requests-menu");
    assert.equal(await page.evaluate(() => {
      const link = document.querySelector(".ask-ways a").getBoundingClientRect();
      return document.elementFromPoint(link.left + 5, link.top + 5).closest(".ask-ways a") !== null;
    }), true, "the menu is on top of the page");
    await page.evaluate((id) => document.querySelector(".ask-ways a[href=\"#a3t_request-" + id + "\"]").click(), adr);
    assert.equal(await page.evaluate(() => document.querySelector(".ask-ways").open), false);
    assert.equal(await page.evaluate(() => location.hash), "#a3t_request-" + adr);

    // A file changes under the open page while a note is half written. An
    // answer to the comment then patches the page.
    const before = await seen(adr);
    await page.evaluate((id) => {
      const note = document.querySelector("#a3t_request-" + id + " textarea");
      note.closest("details").open = true;
      note.value = "Say why not a tab";
      note.focus();
    }, adr);
    const file = path.join(folder, "adr/001.md");
    writeFileSync(file, readFileSync(file, "utf8").replace("files", "tables") + "\n[//]: # (Drop the old rows)\n");
    await page.evaluate(() => document.querySelector("#a3t_thread-list [data-async-form]").requestSubmit());
    await page.waitForFunction(() => document.getElementById("a3t_doc").dataset.open === "0");
    const card = await page.evaluate((id) => {
      const ask = document.getElementById("a3t_request-" + id);
      return {
        open: ask.querySelector("details").open,
        note: ask.querySelector("textarea").value,
        now: ask.querySelector("[data-path]").dataset.sha,
        news: !document.getElementById("a3t_rev-banner").hidden,
        approve: ask.querySelector("[value=approve]") !== null,
        sends: !ask.querySelector("[value=send_back]").disabled,
        why: ask.querySelector(".ask-blocked").textContent,
      };
    }, adr);
    assert.equal(card.open, true);
    assert.equal(card.note, "Say why not a tab");
    assert.equal(card.news, true, "the page says that it is behind");
    assert.notEqual(card.now, before[0]);
    assert.deepEqual(await seen(adr), before, "a yes stays for the text on screen");
    await shot("doc-requests-behind");

    // So it offers no answer, while the other card does. A reload does.
    assert.equal(card.approve, false);
    assert.equal(card.sends, false);
    assert.match(card.why, /Reload the page/);
    const offers = (id) => page.evaluate(
      (id) => document.querySelector("#a3t_request-" + id + " [value=approve]") !== null, id);
    assert.equal(await offers(plan), true);
    await page.goto(base + docPath);
    assert.deepEqual(await seen(adr), [card.now]);
    assert.equal(await offers(adr), true);

    // The agent asks about the same file in other words, and about a file
    // that this page never showed.
    const ask = async (body) => {
      const response = await fetch(base + "/api/v1" + docPath + "/requests", {
        method: "POST",
        headers: { "Content-Type": "application/json", Authorization: agent },
        body: JSON.stringify(body),
      });
      assert.equal(response.status, 201);
      return (await response.json()).id;
    };
    assert.equal(await ask({ files: ["adr/001.md"], label: "removal of all data" }), Number(adr));
    const spec = await ask({ files: ["spec.md"] });
    await page.evaluate(() => document.querySelector("#a3t_thread-list [data-async-form]").requestSubmit());
    await page.waitForFunction((id) => document.getElementById("a3t_request-" + id), spec);
    assert.equal(await offers(adr), false, "another question");
    assert.equal(await offers(spec), false, "a file with no known hash");
    assert.equal(await offers(plan), true);
    await shot("doc-requests-other-question");
    await page.goto(base + docPath);
    assert.equal(await offers(adr), true);
    assert.equal(await offers(spec), true);
    const approve = (id) => page.evaluate(
      (id) => document.querySelector("#a3t_request-" + id + " [value=approve]").click(), id);
    await approve(spec);
    await page.waitForFunction((id) => document.getElementById("a3t_doc") && !document.getElementById("a3t_request-" + id), spec);

    // The page of the file shows its text in full, with the card.
    const filePath = await page.evaluate((id) => document.querySelector("#a3t_request-" + id + " .ask-files a").getAttribute("href"), adr);
    await page.goto(base + filePath);
    assert.match(await page.evaluate(() => document.querySelector("#a3t_file-text .prose").textContent), /Use tables/);
    assert.match(await page.evaluate(() => document.querySelector(".ask-hidden").textContent), /Not visible in the page.*Drop the old rows/s);
    await shot("doc-requests-file");
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto(base + filePath);
    await fits("the page of a file");
    await shot("doc-requests-file-phone");
    await approve(adr);
    await page.waitForFunction((id) => document.querySelector(".file-mark") && !document.getElementById("a3t_request-" + id), adr);

    // On a phone the bar at the bottom answers the question that is left.
    await page.goto(base + docPath);
    await fits("the page of the doc");
    const bar = await page.evaluate(() => {
      const button = document.querySelector("#a3t_mobile-bar .is-approve");
      const at = button.getBoundingClientRect();
      return { word: button.textContent.trim(), shown: at.width > 0 && at.bottom <= innerHeight };
    });
    assert.deepEqual(bar, { word: "Approve plan", shown: true });
    await shot("doc-requests-phone");
    await page.evaluate(() => new Promise((done) => {
      const button = document.querySelector("#a3t_mobile-bar .is-approve");
      button.click();
      // A second press while the first is on its way is no second answer.
      setTimeout(() => { button.click(); done(); }, 5);
    }));
    await page.waitForFunction((id) => document.getElementById("a3t_doc") && !document.getElementById("a3t_request-" + id), plan);
    assert.match(readFileSync(path.join(folder, "index.md"), "utf8"), /^status: approved$/m);
    assert.equal(await page.evaluate(() => document.querySelector(".is-approve")), null);
    await page.setViewportSize({ width: 1440, height: 900 });
    await shot("doc-requests-approved");
    assert.deepEqual(failures, []);
  } finally {
    await browser.close();
  }
}

check().catch((error) => {
  console.error(error);
  process.exit(1);
});
