#!/usr/bin/env bash
# save PROJECT [--legacy] | restore ABSOLUTE_ARCHIVE | inventory PROJECT [--legacy]
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
root=$(pwd -P)
die() { echo "$*" >&2; exit 1; }
# Docker gives an explicit DOCKER_CONTEXT precedence over DOCKER_HOST.
if [[ -n ${DOCKER_CONTEXT:-} ]]; then
  endpoint=$(docker context inspect "$DOCKER_CONTEXT" --format '{{.Endpoints.docker.Host}}')
else
  endpoint=${DOCKER_HOST:-$(docker context inspect --format '{{.Endpoints.docker.Host}}')}
fi
case "$endpoint" in unix://*|npipe://*) ;; *) die 'Select a local Docker socket first.' ;; esac

source_db() {
  local project=$1 mode=$2
  [[ "$project" =~ ^[a-z0-9][a-z0-9_-]*$ ]] || die 'Invalid Compose project name.'
  db=$(docker ps -q --no-trunc --filter "label=com.docker.compose.project=$project" --filter 'label=com.docker.compose.service=db')
  [[ "$db" =~ ^[a-f0-9]{64}$ ]] || die 'Expected exactly one running database in the selected project.'
  if [[ "$mode" == --legacy ]]; then
    # The credentials come from the selected container. Never guess a password or change a role.
    # shellcheck disable=SC2016
    client=(docker exec -i "$db" sh -ec '
      test "$POSTGRES_DB" = property_management
      test "$POSTGRES_USER" = property_manager
      export PGHOST=127.0.0.1 PGDATABASE="$POSTGRES_DB" PGUSER="$POSTGRES_USER" PGPASSWORD="$POSTGRES_PASSWORD"
      exec "$@"' sh)
  else
    [[ -z "$mode" ]] || die 'Unknown source option.'
    docker exec "$db" sh /opt/pm/check-owner.sh || die 'Not the restricted owner setup; consult the upgrade guide.'
    client=(docker exec -i "$db" sh /opt/pm/as-owner.sh)
  fi
  local identity
  identity=$("${client[@]}" psql -XAtqw -v ON_ERROR_STOP=1 -c 'SELECT current_database(), current_user')
  [[ "$identity" == 'property_management|property_manager' ]] || die 'Unexpected database or role.'
}
case "${1:-}" in
  inventory|save)
    [[ $# == 2 || $# == 3 ]] || die "Usage: $0 $1 PROJECT [--legacy]"
    source_db "$2" "${3:-}"
    if [[ "$1" == inventory ]]; then
      "${client[@]}" psql -XqAtw -v ON_ERROR_STOP=1 < ops/postgres/inventory.sql
      exit
    fi
    command -v gpg >/dev/null || die 'Install GnuPG (gpg) to create encrypted backups.'
    [[ ${BACKUP_DIR:-} == /* && -d "$BACKUP_DIR" ]] || die 'Set BACKUP_DIR to an existing absolute private directory.'
    dir=$(cd "$BACKUP_DIR" && pwd -P)
    case "$dir/" in "$root/"*) die 'Backups cannot be stored inside the checkout.' ;; esac
    [[ -O "$dir" && "$(find "$dir" -prune -perm 0700 -print)" == "$dir" ]] || die 'Use a private directory owned by you (chmod 700).'
    [[ ${BACKUP_RECIPIENT:-} =~ ^([[:xdigit:]]{40}|[[:xdigit:]]{64})$ ]] || die 'Set BACKUP_RECIPIENT to the verified full GnuPG fingerprint.'
    tmp=$(mktemp "$dir/.pm-XXXXXXXX")
    trap 'rm -f -- "$tmp"' EXIT
    "${client[@]}" pg_dump -w -Fc --no-owner --no-acl |
      gpg --batch --no-auto-key-retrieve --auto-key-locate local --trust-model always --output - --encrypt --recipient "$BACKUP_RECIPIENT" > "$tmp"
    [[ -s "$tmp" ]] || die 'No encrypted archive produced.'
    file="$dir/portfolio-$(date -u +%Y%m%dT%H%M%SZ)-${tmp##*-}.dump.gpg"
    ln "$tmp" "$file" || die 'Could not publish archive without overwriting an existing file.'
    printf '%s\n' "$file"
    ;;
  restore)
    [[ $# == 2 && "$2" == /* && -s "$2" ]] || die "Usage: $0 restore /absolute/path/to/trusted.dump.gpg"
    command -v gpg >/dev/null || die 'Install GnuPG (gpg) to verify and restore backups.'
    # Verify the whole encrypted stream before creating any database. Never write plaintext to disk.
    status_file=$(mktemp)
    trap 'rm -f -- "$status_file"' EXIT
    # Some incomplete inputs yield no plaintext without a nonzero GnuPG exit.
    # Require both its positive decryption status and the PostgreSQL custom archive signature.
    signature=$(gpg --status-fd 3 --no-auto-key-retrieve --decrypt -- "$2" 3>"$status_file" |
      { head -c 5; cat >/dev/null; }) || die 'Archive verification failed; no target created.'
    if [[ "$signature" != PGDMP ]] || ! grep -Fxq '[GNUPG:] DECRYPTION_OKAY' "$status_file"; then
      die 'No complete encrypted PostgreSQL archive found; no target created.'
    fi
    # No target argument: never restore into a pre-existing project or volume.
    project="pm-recovered-$(openssl rand -hex 12)"
    [[ -z "$(docker ps -aq --filter "label=com.docker.compose.project=$project")" ]] || die 'Project collision.'
    [[ -z "$(docker volume ls -q --filter "name=^${project}_postgres-data$")" ]] || die 'Volume collision.'
    stack=(docker compose -p "$project" -f "$root/compose.yml")
    printf 'Isolated target: %s (not serving traffic)\n' "$project" >&2
    "${stack[@]}" up -d --wait --wait-timeout 90 db >&2
    target=$("${stack[@]}" ps -q db)
    [[ "$target" =~ ^[[:xdigit:]]{12,64}$ ]] || die 'Could not identify the new database.'
    owner=(docker exec -i "$target" sh /opt/pm/as-owner.sh)
    tables=$("${owner[@]}" psql -XAtqw -c "SELECT count(*) FROM pg_tables WHERE schemaname NOT IN ('pg_catalog','information_schema')")
    [[ "$tables" == 0 ]] || die 'Refusing a nonempty target.'
    gpg --no-auto-key-retrieve --decrypt --output - -- "$2" |
      "${owner[@]}" pg_restore -w --dbname=property_management --exit-on-error --single-transaction --no-owner --no-acl >/dev/null
    "${owner[@]}" psql -XqAtw -v ON_ERROR_STOP=1 < ops/postgres/inventory.sql >/dev/null
    printf '%s\n' "$project"
    ;;
  *) die "Usage: $0 {save PROJECT [--legacy]|restore /path/to/archive|inventory PROJECT [--legacy]}" ;;
esac
