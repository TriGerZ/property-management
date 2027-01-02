// Run against its own empty disposable packaged integration database.
import assert from "node:assert/strict";
import { hasNoHorizontalOverflow } from "./reflow.mjs";
import { chromium, webkit } from "playwright";
import AxeBuilder from "@axe-core/playwright";
import { checkNarrowRentJourney, checkPartialProposalJourney } from "./rent-journey.mjs";
import { checkFormRecovery } from "./form-recovery.mjs";
import { checkContextualForms } from "./contextual-forms.mjs";
import { checkTargetVerification } from "./target-verification.mjs";
import { checkMobileNavigation } from "./mobile-nav.mjs";

const rawBase = process.env.TEST_BASE_URL;
const token = process.env.INTEGRATION_TEST_TOKEN;
assert(rawBase && token, "Set TEST_BASE_URL and INTEGRATION_TEST_TOKEN for a disposable integration stack");
const base = new URL(rawBase);
assert(
  base.protocol === "http:" && ["localhost", "127.0.0.1"].includes(base.hostname)
    && base.pathname === "/" && !base.username && !base.password && !base.search && !base.hash,
  "TEST_BASE_URL must be a loopback HTTP origin",
);
const guard = await fetch(new URL("/integration-check", base), {
  headers: { "X-Integration-Test-Token": token },
  redirect: "manual",
  signal: AbortSignal.timeout(10_000),
});
assert.equal(guard.status, 200, "Disposable integration guard rejected the test target");
assert.equal(await guard.text(), "property-management:disposable-empty",
  "The browser suite requires its own empty database");

const initialProfile = await fetch(new URL("/settings", base), { signal: AbortSignal.timeout(10_000) });
const initialProfileVersion = /name="profile_version" value="([^"]+)"/.exec(await initialProfile.text())?.[1];
assert.equal(initialProfileVersion, "new");
const settings = await fetch(new URL("/settings", base), {
  method: "POST",
  headers: { Origin: base.origin },
  body: new URLSearchParams({
    name: "Bailleur fictif navigateur", address: "2 rue Fictive", email: "",
    phone: "", receipt_city: "Ville Fictive", profile_version: initialProfileVersion,
  }),
  redirect: "manual",
  signal: AbortSignal.timeout(10_000),
});
assert.equal(settings.status, 303, "Seed only the fictional browser-suite owner");

async function checkAccessibility(page, label) {
  // Automated WCAG checks detect common barriers, not full WCAG conformance.
  const results = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa", "wcag22a"])
    .analyze();
  assert.equal(results.violations.length, 0,
    label + ": " + JSON.stringify(results.violations.map(({ id, impact, nodes }) => ({
      id, impact, elements: nodes.map(node => node.target),
    }))));
  console.log(`Automated accessibility checks passed: ${label}`);
}

async function createProperty(name) {
  const response = await fetch(new URL("/properties", base), {
    method: "POST",
    headers: { Origin: base.origin },
    body: new URLSearchParams({
      id: "0", label: name, address: "1 rue Fictive", kind: "Studio",
      surface: "30", rooms: "1", ownership: "personal",
    }),
    redirect: "manual",
    signal: AbortSignal.timeout(10_000),
  });
  assert.equal(response.status, 303, "Create the dedicated fictional browser-test property");
  const location = response.headers.get("location") ?? "";
  const match = /^\/properties\/(\d+)\/overview$/.exec(location);
  assert(match, "Property creation must return its actual generated identifier");
  return match[1];
}

