#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# A built component imports no function that only the WIT it was built with has: it still loads on the kernel
# before. Usage: check.sh <component.wasm> <its module.wit> <the older module.wit>
set -eu
functions() { sed -n 's/^ *\([a-z][a-z0-9-]*\): *\(static \)\{0,1\}func.*/\1/p' "$1" | sort -u; }
imports() { grep -aqF "[method]connection.$1" "$component"; }
component=$1
# a component that names none of these, or a file without them, was not read right
for f in order query get; do
  imports "$f" || { echo "the component does not import $f: is this it?" >&2; exit 1; }
  for w in "$2" "$3"; do functions "$w" | grep -qx "$f" || { echo "no $f in $w" >&2; exit 1; }; done
done
older=$(functions "$3")
bad=0
for f in $(functions "$2"); do
  printf '%s\n' "$older" | grep -qx "$f" && continue
  if imports "$f"; then echo "imported, and not in $3: $f" >&2; bad=1; else echo "only in $2, not imported: $f"; fi
done
exit "$bad"
