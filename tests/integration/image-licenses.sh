#!/usr/bin/env bash
# Verify the final image (including the artifact loaded by CI), never the builder.
set -euo pipefail
image="${1:?Supply the local application image}"
docker run --rm --pull=never --network none --entrypoint sh "$image" -ec '
  cd /usr/share/doc/property-management
  test -s LICENSE
  grep -Fxq "MIT License" LICENSE
  test -s rust-packages.tsv
  test "$(wc -l < rust-packages.tsv)" -gt 1
  grep -q "^axum[[:space:]]" rust-packages.tsv
  grep -q "^sqlx[[:space:]]" rust-packages.tsv
  grep -q "^pdf-writer[[:space:]]" rust-packages.tsv
  tail -n +2 rust-packages.tsv | while IFS="$(printf "\t")" read -r name version _; do
    test -d "rust-crates/$name-$version"
    test -n "$(find "rust-crates/$name-$version" -type f -size +0c -print -quit)"
  done
  test -n "$(find rust-toolchain -type f -size +0c -print -quit)"
  sha256sum --strict --quiet -c SHA256SUMS
  # The final Debian stage preserves distro notices; these are separate
  # from licenses of crates linked into the executable.
  test -s /usr/share/doc/libc6/copyright
  test -s /usr/share/doc/ca-certificates/copyright
'
echo 'Final image license texts, crate inventory and Debian notices verified.'
