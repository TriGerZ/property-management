// Mirror the server's decimal syntax and per-field maximum in cents.
const amountPattern = String.raw`\s*[0-9]+([,.][0-9]{0,2})?\s*`;
const amountFormat = new RegExp("^" + amountPattern + "$");

function cents(value) {
  if (!amountFormat.test(value)) return null;
  const [whole, fraction = ""] = value.trim().split(/[,.]/);
  const amount = Number(whole) * 100 + Number(fraction.padEnd(2, "0"));
  return Number.isSafeInteger(amount) && amount <= 100_000_000_000 ? amount : null;
}

const preview = document.querySelector("#payment-preview");
if (preview) {
  const amount = preview.closest("form").elements.amount;
  const balance = Number(preview.dataset.balance);
  const euros = new Intl.NumberFormat("fr-FR", { style: "currency", currency: "EUR" });

  function updatePaymentPreview() {
    const payment = cents(amount.value);
    if (!payment) {
      preview.textContent = "";
      preview.className = "";
      return;
    }
    const remaining = balance - payment;
    const difference = euros.format(Math.abs(remaining) / 100);
    preview.className = remaining < 0 ? "callout warning" : "callout";
    preview.textContent = remaining < 0
      ? `Trop-perçu prévu de ${difference}. Vérifiez le montant avant de confirmer.`
      : remaining > 0
        ? `Paiement partiel prévu. Il restera ${difference} à recevoir.`
        : "Paiement intégral prévu. Le solde sera nul.";
  }

  amount.addEventListener("input", updatePaymentPreview);
  window.addEventListener("pageshow", updatePaymentPreview);
  updatePaymentPreview();
}

