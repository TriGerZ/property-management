// Browser regression for the packaged app, using the existing disposable lease.
import assert from "node:assert/strict";

async function checkReflow(page, label) {
  const layout = await page.evaluate(() => {
    const root = document.documentElement;
    const outside = [];
    for (const control of document.querySelectorAll("main a[href], main button, main select, main input, main summary, .app-nav a")) {
      const box = control.getBoundingClientRect();
      if (!box.width || !box.height) continue;
      // A wide data table may scroll inside its own container, but not the page.
      if (control.closest(".table-wrap")) continue;
      if (box.left < -1 || box.right > root.clientWidth + 1) {
        outside.push(control.name || control.textContent.trim());
      }
    }
    return { viewport: root.clientWidth, page: root.scrollWidth, outside };
  });
  assert.equal(layout.viewport, 320, label + ": use 320 CSS pixels, not a scaled desktop page");
  assert(layout.page <= layout.viewport + 1, label + ": page overflow " + JSON.stringify(layout));
  assert.deepEqual(layout.outside, [], label + ": controls outside the viewport");
}

async function payment(page, amount, reference, receivedOn) {
  const form = page.locator("#payment-form");
  await form.getByLabel("Montant reçu", { exact: false }).fill(amount);
  await form.getByLabel("Date de réception").fill(receivedOn);
  await form.getByLabel("Référence unique", { exact: false }).fill(reference);
  const posted = page.waitForResponse(response => response.request().method() === "POST"
    && new URL(response.url()).pathname === "/payments");
  await form.getByRole("button", { name: "Confirmer le paiement" }).click();
  assert.equal((await posted).status(), 303);
  await page.locator("#payment-history").getByText(reference, { exact: true }).waitFor();
}

async function pdfFrom(page, control, filename) {
  const [download] = await Promise.all([page.waitForEvent("download"), control.click()]);
  assert.match(download.suggestedFilename(), filename);
  const chunks = [];
  for await (const chunk of await download.createReadStream()) chunks.push(chunk);
  const bytes = Buffer.concat(chunks);
  assert.equal(bytes.subarray(0, 5).toString(), "%PDF-");
  return bytes;
}

// A successful generation must return to the HTML detail with a separate link,
// and must not even request a PDF as part of the POST/redirect/navigation.
async function generateDocument(page, button, downloadLink, targetHash) {
  const downloads = [];
  const pdfRequests = [];
  const onDownload = event => downloads.push(event.suggestedFilename());
  const onRequest = request => {
    if (request.method() === "GET" && /^\/(?:payment-)?receipts\/\d+$/.test(new URL(request.url()).pathname)) {
      pdfRequests.push(request.url());
    }
  };
  const expected = new URL(page.url());
  expected.hash = targetHash;
  page.on("download", onDownload);
  page.on("request", onRequest);
  try {
    const post = page.waitForResponse(response => response.request().method() === "POST"
      && /^\/(?:payment-)?receipts\/\d+$/.test(new URL(response.url()).pathname));
    await Promise.all([page.waitForURL(expected.href), button.click()]);
    assert.equal((await post).status(), 303);
    await downloadLink.waitFor({ state: "visible" });
    assert.equal(await button.count(), 0, "Generation action must not remain after success");
    assert.deepEqual(pdfRequests, [], "Generation must not make an automatic PDF GET");
    assert.deepEqual(downloads, [], "Generation must not trigger a download");
  } finally {
    page.off("download", onDownload);
    page.off("request", onRequest);
  }
}

