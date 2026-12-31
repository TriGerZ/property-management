# CI quality and security policy

`CI gate` remains the single required check. These checks are steps in the existing five producer/test jobs, not extra jobs or hosted services.

| Scope | Merge-blocking signal |
| --- | --- |
| Rust unit coverage | At least **70.0% project line coverage**. The baseline immediately before these changes was 71.27% on main (3,321/4,660 lines); the margin permits modest variation without losing significant verified coverage. The pinned instrumenter uses the same library/binary targets and dependency exclusion for LCOV, summary and HTML. Browser/backend tests do not inflate it. |
| Final container | [Trivy](https://trivy.dev/latest/docs/target/container_image/) scans the exported archive consumed by both integration jobs, not a rebuilt or remote tag. HIGH and CRITICAL findings with known fixes block the build. OS and discoverable library packages are covered; linked Rust dependencies not discoverable from binaries are checked separately via the existing `cargo deny` lockfile audit. |
| Browser tooling | `npm audit --package-lock-only --include=dev --audit-level=high` uses the browser test lockfile against the npm registry. High and critical advisories fail, even though these packages are not shipped in the runtime image. |
| Requirement evidence | Static checks reject empty anchors and missing evidence. Rust links must name annotated unit tests which also pass the actual CI run. Backend anchors must appear in supported assertions in the integration scripts; the packaged backend suite must pass. These are traceability checks, not a legal or accessibility certificate. |

The scanner release and SHA-256 are both pinned. For an update, verify the Linux x86-64 asset digest on the [official release](https://github.com/aquasecurity/trivy/releases), update both together and rerun CI. Scanner and audit database access is required; outages are errors, never a clean scan. A clean gate does not exclude vulnerabilities of lower severity, without known fixes, or unknown to the data sources.

Prefer a patched base or lockfile over an exception. Do not blanket-ignore findings or lower the coverage floor to unblock a PR. If an exception is unavoidable, document its exact identifier, affected package, rationale, owner and expiry for separate review before changing the gate. Raise the floor as coverage improves.

## Routine security scans and manual CI

Run **CI** manually from the Actions tab with **Run workflow**. The protected PR/push checks and the five-job gate are unchanged. Static checks also run `python3 scripts/check-markdown-links.py` against Git-tracked relative Markdown destinations and ATX heading anchors (inline links/images and reference definitions, excluding code examples and external URLs). The checker supports single-line inline destinations (plain or angle-bracketed), escaped/balanced parentheses, percent-encoded paths, reference definitions and ATX headings with simple formatting and explicit HTML anchors. It does not implement a full Markdown parser: multiline or deeply nested constructs, Setext headings and fragments in non-Markdown files are outside its supported syntax. Prefer simple relative links and ATX headings in repository docs. This does not test the availability of external websites.

[Weekly security](../.github/workflows/security.yml) runs on the default branch every Monday at 05:37 UTC, and can be dispatched manually on `main`. It audits the current lockfiles, builds the current main revision with refreshed base images and scans that archive with the same pinned Trivy script as CI. It uses a fresh vulnerability database and does not rerun tests, publish an image or change the required gate. The result appears under Actions; it is a separate security signal, not a proof that a previously deployed image remains safe.

The shared scanner and Rust audit scripts are `scripts/scan-image.sh` and `scripts/audit-rust-dependencies.sh`. Update the single pinned version and checksum in each script together. The CI browser suite installs Chromium's headless shell and WebKit once in the existing browser job; the WebKit check is a focused mobile navigation smoke, not a second full test matrix or a Safari certification.
