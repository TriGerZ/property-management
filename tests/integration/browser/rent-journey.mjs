// Browser regression for the packaged app, using the existing disposable lease.
import assert from "node:assert/strict";
import { hasNoHorizontalOverflow } from "./reflow.mjs";

async function checkReflow(page, label, width = 320) {
  // Geometry must describe the styled page, not an earlier committed document.
  await page.waitForLoadState("load");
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
  assert.equal(layout.viewport, width, label + ": use the requested CSS pixels, not a scaled desktop page");
  assert(await hasNoHorizontalOverflow(page, 1), label + ": page or content scrollport overflow " + JSON.stringify(layout));
  assert.deepEqual(layout.outside, [], label + ": controls outside the viewport");
}

// A navigation can commit with its stylesheet still pending. Reproduce that
// exact schedule on the real archive page, without relying on a delay in ms.
async function checkPendingArchiveStylesheet(page) {
  await page.waitForLoadState("load");
  const stylesheet = new URL("/style.css", page.url()).href;
  const { promise: pending, resolve: release } = Promise.withResolvers();
  const hold = async route => {
    await pending;
    await route.continue();
  };
  await page.route(stylesheet, hold, { times: 1 });
  try {
    await Promise.all([
      page.waitForRequest(stylesheet),
      page.reload({ waitUntil: "commit" }),
    ]);
    const property = page.locator("select[name=property]");
    await property.waitFor({ state: "attached" });
    assert(await property.evaluate(control => document.styleSheets.length === 0
      && control.getBoundingClientRect().right > document.documentElement.clientWidth),
      "The held stylesheet must leave the long native select temporarily unstyled");

    // Forward every measurement to the actual browser. Release before a
    // helper that explicitly waits for load, or just after its first real
    // measurement otherwise, reproducing the stale geometry/scrollport race.
    const waitForLoadState = state => {
      release();
      return page.waitForLoadState(state);
    };
    await checkReflow({
      waitForLoadState,
      async evaluate(...args) {
        const measured = await page.evaluate(...args);
        await waitForLoadState("load");
        return measured;
      },
    }, "archived documents");

    // A genuinely overwide control must still fail after load. This temporary
    // DOM-only style is removed even if the negative control fails.
    await property.evaluate(control => { control.style.minWidth = "600px"; });
    try {
      await assert.rejects(checkReflow(page, "overwide archived property filter"),
        /page or content scrollport overflow|controls outside the viewport/);
    } finally {
      await property.evaluate(control => { control.style.removeProperty("min-width"); });
    }
    await checkReflow(page, "archived documents");
  } finally {
    release();
    await page.unroute(stylesheet, hold);
  }
}

