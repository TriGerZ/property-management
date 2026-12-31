#!/bin/sh
set -eu
export PGUSER=property_manager PGDATABASE="${POSTGRES_DB:?}" PGPASSWORD="${PM_APP_PASSWORD:?}" PGHOST=127.0.0.1
exec "$@"
