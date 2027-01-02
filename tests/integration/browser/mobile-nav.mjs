import assert from "node:assert/strict";
import { hasNoHorizontalOverflow } from "./reflow.mjs";

// A real bottom-of-page action must be fully readable and tappable, not just
// present in the DOM. Work with either document or content-pane scrolling.
async function measureAction(action, atEnd = true) {
  await action.focus();
  await action.evaluate((element, end) => {
    if (end === null) return;
    if (!end) {
      element.scrollIntoView({ block: "center", inline: "nearest" });
      return;
    }
    for (let ancestor = element.parentElement; ancestor; ancestor = ancestor.parentElement) {
      if (/(auto|scroll)/.test(getComputedStyle(ancestor).overflowY)) {
        ancestor.scrollTop = ancestor.scrollHeight;
      }
    }
    window.scrollTo(0, document.documentElement.scrollHeight);
  }, atEnd);
  return action.evaluate(element => {
    const r = element.getBoundingClientRect();
    const range = document.createRange();
    range.selectNodeContents(element);
    const label = range.getBoundingClientRect();
    const nav = document.querySelector(".app-nav").getBoundingClientRect();
    const x = r.left + r.width / 2;
    const y = r.top + r.height / 2;
    const hit = testY => element.contains(document.elementFromPoint(x, testY));
    return {
      x, y, top: r.top, bottom: r.bottom, left: r.left, right: r.right,
      labelTop: label.top, labelBottom: label.bottom,
      navTop: nav.top, navBottom: nav.bottom, navHeight: nav.height,
      width: document.documentElement.clientWidth, height: innerHeight,
      rootFont: getComputedStyle(document.documentElement).fontSize,
      focused: document.activeElement === element,
      fullHit: hit(r.top + 2) && hit(y) && hit(r.bottom - 2),
    };
  });
}

function assertAction(measured, label, pinnedNav) {
  const { top, bottom, left, right, labelTop, labelBottom, navTop, navBottom,
    width, height, fullHit, focused } = measured;
  assert(top >= -1 && left >= -1 && bottom <= height + 1 && right <= width + 1
    && labelTop >= top - 1 && labelBottom <= bottom + 1 && fullHit && focused,
  `${label}: action is not fully visible and hittable: ${JSON.stringify(measured)}`);
  if (pinnedNav) {
    assert(bottom <= navTop + 1 && Math.abs(navBottom - height) <= 1,
      `${label}: action intersects the persistent bottom navigation: ${JSON.stringify(measured)}`);
  }
}

