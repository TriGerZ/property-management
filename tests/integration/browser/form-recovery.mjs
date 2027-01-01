import assert from "node:assert/strict";

// Run after the guarded wizard scenarios have created fictional properties and dues.
export async function checkFormRecovery(browser, base, checkAccessibility) {
  const context = await browser.newContext({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });
  const page = await context.newPage();
  async function reject(button, status) {
    const response = page.waitForResponse(r => r.request().method() === "POST");
    await button.click();
    assert.equal((await response).status(), status);
    await page.locator("#form-error").waitFor();
    await page.waitForFunction(() => document.activeElement?.id === "form-error");
  }
  try {
    await page.goto(new URL("/properties/new", base).href);
    const property = page.locator("form[action='/properties']");
    await property.getByLabel("Nom du bien").fill("Bien fictif reprise");
    await property.getByLabel("Adresse", { exact: true }).fill("1 rue Fictive");
    await property.locator("summary").click();
    await property.locator("[name=ownership]").selectOption("sci");
    assert.equal(await property.locator("[name=use_profile]").inputValue(), "false");
    assert.equal(await property.locator("[name=landlord_name]").evaluate(e => e.validity.valid), false);
    // Simulate an invalid direct POST despite the contextual UI guard.
    // The server must reject it and reconstruct a usable, scoped draft.
    await property.evaluate(form => {
      const useProfile = form.elements.namedItem("use_profile");
      useProfile.querySelector('option[value="true"]').disabled = false;
      useProfile.value = "true";
      form.noValidate = true;
    });
    await reject(property.getByRole("button", { name: "Enregistrer le bien" }), 400);
    assert.equal(await property.getByLabel("Nom du bien").inputValue(), "Bien fictif reprise");
    assert.equal(await property.locator("[name=ownership]").inputValue(), "sci");
    assert.equal(await property.locator("[name=use_profile]").inputValue(), "false", "the recovered SCI form must select its own landlord");
    assert(await property.locator("details").evaluate(e => e.open));
    assert.match(await page.locator("#form-error").textContent(), /bailleur propre au bien/);
    await checkAccessibility(page, "invalid property with preserved fields");
    await property.locator("[name=use_profile]").selectOption("false");
    await property.locator("[name=landlord_name]").fill("SCI Fictive reprise");
    await property.locator("[name=landlord_address]").fill("1 rue Fictive");
    await property.getByRole("button", { name: "Enregistrer le bien" }).click();
    await page.waitForURL(/\/properties\/\d+\/overview$/);

    // Create a dedicated fictional partial period, then submit an invalid mode.
    // The browser must not choose provisions implicitly after server recovery.
    const propertyId = /\/properties\/(\d+)\/overview$/.exec(page.url())[1];
    const seeded = await page.request.post(new URL("/leases", base).href, {
      form: { property_id: propertyId, id: "0", tenant_name: "Locataire fictif reprise", tenant_email: "",
        start_on: "2024-01-15", end_on: "2024-01-31", tracking_mode: "start", kind: "empty", rent: "700",
        charges: "25", charge_type: "provisions", due_day: "5", deposit: "0" },
      headers: { Origin: base.origin },
      maxRedirects: 0,
    });
    assert.equal(seeded.status(), 303);
    await page.goto(new URL(`/properties/${propertyId}/rent`, base).href);
    const partial = page.locator("form[action='/partial']").first();
    const leaseId = await partial.locator("[name=lease_id]").inputValue();
    const start = await partial.locator("[name=start]").inputValue();
    await partial.locator("[name=rent]").fill("360");
    await partial.locator("[name=charges]").fill("13");
    await partial.locator("[name=due_on]").fill("2024-01-15");
    await partial.locator("[name=charge_type]").evaluate(select => {
      select.add(new Option("Invalid test mode", "bogus", true, true));
    });
    await reject(partial.getByRole("button", { name: "Confirmer la période" }), 400);
    const recovered = page.locator("form[action='/partial']").filter({
      has: page.locator(`[name=lease_id][value="${leaseId}"]`),
    }).filter({ has: page.locator(`[name=start][value="${start}"]`) });
    const recoveredMode = recovered.locator("[name=charge_type]");
    assert(await recovered.locator("xpath=ancestor::details").evaluate(el => el.open));
    assert.equal(await recoveredMode.inputValue(), "", "Invalid mode must not become provisions");
    assert.equal(await recoveredMode.evaluate(select => select.validity.valid), false);
    assert.equal(await recovered.locator("[name=rent]").inputValue(), "360");
    await recoveredMode.selectOption("provisions");
    await recovered.getByRole("button", { name: "Confirmer la période" }).click();
    await page.waitForURL(/\/rent\/\d+\?saved=partial/);
    await page.getByText("Période confirmée.", { exact: false }).waitFor();

    await page.goto(new URL("/rent?month=&filter=outstanding", base).href);
    const target = await page.locator("a[href$='#payment-form']:visible").first().getAttribute("href");
    await page.goto(new URL(target, base).href);
    const payment = page.locator("#payment-form form");
    await payment.locator("[name=amount]").fill("invalide");
    const reference = '<b>REFERENCE-FICTIVE</b>';
    await payment.locator("[name=external_reference]").fill(reference);
    const enteredDate = await payment.locator("[name=received_on]").inputValue();
    await reject(payment.getByRole("button", { name: "Confirmer le paiement" }), 400);
    assert.equal(await payment.locator("[name=amount]").inputValue(), "invalide");
    assert.equal(await payment.locator("[name=external_reference]").inputValue(), reference);
    assert.equal(await payment.locator("[name=received_on]").inputValue(), enteredDate);
    assert.equal(await page.locator("b").filter({ hasText: "REFERENCE-FICTIVE" }).count(), 0);
    await checkAccessibility(page, "invalid payment with preserved fields");
    await payment.locator("[name=amount]").fill("1");
    await payment.getByRole("button", { name: "Confirmer le paiement" }).click();
    const expectedReturn = new URL(target, base);
    expectedReturn.hash = "";
    await page.waitForURL(expectedReturn.href);
    const before = await page.locator(".movement-row").count();
    await payment.locator("[name=amount]").fill("1");
    await payment.locator("[name=external_reference]").fill(reference);
    await reject(payment.getByRole("button", { name: "Confirmer le paiement" }), 409);
    assert.equal(await page.locator(".movement-row").count(), before);
    assert.equal(await payment.locator("[name=external_reference]").inputValue(), reference);
    assert.match(await page.locator("#form-error").textContent(), /existe déjà/);

    // Keep this form open while another tab records a genuine credit. A stale
    // submit must refocus the error, reset the obsolete inputs, and expose the
    // fresh balance/version instead of silently resubmitting those old values.
    const observed = await payment.locator("[name=due_version]").inputValue();
    const due = await payment.locator("[name=due_id]").inputValue();
    const concurrent = await page.request.post(new URL("/payments", base).href, {
      form: { due_id: due, due_version: observed, amount: "1",
        received_on: enteredDate, external_reference: "CONCURRENT-FICTIVE-CREDIT" },
      headers: { Origin: base.origin }, maxRedirects: 0,
    });
    assert.equal(concurrent.status(), 303);
    await payment.locator("[name=amount]").fill("12345.67");
    await payment.locator("[name=external_reference]").fill("STALE-FICTIVE-CREDIT");
    await reject(payment.getByRole("button", { name: "Confirmer le paiement" }), 400);
    assert.match(await page.locator("#form-error").textContent(), /L’échéance a changé/);
    assert.notEqual(await payment.locator("[name=amount]").inputValue(), "12345.67");
    assert.equal(await payment.locator("[name=external_reference]").inputValue(), "");
    assert.notEqual(await payment.locator("[name=due_version]").inputValue(), observed);
    assert.equal(await page.locator(".movement-row").filter({ hasText: "STALE-FICTIVE-CREDIT" }).count(), 0);
    assert.equal(await page.locator(".movement-row").filter({ hasText: "CONCURRENT-FICTIVE-CREDIT" }).count(), 1);
    await checkAccessibility(page, "stale payment after another confirmed credit");

    const propertyRent = await page.getByRole("link", { name: "Loyers du bien" }).getAttribute("href");
    const locations = propertyRent.replace(/\/rent$/, "/leases");
    await page.goto(new URL(locations, base).href);
    await page.getByRole("link", { name: "Obligations du bail" }).first().click();
    const year = page.locator("[name=built]");
    await year.locator("xpath=ancestor::details/summary").click();
    await year.fill("0");
    await reject(page.getByRole("button", { name: "Enregistrer le contrôle" }), 400);
    assert.equal(await year.inputValue(), "0");
    assert.match(await page.locator("#form-error").textContent(), /Année invalide/);
    await checkAccessibility(page, "invalid review year with preserved field");
  } finally { await context.close(); }
}
