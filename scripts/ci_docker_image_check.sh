#!/usr/bin/env bash
set -euo pipefail

inspect_digest() {
    local digest
    # Without `json`, buildx prints the whole manifest including the tag name, and no two tags would ever match.
    digest=$(timeout 60 docker buildx imagetools inspect "$1" --format '{{json .Manifest.Digest}}') || return 1
    [[ "$digest" =~ ^\"(sha256:[0-9a-f]{64})\"$ ]] || return 1
    echo "${BASH_REMATCH[1]}"
}

if [[ "$GITHUB_EVENT_NAME" == workflow_dispatch ]]; then
    build=true
    reason="Building the Docker image on manual request."
else
    sha_tag="sha-${GITHUB_SHA:0:7}"
    build=false
    reason="Skipping the Docker build because latest matches $sha_tag in both registries."
    for image in "ghcr.io/${GITHUB_REPOSITORY,,}" docker.io/xiechengqi/ivnc; do
        latest=$(inspect_digest "$image:latest") || latest=""
        commit=$(inspect_digest "$image:$sha_tag") || commit=""
        echo "$image:latest ${latest:-unavailable}"
        echo "$image:$sha_tag ${commit:-unavailable}"
        if [[ -z "$latest" || -z "$commit" ]]; then
            build=true
            reason="Building the Docker image because a digest is unavailable for $image."
        elif [[ "$latest" != "$commit" ]]; then
            build=true
            reason="Building the Docker image because latest and $sha_tag differ for $image."
        fi
    done
fi

echo "build=$build" >> "$GITHUB_OUTPUT"
echo "$reason"
if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then
    echo "$reason" >> "$GITHUB_STEP_SUMMARY"
fi
