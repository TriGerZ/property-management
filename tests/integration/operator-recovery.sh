#!/usr/bin/env bash
# Called only with the synthetic dump and inventory built by the guarded HTTP suite.
set -euo pipefail
umask 077
command -v gpg >/dev/null || { echo 'GnuPG (gpg) is required for the encrypted recovery fixture.' >&2; exit 1; }
[[ $# == 4 && -s "$1" && -s "$2" && "$3" =~ ^sha256:[0-9a-f]{64}$ ]]
[[ "$4" == property-management:ci || "$4" == property-management:demo ]]
sandbox=$(mktemp -d)
legacy_project="pm-test-legacy-$(openssl rand -hex 12)"
legacy=''
recovered=''
recovery_app=''
discard_fixture() {
  [[ -z "$recovery_app" ]] || docker rm -f "$recovery_app" >/dev/null
  recovery_app=''
  [[ -z "$legacy" ]] || docker rm -fv "$legacy" >/dev/null
  legacy=''
  if [[ "$recovered" =~ ^pm-recovered-[a-f0-9]{24}$ ]]; then
    docker compose -p "$recovered" -f compose.yml down -v >/dev/null
  fi
  recovered=''
}
cleanup() {
  local status=$?
  if (( status != 0 )) && [[ -n "$recovery_app" ]]; then docker logs "$recovery_app" >&2 || true; fi
  discard_fixture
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
legacy_sql() {
  docker exec -i "$legacy" psql -XqAtw -h 127.0.0.1 -U property_manager -d property_management -v ON_ERROR_STOP=1 "$@"
}
start_legacy() {
  legacy=$(docker run --pull=never --detach --rm --network none --tmpfs /var/lib/postgresql \
    --label "com.docker.compose.project=$legacy_project" --label com.docker.compose.service=db \
    --env POSTGRES_DB=property_management --env POSTGRES_USER=property_manager \
    --env "POSTGRES_PASSWORD=$POSTGRES_PASSWORD" --env "PGPASSWORD=$POSTGRES_PASSWORD" \
    --env 'POSTGRES_INITDB_ARGS=--auth-local=scram-sha-256 --auth-host=scram-sha-256' "$1")
  for _ in {1..60}; do
    if docker exec "$legacy" pg_isready -h 127.0.0.1 -U property_manager -d property_management >/dev/null; then break; fi
    sleep 1
  done
  [[ "$(legacy_sql -c 'SELECT current_database()')" == property_management ]]
}
start_legacy "$3"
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
grep -Eq '^lease_term_history\|[1-9][0-9]*\|' "$sandbox/before"
grep -Eq '^due_snapshot_changes\|[1-9][0-9]*\|' "$sandbox/before"
grep -Eq '^document_review_events\|[1-9][0-9]*\|' "$sandbox/before"
grep -Eq '^document_rectification_pdfs\|[1-9][0-9]*\|' "$sandbox/before"
grep -Eq '^receipt_request_changes\|[1-9][0-9]*\|' "$sandbox/before"
grep -Eq '^lease_deposit_basis_changes\|[1-9][0-9]*\|' "$sandbox/before"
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
target=$("${stack[@]}" ps -q db)
docker exec -i "$target" sh /opt/pm/as-owner.sh psql -XqAtw -v ON_ERROR_STOP=1 -c 'ALTER TABLE due_snapshot_changes RENAME TO missing_due_snapshot_changes'
if "${op[@]}" inventory "$recovered" > "$sandbox/invalid-amendments" 2>&1; then
  echo 'Missing due amendment inventory table accepted.' >&2; exit 1
fi
docker exec -i "$target" sh /opt/pm/as-owner.sh psql -XqAtw -v ON_ERROR_STOP=1 -c 'ALTER TABLE missing_due_snapshot_changes RENAME TO due_snapshot_changes'
for relation in document_review_events document_rectification_pdfs receipt_request_changes lease_deposit_basis_changes; do
  docker exec -i "$target" sh /opt/pm/as-owner.sh psql -XqAtw -v ON_ERROR_STOP=1 -c "ALTER TABLE $relation RENAME TO missing_$relation"
  if "${op[@]}" inventory "$recovered" > "$sandbox/invalid-document" 2>&1; then
    echo 'Missing document inventory table accepted.' >&2; exit 1
  fi
  grep -Fq 'Public tables do not match' "$sandbox/invalid-document"
  docker exec -i "$target" sh /opt/pm/as-owner.sh psql -XqAtw -v ON_ERROR_STOP=1 -c "ALTER TABLE missing_$relation RENAME TO $relation"
done
"${op[@]}" inventory "$recovered" > "$sandbox/after-document-check"
cmp "$2" "$sandbox/after-document-check"
archive2=$("${op[@]}" save "$recovered")
[[ "$archive" != "$archive2" && -s "$archive2" ]]
"${op[@]}" inventory "$legacy_project" --legacy > "$sandbox/unchanged"
cmp "$2" "$sandbox/unchanged"
echo 'Encrypted legacy upgrade and restricted-owner backup passed without changing the source.'

# Reuse a real PDF from the synthetic current fixture to exercise a historical
# archive without inventing a new receipt during migration.
archive_hex=$(legacy_sql -c "SELECT encode(pdf,'hex') FROM receipts ORDER BY due_id LIMIT 1")
[[ "$archive_hex" =~ ^[[:xdigit:]]+$ ]]
discard_fixture

# True early releases differed in schema as well as owner rights. Also test
# the latest pre-document schema as an exact prefix. Populate the migration
# files and SQLx SHA-384 ledger, then run the packaged app to migrate the restore.
for version in 1 2 3 15 16 17 18; do
  legacy_project="pm-test-legacy-$(openssl rand -hex 12)"
  start_legacy "$3"
  legacy_sql <<'SQL'
CREATE TABLE _sqlx_migrations (
    version bigint PRIMARY KEY,
    description text NOT NULL,
    installed_on timestamptz NOT NULL DEFAULT now(),
    success boolean NOT NULL,
    checksum bytea NOT NULL,
    execution_time bigint NOT NULL
);
SQL
  for ((migration=1; migration<=version; migration++)); do
    file=$(printf 'migrations/%04d_' "$migration")
    matches=("$file"*.sql)
    [[ ${#matches[@]} == 1 && -f "${matches[0]}" ]]
    file=${matches[0]}
    description=${file##*/}
    description=${description#*_}
    description=${description%.sql}
    description=${description//_/ }
    [[ "$description" =~ ^[a-zA-Z0-9\ ]+$ ]]
    checksum=$(openssl dgst -sha384 -r "$file" | awk '{print $1}')
    [[ "$checksum" =~ ^[[:xdigit:]]{96}$ ]]
    {
      printf 'BEGIN;\n'
      cat "$file"
      printf "\nINSERT INTO _sqlx_migrations(version,description,success,checksum,execution_time) VALUES (%s,'%s',true,decode('%s','hex'),0);\nCOMMIT;\n" "$migration" "$description" "$checksum"
    } | legacy_sql
    case "$migration" in
      1)
        legacy_sql <<SQL
INSERT INTO properties(label,address,landlord_name,ownership)
VALUES('Historical fixture','Fictional address','Fictional owner','personal');
INSERT INTO leases(property_id,tenant_name,bank_reference,start_on,end_on,rent_cents,charges_cents)
VALUES(1,'Fictional tenant','EARLY-LEASE','2024-01-01','2024-01-31',10000,500);
INSERT INTO rent_dues(lease_id,period_start,period_end,due_on,rent_cents,charges_cents)
VALUES(1,'2024-01-01','2024-01-31','2024-01-05',10000,500);
INSERT INTO payments(due_id,external_reference,received_on,amount_cents)
VALUES(1,'EARLY-CREDIT','2024-01-05',10500);
INSERT INTO receipts(due_id,issued_on,pdf)
VALUES(1,'2024-01-05',decode('$archive_hex','hex'));
SQL
        ;;
      2)
        legacy_sql -c "INSERT INTO landlord(name,address,email,phone) VALUES('Fictional profile','Fictional address','','')"
        ;;
      3)
        legacy_sql -c "UPDATE landlord SET receipt_city='Fictional city'"
        ;;
      15)
        legacy_sql -c "INSERT INTO payments(external_reference,received_on,amount_cents,bank_source) VALUES('PREFIX15-BANK','2024-01-05',1200,'Fictional statement')"
        ;;
      17)
        legacy_sql <<'SQL'
INSERT INTO payment_changes(payment_id,from_due,due_id,amount_cents,received_on,kind,reason,bank_ownership,bank_owner_name,bank_owner_address)
SELECT id,NULL,2,amount_cents,received_on,'allocate','Fictional match','personal','Fictional owner','Fictional address'
FROM payments WHERE external_reference='PREFIX15-BANK';
INSERT INTO payment_changes(payment_id,from_due,due_id,amount_cents,received_on,kind,reason)
SELECT id,2,NULL,amount_cents,received_on,'unmatch','Fictional release'
FROM payments WHERE external_reference='PREFIX15-BANK';
SQL
        ;;
      18)
        legacy_sql <<'SQL'
INSERT INTO receipt_request_changes(due_id,old_requested_on,old_email_agreed,new_requested_on,new_email_agreed,reason)
VALUES(2,'2024-02-05',true,'2024-02-06',true,'Fictional date correction');
UPDATE receipt_requests SET requested_on='2024-02-06' WHERE due_id=2;
SQL
        ;;
      16)
        legacy_sql <<'SQL'
INSERT INTO properties(label,address,landlord_name,ownership)
VALUES('Historical request fixture','Fictional address','Fictional owner','personal');
INSERT INTO leases(property_id,tenant_name,bank_reference,start_on,end_on,rent_cents,charges_cents)
VALUES(2,'Fictional request tenant','EARLY-REQUEST','2024-02-01','2024-02-29',10000,500);
INSERT INTO rent_dues(lease_id,period_start,period_end,due_on,rent_cents,charges_cents)
VALUES(2,'2024-02-01','2024-02-29','2024-02-05',10000,500);
INSERT INTO receipt_requests(due_id,requested_on,email_agreed)
VALUES(2,'2024-02-05',true);
SQL
        ;;
    esac
  done

  "${op[@]}" inventory "$legacy_project" --legacy > "$sandbox/early-before"
  grep -q '^receipts|1|' "$sandbox/early-before"
  if (( version >= 15 )); then
    grep -q '^payments|2|' "$sandbox/early-before"
  fi
  if (( version >= 2 )); then
    grep -q '^landlord|1|' "$sandbox/early-before"
  else
    if grep -q '^landlord|' "$sandbox/early-before"; then echo 'Inventoried a table before its migration.' >&2; exit 1; fi
  fi
  if (( version < 4 )); then
    if grep -q '^payment_receipts|' "$sandbox/early-before"; then echo 'Inventoried payment receipts before migration 4.' >&2; exit 1; fi
  else
    grep -q '^payment_receipts|0|' "$sandbox/early-before"
  fi
  if (( version < 13 )); then
    if grep -q '^lease_term_history|' "$sandbox/early-before"; then echo 'Inventoried historical terms before migration 13.' >&2; exit 1; fi
  else
    grep -q '^lease_term_history|0|' "$sandbox/early-before"
  fi
  if (( version >= 14 )); then
    grep -q '^due_snapshot_changes|0|' "$sandbox/early-before"
  fi
  if (( version < 16 )); then
    if grep -Eq '^document_(review_events|rectification_pdfs)\|' "$sandbox/early-before"; then echo 'Inventoried document evidence before migration 16.' >&2; exit 1; fi
  else
    grep -q '^document_review_events|0|' "$sandbox/early-before"
    grep -q '^document_rectification_pdfs|0|' "$sandbox/early-before"
    grep -q '^receipt_requests|1|' "$sandbox/early-before"
  fi
  if (( version < 18 )); then
    if grep -Eq '^receipt_request_changes\|' "$sandbox/early-before"; then echo 'Inventoried request changes before migration 18.' >&2; exit 1; fi
  else
    grep -q '^receipt_request_changes|1|' "$sandbox/early-before"
  fi

  if grep -Eq '^lease_deposit_basis_changes\|' "$sandbox/early-before"; then echo 'Inventoried deposit correction evidence before migration 19.' >&2; exit 1; fi
  archive=$("${op[@]}" save "$legacy_project" --legacy)
  recovered=$("${op[@]}" restore "$archive")
  [[ "$recovered" =~ ^pm-recovered-[a-f0-9]{24}$ ]]
  "${op[@]}" inventory "$recovered" > "$sandbox/early-after"
  cmp "$sandbox/early-before" "$sandbox/early-after"

  expected_hash=$(legacy_sql -c "SELECT encode(sha256(pdf),'hex') FROM receipts WHERE due_id=1")
  recovery_app=$(docker run --pull=never --detach \
    --network "${recovered}_default" --publish 127.0.0.1::8080 \
    --env "DATABASE_URL=postgresql://property_manager:$POSTGRES_PASSWORD@db:5432/property_management" \
    --env BIND_ADDR=0.0.0.0:8080 "$4")
  base="http://$(docker port "$recovery_app" 8080/tcp)"
  [[ "$base" =~ ^http://127\.0\.0\.1:[0-9]+$ ]]
  for _ in {1..60}; do
    if curl --noproxy '*' -fsS --max-time 2 "$base/readyz" >/dev/null 2>&1; then break; fi
    sleep 1
  done
  curl --noproxy '*' -fsS --max-time 10 "$base/readyz" >/dev/null
  curl --noproxy '*' -fsS --max-time 10 "$base/receipts/1" -o "$sandbox/early.pdf"
  [[ "$(openssl dgst -sha256 -r "$sandbox/early.pdf" | awk '{print $1}')" == "$expected_hash" ]]

  target=$(docker compose -p "$recovered" -f compose.yml ps -q db)
  actual=$(docker exec -i "$target" sh /opt/pm/as-owner.sh psql -XqAtw -v ON_ERROR_STOP=1 <<'SQL'
SELECT count(*) FROM _sqlx_migrations WHERE success;
SELECT external_reference,amount_cents FROM payments WHERE id=1;
SELECT tenant_name FROM leases WHERE id=1;
SELECT identity_confirmed FROM rent_dues WHERE id=1;
SQL
  )
  migration_count=$(find migrations -name '*.sql' | wc -l | tr -d '[:space:]')
  [[ "$actual" == "$migration_count"$'\nEARLY-CREDIT|10500\nFictional tenant\nf' ]]
  "${op[@]}" inventory "$recovered" > "$sandbox/early-upgraded"
  grep -q '^payment_receipts|0|' "$sandbox/early-upgraded"
  grep -q '^lease_term_history|0|' "$sandbox/early-upgraded"
  grep -q '^due_snapshot_changes|0|' "$sandbox/early-upgraded"
  grep -q '^lease_deposit_basis_changes|0|' "$sandbox/early-upgraded"
  grep -q '^document_review_events|0|' "$sandbox/early-upgraded"
  grep -q '^document_rectification_pdfs|0|' "$sandbox/early-upgraded"
  if (( version == 18 )); then
    grep -q '^receipt_request_changes|1|' "$sandbox/early-upgraded"
    prefix18=$(docker exec -i "$target" sh /opt/pm/as-owner.sh psql -XqAtw -v ON_ERROR_STOP=1 -c "SELECT old_requested_on||'|'||new_requested_on||'|'||reason FROM receipt_request_changes WHERE due_id=2")
    [[ "$prefix18" == '2024-02-05|2024-02-06|Fictional date correction' ]]
  else
    grep -q '^receipt_request_changes|0|' "$sandbox/early-upgraded"
  fi
  unknown_basis=$(docker exec -i "$target" sh /opt/pm/as-owner.sh psql -XqAtw -v ON_ERROR_STOP=1 -c "SELECT NOT EXISTS(SELECT FROM leases WHERE deposit_basis_rent_cents IS NOT NULL OR deposit_basis_kind IS NOT NULL OR deposit_basis_advance_months IS NOT NULL OR deposit_basis_provisional)")
  [[ "$unknown_basis" == t ]]
  if (( version == 16 )); then
    prefix16=$(docker exec -i "$target" sh /opt/pm/as-owner.sh psql -XqAtw -v ON_ERROR_STOP=1 -c "SELECT requested_on||'|'||consent FROM receipt_request_state WHERE due_id=2 AND issued_on IS NULL AND delivery_tracked")
    [[ "$prefix16" == '2024-02-05|true' ]]
  fi
  if (( version >= 17 )); then
    prefix17=$(docker exec -i "$target" sh /opt/pm/as-owner.sh psql -XqAtw -v ON_ERROR_STOP=1 -c "SELECT amount_cents||'|'||last_kind||'|'||verified_owner_name FROM bank_credit_states WHERE external_reference='PREFIX15-BANK' AND due_id IS NULL")
    [[ "$prefix17" == '1200|unmatch|Fictional owner' ]]
  fi
  if (( version >= 15 )); then
    prefix15=$(docker exec -i "$target" sh /opt/pm/as-owner.sh psql -XqAtw -v ON_ERROR_STOP=1 -c "SELECT amount_cents FROM bank_credit_states WHERE external_reference='PREFIX15-BANK' AND due_id IS NULL")
    [[ "$prefix15" == 1200 ]]
  fi
  # Migration 13 must not be considered verified if its table is absent.
  docker exec -i "$target" sh /opt/pm/as-owner.sh psql -XqAtw -v ON_ERROR_STOP=1 -c 'ALTER TABLE lease_term_history RENAME TO missing_terms'
  if "${op[@]}" inventory "$recovered" > "$sandbox/invalid-terms" 2>&1; then
    echo 'Missing term history silently omitted.' >&2; exit 1
  fi
  grep -Fq 'Public tables do not match' "$sandbox/invalid-terms"
  docker exec -i "$target" sh /opt/pm/as-owner.sh psql -XqAtw -v ON_ERROR_STOP=1 -c 'ALTER TABLE missing_terms RENAME TO lease_term_history'
  "${op[@]}" inventory "$recovered" > "$sandbox/early-upgraded-restored"
  cmp "$sandbox/early-upgraded" "$sandbox/early-upgraded-restored"
  "${op[@]}" inventory "$legacy_project" --legacy > "$sandbox/early-source-after"
  cmp "$sandbox/early-before" "$sandbox/early-source-after"

  # A missing expected table is corruption, not an earlier release. A failed
  # or unknown ledger also must never be treated as an inventory of that release.
  legacy_sql -c 'ALTER TABLE receipts RENAME TO missing_receipts'
  if "${op[@]}" inventory "$legacy_project" --legacy > "$sandbox/invalid" 2>&1; then
    echo 'Incomplete table inventory accepted.' >&2; exit 1
  fi
  grep -Fq 'Public tables do not match' "$sandbox/invalid"
  legacy_sql -c 'ALTER TABLE missing_receipts RENAME TO receipts'
  legacy_sql -c 'UPDATE _sqlx_migrations SET success=false WHERE version=1'
  if "${op[@]}" inventory "$legacy_project" --legacy > "$sandbox/invalid" 2>&1; then
    echo 'Invalid migration ledger accepted.' >&2; exit 1
  fi
  grep -Fq 'Unsupported or incomplete migration ledger' "$sandbox/invalid"
  legacy_sql -c 'UPDATE _sqlx_migrations SET success=true WHERE version=1'
  legacy_sql -c 'CREATE TABLE unexpected_table(id integer)'
  if "${op[@]}" inventory "$legacy_project" --legacy > "$sandbox/invalid" 2>&1; then
    echo 'Unexpected table silently omitted.' >&2; exit 1
  fi
  grep -Fq 'Public tables do not match' "$sandbox/invalid"
  legacy_sql -c 'DROP TABLE unexpected_table'
  "${op[@]}" inventory "$legacy_project" --legacy > "$sandbox/early-source-final"
  cmp "$sandbox/early-before" "$sandbox/early-source-final"
  discard_fixture
  echo "Encrypted schema $version backup, verified restore and packaged app migration passed."
done
