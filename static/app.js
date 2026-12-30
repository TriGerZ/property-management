const path = location.pathname;
for (const link of document.querySelectorAll("nav a")) {
  if (link.pathname === path || (link.pathname !== "/" && path.startsWith(link.pathname + "/"))) {
    link.setAttribute("aria-current", "page");
  }
}
const form = document.querySelector("#wizard");
if (form) {
  const steps = form.querySelectorAll("section");
  const [back, next, save] = form.querySelectorAll("button");
  const output = form.querySelector("output");
  const fields = form.elements;
  let index = 0;
  for (const field of [fields.rent, fields.charges, fields.deposit]) {
    field.pattern = "[0-9]+([,.][0-9]{1,2})?";
  }
  function cents(input) {
    const [whole, fraction = ""] = input.value.split(/[,.]/);
    return Number(whole) * 100 + Number(fraction.padEnd(2, "0"));
  }
  function update() {
    fields.end_on.min = fields.start_on.value;
    const total = cents(fields.rent) + cents(fields.charges);
    output.value = Number.isSafeInteger(total)
      ? Math.floor(total / 100) + "," + String(total % 100).padStart(2, "0") + " €" : "—";
    fields.rent.setCustomValidity(total === 0 ? "Le total doit être positif." : "");
  }
  function show(step) {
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
        const line = document.createElement("p");
        const value = field.selectedOptions?.[0]?.textContent ?? field.value;
        line.textContent = field.labels[0].firstChild.textContent + " · " + (value || "—");
        review.append(line);
      }
      review.append("Total mensuel · " + output.value);
    }
    steps[index].querySelector("input,select")?.focus();
  }
  form.oninput = update;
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
  form.onsubmit = event => { if (index !== 3) event.preventDefault(); };
  update();
}