const form = document.querySelector("#wizard");
if (form) {
  const steps = form.querySelectorAll("section");
  const [back, next, save] = form.querySelectorAll("button");
  const output = form.querySelector("output");
  const fields = form.elements;
  let index = 0;
  let trackingChoiceStart = fields.start_on.value;
  const amountFields = [fields.rent, fields.charges, fields.deposit];
  for (const field of amountFields) field.pattern = amountPattern;

  function update() {
    const choice = fields.free_window.selectedOptions[0];
    const min = choice?.dataset.min ?? "";
    const max = choice?.dataset.max ?? "";
    const chosen = fields.free_window.value !== "";
    fields.start_on.disabled = !chosen;
    fields.end_on.disabled = !chosen;
    fields.start_on.min = min;
    fields.start_on.max = max;
    fields.end_on.min = [min, fields.start_on.value].sort().at(-1);
    fields.end_on.max = max;
    fields.end_on.required = max !== "" || fields.archived?.value === "yes";
    if (fields.tracking_start_on) {
      fields.tracking_start_on.min = fields.start_on.value;
      fields.tracking_start_on.max = fields.end_on.value;
      const mode = fields.tracking_mode.value;
      const cutoff = fields.tracking_start_on.value;
      const oldLease = fields.start_on.value && fields.start_on.value.slice(0, 7) < form.dataset.today.slice(0, 7);
      const needsChoice = mode === "" && !cutoff && fields.archived.value !== "yes" && oldLease;
      fields.tracking_mode.setCustomValidity(needsChoice ? "Choisissez le début du suivi financier." : "");
      fields.tracking_start_on.required = mode === "date";
      fields.tracking_start_on.setCustomValidity(mode === "start" && cutoff ? "Effacez la date ou choisissez un suivi à partir de cette date." : "");
    }
    if (fields.tracking_date_choice) {
      const start = fields.start_on.value;
      const applies = chosen && start && start >= form.dataset.today && start < form.dataset.trackingCutoff;
      if (start !== trackingChoiceStart || !applies) fields.tracking_date_choice.value = "";
      trackingChoiceStart = start;
      document.querySelector("#tracking-date-choice").hidden = !applies;
      fields.tracking_date_choice.disabled = !applies;
      fields.tracking_date_choice.required = Boolean(applies);
    }
    const archiveOnly = form.dataset.archiveOnly === "yes" || (fields.archived?.value === "yes" && !fields.tracking_mode?.value && !fields.tracking_start_on?.value);
    for (const field of [...amountFields, fields.charge_type, fields.due_day]) field.required = !archiveOnly;
    fields.free_window.setCustomValidity(chosen ? "" : "Choisissez une période disponible.");
    const [rent, charges] = amountFields.map(field => {
      const amount = cents(field.value);
      field.setCustomValidity(field.value !== "" && amount === null ? "Montant invalide ou trop élevé." : "");
      return amount;
    });
    const sharing = fields.kind.value === "empty";
    document.querySelector("#qualifying-share-label").hidden = !sharing;
    if (!sharing) fields.qualifying_share.value = "";
    // Keep an older exceptional or archived contract editable; the server
    // remains authoritative for whether prospective conditions may change.
    const ordinaryNew = fields.id.value === "0" && fields.archived?.value !== "yes";
    const flatAllowed = fields.kind.value === "furnished" || (sharing && fields.qualifying_share.value === "yes");
    fields.charge_type.setCustomValidity(ordinaryNew && sharing && !flatAllowed && fields.charge_type.value === "flat"
      ? "Choisissez les provisions pour cette location nue." : "");
    const depositHelp = document.querySelector("#deposit-help");
    if (fields.deposit_basis_correction_reason) {
      fields.deposit_basis_correction_reason.required = fields.correct_deposit_basis.checked;
    }
    const initialBasis = ordinaryNew && (fields.start_on.value >= form.dataset.today
      || !fields.tracking_start_on?.value || fields.tracking_start_on.value === fields.start_on.value);
    const originalRent = cents(fields.deposit_basis_rent.value) ?? (initialBasis ? rent : null);
    const originalKind = fields.deposit_basis_kind.value || (initialBasis ? fields.kind.value : "");
    const originalAdvance = fields.deposit_basis_advance.value || (initialBasis ? fields.advance_months.value : "");
    const cap = !originalKind || originalKind === "other" || originalRent === null ? null
      : originalAdvance === "3" ? 0
        : originalRent * (originalKind === "furnished" ? 2 : 1);
    depositHelp.textContent = form.dataset.depositPlan === "yes"
      ? "Projet de bail : le plafond sera vérifié sur les conditions initiales proposées, pas sur un changement ultérieur."
      : cap === null
      ? "Conditions d’origine inconnues : vérifiez le contrat, pas le loyer actuel."
      : (originalAdvance ? "Plafond ordinaire d’origine : " : "Plafond maximal d’origine (périodicité à vérifier) : ") + Math.floor(cap / 100) + "," + String(cap % 100).padStart(2, "0") + " €.";
    if (ordinaryNew && cap !== null && cents(fields.deposit.value) > cap)
      fields.deposit.setCustomValidity("Le dépôt dépasse le plafond ordinaire indiqué.");
    const total = rent === null || charges === null ? null : rent + charges;
    output.value = total === null
      ? "—" : Math.floor(total / 100) + "," + String(total % 100).padStart(2, "0") + " €";
    if (total === 0) fields.rent.setCustomValidity("Le total doit être positif.");
  }
  function show(step, focus = true) {
    index = step;
    steps.forEach((section, i) => section.hidden = i !== index);
    back.hidden = index === 0;
    next.hidden = index === 3;
    next.textContent = index === 2 ? "Vérifier" : "Continuer";
    save.hidden = !next.hidden;
    if (index === 3) {
      const review = document.querySelector("#review");
      review.replaceChildren();
      for (const field of form.querySelectorAll("label input, select")) {
        if (field === fields.free_window || field.closest("#qualifying-share-label")?.hidden
          || (field === fields.tracking_date_choice && field.disabled)) continue;
        const line = document.createElement("p");
        if ((field === fields.tracking_start_on || field === fields.terms_effective_on) && !field.value) continue;
        if (field.type === "checkbox" && !field.checked) continue;
        const value = field === fields.tracking_mode && !field.value
          ? (fields.tracking_start_on.value ? "À partir de la date choisie"
            : fields.archived.value === "yes" ? "Aucun · historique inconnu" : "Depuis le début du bail")
          : field.selectedOptions?.[0]?.textContent ?? field.value;
        line.textContent = field.type === "checkbox"
          ? field.labels[0].textContent + " · Oui"
          : field.labels[0].firstChild.textContent + " · " + (value || "—");
        review.append(line);
      }
      review.append("Total mensuel · " + output.value);
    }
    if (focus) {
      const target = steps[index].querySelector("input,select") || steps[index].querySelector("h3");
      if (target) {
        if (target.tagName === "H3") target.tabIndex = -1;
        target.focus();
      }
    }
  }
  form.oninput = update;
  fields.free_window.onchange = () => {
    const option = fields.free_window.selectedOptions[0];
    const min = option?.dataset.min ?? "";
    const max = option?.dataset.max ?? "";
    for (const date of [fields.start_on, fields.end_on]) {
      if (date.value && ((min && date.value < min) || (max && date.value > max))) {
        date.value = "";
      }
    }
    update();
  };
  back.onclick = () => show(index - 1);
  next.onclick = () => {
    update();
    for (const field of steps[index].querySelectorAll("input,select")) {
      if (!field.reportValidity()) return;
    }
    show(index + 1);
  };
  form.onkeydown = event => {
    if (event.key === "Enter" && index < 3 && event.target.matches("input")) {
      event.preventDefault();
      next.click();
    }
  };
  form.noValidate = true;
  form.onsubmit = event => {
    if (index !== 3) {
      event.preventDefault();
      return;
    }
    update();
    for (let i = 0; i < 3; i++) {
      for (const field of steps[i].querySelectorAll("input,select")) {
        if (!field.checkValidity()) {
          event.preventDefault();
          show(i, false);
          field.reportValidity();
          return;
        }
      }
    }
  };
  document.querySelector("#monthly-total").hidden = false;
  update();
  show(Number(form.dataset.initialStep) || 0, false);
  document.querySelector("#lease-error")?.focus();
}

// Focus the server-rendered error summary after a rejected form.
document.querySelector("#form-error")?.focus();

