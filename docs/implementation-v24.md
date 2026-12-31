# Implementing the approved V24 prototype

## Authoritative reference

The owner approved the V24 interface on 31 December 2026. Preserve its French UI, accessible Ink Blue design system, five-section navigation, property tabs, semantic states and workflows. The prototype uses synthetic data and is a visual/interaction reference, not a production database or a source of domain logic.

The existing Rust/Axum/Askama/PostgreSQL application is the starting point. Do not copy the prototype's in-memory JavaScript ledger or floating-point monetary calculations into production. Keep integer cents, transactional updates, SQL constraints, and explicit data migrations. Keep repository text, source, tests and documentation in English; user-facing UI and receipts in French.

## Delivery sequence

Each slice must be verified against a disposable demonstration database and must remain usable independently. Do not reset the existing database, change main directly, or expose the local installation to the network. A draft pull request may contain incremental commits; merge only after review.

| Slice | Implement | Acceptance |
| --- | --- | --- |
| 0 — Baseline | Fix the PostgreSQL CI service health command and Node 24 checkout, verify formatting, lint, unit/integration tests and production build. | Existing 0.2 behavior remains unchanged. |
| 1 — Shell and daily rent | Import approved semantic tokens, reusable control styles, desktop sidebar and five-destination mobile navigation; replace the dashboard and existing property/rent views with server-rendered V24 layouts. | Global tasks first; KPI shortcuts are real routes/filters; separate payment and receipt state; consistent primary actions; stacked tenant and detail link; no horizontal overflow at 320–430 CSS px. Do not expose a false working finance route. |
| 2 — Tenancy and settlements | Enrich properties (entity, agency, syndic, occupancy, fiscal regime), active/planned/historical leases and dated lease changes using additive migrations. Improve payment, correction and allocation workflows and receipt status. | Planned lease does not create active dues. History is unverified until documented. Payment partial/full/overpayment, duplicate and cancellation cases are traceable. An issued PDF is immutable; only full rent and charges permit a receipt. |
| 3 — Annual finances and documents | Real income/expense ledger, evidence references, fiscal scope, manual qualification, annual/monthly filters, CSV exports, document checklist and document search/association. | Personal and SCI are distinct; payment date drives cash-flow reporting; net cash is not taxable income; partial rent/charge split is manually verified; no double counting of agency gross/fees/net; unlinking preserves documents; tax notices are year-specific. |
| 4 — End-to-end and onboarding | Complete documentation, development/demo workflows, migration/regression tests, responsive and accessibility checks. | Developer can clone, start and test locally; no real records, secrets, or private file paths committed. Validate keyboard, reflow, labels, focus, errors and screen-reader behavior; do not claim WCAG certification before actual manual checks. |

## Guardrails

- No paid bank integration, external email delivery, tenant portal, Kubernetes resources, or automated tax calculation in the first iteration. Keep future integrations behind explicit boundaries only when needed.
- REST/HTML routes remain server-authoritative; JavaScript is limited to progressive enhancement. Never report success without a persisted transaction or clearly labeled demo action.
- One shared PostgreSQL instance; never sync database storage via iCloud. Documents can be referenced by stable identity and later archived through a separately approved integration.
- Use native controls, meaningful labels, visible keyboard focus, 44 px mobile targets, text labels in addition to color, and a single source of design tokens.
- Store at least the source reference, date, immutable amounts, status, and audit history for corrections. Do not silently move a document or transaction between ownership entities.
- Make the CI fix separately reviewable: use `--health-cmd=pg_isready` with explicit `PGUSER`/`PGDATABASE` and the isolated CI password. Initialize the disposable database with SCRAM authentication and use the Node 24 checkout action. Expected duplicate references return HTTP 409 without a failed database statement. Verify PostgreSQL integration before adding unrelated changes.

## Prototype verification already performed

The V23 audit was independently reviewed and iterated by three models, with V24 correcting the tenant/detail-link spacing. Tests used fictional data only. The Chromium prototype validated payment-to-receipt transitions, partial allocation without double counting, cancellation of a mistaken payment without a fictitious refund, planned rental with no premature due, prorated ending period, agency statements, retention of original evidence after unlinking, fiscal classification and a 57-row separated personal CSV totaling €22,870. Responsive views at 320, 402, 430, 820 and desktop sizes and text-spacing overrides were checked; keyboard navigation, native dialog labels and visible focus were exercised. These are acceptance scenarios for the real application, not evidence that the Rust app already implements them.
