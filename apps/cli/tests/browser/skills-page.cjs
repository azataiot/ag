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

    const look = async (suffix) => {
      await page.goto(base + "/skills");
      await shot("list-" + suffix);
      await page.goto(base + "/u/skills/code-review");
      await page.waitForSelector("body[data-skill-editor=ready]");
      await shot("open-" + suffix);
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
