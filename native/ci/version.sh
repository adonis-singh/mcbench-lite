#!/usr/bin/env bash
# Both workflows read the same version, target matrix and release constraints.
set -euo pipefail
[ -f native/packaging/update-key.pub ] || { echo "native/packaging/update-key.pub does not exist: the owner generates the updater's key pair once and commits its public key there (native/packaging/README.md)."; exit 1; }
version=$(awk '/^\[workspace.package\]/ { p = 1; next } /^\[/ { p = 0 } p && $1 == "version" { gsub(/"/, "", $3); print $3 }' native/Cargo.toml)
child=$(awk '/^\[package\]/ { p = 1; next } /^\[/ { p = 0 } p && $1 == "version" { gsub(/"/, "", $3); print $3 }' native/build-child/Cargo.toml)
[ "$child" = "$version" ] || { echo "native/build-child/Cargo.toml has $child and the workspace has $version: run native/packaging/set-version.sh."; exit 1; }
if [ "$GITHUB_REF_TYPE" = tag ] && [ "${GITHUB_REF_NAME#trial-}" = "$GITHUB_REF_NAME" ]; then
  [ "$GITHUB_REF_NAME" = "v$version" ] || { echo "The tag is $GITHUB_REF_NAME and the workspace's version is $version."; exit 1; }
  grep -q "^## mcbench-lite $version\\b" native/packaging/RELEASE-NOTES.md || { echo "native/packaging/RELEASE-NOTES.md has no section for $version."; exit 1; }
  lock_tag=$(awk -F'\t' '$1 == "url" { sub(/.*\//, "", $2); print $2 }' native/sandbox-assets.lock)
  if [ -n "$lock_tag" ] && [ "$lock_tag" != "not-published-yet" ]; then
    grep -q "releases/tag/$lock_tag" native/packaging/RELEASE-NOTES.md || { echo "native/packaging/RELEASE-NOTES.md does not link sandbox assets tag $lock_tag from native/sandbox-assets.lock."; exit 1; }
  fi
fi
echo "version=$version" >> "$GITHUB_OUTPUT"
x64='{"runner":"ubuntu-24.04","arch":"x86_64"}'
arm='{"runner":"ubuntu-24.04-arm","arch":"aarch64"}'
if [ "$PRIVATE" = false ]; then
  echo "linux=[$x64,$arm]" >> "$GITHUB_OUTPUT"
  echo "only=" >> "$GITHUB_OUTPUT"
else
  echo "linux=[$x64]" >> "$GITHUB_OUTPUT"
  echo "only=--only macos-aarch64 macos-x86_64 linux-x86_64 windows-x86_64" >> "$GITHUB_OUTPUT"
fi
if [[ "$GITHUB_REF_NAME" != trial-* ]]; then
  [ "$(awk -F'\t' '$1 == "url" { print $2 }' native/sandbox-assets.lock)" != not-published-yet ] || { echo "native/sandbox-assets.lock's url is not-published-yet: the app downloads its shell's files by that lock, so the sandbox assets' release is published and its lock committed before an app release (native/packaging/README.md)."; exit 1; }
fi
