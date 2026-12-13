const { chromium } = require("playwright");
const assert = require("node:assert/strict");

// Signs in with a person token, writes a new hub skill in the editor,
// saves it twice, sees the live check refuse a broken SKILL.md, and opens
// the built-in ag skill.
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

    await page.goto(base + "/sign-in?next=/skills");
    await page.locator("#ag_sign-in-token").fill(token);
    await page.locator("form.sign-in-form").evaluate((f) => f.requestSubmit());
    await page.waitForURL(base + "/skills");

    await page.goto(base + "/skills/new?name=greet&where=");
    await page.waitForURL(/\/u\/skills\/greet\?new=1$/);
    const ready = () => page.waitForSelector("body[data-skill-editor=ready]");
    await ready();
    const checkList = page.locator("[data-skill-check]");
    const editor = page.locator(".cm-content");
    const replaceAll = async (text) => {
      await editor.click();
      await page.keyboard.press("ControlOrMeta+a");
      await page.keyboard.insertText(text);
    };

    await replaceAll("---\nname: greet\n---\n\n# Greet\n");
    await checkList.locator("li.error").first().waitFor();
    await page.keyboard.press("ControlOrMeta+s");
    await page.locator("[data-skill-error]").filter({ hasText: "Fix the errors" }).waitFor();

    await replaceAll("---\nname: greet\ndescription: Greets people by name.\n---\n\n# Greet\n\nSay hello.\n");
    await checkList.filter({ hasText: "SKILL.md passes the check." }).waitFor();
    await page.keyboard.press("ControlOrMeta+s");
    await page.waitForURL(base + "/u/skills/greet");
    await ready();
    assert.match(await page.locator("code[data-skill-version]").innerText(), /^[0-9a-f]{12}$/);
    assert.match(await editor.innerText(), /Greets people by name\./);

    await editor.click();
    await page.keyboard.press("ControlOrMeta+End");
    await page.keyboard.insertText("Use their first name.\n");
    await page.locator("[data-skill-state]").filter({ hasText: "Not saved" }).waitFor();
    await page.locator('[data-skill-action="save"]').click();
    await page.locator("[data-skill-state]").filter({ hasText: /^Saved$/ }).waitFor();

    const saved = await page.request.get(base + "/api/v1/u/skills/greet", { headers: { Accept: "application/json" } });
    assert.equal(saved.status(), 200);
    const body = await saved.json();
    const main = body.files.find((f) => f.path === "SKILL.md");
    assert.match(main.text, /Use their first name\./);

    await page.goto(base + "/u/skills/ag");
    await ready();
    await checkList.filter({ hasText: "SKILL.md passes the check." }).waitFor();

    assert.deepEqual(failures, []);
  } finally {
    await browser.close();
  }
}

check().catch((e) => {
  console.error(e);
  process.exit(1);
});