async function exerciseWizard(browser, name, viewport, isMobile) {
  const propertyLabel = isMobile
    ? "Résidence fictive du Parc · " + "LongueRéférence".repeat(4)
    : "Bien fictif navigateur " + name;
  const property = await createProperty(propertyLabel);
  const tenant = isMobile ? "Locataire fictif " + "NomComposé".repeat(5) : "Locataire fictif " + name;
  const context = await browser.newContext({ viewport, isMobile, hasTouch: isMobile, deviceScaleFactor: 1 });
  try {
    const page = await context.newPage();
    page.setDefaultTimeout(10_000);
    const errors = [];
    page.on("pageerror", error => errors.push(error.message));
    await page.goto(new URL(`/properties/${property}/lease`, base).href);
    const wizard = page.locator("#wizard");
    const steps = wizard.locator(":scope > section");
    const input = name => wizard.locator(`[name="${name}"]`);
    const next = wizard.locator('button[type="button"]').nth(1);
    const back = wizard.getByRole("button", { name: "Retour", exact: true });
    const save = wizard.locator('button[type="submit"]');
    const review = wizard.locator("#review");
    const output = wizard.locator("output");
    const assertStep = async index => {
      await steps.nth(index).waitFor({ state: "visible" });
      assert.equal(await steps.count(), 4);
      assert.equal(await steps.filter({ visible: true }).count(), 1);
      assert.equal(await save.isVisible(), index === 3);
    };
    const focused = field => field.evaluate(element => element === document.activeElement);
    const valid = field => field.evaluate(element => element.validity.valid);

    await assertStep(0);
    await checkAccessibility(page, name + " lease step 1");
    // Empty required fields cannot advance; Enter advances a completed step.
    await input("tenant_name").press("Enter");
    await assertStep(0);
    await input("tenant_name").fill(tenant);
    await input("tenant_name").press("Enter");
    await assertStep(1);
    assert(await focused(input("kind")), "Focus must follow the visible step");
    await checkAccessibility(page, name + " lease step 2");
    await back.click();
    await assertStep(0);
    assert(await focused(input("tenant_name")), "Back must restore focus");
    assert.equal(await input("tenant_name").inputValue(), tenant);
    await next.click();
    await assertStep(1);

    await input("kind").selectOption("furnished");
    await input("start_on").fill("2024-05-01");
    await input("end_on").fill("2024-04-30");
    assert.equal(await input("end_on").getAttribute("min"), "2024-05-01");
    assert.equal(await valid(input("end_on")), false);
    await next.click();
    await assertStep(1);
    await input("end_on").fill("2024-05-31");
    assert(await valid(input("end_on")));
    assert.equal(await valid(input("tracking_mode")), false, "Past periods require an explicit financial tracking choice");
    await input("tracking_mode").selectOption("start");
    await next.click();
    await assertStep(2);
    assert(await focused(input("rent")), "Focus must move to rent");
    await checkAccessibility(page, name + " lease step 3");

    await input("charges").fill("90.95");
    await input("charge_type").selectOption("provisions");
    await input("due_day").fill("5");
    await input("deposit").fill("900,10");
    await input("rent").fill("1000000000.01");
    assert.equal(await valid(input("rent")), false, "Reject amounts above the server maximum");
    assert.equal(await output.textContent(), "—");
    await next.click();
    await assertStep(2);
    await input("rent").fill("900,101");
    assert.equal(await valid(input("rent")), false, "Reject fractional cents");
    assert.equal(await output.textContent(), "—");
    await input("rent").fill("0");
    await input("charges").fill("0");
    assert.equal(await valid(input("rent")), false, "Zero monthly rent plus charges cannot advance");
    await next.click();
    await assertStep(2);
    await input("rent").fill("900,10");
    await input("charges").fill("90.95");
    assert.equal(await output.textContent(), "991,05 €");
    assert(await valid(input("rent")));
    await next.click();
    await assertStep(3);
    assert(await focused(steps.nth(3).locator("h3")), "Focus must land on the review heading");
    assert.match(await review.textContent(), /Total mensuel · 991,05 €/);
    assert((await review.textContent()).includes(tenant));
    await back.click();
    await assertStep(2);
    assert.equal(await input("charges").inputValue(), "90.95");
    await input("rent").fill("901,10");
    assert.equal(await output.textContent(), "992,05 €");
    await next.click();
    await assertStep(3);
    const reviewed = await review.textContent();
    assert.equal(reviewed.match(/Total mensuel · 992,05 €/g)?.length, 1);
    await checkAccessibility(page, name + " lease review");
    assert(!reviewed.includes("991,05 €"), "Review must reflect the edited amount");
    assert(await hasNoHorizontalOverflow(page),
      "Wizard must not overflow the viewport horizontally");

    const destination = new URL(`/properties/${property}/leases`, base).href;
    const saved = page.waitForResponse(response =>
      response.request().method() === "POST" && new URL(response.url()).pathname === "/leases");
    await Promise.all([page.waitForURL(destination), save.click()]);
    assert.equal((await saved).status(), 303, "Valid browser form must persist a lease");
    const lease = page.locator(".lease-card").filter({ hasText: tenant });
    assert.equal(await lease.count(), 1);
    assert.match(await lease.textContent(), /901,10 €/);
    assert.match(await lease.textContent(), /90,95 €/);
    await page.reload();
    assert.equal(await lease.count(), 1, "Lease must persist after a reload");
    await checkAccessibility(page, name + " lease history");
    await lease.getByRole("link", { name: "Obligations du bail" }).click();
    await page.getByRole("heading", { name: "Obligations du bail" }).waitFor();
    await page.locator("summary").filter({ hasText: "Travaux, accès" }).click();
    await page.locator('[name="repair"]').selectOption("major");
    await page.locator('[name="days"]').fill("22");
    await page.locator('[name="access"]').selectOption("no");
    await checkAccessibility(page, name + " landlord obligations");
    await page.getByRole("button", { name: "Enregistrer le contrôle" }).click();
    await page.locator("summary").filter({ hasText: "Travaux, accès" }).click();
    await page.getByText(/Plus de 21 jours/).waitFor();
    await page.reload();
    assert.equal(await page.locator('[name="days"]').inputValue(), "22");
    await page.getByRole("link", { name: /Locations/ }).click();
    await lease.getByRole("link", { name: "Modifier le bail" }).click();
    await assertStep(0);
    assert.equal(await input("tenant_name").inputValue(), tenant);
    assert.equal(await input("rent").inputValue(), "901,10");
    assert.equal(await input("charges").inputValue(), "90,95");
    assert.equal(await input("end_on").inputValue(), "2024-05-31");
    const editUrl = page.url();
    async function requestExit() {
      await page.goto(editUrl);
      await next.click();
      await input("end_on").fill("2024-05-15");
      await next.click();
      await next.click();
      await save.click();
      await page.locator("#exit-review").waitFor();
    }
    // Editing excludes the lease itself. Creation for the same property excludes its occupied days.
    assert.equal(await input("start_on").getAttribute("max"), "");
    await page.goto(new URL(`/properties/${property}/lease`, base).href);
    await input("tenant_name").fill("Fictional overlap");
    await next.click();
    await assertStep(1);
    await input("kind").selectOption("empty");
    await input("free_window").selectOption("1");
    assert.equal(await input("start_on").getAttribute("max"), "2024-04-30");
    assert.equal(await input("end_on").getAttribute("max"), "2024-04-30");
    assert.equal(await input("end_on").evaluate(element => element.required), true);
    await input("start_on").fill("2024-05-01");
    assert.equal(await valid(input("start_on")), false);
    await input("start_on").fill("2024-04-29");
    await input("end_on").fill("");
    assert.equal(await valid(input("end_on")), false);
    await input("free_window").focus();
    await input("free_window").press("End");
    assert.equal(await input("free_window").inputValue(), "2");
    assert.equal(await input("start_on").inputValue(), "");
    assert.equal(await input("start_on").getAttribute("min"), "2024-06-01");
    assert.equal(await input("end_on").evaluate(element => element.required), false);
    if (isMobile) {
      await page.setViewportSize({ width: 320, height: 740 });
      assert(await hasNoHorizontalOverflow(page));
      await checkAccessibility(page, name + " narrow available periods");
      await page.setViewportSize(viewport);
    }
    await checkAccessibility(page, name + " available periods");
    // Bypass browser validation exactly as a manipulated form could.
    const rejected = page.waitForResponse(response => response.request().method() === "POST" && new URL(response.url()).pathname === "/leases");
    await wizard.evaluate(form => {
      Object.assign(form.elements.start_on, { value: "2024-05-31" });
      form.elements.end_on.value = "";
      form.elements.rent.value = "123,45";
      form.elements.charges.value = "6,78";
      form.elements.charge_type.value = "flat";
      form.elements.due_day.value = "5";
      form.elements.deposit.value = "0";
      HTMLFormElement.prototype.submit.call(form);
    });
    assert.equal((await rejected).status(), 400);
    await page.locator("#lease-error").waitFor();
    await assertStep(1);
    assert(await focused(page.locator("#lease-error")));
    assert.match(await page.locator("#lease-error").textContent(), /01\/05\/2024 au 31\/05\/2024/);
    assert.equal(await input("tenant_name").inputValue(), "Fictional overlap");
    assert.equal(await input("rent").inputValue(), "123,45");
    assert.equal(await input("start_on").inputValue(), "2024-05-31");
    assert(await hasNoHorizontalOverflow(page));
    await checkAccessibility(page, name + " styled conflict");
    await page.goto(destination);
    assert.equal(await page.locator(".lease-card").count(), 1);

    if (!isMobile) {
      const noJs = await browser.newContext({ javaScriptEnabled: false });
      try {
        const fallback = await noJs.newPage();
        await fallback.goto(new URL(`/properties/${property}/lease`, base).href);
        const draft = fallback.locator("#wizard");
        await draft.locator("[name=tenant_name]").fill("Fictional no-JS");
        await draft.locator("[name=kind]").selectOption("empty");
        await draft.locator("[name=free_window]").selectOption("2");
        await draft.locator("[name=start_on]").fill("2024-05-31");
        await draft.locator("[name=end_on]").fill("2024-06-30");
        await draft.locator("[name=tracking_mode]").selectOption("start");
        await draft.locator("[name=rent]").fill("100");
        await draft.locator("[name=charges]").fill("0");
        await draft.locator("[name=charge_type]").selectOption("provisions");
        await draft.locator("[name=due_day]").fill("5");
        await draft.locator("[name=deposit]").fill("0");
        const blocked = fallback.waitForResponse(response => response.request().method() === "POST");
        await draft.getByRole("button", { name: "Enregistrer le bail" }).click();
        assert.equal((await blocked).status(), 400);
        await fallback.locator("#lease-error").waitFor();
        await draft.locator("[name=free_window]").selectOption("2");
        await draft.locator("[name=start_on]").fill("2024-06-01");
        const accepted = fallback.waitForResponse(response => response.request().method() === "POST");
        await draft.getByRole("button", { name: "Enregistrer le bail" }).click();
        assert.equal((await accepted).status(), 303);
        await fallback.waitForURL(destination);
        assert.equal(await fallback.locator(".lease-card").count(), 2);
      } finally { await noJs.close(); }
    }

    for (const route of ["/", "/properties", "/rent", "/documents", "/settings"]) {
      await page.goto(new URL(route, base).href);
      await checkAccessibility(page, name + " " + route);
    }
    assert.deepEqual(errors, [], "Wizard and main pages must not throw browser errors");
    if (isMobile) {
      await checkNarrowRentJourney(page, base, propertyLabel, tenant, checkAccessibility);
      assert.deepEqual(errors, [], "Rent and receipt pages must not throw browser errors");
    }
    await requestExit();
    const exit = page.locator("#exit-review");
    await checkAccessibility(page, name + " termination review");
    if (isMobile) {
      await exit.getByRole("heading", { name: "Régularisation nécessaire" }).waitFor();
      await exit.getByRole("button", { name: "Enregistrer la fin et laisser à régulariser" }).waitFor();
      assert((await exit.textContent()).includes("Excédent à vérifier"));
      await exit.getByRole("button", { name: "Enregistrer la fin et laisser à régulariser" }).click();
      await page.waitForURL(destination);
      await page.getByText("Fin enregistrée · échéances à régulariser.", { exact: false }).waitFor();
      await page.getByRole("link", { name: "Voir les échéances concernées" }).click();
      await page.locator(".rent-record").filter({hasText: tenant}).getByRole("link", {name: "Régularisation à vérifier"}).click();
      await page.getByRole("heading", { name: "Régularisation nécessaire" }).waitFor();
      await page.getByRole("heading", { name: "Quittance générée" }).waitFor();
      assert.equal(await page.locator("#payment-form").count(), 0);
      await checkAccessibility(page, name + " held historical period");
      await page.getByLabel("Date de régularisation effective").fill("2024-05-20");
      await page.getByLabel("Référence ou justificatif conservé hors application").fill("Fictional external final account");
      await page.getByRole("button", { name: "Confirmer la régularisation réalisée" }).click();
      await page.getByRole("heading", { name: "Régularisation enregistrée hors application" }).waitFor();
      assert.equal(await page.locator("#payment-form").count(), 0);
    } else {
      assert.match(await exit.textContent(), /15 jours sur 31/);
      await exit.getByRole("button", { name: "Retour au bail sans enregistrer" }).click();
      assert.equal(await input("end_on").inputValue(), "2024-05-15");
      await requestExit();
      await exit.getByLabel("Date d’exigibilité").fill("2024-05-04");
      await exit.getByRole("button", { name: "Confirmer les montants et enregistrer le bail" }).click();
      await page.waitForURL(destination);
      await page.goto(new URL(`/properties/${property}/rent?month=2024-05`, base).href);
      const rows = page.locator(".rent-table tbody tr");
      assert.equal(await rows.count(), 1);
      assert((await rows.textContent()).includes("01/05/2024 – 15/05/2024"));
      assert((await rows.textContent()).includes("04/05/2024"));
      await page.goto(new URL(`/properties/${property}/lease`, base).href);
      const window = page.locator("option[data-min='2024-05-16']");
      assert.equal(await window.getAttribute("data-max"), "2024-05-31");
    }
    console.log(`Browser wizard passed: ${name} (${viewport.width}×${viewport.height})`);
  } finally {
    await context.close();
  }
}