export async function checkNarrowRentJourney(page, base, propertyLabel, tenant, checkAccessibility) {
  await page.setViewportSize({ width: 320, height: 640 });
  await page.goto(base.href);
  await checkReflow(page, "dashboard");
  await page.keyboard.press("Tab");
  assert.equal(await page.locator(".skip-link").evaluate(el => el === document.activeElement
    && el.matches(":focus-visible") && getComputedStyle(el).outlineStyle !== "none"), true,
    "The first Tab must visibly focus the skip link");
  await page.keyboard.press("Enter");
  assert.equal(await page.locator("main").evaluate(el => el === document.activeElement), true);
  await page.getByRole("navigation", { name: "Navigation principale" }).getByRole("link", { name: "Biens" }).click();
  await checkReflow(page, "property list");
  await page.getByRole("link").filter({ hasText: propertyLabel }).click();
  await checkReflow(page, "property overview with a long name");
  const tabs = page.getByRole("navigation", { name: "Rubriques du bien" });
  await tabs.getByRole("link", { name: "Locations", exact: true }).click();
  await page.getByRole("heading", { name: tenant, exact: true }).waitFor();
  await checkReflow(page, "lease history with a long tenant name");
  await tabs.getByRole("link", { name: "Loyers", exact: true }).click();
  await checkReflow(page, "rent records");
  await page.getByRole("link", { name: "Détail des paiements" }).click();
  await checkReflow(page, "payment entry");

  // This lease covers exactly May 2024: €901.10 rent + €90.95 charges.
  const reference = "TEST-MOBILE-" + "REFERENCE".repeat(8);
  await payment(page, "420,00", reference, "2024-05-05");
  await page.locator(".correction summary").click();
  await checkReflow(page, "expanded correction controls");
  await checkAccessibility(page, "payment correction");
  const correction = page.locator(".correction form").filter({ hasText: "Montant corrigé" });
  await correction.getByLabel("Montant corrigé").fill("400,00");
  await correction.getByLabel("Motif et justificatif").fill("Vérification du relevé fictif");
  await correction.getByRole("button", { name: "Enregistrer la correction" }).click();
  await page.getByRole("heading", { name: "Historique des corrections" }).waitFor();
  await page.getByText("400,00 €", { exact: true }).first().waitFor();
  const history = page.locator("#payment-history");
  await history.getByText("Reçu à générer", { exact: true }).waitFor();
  assert.equal(await page.locator("#receipt-action").count(), 0, "A partial payment is not a rent receipt");
  await checkReflow(page, "partial payment history with a long bank reference");
  await checkAccessibility(page, "320px partial payment");
  const partialFilename = /^recu-paiement-\d+\.pdf$/;
  const finalFilename = /^quittance-\d+\.pdf$/;
  const partialButton = history.getByRole("button", { name: "Générer le reçu" });
  const partialLink = history.getByRole("link", { name: "Télécharger le reçu" });
  const paymentAnchor = await partialButton.evaluate(el => el.closest(".movement-row").id);
  await generateDocument(page, partialButton, partialLink, paymentAnchor);
  await history.getByText("Reçu généré", { exact: true }).waitFor();
  await checkReflow(page, "generated partial receipt");
  const partialBytes = await pdfFrom(page, partialLink, partialFilename);
  const partialDelivery = history.locator("details[id^=payment-delivery-]");
  const partialDate = await partialDelivery.locator('[name="delivered_on"]').getAttribute("max");
  await partialDelivery.locator('[name="channel"]').selectOption("email");
  await partialDelivery.locator('[name="delivered_on"]').fill(partialDate);
  await partialDelivery.locator('[name="signed"]').selectOption("yes");
  const invalidDelivery = page.waitForResponse(response => response.request().method() === "POST");
  await partialDelivery.getByRole("button", { name: "Enregistrer le suivi du reçu" }).click();
  assert.equal((await invalidDelivery).status(), 400);
  await page.locator("#form-error").waitFor();
  assert.equal(await partialDelivery.locator('[name="channel"]').inputValue(), "email");
  assert.equal(await partialDelivery.locator('[name="delivered_on"]').inputValue(), partialDate);
  assert.equal(await partialDelivery.locator('[name="signed"]').inputValue(), "yes");
  await partialDelivery.locator('[name="channel"]').selectOption("paper");
  await partialDelivery.locator('[name="delivered_on"]').fill(partialDate);
  await partialDelivery.locator('[name="signed"]').selectOption("yes");
  await partialDelivery.getByRole("button", { name: "Enregistrer le suivi du reçu" }).click();
  await history.getByText("Remise enregistrée", { exact: true }).waitFor();
  if (!await partialDelivery.evaluate(element => element.open)) await partialDelivery.locator("summary").click();
  await partialDelivery.getByText(/sur papier/).waitFor();
  await payment(page, "592,05", "TEST-MOBILE-SOLDE", "2024-05-06");
  assert.equal(await page.locator("#payment-form").count(), 0);
  const finalButton = page.getByRole("button", { name: "Générer la quittance" });
  const finalLink = page.locator("#receipt-action").getByRole("link", { name: "Télécharger la quittance" });
  await generateDocument(page, finalButton, finalLink, "receipt-action");
  await history.getByText("Remplacé par la quittance", { exact: true }).waitFor();
  await page.getByRole("heading", { name: "Quittance générée" }).waitFor();
  await checkReflow(page, "generated full receipt");
  await checkAccessibility(page, "320px generated full receipt");
  const delivery = page.locator("#delivery");
  const requested = delivery.locator('[name="requested_on"]');
  const today = await requested.getAttribute("max");
  assert.equal(await requested.inputValue(), "", "No fictitious tenant request is needed for voluntary delivery");
  await delivery.locator('[name="channel"]').selectOption("paper");
  await delivery.locator('[name="delivered_on"]').fill(today);
  await delivery.locator('[name="signed"]').selectOption("yes");
  await delivery.getByRole("button", { name: "Enregistrer le suivi" }).click();
  await delivery.getByText(/sur papier/).waitFor();
  assert.equal(await delivery.getByText(/Demandée le/).count(), 0, "Do not fabricate a request date");
  const finalBytes = await pdfFrom(page, finalLink, finalFilename);
  await page.reload();
  await page.getByRole("heading", { name: "Quittance générée" }).waitFor();
  assert.deepEqual(await pdfFrom(page, history.getByRole("link", { name: "Télécharger le reçu" }), partialFilename), partialBytes);

  await page.getByRole("navigation", { name: "Navigation principale" }).getByRole("link", { name: /Documents/ }).click();
  await checkReflow(page, "archived documents");
  await checkAccessibility(page, "320px archived documents");
  const archived = page.locator(".document-row").filter({ hasText: tenant });
  assert.equal(await archived.count(), 2, "Both documents must remain visible for this tenancy");
  assert.deepEqual(await pdfFrom(page, archived.filter({ has: page.getByRole("heading", { name: /^Quittance ·/ }) }).getByRole("link", { name: "Télécharger la quittance" }), finalFilename), finalBytes);
  assert.deepEqual(await pdfFrom(page, archived.getByRole("link", { name: "Télécharger le reçu" }), partialFilename), partialBytes);
  console.log("320px keyboard, reflow and partial-to-final receipt journey passed");
}
