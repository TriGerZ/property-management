# Property Management

A single-user property management assistant with public source code and private, local data. Source code, documentation and logs are in English; the French UI and tenant-facing rent receipts remain in French. No actual tenant data or secrets are committed.

## Try 0.2 with fictional data

With Docker Compose and Bash (including Ubuntu under WSL), run:

```sh
bash scripts/demo.sh
```

Open <http://127.0.0.1:8082>. The opt-in demo creates a realistic fictional portfolio relative to the current month:

- Six properties (five occupied and one vacant), including an individually owned home, furnished and unfurnished apartments, and an SCI-owned property.
- Eight leases with former, current and planned tenants, including a change of tenant and a pending partial first month.
- Over a year of rent history with different rents, charges, due days and deposits. The current month includes a fully paid rent awaiting a receipt, a partial payment, unpaid rents, and an overpayment; one prior month remains outstanding.
- Real downloadable PDF rent receipts for settled historical rents, plus partial-payment receipts (one superseded by a later full receipt and one still to generate), all created through the application document workflow.

Try the dashboard's action list and filters, property and tenant histories, payment entry, generation and download of a receipt, and confirmation of an incomplete month. The synthetic fixture is [scripts/demo-data.sql](scripts/demo-data.sql). All names, addresses, financial amounts and contacts in it are invented; never replace it with a personal export. The current MVP does not yet support expense records or lease attachments.

The demo uses a separate PostgreSQL database on temporary storage and never touches the standard application's database or its volumes. Running the script again while the demo database is running does not duplicate records or overwrite your edits. To start over, remove **only** the demo stack and relaunch:

```sh
docker compose -p portfolio-demo -f compose.demo.yml down
bash scripts/demo.sh
```

Stopping the demo database also discards its temporary data. Your regular application remains available on port 8080.

## Get started

Follow the [developer onboarding guide](docs/development.md) for installing the toolchain and VS Code, cloning the repository, generating the local secret, starting the containers on macOS/Windows, running tests and native debugging.

Once configured:

```sh
docker compose up --build -d --wait --wait-timeout 90
```

Once Compose reports the application healthy, open <http://localhost:8080>. The app binds only to localhost. Do not expose it on a LAN or the internet without authentication and TLS. Before entering real data, follow the [backup and recovery guide](docs/backup-restore.md). PostgreSQL uses a persistent Docker volume. `docker compose down` preserves the volume; do not use `down -v` on real data. Keep `.env` private and keep exports, backups and personal documents outside the checkout. Mac and Windows must use one running instance and one database; do not run two independent copies against the same portfolio or sync live PostgreSQL files through iCloud.

## MVP 0.2

