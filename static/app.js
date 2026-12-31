const form = document.querySelector("#wizard");
if (form) {
  const steps = form.querySelectorAll("section");
  const [back, next, save] = form.querySelectorAll("button");
  const output = form.querySelector("output");
  const fields = form.elements;
  let index = 0;
  // Mirror the server's decimal syntax and per-field maximum in cents.
  const amountPattern = String.raw`\s*[0-9]+([,.][0-9]{0,2})?\s*`;
  const amountFormat = new RegExp("^" + amountPattern + "$");
  const amountFields = [fields.rent, fields.charges, fields.deposit];
  for (const field of amountFields) field.pattern = amountPattern;

  function cents(value) {
    if (!amountFormat.test(value)) return null;
    const [whole, fraction = ""] = value.trim().split(/[,.]/);
    const amount = Number(whole) * 100 + Number(fraction.padEnd(2, "0"));
    return Number.isSafeInteger(amount) && amount <= 100_000_000_000 ? amount : null;
  }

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
    fields.free_window.setCustomValidity(chosen ? "" : "Choisissez une période disponible.");
    const [rent, charges] = amountFields.map(field => {
      const amount = cents(field.value);
      field.setCustomValidity(field.value !== "" && amount === null ? "Montant invalide ou trop élevé." : "");
      return amount;
    });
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
        if (field === fields.free_window) continue;
        const line = document.createElement("p");
        if (field === fields.tracking_start_on && !field.value) continue;
        const value = field === fields.tracking_mode && !field.value
          ? (fields.tracking_start_on.value ? "À partir de la date choisie"
            : fields.archived.value === "yes" ? "Aucun · historique inconnu" : "Depuis le début du bail")
          : field.selectedOptions?.[0]?.textContent ?? field.value;
        line.textContent = field.labels[0].firstChild.textContent + " · " + (value || "—");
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