async function exerciseListNavigation(browser) {
  const name = "Érable & Cie fictive";
  const property = await createProperty(name);
  const context = await browser.newContext({ viewport: { width: 320, height: 740 }, isMobile: true, hasTouch: true });
  const page = await context.newPage();
  const post = async (path, form) => {
    const response = await page.request.post(new URL(path, base).href, { form, headers: { Origin: base.origin }, maxRedirects: 0 });
    assert.equal(response.status(), 303, path);
  };
  try {
    await post("/leases", { id: "0", property_id: property, tenant_name: "Locataire fictif navigation", tenant_email: "",
      kind: "empty", start_on: "2024-01-01", end_on: "2024-12-31", tracking_mode: "start", rent: "100", charges: "20", charge_type: "provisions", due_day: "5", deposit: "100" });
    await page.goto(new URL("/", base).href);
    const more = page.locator(".tasks details.task-overflow");
    assert.equal(await page.locator(".tasks .task-row").filter({ visible: true }).count(), 3);
    assert.match(await more.locator("summary").textContent(), /prioritaire/);
    await more.locator("summary").focus();
    await more.locator("summary").press("Enter");
    assert.equal(await more.evaluate(element => element.open), true);
    assert(await page.locator(".tasks .task-row").filter({ visible: true }).count() > 3);
    await checkAccessibility(page, "320px expanded dashboard actions");
    const actionCount = await page.locator(".tasks .task-row").count();
    await page.goto(new URL("/?month=2024-01", base).href);
    assert.equal(await page.locator(".tasks .task-row").count(), actionCount);
    await page.goto(new URL("/?month=2024-12", base).href);
    assert.equal(await page.locator(".tasks .task-row").count(), actionCount);
    await page.goto(new URL("/rent", base).href);
    assert.notEqual(await page.locator('[name="month"]').inputValue(), "");
    const periods = page.getByRole("navigation", { name: "Périodes de loyers" });
    const checkRentFilters = (month, filter, id) => {
      const params = new URL(page.url()).searchParams;
      assert.deepEqual(["month", "filter", "property", "page"].map(key => params.get(key)), [month, filter, id, "1"]);
    };
    await page.goto(new URL(`/rent?month=2024-12&property=${property}&filter=late`, base).href);
    assert(await hasNoHorizontalOverflow(page));
    await checkAccessibility(page, "320px active rent filters");
    await periods.getByRole("link", { name: "Mois suivant" }).press("Enter");
    await page.waitForURL(/month=2025-01/);
    checkRentFilters("2025-01", "late", property);
    await periods.getByRole("link", { name: "Mois précédent" }).click();
    checkRentFilters("2024-12", "late", property);
    await periods.getByRole("link", { name: "Retirer le filtre de bien" }).click();
    checkRentFilters("2024-12", "late", "0");
    await page.goto(new URL(`/rent?month=&property=${property}&filter=late&page=2`, base).href);
    assert.equal(await periods.getByRole("link", { name: "Mois suivant" }).count(), 0);
    await periods.getByRole("link", { name: "Retirer le filtre de statut" }).click();
    checkRentFilters("", "all", property);
    await page.goto(new URL(`/rent?month=2024-12&property=${property}&filter=late`, base).href);
    await periods.getByRole("link", { name: "Tout l’historique" }).click();
    checkRentFilters("", "late", property);
    const rows = page.locator(".rent-table tbody tr");
    assert.equal(await rows.count(), 10);
    assert.match(await page.locator(".pagination").textContent(), /sur 12/);
    const first = await rows.evaluateAll(items => items.map(item => item.id.replace("due-", "")));
    await checkAccessibility(page, "320px rent pagination");
    assert(await hasNoHorizontalOverflow(page));
    await page.getByRole("link", { name: "Suivant" }).click();
    assert.equal(await rows.count(), 2);
    assert.equal(new URL(page.url()).searchParams.get("property"), property);
    assert.equal(new URL(page.url()).searchParams.get("filter"), "late");
    assert.equal(new URL(page.url()).searchParams.get("month"), "");
    const second = await rows.evaluateAll(items => items.map(item => item.id.replace("due-", "")));
    assert.equal(new Set([...first, ...second]).size, 12);
    await page.locator(".mobile-records").getByRole("link", { name: "Détail des paiements" }).first().click();
    await page.locator("#payment-form").getByRole("link", { name: "Annuler" }).click();
    assert.equal(new URL(page.url()).hash, "#card-" + second[0]);
    await page.locator(".rent-record:target").getByRole("link", { name: "Détail des paiements" }).click();
    const checkContext = (detailPage, from) => {
      const params = new URL(detailPage.url()).searchParams;
      assert.equal(params.get("from"), from);
      assert.equal(params.get("month"), "");
      assert.equal(params.get("filter"), "late");
      assert.equal(params.get("property"), property);
      assert.equal(params.get("page"), "2");
    };
    const settleFromDetail = async (detailPage, id, from, label) => {
      checkContext(detailPage, from);
      // Identity validation is another due action and must carry the same context.
      const identity = detailPage.locator("#identity-review form");
      if (await identity.count()) {
        for (const [field, value] of Object.entries({ tenant_name: "Locataire fictif navigation", tenant_address: "Adresse fictive", rental_address: "Adresse fictive", owner_name: "Bailleur fictif", owner_address: "Adresse fictive" })) {
          await identity.locator(`[name="${field}"]`).fill(value);
        }
        await identity.locator('[name="ownership"]').selectOption("personal");
        await Promise.all([detailPage.waitForNavigation(), identity.locator('button[type="submit"]').click()]);
        await detailPage.locator("#identity-review").waitFor({ state: "hidden" });
        checkContext(detailPage, from);
      }
      const payment = detailPage.locator("#payment-form form");
      const version = await payment.locator('[name="due_version"]').inputValue();
      const reference = `NAV-${property}-${id}`;
      await payment.locator('[name="amount"]').fill("invalid");
      await payment.locator('[name="external_reference"]').fill(reference);
      await payment.locator('[name="received_on"]').fill("2024-12-31");
      const [rejected] = await Promise.all([detailPage.waitForNavigation(), payment.getByRole("button", { name: "Confirmer le paiement" }).click()]);
      assert.equal(rejected.status(), 400);
      await detailPage.locator("#form-error").waitFor();
      checkContext(detailPage, from);
      assert.equal(await payment.locator('[name="amount"]').inputValue(), "invalid");
      const back = detailPage.getByRole("link", { name: "← Retour aux loyers" });
      assert.equal(new URL(await back.getAttribute("href"), base).searchParams.get("page"), "2");
      await checkAccessibility(detailPage, `${label} payment validation recovery`);
      assert(await hasNoHorizontalOverflow(detailPage));
      await payment.locator('[name="amount"]').fill("120");
      await Promise.all([detailPage.waitForNavigation(), payment.getByRole("button", { name: "Confirmer le paiement" }).click()]);
      await detailPage.getByRole("heading", { name: "Générer la quittance" }).waitFor();
      checkContext(detailPage, from);
      // A stale request remains refused with the same return context, rather
      // than letting navigation data bypass the observed financial version.
      const stale = await detailPage.request.post(new URL(`/payments?${new URL(detailPage.url()).searchParams}`, base).href, {
        form: { due_id: id, due_version: version, amount: "1", received_on: "2024-12-31", external_reference: `${reference}-STALE` },
        headers: { Origin: base.origin }, maxRedirects: 0,
      });
      assert.equal(stale.status(), 400);
      assert.match(await stale.text(), /Retour aux loyers/);
      await Promise.all([detailPage.waitForNavigation(), detailPage.getByRole("button", { name: "Générer la quittance" }).click()]);
      await detailPage.getByRole("heading", { name: "Quittance générée" }).waitFor();
      checkContext(detailPage, from);
      await detailPage.getByRole("link", { name: "← Retour aux loyers" }).click();
      const result = new URL(detailPage.url());
      assert.equal(result.pathname, from === "property" ? `/properties/${property}/rent` : "/rent");
      assert.equal(result.searchParams.get("month"), "");
      assert.equal(result.searchParams.get("filter"), "late");
      assert.equal(result.searchParams.get("page"), "2");
      assert.equal(result.searchParams.get("property"), from === "property" ? "0" : property);
    };
    await settleFromDetail(page, second[0], "rent", "320px filtered rent");
    assert.equal(await rows.count(), 1, "Page two retains the remaining overdue row");
    const desktop = await browser.newContext({ viewport: { width: 1280, height: 900 } });
    try {
      const desktopPage = await desktop.newPage();
      await desktopPage.goto(new URL(`/properties/${property}/rent?month=&filter=late&page=2`, base).href);
      await desktopPage.locator(".rent-table").getByRole("link", { name: "Détail des paiements" }).first().click();
      await settleFromDetail(desktopPage, second[1], "property", "Desktop property rent");
      // With no remaining row on page two, the existing pagination clamps the
      // result to page one instead of retaining an empty/invalid page window.
      assert.equal(await desktopPage.locator(".rent-table tbody tr").count(), 10);
      assert.equal(await desktopPage.getByRole("link", { name: "Suivant" }).count(), 0);
      await checkAccessibility(desktopPage, "Clamped property rent pagination");
    } finally { await desktop.close(); }
    for (const id of first) {
      await post(`/rent/${id}/identity`, { ownership: "personal", tenant_name: "Locataire fictif navigation", tenant_address: "Adresse fictive", rental_address: "Adresse fictive", owner_name: "Bailleur fictif", owner_address: "Adresse fictive" });
      await page.goto(new URL(`/rent/${id}`, base).href);
      await post("/payments", { due_id: id, due_version: await page.locator("#payment-form [name=due_version]").inputValue(), amount: "120", received_on: "2024-12-31", external_reference: `NAV-${property}-${id}` });
      await post(`/receipts/${id}`, {});
    }
    await page.goto(new URL(`/documents?property=${property}&document_type=quittance&search=${encodeURIComponent("Érable & Cie")}`, base).href);
    assert.equal(await page.locator(".document-row").count(), 10);
    assert.match(await page.locator(".pagination").textContent(), /sur 12/);
    await checkAccessibility(page, "320px document pagination");
    assert(await hasNoHorizontalOverflow(page));
    await page.getByRole("link", { name: "Suivant" }).click();
    assert.equal(await page.locator(".document-row").count(), 2);
    const archivePage = new URL(page.url());
    const rowId = await page.locator(".document-row").last().getAttribute("id");
    await page.locator(".document-row").last().getByRole("link", { name: "Suivi de la remise" }).press("Enter");
    await page.getByRole("link", { name: "Retour aux documents" }).click();
    archivePage.hash = rowId;
    assert.equal(page.url(), archivePage.href);
    assert.equal(await page.locator('[name="search"]').inputValue(), "Érable & Cie");
    assert.equal(await page.locator('[name="document_type"]').inputValue(), "quittance");
    const noJs = await browser.newContext({ javaScriptEnabled: false });
    try {
      const fallback = await noJs.newPage();
      await fallback.goto(new URL(`/documents?property=${property}&document_type=quittance`, base).href);
      await fallback.getByRole("link", { name: "Suivant" }).click();
      assert.equal(await fallback.locator(".document-row").count(), 2);
      await fallback.goto(new URL(`/properties/${property}/documents?month=2024-12&document_type=quittance`, base).href);
      await fallback.getByRole("link", { name: "Corrections de la quittance" }).click();
      await fallback.getByRole("link", { name: "Retour aux documents" }).click();
      assert.equal(new URL(fallback.url()).pathname, `/properties/${property}/documents`);
      assert.equal(new URL(fallback.url()).searchParams.get("month"), "2024-12");
      assert.equal(await fallback.locator(".document-row:target").count(), 1);
    } finally { await noJs.close(); }
    await post("/leases", { id: "0", property_id: property, tenant_name: "Reprise partielle navigation", tenant_email: "",
      kind: "empty", start_on: "2025-01-15", end_on: "2025-01-31", tracking_mode: "start", rent: "100", charges: "20", charge_type: "provisions", due_day: "5", deposit: "100" });
    await page.goto(new URL(`/properties/${property}/rent?month=2024-12&filter=paid`, base).href);
    const pending = page.locator(".pending-period").filter({ hasText: "Reprise partielle navigation" });
    await pending.locator('[name="rent"]').fill("50");
    await pending.locator('[name="charges"]').fill("10");
    await pending.locator('[name="charge_type"]').selectOption("provisions");
    await pending.locator('[name="due_on"]').fill("2025-01-15");
    await pending.getByRole("button", { name: "Confirmer la période" }).click();
    await page.getByText("Période confirmée.", { exact: false }).waitFor();
    assert.match(await page.locator("main").textContent(), /15\/01\/2025/);
    await page.getByRole("link", { name: "← Retour aux loyers" }).click();
    assert.equal(new URL(page.url()).pathname, `/properties/${property}/rent`);
    assert.equal(new URL(page.url()).searchParams.get("month"), "2025-01");
    assert.equal(await page.locator(".rent-table tbody tr").count(), 1);
  } finally { await context.close(); }
}

