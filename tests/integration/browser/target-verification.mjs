import assert from "node:assert/strict";

// Read rendered text, not the native select's DOM option labels (which may
// contain facts that the collapsed control no longer visibly presents).
async function visibleFacts(form) {
  return form.evaluate(root => {
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
    const parts = [];
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      const parent = node.parentElement;
      if (!parent || parent.closest("select,script,style,[hidden]") || getComputedStyle(parent).visibility === "hidden") continue;
      const range = document.createRange();
      range.selectNodeContents(node);
      if ([...range.getClientRects()].some(rect => rect.width > 0 && rect.height > 0)) parts.push(node.textContent);
    }
    return parts.join(" ").replace(/\s+/g, " ").trim();
  });
}

export async function checkTargetVerification(browser, base, createProperty, checkAccessibility) {
  const propertyLabel = "Studio Iris · Résidence fictive du Parc <lot A>";
  const tenant = "Noé Fable";
  const ownerName = "SCI fictive du Parc · Bailleur de contrôle";
  const ownerAddress = "16 allée Imaginaire, Ville Fictive";
  const property = await createProperty(propertyLabel);
  const api = async (path, form, expected = 303) => {
    const response = await fetch(new URL(path, base), { method: "POST", redirect: "manual",
      headers: { Origin: base.origin }, body: new URLSearchParams(form) });
    assert.equal(response.status, expected, path);
    return response;
  };
  await api("/leases", { id: "0", property_id: property, tenant_name: tenant, tenant_email: "",
    kind: "empty", start_on: "2024-01-01", end_on: "2024-03-31", rent: "565", charges: "0",
    charge_type: "provisions", due_day: "1", deposit: "0", tracking_mode: "start" });
  const setup = await browser.newPage();
  const dues = [];
  try {
    for (const month of ["2024-01", "2024-02", "2024-03"]) {
      await setup.goto(new URL(`/properties/${property}/rent?month=${month}`, base).href);
      await setup.getByRole("link", { name: "Détail des paiements" }).click();
      const id = /^\/rent\/(\d+)$/.exec(new URL(setup.url()).pathname)?.[1];
      assert(id, "actual dedicated due identifier");
      dues.push(id);
      await api(`/rent/${id}/identity`, { ownership: "sci", tenant_name: tenant,
        tenant_address: "1 rue Fictive", rental_address: "1 rue Fictive", owner_name: ownerName, owner_address: ownerAddress });
    }
    await setup.goto(new URL(`/rent/${dues[2]}`, base).href);
    await api("/payments", { due_id: dues[2], due_version: await setup.locator("#payment-form [name=due_version]").inputValue(),
      amount: "25", received_on: "2024-03-03", external_reference: "TARGET-VERIFY-SOURCE" });
    await api("/bank-credits", { amount: "25", received_on: "2024-01-03", external_reference: "TARGET-VERIFY-BANK",
      bank_source: "Compte fictif sur relevé" });
  } finally { await setup.close(); }

  const destination = [
    { id: dues[0], start: "01/01/2024", end: "31/01/2024" },
    { id: dues[1], start: "01/02/2024", end: "29/02/2024" },
  ];
  const openForm = async (page, kind) => {
    if (kind === "bank") {
      await page.goto(new URL("/bank-credits", base).href);
      return page.locator("section[id^=credit-]").filter({ has: page.getByRole("heading", { name: "TARGET-VERIFY-BANK" }) }).locator("form").filter({ has: page.locator("input[name=kind][value=allocate]") });
    }
    await page.goto(new URL(`/rent/${dues[2]}`, base).href);
    await page.locator(".correction > summary").click();
    const action = page.locator(".correction-action").filter({ has: page.locator("input[name=kind][value=transfer]") });
    await action.locator(":scope > summary").click();
    return action.locator("form");
  };
  const targetValue = async (form, due) => {
    const options = await form.locator("select[name=target] option").evaluateAll(options => options.map(option => ({ value: option.value, label: option.textContent })));
    const option = options.find(option => option.value.startsWith(`${due.id}:`));
    assert(option, `actual distinct target ${due.id} is offered`);
    for (const fact of [propertyLabel, tenant, due.start, due.end, "565,00"]) assert(option.label.includes(fact), `server option has ${fact}`);
    return option.value;
  };
  const failures = [];
  for (const width of [320, 390, 1280]) {
    const context = await browser.newContext({ viewport: { width, height: 900 }, isMobile: width < 600, hasTouch: width < 600 });
    try {
      for (const kind of ["bank", "transfer"]) {
        const page = await context.newPage();
        const form = await openForm(page, kind);
        const select = form.locator("select[name=target]");
        const confirm = form.locator("input[name=confirm_owner]");
        const images = [];
        for (const [i, due] of destination.entries()) {
          const value = await targetValue(form, due);
          await select.selectOption(value);
          assert.equal(await select.inputValue(), value);
          const text = await visibleFacts(form);
          const required = [propertyLabel, tenant, due.start, due.end, "565,00", ownerName, ownerAddress, "SCI"];
          const missing = required.filter(fact => !text.includes(fact));
          if (missing.length) failures.push(`${width}px ${kind} ${due.id}: selected verification missing ${missing.join(" / ")}`);
          if (text.includes(destination[1 - i].start)) failures.push(`${width}px ${kind}: old target date still visible`);
          images.push(await select.screenshot());
          if (kind === "bank") {
            if (i === 0) {
              if (width < 600) await confirm.tap();
              else await confirm.check();
              assert(await confirm.isChecked());
            }
            else if (await confirm.isChecked()) failures.push(`${width}px bank: previous target confirmation remained checked`);
          }
        }
        console.log(`${width}px ${kind}: distinct tokens ${destination.map(due => due.id).join("/")}; collapsed screenshots identical=${images[0].equals(images[1])}`);
        if (width === 320 && images[0].equals(images[1])) failures.push(`${width}px ${kind}: distinct target selections visually identical`);
        await checkAccessibility(page, `${width}px selected ${kind} destination`);
        assert(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth + 1), `${width}px ${kind} reflow`);
        if (width === 1280) {
          await select.focus();
          await select.press("Home"); // keyboard navigation to the empty option
          assert.equal(await select.inputValue(), "");
          assert(await select.evaluate(element => document.activeElement === element), "selection must not steal keyboard focus");
        } else await select.selectOption("");
        const blank = await visibleFacts(form);
        if (destination.some(due => blank.includes(due.start))) failures.push(`${width}px ${kind}: blank selection retains period`);
        if (kind === "bank" && await confirm.isChecked()) failures.push(`${width}px bank: blank selection retains confirmation`);
        await page.close();
      }
    } finally { await context.close(); }
  }
  // The no-script control must still be usable: its leading identifier makes
  // the collapsed choice distinct and a readable disclosure shows full facts.
  const fallback = await browser.newContext({ viewport: { width: 320, height: 900 }, isMobile: true, hasTouch: true, javaScriptEnabled: false });
  try {
    for (const kind of ["bank", "transfer"]) {
      const page = await fallback.newPage();
      const form = await openForm(page, kind);
      const select = form.locator("select[name=target]");
      for (const due of destination) {
        const value = await targetValue(form, due);
        await select.selectOption(value);
        const label = await select.locator("option:checked").textContent();
        if (!label.startsWith(`n° ${due.id}`)) failures.push(`no-script ${kind}: identity not first in target option`);
      }
      for (const details of await form.locator("details").all()) await details.locator("summary").click();
      const text = await visibleFacts(form);
      for (const fact of [propertyLabel, tenant, ownerName, ownerAddress, "SCI", "565,00", ...destination.flatMap(due => [`n° ${due.id}`, due.start, due.end])]) {
        if (!text.includes(fact)) failures.push(`no-script ${kind}: readable destination evidence missing ${fact}`);
      }
      assert(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth + 1), `no-script ${kind} reflow`);
      await page.close();
    }
  } finally { await fallback.close(); }
  // Verify genuine error recovery against a still-current reference and a
  // stale target after another payment changes its observed balance.
  const recovery = await browser.newContext({ viewport: { width: 390, height: 900 }, isMobile: true, hasTouch: true });
  try {
    for (const [i, kind] of ["bank", "transfer"].entries()) {
      const page = await recovery.newPage();
      const form = await openForm(page, kind);
      const select = form.locator("select[name=target]");
      const confirm = form.locator("input[name=confirm_owner]");
      const reason = form.locator("[name=reason]");
      const due = destination[i];
      const value = await targetValue(form, due);
      await select.selectOption(value);
      if (kind === "bank") await confirm.check();
      const submit = async expected => {
        const response = page.waitForResponse(r => r.request().method() === "POST");
        await form.locator("button[type=submit]").click();
        assert.equal((await response).status(), expected, `${kind} submit`);
      };
      // Submit an otherwise-valid reference with a missing required reason.
      await form.evaluate(element => { element.noValidate = true; });
      await submit(400);
      await page.locator("#form-error").waitFor();
      assert.equal(await select.inputValue(), value, `${kind}: current reference retained`);
      if (kind === "bank") assert(await confirm.isChecked(), "unchanged reference retains deliberate confirmation");
      if (!(await visibleFacts(form)).includes(due.start)) failures.push(`${kind}: valid recovered selection lacks visible period`);
      await reason.fill("Justificatif fictif vérifié");
      const other = await recovery.newPage();
      await other.goto(new URL(`/rent/${due.id}`, base).href);
      await api("/payments", { due_id: due.id, due_version: await other.locator("#payment-form [name=due_version]").inputValue(),
        amount: "1", received_on: "2024-01-03", external_reference: `TARGET-VERIFY-STALE-${kind}` });
      await other.close();
      await submit(400);
      await page.locator("#form-error").waitFor();
      assert.equal(await select.inputValue(), "", `${kind}: obsolete observed target no longer selected`);
      if (kind === "bank" && await confirm.isChecked()) failures.push("bank: stale recovered target retained confirmation");
      if ((await visibleFacts(form)).includes(due.start)) failures.push(`${kind}: stale recovered selection retained visible period`);
      await checkAccessibility(page, `${kind} stale target recovery`);
      await page.close();
    }
  } finally { await recovery.close(); }
  assert.deepEqual(failures, [], "Selected destination verification must be visible and distinct outside clipped native options");
  const submitFallback = await browser.newContext({ viewport: { width: 320, height: 900 }, isMobile: true, hasTouch: true, javaScriptEnabled: false });
  try {
    for (const [i, kind] of ["bank", "transfer"].entries()) {
      const page = await submitFallback.newPage();
      const form = await openForm(page, kind);
      const select = form.locator("select[name=target]");
      const due = destination[i];
      const option = select.locator(`option[value^="${due.id}:"]`);
      assert.equal(await option.count(), 1);
      await select.selectOption(await option.getAttribute("value"));
      if (kind === "bank") await form.locator("input[name=confirm_owner]").check();
      await form.locator("[name=reason]").fill("Justificatif fictif sans script");
      const saved = page.waitForResponse(r => r.request().method() === "POST");
      await form.locator("button[type=submit]").click();
      assert.equal((await saved).status(), 303);
      await page.waitForURL(new RegExp(`/rent/${due.id}(?:[?#]|$)`));
      await page.locator(".movement-row").filter({ hasText: kind === "bank" ? "TARGET-VERIFY-BANK" : "TARGET-VERIFY-SOURCE" }).waitFor();
      await page.close();
    }
  } finally { await submitFallback.close(); }
  console.log("Selected bank and correction destinations are fully verifiable at 320/390/1280px and without script.");
}