- Configure landlord details once in **Paramètres**. Add a property, open **Locations**, and review the lease details before saving. List joint tenants together as they should appear on the receipt.
- **Tableau de bord** totals rent periods starting in the selected month (the current one by default). Receipts of money count towards the period they settle. Outstanding late balances from earlier months remain in the priority list.
- **Loyers → Virements à rapprocher** records an actual incoming bank credit independently of its rent allocation, including early or unidentified payments and credits received after a quittance. The original amount, date and unique reference remain in one ledger; verify the receiving owner and destination explicitly. Unknown ownership stays unknown until confirmed. Pending credits do not affect rent totals. Return a genuinely received but misallocated credit to this list using **Remettre le virement à rapprocher** (not cancellation), retaining its amount, date and reference. Before rematching a direct-entry credit, record its actual bank source; an original due is not proof of the receiving account. Previously verified account ownership remains protected. Correct or cancel an erroneous unmatched entry with a reason; the original evidence remains in history. Whole-credit matching only, no automatic matching or sending.
- **Loyers** generates full calendar months from the selected financial tracking start. When adding a tenancy started before the current month, explicitly choose full tracking or enter its first tracked day; earlier periods remain unknown, not paid or overdue. A completed historical lease explicitly recorded as an archive generates no dues unless you explicitly choose financial tracking. Confirm amounts and deadlines for incomplete months separately. Record each confirmed credit with its unique reference. If an open payment or reallocation form becomes outdated, review the refreshed due and select the target again before recording the actual credit.
- Changing tracked rent, charges, charge mode or due day requires an effective first-of-month date that does not overlap a recorded due. Earlier terms remain in the schedule history; confirm verified old terms before adding missing historical months or extending the tracked past. A completed archive without financial tracking may keep unknown amounts blank. Historical due identities require explicit verification rather than relying on current landlord details.
- **Locations → Obligations du bail** checks declared documents, room size, energy eligibility, charges, works and departure. Keep supporting files outside the app. A warning calls for manual review.
- Record requests and actual signed handover of full or partial receipts in **Détail des paiements**. A request is optional for voluntary full receipt delivery. Generated documents remain in **À traiter** until actual handover is recorded; older documents without evidence remain unknown rather than being marked sent. An erroneous request recorded before PDF generation can be retracted with explicit confirmation and a reason; the previous facts are preserved and consent remains independent. Electronic delivery requires explicit consent. The app does not send mail.
- From **Détail des paiements**, correct an individual due's amounts, charges mode or deadline before any active payment or issued document; correct a confirmed identity before issuance, retaining the original landlord and rental-address provenance if a credit was ever linked. A reason is required and the previous values remain in the correction history, including after retirement. The lease terms and other dues are not changed.
- In **Détail des paiements**, use **Corriger le versement** to correct a date or amount, reverse a mistaken entry, move one whole credit to another due of the same landlord, or record a completed surplus refund. Provide a reason. The original reference remains reserved. Issued documents protect the payments they cover.
- When shortening a lease, enter the last day owed after checking notice and reletting dates. Review the [proration rules](docs/landlord-obligations.md), confirm the deadline and save the lease and replacement due together for a complete final month. An unpaid irregular or already adjusted period, or a clipped first period, can instead be retired after reviewing the date correction. In **Loyers → Périodes à confirmer**, enter the actual new amounts, charge mode and deadline; an overlapping retired snapshot prevents even a complete month from being generated automatically. Review the replacement identity before issuing a document. A credit, valid receipt request or archived receipt on any affected period opens a separate review with links to the original records. Resolve actual entry errors in **Détail des paiements** before confirming the departure. For real credits or archived documents, confirm the verified last day owed and record departure and keys if known. The original periods are held for reconciliation, not counted as current claims. Archived documents and actual credits remain protected; the final rectification requires separate supporting paperwork. After an upgrade, verify historical identities on the due before generating new documents.
- **Documents** lists issued PDF receipts, also available from each property. The correction link permits a reasoned change to an incorrect handover declaration and keeps both its old and new facts. An erroneous PDF is explicitly marked for external rectification; archive the verified corrective document separately and enter its actual date and reference. The original PDF and its delivery history remain intact. You may separately archive the verified external corrective PDF (up to 2 MiB) and declare its actual signed handover. This is not automatic revocation, generation of a replacement PDF, or sending. Search by property or tenant and filter by document type and rent period. The dashboard shows the first three priority actions with the remaining actions accessible in a disclosure; global rents default to the current month, with an explicit all-history view, and both rent and document lists paginate ten items at a time. Issue a rent receipt after exact settlement, or a distinct payment receipt for a partial credit. Verify the landlord and tenant details, and sign the PDF before transmission. See the [official-model receipt reference](docs/rent-receipts.md). Repeat downloads return the archived bytes.
- Existing properties retain their own landlord names. Complete legacy leases before enabling scheduling. Read the [upgrade notes](docs/development.md#upgrading-to-02) before deployment.

Bank, syndic and iCloud integrations, automatic IRL adjustments, contract generation and sending remain deferred.

## Validate

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --lib --bins
python3 scripts/check-compliance.py
bash scripts/integration.sh all
```

See the [developer guide](docs/development.md#5-tests) for prerequisites and targeted suites. The required **CI gate** checks all five jobs, including both suites against the same packaged image.

## Project references

- [Contributing](CONTRIBUTING.md) and [architecture](docs/architecture.md)
- [V24 design reference and implementation status](docs/implementation-v24.md)
- [Landlord obligations](docs/landlord-obligations.md), [receipt rules](docs/rent-receipts.md) and [what compliance checks verify](docs/compliance-checks.md)
- [CI quality and security policy](docs/ci-quality.md)
- [Security and private reporting](SECURITY.md)

Cancelled dues are excluded from active claims and summaries, but their original entries, receipt archives and full revision chains remain consultable in each lease's read-only financial history. The archive distinguishes cancellation of an erroneous entry from a declared actual refund; it does not calculate a new balance or provide a bank ledger.
