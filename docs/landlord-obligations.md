# French landlord obligations: product requirements

**Reviewed 2026-12-31.** Scope: private residential lettings used as the tenant's main residence in metropolitan France (ordinary unfurnished and furnished leases). Commercial leases, tourist lets, overseas rules, social housing, mobility leases, individual room leases and special schemes need their own review. Imported historical data is not evidence that a lease or property was legally compliant.

## Golden sources

- [ANIL — landlord obligations](https://www.anil.org/parole-expert-logement-obligation-location-bailleur/) (overview updated 2022-09-27).
- [Service Public — landlord obligations](https://www.service-public.gouv.fr/particuliers/vosdroits/N31059?lang=en) (the user-selected index; use its [French original](https://www.service-public.gouv.fr/particuliers/vosdroits/N31059) and current linked pages for precision).

Both are reference sources for product requirements. When a rule has changed, verify the current applicable law and official dated guidance rather than freezing the older overview. This file is a development reference, not a certificate of compliance. Check municipal restrictions, special contracts and exceptions with the relevant ADIL before applying rules automatically.

## 1. Before and at letting

| Requirement | Product impact | Current app |
| --- | --- | --- |
| [Decency](https://www.service-public.gouv.fr/particuliers/vosdroits/F2042): housing must be habitable, safe, adequately equipped and free of infestation. Main-room minimum: 9 m² with height ≥2.20 m **or** 20 m³; local rules may be stricter. | Property-level readiness checklist, evidence and last review. Check [minimum furnished equipment](https://www.service-public.gouv.fr/particuliers/vosdroits/F34769) separately. A property area alone cannot prove decency. | Room threshold and separate evidence checklist `LEGAL-DECENCY-001` `LEGAL-DECENCY-002` |
| Energy eligibility for leases signed, renewed or tacitly extended: DPE classes A–F in 2025–27, A–E in 2028–33, A–D from 2034. [Decency rules](https://www.service-public.gouv.fr/particuliers/vosdroits/F2042). | Record DPE date, validity, rating, official identifier and underlying report; alert on missing/expired document or date-dependent eligibility at new letting/renewal. Never infer a rating. | Excluded classes blocked on new ordinary leases with known dates and ratings. Renewal and expiry warnings `LEGAL-DIAGNOSTIC-001` |
| [Diagnostics](https://www.service-public.gouv.fr/particuliers/vosdroits/F33463): valid DPE, lead report if construction predates 1949, electrical/gas tests when relevant systems are over 15 years old, risk and airport-noise disclosures for applicable zones. Asbestos report available on request, not routinely appended. | Store issue/validity dates, applicability (required / not applicable / unknown), source file and review status per property; link the actual versions to the lease. | Applicability and supplied report dates from manual declarations `LEGAL-DIAGNOSTIC-002` |
| [Lease documents](https://www.service-public.gouv.fr/particuliers/vosdroits/F2066): signed written lease using the official form applicable at signing; notice, entry condition report/key handover, tenant insurance certificate, conditional guarantor/Visale, agreed wear grid, condominium extract and permission/declaration to let when applicable. Include access-to-communications information. Furnished leases also need signed furniture inventory; retain exit condition report/key return and exit inventory. | Add a property/lease document registry with actual file references, dates and status, a conditional handover checklist and reminder. Prefer uploading the signed official document before building a generator. | Conditional checklist and external dossier reference. No file uploads `LEGAL-LEASE-007` |
| [Lease content](https://www.service-public.gouv.fr/particuliers/vosdroits/F920): legal identities and premises, fiscal identifier, description/amenities, effective date and term, financial terms; previous rent, works since previous lease, energy costs and local rent-control fields when applicable. | Distinguish contractual dates/renewal from actual entry/exit. Store legal landlord type and contract regime. Add data only as required for the selected regime or document. Templates dated from 2026-10-01 are not interchangeable with older versions. | Content checklist and dated unfurnished model guidance `LEGAL-LEASE-004` |

A valid individual DPE may qualify for a new official free label from 2027-01-01 due to the electricity factor changing from 1.9 to 1.7 ([Service Public update](https://www.service-public.gouv.fr/particuliers/actualites/A18446)). Keep the original and the official attestation; do not model this as automatic improvement or extension of expiry. `LEGAL-DIAGNOSTIC-003`

Eligibility checks apply to prospective leasing/renewal, not to importing past contracts or producing existing tenants' payment records. Record unknowns explicitly. A checklist must not claim that a certified inspection or local permission has been obtained.

## 2. During the lease

| Requirement | Product impact | Current app |
| --- | --- | --- |
| [Rent receipts](https://www.service-public.gouv.fr/particuliers/vosdroits/F2066): free full receipt on request; separate partial-payment acknowledgment; email requires tenant agreement. | Generate distinct archived PDFs and record request date, electronic delivery agreement, signed/sent status, channel and date. Show pending requests in global **À traiter**; never mark sent on generation. | Optional due-level request; explicit consent and signed handover records for full and partial receipts `LEGAL-RECEIPT-001` `LEGAL-RECEIPT-002` `LEGAL-RECEIPT-003` `LEGAL-RECEIPT-004` |
| [Recoverable charges](https://www.service-public.gouv.fr/particuliers/vosdroits/F947): ordinary unfurnished leases use provisions and annual actual-cost reconciliation. Furnished and qualifying shared leases may use a contractual forfait with no subsequent reconciliation ([furnished requirements](https://www.service-public.gouv.fr/particuliers/vosdroits/F2066), [colocation](https://www.service-public.gouv.fr/particuliers/vosdroits/F34661)). | Validate charge method against an explicit contract regime. Do not equate every joint tenancy with legal colocation. Flag existing ambiguous records; never silently change signed terms or historical receipts. | Server checks with explicit qualifying colocation `LEGAL-LEASE-001` `LEGAL-CHARGES-001` |
| Annual reconciliation for provisions: justify estimated/previous costs, issue a breakdown and allocation one month before regularization, keep supporting evidence available for six months after the statement; conditional monthly collective-consumption and annual non-individual water reporting. [Service Public](https://www.service-public.gouv.fr/particuliers/vosdroits/F947). | Add financial year, actual recoverable expenses vs provisions, tenant allocation period, balance (refund or additional amount), sent statement and document evidence. A flat charge must not create an annual adjustment. Add reminders only if applicable. Connect syndic imports to document/charge categories later. | Operator-entered annual calculation and disclosure reminders. No expense imports `LEGAL-CHARGES-002` `LEGAL-CHARGES-003` |
| [Landlord works](https://www.service-public.gouv.fr/particuliers/vosdroits/F31699): landlord handles non-tenant repairs and repairs due to wear or force majeure; inform tenant before work, respect lawful access, proportionate rent decrease when qualifying works exceed 21 days. Maintain peaceful enjoyment; never enter without tenant agreement ([ANIL](https://www.anil.org/parole-expert-logement-obligation-location-bailleur/)). | Track incident, owner/tenant responsibility decision, urgency, contractor, quotes/invoices, notices/appointments, actual dates and completion. Flag long works for manual rent adjustment with evidence, not automatic alteration of issued dues. | Responsibility, access, notice and duration warnings `LEGAL-WORKS-001` `LEGAL-WORKS-002` |
| Disturbance reports may require formal action by the landlord ([ANIL](https://www.anil.org/parole-expert-logement-obligation-location-bailleur/)). | Optional generic incident/correspondence record; manual legal review and proof of notification. No automatic notices or sending. | Manual notification reminder `LEGAL-PEACE-001` |

## 3. Entry, departure and deposit

- [Security deposit rules](https://www.service-public.gouv.fr/particuliers/vosdroits/F31269): for ordinary monthly advance-payment contracts, cap the deposit at one month's rent excluding charges (unfurnished) or two (furnished). Other regimes/payment schedules differ; no deposit under mobility lease. Do not mix the deposit with rent credits or treat it as final-month payment. `LEGAL-LEASE-002`
- Record amount actually received separately from the contract amount. On departure, distinguish key-return date, entry/exit inspection comparison, supported deductions, forwarding address and return of the balance; compute or flag the applicable return deadline, with evidence of any exception. `LEGAL-DEPOSIT-001`
- [Lease terms](https://www.service-public.gouv.fr/particuliers/vosdroits/F920): term depends on regime, lessor type and exceptions. Renewal and notice are not the same thing as actual departure. The current `end_on` drives occupancy and scheduling; avoid terminating an active tenancy just because its contractual term passes. Never automate a legal notice from a guessed deadline. `LEGAL-LEASE-005`
- Store historical tenants, links to notices/lease amendments and actual key return by property. For an unfurnished landlord notice to sell or move in, include the required information notice ([Service Public F2066](https://www.service-public.gouv.fr/particuliers/vosdroits/F2066)). Keep document generation/manual review separate from automatic sending. `LEGAL-LEASE-006`

- [Tenant notice and the final month (Service Public F1168)](https://www.service-public.gouv.fr/particuliers/vosdroits/F1168). For ordinary main-residence leases, verify the last day owed before closing the lease. A tenant giving notice generally owes rent and charges through notice expiry unless an agreed replacement tenant moves in earlier. Returning keys alone can precede this date. Check the actual notice, agreement and reletting dates separately. The application uses one inclusive end date for occupancy and billing. It does not determine legal notice dates or decide contested cases. `LEGAL-LEASE-003`
- For an existing full calendar month, review rent and charges separately using days owed through the confirmed inclusive end divided by actual calendar days in that month. Component rounding to the nearest cent with half-cent ties upwards is an application convention. Preserve the recorded charge method. [Service Public F947](https://www.service-public.gouv.fr/particuliers/vosdroits/F947) distinguishes provisional payments subject to annual reconciliation from a contractual flat amount without that reconciliation. A generic historical label stays generic. Confirming an exit does not perform an annual reconciliation or establish that a given charge method was permissible. `LEGAL-LEASE-003`

## 4. Application boundaries

The wizard checks ordinary terms and preserves unchanged legacy terms during contact edits. The explicit archive option requires an end date before the database business date. It preserves historical facts even if the current rules would reject them. Unknown or special regimes require manual review. Advance frequency affects the deposit cap only. Scheduling remains monthly.

Use **Locations → Obligations du bail** for the latest review. Each save appends a set of declarations. Conditional evidence may appear after saving. The review checks standard terms, works and departure deadlines without changing occupancy or posting payments, debts or refunds. Use the actual key return date and compare the inspections. Keep the signed evidence, official DPE and any replacement attestation outside the application. Review alerts reflect the latest declarations and current lease terms when the page is opened.

The checklist cannot verify the authenticity of documents, local applicability, recoverability of costs or physical conditions. Special cases such as mobility and student leases remain outside the ordinary rules. A completed checklist is not a certificate.

### Recorded departure with protected historical periods

The last day owed (inclusive) is the existing lease end used for scheduling and
overlap prevention. A known actual departure and key handover date may be recorded
separately; the portfolio retains its legal letting status until that last day. The operator verifies notice, reletting and the last day owed; these
facts are not inferred from keys alone ([Service Public: tenant notice](https://www.service-public.gouv.fr/particuliers/vosdroits/F1168)).
An already adjusted or irregular period, or a changed start boundary, is not automatically prorated from a partial snapshot. After explicitly retiring the affected unprotected dues and saving the verified dates, re-confirm any resulting gap overlapping a retired snapshot from the contractual evidence in **Loyers**. This includes a whole-month gap left by a retired irregular period. The original snapshots remain accessible in the read-only financial history.

If any affected due contains an allocated credit, actual receipt request or archived receipt, the explicit
departure confirmation places **all** affected periods in reconciliation, preserves
their original snapshots and payments, and records the last day owed atomically.
Existing archived PDFs remain downloadable as historical documents. Expected rent
and outstanding balances exclude held periods; actual received allocations remain
visible. Existing full and partial records cannot trigger new claims, issue
documents, record credit/corrections or mark delivery. The original due continues
to reserve its covered days within the old lease, preventing duplicate scheduling.
The next tenancy may start only after the verified last day owed.

This release intentionally does not implement a financial rectification document
or a legal settlement engine. Review the final account and preserve independent
supporting paperwork. A pending reconciliation action remains until the operator explicitly confirms
that external reconciliation was actually completed and records its date and
supporting reference. Confirmation closes the task only; it does not create cash
entries, change the original financial snapshot, mark document delivery or allow
new receipts for that original due. The true revised amounts and any further bank
activity must be tracked separately until a later reviewed financial correction
workflow is implemented. No debt forgiveness is performed, nor may held lease
dates be reopened/changed again through the normal editor.

Deposit return follow-up uses the actual key handover date in the lease, not an editable duplicate in the review. Existing review dates are retained in immutable earlier revisions. A mismatch remains unresolved until the actual date is recorded and the operator explicitly chooses the verified lease date. After actual key handover the dashboard requests a deposit verification, independently of the selected month, even without a previous review. Unknown or conflicting historical facts do not assert a debt or deadline; archive-only verification is a secondary action. A repayment reminder replaces verification only after an explicit verified outstanding balance, known inspection comparison, received deposit and supported deductions. An independently verified zero balance is recorded against the current key date without requiring a deadline calculation; do not infer it from the contractual deposit amount. Recording an actual full repayment requires its amount, date between lease start and today, and reference, and stops the reminder without altering rent or generating a bank transaction. A repayment before the tenancy began requires manual review. Changing an already recorded repayment requires a new correction reason; earlier reviews remain immutable. A changed key date invalidates the previous confirmation. Partial repayment or exceptional regimes still require a separately verified manual reconciliation.
