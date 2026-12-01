#!/usr/bin/env bash
# The zgx CLI at the sandyhq/zengx commit apps/zgx builds against (its one pin,
# apps/zgx/Cargo.lock), installed once per target volume into
# /opt/target/zgx-cli/<rev>, then run with the arguments given. Runs in the
# build container, like the other check scripts (infra/dev/README.md).
#
#   infra/dev/on-server.sh sh -c 'cd apps/zgx && ../../infra/dev/zgx.sh test ui "Activity"'
#   infra/dev/zgx.sh --install-only    install (if needed), print the path, run nothing
#
# The install is what zgx-tests.yml does: cargo install --locked --git ... --rev
# <rev> zgx-script --bin zgx --features inspect. A half-built install never
# stays: it is built in a folder of its own and moved into place.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=common.sh
. "$here/common.sh"
lock="$here/../../apps/zgx/Cargo.lock"
rev="$(sed -n 's|^source = "git+https://github.com/sandyhq/zengx?rev=[0-9a-f]*#\([0-9a-f]*\)"$|\1|p' "$lock" | sort -u)"
[ "$(printf '%s\n' "$rev" | grep -c .)" = 1 ] || { echo "zgx.sh: apps/zgx/Cargo.lock: want one sandyhq/zengx commit, found: $rev" >&2; exit 1; }
[[ "$rev" =~ ^[0-9a-f]{40}$ ]] || { echo "zgx.sh: apps/zgx/Cargo.lock: the sandyhq/zengx commit must be a full 40-digit hex id, found: $rev" >&2; exit 1; }
base=/opt/target/zgx-cli
bin="$base/$rev/bin/zgx"
if [ ! -x "$bin" ]; then
  mkdir -p "$base"
  (
    # Two runs on one volume install once; the second waits and finds it done.
    flock 9
    if [ ! -x "$bin" ]; then
      echo "zgx.sh: installing the zgx CLI at sandyhq/zengx $rev (once per target volume)" >&2
      tmp="$base/.root-$rev-$$"
      rm -rf "$tmp"
      trap 'rm -rf "$tmp"' EXIT   # a failed or interrupted install leaves no half-built folder
      CARGO_TARGET_DIR="$base/.build" cargo install --locked \
        --git https://github.com/sandyhq/zengx --rev "$rev" \
        zgx-script --bin zgx --features inspect --root "$tmp" >&2
      rm -rf "$base/$rev"
      mv "$tmp" "$base/$rev"
    fi
  ) 9>"$base/.lock"
fi
if [ "${1:-}" = --install-only ]; then echo "$bin"; exit 0; fi
exec "$bin" "$@"