async function exerciseHistoricalTracking(browser) {
  const property = await createProperty("Archive et reprise fictives");
  const ctx = await browser.newContext({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });
  try {
    const page = await ctx.newPage();
    const form = page.locator("#wizard");
    const field = name => form.locator(`[name="${name}"]`);
    const next = form.getByRole("button", { name: /Continuer|Vérifier/ });
    async function enterLease(tenant, start, end, archive, cutoff) {
      await page.goto(new URL(`/properties/${property}/lease`, base).href);
      await field("tenant_name").fill(tenant);
      await next.click();
      await field("kind").selectOption("furnished");
      if (archive) await field("archived").selectOption("yes");
      if (cutoff) await field("free_window").selectOption("2");
      await field("start_on").fill(start);
      await field("end_on").fill(end);
      if (cutoff) {
        await field("tracking_mode").selectOption("date");
        assert.equal(await field("tracking_start_on").evaluate(e => e.validity.valid), false);
        await field("tracking_start_on").fill(cutoff);
      }
      await checkAccessibility(page, "mobile tracking dates");
      await next.click();
      await field("rent").fill("700");
      await field("charges").fill("50");
      await field("deposit").fill("700");
      await field("charge_type").selectOption("provisions");
      await field("due_day").fill("5");
      await next.click();
      assert.match(await page.locator("#review").textContent(),
        cutoff ? /2025-02-15/ : /Aucun · historique inconnu/);
      const response = page.waitForResponse(r => r.request().method() === "POST" && new URL(r.url()).pathname === "/leases");
      await form.getByRole("button", { name: "Enregistrer le bail" }).click();
      assert.equal((await response).status(), 303);
      await page.waitForURL(new URL(`/properties/${property}/leases`, base).href);
    }
    await enterLease("Archive fictive", "2024-01-01", "2024-12-31", true, null);
    await page.getByText("Archive sans suivi financier", { exact: false }).waitFor();
    await page.goto(new URL(`/properties/${property}/rent?month=2024-12`, base).href);
    assert.equal(await page.locator(".rent-table tbody tr").count(), 0);
    assert.equal(await page.locator("#pending").count(), 0);

    await enterLease("Reprise fictive", "2025-01-01", "2025-02-28", false, "2025-02-15");
    await page.getByText("Historique antérieur inconnu.", { exact: false }).waitFor();
    await page.goto(new URL(`/properties/${property}/rent?month=2025-01`, base).href);
    assert.equal(await page.locator(".rent-table tbody tr").count(), 0);
    await page.goto(new URL(`/properties/${property}/rent?month=2025-02`, base).href);
    assert.match(await page.locator("#pending").textContent(), /15\/02\/2025/);
    await checkAccessibility(page, "mobile tracked partial period");
  } finally { await ctx.close(); }
}


async function exerciseIssuerSetup(browser) {
  const context = await browser.newContext({ viewport: { width: 390, height: 844 }, isMobile: true });
  const page = await context.newPage();
  const propertyLabel = "SCI fictive contrôle émetteur";
  const profile = { name: "Bailleur fictif navigateur", address: "2 rue Fictive", email: "", phone: "", receipt_city: "Ville Fictive" };
  const post = async (path, form, status = 303) => {
    if (path === "/settings") {
      const observed = await page.request.get(new URL(path, base).href);
      const profile_version = /name="profile_version" value="([^"]+)"/.exec(await observed.text())?.[1];
      assert(profile_version, "Observe the current settings form before editing");
      form = { ...form, profile_version };
    }
    const response = await page.request.post(new URL(path, base).href, {
      form, headers: { Origin: base.origin }, maxRedirects: 0,
    });
    assert.equal(response.status(), status, path);
    return response;
  };
  try {
    await page.goto(base.href);
    const monthUrl = new URL(await page.locator('.metrics .metric').first().getAttribute("href"), base);
    const month = monthUrl.searchParams.get("month");
    assert.match(month, /^\d{4}-\d{2}$/);
    const propertyResponse = await post("/properties", {
      id: "0", label: propertyLabel, address: "42 rue Fictive", kind: "Studio",
      surface: "30", rooms: "1", ownership: "sci", use_profile: "false",
      landlord_name: "SCI fictive", landlord_address: "43 rue Fictive",
    });
    const match = /^\/properties\/(\d+)\/overview$/.exec(propertyResponse.headers().location);
    assert(match);
    await post("/leases", {
      id: "0", property_id: match[1], tenant_name: "Locataire fictif contrôle émetteur",
      tenant_email: "", kind: "empty", start_on: month + "-01", end_on: "",
      rent: "100", charges: "0", charge_type: "provisions", due_day: "1", deposit: "0",
    });
    await page.goto(new URL('/properties/' + match[1] + '/rent?month=' + month, base).href);
    const detailHref = await page.getByRole("link", { name: "Détail des paiements" }).last().getAttribute("href");
    await page.goto(new URL(detailHref, base).href);
    const due = /^\/rent\/(\d+)$/.exec(new URL(page.url()).pathname);
    assert(due);
    const paymentDate = await page.locator("#payment-form [name=received_on]").getAttribute("max");
    // A due starting before today requires explicit historical party review,
    // even when it belongs to the current month. The fixture confirms the SCI
    // snapshot rather than relying on current personal landlord details.
    if (await page.locator("#identity-review").count()) {
      await post("/rent/" + due[1] + "/identity", {
        ownership: "sci", tenant_name: "Locataire fictif contrôle émetteur",
        tenant_address: "42 rue Fictive", rental_address: "42 rue Fictive",
        owner_name: "SCI fictive", owner_address: "43 rue Fictive",
      });
      await page.goto(new URL('/rent/' + due[1], base).href);
    }
    assert.equal(await page.locator("#identity-review").count(), 0);
    const snapshot = page.locator("details.panel").filter({ hasText: "Coordonnées conservées pour cette échéance" });
    assert.match(await snapshot.textContent(), /SCI fictive.*43 rue Fictive/);
    await post("/payments", {
      due_id: due[1], due_version: await page.locator("#payment-form [name=due_version]").inputValue(), amount: "40", received_on: paymentDate, external_reference: "ISSUER-SCI-1",
    });
    await post("/settings", { ...profile, address: "", receipt_city: "" });
    await page.goto(new URL('/rent/' + due[1], base).href);
    const payment = page.locator(".movement-row").filter({ hasText: "ISSUER-SCI-1" });
    const paymentId = (await payment.getAttribute("id")).replace("payment-", "");
    await payment.getByRole("link", { name: "Renseigner la ville d’établissement" }).waitFor();
    assert.equal(await payment.locator('form[action^="/payment-receipts/"]').count(), 0);
    await post("/payment-receipts/" + paymentId, {}, 400);
    await page.goto(base.href);
    const tasks = page.locator(".tasks");
    assert.equal(await tasks.locator('a[href="/settings#receipt-city"]').count(), 1);
    assert.equal(await tasks.locator(".task-row").filter({ hasText: propertyLabel }).getByText("Générer le reçu", { exact: true }).count(), 0);
    // Only the issue city matters for the SCI's already confirmed snapshot;
    // a missing current personal address must neither block nor rewrite it.
    await post("/settings", { ...profile, address: "" });
    await page.goto(new URL('/rent/' + due[1], base).href);
    await payment.getByRole("button", { name: "Générer le reçu" }).waitFor();
    await post("/payment-receipts/" + paymentId, {});
    await post("/payments", {
      due_id: due[1], due_version: await page.locator("#payment-form [name=due_version]").inputValue(), amount: "60", received_on: paymentDate, external_reference: "ISSUER-SCI-2",
    });
    await post("/settings", { ...profile, address: "", receipt_city: "" });
    await page.goto(new URL('/rent/' + due[1], base).href);
    const issue = page.locator("#receipt-action");
    assert.equal(await issue.locator('form[action^="/receipts/"]').count(), 0);
    await issue.getByRole("link", { name: "Renseigner la ville d’établissement" }).waitFor();
    await post("/receipts/" + due[1], {}, 400);
    await issue.getByRole("link", { name: "Renseigner la ville d’établissement" }).click();
    await page.locator("#receipt-city").waitFor();
    await page.locator("#receipt-city").fill(profile.receipt_city);
    const settingsSaved = page.waitForResponse(r => r.request().method() === "POST" && new URL(r.url()).pathname === "/settings");
    await page.locator('form[action="/settings"] button[type="submit"]').click();
    assert.equal((await settingsSaved).status(), 303);
    await page.goto(new URL('/rent/' + due[1], base).href);
    await issue.getByRole("button", { name: "Générer la quittance" }).waitFor();
    await post("/receipts/" + due[1], {});
    await post("/settings", { ...profile, address: "", receipt_city: "" });
    await page.goto(new URL('/rent/' + due[1], base).href);
    await issue.getByRole("link", { name: "Télécharger la quittance" }).waitFor();
    const archived = await page.request.get(new URL('/receipts/' + due[1], base).href);
    assert.equal(archived.status(), 200);
    assert.equal((await archived.body()).subarray(0, 5).toString(), "%PDF-");
    await checkAccessibility(page, "mobile archived receipt with incomplete current profile");
    console.log("Issuer setup journey passed: SCI snapshot, city repair and archived PDF");
  } finally {
    await post("/settings", profile);
    await context.close();
  }
}

