const { chromium } = require("playwright");
const { readFileSync, writeFileSync } = require("node:fs");
const assert = require("node:assert/strict");

// Signs a page in to the ag server with a person token, through the form
// a browser gets, and lands on the doc. A click submits it with or without
// the page's scripts.
async function signIn(page, url, token) {
  const target = new URL(url);
  await page.goto(target.origin + "/sign-in?next=" + encodeURIComponent(target.pathname));
  await page.locator("#ag_sign-in-token").fill(token);
  await page.locator("form.sign-in-form button[type=submit]").click();
  await page.waitForURL(url);
}

async function check() {
  const [url, file, token] = process.argv.slice(2);
  const launchOpts = process.env.CHROME_CHANNEL === "bundled"
    ? {}
    : { channel: process.env.CHROME_CHANNEL || "chrome" };
  const browser = await chromium.launch(launchOpts);
  try {
    const page = await browser.newPage();
    await signIn(page, url, token);
    const card = key => page.locator('[data-question="' + key + '"]');
    const custom = key => card(key).getByRole("textbox", { name: "Write my own answer" });
    const customRadio = key => card(key).getByRole("radio", { name: "Write my own answer" });
    const answer = 'Review "A & B" <later> \u{626}\u{6c7}\u{64a}\u{63a}\u{6c7}\u{631}\u{686}\u{6d5}';
    const listedCheck = card("later").getByRole("checkbox", { name: "Worker" });
    await listedCheck.check();
    await custom("later").fill(answer);
    await card("later").locator(".q-note").fill("Pending confirmation");
    const source = readFileSync(file, "utf8");
    const inserted = ":::question key=added mode=boolean\nAdd a check?\n- [ ] Yes (Recommended)\n- [ ] No\n:::\n\n";
    writeFileSync(file, source.replace(":::question key=later", inserted + ":::question key=later"));
    await card("first").locator("[value=Yes]").check();
    await card("first").locator(".q-save").click();
    await page.waitForFunction(() => document.activeElement.dataset.question === "added", { }, { timeout: 5000 });
    assert.equal(await card("first").locator("summary").isVisible(), true);
    assert.equal(await listedCheck.isChecked(), true);
    assert.equal(await card("later").getByRole("checkbox", { name: "Write my own answer" }).isChecked(), true);
    assert.equal(await custom("later").inputValue(), answer);
    assert.equal(await card("later").locator(".q-note").inputValue(), "Pending confirmation");
    assert.match(await page.locator("#a3t_review-questions").innerText(), /2 open/);

    await card("later").locator(".q-save").click();
    const multiSummary = card("later").locator("summary");
    await multiSummary.filter({ hasText: "Worker, " + answer }).waitFor();
    assert.ok((await multiSummary.textContent()).includes("Pending confirmation"));
    await card("first").locator("summary").focus();
    await page.keyboard.press("Enter");
    await card("first").getByRole("radio", { name: "Yes" }).focus();
    await page.keyboard.press("Tab");
    assert.equal(await custom("first").evaluate(input => input === document.activeElement), true);
    await page.keyboard.insertText(answer);
    assert.equal(await customRadio("first").isChecked(), true);
    await page.keyboard.press("Enter");
    const summary = card("first").locator("summary");
    await page.waitForFunction(text => document.querySelector('[data-question="first"] summary').textContent.includes(text), answer);
    await page.reload();
    await summary.click();
    assert.equal(await custom("first").inputValue(), answer);
    await custom("first").fill("After sign-off");
    await card("first").getByRole("button", { name: "Update answer" }).click();
    await summary.filter({ hasText: "After sign-off" }).waitFor();
    await summary.click();
    await card("first").getByRole("radio", { name: "No", exact: true }).check();
    await card("first").locator(".q-save").click();
    await summary.filter({ hasText: "No" }).waitFor();
    assert.ok(!(await summary.textContent()).includes("After sign-off"));

    const plain = await browser.newPage({ javaScriptEnabled: false });
    await signIn(plain, url, token);
    const plainCard = plain.locator('[data-question="added"]');
    await plainCard.getByRole("radio", { name: "Write my own answer" }).check();
    await plainCard.getByRole("textbox", { name: "Write my own answer" }).fill(answer);
    await plainCard.locator(".q-save").click();
    await plainCard.locator("summary").filter({ hasText: answer }).waitFor();
    await plain.close();

    // A reply saved after the doc changed swaps in new review controls. They
    // still name the text on screen, so the server refuses an approval of a
    // text the owner has not seen.
    await page.evaluate(() => {
      const form = document.getElementById("a3t_page-compose");
      form.querySelector("textarea").value = "Check the cost";
      form.requestSubmit();
    });
    await page.waitForFunction(() => document.querySelector("#a3t_thread-list").textContent.includes("Check the cost"));
    await page.waitForLoadState("load");
    const shown = await page.locator("#a3t_doc").getAttribute("data-subject");
    writeFileSync(file, readFileSync(file, "utf8") + "\nOne more step.\n");
    await page.evaluate(() => {
      const form = document.querySelector("#a3t_thread-list form[data-async-form]:has(textarea)");
      form.querySelector("textarea").value = "Still open";
      form.requestSubmit();
    });
    await page.waitForFunction(() => document.querySelector("#a3t_thread-list").textContent.includes("Still open"));
    const subjects = await page.locator("#a3t_hdr-decision [name=subject], #a3t_mobile-bar [name=subject]")
      .evaluateAll(inputs => [...new Set(inputs.map(input => input.value))]);
    assert.deepEqual(subjects, [shown]);
    assert.ok(!(await page.locator("#a3t_doc").textContent()).includes("One more step"));
  } finally {
    await browser.close();
  }
}

check().catch(error => { console.error(error); process.exitCode = 1; });
