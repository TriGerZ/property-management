#!/usr/bin/env bash
# Called only with the synthetic dump and inventory built by the guarded HTTP suite.
set -euo pipefail
umask 077
command -v gpg >/dev/null || { echo 'GnuPG (gpg) is required for the encrypted recovery fixture.' >&2; exit 1; }
[[ $# == 3 && -s "$1" && -s "$2" && "$3" =~ ^sha256:[0-9a-f]{64}$ ]]
sandbox=$(mktemp -d)
legacy_project="pm-test-legacy-$(openssl rand -hex 12)"
legacy=''
recovered=''
cleanup() {
  [[ -z "$legacy" ]] || docker rm -fv "$legacy" >/dev/null
  if [[ "$recovered" =~ ^pm-recovered-[a-f0-9]{24}$ ]]; then
    docker compose -p "$recovered" -f compose.yml down -v >/dev/null
  fi
  rm -rf -- "$sandbox"
}
trap cleanup EXIT
export GNUPGHOME="$sandbox/gnupg" BACKUP_DIR="$sandbox/archives"
mkdir -m 700 "$GNUPGHOME" "$BACKUP_DIR"
gpg --batch --pinentry-mode loopback --passphrase '' --quick-generate-key \
  'Fictional CI Backup <nobody@example.invalid>' rsa2048 encr 1d >/dev/null
export BACKUP_RECIPIENT POSTGRES_ADMIN_PASSWORD POSTGRES_PASSWORD
BACKUP_RECIPIENT=$(gpg --batch --with-colons --list-secret-keys | awk -F: '$1=="fpr" {print $10; exit}')
POSTGRES_PASSWORD=$(openssl rand -hex 32)
POSTGRES_ADMIN_PASSWORD=$(openssl rand -hex 32)
legacy=$(docker run --pull=never --detach --rm --network none --tmpfs /var/lib/postgresql \
  --label "com.docker.compose.project=$legacy_project" --label com.docker.compose.service=db \
  --env POSTGRES_DB=property_management --env POSTGRES_USER=property_manager \
  --env "POSTGRES_PASSWORD=$POSTGRES_PASSWORD" --env "PGPASSWORD=$POSTGRES_PASSWORD" \
  --env 'POSTGRES_INITDB_ARGS=--auth-local=scram-sha-256 --auth-host=scram-sha-256' "$3")
for _ in {1..60}; do
  if docker exec "$legacy" pg_isready -h 127.0.0.1 -U property_manager -d property_management >/dev/null; then break; fi
  sleep 1
done
docker exec -i "$legacy" pg_restore -w -h 127.0.0.1 -U property_manager -d property_management \
  --single-transaction --exit-on-error --no-owner --no-acl < "$1"
op=(bash scripts/portfolio-backup.sh)
if "${op[@]}" save "$legacy_project" >/dev/null 2>&1; then echo 'Missing legacy guard.' >&2; exit 1; fi
if BACKUP_RECIPIENT=FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF "${op[@]}" save "$legacy_project" --legacy >/dev/null 2>&1; then
  echo 'Unknown GnuPG recipient unexpectedly succeeded.' >&2; exit 1
fi
[[ -z "$(ls -A "$BACKUP_DIR")" ]]
archive=$("${op[@]}" save "$legacy_project" --legacy)
[[ -s "$archive" && "$archive" == "$BACKUP_DIR/"*.dump.gpg ]]
"${op[@]}" inventory "$legacy_project" --legacy > "$sandbox/before"
cmp "$2" "$sandbox/before"
head -c 64 "$archive" > "$sandbox/truncated.gpg"
if "${op[@]}" restore "$sandbox/truncated.gpg" >"$sandbox/rejected" 2>&1; then
  echo 'Truncated archive accepted.' >&2; exit 1
fi
if grep -Fq 'Isolated target:' "$sandbox/rejected"; then echo 'Invalid archive provisioned a target.' >&2; exit 1; fi
recovered=$("${op[@]}" restore "$archive")
[[ "$recovered" =~ ^pm-recovered-[a-f0-9]{24}$ ]]
stack=(docker compose -p "$recovered" -f compose.yml)
"${stack[@]}" up -d --wait db
"${op[@]}" inventory "$recovered" > "$sandbox/after"
cmp "$2" "$sandbox/after"
archive2=$("${op[@]}" save "$recovered")
[[ "$archive" != "$archive2" && -s "$archive2" ]]
"${op[@]}" inventory "$legacy_project" --legacy > "$sandbox/unchanged"
cmp "$2" "$sandbox/unchanged"
echo 'Encrypted legacy upgrade and restricted-owner backup passed without changing the source.'
