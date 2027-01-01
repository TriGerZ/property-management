#!/usr/bin/env bash
# Read from the seeded disposable database; restore into a completely new stack.
set -euo pipefail
umask 077

source_base="${TEST_BASE_URL:?Set the disposable test URL}"
source_db="${TEST_DB_CONTAINER:?Set the disposable database container ID}"
database="${TEST_DB_NAME:?Set the disposable database name}"
source_user="${TEST_DB_USER:?Set the disposable database user}"
source_token="${INTEGRATION_TEST_TOKEN:?Set the disposable integration token}"
app_image="${TEST_APP_IMAGE:?Set the locally built application image}"

[[ "$source_base" =~ ^http://(127\.0\.0\.1|localhost):[0-9]{1,5}$ ]]
[[ "$source_db" =~ ^[[:xdigit:]]{12,64}$ ]]
[[ "$source_token" =~ ^[[:xdigit:]]{64}$ ]]
case "$database:$source_user" in
  property_management_test:property_manager|portfolio_demo:property_manager) ;;
  *) echo 'Refusing to back up a non-test database.' >&2; exit 1 ;;
esac
[[ "$app_image" == property-management:ci || "$app_image" == property-management:demo ]]

check_marker() {
  local url="$1" token="$2"
  [[ "$(curl --noproxy '*' -fsS --max-time 10 -H "X-Integration-Test-Token: $token" "$url/integration-check")" == property-management:disposable-ready ]]
}

# The independently issued runtime token proves this is an intentional test stack.
check_marker "$source_base" "$source_token"
source_db=$(docker inspect --type container --format '{{.Id}}' "$source_db")
db_sql() {
  local container="$1" db_user="$2"
  shift 2
  docker exec -i "$container" sh /opt/pm/as-owner.sh psql -X -qAt -w -v ON_ERROR_STOP=1 \
    -h 127.0.0.1 -U "$db_user" -d "$database" "$@"
}
[[ "$(db_sql "$source_db" "$source_user" -c 'SELECT current_database()')" == "$database" ]]
server_version=$(db_sql "$source_db" "$source_user" -c "SHOW server_version_num")
[[ "$server_version" =~ ^18[0-9]{4}$ ]]
postgres_image=$(docker inspect --type container --format '{{.Image}}' "$source_db")
docker image inspect "$app_image" >/dev/null

tmp=$(mktemp -d)
restore_db=''
restore_app=''
restore_network=''
cleanup() {
  local status=$?
  if (( status != 0 )); then
    [[ -z "$restore_app" ]] || docker logs "$restore_app" >&2 || true
    [[ -z "$restore_db" ]] || docker logs "$restore_db" >&2 || true
  fi
  [[ -z "$restore_app" ]] || docker rm -f -v "$restore_app" >/dev/null 2>&1 || true
  [[ -z "$restore_db" ]] || docker rm -f -v "$restore_db" >/dev/null 2>&1 || true
  [[ -z "$restore_network" ]] || docker network rm "$restore_network" >/dev/null 2>&1 || true
  rm -rf -- "$tmp"
}
trap cleanup EXIT

# Fingerprint all persisted rows, including foreign keys, archived PDF bytes, the
# SQLx migration ledger, and sequence values. No row contents are written to logs.
fingerprint() {
  db_sql "$1" "$2" < ops/postgres/inventory.sql
}

