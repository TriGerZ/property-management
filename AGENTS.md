# Repository standards

This is a local, single-user landlord application. Keep code, comments, logs and documentation in English; keep the interface and tenant-facing documents in French. Start with the [architecture](docs/architecture.md) and [developer guide](docs/development.md). Keep the smallest change that solves a demonstrated need. Do not introduce speculative services, frameworks or deployment infrastructure.

## Preserve the ledger

- Use integer cents. A due is a snapshot of rent and charges for a specific lease and period. Never infer the allocation from an amount alone.
- Record confirmed credits transactionally with unique references. A replay must not create another payment. Keep personal and SCI records distinct.
- Exact settlement permits a rent receipt (*quittance*); a partial credit permits a distinct payment receipt (*reçu*). An overpayment is not an exact settlement. Preserve issued PDFs, their recipients and amounts, and return the archived bytes on repeat download. Generating a document does not mean it was sent.
- For a rule change, start with the [official receipt references](docs/rent-receipts.md) or [landlord obligations](docs/landlord-obligations.md). Record the applicable source, scope and test evidence in the [compliance register](tests/compliance/requirements.json). Passing checks is not legal or accessibility certification.

## Validate and deliver

- Use fictional data only in fixtures, screenshots, logs and PRs. Never commit credentials, private documents, banking exports or database backups. Keep real files outside the checkout and Docker build context. See [security](SECURITY.md).
- Match tests to risk: pure rules and in-memory rendering → Rust unit tests; SQL, migration, concurrency, PDF persistence or restore → isolated backend integration; navigation, forms and accessibility → browser integration. For every bug fix, first add a regression unit test when the failing behavior can be isolated, run it against the unfixed behavior and confirm it fails for the expected reason (RED). If the defect depends on real storage, concurrency or browser behavior, reproduce it first with the appropriate isolated integration or browser test instead; do not mock away the defect merely to call it a unit test. Then fix the behavior, rerun the regression and affected suites (GREEN), and report the evidence and any verification limits in the PR. A compile error or a newly missing symbol is not evidence of a behavioral regression. Keep the suites separate; use the [documented entry points](docs/development.md#5-tests).
- Branch from current `main`, keep the diff focused, and open a PR. Never push directly to `main`, bypass the required CI gate or merge a PR on the owner's behalf. Report what passed and what was not verified.
