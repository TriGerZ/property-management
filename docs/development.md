# Developer onboarding

This guide applies to macOS (Apple Silicon or Intel) and Windows (native PowerShell + Docker Desktop with WSL 2). The application and receipt language is French. Source, comments, documentation and logs are English.

## 1. Prerequisites

- [Git](https://git-scm.com/downloads), with access to the GitHub repository.
- [Docker Desktop](https://docs.docker.com/desktop/) or another compatible Docker Compose runtime. Use Linux containers on Windows. The personal-use edition is sufficient; check applicable licensing for professional use.
- [Rust via rustup](https://rust-lang.org/tools/install/). On Mac, install the Command Line Tools (`xcode-select --install`) if needed. On Windows, install the Visual Studio C++ Build Tools as prompted by rustup. If using WSL, install the Linux Rust toolchain *inside* WSL instead of mixing it with the Windows toolchain.
- [Visual Studio Code](https://code.visualstudio.com/) with [rust-analyzer](https://rust-analyzer.github.io/book/vs_code.html) and [CodeLLDB](https://github.com/vadimcn/codelldb). The repository recommends these extensions; accept the extension recommendations when VS Code opens the folder.

Verify the prerequisites in your terminal:

```sh
git --version
rustc --version
cargo --version
docker compose version
rustup component add rustfmt clippy llvm-tools-preview
```

## 2. Clone and configure

```sh
git clone https://github.com/TriGerZ/property-management.git
cd property-management
code .
```

Rustup selects the stable release pinned in `rust-toolchain.toml` from the repository directory. The same release is used in CI and in the Docker build stage. Keep the toolchain file and Dockerfile in sync when upgrading Rust.

If `code` is not on PATH, open VS Code and choose **File > Open Folder**. Authenticate to GitHub using your existing account and approved Git credential manager; do not copy credentials into the source tree.

On a fresh installation create `.env` once with two independent random hexadecimal passwords. For a database initialized with the old superuser setup, follow the [non-destructive upgrade](backup-restore.md#upgrade-an-existing-volume); changing environment variables cannot change roles in a volume. **Do not overwrite an existing `.env`**; PostgreSQL keeps its initialized password in the persistent volume.

macOS / Bash / WSL:

```sh
if [ ! -f .env ]; then
  umask 077
  admin=$(openssl rand -hex 32)
  secret=$(openssl rand -hex 32)
  printf 'POSTGRES_ADMIN_PASSWORD=%s\nPOSTGRES_PASSWORD=%s\nDATABASE_URL=postgresql://property_manager:%s@127.0.0.1:5433/property_management\n' "$admin" "$secret" "$secret" > .env
  unset secret admin
fi
```

Windows PowerShell:

```powershell
if (-not (Test-Path .env)) {
    $bytes = New-Object byte[] 32
    $rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
    $rng.GetBytes($bytes)
    $secret = -join ($bytes | ForEach-Object { $_.ToString('x2') })
    $rng.GetBytes($bytes)
    $admin = -join ($bytes | ForEach-Object { $_.ToString('x2') })
    $rng.Dispose()
    @("POSTGRES_ADMIN_PASSWORD=$admin", "POSTGRES_PASSWORD=$secret", "DATABASE_URL=postgresql://property_manager:$secret@127.0.0.1:5433/property_management") | Set-Content -Encoding ascii .env
    Remove-Variable secret,admin
}
```

`DATABASE_URL` is only used for native development; the Compose app service receives its container-network connection URL separately. Never commit `.env`.

## 3. Run the application as packaged

```sh
docker compose up --build -d --wait --wait-timeout 90
docker compose ps
docker compose logs -f app
```

The wait command requires application readiness, not just a running process. If readiness fails, inspect the app and DB logs instead of recreating the database. Open <http://localhost:8080>. `Ctrl+C` stops following logs, not the containers. `docker compose stop` stops the services without deleting data. `docker compose down` removes the containers but retains the named database volume. Do not remove the volume. The DB port is not exposed by the default stack.

When running the server directly, Ctrl+C starts graceful shutdown. In Compose, `docker compose stop app` sends SIGTERM. The server stops accepting new connections and drains active requests. Compose allows 10 seconds by default before forcing the container to exit. Use `docker compose stop --timeout 30 app` for a longer drain. A native run has no automatic cutoff. If interrupted, check the ledger after restart. PostgreSQL rolls back uncommitted changes, but a commit may have succeeded before the response reached the browser. Retry issuance against the same due or payment to retrieve its existing archive.

Request logs show the route template (or `unmatched`), response status and milliseconds until the response is ready. Database warnings include SQLSTATE when available. PDF and template warnings use fixed categories. Keep raw URLs, query strings, form fields, credentials, SQL statements and document contents out of logs.

## 4. Native development and debugging in VS Code

Use a separate Compose project and database volume with fictitious data. Stop the packaged app first to free port 8080:

```sh
docker compose stop app
docker compose -p property-management-dev -f compose.yml -f compose.dev.yml up -d --wait db
```

The development override publishes PostgreSQL on `127.0.0.1:5433` only. In VS Code, open **Run and Debug**, select **Debug Property Management**, and press F5. CodeLLDB builds the Rust binary, loads `DATABASE_URL` from `.env` and launches the app. Set breakpoints in the relevant `src/web/` module, `src/web.rs` or `src/rent.rs` and use the browser at <http://localhost:8080>. Stop the debugger before starting the packaged app again.

Alternatively run natively from a terminal; load the development environment first. Never run these commands against a real bank or tenant database.

macOS / Bash / WSL:

```sh
set -a
. ./.env
set +a
cargo run --locked
```

Windows PowerShell:

```powershell
$env:DATABASE_URL = (Get-Content .env | Where-Object { $_ -match '^DATABASE_URL=' }).Substring('DATABASE_URL='.Length)
cargo run --locked
```

When finished, stop the development DB with:

```sh
docker compose -p property-management-dev -f compose.yml -f compose.dev.yml down
```

### Upgrading to 0.2

Back up the existing database before deploying. Startup applies the additive SQLx migration. No fixture runs at startup. Existing property owners, rent periods, payments, bank references and archived PDFs stay in place. Enter the shared landlord in **Paramètres** for new properties. For each older lease, verify the dates and monthly amounts and supply its type, charge mode, deadline and deposit under **Biens → Locations**. Saving fills uncovered full months from the start of financial tracking through the current month. Existing leases retain tracking from their contractual start after migration; previous dues, allocations and PDF archives are not reclassified or changed. For a newly entered lease starting before the current month, explicitly choose full tracking or its first tracked day; do not treat earlier unknown payments as debt. A historical archive without an explicit financial tracking choice creates no dues. The tracking selection is fixed after creation; changing it would require a separately reviewed historical import workflow. Existing records cover only their actual days. Confirm any remaining partial intervals separately. Review historical gaps before activating a lease.

### Isolated demo

Run `bash scripts/demo.sh` from the repository root. Open <http://127.0.0.1:8082> in a modern browser with JavaScript enabled for the lease wizard. The standalone Compose file has its own network, database service and PostgreSQL tmpfs. The seed checks the database name and skips a populated portfolio. It creates six fictional properties, including historic leases, paid, partial, unpaid, overpaid and vacant examples. Use `docker compose -p portfolio-demo -f compose.demo.yml down` to remove the demo. Its data disappears when PostgreSQL stops.

## 5. Tests

Run in the IDE terminal before committing:

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --lib --bins
python3 scripts/check-compliance.py
python3 scripts/check-markdown-links.py
```

Rust unit tests use `#[cfg(test)]` modules, colocated with implementation or grouped where they share web fixtures. The six [web suites](../src/web/tests/) cover [HTTP](../src/web/tests/http.rs), [leases](../src/web/tests/leases.rs), [payments](../src/web/tests/payments.rs), [receipts](../src/web/tests/receipts.rs), [rendering](../src/web/tests/rendering.rs) and [settings](../src/web/tests/settings.rs). Shared fictional builders live in [tests/mod.rs](../src/web/tests/mod.rs); these tests do not start PostgreSQL or a network listener. Run the entire unit inventory with `cargo test --locked --lib --bins`, all web suites with `cargo test --locked --bin property-management web::tests`, or just receipts with `cargo test --locked --bin property-management web::tests::receipts`. Real integration tests remain under [tests/integration/](../tests/integration/), never against a real portfolio.

To measure unit-test coverage locally without an external account:

```sh
cargo install cargo-llvm-cov --locked --version 0.9.4
cargo llvm-cov --locked --lib --bins
```

GitHub Actions runs the unit tests once with LLVM instrumentation, publishes the coverage summary, LCOV and HTML artifact. CI enforces a 70.0% line coverage floor against the measured 71.27% baseline on main before the readiness changes. See the [CI quality policy](ci-quality.md) for the scope, audit thresholds and pin updates. The backend and browser jobs test the packaged application independently; their results are not included in unit-test coverage.

Run the integration suite from the repository root. Docker Compose (2.24.4+ for the isolated demo port override), Bash, curl, OpenSSL and Poppler's `pdftotext` must be available (e.g. `sudo apt install poppler-utils` in Ubuntu/WSL, or `brew install poppler` on macOS). Browser tests require Node.js 22.12+ and npm. Playwright may also require Chromium and WebKit system libraries on Linux; install them with `npx playwright install-deps chromium webkit` from the browser test directory if needed.

```sh
bash scripts/integration.sh backend
bash scripts/integration.sh browser
# Run both suites with one build:
bash scripts/integration.sh all
# Reuse an application image already built/tagged property-management:ci:
bash scripts/integration.sh --no-build backend
```

The runner builds the app once or uses the loaded image, then starts a unique temporary Compose project, unseeded PostgreSQL test database, loopback-only random port and one-time test token for each suite. Before the backend's database starts, the [startup configuration test](../tests/integration/startup-config.sh) runs the packaged entry point without network access and uses a fictional non-Unicode database URL to test redacted failure. The browser and fictional demo lifecycle run concurrently in separate temporary Compose projects; the runner waits for both and propagates either failure. Both the regular app and the regular demo can stay running. The app's guard rejects missing or invalid tokens and databases other than the two dedicated fictional database names; the smoke and browser suites independently require an empty database before writing. The demo lifecycle test also uses its own temporary project and guard, never the default user demo. Do not configure `INTEGRATION_TEST_TOKEN` on a regular installation. Never point any test directly at a live instance.

The same scripts execute in CI against the exact image built for that commit, using real PostgreSQL and HTTP interactions. They check the following independent risks:

| Scenario | Test scope |
| --- | --- |
| Startup configuration | Real entry-point failure without exposing the fictional connection value |
| Migrations and legacy data | Versioned schema upgrades; preserve archived receipts |
| HTTP workflows | Properties, leases, partial periods, payments, receipts, failed requests and filters |
| Concurrent requests | Duplicate payment reference, overlapping leases and receipt issuance |
| Receipt history | Correct charge type from the original due even after a lease edit |
| Backup/restore | Dump and restore into a fresh isolated database; compare records and archived PDF bytes; independently verify the [operator recovery procedure](../tests/integration/operator-recovery.sh) |
| Real browser | Lease wizard and rent-to-receipt journey in Chromium, including mobile viewport, validation, payment preview, context, delivery filters and persisted data; focused mobile WebKit navigation smoke |
| Accessibility | Keyboard and narrow reflow checks after document load (including the delayed-load regression and overflow negative control); automated axe-core checks on visible wizard steps, history and main pages, WCAG 2.2 A/AA tags |
| Fictional demo | Relaunch without loss of user edits or archived bytes |

Browser and axe tests are integration tests, not unit tests. Do not include them in the unit coverage percentage. See [compliance checks](compliance-checks.md) for what the legal and accessibility assertions prove and what remains outside automation. The current application is loopback-only; the origin guard is not an authentication mechanism. Review [backup and recovery](backup-restore.md) before entering real data.

The app's `/livez` and `/readyz` endpoints return status for process and DB readiness, respectively. The packaged image health check calls `/readyz` on its standard internal port 8080. Docker health status is not a restart policy.

## 6. Repository layout

| Path | Purpose |
| --- | --- |
| `src/rent.rs` | Domain model and settlement rules, pure Rust |
| `src/web.rs` | HTTP module entry point, shared models and lease scheduling/revision/reconciliation |
| `src/web/system.rs`, `src/web/properties.rs`, `src/web/settings.rs`, `src/web/pages.rs`, `src/web/receipts.rs` | Focused HTTP handlers and view models |
| `src/web/payments.rs` | Decode and validate direct payment forms, map failures and redirect |
| `src/ledger/mod.rs` | Ledger error and typed due/payment identifiers, named modules |
| `src/ledger/payments.rs`, `src/ledger/issuance.rs` | Confirmed-credit and receipt issuance transactions; own transaction and check order |
| `src/ledger/postgres.rs` | Concrete SQL on the operations' supplied connections, including shared due lock/version/history guards |
| `src/ledger/issuance/tests.rs` | In-memory receipt eligibility and PDF adapter unit tests |
| `src/web/tests/` | Web unit tests without a live database or server |
| `src/web/compliance.rs`, `src/web/compliance/` | Review/save, contract and deposit evidence, follow-up tasks and presentation |
| `src/obligations.rs` | Pure landlord-obligation and deposit rules |
| `src/receipt.rs` | French receipt PDF generation |
| `src/config.rs` | Startup environment parsing and redacted configuration errors |
| `src/web/router.rs` | HTTP route and middleware assembly |
| `src/main.rs` | Application composition, migrations, diagnostics and graceful shutdown |
| `src/integration_guard.rs` | Token-protected disposable test verification |
| `migrations/` | Versioned PostgreSQL schema |
| `templates/`, `static/` | French user interface |
| `tests/integration/` | HTTP, SQL migration, concurrency, restoration and browser scenarios |
| `.github/workflows/ci.yml` | Five validation jobs and the required CI gate |
| `tests/compliance/requirements.json` | Dated authoritative sources, test evidence and known implementation gaps |
| `rust-toolchain.toml` | Pinned compiler and development tools |
| `compose*.yml` | Local runtime and development-only override |

## 7. Changes and debugging

Create a short-lived Git branch for changes. Make a small commit with an English message, run the checks above, then open a pull request. CI runs on pull requests to `main` and pushes to `main`. The two Rust jobs cache separately (static tooling vs instrumented unit coverage), the build job produces one OCI/Docker image tar artifact, and both integration jobs load and validate its exact SHA-256, image ID and source revision. Buildx caches intermediate image layers; no registry or external deployment is involved. A newer run for the same ref cancels obsolete work. Image artifact retention is two days; rerun the full workflow if an old build artifact has expired.

```text
Static checks ───────────────────────────┐
Unit tests ──────────────────────────────┤
Build image ─┬─ Backend & recovery ─────┼─ CI gate
             └─ Browser & accessibility ┘
```

The protected `main` branch requires **CI gate** from GitHub Actions. It runs even if a prerequisite fails and requires explicit success from all five jobs; a skipped, cancelled or failed prerequisite does not pass. See [contributing](../CONTRIBUTING.md) for the PR workflow.

- If port 8080 is already in use, stop the other application container or debugger; avoid changing the default port unnecessarily.
- If port 5433 is occupied, stop the other dev DB. Do not expose PostgreSQL to the LAN.
- On DB authentication failure, verify `.env` corresponds to the initialized database volume; do not delete a volume or rotate its password indiscriminately.
- Never use actual tenant files, bank transactions, passwords or real property data in test fixtures, CI logs or Git history.
- Keep technical design small. Add a new adapter, abstraction or service only when there is a real use case (KISS, SOLID, DRY, YAGNI).

### Placing a change

Use the [implemented module map and dependency rules](architecture.md#incremental-rust-module-layout) to find existing code before adding a new module.

- Route, form, response or presentation change: use the appropriate `src/web/` feature module and its named router entry. Keep French errors and HTTP recovery at this boundary.
- Confirmed-credit or receipt issuance change: change the concrete operation in `src/ledger/`; put its query in `ledger/postgres.rs`, passing the caller's connection. Do not start a second transaction or duplicate the shared version/history predicates. Keep unrelated feature SQL in its current module.
- Pure settlement, dates or legal eligibility: reuse or extend `src/rent.rs` or `src/obligations.rs`; PDF layout belongs in `src/receipt.rs`. Keep test-only fixtures and helpers behind `#[cfg(test)]`.
- Choose the smallest test layer that actually exercises the risk: pure rules and in-memory rendering/guards use Rust unit tests; real SQL, transactions, migrations, archived bytes and startup/restore use backend integration; navigation, forms, keyboard, viewport and automated accessibility use Playwright. Follow the regression procedure in [AGENTS.md](../AGENTS.md).
- When moving a regulated-rule test, update its exact test name/path in [requirements.json](../tests/compliance/requirements.json) and run the [compliance checker](compliance-checks.md). List tests before/after with `cargo test --locked --lib --bins -- --list`; preserve their assertions and verify any renamed filter still selects the intended tests.

### Form validation recovery

The web layer preserves the HTTP status of rejected URL-encoded POST forms. After validation fails, it renders the corresponding property, settings, rent, or lease-review page with an alert and the submitted values scoped to that form. Server-owned targets, available periods, eligible payment revisions, and conditional controls are reread from the database, never trusted from the draft. Stale correction/review values are not copied onto a new revision. Unavailable records or database errors fall back to a styled error page without raw parser or database details. For server errors, including an uncertain commit result, the screen asks the operator to check stored data before any retry and does not restore a submit-ready form. No write handler is retried by error recovery.

The browser suite checks the SCI validation path, invalid payment input, duplicate credit rejection and invalid review year, retained values, focus and HTML escaping. The existing server-side validation rules remain authoritative.

### Contextual property and lease forms

The property editor exposes ownership as a primary choice. SCI properties require their own landlord identity; direct, ordinary properties may reuse the profile. A matching normalized name and address prompts an explicit confirmation, not a uniqueness prohibition. The confirmation is tied to the latest matching property, so a replay after another matching insertion triggers a new warning. This is an application-level duplicate warning, not proof that two street addresses identify the same unit.

The landlord review shows known lease facts separately from declarations and supporting evidence. The current property's ownership is shown for context only. The lessor type at the time of the lease, SCI family status, actual deposit receipts, document delivery and the size of the main room are not inferred or preselected. Conditional controls reveal questions for applicable installations, diagnostics, notices and departure. All controls remain reachable without JavaScript; explicitly inapplicable facts are removed from the new review revision while earlier revisions remain unchanged. Review results are computed by the server, not by the progressive-disclosure script. The early deposit guidance applies to prospective ordinary contracts only; authoritative checks remain server-side, including legacy exceptions.
