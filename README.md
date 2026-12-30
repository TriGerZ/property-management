# Property Management

Single-user, private property management assistant. Source code, documentation and logs are in English; the French UI and tenant-facing rent receipts remain in French. No actual tenant data or secrets are committed.

## Get started

Follow the [developer onboarding guide](docs/development.md) for installing the toolchain and VS Code, cloning the repository, generating the local secret, starting the containers on macOS/Windows, running tests and native debugging.

Once configured:

```sh
docker compose up --build -d
```

Open <http://localhost:8080>. The app binds only to localhost. Do not expose it on a LAN or the internet without authentication and TLS. PostgreSQL uses a persistent Docker volume. `docker compose down` preserves the volume; do not use `down -v` on real data. Never commit `.env`, backups or personal documents. Mac and Windows must use one running instance and one database; do not run two independent copies against the same portfolio or sync live PostgreSQL files through iCloud.

## MVP scope

- Create properties, leases, rent dues and record confirmed bank credits manually using a unique reference. Amounts use integer euro cents.
- Reconcile rent payments; reject duplicate references and incomplete receipt issuance.
- Generate and download an idempotent French PDF rent receipt.
- Responsive server-rendered French dashboard.

The banking and syndic integrations, iCloud archival, automated sending and tax reports are planned, not implemented. Use fictitious data until the integration tests, backup/restore and security checks have passed. The MVP retains issued PDF bytes in PostgreSQL for idempotent downloads; the future document adapter will archive original PDFs in iCloud and retain their references and hashes.

## Validate

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
```

See [architecture.md](docs/architecture.md) for technical decisions and planned tests. For future cloud deployment, add authentication, TLS, backups and restricted access; keep Helm and Argo CD out of the MVP until required.
