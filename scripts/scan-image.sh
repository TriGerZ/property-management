#!/usr/bin/env bash
# Scan the same Docker archive that is distributed or tested.
set -euo pipefail

if [[ $# != 1 || ! -f $1 ]]; then
    echo "Usage: $0 image.tar.gz" >&2
    exit 2
fi
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
version=0.77.0
archive="trivy_${version}_Linux-64bit.tar.gz"
curl --fail --silent --show-error --location --retry 3 \
  "https://github.com/aquasecurity/trivy/releases/download/v$version/$archive" \
  --output "$tmp/$archive"
(
  cd "$tmp"
  echo "c9504e6ff8184b91e8e7266c84ad8538f76347f1e5488e07cb083855883cd9a6  $archive" | sha256sum --check
  tar -xzf "$archive" trivy
)
gzip -dc "$1" > "$tmp/scan-image.tar"
"$tmp/trivy" image --cache-dir "$tmp/cache" --input "$tmp/scan-image.tar" --scanners vuln \
  --pkg-types os,library --severity HIGH,CRITICAL --ignore-unfixed --exit-code 1 --no-progress
