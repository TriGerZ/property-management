# Developer onboarding

This guide applies to macOS (Apple Silicon or Intel) and Windows (native PowerShell + Docker Desktop with WSL 2). The application and receipt language is French. Source, comments, documentation and logs are English.

## 1. Prerequisites

- [Git](https://git-scm.com/downloads), with access to the private GitHub repository.
- [Docker Desktop](https://docs.docker.com/desktop/) or another compatible Docker Compose runtime. Use Linux containers on Windows. The personal-use edition is sufficient; check applicable licensing for professional use.
- [Rust stable via rustup](https://rust-lang.org/tools/install/). On Mac, install the Command Line Tools (`xcode-select --install`) if needed. On Windows, install the Visual Studio C++ Build Tools as prompted by rustup. If using WSL, install the Linux Rust toolchain *inside* WSL instead of mixing it with the Windows toolchain.
- [Visual Studio Code](https://code.visualstudio.com/) with [rust-analyzer](https://rust-analyzer.github.io/book/vs_code.html) and [CodeLLDB](https://github.com/vadimcn/codelldb). The repository recommends these extensions; accept the extension recommendations when VS Code opens the folder.

Verify the prerequisites in your terminal:

```sh
git --version
rustc --version
cargo --version
docker compose version
rustup component add rustfmt clippy
```

## 2. Clone and configure

```sh
git clone https://github.com/TriGerZ/property-management.git
cd property-management
code .
```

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

### 5. Tests

Run in the IDE terminal before committing:

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
```

Unit tests exercise amount parsing, partial and full settlement, overpayments and receipt generation. The integration smoke test requires **a fresh, disposable PostgreSQL database**, never your real application data; it uses fixed sample rows and asserts their IDs. GitHub Actions creates this database automatically. For a local end-to-end run, stop the debugger and packaged app first, then use a **new disposable project name** (choose a different suffix on subsequent runs):

```sh
docker compose stop app
docker compose -p property-management-test-01 up --build -d
bash scripts/smoke-test.sh
docker compose -p property-management-test-01 down
```

On Windows run the smoke test in Git Bash or WSL with the Docker integration enabled. The distinct Compose project creates a separate test database and preserves your main database. The test script waits for readiness and uses only fictitious input. Delete only explicitly designated test volumes when needed.

The app's `/livez` and `/readyz` endpoints return status for process and DB readiness, respectively.

## 6. Repository layout

| Path | Purpose |
| --- | --- |
| `src/rent.rs` | Domain model and settlement rules, pure Rust |
| `src/web.rs` | HTTP handlers, SQLx queries and dashboard rendering |
| `src/receipt.rs` | French receipt PDF generation |
| `src/main.rs` | Configuration, migrations, runtime and router |
| `migrations/` | Versioned PostgreSQL schema |
| `templates/`, `static/` | French user interface |
| `scripts/smoke-test.sh` | End-to-end test against a fresh database |
| `.github/workflows/ci.yml` | Formatting, linting, tests and image build |
| `compose*.yml` | Local runtime and development-only override |

## 7. Changes and debugging

Create a short-lived Git branch for changes. Make a small commit with an English message, run the checks above, then open a pull request. CI repeats the checks with a real PostgreSQL service and builds the OCI image. No external deployment or registry publishing is configured at this stage.

- If port 8080 is already in use, stop the other application container or debugger; avoid changing the default port unnecessarily.
- If port 5433 is occupied, stop the other dev DB. Do not expose PostgreSQL to the LAN.
- On DB authentication failure, verify `.env` corresponds to the initialized database volume; do not delete a volume or rotate its password indiscriminately.
- Never use actual tenant files, bank transactions, passwords or real property data in test fixtures, CI logs or Git history.
- Keep technical design small. Add a new adapter, abstraction or service only when there is a real use case (KISS, SOLID, DRY, YAGNI).
