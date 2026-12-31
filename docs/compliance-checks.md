# Automated compliance checks

Every requirement in sections 1–3 of the [landlord guide](landlord-obligations.md) has an ID in the [register](../tests/compliance/requirements.json). Add IDs to each new table row or bullet. Static checks reject unmatched IDs and missing evidence. The unit job also checks each cited Rust test against actual passing results. Backend assertions run in the separate integration job.

- `tested` covers an existing application path, currently receipt eligibility and rendering.
- `domain-only` covers a [pure decision or checklist](../src/obligations.rs) with fictional inputs. The application does not yet collect or enforce these inputs. The guide's current-app column tracks those gaps. Conditional documents, valid-through dates, local rules, exceptional regimes and supporting proof need human review.

To reproduce the execution check in Bash, run the following from the repository root.

```bash
(
  set -eo pipefail
  results=$(mktemp)
  trap 'rm -f "$results"' EXIT
  cargo test --locked --lib --bins -- --color never | tee "$results"
  python3 scripts/check-compliance.py --unit-results "$results"
)
```

Primary legal references are [ANIL landlord obligations](https://www.anil.org/parole-expert-logement-obligation-location-bailleur/), [Service Public landlord obligations](https://www.service-public.gouv.fr/particuliers/vosdroits/N31059) and controlling legal texts. The [rent receipt reference](rent-receipts.md) documents the implemented receipt scope. Legal source review and regulatory updates are separate from CI; the checks must not depend on a live web request or on an AI interpreting laws during the build.

Browser tests use `@axe-core/playwright` with WCAG 2.2 A/AA tags and fail on detected violations in the wizard steps, lease history and main pages at desktop/mobile viewport sizes. Playwright also tests validation, keyboard navigation, focus and actual persistence. See [W3C conformance guidance](https://www.w3.org/WAI/WCAG22/Understanding/conformance): automated testing covers only part of accessibility, and does not establish full WCAG conformance.

This pipeline is a set of reproducible regression checks, not a certificate of legal or accessibility compliance. Do not claim that a real dwelling, signed lease, document delivery or special legal regime is compliant merely because CI passes.
