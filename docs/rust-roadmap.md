# Rust engineering roadmap

The first stage focused on receipt issuance because it combines financial decisions, row locks, PDF rendering and archival in one request. A mistake here can change what a tenant receives. Keep the existing single application and PostgreSQL database. Preserve the French interface and document formats.

The first-stage items were completed in [PR #67](https://github.com/TriGerZ/property-management/pull/67) and [PR #68](https://github.com/TriGerZ/property-management/pull/68). The structural work and its explicit exceptions are recorded below; do not repeat already merged extractions. Remaining measurement work belongs to its own issue.

## Implemented architecture work

The current [module structure and dependency rules](architecture.md#incremental-rust-module-layout) are the result of [issue #69](https://github.com/TriGerZ/property-management/issues/69):

| Task | Implementation record |
| --- | --- |
| [#70](https://github.com/TriGerZ/property-management/issues/70) · Establish boundaries | [PR #78](https://github.com/TriGerZ/property-management/pull/78) |
| [#71](https://github.com/TriGerZ/property-management/issues/71) · Focused HTTP handlers and read models | [PR #79](https://github.com/TriGerZ/property-management/pull/79) |
| [#72](https://github.com/TriGerZ/property-management/issues/72) · Compliance modules | [PR #80](https://github.com/TriGerZ/property-management/pull/80) |
| [#73](https://github.com/TriGerZ/property-management/issues/73) · Confirmed-credit operation | [PR #81](https://github.com/TriGerZ/property-management/pull/81) |
| [#74](https://github.com/TriGerZ/property-management/issues/74) · Ledger issuance and SQL | [PR #82](https://github.com/TriGerZ/property-management/pull/82) |
| [#75](https://github.com/TriGerZ/property-management/issues/75) · Unit-test organization | [PR #111](https://github.com/TriGerZ/property-management/pull/111) |
| [#76](https://github.com/TriGerZ/property-management/issues/76) · Startup and router assembly | [PR #110](https://github.com/TriGerZ/property-management/pull/110), including a regression for startup-value redaction |
| [#77](https://github.com/TriGerZ/property-management/issues/77) · Reconcile the guides | This documentation reconciliation |

Behavior-neutral extraction retained the established scheduler, compliance and correction transaction owners, existing feature-specific SQL and web read models. It is not a mandate to move every function or identifier; see the [intentional boundaries](architecture.md#boundaries-retained-intentionally). [PR #97](https://github.com/TriGerZ/property-management/pull/97) separately made the narrow browser reflow test wait for the styled document and retained a negative overflow control ([#94](https://github.com/TriGerZ/property-management/issues/94)). It is a test-harness correction, not proof of a physical-device CSS defect.

## P0 — Make receipt issuance safer to change

- [x] **1. Establish the baseline.** Map existing [backend scenarios](../tests/integration/smoke.sh) to the cases below. Add isolated PostgreSQL tests only for missing cases. Record the scenario names and results in the PR. If coverage is complete, include that evidence in PR 2 and skip a separate change.

  | Scenario | Required outcome |
  | --- | --- |
  | Unpaid, partial, exact and excess credit | Only exact settlement allows a quittance. A partial credit allows a distinct reçu. |
  | Replay a confirmed credit against two equal dues | One payment remains on the explicitly selected due. Personal and SCI records stay separate. |
  | Submit the same issuance twice concurrently | One archived document remains. Repeat downloads return identical bytes. |
  | Edit lease details after issuance | Archived bytes, recipient and amounts stay unchanged. Issuance alone never records delivery. |

- [x] **2. Extract the issuance operations.** `issue_receipt` and `issue_payment_receipt` in [receipts.rs](../src/web/receipts.rs) call the two transaction operations in [issuance.rs](../src/ledger/issuance.rs). Keep request decoding, redirects and HTTP errors in the handlers. Give each operation a clear transaction boundary covering locking, revision checks, eligibility and archival. Share only identical steps. Preserve lock order and existing retry behavior. Finish when the baseline passes unchanged and the operations can run without constructing an HTTP request.

## P1 — Improve reliability during normal operation

- [x] **3. Handle shutdown in [main.rs](../src/main.rs).** Drain active requests on Ctrl+C and container SIGTERM within the configured stop window. Exercise shutdown during issuance in an isolated stack. After restart, verify readiness and retry the request. The archive must contain one complete document with no duplicate payment or delivery event.
- [x] **4. Add privacy-safe diagnostics.** Use existing tracing to record route templates, status and elapsed time. Distinguish database and rendering failures. Exercise success and failure with fictional data and inspect captured logs for names, raw paths, query strings, form values, credentials and PDF contents. None should appear.
- [ ] **5. Measure rendering before changing concurrency.** [Issue #64](https://github.com/TriGerZ/property-management/issues/64). After the structural roadmap, compare rendering time, transaction duration and concurrent readiness latency with and without receipt traffic on the same machine. Record the workload and results. If rendering consistently delays unrelated requests, test bounded blocking work and repeat the measurements and P0 scenarios. Moving CPU work off Tokio workers alone does not shorten row locks. Keep the simpler implementation if there is no measurable benefit.

## P2 — Reduce mistakes in frequently changed code

- [x] **6. Characterize deposit validation without inventing legacy facts.** [Issue #65](https://github.com/TriGerZ/property-management/issues/65) / [PR #83](https://github.com/TriGerZ/property-management/pull/83). The existing [deposit validator](../src/web/compliance/deposit.rs) reuses the pure cap rule, retains unknown advance as unknown, and uses the maximum possible cap only as an upper bound. Added characterization and persistence/browser evidence rather than changing the regulated rule; the French explanation stays in the web layer.
- [x] **7. Strengthen Rust guardrails.** [Issue #66](https://github.com/TriGerZ/property-management/issues/66) / [PR #103](https://github.com/TriGerZ/property-management/pull/103). Adopted `unsafe_code = "forbid"` and Clippy deny rules for `dbg!` and `todo!` in [Cargo.toml](../Cargo.toml), plus the transparent `DueId` and `PaymentId` pilot in [ledger/mod.rs](../src/ledger/mod.rs). The swapped-ID compile check and differing-ID backend round trips were verified. A repository-wide newtype conversion is intentionally deferred.

## Verification for each change

Follow the [developer guide](development.md#5-tests). Run formatting, strict Clippy and Rust unit tests. Run the backend suite for SQL, locking, archival and recovery changes, and the browser suite for forms, navigation and accessibility. Use fictional data only.

For a defect, first reproduce the failure at the appropriate test level, then record failing and passing evidence. Keep any change to a regulated rule separate and update the [compliance register](../tests/compliance/requirements.json) with its source, scope and tests. Report verification limits and wait for the required CI gate.
