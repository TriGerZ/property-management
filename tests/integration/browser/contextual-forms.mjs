import assert from "node:assert/strict";
import { hasNoHorizontalOverflow } from "./reflow.mjs";

/** Contextual forms keep declarations separate from known lease facts. */
export async function checkContextualForms(browser, base, checkAccessibility) {
  const post = (page, path) => page.waitForResponse(response =>
    response.request().method() === "POST" && new URL(response.url()).pathname === path);
  const noOverflow = hasNoHorizontalOverflow;
  for (const width of [320, 390]) {
    const context = await browser.newContext({ viewport: { width, height: 844 }, isMobile: true, hasTouch: true });
    try {
      const page = await context.newPage();
      await page.goto(new URL("/properties/new", base).href);
      const property = page.locator("#property-editor");
      const field = name => property.locator('[name="' + name + '"]');
      const label = "Bien contextuel fictif " + width;
      assert.equal(await field("landlord_name").isVisible(), false);
      await field("label").fill(label);
      await field("address").fill("Rue Fictive");
      await field("ownership").selectOption("sci");
      assert.equal(await field("use_profile").inputValue(), "false");
      assert.equal(await field("landlord_name").isVisible(), true);
      assert.equal(await field("landlord_name").evaluate(input => input.required), true);
      await field("landlord_name").fill("SCI fictive");
      await field("landlord_address").fill("Adresse fictive de la SCI");
      await checkAccessibility(page, "property SCI " + width);
      const saved = post(page, "/properties");
      await property.getByRole("button", { name: "Enregistrer le bien" }).click();
      assert.equal((await saved).status(), 303);
      await page.waitForURL(/\/properties\/\d+\/overview$/);
      const id = new URL(page.url()).pathname.split("/")[2];

      // An exact name/address match requires deliberate confirmation;
      // another identical submission after confirmation is stale.
      await page.goto(new URL("/properties/new", base).href);
      await field("label").fill(label);
      await field("address").fill("Rue Fictive");
      const duplicate = post(page, "/properties");
      await property.getByRole("button", { name: "Enregistrer le bien" }).click();
      assert.equal((await duplicate).status(), 409);
      await page.getByRole("heading", { name: "Bien similaire déjà enregistré" }).waitFor();
      await checkAccessibility(page, "property duplicate confirmation " + width);
      assert(await noOverflow(page));
      const confirmationValues = await page.locator("form").evaluate(form => Object.fromEntries(new FormData(form)));
      const confirmed = post(page, "/properties");
      await page.getByRole("button", { name: "Enregistrer quand même" }).click();
      assert.equal((await confirmed).status(), 303);
      await page.waitForURL(/\/properties\/\d+\/overview$/);
      assert.notEqual(new URL(page.url()).pathname.split("/")[2], id);
      const replay = await page.request.post(new URL("/properties", base).href,
        { form: confirmationValues, headers: { Origin: base.origin }, maxRedirects: 0 });
      assert.equal(replay.status(), 409, "a stale confirmation cannot create another identical property");

      await page.goto(new URL("/properties/" + id + "/lease", base).href);
      const wizard = page.locator("#wizard");
      const leaseField = name => wizard.locator('[name="' + name + '"]');
      await leaseField("tenant_name").fill("Locataire contextuel fictif");
      await wizard.getByRole("button", { name: "Continuer" }).click();
      await leaseField("kind").selectOption("empty");
      await leaseField("qualifying_share").selectOption("yes");
      await leaseField("kind").selectOption("furnished");
      assert.equal(await leaseField("qualifying_share").isVisible(), false);
      assert.equal(await leaseField("qualifying_share").inputValue(), "");
      // The notice evidence applies to an ordinary unfurnished lease, not
      // to a furnished one. Exercise both branches across the viewports.
      const furnished = width === 320;
      if (!furnished) {
        await leaseField("kind").selectOption("empty");
        assert.equal(await leaseField("qualifying_share").isVisible(), true);
      }
      await leaseField("start_on").fill("2024-05-01");
      await leaseField("end_on").fill("2024-05-31");
      await leaseField("tracking_mode").selectOption("start");
      await wizard.getByRole("button", { name: "Continuer" }).click();
      await leaseField("rent").fill("750");
      await leaseField("charges").fill("50");
      await leaseField("charge_type").selectOption(furnished ? "flat" : "provisions");
      await leaseField("due_day").fill("5");
      const ordinaryCap = furnished ? 1500 : 750;
      for (const [advance, cap, help] of [
        ["", ordinaryCap, "Plafond maximal d’origine (périodicité à vérifier) : "],
        ["2", ordinaryCap, "Plafond ordinaire d’origine : "],
        ["3", 0, "Plafond ordinaire d’origine : "],
      ]) {
        await leaseField("advance_months").selectOption(advance);
        assert.equal(await page.locator("#deposit-help").textContent(), help + cap + ",00 €.");
        await leaseField("deposit").fill(cap + ".01");
        assert.equal(await leaseField("deposit").evaluate(input => input.validity.valid), false);
        await leaseField("deposit").fill(String(cap));
        assert.equal(await leaseField("deposit").evaluate(input => input.validity.valid), true);
      }
      await leaseField("advance_months").selectOption("1");
      await leaseField("deposit").fill(ordinaryCap + ".01");
      assert.match(await page.locator("#deposit-help").textContent(), new RegExp(ordinaryCap + ",00"));
      assert.equal(await leaseField("deposit").evaluate(input => input.validity.valid), false);
      await leaseField("deposit").fill(String(ordinaryCap));
      await wizard.getByRole("button", { name: "Vérifier" }).click();
      const leaseSaved = post(page, "/leases");
      await wizard.getByRole("button", { name: "Enregistrer le bail" }).click();
      assert.equal((await leaseSaved).status(), 303);
      await page.waitForURL(new URL("/properties/" + id + "/leases", base).href);
      // A completed SCI lease is reviewed only after the property's
      // current ownership was changed to individual. That context must
      // never select an historical lessor type without a declaration.
      await page.goto(new URL("/properties/" + id + "/edit", base).href);
      await field("ownership").selectOption("personal");
      await field("use_profile").selectOption("true");
      const ownershipSaved = post(page, "/properties");
      await property.getByRole("button", { name: "Enregistrer le bien" }).click();
      assert.equal((await ownershipSaved).status(), 303);
      await page.goto(new URL("/properties/" + id + "/leases", base).href);
      await page.getByRole("link", { name: "Obligations du bail" }).click();
      const reviewUrl = page.url();
      const review = page.locator("#lease-review-questions");
      const answer = name => review.locator('[name="' + name + '"]');
      assert.equal(await page.getByRole("navigation", { name: "Navigation principale" }).count(), 1);
      assert.equal(await page.locator(".review-section[open]").count(), 0);
      assert.match(await page.locator(".review-context").textContent(), furnished ? /1500|1.?500/ : /750/);
      assert.equal(await answer("received").inputValue(), "", "actual deposit receipt must not be inferred");
      assert.equal(await answer("lessor").inputValue(), "", "historical lessor type must not be inferred");
      await review.locator("summary").filter({ hasText: "Diagnostics" }).click();
      await answer("built").fill("2000");
      assert.equal(await answer("lead_issued").isVisible(), false);
      await answer("gas").selectOption("yes");
      assert.equal(await answer("gas_on").isVisible(), true);
      await answer("gas_issued").fill("2024-01-01");
      await answer("gas").selectOption("no");
      assert.equal(await answer("gas_issued").isVisible(), false);
      assert.equal(await answer("gas_issued").isDisabled(), true);
      await checkAccessibility(page, "conditional diagnostic " + width);
      assert(await noOverflow(page));
      await review.locator("summary").filter({ hasText: "Congé, départ" }).click();
      assert.equal(await answer("proof_NoticeInformation").isVisible(), false);
      await answer("notice").selectOption("yes");
      if (furnished) {
        assert.equal(await answer("proof_NoticeInformation").count(), 0, "the notice attachment does not apply to a furnished lease");
      } else {
        assert.equal(await answer("proof_NoticeInformation").isVisible(), true, "the notice attachment must reveal for an applicable lease");
      }
      await answer("leaving").selectOption("yes");
      await answer("deductions").fill("10");
      assert.equal(await answer("proof_DeductionProof").isVisible(), true);
      await checkAccessibility(page, "conditional departure " + width);
      const reviewSaved = post(page, new URL(reviewUrl).pathname);
      await review.getByRole("button", { name: "Enregistrer le contrôle" }).click();
      assert.equal((await reviewSaved).status(), 303);
      await page.waitForURL(reviewUrl);
      assert.equal(await answer("lessor").inputValue(), "", "an unrelated save must not declare the lessor type");
      await review.locator("summary").filter({ hasText: "Diagnostics" }).click();
      assert.equal(await answer("gas").inputValue(), "no");
      await answer("gas").selectOption("yes");
      assert.equal(await answer("gas_issued").inputValue(), "", "inapplicable submitted report must not survive as evidence");

      // All server-rendered controls remain available without script;
      // stale inapplicable answers are removed on save, not treated as proof.
      const fallback = await browser.newContext({ javaScriptEnabled: false });
      try {
        const noJs = await fallback.newPage();
        await noJs.goto(reviewUrl);
        const noJsReview = noJs.locator("#lease-review-questions");
        await noJsReview.locator("summary").filter({ hasText: "Diagnostics" }).click();
        const gasReport = noJsReview.locator('[name="gas_issued"]');
        assert.equal(await gasReport.isVisible(), true);
        await gasReport.fill("2024-01-01");
        const response = post(noJs, new URL(reviewUrl).pathname);
        await noJsReview.getByRole("button", { name: "Enregistrer le contrôle" }).click();
        assert.equal((await response).status(), 303);
      } finally { await fallback.close(); }
      await page.goto(reviewUrl);
      await review.locator("summary").filter({ hasText: "Diagnostics" }).click();
      await answer("gas").selectOption("yes");
      assert.equal(await answer("gas_issued").inputValue(), "");
      // The key date lives on the lease, and verified deposit follow-up
      // does not require the user to enter it again in the review.
      await page.goto(new URL("/properties/" + id + "/leases", base).href);
      await page.getByRole("link", { name: "Historique des échéances retirées" }).click();
      await page.getByRole("heading", { name: "Aucune échéance retirée" }).waitFor();
      await checkAccessibility(page, "read-only financial history " + width);
      assert(await noOverflow(page));
      await page.getByRole("link", { name: /Locations ·/ }).click();
      await page.getByRole("link", { name: "Modifier le bail" }).click();
      await wizard.getByRole("button", { name: "Continuer" }).click();
      await leaseField("keys_returned_on").fill("2024-05-31");
      await wizard.getByRole("button", { name: "Continuer" }).click();
      await wizard.getByRole("button", { name: "Vérifier" }).click();
      const keySave = post(page, "/leases");
      await wizard.getByRole("button", { name: "Enregistrer le bail" }).click();
      assert.equal((await keySave).status(), 303);
      const depositHref = new URL(reviewUrl).pathname + "#review-group-6";
      for (const month of ["2024-05", "2025-02"]) {
        await page.goto(new URL("/?month=" + month, base).href);
        const verification = page.locator('.task-row').filter({
          has: page.locator('a[href="' + depositHref + '"]')
        });
        assert.equal(await verification.count(), 1);
        assert.match(await verification.textContent(), /Dépôt à vérifier/);
        assert.doesNotMatch(await verification.textContent(), /€|délai/);
      }
      const depositLink = page.locator('a[href="' + depositHref + '"]');
      if (!(await depositLink.isVisible())) {
        await page.locator(".task-overflow summary").click();
      }
      await checkAccessibility(page, "deposit verification action " + width);
      assert(await noOverflow(page));
      await depositLink.click();
      await page.waitForURL(new URL(depositHref, base).href);
      assert.equal(await answer("keys").count(), 0, "the review has no second key-date field");
      assert.match(await page.locator(".review-context").textContent(), /31\/05\/2024/);
      assert.equal(await review.locator("#review-group-6").evaluate(details => details.open), true);
      assert.match(await review.locator("#review-group-6").textContent(), /Aucun montant ni délai ne sont présumés/);
      await answer("same").selectOption("yes");
      await answer("received").fill("100");
      await answer("deductions").fill("0");
      await answer("deposit_state").selectOption("pending");
      const depositPending = post(page, new URL(reviewUrl).pathname);
      await review.getByRole("button", { name: "Enregistrer le contrôle" }).click();
      assert.equal((await depositPending).status(), 303);
      await page.waitForURL(reviewUrl);
      await page.getByText("Solde déclaré restant dû.", { exact: false }).first().waitFor();
      await checkAccessibility(page, "verified deposit reminder " + width);
      assert(await noOverflow(page));
      await answer("deposit_state").selectOption("returned");
      await answer("deposit_returned_on").fill("2024-06-15");
      await answer("deposit_returned_amount").fill("100");
      await answer("deposit_reference").fill("Virement fictif");
      const depositComplete = post(page, new URL(reviewUrl).pathname);
      await review.getByRole("button", { name: "Enregistrer le contrôle" }).click();
      assert.equal((await depositComplete).status(), 303);
      await page.waitForURL(reviewUrl);
      await page.goto(new URL("/", base).href);
      assert.equal(await page.locator('a[href="' + new URL(reviewUrl).pathname + '#review-group-6"]').count(), 0);
      console.log("Contextual forms passed: " + width + "px");
    } finally { await context.close(); }
  }
}
