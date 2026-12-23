const { chromium } = require("playwright");
const assert = require("node:assert/strict");
const net = require("node:net");

// The frame around every page, through a line to the server that this
// script can cut: the page says when it is cut off, stops saying so and
// catches up once the server answers. The sidebar hides and comes back by
// keys, by mouse and by touch, and a filter that was chosen on a wide page
// says on a phone that it is on.
async function line(to) {
  const open = new Set();
  const server = net.createServer((near) => {
    const far = net.connect(to, "127.0.0.1");
    for (const [a, b] of [[near, far], [far, near]]) {
      open.add(a);
      a.pipe(b);
      a.on("error", () => b.destroy());
      a.on("close", () => { open.delete(a); b.end(); });
    }
  });
  const listen = (port) => new Promise((done) => server.listen(port, "127.0.0.1", done));
  await listen(0);
  const { port } = server.address();
  return {
    port,
    cut: () => new Promise((done) => { server.close(done); for (const s of open) s.destroy(); }),
    mend: () => listen(port),
  };
}

async function check() {
  const [base, token] = process.argv.slice(2);
  const launchOpts = process.env.CHROME_CHANNEL === "bundled"
    ? {}
    : { channel: process.env.CHROME_CHANNEL || "chrome" };
  const browser = await chromium.launch(launchOpts);
  const failures = [];
  const wide = { width: 1280, height: 900 }, phone = { width: 390, height: 844 };
  const open = async (options, by = browser) => {
    const context = await by.newContext(options);
    const page = await context.newPage();
    page.on("pageerror", (e) => failures.push(e.message));
    await page.goto(base + "/?ag_token=" + token);
    await page.waitForFunction(() => window.agConsole && window.agConsole.nav && window.agConsole.nav.counts);
    return page;
  };
  const lost = async () => {
    const wire = await line(Number(new URL(base).port));
    // The browser keeps the server's address and takes the line to it.
    const rule = "MAP " + new URL(base).host + " 127.0.0.1:" + wire.port;
    const cuttable = await chromium.launch({ ...launchOpts, args: ["--host-resolver-rules=" + rule] });
    const page = await open({ viewport: wide }, cuttable);
    await page.goto(base + "/search");
    await page.waitForFunction(() => window.agConsole && window.agConsole.nav && window.agConsole.nav.counts);
    await page.evaluate(() => { window.__sameLoad = true; });
    const said = page.locator("#ag_lost");
    assert.equal(await said.isVisible(), false, "nothing is wrong yet");
    await wire.cut();
    await said.waitFor({ state: "visible", timeout: 15000 });
    assert.match(await said.innerText(), /connection to the server is lost/);
    const wrote = await fetch(base + "/api/v1/p/alpha/docs/missed", {
      method: "PUT",
      headers: { Authorization: "Bearer " + token, "Content-Type": "application/json" },
      body: JSON.stringify({ text: "---\ntitle: Written while away\n---\n\nText.\n", base: "new" }),
    });
    assert.ok(wrote.ok, "the write failed: " + wrote.status);
    await wire.mend();
    await said.waitFor({ state: "hidden", timeout: 20000 });
    await page.locator('main a.row[href="/p/alpha/docs/missed"]').waitFor({ timeout: 15000 });
    assert.equal(await page.evaluate(() => window.__sameLoad), true, "the page reloaded");
    await cuttable.close();
    await wire.cut();
  };
  const sidebar = async () => {
    const page = await open({ viewport: wide, hasTouch: true });
    const side = page.locator("#ag_side"), back = page.getByRole("button", { name: "Open sidebar" });
    const dots = page.getByRole("button", { name: "Viewer options" });
    assert.equal(await page.locator("#ag_side-open").isVisible(), false, "the sidebar is there already");
    const hide = async () => {
      await dots.focus();
      await page.keyboard.press("Enter");
      await page.locator("#a3t_viewer-options").waitFor({ state: "visible" });
      await page.keyboard.press("Escape");
      await page.locator("#a3t_viewer-options").waitFor({ state: "hidden" });
      assert.equal(await dots.evaluate((d) => d === document.activeElement), true, "Escape goes back to the dots");
      await page.keyboard.press("Space");
      const at = () => page.evaluate(() => document.activeElement.id);
      for (let i = 0; i < 3 && (await at()) !== "ag_side-hide"; i++) await page.keyboard.press("Tab");
      assert.equal(await at(), "ag_side-hide", "Tab goes through the options");
      await page.keyboard.press("Enter");
      await side.waitFor({ state: "hidden" });
      assert.equal(await page.evaluate(() => document.activeElement.id), "ag_side-open", "the keys stand on the way back");
    };
    for (const bring of [() => back.click(), () => back.tap(), () => page.keyboard.press("Enter")]) {
      await hide();
      assert.equal(await back.isVisible(), true, "a control brings the sidebar back");
      await bring();
      await side.waitFor({ state: "visible" });
      assert.equal(await page.evaluate(() => document.getElementById("ag_side").contains(document.activeElement)), true, "the keys go on in the sidebar");
    }
    await page.close();
  };
  const filter = async () => {
    const page = await open({ viewport: phone });
    const choices = page.locator("[data-needs] .tabs-line");
    assert.equal(await choices.isVisible(), true, "a phone has the filters too");
    await page.setViewportSize(wide);
    await page.locator('[data-needs-filter="mail"]').click();
    await page.setViewportSize(phone);
    assert.equal(await choices.isVisible(), true, "the page says that a filter is on");
    assert.equal(await page.locator('[data-needs-filter="mail"]').getAttribute("aria-pressed"), "true");
    await page.locator('[data-needs-filter="all"]').click();
    assert.equal(await page.locator('[data-needs-filter="all"]').getAttribute("aria-pressed"), "true");
    await page.close();
  };
  try {
    await Promise.all([lost(), sidebar(), filter()]);
    assert.deepEqual(failures, []);
  } finally {
    await browser.close();
  }
}

check().catch((e) => {
  console.error(e);
  process.exit(1);
});
