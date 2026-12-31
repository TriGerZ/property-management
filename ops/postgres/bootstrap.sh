#!/bin/bash
# Called by the official PostgreSQL entrypoint only on an empty data directory.
set -euo pipefail
: "${PM_APP_PASSWORD:?Set a separate application password}"
[[ "$POSTGRES_USER" == pm_bootstrap && "$POSTGRES_PASSWORD" != "$PM_APP_PASSWORD" ]] || {
  echo 'Use distinct bootstrap and application credentials.' >&2; exit 1;
}
psql -X -w -v ON_ERROR_STOP=1 -U "$POSTGRES_USER" -d "$POSTGRES_DB" <<'SQL'
\getenv app_password PM_APP_PASSWORD
BEGIN;
SELECT format('CREATE ROLE property_manager LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS PASSWORD %L', :'app_password')
WHERE NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'property_manager')
\gexec
SELECT format('ALTER DATABASE %I OWNER TO property_manager', current_database()) \gexec
COMMIT;
SQL
