# CI quality and security policy

`CI gate` remains the single required check. These checks are steps in the existing five producer/test jobs, not extra jobs or hosted services.

| Scope | Merge-blocking signal |
| --- | --- |
| Rust unit coverage | At least **64.5% project line coverage**. The baseline was 64.72% on main (1,040/1,607 lines); the small margin avoids treating rounding as a regression. The pinned instrumenter uses the same library/binary targets and dependency exclusion for LCOV, summary and HTML. Browser/backend tests do not inflate it. |
| Final container | [Trivy](https://trivy.dev/latest/docs/target/container_image/) scans the exported archive consumed by both integration jobs, not a rebuilt or remote tag. HIGH and CRITICAL findings with known fixes block the build. OS and discoverable library packages are covered; linked Rust dependencies not discoverable from binaries are checked separately via the existing `cargo deny` lockfile audit. |
| Browser tooling | `npm audit --package-lock-only --include=dev --audit-level=high` uses the browser test lockfile against the npm registry. High and critical advisories fail, even though these packages are not shipped in the runtime image. |
| Requirement evidence | Static checks reject empty anchors and missing evidence. Rust links must name annotated unit tests which also pass the actual CI run. Backend anchors must appear in supported assertions in the integration scripts; the packaged backend suite must pass. These are traceability checks, not a legal or accessibility certificate. |

The scanner release and SHA-256 are both pinned. For an update, verify the Linux x86-64 asset digest on the [official release](https://github.com/aquasecurity/trivy/releases), update both together and rerun CI. Scanner and audit database access is required; outages are errors, never a clean scan. A clean gate does not exclude vulnerabilities of lower severity, without known fixes, or unknown to the data sources.

Prefer a patched base or lockfile over an exception. Do not blanket-ignore findings or lower the coverage floor to unblock a PR. If an exception is unavoidable, document its exact identifier, affected package, rationale, owner and expiry for separate review before changing the gate. Raise the floor as coverage improves.
