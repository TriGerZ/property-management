#!/usr/bin/env bash
# Verify Docker's actual ignore semantics on a disposable, synthetic context.
set -euo pipefail
cd "$(dirname "$0")/../.."
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
mkdir -p "$work/context/src/web" "$work/context/templates" "$work/context/static" "$work/context/migrations" "$work/context/scripts" "$work/context/fonts"
cp .dockerignore "$work/context/"
for path in Cargo.toml Cargo.lock build.rs LICENSE src/main.rs src/web/forms.rs templates/page.html static/app.js static/style.css static/identity-mark.svg migrations/0001.sql scripts/collect-licenses.py fonts/NotoSans-Regular.ttf fonts/NotoSans-Bold.ttf fonts/OFL-NotoSans.txt fonts/README.md; do
  printf '%s\n' fictional > "$work/context/$path"
done
for path in personal.jpg email.eml notes.json .env src/private.pdf src/web/notes.json static/tenant.jpg scripts/private.json fonts/private.pdf fonts/unknown.ttf; do
  printf '%s\n' fictional > "$work/context/$path"
done
# No base image pull or private working-tree contents: this tests the rules
# alone with a scratch image and exports the resulting context to disk.
docker buildx build --output "type=local,dest=$work/export" -f - "$work/context" <<'DOCKERFILE'
FROM scratch
COPY . /context/
DOCKERFILE
for path in Cargo.toml Cargo.lock build.rs LICENSE src/main.rs src/web/forms.rs templates/page.html static/app.js static/style.css static/identity-mark.svg migrations/0001.sql scripts/collect-licenses.py fonts/NotoSans-Regular.ttf fonts/NotoSans-Bold.ttf fonts/OFL-NotoSans.txt fonts/README.md; do
  test -f "$work/export/context/$path"
done
for path in personal.jpg email.eml notes.json .env src/private.pdf src/web/notes.json static/tenant.jpg scripts/private.json fonts/private.pdf fonts/unknown.ttf; do
  test ! -e "$work/export/context/$path"
done
echo 'Docker build context allows required inputs and excludes unrelated files.'
