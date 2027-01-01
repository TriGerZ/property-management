# PostgreSQL backup and recovery

The persistent database contains financial records, tenant information and the exact bytes of issued PDFs. A Docker volume, a synchronized live data directory and a CI run are not backups. These procedures never send data to GitHub.

## Before the first backup

Use Bash (macOS or Linux/WSL), a **local** Docker context, Docker Compose, OpenSSL and GnuPG (`gpg`). Keep the repository, database volume and restore machine on protected disks. Use a private backup directory **outside** the checkout on a filesystem that supports Unix modes and hard links (e.g. a WSL home, not an arbitrary Windows share). Create it with mode 700. Backups are GnuPG-encrypted *before* being written, with mode 600.

Choose an encryption-capable GnuPG recipient. Import **only its public key** on the scheduled backup machine; verify its full fingerprint independently. Keep the corresponding private key and unlock method recoverable offline. A lost key means a lost backup. Do not commit keys, secrets, dumps, inventories or real documents. Keep a second protected off-device copy.

## Save and verify

Identify the correct project in `docker compose ls`. Set literal values for your installation, then run from the checkout:

```bash
export BACKUP_DIR="$HOME/private-backups/property-management"
mkdir -p -m 700 "$BACKUP_DIR"
export BACKUP_RECIPIENT=YOUR_VERIFIED_FULL_FINGERPRINT
project=YOUR_RUNNING_COMPOSE_PROJECT
archive=$(bash scripts/portfolio-backup.sh save "$project")
printf 'Saved: %s\n' "$archive"
```

The script selects exactly one running database with the project's Compose labels, verifies the database and role via TCP and streams a consistent custom-format dump to GnuPG. An error publishes no archive; existing files are never overwritten. Take a new backup **before each upgrade** and after important changes. Schedule a daily run with your existing OS scheduler, for example user cron at 20:00:

```cron
0 20 * * * /absolute/path/to/your/private-backup-wrapper
```

In that private executable wrapper set `PATH` (including Docker/GnuPG), `BACKUP_DIR` and `BACKUP_RECIPIENT`, then `exec bash /absolute/checkout/scripts/portfolio-backup.sh save YOUR_PROJECT`. Test the wrapper as the scheduled user, check its exit status and last successful backup. On macOS use launchd if preferred; on Windows use Task Scheduler to run the wrapper with `wsl.exe -d Ubuntu -- bash /absolute/wrapper`. Docker and the machine must be running. Do not prune your last verified archive.

## Restore to a new project

Use **only your own trusted archive**. Import/unlock its private key on the recovery machine. Configure two independent passwords for the new stack per [development.md](development.md), without editing the credentials of a running installation. If recovering alongside a legacy stack, use the upgrade steps below. Run:

```bash
target=$(bash scripts/portfolio-backup.sh restore "$archive")
bash scripts/portfolio-backup.sh inventory "$target"
```

The command verifies that GnuPG can decrypt the entire archive **before** creating any database, then creates a random, separately named project and a **new durable volume**. Only its DB starts, with no published port. No caller-supplied target, `--clean`, in-place overwrite, network download of application data or switch of the live app is supported. The archive is decrypted to a pipe and restored as the restricted database owner in a single transaction. The schema inventory must succeed. On any failure, do not use the target; its project name was printed to stderr so you can inspect it. The source remains untouched. Restore drills contain real data if you select a real archive: never upload them to CI.

Compare against a known-good inventory collected with writes paused. Inventory covers rows, migration ledger, document bytes and sequence values for the supported schema. The inventory supports historical SQLx schemas from migration 0001: only tables introduced by the recorded successful migrations are fingerprinted, with sequence values preserved. Inventory format 2 starts with `inventory_format|2` and hashes each complete row (all metadata and PDF bytes) before hashing its ordered fixed-size SHA-256 digests per table. This avoids PostgreSQL's JSONB array limit when many documents accumulate. Row counts and sequence values remain included. The encrypted backup format has not changed; existing archives are still supported. Earlier inventories have no version marker and cannot be compared directly to format 2. If you have an earlier saved inventory and the original source is unchanged, regenerate the source inventory with the current script before comparing to the restored target. Do not treat different inventory formats as evidence of corruption or as a successful integrity check.

