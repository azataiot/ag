const { chromium } = require("playwright");
const assert = require("node:assert/strict");
const path = require("node:path");

// Signs in and opens the cards that ask about pictures: one that the browser
// draws gets its Approve, one that it does not draw loses it, and a card with
// both has none. With AG_SCREENSHOTS set, it saves a picture of each step.
async function check() {
  const [base, token, docPath, flow, lost, both, plain] = process.argv.slice(2);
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
    await page.evaluate((token) => {
      document.getElementById("ag_sign-in-token").value = token;
      document.querySelector("form.sign-in-form").requestSubmit();
    }, token);
    await page.waitForFunction(() => location.pathname === "/" && document.querySelector("main"));

    const settled = () => page.waitForFunction(() => document.querySelector("#a3t_requests") &&
      !document.querySelector("#a3t_requests [data-picture-wait]"));
    const card = (id) => page.evaluate((id) => {
      const ask = document.getElementById("a3t_request-" + id);
      const yes = ask.querySelector("[value=approve]");
      const why = ask.querySelector(".ask-blocked");
      return {
        approve: yes ? !yes.disabled : null,
        why: why ? why.textContent : "",
        sends: !ask.querySelector("[value=send_back]").disabled,
      };
    }, id);
    const refused = (seen) => {
      assert.equal(seen.approve, null);
      assert.match(seen.why, /did not draw lost\.png/);
      assert.equal(seen.sends, true);
    };

    await page.goto(base + docPath);
    await settled();
    assert.deepEqual(await card(flow), { approve: true, why: "", sends: true });
    // A drawing with no size of its own.
    assert.deepEqual(await card(plain), { approve: true, why: "", sends: true });
    refused(await card(lost));
    refused(await card(both));
    await shot("doc-pictures-cards");

    // The header of the page of a file has the same yes.
    await page.goto(base + docPath + "/preview/lost.png");
    await settled();
    refused(await card(lost));
    assert.equal(await page.evaluate(() => document.querySelector("[value=approve]")), null);
    await shot("doc-pictures-lost");
    await page.goto(base + docPath + "/preview/flow.png");
    await settled();
    assert.equal(await page.evaluate(() => Array.from(document.querySelectorAll("[value=approve]")).every((b) => !b.disabled)), true);
    await shot("doc-pictures-drawn");
    await page.evaluate((id) => document.querySelector("#a3t_request-" + id + " [value=approve]").click(), flow);
    await page.waitForFunction((id) => document.querySelector(".file-mark") && !document.getElementById("a3t_request-" + id), flow);
    assert.deepEqual(failures, []);
  } finally {
    await browser.close();
  }
}

check().catch((error) => {
  console.error(error);
  process.exit(1);
});
