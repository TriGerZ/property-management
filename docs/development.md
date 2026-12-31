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

Create `.env` once, using a long random hexadecimal password. **Do not overwrite an existing `.env`**; PostgreSQL keeps its initialized password in the persistent volume.

macOS / Bash / WSL:

```sh
if [ ! -f .env ]; then
  secret=$(openssl rand -hex 32)
  printf 'POSTGRES_PASSWORD=%s\nDATABASE_URL=postgresql://property_manager:%s@127.0.0.1:5433/property_management\n' "$secret" "$secret" > .env
  unset secret
fi
```

Windows PowerShell:

```powershell
if (-not (Test-Path .env)) {
    $bytes = New-Object byte[] 32
    $rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
    $rng.GetBytes($bytes)
    $rng.Dispose()
    $secret = -join ($bytes | ForEach-Object { $_.ToString('x2') })
    @("POSTGRES_PASSWORD=$secret", "DATABASE_URL=postgresql://property_manager:$secret@127.0.0.1:5433/property_management") | Set-Content -Encoding ascii .env
    Remove-Variable secret
}
```

`DATABASE_URL` is only used for native development; the Compose app service receives its container-network connection URL separately. Never commit `.env`.

## 3. Run the application as packaged

```sh
docker compose up --build -d
docker compose ps
docker compose logs -f app
```

Open <http://localhost:8080>. `Ctrl+C` stops following logs, not the containers. `docker compose stop` stops the services without deleting data. `docker compose down` removes the containers but retains the named database volume. Do not remove the volume. The DB port is not exposed by the default stack.

## 4. Native development and debugging in VS Code

Use a separate Compose project and database volume with fictitious data. Stop the packaged app first to free port 8080:

```sh
docker compose stop app
docker compose -p property-management-dev -f compose.yml -f compose.dev.yml up -d --wait db
```

The development override publishes PostgreSQL on `127.0.0.1:5433` only. In VS Code, open **Run and Debug**, select **Debug Property Management**, and press F5. CodeLLDB builds the Rust binary, loads `DATABASE_URL` from `.env` and launches the app. Set breakpoints in `src/web.rs` or `src/rent.rs` and use the browser at <http://localhost:8080>. Stop the debugger before starting the packaged app again.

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

Back up the existing database before deploying. Startup applies the additive SQLx migration. No fixture runs at startup. Existing property owners, rent periods, payments, bank references and archived PDFs stay in place. Enter the shared landlord in **Paramètres** for new properties. For each older lease, verify the dates and monthly amounts and supply its type, charge mode, deadline and deposit under **Biens → Locations**. Saving fills uncovered full months from the start of the lease through the current month. Existing records take precedence for every calendar month they touch. Review historical gaps before activating a lease.

### Isolated demo

Run `bash scripts/demo.sh` from the repository root. Open <http://127.0.0.1:8082> in a modern browser with JavaScript enabled for the lease wizard. The standalone Compose file has its own network, database service and PostgreSQL tmpfs. The seed checks the database name and skips a populated portfolio. It creates four fictional properties with a paid, partial, unpaid and vacant example. Use `docker compose -p portfolio-demo -f compose.demo.yml down` to remove the demo. Its data disappears when PostgreSQL stops.

### 5. Tests

Run in the IDE terminal before committing:

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --lib --bins
```

Rust unit tests are colocated with the implementation in `#[cfg(test)]` modules and run explicitly with `cargo test --locked --lib --bins`. The web unit tests in `src/web/tests.rs` exercise template rendering, status and filter rules, input validation, response headers, and middleware in memory. They do not start PostgreSQL or open a network listener. Run only these tests with `cargo test --locked --bin property-management web::tests`. The real integration tests live under `tests/integration/` (HTTP smoke test, migrations and demo) and never use a real portfolio.

To measure unit-test coverage locally without an external account:

```sh
cargo install cargo-llvm-cov --locked --version 0.9.4
cargo llvm-cov --locked --lib --bins
```

GitHub Actions runs the unit tests once with LLVM instrumentation, publishes the coverage summary, LCOV and HTML artifact. It does not impose a threshold until a baseline is established. The integration job tests the packaged application independently; its results are not included in the unit-test coverage percentage.

Run `bash scripts/integration.sh` for the HTTP/PostgreSQL test. It builds the app, creates a temporary Compose project with an unseeded database and a random loopback port, then removes the test stack. The regular app and demo can stay running. Windows developers can use Git Bash or WSL with Docker integration. CI first runs the migration upgrade test (`tests/integration/upgrade.sql`), then starts the exact built application image in an isolated PostgreSQL 18 service network, then supplies its disposable URL directly to `tests/integration/smoke.sh`, which writes fixed test rows and requires an empty database. Never point it at a live instance.

The app's `/livez` and `/readyz` endpoints return status for process and DB readiness, respectively.

## 6. Repository layout

| Path | Purpose |
| --- | --- |
| `src/rent.rs` | Domain model and settlement rules, pure Rust |
| `src/web.rs` | HTTP handlers, SQLx queries and page rendering |
| `src/web/tests.rs` | Web unit tests without a live database or server |
| `src/receipt.rs` | French receipt PDF generation |
| `src/main.rs` | Configuration, migrations, runtime and router |
| `migrations/` | Versioned PostgreSQL schema |
| `templates/`, `static/` | French user interface |
| `tests/integration/smoke.sh` | End-to-end test against a fresh database |
| `.github/workflows/ci.yml` | Independent Rust quality and packaged integration jobs |
| `rust-toolchain.toml` | Pinned compiler and development tools |
| `compose*.yml` | Local runtime and development-only override |

## 7. Changes and debugging

Create a short-lived Git branch for changes. Make a small commit with an English message, run the checks above, then open a pull request. CI runs the independent quality and integration jobs for pull requests to `main` and pushes to `main`. The quality job caches public Cargo dependencies and build outputs by operating system, architecture, toolchain and lockfile. The integration job builds and loads the Docker image once, then tests that image against PostgreSQL without publishing it; Buildx caches intermediate image layers in GitHub Actions. A newer run for the same ref cancels obsolete work. When configuring branch protection on `main`, require both job checks: **Rust quality** and **Packaged application integration**. No external deployment or registry publishing is configured at this stage.

- If port 8080 is already in use, stop the other application container or debugger; avoid changing the default port unnecessarily.
- If port 5433 is occupied, stop the other dev DB. Do not expose PostgreSQL to the LAN.
- On DB authentication failure, verify `.env` corresponds to the initialized database volume; do not delete a volume or rotate its password indiscriminately.
- Never use actual tenant files, bank transactions, passwords or real property data in test fixtures, CI logs or Git history.
- Keep technical design small. Add a new adapter, abstraction or service only when there is a real use case (KISS, SOLID, DRY, YAGNI).
