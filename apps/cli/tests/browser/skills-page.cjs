const { chromium } = require("playwright");
const assert = require("node:assert/strict");
const path = require("node:path");

// Signs in, writes a few hub skills and project skills, and looks at the
// Skills page and a skill at a desktop and a phone width, light and dark.
// With AG_SCREENSHOTS set, it saves a picture of each.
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
      if (shots) await page.screenshot({ path: path.join(shots, "skills-" + name + ".png") });
    };

    await page.goto(base + "/sign-in?next=/skills");
    await page.locator("#ag_sign-in-token").fill(token);
    await page.locator("form.sign-in-form").evaluate((f) => f.requestSubmit());
    await page.waitForURL(base + "/skills");

    const write = async (at, name, description, body) => {
      const text = `---\nname: ${name}\ndescription: ${description}\n---\n\n# ${name}\n\n${body}\n`;
      const answer = await page.request.post(base + at + "/skills/" + name, {
        headers: { Origin: base, "Content-Type": "application/json" },
        data: { files: [{ path: "SKILL.md", text }] },
      });
      assert.equal(answer.status(), 201, name + ": " + (await answer.text()));
    };
    await write("/u", "code-review", "Reviews a diff for bugs and risky changes. Use when asked for a review.", "Read the whole diff first.");
    await write("/u", "release-notes", "Writes release notes from merged pull requests.", "Group by feature.");
    await write("/u", "uyghur-ocr", "Reads Uyghur scans with the tuned OCR model and checks the text.", "Keep the original lines.");
    await write("/p/demo", "deploy", "Ships demo to production after the checks pass.", "Ask before a migration.");
    await write("/p/demo", "seed-data", "Fills a fresh database with sample rows.", "Never on production.");
    await write("/p/archive", "catalogue", "Catalogues a new box of scans for the archive.", "One record per item.");
    const form = async (at, fields) => {
      const answer = await page.request.post(base + at, { headers: { Origin: base }, form: fields, maxRedirects: 0 });
      assert.equal(answer.status(), 303, at + ": " + (await answer.text()));
    };
    // One hub skill only for the projects that install it.
    await form("/u/installs/uyghur-ocr", { on: "no" });
    await form("/p/archive/installs", { name: "uyghur-ocr", on: "yes" });

    const visible = (selector) => page.locator(selector).first().isVisible();
    const look = async (suffix, wide) => {
      await page.goto(base + "/skills");
      // Every skill, from the hub and from each project, in one list.
      const rows = page.locator("[data-sk-row]");
      assert.ok((await rows.count()) >= 7, suffix);
      assert.equal(await page.locator("[data-sk-row]:not([hidden])").count(), await rows.count(), suffix);
      await shot("list-" + suffix);
      await page.goto(base + "/u/skills/code-review");
      await page.waitForSelector("body[data-skill-editor=ready]");
      // A wide page keeps the list beside the open skill; a phone shows the
      // skill alone, with a way back to the list.
      assert.equal(await visible("[data-sk-list]"), wide, suffix + ": list beside the skill");
      assert.equal(await visible(".sk-back"), !wide, suffix + ": the way back");
      assert.equal(await visible("[data-skill-editor]"), true, suffix + ": editor");
      const overflow = await page.evaluate(() => document.documentElement.scrollWidth - innerWidth);
      assert.ok(overflow <= 0, suffix + ": the page is wider than the screen by " + overflow);
      await shot("open-" + suffix);
    };

    // The search and the filters narrow the list as you type, and keep it
    // when a skill opens from it.
    await page.goto(base + "/skills");
    await page.locator("[data-sk-q]").fill("ocr");
    assert.equal(await page.locator("[data-sk-row]:not([hidden])").count(), 1);
    await page.locator("[data-sk-q]").fill("");
    await page.locator('[data-sk-in="demo"]').click();
    const names = () => page.locator("[data-sk-row]:not([hidden]) .sk-name").allInnerTexts();
    const demo = await names();
    for (const name of ["deploy", "seed-data", "code-review"]) assert.ok(demo.includes(name), name + " in " + demo);
    for (const name of ["catalogue", "uyghur-ocr"]) assert.ok(!demo.includes(name), name + " in " + demo);
    assert.equal(new URL(page.url()).search, "?in=demo");
    await page.locator("[data-sk-row]:not([hidden]) a", { hasText: "deploy" }).click();
    await page.waitForURL(base + "/p/demo/skills/deploy?in=demo");
    await page.waitForSelector("body[data-skill-editor=ready]");
    assert.deepEqual(await names(), demo);
    assert.equal(await page.locator(".sk-row.is-on .sk-name").innerText(), "deploy");
    // Who gets a hub skill is changed beside it, and stays on the skill.
    await page.goto(base + "/u/skills/uyghur-ocr");
    await page.waitForSelector("body[data-skill-editor=ready]");
    await page.locator("[data-skill-reach] > summary").click();
    await page.locator('form[action="/p/demo/installs"] button.switch').click();
    await page.waitForURL(base + "/u/skills/uyghur-ocr#reach");
    assert.equal(await page.locator("[data-skill-reach]").evaluate((d) => d.open), true);
    assert.equal(
      await page.locator('form[action="/p/demo/installs/uyghur-ocr"] button.switch').getAttribute("aria-checked"),
      "true",
    );
    await look("desktop", true);
    await page.evaluate(() => localStorage.setItem("ag.theme", "dark"));
    await look("desktop-dark", true);
    await page.setViewportSize({ width: 390, height: 844 });
    await look("phone-dark", false);
    await page.evaluate(() => localStorage.removeItem("ag.theme"));
    await look("phone", false);

    assert.deepEqual(failures, []);
  } finally {
    await browser.close();
  }
}

check().catch((e) => {
  console.error(e);
  process.exit(1);
});
