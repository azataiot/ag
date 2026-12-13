const { chromium } = require("playwright");
const assert = require("node:assert/strict");

// Signs in with a person token, writes a new hub skill in the editor,
// saves it twice, sees the live check refuse a broken SKILL.md, folds the
// file list away, reads the Markdown as a preview and side by side, opens
// the built-in ag skill, and deletes the new skill by typing its name.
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

    // A skill with one file opens with the file list folded away; the
    // button and the shortcut show it, and the choice stays.
    const grid = page.locator("[data-skill-grid]");
    const filesButton = page.locator('[data-skill-action="files"]');
    const fileList = page.locator("#ag_skill-files");
    assert.equal(await grid.getAttribute("data-files"), "hidden");
    assert.equal(await filesButton.getAttribute("aria-expanded"), "false");
    assert.equal(await fileList.isVisible(), false);
    await editor.click();
    await page.keyboard.press("ControlOrMeta+b");
    await fileList.waitFor({ state: "visible" });
    assert.equal(await filesButton.getAttribute("aria-expanded"), "true");
    await page.keyboard.press("ControlOrMeta+b");
    await fileList.waitFor({ state: "hidden" });
    await filesButton.click();
    await fileList.waitFor({ state: "visible" });
    await page.reload();
    await ready();
    await fileList.waitFor({ state: "visible" });
    await filesButton.click();
    await fileList.waitFor({ state: "hidden" });

    // Edit, Preview and Split: the preview shows the frontmatter as a small
    // header and the rest as a page, and follows the text as it changes.
    const preview = page.locator("[data-skill-preview]");
    const editorPane = page.locator("[data-skill-editor]");
    await editor.click();
    await page.evaluate(() => {
      window.__keys = [];
      document.addEventListener("keydown", (e) => window.__keys.push([e.key, e.ctrlKey, e.metaKey, e.defaultPrevented, e.target.className]), true);
    });
    await page.keyboard.press("ControlOrMeta+e");
    await page.waitForFunction(() => document.querySelector("[data-skill-grid]").dataset.mode === "preview"
      && !document.querySelector("[data-skill-preview]").hidden, null, { timeout: 5000 }).catch(async () => {
      const seen = await page.evaluate(() => ({
        mode: document.querySelector("[data-skill-grid]").dataset.mode,
        previewHidden: document.querySelector("[data-skill-preview]").hidden,
        editorHidden: document.querySelector("[data-skill-editor]").hidden,
        stored: localStorage.getItem("ag.skill.mode"),
        active: document.activeElement && (document.activeElement.className || document.activeElement.tagName),
        platform: navigator.platform,
        keys: window.__keys,
      }));
      throw new Error("The preview did not open: " + JSON.stringify(seen));
    });
    await preview.locator(".skill-front-name").filter({ hasText: "greet" }).waitFor({ timeout: 8000 }).catch(async (e) => {
      const seen = await page.evaluate(() => {
        const out = [];
        for (let el = document.querySelector(".skill-front-name"); el; el = el.parentElement) {
          const r = el.getBoundingClientRect();
          const cs = getComputedStyle(el);
          out.push([el.tagName, el.className, el.hidden, cs.display, cs.visibility, Math.round(r.width), Math.round(r.height)]);
        }
        return { chain: out, viewport: [innerWidth, innerHeight], html: document.querySelector("[data-skill-preview]").outerHTML.slice(0, 600) };
      });
      throw new Error("The preview header is not visible: " + JSON.stringify(seen) + " " + e.message);
    });
    await preview.locator(".skill-front-desc").filter({ hasText: "Greets people by name." }).waitFor();
    await preview.locator(".skill-prose h1").filter({ hasText: "Greet" }).waitFor();
    assert.equal(await editorPane.isVisible(), false);
    assert.equal(await page.locator('[data-skill-mode="preview"]').getAttribute("aria-pressed"), "true");
    await page.keyboard.press("ControlOrMeta+e");
    await editorPane.waitFor({ state: "visible" });
    await preview.waitFor({ state: "hidden" });
    await page.locator('[data-skill-mode="split"]').click();
    await preview.waitFor({ state: "visible" });
    assert.equal(await editorPane.isVisible(), true);
    await editor.click();
    await page.keyboard.press("ControlOrMeta+End");
    await page.keyboard.insertText("\n## Tone\n");
    await preview.locator(".skill-prose h2").filter({ hasText: "Tone" }).waitFor();
    await page.locator('[data-skill-mode="edit"]').click();
    await preview.waitFor({ state: "hidden" });
    await page.locator('[data-skill-action="save"]').click();
    await page.locator("[data-skill-state]").filter({ hasText: /^Saved$/ }).waitFor();

    await page.goto(base + "/u/skills/ag");
    await ready();
    await checkList.filter({ hasText: "SKILL.md passes the check." }).waitFor();

    // Deleting asks for the skill's name typed in full.
    await page.goto(base + "/u/skills/greet");
    await ready();
    await page.locator('[data-skill-action="delete"]').click();
    const dialog = page.locator("#ag_skill-delete");
    await dialog.waitFor({ state: "visible" });
    await dialog.locator("[data-skill-delete-reach] li").filter({ hasText: "Its history stays on the server." }).waitFor();
    const go = dialog.locator("[data-skill-delete-go]");
    const typed = dialog.locator("[data-skill-delete-name]");
    assert.equal(await go.isDisabled(), true);
    await typed.fill("gree");
    assert.equal(await go.isDisabled(), true);
    await typed.fill("Greet");
    assert.equal(await go.isDisabled(), true);
    await page.keyboard.press("Escape");
    await dialog.waitFor({ state: "hidden" });
    assert.equal((await page.request.get(base + "/api/v1/u/skills/greet", { headers: { Accept: "application/json" } })).status(), 200);
    await page.locator('[data-skill-action="delete"]').click();
    await dialog.waitFor({ state: "visible" });
    assert.equal(await typed.inputValue(), "");
    await typed.fill("greet");
    assert.equal(await go.isDisabled(), false);
    await go.click();
    await page.waitForURL(base + "/skills");
    assert.equal((await page.request.get(base + "/api/v1/u/skills/greet", { headers: { Accept: "application/json" } })).status(), 404);

    assert.deepEqual(failures, []);
  } finally {
    await browser.close();
  }
}

check().catch((e) => {
  console.error(e);
  process.exit(1);
});
