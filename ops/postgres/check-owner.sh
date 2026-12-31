#!/bin/sh
# Authenticate over TCP and reject legacy volumes, even if PostgreSQL is accepting connections.
set -eu
role=$(sh /opt/pm/as-owner.sh psql -XAtqw -h 127.0.0.1 -U property_manager -d "$POSTGRES_DB" -c "
  SELECT current_user FROM pg_roles r JOIN pg_database d ON d.datdba=r.oid
  WHERE r.rolname=current_user AND d.datname=current_database() AND rolcanlogin
    AND NOT (rolsuper OR rolcreatedb OR rolcreaterole OR rolreplication OR rolbypassrls)
    AND NOT EXISTS (SELECT FROM pg_auth_members WHERE member=r.oid)")
test "$role" = property_manager
