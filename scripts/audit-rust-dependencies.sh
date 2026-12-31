#!/usr/bin/env bash
# Audit the pinned lockfile and dependency policy.
set -euo pipefail

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
version=0.22.3
package="cargo-deny-$version-x86_64-unknown-linux-musl"
curl --fail --silent --show-error --location \
  "https://github.com/EmbarkStudios/cargo-deny/releases/download/$version/$package.tar.gz" \
  --output "$tmp/$package.tar.gz"
(
  cd "$tmp"
  echo "f035cdae94653ba549241b4ef9e442b35649e9f7f5c1ee462381571763a9ff8c  $package.tar.gz" | sha256sum --check
  tar -xzf "$package.tar.gz" "$package/cargo-deny"
)
"$tmp/$package/cargo-deny" --locked check advisories licenses sources
