#!/usr/bin/env bash
# Verify provenance before the immutable application image is used by a suite.
set -euo pipefail
archive="${1:?Set the downloaded image archive path}"
sha="${EXPECTED_IMAGE_SHA256:?Missing build SHA-256}"
id="${EXPECTED_IMAGE_ID:?Missing build image ID}"
revision="${EXPECTED_IMAGE_REVISION:?Missing build revision}"
[[ "$sha" =~ ^[0-9a-f]{64}$ && "$id" =~ ^sha256:[0-9a-f]{64}$ && "$revision" =~ ^[0-9a-f]{40}$ ]]
[[ "$(git rev-parse HEAD)" == "$revision" ]]
[[ "$(sha256sum "$archive" | cut -d ' ' -f1)" == "$sha" ]]
docker load -i "$archive"
[[ "$(docker image inspect --format '{{.Id}}' property-management:ci)" == "$id" ]]
[[ "$(docker image inspect --format '{{ index .Config.Labels "org.opencontainers.image.revision" }}' property-management:ci)" == "$revision" ]]
echo "Verified application image $id for revision $revision"
