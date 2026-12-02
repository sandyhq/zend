#!/usr/bin/env bash
# End-to-end flows with pictures: a stand-in Zend (its own engine, data folder
# and window, drawn on a private X display and never shown) driven through
# `zgx inspect` as a person would use it, one picture per step.
#
#   scripts/e2e/run.sh <flow> [<flow>...]        flows: scripts/e2e/flows/*.mjs
#
# For each flow: a fresh data folder with a project, a local Pi chat with one
# finished turn on a mock model (scripts/e2e/lib/provider.mjs: free, offline),
# and the flow's plugins allowed as a plugin preview arranges it; the engine
# and the window (ZGX_OFFSCREEN=1, ZGX_INSPECT_SOCKET=1) on an Xvfb display of
# its own; then the flow's steps. Writes target/e2e/<flow>/NN-<step>.png,
# index.md and index.tsv (step, picture, assertion, pass/fail) and logs/
# (engine, window, mock model, each step's tree), stops everything, and exits
# 1 when an assertion failed (naming them), 2 when the stand-in couldn't be
# set up.
#
#   E2E_TEMPLATE=<dir>   run the window with this template (copied into the
#                        data folder and made active; it runs as a preview)
#   E2E_SKIP_BUILD=1     reuse the last build (a repeat run on the same sources)
#   E2E_CACHE=<dir>      where the build and Pi are kept
#                        (default ~/.cache/zend-e2e/<checkout folder>)
#   E2E_KEEP=1           keep the scratch folder (data, home) for a look
#
# Runs on the build server's host, which has docker (the build), Xvfb,
# Mesa's software Vulkan (lavapipe), node >= 22 and corepack (Pi):
#   CHECKOUT=<name> infra/dev/on-server.sh --host scripts/e2e/run.sh improve-prompt
# How to add a flow: scripts/e2e/README.md.
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
# Binaries and Pi live outside the checkout: the server's runner cleans it (git clean) before each run.
cache="${E2E_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/zend-e2e/$(basename "$root")}"
bin="$cache/bin"
pi_version=1.7.0
[ $# -gt 0 ] || { echo "usage: scripts/e2e/run.sh <flow> [<flow>...]" >&2; ls "$root/scripts/e2e/flows" >&2; exit 2; }

for tool in node corepack Xvfb docker; do
  command -v "$tool" >/dev/null || { echo "setup: no $tool on this machine (run it on the build server's host: on-server.sh --host)" >&2; exit 2; }
done
node -e 'process.exit(+process.versions.node.split(".")[0] >= 22 ? 0 : 1)' || { echo "setup: node $(node --version) is too old for Pi (>= 22)" >&2; exit 2; }

if [ "${E2E_SKIP_BUILD:-0}" != 1 ] || [ ! -x "$bin/zend-zgx" ]; then
  echo "== building the engine, rpc_call, the window and the zgx CLI (debug)"
  mkdir -p "$bin" "$root/target/e2e/bin"
  NIGHTLY=0 KACHE_PRESERVE_INCREMENTAL=0 "$root/infra/dev/run.sh" bash -c '
    set -e
    export CARGO_TERM_COLOR=never NO_COLOR=1 LUAU_CXXFLAGS=-DNDEBUG
    cargo build --locked -p zend --bin zend-engine --target-dir /opt/target/e2e
    cargo build --locked -p zend-engine --example rpc_call --target-dir /opt/target/e2e
    (cd apps/zgx && cargo build --locked --bin zend-zgx --target-dir /opt/target/e2e-zgx)
    zgx=$(infra/dev/zgx.sh --install-only)
    cp /opt/target/e2e/debug/zend-engine /opt/target/e2e/debug/examples/rpc_call /opt/target/e2e-zgx/debug/zend-zgx "$zgx" /src/target/e2e/bin/
    mkdir -p /src/target/e2e/bin/libs
    for l in libxkbcommon-x11.so.0 libxcb-xkb.so.1; do cp -L /usr/lib/x86_64-linux-gnu/$l /src/target/e2e/bin/libs/; done
  ' >&2 || { echo "setup: the build failed" >&2; exit 2; }
  rm -rf "$bin/libs" "$bin/lib"
  cp -r "$root/target/e2e/bin/"* "$bin/" && rm -rf "$root/target/e2e/bin"
  # The window dlopens libxkbcommon-x11 (winit on X11); the host may lack it. Use the container's copy
  # of each library only where the host has none (it keeps its own libxkbcommon and libxcb).
  for l in "$bin"/libs/*; do
    /sbin/ldconfig -p | grep -q "[[:space:]]$(basename "$l")[[:space:]]" || { mkdir -p "$bin/lib"; cp "$l" "$bin/lib/"; }
  done
  git -C "$root" rev-parse HEAD >"$bin/.built-from" 2>/dev/null || true
fi
for b in zend-engine rpc_call zend-zgx zgx; do [ -x "$bin/$b" ] || { echo "setup: no $bin/$b" >&2; exit 2; }; done
echo "built from $(cat "$bin/.built-from" 2>/dev/null || echo '?'), sources at $(git -C "$root" rev-parse HEAD 2>/dev/null || echo '?')"

# Pi, as scripts/check/pi-tool-block.sh installs it (shared folder).
pi_dir="$cache/pi/$pi_version"
if [ ! -e "$pi_dir/.installed" ]; then
  rm -rf "$pi_dir" && mkdir -p "$pi_dir"
  printf '{"name":"pi-check","private":true}\n' >"$pi_dir/package.json"
  (cd "$pi_dir" && COREPACK_ENABLE_DOWNLOAD_PROMPT=0 corepack pnpm add --silent --config.strict-dep-builds=false \
    "@earendil-works/pi-coding-agent@$pi_version") >&2 || { echo "setup: installing Pi $pi_version failed" >&2; exit 2; }
  touch "$pi_dir/.installed"
fi

E2E_BIN="$bin" PI_BIN="$pi_dir/node_modules/.bin" E2E_OUT="${E2E_OUT:-$root/target/e2e}" \
  exec node "$root/scripts/e2e/lib/runner.mjs" "$@"
