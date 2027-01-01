#!/bin/sh
# Runs against an extracted directory in the final image (or a disposable copy).
set -eu
cd "${1:?Supply the license bundle directory}"
test -s LICENSE
grep -Fxq 'MIT License' LICENSE
test -s rust-packages.tsv
test "$(wc -l < rust-packages.tsv)" -gt 1
grep -q '^axum[[:space:]]' rust-packages.tsv
grep -q '^sqlx[[:space:]]' rust-packages.tsv
grep -q '^pdf-writer[[:space:]]' rust-packages.tsv
test -s receipt-fonts/README.md
test -s receipt-fonts/OFL-NotoSans.txt
grep -Fq 'SIL OPEN FONT LICENSE' receipt-fonts/OFL-NotoSans.txt
grep -Fq 'Noto Project Authors' receipt-fonts/OFL-NotoSans.txt

# Check inventory counts, not merely whether a directory has one remaining file.
tail -n +2 rust-packages.tsv | while IFS="$(printf '\t')" read -r name version _declared _checksum count; do
  dir="rust-crates/$name-$version"
  test -d "$dir"
  test "$count" -gt 0
  test "$count" = "$(find "$dir" -type f | wc -l | tr -d ' ')"
done
test "$(tail -n +2 rust-packages.tsv | wc -l | tr -d ' ')" = "$(find rust-crates -mindepth 1 -maxdepth 1 -type d | wc -l | tr -d ' ')"
test -s rust-toolchain/COPYRIGHT-library.html || { echo 'Missing Rust standard-library copyright report.' >&2; exit 1; }
# The Rust distribution may name license documents by their SPDX identifier
# under LICENSES/ or use COPYING, rather than a LICENSE-prefixed basename.
test -n "$(find rust-toolchain -type f -size +0c \( -iname 'license*' -o -iname 'licence*' -o -iname 'copying*' -o -iname 'unlicense*' -o -ipath '*/licenses/*' \) -print -quit)" ||
  { echo 'Missing Rust standard-library license document.' >&2; exit 1; }

# Reject missing, duplicated or unsafe entries before checking every hash.
awk '
  length($0) < 67 || substr($0, 65, 2) != "  " ||
  substr($0, 1, 64) ~ /[^0-9a-f]/ { exit 1 }
  {
    path = substr($0, 67)
    if (path ~ /^\// || path ~ /(^|\/)\.\.?($|\/)/ || path ~ /[[:cntrl:]\\]/ || seen[path]++) exit 1
    print path
  }
' SHA256SUMS > /dev/null
test "$(cut -c67- SHA256SUMS | LC_ALL=C sort)" = "$(find . -type f ! -path './SHA256SUMS' -printf '%P\n' | LC_ALL=C sort)"
sha256sum --strict --quiet -c SHA256SUMS
