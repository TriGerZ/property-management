# PostgreSQL backup and recovery

The persistent Compose database contains leases, payments, document metadata and the
**exact PDF bytes** of issued rent receipts and partial-payment receipts. The Docker
volume is not a backup. A copy of the running PostgreSQL data directory is not a
supported backup procedure.

## Back up the normal Compose stack

Run this from the repository directory while the normal stack is running. Choose
an existing, private directory on an encrypted device or volume, outside the
Git repository. This archive contains personal and financial data. Do not put
it in this public repository, unencrypted shared storage or GitHub Actions
artifacts. Keep a second protected copy outside the computer. Do not synchronize
the live PostgreSQL volume through iCloud or other file synchronization software.

From Bash or WSL, set `BACKUP_DIR` to that directory, then run:

```bash
(
  set -euo pipefail
  umask 077
  backup_dir=$(cd "${BACKUP_DIR:?Set the private encrypted backup directory}" && pwd -P)
  repo_dir=$(cd "$(git rev-parse --show-toplevel)" && pwd -P)
  case "$backup_dir/" in
    "$repo_dir/"*) echo 'Backup directory must be outside the repository.' >&2; exit 1 ;;
  esac

  tmp=$(mktemp "$backup_dir/.property-management-$(date -u +%Y%m%dT%H%M%SZ)-XXXXXX")
  trap 'rm -f -- "$tmp"' EXIT

  docker compose exec -T db sh -c '
    PGPASSWORD="$POSTGRES_PASSWORD" pg_dump -w -h 127.0.0.1 \
      -U property_manager -d property_management \
      --format=custom --no-owner --no-acl
  ' > "$tmp"
  test -s "$tmp"
  docker compose exec -T db pg_restore --list < "$tmp" > /dev/null

  filename=${tmp##*/}
  final="$backup_dir/${filename#.}.dump"
  test ! -e "$final"
  mv -- "$tmp" "$final"
  echo "Backup completed: $final"
)
```

The archive is created with restrictive permissions (`umask 077`) and renamed
only after a successful dump and archive-list check. Ensure the filesystem
actually enforces private access (for example, Windows-mounted paths in WSL
may inherit Windows permissions). The file-list check is not a restore test.

Make a fresh backup before upgrades, after important changes and on a regular
schedule appropriate to your activity. Do not remove the last good backup until
a newer backup has been restored successfully.

## Restore to a new disposable PostgreSQL 18 instance

Never restore over the running application or its named volume. First test the
backup in an isolated instance. Verify the archive belongs to this application
and use PostgreSQL 18 (matching the normal stack). Set `BACKUP_FILE` to the
archive you intend to verify.

This example creates a **new** database container with no network or published
ports. Its PostgreSQL files are temporary and will be removed automatically.
For sensitive data use a trusted computer with encrypted storage and swap.

```bash
(
  set -euo pipefail
  umask 077
  test -s "${BACKUP_FILE:?Set the backup archive to test}"

  password=$(openssl rand -hex 32)
  restore_id=$(docker run --detach --rm \
    --network none --tmpfs /var/lib/postgresql \
    --env POSTGRES_DB=property_management --env POSTGRES_USER=property_manager \
    --env "POSTGRES_PASSWORD=$password" --env "PGPASSWORD=$password" \
    --env 'POSTGRES_INITDB_ARGS=--auth-local=scram-sha-256 --auth-host=scram-sha-256' \
    postgres:18)
  trap 'docker rm -f "$restore_id" > /dev/null 2>&1 || true' EXIT

  for _ in $(seq 1 60); do
    if docker exec "$restore_id" pg_isready -h 127.0.0.1 \
        -U property_manager -d property_management > /dev/null; then break; fi
    sleep 1
  done
  docker exec -i "$restore_id" pg_restore -w -h 127.0.0.1 \
    -U property_manager -d property_management \
    --exit-on-error --single-transaction --no-owner --no-acl < "$BACKUP_FILE"

  docker exec "$restore_id" psql -X -w -v ON_ERROR_STOP=1 -h 127.0.0.1 \
    -U property_manager -d property_management -c "
      SELECT 'properties' AS item, count(*) FROM properties
      UNION ALL SELECT 'leases', count(*) FROM leases
      UNION ALL SELECT 'rent_dues', count(*) FROM rent_dues
      UNION ALL SELECT 'payments', count(*) FROM payments
      UNION ALL SELECT 'receipts', count(*) FROM receipts
      UNION ALL SELECT 'payment_receipts', count(*) FROM payment_receipts;
    "
)
```

Compare these results with the expected portfolio and check that historical
documents and payments are present. For full confidence, compare archived PDFs
against independently retained originals and verify integrity before a recovery
cutover. The check above leaves the existing Compose stack unchanged. It does
not switch the live application to the restored instance. An actual cutover
should be done deliberately, with a separate durable target and the old database
retained until verification is complete.

## Automated recovery regression

The packaged integration job uses only fictional data in an explicitly marked
disposable test stack. After the HTTP smoke test creates full and partial
receipts, `tests/integration/backup-restore.sh`:

- takes a real custom-format PostgreSQL dump;
- restores it with `pg_restore --exit-on-error` into a fresh isolated database
  container, with new credentials and no published database port;
- starts the exact built application image and proves it connects to the
  restored server;
- compares row fingerprints, sequence values and the migration ledger;
- downloads both kinds of archived PDF over HTTP from the original and the
  restored application and compares the bytes;
- stops only the restored database and verifies readiness returns HTTP 503
  while liveness continues to return HTTP 200;
- checks the original disposable stack is still available and unchanged.

The temporary dump and restoration stack are removed after the test. This
regression is an integration test, not part of unit-test coverage. It proves
the recovery mechanism on fictional data; regular backups and restore drills
remain necessary for the actual portfolio.
