#!/usr/bin/env bash
set -euo pipefail

local_image=$1
repository=$2
release_sha=$3
tag="$repository:$release_sha"

docker tag "$local_image" "$tag"
push_status=0
push_log=$(docker push "$tag") || push_status=$?
printf '%s\n' "$push_log" >&2
if (( push_status != 0 )); then
  exit "$push_status"
fi

# Use the manifest digest from this push before another writer can retarget the tag.
digest=$(sed -nE "s/^${release_sha}: digest: (sha256:[0-9a-f]{64}) size: [0-9]+$/\1/p" <<< "$push_log")
if [[ ! "$digest" =~ ^sha256:[0-9a-f]{64}$ ]]; then
  echo '::error::Docker push did not report one immutable image digest.' >&2
  exit 1
fi
printf '%s@%s\n' "$repository" "$digest"
