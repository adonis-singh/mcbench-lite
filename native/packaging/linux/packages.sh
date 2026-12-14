#!/usr/bin/env bash
# Each packager reads the same immutable payload and has its own temporary
# directory, container, and output filename. Wait for all before returning
# so the caller can clean up its signing key even when one packager fails.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
jobs=()
for format in archive deb rpm appimage; do
  "$here/$format.sh" "$@" &
  jobs+=("$!")
done
status=0
for job in "${jobs[@]}"; do
  wait "$job" || status=$?
done
exit "$status"
