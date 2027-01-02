// The mobile shell has a content scrollport: document width alone would miss
// overflow inside it. Intentional table-local scrolling remains independent.
export function hasNoHorizontalOverflow(page, tolerance = 0) {
  return page.evaluate(extra => [document.documentElement, document.querySelector(".shell > main")]
    .filter(Boolean).every(element => element.scrollWidth <= element.clientWidth + extra), tolerance);
}