async function exerciseBankCredits(browser) {
  const context = await browser.newContext({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });
  const page = await context.newPage();
  const propertyLabel = "Compte fictif rapprochement";
  const property = await createProperty(propertyLabel);
  const post = async (path, form) => {
    const response = await page.request.post(new URL(path, base).href, {
      form, headers: { Origin: base.origin }, maxRedirects: 0,
    });
    assert.equal(response.status(), 303, path);
    return response;
  };
  try {
    await post("/leases", {
      id: "0", property_id: property, tenant_name: "Locataire fictif rapprochement",
      tenant_email: "", kind: "empty", start_on: "2024-01-01", end_on: "2024-01-31",
      rent: "100", charges: "0", charge_type: "provisions", due_day: "1",
      deposit: "0", tracking_mode: "start",
    });
    await page.goto(new URL('/properties/' + property + '/rent?month=2024-01', base).href);
    await page.getByRole("link", { name: "Détail des paiements" }).click();
    const due = /^\/rent\/(\d+)$/.exec(new URL(page.url()).pathname);
    assert(due);
    await post("/rent/" + due[1] + "/identity", {
      ownership: "personal", tenant_name: "Locataire fictif rapprochement",
      tenant_address: "1 rue Fictive", rental_address: "1 rue Fictive",
      owner_name: "Bailleur fictif navigateur", owner_address: "2 rue Fictive",
    });
    await page.goto(new URL('/rent/' + due[1], base).href);
    await page.getByRole("link", { name: "Enregistrer un virement reçu indépendamment de cette échéance" }).click();
    const create = page.locator('#new-credit form');
    await create.getByLabel("Montant reçu (€)").fill("25");
    await create.getByLabel("Date réelle du crédit").fill("2024-01-03");
    await create.getByLabel("Référence bancaire unique").fill("BROWSER-STANDALONE");
    await create.getByLabel("Compte ou libellé figurant sur le relevé").fill("Relevé fictif");
    await create.getByRole("button", { name: "Enregistrer le virement" }).click();
    const credit = page.locator('section[id^="credit-"]').filter({ hasText: "BROWSER-STANDALONE" });
    await credit.getByText("À rapprocher", { exact: true }).waitFor();
    await checkAccessibility(page, "mobile standalone bank credit");
    for (const width of [390, 320]) {
      await page.setViewportSize({ width, height: 844 });
      assert(await hasNoHorizontalOverflow(page, 1),
        "Standalone credit page must not overflow");
    }
    await page.goto(new URL('/?month=2023-01', base).href);
    const task = page.locator('.task-row').filter({ hasText: "Virements à rapprocher" });
    assert.equal(await task.count(), 1);
    // The global task can be in the collapsed overflow; use the actual link URL.
    const bankPath = await task.locator('a[href="/bank-credits"]').getAttribute("href");
    await page.goto(new URL(bankPath, base).href);
    const target = credit.locator("select[name=target]");
    const option = target.locator("option").filter({ hasText: propertyLabel });
    assert.equal(await option.count(), 1);
    await target.selectOption(await option.getAttribute("value"));
    await credit.locator('input[name=confirm_owner]').check();
    await credit.locator('form').first().getByLabel("Motif et justificatif").fill("Relevé fictif confirmé");
    await credit.getByRole("button", { name: "Rapprocher le virement entier" }).click();
    await page.getByRole("heading", { name: "Détail des paiements" }).waitFor();
    await page.locator(".movement-row").filter({ hasText: "BROWSER-STANDALONE" }).waitFor();
    assert.equal(await page.locator('#receipt-action').count(), 0, "Matching a partial credit cannot create a quittance");
    await page.locator(".correction > summary").click();
    const release = page.locator(".correction-action").filter({ hasText: "Remettre le virement à rapprocher" });
    await release.locator("summary").click();
    await checkAccessibility(page, "mobile credit release");
    await release.getByLabel("Motif et justificatif").fill("Échéance à revoir");
    await release.getByRole("button", { name: "Remettre à rapprocher" }).click();
    await credit.getByText("À rapprocher", { exact: true }).waitFor();
    await credit.getByText(/Compte vérifié lors du rapprochement/).waitFor();
    await checkAccessibility(page, "mobile released credit");
    assert(await hasNoHorizontalOverflow(page, 1),
      "Released credit page must not overflow");
    await target.selectOption(await option.getAttribute("value"));
    await credit.locator('input[name=confirm_owner]').check();
    await credit.locator('form').first().getByLabel("Motif et justificatif").fill("Échéance confirmée après vérification");
    await credit.getByRole("button", { name: "Rapprocher le virement entier" }).click();
    await page.getByRole("heading", { name: "Détail des paiements" }).waitFor();
    assert.equal(await page.locator(".movement-row").filter({ hasText: "BROWSER-STANDALONE" }).count(), 1);
    await page.goto(new URL('/bank-credits', base).href);
    await credit.getByText("Rapprochement enregistré", { exact: true }).waitFor();
    console.log("Standalone bank credit mobile match, release and repeat match passed.");
  } finally {
    await context.close();
  }
}