# These fixtures must include both kinds of archived document, not only an empty schema.
due_id=$(db_sql "$source_db" "$source_user" -c 'SELECT due_id FROM receipts ORDER BY due_id LIMIT 1')
payment_id=$(db_sql "$source_db" "$source_user" -c 'SELECT payment_id FROM payment_receipts ORDER BY payment_id LIMIT 1')
[[ "$due_id" =~ ^[0-9]+$ && "$payment_id" =~ ^[0-9]+$ ]]
curl --noproxy '*' -fsS --max-time 10 "$source_base/receipts/$due_id" -o "$tmp/original-receipt.pdf"
curl --noproxy '*' -fsS --max-time 10 "$source_base/payment-receipts/$payment_id" -o "$tmp/original-payment-receipt.pdf"
head -c 5 "$tmp/original-receipt.pdf" | grep -q '^%PDF-'
head -c 5 "$tmp/original-payment-receipt.pdf" | grep -q '^%PDF-'
file_hash() {
  openssl dgst -sha256 -r "$1" | awk '{print $1}'
}
[[ "$(file_hash "$tmp/original-receipt.pdf")" == "$(db_sql "$source_db" "$source_user" -c "SELECT encode(sha256(pdf),'hex') FROM receipts WHERE due_id=$due_id")" ]]
[[ "$(file_hash "$tmp/original-payment-receipt.pdf")" == "$(db_sql "$source_db" "$source_user" -c "SELECT encode(sha256(pdf),'hex') FROM payment_receipts WHERE payment_id=$payment_id")" ]]
[[ "$(db_sql "$source_db" "$source_user" -c "SELECT count(*) FROM bank_credit_states WHERE external_reference='BANK-POST-RECEIPT' AND due_id IS NULL AND amount_cents=5000")" == 1 ]]
[[ "$(db_sql "$source_db" "$source_user" -c "SELECT count(*) FROM bank_credit_states WHERE external_reference='RELEASE-DIRECT' AND due_id IS NULL AND amount_cents=4000 AND original_source IS NULL AND verified_ownership='personal'")" == 1 ]]
[[ "$(db_sql "$source_db" "$source_user" -c "SELECT count(*) FROM bank_credit_states WHERE external_reference='RELEASE-STANDALONE' AND due_id IS NOT NULL AND amount_cents=6000 AND verified_ownership='personal'")" == 1 ]]
db_sql "$source_db" "$source_user" -c "SELECT id,external_reference,original_date,original_amount,due_id,received_on,amount_cents,revision FROM bank_credit_states ORDER BY id" > "$tmp/original-bank-state"
fingerprint "$source_db" "$source_user" > "$tmp/original.fingerprint"
grep -Eq '^lease_term_history\|[1-9][0-9]*\|' "$tmp/original.fingerprint"

# Consistent custom-format dump; no owner or ACL assumptions in the restored environment.
docker exec "$source_db" sh /opt/pm/as-owner.sh pg_dump -w -h 127.0.0.1 -U "$source_user" -d "$database" \
  --format=custom --no-owner --no-acl > "$tmp/portfolio.dump"
[[ -s "$tmp/portfolio.dump" ]]

# Prove the operator's encrypted save/restore path, including migration off a legacy superuser.
bash tests/integration/operator-recovery.sh "$tmp/portfolio.dump" "$tmp/original.fingerprint" "$postgres_image" "$app_image"

# Use a unique network and new containers. PostgreSQL has no published host port,
# and the destination has different credentials and a memory-only data directory.
restore_network=$(docker network create "portfolio-restore-$$-$RANDOM")
restore_user=property_manager
restore_password=$(openssl rand -hex 32)
restore_token=$(openssl rand -hex 32)
restore_db=$(docker run --pull=never --detach --rm \
  --network "$restore_network" --network-alias restore-db \
  --mount "type=bind,src=$PWD/ops/postgres/bootstrap.sh,dst=/docker-entrypoint-initdb.d/10-owner.sh,readonly" \
  --mount "type=bind,src=$PWD/ops/postgres,dst=/opt/pm,readonly" \
  --env "POSTGRES_DB=$database" --env POSTGRES_USER=pm_bootstrap \
  --env "POSTGRES_PASSWORD=$(openssl rand -hex 32)" --env "PM_APP_PASSWORD=$restore_password" \
  --env 'POSTGRES_INITDB_ARGS=--auth-local=scram-sha-256 --auth-host=scram-sha-256' \
  --tmpfs /var/lib/postgresql "$postgres_image")