// The server still validates all facts and rejects unrecognized keys. JS
// only reduces irrelevant questions; no-JS users can review and save them.
const obligations = document.querySelector("#lease-review-questions");
if (obligations) {
  const values = obligations.elements;
  const value = name => values.namedItem(name)?.value ?? "";
  const visible = (condition, field) => {
    const current = value(condition);
    if (["gas", "electric", "risks", "noise"].includes(condition))
      return current === "yes" || (current === "" && field.value !== "");
    if (condition === "built")
      return current === "" || Number(current) < 1949;
    if (condition === "notice") return current === "yes";
    if (condition === "renewal") return current !== "";
    if (condition === "leaving")
      return current === "yes" || obligations.dataset.keysRecorded === "yes" || value("deductions") !== "";
    if (condition === "deposit_state") return current === "returned";
    if (condition === "deductions")
      return Number(value("deductions").replace(",", ".")) > 0;
    if (condition === "repair")
      return current !== "none" && (current !== "" || ["days", "notified", "access"].some(name => value(name) !== ""));
    return true;
  };
  function updateReviewQuestions() {
    for (const label of obligations.querySelectorAll("[data-review-condition]")) {
      const field = label.querySelector("input,select");
      const show = visible(label.dataset.reviewCondition, field);
      label.hidden = !show;
      field.disabled = !show;
    }
  }
  obligations.addEventListener("input", updateReviewQuestions);
  obligations.addEventListener("change", updateReviewQuestions);
  updateReviewQuestions();
}

// Ownership is a required choice, not information hidden among optional
// measurements. SCI details are always kept distinct from the profile.
const propertyEditor = document.querySelector("#property-editor");
if (propertyEditor) {
  const fields = propertyEditor.elements;
  const specific = document.querySelector("#specific-landlord");
  function updatePropertyOwner() {
    const isSci = fields.ownership.value === "sci";
    if (isSci) fields.use_profile.value = "false";
    fields.use_profile.querySelector('option[value="true"]').disabled = isSci;
    const needsSpecific = fields.use_profile.value === "false";
    specific.hidden = !needsSpecific;
    fields.landlord_name.required = needsSpecific;
    fields.landlord_address.required = needsSpecific;
    fields.landlord_name.disabled = !needsSpecific;
    fields.landlord_address.disabled = !needsSpecific;
  }
  propertyEditor.addEventListener("change", updatePropertyOwner);
  updatePropertyOwner();
}


// Archive the selected binary directly; no filename or executable inline
// preview is accepted. Metadata belongs to the already verified review event.
const rectificationUpload = document.querySelector("[data-rectification-upload]");
if (rectificationUpload) {
  rectificationUpload.addEventListener("submit", async event => {
    event.preventDefault();
    const fields = rectificationUpload.elements;
    const message = rectificationUpload.querySelector("[data-upload-message]");
    const button = rectificationUpload.querySelector("button");
    const file = fields.pdf.files[0];
    if (!file || file.size > 2 * 1024 * 1024 || !fields.verified.checked) {
      message.textContent = "Sélectionnez un PDF vérifié de 2 Mio maximum.";
      return;
    }
    const url = new URL(rectificationUpload.action);
    url.searchParams.set("revision", fields.revision.value);
    url.searchParams.set("verified", "yes");
    button.disabled = true;
    try {
      const response = await fetch(url, {
        method: "POST",
        headers: { "Content-Type": "application/pdf" },
        body: file,
      });
      if (response.ok && response.redirected) {
        window.location.assign(response.url);
        return;
      }
      if ([400, 413, 422].includes(response.status)) {
        message.textContent = response.status === 413 ? "PDF trop volumineux." : (await response.text()).slice(0, 250);
        button.disabled = false;
      } else {
        message.textContent = "Impossible de confirmer le résultat. Rechargez la page et vérifiez le justificatif avant de réessayer.";
      }
    } catch {
      message.textContent = "Impossible de confirmer le résultat. Rechargez la page et vérifiez le justificatif avant de réessayer.";
    }
  });
}

// Native option labels can clip on a narrow control. Show only the selected
// target's complete server-rendered facts, never parse or mutate its token.
for (const select of document.querySelectorAll("select[data-verify-target]")) {
  const summary = select.form.querySelector("[data-target-summary]");
  const confirmation = select.form.querySelector("input[name=confirm_owner]");
  let previous = select.value;
  function updateTargetVerification() {
    const option = select.selectedOptions[0];
    const selected = Boolean(option?.value);
    if (confirmation && (!selected || select.value !== previous)) confirmation.checked = false;
    previous = select.value;
    summary.querySelector("[data-target-period]").textContent = selected ? option.dataset.targetPeriod : "";
    summary.querySelector("[data-target-parties]").textContent = selected ? option.dataset.targetParties : "";
    summary.querySelector("[data-target-owner]").textContent = selected ? option.dataset.targetOwner : "";
    summary.hidden = !selected;
  }
  select.addEventListener("input", updateTargetVerification);
  select.addEventListener("change", updateTargetVerification);
  window.addEventListener("pageshow", updateTargetVerification);
  updateTargetVerification();
}
