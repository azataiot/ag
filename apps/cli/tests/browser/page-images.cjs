const { chromium } = require("playwright");
const assert = require("node:assert/strict");

// Signs in, then opens each address given and checks that the page still
// runs in its sandbox (no origin of its own) and that every image on it
// loaded. A sandboxed page gets no sign-in cookie for what it loads, so
// without a grant of the server each image is refused with 401.
async function check() {
  const [base, token, ...paths] = process.argv.slice(2);
  const launchOpts = process.env.CHROME_CHANNEL === "bundled"
    ? {}
    : { channel: process.env.CHROME_CHANNEL || "chrome" };
  const browser = await chromium.launch(launchOpts);
  try {
    const page = await browser.newPage();
    await page.goto(base + "/sign-in?next=/");
    await page.locator("#ag_sign-in-token").fill(token);
    await page.locator("form.sign-in-form").evaluate((f) => f.requestSubmit());
    await page.waitForURL(base + "/");

    for (const path of paths) {
      const refused = [];
      const loads = [];
      // Only the page and what it loads count: the page before it closes
      // its live event stream as the browser leaves.
      const ours = (url) => /\/(pages|files)\//.test(new URL(url).pathname);
      const seen = (r) => {
        if (!ours(r.url())) return;
        loads.push(r.status() + " " + r.url());
        if (r.status() >= 400) refused.push(r.status() + " " + r.url());
      };
      const failed = (r) => {
        if (ours(r.url())) refused.push("failed " + r.url() + " " + (r.failure() && r.failure().errorText));
      };
      page.on("response", seen);
      page.on("requestfailed", failed);
      await page.goto(base + path, { waitUntil: "load" });
      page.off("response", seen);
      page.off("requestfailed", failed);
      const origin = await page.evaluate(() => window.origin);
      assert.equal(origin, "null", path + " runs outside its sandbox");
      const images = await page.evaluate(() =>
        Array.from(document.images).map((img) => ({ src: img.currentSrc, loaded: img.complete && img.naturalWidth > 0 })),
      );
      assert.ok(images.length > 0, path + " has no images");
      for (const img of images) assert.ok(img.loaded, path + ": " + img.src + " did not load; refused: " + refused.join(", ") + "; loads: " + loads.join(", "));
      assert.deepEqual(refused, [], path + " had refused loads");
      console.log("ok " + path + " -> " + new URL(page.url()).pathname + " (" + images.length + " images)");
    }
  } finally {
    await browser.close();
  }
}

check().catch((e) => {
  console.error(e);
  process.exit(1);
});