[[ "$restore_db" != "$source_db" ]]
for _ in $(seq 1 60); do
  if db_sql "$restore_db" "$restore_user" -c 'SELECT 1' >/dev/null 2>&1; then break; fi
  sleep 1
done
[[ "$(db_sql "$restore_db" "$restore_user" -c 'SELECT current_database()')" == "$database" ]]
[[ "$(db_sql "$restore_db" "$restore_user" -c 'SHOW server_version_num')" == "$server_version" ]]
[[ "$(db_sql "$restore_db" "$restore_user" -c "SELECT to_regclass('public.properties') IS NULL")" == t ]]
docker exec -i "$restore_db" sh /opt/pm/as-owner.sh pg_restore -w -h 127.0.0.1 -U "$restore_user" -d "$database" \
  --exit-on-error --single-transaction --no-owner --no-acl < "$tmp/portfolio.dump"

restore_app=$(docker run --pull=never --detach --rm \
  --network "$restore_network" --publish 127.0.0.1::8080 \
  --env "DATABASE_URL=postgresql://$restore_user:$restore_password@restore-db:5432/$database" \
  --env "INTEGRATION_TEST_TOKEN=$restore_token" "$app_image")
restore_base="http://$(docker port "$restore_app" 8080/tcp)"
[[ "$restore_base" =~ ^http://127\.0\.0\.1:[0-9]{1,5}$ && "$restore_base" != "$source_base" ]]
for _ in $(seq 1 60); do
  if curl --noproxy '*' -fsS --max-time 2 "$restore_base/readyz" >/dev/null 2>&1; then break; fi
  sleep 1
done
check_marker "$restore_base" "$restore_token"

# Prove the restored app is connected to the newly restored database, rather than
# merely serving identical documents from the original application.
restore_app_ip=$(docker inspect --format '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$restore_app")
[[ "$restore_app_ip" =~ ^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$ ]]
[[ "$(db_sql "$restore_db" "$restore_user" -c "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE datname=current_database() AND usename=current_user AND client_addr='$restore_app_ip'::inet)")" == t ]]

fingerprint "$restore_db" "$restore_user" > "$tmp/restored.fingerprint"
cmp "$tmp/original.fingerprint" "$tmp/restored.fingerprint"
db_sql "$restore_db" "$restore_user" -c "SELECT id,external_reference,original_date,original_amount,due_id,received_on,amount_cents,revision FROM bank_credit_states ORDER BY id" > "$tmp/restored-bank-state"
cmp "$tmp/original-bank-state" "$tmp/restored-bank-state"
curl --noproxy '*' -fsS --max-time 10 "$restore_base/receipts/$due_id" -o "$tmp/restored-receipt.pdf"
curl --noproxy '*' -fsS --max-time 10 "$restore_base/payment-receipts/$payment_id" -o "$tmp/restored-payment-receipt.pdf"
cmp "$tmp/original-receipt.pdf" "$tmp/restored-receipt.pdf"
cmp "$tmp/original-payment-receipt.pdf" "$tmp/restored-payment-receipt.pdf"

# Stop only the newly created database: process liveness must be independent of
# database readiness. The SQLx connection acquisition timeout can take 30 seconds.
docker stop --time 2 "$restore_db" >/dev/null
[[ "$(curl --noproxy '*' -sS --max-time 45 -o /dev/null -w '%{http_code}' "$restore_base/readyz")" == 503 ]]
curl --noproxy '*' -fsS --max-time 10 "$restore_base/livez" >/dev/null
check_marker "$source_base" "$source_token"
fingerprint "$source_db" "$source_user" > "$tmp/source-after.fingerprint"
cmp "$tmp/original.fingerprint" "$tmp/source-after.fingerprint"

echo 'Backup and restore passed: database rows, sequences, migration ledger and both archived PDFs match; readiness isolates database failure; source remains unchanged.'
