#!/usr/bin/env bash
# Verify the final image (including the artifact loaded by CI), never the builder.
set -euo pipefail
image="${1:?Supply the local application image}"
docker run --rm --pull=never --network none --entrypoint sh -i "$image" -ec '
  bundle=/usr/share/doc/property-management
  scratch=$(mktemp -d)
  trap "rm -rf -- \"$scratch\"" EXIT
  cat > "$scratch/verify.sh"
  sh "$scratch/verify.sh" "$bundle"
  printf "Notice files: %s; allocated KiB: %s\n" "$(find "$bundle" -type f | wc -l)" "$(du -sk "$bundle" | cut -f 1)"

  # Damage only a temporary copy inside this disposable container.
  cp -R "$bundle" "$scratch/bundle"
  copy="$scratch/bundle"
  file=$(find "$copy/rust-crates" -type f -iname "license*" -print -quit)
  test -n "$file"
  mv "$file" "$scratch/removed"
  if sh "$scratch/verify.sh" "$copy" >/dev/null 2>&1; then
    echo "Missing crate license was accepted." >&2; exit 1
  fi
  mv "$scratch/removed" "$file"
  sed -n "1p" "$copy/SHA256SUMS" > "$scratch/truncated"
  mv "$scratch/truncated" "$copy/SHA256SUMS"
  if sh "$scratch/verify.sh" "$copy" >/dev/null 2>&1; then
    echo "Truncated checksum manifest was accepted." >&2; exit 1
  fi

  # The final Debian stage preserves distro notices; these differ from
  # licenses of crates linked into the executable.
  test -s /usr/share/doc/libc6/copyright
  test -s /usr/share/doc/ca-certificates/copyright
  test -s /usr/share/doc/curl/copyright
' < tests/integration/verify-license-bundle.sh
docker image inspect --format 'Final image size: {{.Size}} bytes' "$image"
echo 'Final image license texts, crate inventory and Debian notices verified; missing and truncated evidence rejected.'