If the original source is gone but you retained its known-good format 1 inventory, compare it against the **newly restored and verified project**, before starting the app or applying migrations, using the same read-only inventory script version that generated the baseline. For example, if it was generated by the exact predecessor of format 2, use a separate detached worktree at revision `2a8c33cffd66955927303921235cf0c35b48c398` (otherwise use the actual recorded revision):

```bash
git worktree add --detach /absolute/path/to/legacy-inventory 2a8c33cffd66955927303921235cf0c35b48c398
(
  cd /absolute/path/to/legacy-inventory
  umask 077
  bash scripts/portfolio-backup.sh inventory "$target" > /absolute/private/path/restored-v1.inventory
)
cmp /absolute/private/path/source-v1.inventory /absolute/private/path/restored-v1.inventory
```

Keep both inventories private, outside any checkout. Do not use the historical restore command, start its app or regenerate the expected inventory from the restored target. A retained successful format 1 inventory shows the historical aggregate could represent those rows; the old size limitation still applies, so there is no automatic fallback to format 1. If the known-good baseline or its exact algorithm is unavailable, an independent inventory match cannot be established; do not claim one based solely on a successful restore.

An empty, failed or non-contiguous migration ledger, or a missing or unexpected public table, is an error; do not infer an older schema from missing data or skip verification. Preserve the source and verify the upgraded separate target. Any migration introducing a new public table must extend this inventory so its rows are never silently omitted. Only serve a recovered project after deliberately choosing it. For a drill, clean up **only the independently verified disposable target**; never issue a volume-removal command against the live project.

## Upgrade an existing volume

An older installation initialized with `POSTGRES_USER=property_manager` gave that role superuser rights. The new health check refuses it. PostgreSQL environment variables initialize an **empty** cluster only. Do not change the live volume's user/password, re-run initialization against it, or use `down -v`.

1. Keep the original checkout/config and previous app image available. Identify the running source project, verify the intended database, and stop its **app only** using the original Compose configuration. Leave PostgreSQL running. If the old stack is stopped, start only its database using its original, verified configuration. Pause other writers.
2. With the new scripts take an encrypted backup using `save "$old_project" --legacy` **before** upgrading anything. Record `inventory "$old_project" --legacy` into a private mode-600 file outside the repo. Legacy mode only reads the selected running container, checks its configured identity and authenticates with its existing environment. If credentials, identity or schema differ, stop and identify them; never guess. Keep the encrypted archive and original volume.
3. From a separate fresh checkout initialize its private `.env` with independent fresh secrets. Restore to a new project as above. Before starting the new app compare its inventory byte-for-byte with the saved source inventory. Check expected archived full and partial PDFs against independently saved originals where available.
4. Only after verification, run `docker compose -f compose.yml -p "$target" up -d --build app` from the new checkout. Check readiness, balances and PDFs on localhost. Record the new project name in the new checkout's private `.env` as `COMPOSE_PROJECT_NAME=...` and update your scheduled backup. Keep the old project and config. To roll back **before new writes**, stop the new app and restart the old app with its original config; after new writes, reconcile them before any rollback.

On fresh installations and restore targets a separate `pm_bootstrap` credential stays in the database container; the app, SQLx migrations, backups and recovery use `property_manager`. It owns this one database with no superuser, database/role creation, replication, bypass-RLS or group memberships. A healthy DB proves real TCP login with those rights, not just that PostgreSQL accepts connections.

## CI evidence

Only fictional data and disposable projects are used. The packaged integration suite checks fresh migrations and HTTP actions under the restricted role, restores a current-schema legacy-owner fixture through the operator's encrypted backup/restore commands, compares all row/PDF fingerprints and sequences, and verifies a repeat start and a second backup. A large-archive regression uses 65 synthetic 2 MiB correction PDFs in the isolated legacy clone, verifies exact per-PDF SHA-256 hashes after encrypted restore, and checks that one changed byte, changed metadata or a missing row changes the inventory. Separate actual schema 0001, 0002 and 0003 fixtures use the historical migration files and their SHA-384 SQLx checksums, compare inventories before and after the encrypted restore, then start the packaged app, apply later migrations and verify the original PDF and payment. Missing or unexpected tables, a failed migration ledger and a truncated encrypted archive are rejected. A separate application-level round trip compares both PDF downloads byte-for-byte and checks readiness/liveness when its restored DB stops. CI never verifies or takes a backup of your actual portfolio.
