#!/usr/bin/env bash
# Test the real entry point without a database, using only a fictional value.
set -euo pipefail

# The child shell must construct the invalid byte; Docker's environment JSON
# cannot reliably preserve a non-Unicode value supplied by the host.
# shellcheck disable=SC2016
startup='
  DATABASE_URL="postgresql://fictional:FICTIONAL_STARTUP_VALUE_DO_NOT_LOG$(printf "\377")@127.0.0.1:1/property_management_test"
  BIND_ADDR=127.0.0.1:0
  export DATABASE_URL BIND_ADDR
  exec "$1"
'
if [[ ${1:-} == --native ]]; then
  [[ $# == 2 ]] || { echo 'Usage: startup-config.sh --native BINARY' >&2; exit 2; }
  runner=(sh -c "$startup" startup-config "$2")
else
  [[ $# == 1 ]] || { echo 'Usage: startup-config.sh IMAGE' >&2; exit 2; }
  runner=(docker run --rm --pull=never --network none --entrypoint /bin/sh "$1"
    -c "$startup" startup-config /usr/local/bin/property-management)
fi

status=0
output=$("${runner[@]}" 2>&1) || status=$?
if (( status != 1 )); then
  echo 'Expected application startup failure (exit 1).' >&2
  exit 1
fi
if [[ "$output" == *FICTIONAL_STARTUP_VALUE_DO_NOT_LOG* ]]; then
  echo 'Startup error exposed the fictional connection value.' >&2
  exit 1
fi
if [[ "$output" != *NonUnicodeDatabaseUrl* && "$output" != *"DATABASE_URL must contain Unicode text"* ]]; then
  echo 'Expected redacted non-Unicode database configuration error.' >&2
  exit 1
fi
echo 'Startup configuration errors do not expose connection values.'
