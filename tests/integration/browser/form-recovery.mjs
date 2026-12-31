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
    await reject(property.getByRole("button", { name: "Enregistrer le bien" }), 400);
    assert.equal(await property.getByLabel("Nom du bien").inputValue(), "Bien fictif reprise");
    assert.equal(await property.locator("[name=ownership]").inputValue(), "sci");
    assert(await property.locator("details").evaluate(e => e.open));
    assert.match(await page.locator("#form-error").textContent(), /bailleur propre au bien/);
    await checkAccessibility(page, "invalid property with preserved fields");
    await property.locator("[name=use_profile]").selectOption("false");
    await property.locator("[name=landlord_name]").fill("SCI Fictive reprise");
    await property.locator("[name=landlord_address]").fill("1 rue Fictive");
    await property.getByRole("button", { name: "Enregistrer le bien" }).click();
    await page.waitForURL(/\/properties\/\d+\/overview$/);

    await page.goto(new URL("/rent?filter=outstanding", base).href);
    const target = await page.locator("a[href$='#payment-form']:visible").first().getAttribute("href");
    await page.goto(new URL(target, base).href);
    const payment = page.locator("form[action='/payments']");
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
    await page.waitForURL(/\/rent\/\d+$/);
    const before = await page.locator(".movement-row").count();
    await payment.locator("[name=amount]").fill("1");
    await payment.locator("[name=external_reference]").fill(reference);
    await reject(payment.getByRole("button", { name: "Confirmer le paiement" }), 409);
    assert.equal(await page.locator(".movement-row").count(), before);
    assert.equal(await payment.locator("[name=external_reference]").inputValue(), reference);
    assert.match(await page.locator("#form-error").textContent(), /existe déjà/);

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