async function exercisePartialDateCorrection(browser, propertyLabel = "Correction de dates fictive", touchAfterReview = false) {
  const property = await createProperty(propertyLabel);
  const creation = await fetch(new URL("/leases", base), {
    method: "POST", redirect: "manual", headers: { Origin: base.origin },
    body: new URLSearchParams({
      id: "0", property_id: property, tenant_name: "Locataire fictif date corrigée",
      tenant_email: "", kind: "empty", start_on: "2024-01-10", end_on: "2024-01-25",
      tracking_mode: "start", rent: "900", charges: "60", charge_type: "provisions",
      due_day: "5", deposit: "0",
    }),
  });
  assert.equal(creation.status, 303);
  const context = await browser.newContext({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });
  try {
    const page = await context.newPage();
    await page.goto(new URL(`/properties/${property}/rent?pending=1`, base).href);
    const pending = page.locator(".pending-period");
    await pending.getByLabel("Loyer (€)").fill("410");
    await pending.getByLabel("Charges (€)").fill("37");
    await pending.getByLabel("Mode des charges").selectOption("provisions");
    await pending.getByLabel("Échéance").fill("2024-01-11");
    await pending.getByRole("button", { name: "Confirmer la période" }).click();
    await page.getByRole("heading", { name: "Détail des paiements" }).waitFor();
    const dueId = /\/rent\/(\d+)$/.exec(new URL(page.url()).pathname)?.[1];
    assert(dueId, "The original due must exist");
    const archivedAddress = "Adresse postale fictive " + "TrèsLongueRéférence".repeat(7);
    const archivedIdentity = await fetch(new URL(`/rent/${dueId}/identity`, base), {
      method: "POST", redirect: "manual", headers: { Origin: base.origin },
      body: new URLSearchParams({ ownership: "sci", owner_name: "SCI historique fictive <A>",
        owner_address: archivedAddress, tenant_name: "Locataire historique fictif",
        tenant_address: "Adresse locataire fictive", rental_address: "Logement historique fictif" }),
    });
    assert.equal(archivedIdentity.status, 303);
    await page.goto(new URL(`/properties/${property}/leases`, base).href);
    await page.getByRole("link", { name: "Modifier le bail" }).click();
    const wizard = page.locator("#wizard");
    const next = wizard.getByRole("button", { name: /^(Continuer|Vérifier)$/ });
    await next.click();
    await wizard.locator('[name="end_on"]').fill("2024-01-20");
    await next.click();
    await next.click();
    await wizard.getByRole("button", { name: "Enregistrer le bail" }).click();
    const review = page.locator("#exit-review");
    await review.getByRole("heading", { name: "Confirmer la modification des échéances" }).waitFor();
    assert.match(await review.textContent(), /Aucun prorata ne sera calculé automatiquement/);
    assert.match(await review.textContent(), /10\/01\/2024 – 25\/01\/2024/);
    assert.equal(await review.locator('[name="final_rent"]').count(), 0);
    await checkAccessibility(page, "Partial date correction review");
    await review.getByRole("button", { name: "Confirmer le retrait et enregistrer le bail" }).click();
    await page.waitForURL(new URL(`/properties/${property}/rent?pending=1#pending`, base).href);
    await pending.getByText(/Période à reconfirmer après retrait/).waitFor();
    assert.match(await pending.textContent(), /Du 10\/01\/2024 au 20\/01\/2024/);
    assert.equal(await pending.getByLabel("Loyer (€)").inputValue(), "");
    assert.equal(await pending.getByLabel("Charges (€)").inputValue(), "");
    assert.equal(await pending.getByLabel("Mode des charges").inputValue(), "");
    assert.equal(await pending.getByLabel("Échéance").inputValue(), "");
    assert(await pending.locator('[name="lease_revision"]').inputValue());
    await checkAccessibility(page, "Partial date correction follow-up");
    const historyLink = pending.locator('a[href$="/financial-history"]');
    assert.equal(await historyLink.count(), 1, "A retired period links to its archived evidence");
    const history = await context.newPage();
    try {
      await history.goto(new URL(await historyLink.getAttribute("href"), base).href);
      const archived = history.locator(`#cancelled-${dueId}`);
      for (const width of [320, 390, 1280]) {
        await history.setViewportSize({ width, height: 900 });
        for (const fact of ["Provisions", "Coordonnées confirmées", "SCI historique fictive <A>",
          archivedAddress, "Locataire historique fictif", "Adresse locataire fictive", "Logement historique fictif"]) {
          assert(await archived.getByText(fact, { exact: true }).isVisible(),
            `Archived fact must be visible at ${width}px: ${fact}`);
        }
        assert.equal(await history.locator("form").count(), 0);
        assert(await hasNoHorizontalOverflow(history, 1),
          `Archived evidence must not overflow at ${width}px`);
        await checkAccessibility(history, `Retired financial history ${width}px`);
      }
    } finally { await history.close(); }
    await page.setViewportSize({ width: 320, height: 844 });
    assert(await hasNoHorizontalOverflow(page, 1),
      "Rebuilt-period form must not overflow on a narrow phone");
    await pending.getByLabel("Loyer (€)").fill("275");
    await pending.getByLabel("Charges (€)").fill("21");
    await pending.getByLabel("Mode des charges").selectOption("provisions");
    await pending.getByLabel("Échéance").fill("2024-01-11");
    const confirm = pending.getByRole("button", { name: "Confirmer la période" });
    if (touchAfterReview) {
      // Model a mobile user scrolling the button into view before tapping it.
      // WebKit's automatic locator-click scroll can race fragment/focus
      // restoration after returning from the archive and resizing the page.
      // Do not force a DOM click or bypass the actual hit target.
      const target = await confirm.evaluate(async element => {
        element.scrollIntoView({ block: "center", inline: "nearest", behavior: "instant" });
        let previous;
        let stable = 0;
        for (let frame = 0; frame < 10 && stable < 2; frame++) {
          await new Promise(resolve => requestAnimationFrame(resolve));
          const box = element.getBoundingClientRect();
          const current = [box.x, box.y, box.width, box.height];
          stable = previous && current.every((value, i) => Math.abs(value - previous[i]) < 0.5) ? stable + 1 : 0;
          previous = current;
        }
        const box = element.getBoundingClientRect();
        const x = box.left + box.width / 2;
        const y = box.top + box.height / 2;
        return { x, y, top: box.top, bottom: box.bottom, height: innerHeight,
          navTop: document.querySelector(".app-nav").getBoundingClientRect().top,
          hit: element.contains(document.elementFromPoint(x, y)), valid: element.form.checkValidity(), stable: stable >= 2 };
      });
      assert(target.stable && target.valid && target.hit && target.top >= 0 && target.bottom <= target.height
        && target.bottom <= target.navTop, `Rebuilt period must be visible and tappable: ${JSON.stringify(target)}`);
      await page.touchscreen.tap(target.x, target.y);
    } else await confirm.click();
    await page.getByRole("heading", { name: "Détail des paiements" }).waitFor();
    await page.goto(new URL(`/properties/${property}/rent?month=2024-01`, base).href);
    assert.equal(await pending.count(), 0);
    const visibleRent = page.locator(".rent-record").filter({ visible: true });
    assert.equal(await visibleRent.count(), 1);
    assert.match(await visibleRent.textContent(), /296,00/);
    console.log("Unpaid partial date correction, explicit manual replacement and mobile reflow passed.");
  } finally { await context.close(); }
}

async function exerciseDepositBasis(browser) {
  const property = await createProperty("Conditions d’origine fictives");
  const context = await browser.newContext({ viewport: { width: 320, height: 844 }, isMobile: true, hasTouch: true });
  try {
    const page = await context.newPage();
    await page.goto(new URL(`/properties/${property}/lease`, base).href);
    const businessDate = await page.locator("#wizard").getAttribute("data-today");
    const start = businessDate.slice(0, 7) + "-01";
    const nextMonth = new Date(start + "T00:00:00Z");
    nextMonth.setUTCMonth(nextMonth.getUTCMonth() + 1);
    const effective = nextMonth.toISOString().slice(0, 10);
    const created = await fetch(new URL("/leases", base), {
      method: "POST", redirect: "manual", headers: { Origin: base.origin },
      body: new URLSearchParams({
        id: "0", property_id: property, tenant_name: "Locataire fictif dépôt",
        tenant_email: "", kind: "empty", start_on: start, end_on: "",
        rent: "900", charges: "60", charge_type: "provisions", due_day: "5",
        deposit: "900", advance_months: "1",
      }),
    });
    assert.equal(created.status, 303);
    await page.goto(new URL(`/properties/${property}/leases`, base).href);
    await page.getByRole("link", { name: "Modifier le bail" }).click();
    const wizard = page.locator("#wizard");
    const next = wizard.getByRole("button", { name: /^(Continuer|Vérifier)$/ });
    await next.click();
    await next.click();
    await wizard.locator('[name="rent"]').fill("850");
    await wizard.locator('[name="terms_effective_on"]').fill(effective);
    assert.equal(await wizard.locator('[name="deposit"]').inputValue(), "900,00");
    assert.match(await wizard.locator("#deposit-help").textContent(), /Plafond ordinaire d’origine : 900,00 €/);
    assert(await wizard.locator('[name="deposit"]').evaluate(field => field.checkValidity()));
    await checkAccessibility(page, "deposit original basis after prospective rent decrease");
    assert(await hasNoHorizontalOverflow(page, 1));
    await next.click();
    const saved = page.waitForResponse(response => response.request().method() === "POST");
    await wizard.getByRole("button", { name: "Enregistrer le bail" }).click();
    assert.equal((await saved).status(), 303);
    await page.getByRole("link", { name: "Obligations du bail" }).click();
    assert.match(await page.locator("body").textContent(), /Loyer hors charges d’origine déclaré pour le dépôt : 900,00 €/);
    assert.doesNotMatch(await page.locator("body").textContent(), /Dépôt excessif/);
    await checkAccessibility(page, "original deposit review on narrow phone");
    // The signed contract actually recorded a furnished tenancy and a
    // €1,800 deposit. Correct the fact, not the current €850 rent proposal.
    await page.goto(new URL(`/properties/${property}/leases`, base).href);
    await page.getByRole("link", { name: "Modifier le bail" }).click();
    await next.click();
    await wizard.locator('[name="kind"]').selectOption("furnished");
    await next.click();
    await wizard.locator('[name="deposit"]').fill("1800");
    const evidence = wizard.locator("#deposit-basis-fields");
    await evidence.locator("summary").click();
    assert.equal(await evidence.locator('[name="deposit_basis_rent"]').inputValue(), "900,00");
    await evidence.locator('[name="deposit_basis_kind"]').selectOption("furnished");
    await evidence.locator('[name="correct_deposit_basis"]').check();
    await evidence.locator('[name="deposit_basis_correction_reason"]').fill("Contrat fictif vérifié");
    await checkAccessibility(page, "reasoned deposit correction on narrow phone");
    assert(await hasNoHorizontalOverflow(page, 1));
    await next.click();
    const corrected = page.waitForResponse(response => response.request().method() === "POST");
    await wizard.getByRole("button", { name: "Enregistrer le bail" }).click();
    assert.equal((await corrected).status(), 303);
    await page.getByRole("link", { name: "Obligations du bail" }).click();
    const history = page.locator("details").filter({ hasText: "Historique des rectifications du dépôt contractuel" });
    await history.locator("summary").click();
    assert.match(await history.textContent(), /Contrat fictif vérifié/);
    await checkAccessibility(page, "deposit correction history on narrow phone");
  } finally { await context.close(); }
}

