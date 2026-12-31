# Architecture — Property Management

## Constraints and principles

A private, single-user application with a French responsive UI and French tenant-facing receipts, but English code, comments, logs and documentation. No tenant accounts, role management or multi-tenant infrastructure. Apply KISS, SOLID, DRY and YAGNI: one modular deployable application and PostgreSQL. Local Docker Compose first; no additional paid service. The host must be running for local automated processing. A future Kubernetes deployment can reuse the same OCI image and use Argo CD for GitOps. Do not introduce Kubernetes resources in the MVP.

## MVP 0.2

- Properties and leases, keeping personal assets and SCI accounting distinct. No real data in the repository.
- Explicit rent dues in cents (base rent plus charges). Enter and review pro-rated amounts, revisions and adjustments rather than inventing them from a date.
- Payments: confirmed bank credit, stable source reference, reconciliation to a specific lease and period. Never allocate ambiguous or duplicate transactions. Partial payment does not qualify for a full rent receipt.
- Receipts: generate an immutable PDF, issue idempotently and export it. Send only after recipient verification and consent. No automated sending until the real workflow is verified with test data.
- Documents list issued PDF receipts. External archives and imports are deferred. The application must not store bank or portal passwords. LoDaWeb and KALLIA integrations depend on a valid authenticated session and portal availability; retain a manual import fallback.

## Technical decisions

- Rust stable, Axum/Tokio, pure Rust domain logic.
- PostgreSQL 18 and SQLx; parameterized SQL, constraints and transactions, versioned SQL migrations. No floating-point money calculations.
- Server-rendered HTML with Askama and CSS; add HTMX only if needed. No separate frontend framework.
- Environment-based configuration; no checked-in secrets. Loopback-only by default. The origin guard is not authentication. Do not expose the app on a LAN or the internet without authentication and TLS. Back up PostgreSQL and store source documents separately.
- One Docker Compose stack (app and PostgreSQL). Use a single shared instance when accessing the app from both Mac and Windows; avoid multiple independent databases or iCloud sync of database files.
- [GitHub Actions](../.github/workflows/ci.yml) runs static checks, unit tests with coverage, and one image build. Backend/recovery and browser/accessibility each test that exact image. The required **CI gate** checks all five results. See the [CI graph and local commands](development.md).

## Priority test cases

1. No payment, partial payment, exact full payment, and overpayment.
2. Replayed transaction reference: no duplicate database write or sending.
3. Equal rents across two properties: never reconcile by amount alone.
4. Immutable receipt: later lease changes cannot alter a previously issued PDF.
5. Personal property and SCI records remain distinct; import must never move a private document into a shared folder.
6. Import failure: no partially validated payment or file.

## Scheduling and settlement

Saving a lease and visiting the dashboard or rent pages fills missing full months. No scheduler process is required. PostgreSQL supplies the business date. Lease dates are inclusive. Days 29–31 fall on the last day of shorter full months. Partial months require explicit rent, charges and deadline, including a lease that starts and ends in one incomplete month. An unamended lease first entered during its start month or earlier can prefill a proposal for a complete contractual partial boundary month. The proposal rounds each component by the actual calendar-day fraction, and suggests the contractual due day clipped to the month and no earlier than the interval start. These are editable suggestions, not entries: confirming remains mandatory. Existing/migrated leases and leases whose financial terms or dates have changed do not prefill historical amounts. Partial gaps left by other dues are not prorated automatically. A prefilled form carries the lease row version, checked under the lease lock before saving. The server verifies the exact pending interval under a lease lock. The unique lease/start constraint handles concurrent schedule refreshes.

Dues snapshot rent, charges, charge mode, tenant and landlord identities, addresses and ownership. Scheduling subtracts covered intervals from each lease month, including legacy periods spanning month boundaries. Any uncovered fraction requires manual confirmation. A lease edit can retire affected dues only after explicit confirmation and only if every affected due has no active credit or issued document. Retired rows stay in the database. For a shortened final calendar month, the server prepares a read-only review using the original due. The operator confirms the prorated amounts and deadline. The server locks the property, lease and relevant dues, rechecks payment and document state, and verifies the lease row version, dates and period IDs. Retirement, replacement and lease changes commit together. The replacement keeps the original identities and charge method. Protected periods lead to separate reconciliation with the original documents and payment correction controls. A reversed entry remains in the audit history. Irregular historical periods require individual review.

Bank credits retain their original reference, amount, date and due. Corrections append a dated revision with a reason. The latest revision determines the effective allocation. A zero allocation represents a reversal or full refund. Reallocation moves an entire credit to an explicitly selected due with matching confirmed ownership, landlord name and address. The app records completed refunds up to the smaller of the remaining credit and the surplus, with the confirmed actual refund date and amount separately from the original bank credit. Older refund revisions without dates retain unknown dates; the audit does not infer a date from the revision timestamp. To avoid contradicting an actual transfer, an allocation with a recorded refund (including an older undated revision) cannot be corrected, reversed or reallocated through the ordinary correction screen. Further verified surplus refunds remain possible. Rectifying a historical refund is outside this focused workflow and requires reconciliation of bank evidence. These events preserve the evidence required for future cash-year reporting; future annual finances must use the dated credit and outgoing refund events, not group net allocated balances by the original credit date. The period-based ledger remains an allocation view, not a fiscal report. It does not initiate transfers or refunds.

Payment, correction and issuance share a due lock. Reallocations lock both dues in ascending ID order and check the submitted revision. A final receipt closes its due. A partial receipt freezes credits through its position in bank date and payment ID order, including for legacy PDFs with no saved cumulative amount. Later credits and their corrections remain possible outside that protected interval. A unique payment reference prevents replay even after reversal.

The dashboard counts credits against the month of the period start. A balance becomes late the day after the deadline. The final credit date distinguishes a late settlement from an open arrear. Document lists read the same ledger as the rent pages. Receipt generation creates a pending delivery record in the same transaction. Actual signed handover is a separate operator declaration (optional full-receipt request, explicit email consent, actual date and channel). Existing archived documents without tracking remain unknown; a generation retry cannot change their state.

### Corrections to issued document evidence

The correction page is scoped to the archived full or partial document. Corrected delivery declarations update the current tracking projection in the same transaction as the previous and new immutable facts, with an explicit reason. Corrections compare the current delivery row version and latest review event under the due lock. A retracted full-receipt declaration can become actionable again; a partial receipt already replaced by a full receipt does not create a new delivery task. Once reviewed, all subsequent changes to the declaration use the correction page rather than the original form.

A PDF error has a separate open/resolved review: opening a rectification suppresses delivery tasks for the original and creates an explicit rectification task. Completion requires an actual external document date and a reference to accessible evidence. A mistaken open review can be abandoned with a verified reason without fabricating a document; the last effective resolved review (if any), including its archive and handover, is restored. The UI distinguishes the original PDF from the external rectification and never declares the original legally invalid. It does not generate or send the corrective PDF; the operator may archive a verified external PDF separately, up to 2 MiB, with immutable bytes attached to the rectification event. The upload detects the PDF file format, not the contents or accuracy; downloads are attachments only. The corrected document's actual handover is another append-only declaration, independent of the original. A change to an issued financial statement may need separate reconciliation and supporting paperwork, and the original settlement and recipients are preserved. Held departure periods are read-only. Document review events have their own backup inventory fingerprint and are not a second accounting ledger.
