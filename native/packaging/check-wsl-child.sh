#!/bin/bash
# Confirm that the WSL guest provides every library needed by the Linux
# build child. List the tar directly, since extracting device nodes needs root.
set -euo pipefail
[ "$#" -eq 2 ] || { echo "usage: check-wsl-child.sh <Linux build child> <userland.tar>" >&2; exit 2; }
needed=$(readelf -d "$1" | sed -n 's/.*(NEEDED).*\[\(.*\)\].*/\1/p')
listing=$(tar -tf "$2" | sed 's#^\./##')
missing=""
for name in $needed; do
  if grep -qxF -e "usr/lib/x86_64-linux-gnu/$name" -e "usr/lib64/$name" <<< "$listing"; then
    echo "$name: in the x86_64 guest base"
  else
    missing="$missing $name"
  fi
done
if [ -n "$missing" ]; then
  echo "The build child $1 needs libraries absent from the x86_64 guest base:$missing" >&2
  exit 1
fi