export async function checkMobileNavigation(browser, base, createProperty, checkAccessibility) {
  const property = await createProperty("Bien fictif navigation agrandie");
  const creation = await fetch(new URL("/leases", base), {
    method: "POST", redirect: "manual", headers: { Origin: base.origin },
    body: new URLSearchParams({ id: "0", property_id: property, tenant_name: "Locataire fictif navigation agrandie",
      tenant_email: "", kind: "empty", start_on: "2024-01-01", end_on: "2024-12-31", tracking_mode: "start",
      rent: "100", charges: "20", charge_type: "provisions", due_day: "5", deposit: "0" }),
  });
  assert.equal(creation.status, 303);
  const failures = [];
  let wizardPath;
  for (const [width, height, zoom, script] of [[320, 844, 200, true], [320, 844, 100, true],
    [390, 844, 100, true], [390, 844, 200, true], [1280, 900, 100, true], [320, 844, 200, false]]) {
    const mobile = width < 760;
    const context = await browser.newContext({ viewport: { width, height }, isMobile: mobile, hasTouch: mobile,
      deviceScaleFactor: 1, javaScriptEnabled: script });
    try {
      const page = await context.newPage();
      page.setDefaultTimeout(10_000);
      if (!wizardPath) {
        await page.goto(new URL(`/properties/${property}/leases`, base).href);
        wizardPath = await page.getByRole("link", { name: "Modifier le bail" }).getAttribute("href");
      }
      for (const [name, path] of [["wizard", wizardPath], ["rent", `/rent?month=&property=${property}&filter=late&page=2`]]) {
        await page.goto(new URL(path, base).href);
        await page.evaluate(percent => { document.documentElement.style.fontSize = `${percent}%`; }, zoom);
        const action = name === "wizard"
          ? page.locator("#wizard").getByRole("button", { name: script ? "Continuer" : "Enregistrer le bail", exact: true })
          : page.getByRole("link", { name: "Précédent", exact: true });
        if (name === "rent") assert.equal(await page.locator(".rent-table tbody tr").count(), 2);
        const label = `${name} ${width}px ${zoom}% ${script ? "script" : "no script"}`;
        try {
          const geometry = await measureAction(action);
          console.log(label, JSON.stringify(geometry));
          assert.equal(geometry.rootFont, zoom === 200 ? "32px" : "16px", `${label}: requested text scale`);
          assertAction(geometry, label, mobile);
          assert(await hasNoHorizontalOverflow(page, 1), `${label}: horizontal overflow`);
          // Tap the measured center instead of letting locator.click scroll
          // the button away from an obstruction and hide this regression.
          if (mobile) await page.touchscreen.tap(geometry.x, geometry.y);
          else await page.mouse.click(geometry.x, geometry.y);
          if (name === "rent") {
            await page.waitForURL(url => url.searchParams.get("page") !== "2");
            assert.equal(await page.locator(".rent-table tbody tr").count(), 10);
            if (width === 320 && zoom === 200 && script) {
              await page.goBack();
              assert.equal(new URL(page.url()).searchParams.get("page"), "2");
              assert.equal(new URL(page.url()).searchParams.get("property"), property);
              await page.evaluate(() => { document.documentElement.style.fontSize = "200%"; });
              await page.locator(".skip-link").focus();
              await page.keyboard.press("Enter");
              assert(await page.locator("#main").evaluate(e => document.activeElement === e), "Skip link must focus main");
              const previous = page.getByRole("link", { name: "Précédent", exact: true });
              assertAction(await measureAction(previous), `${label} after browser back and skip link`, true);
              await checkAccessibility(page, label + " enlarged rent pagination");
              await page.keyboard.press("Enter");
              await page.waitForURL(url => url.searchParams.get("page") !== "2");
              assert.equal(await page.locator(".rent-table tbody tr").count(), 10);
              await page.evaluate(() => { document.documentElement.style.fontSize = "200%"; });
              // A sticky overlay can also hide a focused control mid-page.
              // Deliberately put a real due action behind the bottom tabs,
              // then let native focus (not an extra scroll) reveal it.
              const middle = page.locator(".mobile-records")
                .getByRole("link", { name: "Détail des paiements", exact: true }).nth(3);
              const hidden = await middle.evaluate(element => {
                const main = document.querySelector("main");
                const nav = document.querySelector(".app-nav").getBoundingClientRect();
                const box = element.getBoundingClientRect();
                const scroller = getComputedStyle(main).overflowY === "auto" ? main : document.scrollingElement;
                scroller.scrollTop += box.top + box.height / 2 - (nav.top + 35);
                const positioned = element.getBoundingClientRect();
                return positioned.top + positioned.height / 2 > nav.top;
              });
              assert(hidden, "The test must position the mid-page action in the navigation region");
              assertAction(await measureAction(middle, null), `${label} mid-page native focus`, true);
              await page.keyboard.press("Enter");
              await page.getByRole("heading", { name: "Détail des paiements" }).waitFor();
            }
          } else if (script) {
            await page.locator('#wizard [name="kind"]').waitFor({ state: "visible" });
            if (width === 320 && zoom === 200) {
              const wizard = page.locator("#wizard");
              await wizard.getByRole("button", { name: "Retour", exact: true }).click();
              const tenant = wizard.locator('[name="tenant_name"]');
              await tenant.fill("Locataire fictif brouillon agrandi");
              const next = wizard.getByRole("button", { name: "Continuer", exact: true });
              assertAction(await measureAction(next), `${label} keyboard focus`, true);
              await checkAccessibility(page, label + " enlarged wizard");
              await page.keyboard.press("Enter");
              await wizard.locator('[name="kind"]').waitFor({ state: "visible" });
              await wizard.getByRole("button", { name: "Retour", exact: true }).click();
              assert.equal(await tenant.inputValue(), "Locataire fictif brouillon agrandi");
            }
          } else {
            await page.waitForURL(url => url.pathname === `/properties/${property}/leases`);
          }
        } catch (error) { failures.push(`${label}: ${error.message}`); }
      }
    } finally { await context.close(); }
  }
  // Model an unusually short visible viewport (e.g. landscape/keyboard).
  // Its document flow must remain usable without trapping controls behind tabs.
  const short = await browser.newContext({ viewport: { width: 320, height: 360 }, isMobile: true, hasTouch: true });
  try {
    const page = await short.newPage();
    page.setDefaultTimeout(10_000);
    await page.goto(new URL(wizardPath, base).href);
    await page.evaluate(() => { document.documentElement.style.fontSize = "200%"; });
    const next = page.locator("#wizard").getByRole("button", { name: "Continuer", exact: true });
    const geometry = await measureAction(next, false);
    assertAction(geometry, "Short viewport wizard", false);
    assert(await hasNoHorizontalOverflow(page, 1), "Short viewport must reflow");
    const nav = page.getByRole("navigation", { name: "Navigation principale" });
    const rent = nav.getByRole("link", { name: "Loyers", exact: true });
    assertAction(await measureAction(rent, false), "Short viewport navigation", false);
    await page.setViewportSize({ width: 320, height: 844 });
    assertAction(await measureAction(next), "Restored portrait wizard", true);
    await page.keyboard.press("Enter");
    await page.locator('#wizard [name="kind"]').waitFor({ state: "visible" });
    console.log("Short and restored viewport navigation passed");
  } finally { await short.close(); }
  assert.deepEqual(failures, [], "Enlarged text must not hide end-of-page controls beneath mobile navigation");
}