// Check actual hit rectangles, not the height of surrounding text or badges.
// This enforces the approved V24 44px mobile target independently of axe.
async function checkDocumentTargets(page, archived, label) {
  for (const width of [320, 390]) {
    await page.setViewportSize({ width, height: 640 });
    await checkReflow(page, `${width}px ${label}`, width);
    const rows = await archived.evaluateAll(records => records.map(row =>
      Array.from(row.querySelectorAll("a[href]")).map(link => {
        const box = link.getBoundingClientRect();
        return { label: link.textContent.trim(), width: box.width, height: box.height,
          top: box.top, bottom: box.bottom, left: box.left, right: box.right };
      })));
    assert.equal(rows.length, 2, label + ": both full and partial archives must be measured");
    assert.deepEqual(rows.map(links => links.length).sort(), [3, 4], label + ": measure every action");
    for (const links of rows) {
      for (const [index, box] of links.entries()) {
        assert(box.width >= 44 && box.height >= 44,
          `${width}px ${label}: ${box.label} target ${box.width}×${box.height} is smaller than 44×44`);
        for (const next of links.slice(index + 1)) {
          assert(box.right <= next.left || next.right <= box.left || box.bottom <= next.top || next.bottom <= box.top,
            `${width}px ${label}: ${box.label} overlaps ${next.label}`);
        }
      }
    }
  }
  await page.setViewportSize({ width: 320, height: 640 });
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
  await page.getByRole("button", { name: "Confirmer les coordonnées historiques" }).click();
  await page.getByText("Coordonnées conservées pour cette échéance").waitFor();

  // Correct one due and undo the fictional typo before the payment journey.
  const dueAmendment = page.locator("#amend-terms");
  await dueAmendment.locator("summary").click();
  await checkReflow(page, "due amendment");
  await checkAccessibility(page, "due amendment");
  await dueAmendment.getByLabel("Loyer hors charges (€)").fill("900,50");
  await dueAmendment.getByLabel("Motif de la rectification").fill("Correction du montant fictif");
  await dueAmendment.getByRole("button", { name: "Enregistrer la rectification" }).click();
  await page.getByRole("heading", { name: "Historique des rectifications de l’échéance" }).waitFor();
  await page.locator("#due-amendments").getByText("Motif : Correction du montant fictif").waitFor();
  await dueAmendment.locator("summary").click();
  assert.equal(await dueAmendment.getByLabel("Loyer hors charges (€)").inputValue(), "900,50");
  await dueAmendment.getByLabel("Loyer hors charges (€)").fill("901,10");
  await dueAmendment.getByLabel("Motif de la rectification").fill("Retour au montant fixture");
  await dueAmendment.getByRole("button", { name: "Enregistrer la rectification" }).click();
  await page.locator("#due-amendments").getByText("Motif : Retour au montant fixture").waitFor();
  const identityAmendment = page.locator("#amend-identity");
  await identityAmendment.locator("summary").click();
  await checkReflow(page, "confirmed identity amendment");
  await checkAccessibility(page, "confirmed identity amendment");
  const originalPostal = await identityAmendment.getByLabel("Adresse postale des locataires").inputValue();
  await identityAmendment.getByLabel("Adresse postale des locataires").fill("Adresse corrigée fictive");
  await identityAmendment.getByLabel("Motif de la rectification").fill("Rectification adresse fictive");
  await identityAmendment.getByRole("button", { name: "Enregistrer les coordonnées" }).click();
  await page.locator("#due-amendments").getByText("Motif : Rectification adresse fictive").waitFor();
  await identityAmendment.locator("summary").click();
  await identityAmendment.getByLabel("Adresse postale des locataires").fill(originalPostal);
  await identityAmendment.getByLabel("Motif de la rectification").fill("Adresse fixture rétablie");
  await identityAmendment.getByRole("button", { name: "Enregistrer les coordonnées" }).click();
  await page.locator("#due-amendments").getByText("Motif : Adresse fixture rétablie").waitFor();

  // This lease covers exactly May 2024: €901.10 rent + €90.95 charges.
  const reference = "TEST-MOBILE-" + "REFERENCE".repeat(8);
  await payment(page, "420,00", reference, "2024-05-05");
  await page.locator(".correction > summary").click();
  await checkReflow(page, "expanded correction controls");
  await checkAccessibility(page, "payment correction");
  const action = page.locator(".correction-action").filter({ hasText: "Rectifier le montant ou la date" });
  assert.equal(await action.locator("form").isVisible(), false, "Choose an action before editing");
  await action.locator("summary").click();
  assert.equal(await page.locator(".correction-action[open]").count(), 1);
  await checkReflow(page, "selected correction action");
  await checkAccessibility(page, "selected correction action");
  const correction = action.locator("form");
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
  const archiveTab = await page.context().newPage();
  await archiveTab.goto(new URL("/", base).href);
  const pendingLink = archiveTab.getByRole("link", { name: "Documents à remettre" });
  assert.equal(await pendingLink.count(), 1);
  await pendingLink.click();
  const pendingRows = archiveTab.locator(".document-row").filter({ hasText: tenant });
  assert.equal(await pendingRows.count(), 1, "Downloading the partial receipt preserves pending delivery");
  await checkAccessibility(archiveTab, "320px pending document deliveries");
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
  // A fresh tab withdraws an erroneous email-consent declaration while the
  // first tab still has a signed email handover ready to submit.
  await partialDelivery.locator('[name="channel"]').selectOption("");
  await partialDelivery.locator('[name="delivered_on"]').fill("");
  await partialDelivery.locator('[name="signed"]').selectOption("");
  await partialDelivery.locator('[name="consent"]').selectOption("yes");
  await partialDelivery.getByRole("button", { name: "Enregistrer le suivi du reçu" }).click();
  const staleRevision = await partialDelivery.locator('[name="delivery_revision"]').inputValue();
  assert.equal(await partialDelivery.locator('[name="consent"]').inputValue(), "yes");
  await partialDelivery.locator('[name="channel"]').selectOption("email");
  await partialDelivery.locator('[name="delivered_on"]').fill(partialDate);
  await partialDelivery.locator('[name="signed"]').selectOption("yes");
  const otherTab = await page.context().newPage();
  try {
    await otherTab.goto(page.url());
    const otherDelivery = otherTab.locator("details[id^=payment-delivery-]");
    assert.equal(await otherDelivery.locator('[name="delivery_revision"]').inputValue(), staleRevision);
    await otherDelivery.locator('[name="consent"]').selectOption("no");
    const saved = otherTab.waitForResponse(response => response.request().method() === "POST");
    await otherDelivery.getByRole("button", { name: "Enregistrer le suivi du reçu" }).click();
    assert.equal((await saved).status(), 303);
    assert.notEqual(await otherDelivery.locator('[name="delivery_revision"]').inputValue(), staleRevision);
  } finally {
    await otherTab.close();
  }
  const staleDelivery = page.waitForResponse(response => response.request().method() === "POST");
  await partialDelivery.getByRole("button", { name: "Enregistrer le suivi du reçu" }).click();
  assert.equal((await staleDelivery).status(), 400);
  await page.locator("#form-error").getByText(/Le suivi de la remise du reçu a changé/).waitFor();
  assert.notEqual(await partialDelivery.locator('[name="delivery_revision"]').inputValue(), staleRevision);
  assert.equal(await partialDelivery.locator('[name="consent"]').inputValue(), "no");
  assert.equal(await partialDelivery.locator('[name="channel"]').inputValue(), "");
  assert.equal(await partialDelivery.locator('[name="delivered_on"]').inputValue(), "");
  assert.equal(await partialDelivery.locator('[name="signed"]').inputValue(), "");
  await checkReflow(page, "stale partial receipt handover recovery");
  await checkAccessibility(page, "320px stale partial receipt handover recovery");
  await partialDelivery.locator('[name="channel"]').selectOption("paper");
  await partialDelivery.locator('[name="delivered_on"]').fill(partialDate);
  await partialDelivery.locator('[name="signed"]').selectOption("yes");
  await partialDelivery.getByRole("button", { name: "Enregistrer le suivi du reçu" }).click();
  await history.getByText("Remise enregistrée", { exact: true }).waitFor();
  if (!await partialDelivery.evaluate(element => element.open)) await partialDelivery.locator("summary").click();
  await partialDelivery.getByText(/sur papier/).waitFor();
  await archiveTab.reload();
  assert.equal(await pendingRows.count(), 0);
  await archiveTab.close();
  // The actual demand and email consent are independent. Withdraw an
  // accidental demand before generating the final receipt, through the visible UI.
  const requestPanel = page.locator("#delivery");
  await requestPanel.locator('[name="requested_on"]').fill(partialDate);
  await requestPanel.locator('[name="consent"]').selectOption("yes");
  await requestPanel.getByRole("button", { name: "Enregistrer le suivi", exact: true }).click();
  await requestPanel.getByText(/Demande déclarée le/).waitFor();
  const requestCorrection = page.locator("#request-correction");
  await requestCorrection.locator("summary").click();
  await requestCorrection.locator('[name="requested_on"]').fill("");
  await requestCorrection.getByLabel("Motif de la rectification").fill("Demande saisie par erreur");
  const invalidRetraction = page.waitForResponse(response => response.request().method() === "POST");
  await requestCorrection.getByRole("button", { name: "Enregistrer la rectification" }).click();
  assert.equal((await invalidRetraction).status(), 400);
  await page.locator("#form-error").waitFor();
  assert.equal(await requestCorrection.getByLabel("Motif de la rectification").inputValue(), "Demande saisie par erreur");
  assert.equal(await requestCorrection.locator('[name="requested_on"]').inputValue(), "");
  await checkReflow(page, "pre-issue request correction controls");
  await checkAccessibility(page, "320px pre-issue request correction");
  await requestCorrection.getByLabel(/Confirmer que la demande a été saisie par erreur/).check();
  await requestCorrection.getByRole("button", { name: "Enregistrer la rectification" }).click();
  await requestPanel.locator(":scope > p").filter({ hasText: /Aucune demande enregistrée · Accord pour courriel recueilli/ }).waitFor();
  const requestHistory = page.locator("#request-history");
  await requestHistory.locator("summary").click();
  await requestHistory.getByText("Motif : Demande saisie par erreur").waitFor();
  await checkReflow(page, "request correction history");
  await checkAccessibility(page, "320px request correction history");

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
  await checkPendingArchiveStylesheet(page);
  await checkAccessibility(page, "320px archived documents");
  const archived = page.locator(".document-row").filter({ hasText: tenant });
  assert.equal(await archived.count(), 2, "Both documents must remain visible for this tenancy");
  assert.deepEqual(await pdfFrom(page, archived.filter({ has: page.getByRole("heading", { name: /^Quittance ·/ }) }).getByRole("link", { name: "Télécharger la quittance" }), finalFilename), finalBytes);
  assert.deepEqual(await pdfFrom(page, archived.getByRole("link", { name: "Télécharger le reçu" }), partialFilename), partialBytes);
  const deliveryFilter = page.locator('[name="delivery"]');
  for (const [status, count] of [["pending", 0], ["delivered", 2], ["superseded", 1], ["all", 2]]) {
    await deliveryFilter.selectOption(status);
    await page.getByRole("button", { name: "Appliquer les filtres" }).click();
    assert.equal(await archived.count(), count);
  }
  const fullArchive = archived.filter({ has: page.getByRole("heading", { name: /^Quittance ·/ }) });
  const partialArchive = archived.filter({ has: page.getByRole("heading", { name: /^Reçu de paiement ·/ }) });
  await checkDocumentTargets(page, archived, "archived documents");
  assert.deepEqual(await pdfFrom(page, partialArchive.getByRole("link", { name: "Télécharger la quittance" }), finalFilename), finalBytes);
  const archiveUrl = page.url();
  for (const [row, name, hash] of [
    [fullArchive, "Suivi de la remise", /^#delivery$/],
    [partialArchive, "Suivi de la remise du reçu", /^#payment-delivery-\d+$/],
    [partialArchive, "Corrections du reçu", /^$/],
  ]) {
    const link = row.getByRole("link", { name, exact: true });
    const destination = new URL(await link.getAttribute("href"), base);
    assert.match(destination.hash, hash);
    await link.click();
    await page.waitForURL(destination.href);
    if (destination.hash) {
      await page.locator(destination.hash).waitFor({ state: "visible" });
    } else {
      await page.getByRole("heading", { name: "Reçu · corrections" }).waitFor();
    }
    await page.goto(archiveUrl);
  }
  await fullArchive.getByRole("link", { name: "Corrections de la quittance" }).click();
  await checkReflow(page, "document correction controls");
  await checkAccessibility(page, "320px document correction");
  const correctionForm = page.locator("form").filter({ has: page.getByRole("button", { name: "Enregistrer la déclaration corrigée" }) });
  await correctionForm.getByLabel("Motif de la correction").fill("Remise saisie par erreur");
  // The earlier pre-issue correction deliberately preserved email consent.
  // Declaring an email handover without consent must still be rejected.
  await correctionForm.getByLabel("Accord explicite pour le courriel").selectOption("no");
  await correctionForm.getByLabel("Remise effective").selectOption("email");
  const rejected = page.waitForResponse(r => r.request().method() === "POST");
  await correctionForm.getByRole("button", { name: "Enregistrer la déclaration corrigée" }).click();
  assert.equal((await rejected).status(), 400);
  await page.locator("#form-error").waitFor();
  assert.equal(await correctionForm.getByLabel("Motif de la correction").inputValue(), "Remise saisie par erreur");
  await correctionForm.getByLabel("Remise effective").selectOption("");
  await correctionForm.getByLabel("Date de remise réelle").fill("");
  await correctionForm.getByLabel("Signature avant remise").selectOption("");
  await correctionForm.getByRole("button", { name: "Enregistrer la déclaration corrigée" }).click();
  await page.getByText(/^Avant : Remise signée/).waitFor();
  await page.getByText(/^Après : Remise non déclarée/).waitFor();
  assert.deepEqual(await pdfFrom(page, page.getByRole("link", { name: "Télécharger le PDF original" }), finalFilename), finalBytes);
  await page.getByLabel("Erreur à rectifier").fill("Nom à vérifier");
  await page.getByRole("button", { name: "Signaler une rectification nécessaire" }).click();
  await page.getByText(/Rectification à effectuer hors application/).waitFor();
  await page.getByLabel("Motif de l’abandon après vérification").fill("Signalement fictif erroné");
  await page.getByRole("button", { name: "Abandonner la rectification signalée" }).click();
  await page.getByText("Rectification abandonnée après vérification", { exact: true }).waitFor();
  assert.equal(await page.getByText(/Rectification à effectuer hors application/).count(), 0);
  await page.getByLabel("Erreur à rectifier").fill("Nom à vérifier");
  await page.getByRole("button", { name: "Signaler une rectification nécessaire" }).click();
  await page.getByText(/Rectification à effectuer hors application/).waitFor();
  await checkReflow(page, "external rectification form");
  await checkAccessibility(page, "320px external rectification");
  await page.getByRole("navigation", { name: "Navigation principale" }).getByRole("link", { name: "Accueil" }).click();
  assert.match(await page.locator("main").textContent(), /Document à rectifier/);
  const target = page.locator("a[href^='/documents/quittance/'][href$='/correction']").first();
  await page.goto(new URL(await target.getAttribute("href"), base).href);
  await page.getByLabel("Date réelle du document rectificatif").fill(today);
  await page.getByLabel("Référence du document rectificatif").fill("JUSTIFICATIF-FICTIF");
  await page.getByLabel("Motif ou précision").fill("Document extérieur conservé");
  await page.getByRole("button", { name: "Enregistrer le justificatif de rectification" }).click();
  await page.getByText(/Le document ci-dessous est toujours l’original/).waitFor();
  await page.getByText(/JUSTIFICATIF-FICTIF/).waitFor();
  await page.getByText(/PDF rectificatif non archivé/).waitFor();
  const rectifiedBytes = Buffer.concat([finalBytes, Buffer.from("\n")]);
  await page.getByLabel("PDF rectificatif vérifié").setInputFiles({ name: "rectificatif-fictif.pdf", mimeType: "application/pdf", buffer: rectifiedBytes });
  await page.getByLabel("Je confirme que ce fichier").check();
  await page.getByRole("button", { name: "Archiver le PDF rectificatif" }).click();
  await page.getByText("PDF rectificatif archivé séparément.").waitFor();
  assert.deepEqual(await pdfFrom(page, page.getByRole("link", { name: "Télécharger le PDF rectificatif", exact: true }), /^rectificatif-\d+\.pdf$/), rectifiedBytes);
  await page.getByLabel("Remise effective du rectificatif").selectOption("paper");
  await page.getByLabel("Date de remise du rectificatif").fill(today);
  await page.getByLabel("Signature du rectificatif avant remise").selectOption("yes");
  await page.getByLabel("Motif et preuve de remise").fill("Remise fictive vérifiée");
  await page.getByRole("button", { name: "Enregistrer la remise du rectificatif" }).click();
  await page.getByText(/Remise du rectificatif · déclaration/).waitFor();
  assert.deepEqual(await pdfFrom(page, page.getByRole("link", { name: "Télécharger le PDF original" }), finalFilename), finalBytes);
  for (const [status, count] of [["pending", 0], ["rectified", 1]]) {
    await page.goto(new URL(`/documents?delivery=${status}&search=${encodeURIComponent(tenant)}`, base).href);
    assert.equal(await archived.count(), count);
  }
  // Other integration journeys may have archived unrelated receipts already.
  await page.goto(new URL(`/documents?search=${encodeURIComponent(tenant)}`, base).href);
  await page.getByText("Original · rectification extérieure déclarée", { exact: true }).waitFor();
  assert.equal(await page.locator(".document-row").filter({ hasText: tenant }).getByRole("link", { name: "Télécharger la quittance", exact: true }).count(), 0);
  await page.locator(".document-row").filter({ hasText: tenant }).getByRole("link", { name: "Télécharger le PDF original", exact: true }).waitFor();
  // The longer correction cross-link replaces the partial receipt's link to
  // the original quittance, and must remain usable without horizontal overflow.
  await checkDocumentTargets(page, archived, "rectified archive");
  await partialArchive.getByRole("link", { name: "Suivre la rectification de la quittance originale" }).click();
  await page.getByRole("heading", { name: "Quittance · corrections" }).waitFor();
  await page.getByText(/Le document ci-dessous est toujours l’original/).waitFor();
  console.log("320/390px document targets, keyboard, reflow and partial-to-final receipt journey with correction evidence passed");
}

export async function checkPartialProposalJourney(browser, base, property, checkAccessibility) {
  // Read the application business date and verify its Paris calendar. Do not
  // independently assume the runner's UTC date is today's lease boundary.
  const parisDay = () => {
    const parts = new Intl.DateTimeFormat("en-CA", { timeZone: "Europe/Paris", year: "numeric", month: "2-digit", day: "2-digit" }).formatToParts(new Date());
    const field = type => parts.find(part => part.type === type).value;
    return `${field("year")}-${field("month")}-${field("day")}`;
  };
  const before = parisDay();
  const dayPage = await fetch(new URL(`/properties/${property}/lease`, base));
  assert.equal(dayPage.status, 200);
  const today = (await dayPage.text()).match(/data-today="(\d{4}-\d{2}-\d{2})"/)?.[1];
  assert([before, parisDay()].includes(today), "The application business date must use Europe/Paris");
  const day = new Date(today + "T12:00:00Z");
  const monthDays = new Date(Date.UTC(day.getUTCFullYear(), day.getUTCMonth() + 1, 0)).getUTCDate();
  const response = await fetch(new URL("/leases", base), {
    method: "POST", redirect: "manual", headers: { Origin: base.origin },
    body: new URLSearchParams({
      id: "0", property_id: property, tenant_name: "Locataire fictif prorata", tenant_email: "",
      kind: "empty", charge_type: "provisions", due_day: "1", rent: "3100", charges: "310",
      deposit: "0", start_on: today, end_on: today,
    }),
  });
  assert.equal(response.status, 303);
  const context = await browser.newContext({ javaScriptEnabled: false, viewport: { width: 390, height: 844 } });
  try {
    const page = await context.newPage();
    await page.goto(new URL(`/properties/${property}/rent`, base).href);
    const proposal = page.locator(".pending-period");
    assert.equal(await proposal.count(), 1);
    assert.match(await proposal.textContent(), /Proposition modifiable/);
    const cents = Math.floor((310000 + Math.floor(monthDays / 2)) / monthDays);
    const expected = String(Math.floor(cents / 100)) + "," + String(cents % 100).padStart(2, "0");
    assert.equal(await proposal.getByLabel("Loyer (€)").inputValue(), expected);
    assert.equal(await proposal.getByLabel("Mode des charges").inputValue(), "provisions");
    assert.equal(await proposal.getByLabel("Échéance").inputValue(), today);
    assert.equal(await page.locator(".rent-table tbody tr").count(), 0, "Suggestion is not an issued due");
    const axeContext = await browser.newContext({ viewport: { width: 390, height: 844 } });
    try {
      const accessible = await axeContext.newPage();
      await accessible.goto(new URL(`/properties/${property}/rent`, base).href);
      await checkAccessibility(accessible, "Partial proposal");
    } finally { await axeContext.close(); }
    const charges = await proposal.getByLabel("Charges (€)").inputValue();
    const [whole, fraction] = charges.split(",");
    const total = (42 + Number(whole)) + "," + fraction;
    await proposal.getByLabel("Loyer (€)").fill("42");
    const posted = page.waitForResponse(r => r.request().method() === "POST" && new URL(r.url()).pathname === "/partial");
    await proposal.getByRole("button", { name: "Confirmer la période" }).click();
    assert.equal((await posted).status(), 303);
    await page.goto(new URL(`/properties/${property}/rent`, base).href);
    assert.equal(await page.locator(".pending-period").count(), 0);
    assert((await page.locator(".rent-table tbody tr").textContent()).includes(total));
    // Native details action chooser works even without application JavaScript.
    const link = page.locator(".rent-table a[href^='/rent/']").first();
    await page.goto(new URL(await link.getAttribute("href"), base).href);
    await payment(page, "1000", "UX-NOJS-REFUND", today);
    const correction = page.locator(".correction");
    await correction.locator(":scope > summary").click();
    const refund = correction.locator(".correction-action").filter({ hasText: "Enregistrer un remboursement effectué" });
    assert.equal(await refund.locator("form").isVisible(), false);
    await refund.locator("summary").click();
    assert.equal(await refund.getByLabel("Date réelle du remboursement").inputValue(), "");
    assert.equal(await correction.locator(".correction-action[open]").count(), 1);
    await refund.getByLabel("Excédent déjà remboursé").fill("1");
    await refund.getByLabel("Date réelle du remboursement").fill(today);
    await refund.getByLabel("Motif et justificatif").fill("Remboursement fictif");
    await refund.getByRole("button", { name: "Confirmer le remboursement" }).click();
    await page.getByRole("heading", { name: "Historique des corrections" }).waitFor();
    assert.match(await page.locator("main").textContent(), /Date réelle du remboursement/);
  } finally { await context.close(); }
}
