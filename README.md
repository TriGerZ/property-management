# Property Management

Single-user, private property management assistant. Source code, documentation and logs are in English; the French UI and tenant-facing rent receipts remain in French. No actual tenant data or secrets are committed.

## Try 0.2 with fictional data

With Docker Compose and Bash, run `bash scripts/demo.sh` and open <http://127.0.0.1:8082>. This opt-in stack uses a separate PostgreSQL database on temporary storage. Stopping its database discards the demo. Remove only this stack with `docker compose -p portfolio-demo -f compose.demo.yml down`.

## Get started

Follow the [developer onboarding guide](docs/development.md) for installing the toolchain and VS Code, cloning the repository, generating the local secret, starting the containers on macOS/Windows, running tests and native debugging.

Once configured:

```sh
docker compose up --build -d
```

Open <http://localhost:8080>. The app binds only to localhost. Do not expose it on a LAN or the internet without authentication and TLS. PostgreSQL uses a persistent Docker volume. `docker compose down` preserves the volume; do not use `down -v` on real data. Never commit `.env`, backups or personal documents. Mac and Windows must use one running instance and one database; do not run two independent copies against the same portfolio or sync live PostgreSQL files through iCloud.

## MVP 0.2

- Configure landlord details once in **Paramètres**. Add a property, open **Locations**, and review the three-step lease form before saving. List joint tenants together as they should appear on the receipt.
- **Tableau de bord** totals rent periods starting in the selected month (the current one by default). Receipts of money count towards the period they settle. Outstanding late balances from earlier months remain in the priority list.
- **Loyers** generates full calendar months through today from the lease. Confirm amounts and deadlines for incomplete months separately. Record each confirmed credit with its unique reference.
- **Documents** lists issued PDF receipts, also available from each property. Issue a receipt after exact settlement. Repeat downloads return the archived bytes.
- Existing properties retain their own landlord names. Complete legacy leases before enabling scheduling. Read the [upgrade notes](docs/development.md#upgrading-to-02) before deployment.

Bank, syndic and iCloud integrations, diagnostics, automatic IRL adjustments, contract generation and sending remain deferred.

## Validate

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
bash scripts/integration.sh
```

See [architecture.md](docs/architecture.md) for technical decisions and planned tests. For future cloud deployment, add authentication, TLS, backups and restricted access; keep Helm and Argo CD out of the MVP until required.