async function exerciseEffectiveLeaseTerms(browser) {
  const property = await createProperty("Conditions effectives fictives navigateur");
  const calendar = Object.fromEntries(new Intl.DateTimeFormat("en-CA", {
    timeZone: "Europe/Paris", year: "numeric", month: "2-digit", day: "2-digit",
  }).formatToParts(new Date()).map(({ type, value }) => [type, value]));
  const first = offset => new Date(Date.UTC(Number(calendar.year), Number(calendar.month) - 1 + offset, 1)).toISOString().slice(0, 10);
  const terms = { property_id: property, tenant_name: "Locataire fictif conditions effectives", tenant_email: "", kind: "furnished",
    start_on: first(-1), end_on: "", tracking_mode: "start", charge_type: "provisions", rent: "900", charges: "100", due_day: "5", deposit: "0" };
  const submit = async data => fetch(new URL("/leases", base), { method: "POST", headers: { Origin: base.origin },
    body: new URLSearchParams(data), redirect: "manual", signal: AbortSignal.timeout(10_000) });
  assert.equal((await submit({ id: "0", ...terms })).status, 303);
  const context = await browser.newContext({ viewport: { width: 1280, height: 900 } });
  try {
    const page = await context.newPage();
    await page.goto(new URL(`/properties/${property}/leases`, base).href);
    const card = page.locator(".lease-card");
    const reviewLink = await card.getByRole("link", { name: "Obligations du bail" }).getAttribute("href");
    const id = /^\/leases\/(\d+)\/review$/.exec(reviewLink)?.[1];
    assert(id);
    await card.getByRole("link", { name: "Modifier le bail" }).click();
    const version = await page.locator('[name="lease_version"]').inputValue();
    assert.equal((await submit({ id, lease_version: version, ...terms, tracking_mode: "", charge_type: "flat", rent: "970", charges: "110", due_day: "7",
      terms_effective_on: first(1), confirm_old_terms: "yes" })).status, 303);
    for (const width of [1280, 320]) {
      const device = await browser.newContext({ viewport: { width, height: 844 }, isMobile: width === 320, hasTouch: width === 320 });
      try {
        const page = await device.newPage();
        const card = page.locator(".lease-card");
        await page.goto(new URL(`/properties/${property}/leases`, base).href);
        assert.match(await card.locator("dl").textContent(), /900,00 €.*100,00 €/s);
        assert.match(await card.getByText("Conditions programmées au", { exact: false }).textContent(), /970,00 €.*110,00 €.*forfait/s);
        assert(await hasNoHorizontalOverflow(page));
        await checkAccessibility(page, `effective lease card ${width}px`);
        await card.getByRole("link", { name: "Obligations du bail" }).click();
        await page.locator("summary").filter({ hasText: "Charges et informations" }).click();
        assert.match(await page.locator(".review-context").textContent(), /900,00 €/);
        assert.equal(await page.locator('[name="paid"]').count(), 1);
        assert.equal(await page.getByText("Forfait : aucune régularisation ultérieure", { exact: false }).count(), 0);
        assert(await hasNoHorizontalOverflow(page));
        await checkAccessibility(page, `effective charge review ${width}px`);
        await page.goto(new URL(`/properties/${property}/lease?edit=${id}`, base).href);
        assert.equal(await page.locator('[name="rent"]').inputValue(), "970,00");
        assert.equal(await page.locator('[name="charges"]').inputValue(), "110,00");
        assert.equal(await page.locator('[name="charge_type"]').inputValue(), "flat");
      } finally { await device.close(); }
    }
  } finally { await context.close(); }
}

async function exerciseTrackingDateChoice(browser) {
  for (const width of [320, 390, 1280]) {
    const property = await createProperty(`Suivi fictif ${width}`);
    const context = await browser.newContext({ viewport: { width, height: 844 }, isMobile: width < 760, hasTouch: width < 760, deviceScaleFactor: 1 });
    try {
      const page = await context.newPage();
      await page.goto(new URL(`/properties/${property}/lease`, base).href);
      const today = await page.locator("#wizard").getAttribute("data-today");
      const first = offset => new Date(Date.UTC(Number(today.slice(0, 4)), Number(today.slice(5, 7)) - 1 + offset, 1)).toISOString().slice(0, 10);
      const old = first(2);
      const start = first(1);
      const changed = start.slice(0, 7) + "-02";
      const created = await page.request.post(new URL("/leases", base).href, { maxRedirects: 0, headers: { Origin: base.origin }, form: {
        id: "0", property_id: property, tenant_name: "Locataire fictif suivi", tenant_email: "", kind: "empty",
        start_on: old, end_on: "", signed_on: today, rent: "900", charges: "60", charge_type: "provisions", due_day: "31", deposit: "900", advance_months: "1",
        ...(width === 390 ? { tracking_mode: "date", tracking_start_on: old } : {}),
      } });
      assert.equal(created.status(), 303);
      await page.goto(new URL(`/properties/${property}/leases`, base).href);
      await page.getByRole("link", { name: "Modifier le bail" }).click();
      const wizard = page.locator("#wizard");
      const next = wizard.getByRole("button", { name: /^(Continuer|Vérifier)$/ });
      await next.click();
      const choice = wizard.getByLabel("Début du suivi financier après correction");
      await choice.waitFor({ state: "hidden" });
      const startField = wizard.locator('[name="start_on"]');
      await startField.fill(start);
      await choice.waitFor({ state: "visible" });
      assert.equal(await choice.inputValue(), "");
      assert.equal(await choice.evaluate(field => field.checkValidity()), false);
      await next.click();
      await choice.waitFor({ state: "visible" });
      await choice.focus();
      assert(await choice.evaluate(field => field === document.activeElement));
      await checkAccessibility(page, `${width}px explicit tracking date choice`);
      assert(await hasNoHorizontalOverflow(page, 1));
      const hit = await choice.boundingBox();
      assert(hit && hit.height >= 44 && hit.width >= 44, `${width}px tracking choice touch target`);
      await choice.selectOption("keep");
      await startField.fill(changed);
      assert.equal(await choice.inputValue(), "", "Changing the date invalidates the prior choice");
      await startField.fill(old);
      await choice.waitFor({ state: "hidden" });
      assert.equal(await choice.isDisabled(), true);
      await startField.fill(start);
      await choice.waitFor({ state: "visible" });
      const selected = width === 390 ? "keep" : "align";
      await choice.selectOption(selected);
      await next.click();
      await next.click();
      const summary = wizard.locator("#review");
      assert.match(await summary.textContent(), selected === "align" ? /Depuis le nouveau début/ : /Garder le/);
      const saved = page.waitForResponse(response => response.request().method() === "POST");
      await wizard.getByRole("button", { name: "Enregistrer le bail" }).click();
      assert.equal((await saved).status(), 303);
      await page.getByRole("link", { name: "Modifier le bail" }).click();
      await next.click();
      const expected = (selected === "align" ? start : old).split("-").reverse().join("/");
      await page.getByText(`Suivi financier depuis le ${expected}.`, { exact: true }).waitFor();
      assert.equal(await wizard.locator('[name="start_on"]').inputValue(), start);
      console.log(`Explicit tracking date choice passed: ${width}px (${selected})`);
    } finally { await context.close(); }
  }
}

