# Automated compliance checks

The [requirements manifest](../tests/compliance/requirements.json) records the verified official rule, review date, status and named test evidence for each implemented rule. `python3 scripts/check-compliance.py` runs in Static checks and rejects missing or malformed trace links. The referenced unit and backend tests then run normally; they—not the existence of the links—provide behavioral evidence. A rule still awaiting implementation is explicitly listed as such.

Primary legal references are [ANIL landlord obligations](https://www.anil.org/parole-expert-logement-obligation-location-bailleur/), [Service Public landlord obligations](https://www.service-public.gouv.fr/particuliers/vosdroits/N31059) and controlling legal texts. The [rent receipt reference](rent-receipts.md) documents the implemented receipt scope. Legal source review and regulatory updates are separate from CI; the checks must not depend on a live web request or on an AI interpreting laws during the build.

Browser tests use `@axe-core/playwright` with WCAG 2.2 A/AA tags and fail on detected violations in the wizard steps, lease history and main pages at desktop/mobile viewport sizes. Playwright also tests validation, keyboard navigation, focus and actual persistence. See [W3C conformance guidance](https://www.w3.org/WAI/WCAG22/Understanding/conformance): automated testing covers only part of accessibility, and does not establish full WCAG conformance.

This pipeline is a set of reproducible regression checks, not a certificate of legal or accessibility compliance. Do not claim that a real dwelling, signed lease, document delivery or special legal regime is compliant merely because CI passes.
