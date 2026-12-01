#!/usr/bin/env bash
# HF9: a hidden fork keeps the source's cache prefix, through the real engine
# path and a real Pi, offline and free. For each Pi version given (default
# 1.7.0 0.85.1; installed with pnpm into target/pi-check/<version>, as
# pi-tool-block.sh does):
#   - builds the engine, the CLI and examples/rpc_call in the build container
#     (infra/dev/run.sh, stable, debug), once;
#   - starts a throwaway engine (data folder, home and Pi agent folder in a
#     temp folder, never ~/.pi; ZEND_HIDDEN_FORK_PROBE=1) and a fake provider
#     (hidden-fork-prefix/provider.mjs: records every request body, answers
#     with canned streaming text) named in that agent folder's models.json;
#   - makes a Pi chat through the MCP server, sends one normal turn, then calls
#     the HiddenForkProbe RPC twice (the second answer asks for a bash tool).
# Passes when, for both forks: the provider got exactly 1 request; its system
# prompt, tool list and other fields are byte-equal to the normal turn's; the
# normal turn's messages are a byte prefix of the fork's (plus the first answer
# and the instruction); no tool ran; and after both the source's session file,
# its transcript and the chat list are unchanged and the scope folder is gone.
# Prints the sizes and PASS or FAIL.
# Runs on the build server's host (on-server.sh --host), which has docker, node
# >= 22.19 and corepack, and needs the npm registry once per Pi version. Exit
# 0 pass, 1 fail, 2 setup.
#   CHECKOUT=zend-ip-prefix infra/dev/on-server.sh --host scripts/check/hidden-fork-prefix.sh 1.7.0 0.85.1
# HF_PREFIX_SKIP_BUILD=1 reuses target/hf-prefix (a repeat run on the same sources).
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
here="$root/scripts/check/hidden-fork-prefix"
versions=("$@")
[ ${#versions[@]} -gt 0 ] || versions=(1.7.0 0.85.1)
bin="$root/target/hf-prefix"

command -v node >/dev/null || { echo "setup: no node" >&2; exit 2; }
command -v corepack >/dev/null || { echo "setup: no corepack" >&2; exit 2; }
echo "node $(node --version)"

if [ "${HF_PREFIX_SKIP_BUILD:-0}" != 1 ] || [ ! -x "$bin/zend-engine" ]; then
  echo "== building the engine, the CLI and rpc_call"
  rm -rf "$bin"; mkdir -p "$bin"
  NIGHTLY=0 KACHE_PRESERVE_INCREMENTAL=0 "$root/infra/dev/run.sh" bash -c '
    set -e
    export CARGO_TERM_COLOR=never NO_COLOR=1 LUAU_CXXFLAGS=-DNDEBUG
    cargo build --locked -p zend --bin zend --bin zend-engine --target-dir /opt/target/hfp
    cargo build --locked -p zend-engine --example rpc_call --target-dir /opt/target/hfp
    cp /opt/target/hfp/debug/zend /opt/target/hfp/debug/zend-engine /opt/target/hfp/debug/examples/rpc_call /src/target/hf-prefix/
  ' >&2 || { echo "setup: the build failed" >&2; exit 2; }
fi
for b in zend zend-engine rpc_call; do [ -x "$bin/$b" ] || { echo "setup: no $bin/$b" >&2; exit 2; }; done
echo "built from $(git -C "$root" rev-parse --short HEAD)"

install() {
  local v=$1 dir="$root/target/pi-check/$1"
  if [ ! -e "$dir/.installed" ]; then
    rm -rf "$dir" && mkdir -p "$dir"
    printf '{"name":"pi-check","private":true}\n' >"$dir/package.json"
    (cd "$dir" && COREPACK_ENABLE_DOWNLOAD_PROMPT=0 corepack pnpm add --silent --config.strict-dep-builds=false \
      "@earendil-works/pi-coding-agent@$v") >&2 || { echo "setup: installing Pi $v failed" >&2; exit 2; }
    touch "$dir/.installed"
  fi
  echo "$dir/node_modules/.bin"
}

pids=()
scratch=$(mktemp -d)
cleanup() {
  for p in "${pids[@]}"; do kill -TERM -- "-$p" 2>/dev/null || kill "$p" 2>/dev/null || true; done
  sleep 0.5
  for p in "${pids[@]}"; do kill -KILL -- "-$p" 2>/dev/null || true; done
  rm -rf "$scratch"
}
trap cleanup EXIT
failed=0

for v in "${versions[@]}"; do
  echo "== Pi $v"
  pibin=$(install "$v")
  echo "installed: $("$pibin/pi" --version 2>&1 | tail -1)"
  t="$scratch/$v"
  mkdir -p "$t/home" "$t/data" "$t/agent"

  # The fake provider, named in the scratch agent folder.
  PROVIDER_LOG="$t/provider.log" PROVIDER_MARKER="$t/tool-ran.marker" setsid node "$here/provider.mjs" >"$t/provider.port" &
  pids+=($!)
  for _ in $(seq 100); do [ -s "$t/provider.port" ] && break; sleep 0.05; done
  [ -s "$t/provider.port" ] || { echo "setup: the provider did not start" >&2; exit 2; }
  printf '{"providers":{"fake":{"baseUrl":"http://127.0.0.1:%s/v1","api":"openai-completions","apiKey":"fake","models":[{"id":"fake-model","reasoning":false}]}}}\n' \
    "$(cat "$t/provider.port")" >"$t/agent/models.json"
  echo '{}' >"$t/agent/settings.json"

  # A free port for the engine.
  port=$(node -e 'const s=require("net").createServer().listen(0,"127.0.0.1",()=>{console.log(s.address().port);s.close()})')
  # Clean environment: nothing of an installed Zend or the owner's Pi leaks in.
  setsid env -i PATH="$pibin:$bin:$PATH" HOME="$t/home" LANG=C.UTF-8 USER=hfp LOGNAME=hfp SHELL=/bin/bash \
    ZEND_DATA_DIR="$t/data" ZEND_IPC_PORT="$port" ZEND_HIDDEN_FORK_PROBE=1 \
    PI_CODING_AGENT_DIR="$t/agent" PI_OFFLINE=1 PI_SKIP_VERSION_CHECK=1 \
    "$bin/zend-engine" headless >"$t/engine.log" 2>&1 </dev/null &
  pids+=($!)
  ok=0
  for _ in $(seq 200); do
    if env -i PATH="$PATH" HOME="$t/home" ZEND_DATA_DIR="$t/data" ZEND_IPC_PORT="$port" "$bin/zend" status >"$t/status.out" 2>&1; then ok=1; break; fi
    sleep 0.3
  done
  [ "$ok" = 1 ] || { echo "setup: the engine did not come up"; tail -20 "$t/engine.log"; exit 2; }

  set +e
  ZEND_BIN="$bin/zend" RPC_BIN="$bin/rpc_call" PORT="$port" DATA="$t/data" HOME_DIR="$t/home" AGENT_DIR="$t/agent" \
    PROVIDER_LOG="$t/provider.log" MARKER="$t/tool-ran.marker" PATH="$pibin:$PATH" node "$here/drive.mjs"
  code=$?
  set -e
  if [ "$code" -ne 0 ]; then
    failed=1
    echo "-- engine log (tail):"; tail -30 "$t/engine.log"
    [ "$code" -eq 2 ] && { echo "hidden-fork-prefix: setup failed"; exit 2; }
  fi
  # Stop this engine and provider before the next Pi version.
  for p in "${pids[@]}"; do kill -TERM -- "-$p" 2>/dev/null || true; done
  pids=()
done

if [ "$failed" -ne 0 ]; then
  echo "hidden-fork-prefix: FAIL"
  exit 1
fi
echo "hidden-fork-prefix: PASS (${versions[*]})"