async function exerciseRefundedReceiptPrefix(browser) {
  const property = await createProperty("Remboursement fictif navigateur");
  const setup = await browser.newContext();
  let due;
  try {
    const page = await setup.newPage();
    const post = async (path, form) => {
      const response = await page.request.post(new URL(path, base).href, { form, headers: { Origin: base.origin }, maxRedirects: 0 });
      assert.equal(response.status(), 303, path);
    };
    await post("/leases", { id: "0", property_id: property, tenant_name: "Locataire fictif remboursement", tenant_email: "", kind: "empty",
      start_on: "2024-01-01", end_on: "2024-01-31", tracking_mode: "start", rent: "900", charges: "100", due_day: "5", charge_type: "provisions", deposit: "900" });
    await page.goto(new URL(`/properties/${property}/rent?month=2024-01`, base).href);
    due = (await page.locator(".rent-table tbody tr").first().getAttribute("id")).replace("due-", "");
    await post(`/rent/${due}/identity`, { ownership: "personal", tenant_name: "Locataire fictif remboursement", tenant_address: "Adresse fictive",
      rental_address: "Adresse fictive", owner_name: "Bailleur fictif", owner_address: "Adresse fictive" });
    for (const [reference, day] of [["REFUND-BROWSER-A", "2024-01-02"], ["REFUND-BROWSER-B", "2024-01-03"]]) {
      await page.goto(new URL(`/rent/${due}`, base).href);
      await post("/payments", { due_id: due, due_version: await page.locator('#payment-form [name="due_version"]').inputValue(), amount: "600", received_on: day, external_reference: reference });
    }
    await page.goto(new URL(`/rent/${due}`, base).href);
    const credit = page.locator(".movement-row").filter({ hasText: "REFUND-BROWSER-A" });
    const payment = (await credit.getAttribute("id")).replace("payment-", "");
    await post(`/payments/${payment}/corrections`, { due_id: due, revision: "0", kind: "refund", amount: "200", refund_on: "2024-01-04", reason: "Remboursement fictif" });
  } finally { await setup.close(); }
  for (const width of [320, 390, 1280]) {
    const context = await browser.newContext({ viewport: { width, height: 844 }, isMobile: width < 760, hasTouch: width < 760, deviceScaleFactor: 1 });
    try {
      const page = await context.newPage();
      await page.goto(new URL("/?month=2024-02", base).href);
      const task = page.locator(".tasks .task-row").filter({ hasText: "Reçu à établir manuellement · Remboursement fictif navigateur" });
      assert.equal(await task.count(), 1, "The known action must remain visible for any selected month");
      if (!await task.isVisible()) await page.locator(".tasks details.task-overflow summary").click();
      await task.waitFor({ state: "visible" });
      assert.match(await task.textContent(), /remboursement dans l’historique/);
      assert.doesNotMatch(await task.textContent(), /€ reçus/);
      await checkAccessibility(page, `${width}px manual refund receipt task`);
      assert(await hasNoHorizontalOverflow(page, 1));
      const action = task.getByRole("link", { name: "Vérifier le versement" });
      const hit = await action.boundingBox();
      assert(hit && hit.height >= 44 && hit.width >= 44);
      await action.click();
      const credit = page.locator(".movement-row").filter({ hasText: "REFUND-BROWSER-A" });
      await credit.getByText("Reçu à établir manuellement", { exact: true }).waitFor();
      assert.match(await credit.textContent(), /affectations actuelles, pas le cumul historique/);
      assert.equal(await credit.getByRole("button", { name: "Générer le reçu" }).count(), 0);
      await page.getByRole("button", { name: "Générer la quittance" }).waitFor();
      await checkAccessibility(page, `${width}px manual refund receipt detail`);
      assert(await hasNoHorizontalOverflow(page, 1));
      console.log(`Manual refunded receipt prefix passed: ${width}px`);
    } finally { await context.close(); }
  }
}

async function exerciseObservedOwnerForms(browser) {
  for (const width of [320, 390, 1280]) {
    const mobile = width < 600;
    const context = await browser.newContext({ viewport: { width, height: 844 }, isMobile: mobile, hasTouch: mobile });
    const a = await context.newPage();
    const b = await context.newPage();
    const save = async (page, button, status, keyboard = false) => {
      const response = page.waitForResponse(r => r.request().method() === "POST");
      if (keyboard) { await button.focus(); await button.press("Enter"); }
      else await button.click();
      assert.equal((await response).status(), status);
    };
    const error = async (page, label, pattern) => {
      await page.locator("#form-error").waitFor();
      await page.waitForFunction(() => document.activeElement?.id === "form-error");
      assert.match(await page.locator("#form-error").textContent(), pattern);
      assert(await hasNoHorizontalOverflow(page, 1));
      await checkAccessibility(page, `${width}px stale ${label} form`);
    };
    try {
      const property = await createProperty(`Bien fictif observation ${width}`);
      const propertyUrl = new URL(`/properties/${property}/edit`, base).href;
      await a.goto(propertyUrl);
      await b.goto(propertyUrl);
      const field = (page, name) => page.locator(`#property-editor [name="${name}"]`);
      const propertyVersion = await field(a, "property_version").inputValue();
      assert.equal(await field(b, "property_version").inputValue(), propertyVersion);
      await field(a, "label").fill("Nom obsolète fictif");
      await field(b, "ownership").selectOption("sci");
      await field(b, "landlord_name").fill(`SCI fictive ${width}`);
      await field(b, "landlord_address").fill(`Adresse SCI fictive ${width}`);
      await save(b, b.getByRole("button", { name: "Enregistrer le bien" }), 303);
      await b.waitForURL(/\/overview$/);
      await save(a, a.getByRole("button", { name: "Enregistrer le bien" }), 400, true);
      await error(a, "property", /Ce bien a changé.*informations enregistrées sont affichées/);
      assert.equal(await field(a, "label").inputValue(), `Bien fictif observation ${width}`);
      assert.equal(await field(a, "ownership").inputValue(), "sci");
      assert.equal(await field(a, "use_profile").inputValue(), "false");
      assert.equal(await field(a, "landlord_name").inputValue(), `SCI fictive ${width}`);
      assert.notEqual(await field(a, "property_version").inputValue(), propertyVersion);
      await field(a, "label").fill(`Nom revu fictif ${width}`);
      await save(a, a.getByRole("button", { name: "Enregistrer le bien" }), 303);
      await a.waitForURL(/\/overview$/);
      await b.goto(propertyUrl);
      assert.equal(await field(b, "label").inputValue(), `Nom revu fictif ${width}`);
      assert.equal(await field(b, "ownership").inputValue(), "sci");

      const settings = new URL("/settings", base).href;
      await a.goto(settings);
      await b.goto(settings);
      const profile = (page, name) => page.locator(`form[action="/settings"] [name="${name}"]`);
      const profileVersion = await profile(a, "profile_version").inputValue();
      assert.equal(await profile(b, "profile_version").inputValue(), profileVersion);
      await profile(a, "phone").fill("0102030405");
      await profile(b, "name").fill(`Bailleur fictif corrigé ${width}`);
      await profile(b, "address").fill(`Adresse fictive corrigée ${width}`);
      await profile(b, "receipt_city").fill(`Ville fictive ${width}`);
      await save(b, b.getByRole("button", { name: "Enregistrer", exact: true }), 303);
      await b.waitForURL(/\/settings\?saved$/);
      await save(a, a.getByRole("button", { name: "Enregistrer", exact: true }), 400, true);
      await error(a, "settings", /paramètres du bailleur ont changé.*coordonnées enregistrées sont affichées/);
      assert.equal(await profile(a, "name").inputValue(), `Bailleur fictif corrigé ${width}`);
      assert.equal(await profile(a, "address").inputValue(), `Adresse fictive corrigée ${width}`);
      assert.equal(await profile(a, "receipt_city").inputValue(), `Ville fictive ${width}`);
      assert.notEqual(await profile(a, "phone").inputValue(), "0102030405");
      assert.notEqual(await profile(a, "profile_version").inputValue(), profileVersion);
      await profile(a, "phone").fill(`0102030${width}`);
      await save(a, a.getByRole("button", { name: "Enregistrer", exact: true }), 303);
      await a.waitForURL(/\/settings\?saved$/);
      assert.equal(await profile(a, "name").inputValue(), `Bailleur fictif corrigé ${width}`);
      assert.equal(await profile(a, "phone").inputValue(), `0102030${width}`);
      console.log(`Observed property and settings forms passed: ${width}px`);
    } finally { await context.close(); }
  }
}

async function exerciseWebKitSmoke() {
  const safariEngine = await webkit.launch();
  try {
    const page = await safariEngine.newPage({
      viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true,
    });
    const errors = [];
    page.on("pageerror", error => errors.push(error.message));
    await page.goto(base.href);
    await page.getByRole("heading", { name: "Tableau de bord" }).waitFor();
    await page.getByRole("navigation", { name: "Navigation principale" })
      .getByRole("link", { name: "Loyers", exact: true }).click();
    await page.getByRole("heading", { name: "Loyers", exact: true }).waitFor();
    const detail = page.getByRole("link", { name: "Détail des paiements" }).filter({ visible: true }).first();
    await detail.click();
    await page.getByRole("heading", { name: "Détail des paiements", exact: true }).waitFor();
    for (const width of [390, 320]) {
      await page.setViewportSize({ width, height: 844 });
      assert(await hasNoHorizontalOverflow(page, 1),
        "Mobile WebKit payment detail must not overflow");
    }
    await page.getByRole("link", { name: "Retour aux loyers" }).click();
    await page.getByRole("heading", { name: "Loyers", exact: true }).waitFor();
    assert.deepEqual(errors, [], "WebKit navigation must not throw script errors");
    console.log("Mobile WebKit navigation smoke passed (390/320 px)");
    await checkMobileNavigation(safariEngine, base, createProperty, checkAccessibility);
    await exercisePartialDateCorrection(safariEngine, "Correction de dates fictive WebKit", true);
  } finally {
    await safariEngine.close();
  }
}

const browser = await chromium.launch();
try {
  await exerciseWizard(browser, "bureau", { width: 1280, height: 900 }, false);
  await exerciseWizard(browser, "mobile", { width: 390, height: 844 }, true);
  await exerciseListNavigation(browser);
  await checkFormRecovery(browser, base, checkAccessibility);
  await exerciseHistoricalTracking(browser);
  await checkContextualForms(browser, base, checkAccessibility);
  await checkPartialProposalJourney(browser, base, await createProperty("Prorata fictif"), checkAccessibility);
  await exerciseIssuerSetup(browser);
  await exerciseBankCredits(browser);
  await exercisePartialDateCorrection(browser);
  await exerciseDepositBasis(browser);
  await exerciseEffectiveLeaseTerms(browser);
  await exerciseTrackingDateChoice(browser);
  await exerciseRefundedReceiptPrefix(browser);
  await exerciseObservedOwnerForms(browser);
  await checkTargetVerification(browser, base, createProperty, checkAccessibility);
} finally {
  await browser.close();
}

await exerciseWebKitSmoke();
