# Rust engineering roadmap

The first stage focused on receipt issuance because it combines financial decisions, row locks, PDF rendering and archival in one request. A mistake here can change what a tenant receives. Keep the existing single application and PostgreSQL database. Preserve the French interface and document formats.

The incremental module structure and dependency decisions are in the [architecture plan](architecture.md#incremental-rust-module-layout), tracked by [issue #69](https://github.com/TriGerZ/property-management/issues/69). Complete the structural work in its stated dependency order before benchmarking; avoid repeating already merged extraction and reliability work.

The checked first-stage items were completed in [PR #67](https://github.com/TriGerZ/property-management/pull/67) and [PR #68](https://github.com/TriGerZ/property-management/pull/68). The remaining measurements and investigations have their own issues; follow the architecture plan's dependencies before doing them.

## P0 — Make receipt issuance safer to change

- [x] **1. Establish the baseline.** Map existing [backend scenarios](../tests/integration/smoke.sh) to the cases below. Add isolated PostgreSQL tests only for missing cases. Record the scenario names and results in the PR. If coverage is complete, include that evidence in PR 2 and skip a separate change.

  | Scenario | Required outcome |
  | --- | --- |
  | Unpaid, partial, exact and excess credit | Only exact settlement allows a quittance. A partial credit allows a distinct reçu. |
  | Replay a confirmed credit against two equal dues | One payment remains on the explicitly selected due. Personal and SCI records stay separate. |
  | Submit the same issuance twice concurrently | One archived document remains. Repeat downloads return identical bytes. |
  | Edit lease details after issuance | Archived bytes, recipient and amounts stay unchanged. Issuance alone never records delivery. |

- [x] **2. Extract the issuance operations.** `issue_receipt` and `issue_payment_receipt` in [receipts.rs](../src/web/receipts.rs) call the two transaction operations in [issuance.rs](https://github.com/TriGerZ/property-management/blob/43a22884a2a2fd0c30f0400a45a7dfb01f08061d/src/web/issuance.rs). Keep request decoding, redirects and HTTP errors in the handlers. Give each operation a clear transaction boundary covering locking, revision checks, eligibility and archival. Share only identical steps. Preserve lock order and existing retry behavior. Finish when the baseline passes unchanged and the operations can run without constructing an HTTP request.

## P1 — Improve reliability during normal operation

- [x] **3. Handle shutdown in [main.rs](../src/main.rs).** Drain active requests on Ctrl+C and container SIGTERM within the configured stop window. Exercise shutdown during issuance in an isolated stack. After restart, verify readiness and retry the request. The archive must contain one complete document with no duplicate payment or delivery event.
- [x] **4. Add privacy-safe diagnostics.** Use existing tracing to record route templates, status and elapsed time. Distinguish database and rendering failures. Exercise success and failure with fictional data and inspect captured logs for names, raw paths, query strings, form values, credentials and PDF contents. None should appear.
- [ ] **5. Measure rendering before changing concurrency.** [Issue #64](https://github.com/TriGerZ/property-management/issues/64). After the structural roadmap, compare rendering time, transaction duration and concurrent readiness latency with and without receipt traffic on the same machine. Record the workload and results. If rendering consistently delays unrelated requests, test bounded blocking work and repeat the measurements and P0 scenarios. Moving CPU work off Tokio workers alone does not shorten row locks. Keep the simpler implementation if there is no measurable benefit.

## P2 — Reduce mistakes in frequently changed code

- [ ] **6. Isolate one compliance rule.** [Issue #65](https://github.com/TriGerZ/property-management/issues/65). Start with deposit validation in [compliance/deposit.rs](../src/web/compliance/deposit.rs). Keep form decoding and French messages in the web layer. Test the pure rule at the cap, just above it and with missing terms. Verify the same browser outcomes. Apply this pattern elsewhere only where it simplifies testing.
- [ ] **7. Strengthen Rust guardrails.** [Issue #66](https://github.com/TriGerZ/property-management/issues/66). Check the existing build against `unsafe_code = "forbid"` and Clippy restrictions for `dbg!` and `todo!`. Adopt clean checks without sweeping exceptions. Where a call accepts interchangeable integer IDs, pilot distinct due and payment ID types. Confirm swapped arguments fail to compile and valid database round trips still pass.

## Verification for each change

Follow the [developer guide](development.md#5-tests). Run formatting, strict Clippy and Rust unit tests. Run the backend suite for SQL, locking, archival and recovery changes, and the browser suite for forms, navigation and accessibility. Use fictional data only.

For a defect, first reproduce the failure at the appropriate test level, then record failing and passing evidence. Keep any change to a regulated rule separate and update the [compliance register](../tests/compliance/requirements.json) with its source, scope and tests. Report verification limits and wait for the required CI gate.
