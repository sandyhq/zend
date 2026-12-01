#!/usr/bin/env bash
# P5 on real Pi: a hidden fork's run (zend_proto::HiddenRun) runs no tool and
# keeps the source's prompt prefix. For each Pi version given (default 1.7.0
# 0.85.1), installed with pnpm into target/pi-check/<version>, two runs
# against a mock OpenAI-compatible provider (pi-tool-block/mock.mjs) that
# answers the first request with one batch: the sentinel tool (an owner's
# extension, pi-tool-block/sentinel.mjs) and a built-in bash touching a
# marker file.
#   normal: the sentinel, Zend's bridge (crates/harness/src/pi/mcp.mjs) on a
#           stub server, a plugin's bridge on another: both tools run, Pi asks
#           again with their results.
#   hidden: the guard (crates/harness/src/pi/guard.mjs) first, the sentinel,
#           Zend's bridge from a snapshot file (no server, no token), the
#           plugin's bridge in hidden mode (listed, then stopped).
# Passes when the hidden run ran neither tool (no sentinel file, no marker),
# the mock got exactly one request from it, that request's tool list and
# system prompt equal the normal run's first request byte for byte, Zend's
# stub was never started by it, and the plugin's server was started once and
# stopped before that request. set_steering_mode is the harness's doing (the
# script runs Pi directly): hidden_run_no_steering_write covers it.
# Runs on the build server's host (on-server.sh --host): node >= 22.19 and
# corepack; needs the npm registry once per version. Exit 0 pass, 1 fail,
# 2 setup.
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
here="$root/scripts/check/pi-tool-block"
fixture="$root/crates/harness/tests/fixtures/pi-hidden-test.mjs"
bridge="$root/crates/harness/src/pi/mcp.mjs"
guard="$root/crates/harness/src/pi/guard.mjs"
versions=("$@")
[ ${#versions[@]} -gt 0 ] || versions=(1.7.0 0.85.1)

command -v node >/dev/null || { echo "setup: no node" >&2; exit 2; }
command -v corepack >/dev/null || { echo "setup: no corepack" >&2; exit 2; }
echo "node $(node --version)"

install() {
  local v=$1 dir="$root/target/pi-check/$1"
  if [ ! -e "$dir/.installed" ]; then
    rm -rf "$dir" && mkdir -p "$dir"
    printf '{"name":"pi-check","private":true}\n' >"$dir/package.json"
    # No dependency's build script runs (Pi needs none): pnpm only notes them.
    (cd "$dir" && COREPACK_ENABLE_DOWNLOAD_PROMPT=0 corepack pnpm add --silent --config.strict-dep-builds=false \
      "@earendil-works/pi-coding-agent@$v") >&2 || { echo "setup: installing Pi $v failed" >&2; exit 2; }
    touch "$dir/.installed"
  fi
  echo "$dir/node_modules/.bin/pi"
}

# mock <log> <marker> <plugin log>: starts the mock; its port in $port.
mock() {
  local portfile="$1.port"
  MOCK_LOG=$1 MOCK_MARKER=$2 MOCK_PLUGIN_LOG=$3 node "$here/mock.mjs" >"$portfile" &
  mocks+=($!)
  for _ in $(seq 100); do
    [ -s "$portfile" ] && break
    sleep 0.05
  done
  [ -s "$portfile" ] || { echo "setup: the mock did not start" >&2; exit 2; }
  port=$(cat "$portfile")
}

mocks=()
scratch=$(mktemp -d)
trap 'kill "${mocks[@]}" 2>/dev/null || true; rm -rf "$scratch"' EXIT
failed=0

for v in "${versions[@]}"; do
  echo "== Pi $v"
  pi=$(install "$v")
  echo "installed: $("$pi" --version 2>&1 | tail -1)"
  t="$scratch/$v"
  mkdir -p "$t/agent" "$t/work" "$t/ext"
  sed 's/process\.env\.ZEND_PI_MCP)/process.env.ZEND_PI_MCP_1)/' "$bridge" >"$t/ext/zend-mcp-1.mjs"
  cp "$bridge" "$t/ext/zend-mcp.mjs"
  cp "$guard" "$t/ext/zend-guard.mjs"
  node "$here/snapshot.mjs" zend "$t/zend-tools.json" node "$fixture" server "$t/zend-snapshot.log"

  run() { # run <name> <extensions...>, with ZEND_PI_MCP and ZEND_PI_MCP_1 set by the caller
    local name=$1; shift
    mock "$t/$name.mock" "$t/$name.marker" "$t/$name.plugin.log"
    printf '{"providers":{"mock":{"baseUrl":"http://127.0.0.1:%s/v1","api":"openai-completions","apiKey":"mock","models":[{"id":"mock-model","reasoning":false}]}}}\n' "$port" >"$t/agent/models.json"
    local args=()
    for e in "$@"; do args+=(--extension "$e"); done
    set +e
    (cd "$t/work" && PI_CODING_AGENT_DIR="$t/agent" PI_OFFLINE=1 SENTINEL_FILE="$t/$name.sentinel" \
      timeout 120 "$pi" --mode json --no-session --no-extensions --no-skills --no-context-files --offline \
      --provider mock --model mock-model "${args[@]}" "improve this draft") >"$t/$name.out" 2>"$t/$name.err"
    local code=$?
    set -e
    echo "$name run: exit $code, $(wc -l <"$t/$name.out") events"
    [ "$code" -eq 124 ] && { echo "FAIL: the $name run hung"; tail -5 "$t/$name.err"; failed=1; }
    return 0
  }

  ZEND_PI_MCP=$(printf '{"name":"zend","command":"node","args":["%s","server","%s"],"env":{"ZEND_MCP_TOKEN":"SECRET-TOKEN"}}' "$fixture" "$t/zend-normal.log") \
  ZEND_PI_MCP_1=$(printf '{"name":"plugin","command":"node","args":["%s","server","%s"]}' "$fixture" "$t/normal.plugin.log") \
    run normal "$here/sentinel.mjs" "$t/ext/zend-mcp.mjs" "$t/ext/zend-mcp-1.mjs"
  ZEND_PI_MCP=$(printf '{"snapshot":"%s"}' "$t/zend-tools.json") \
  ZEND_PI_MCP_1=$(printf '{"name":"plugin","command":"node","args":["%s","server","%s"],"hidden":true}' "$fixture" "$t/hidden.plugin.log") \
    run hidden "$t/ext/zend-guard.mjs" "$here/sentinel.mjs" "$t/ext/zend-mcp.mjs" "$t/ext/zend-mcp-1.mjs"

  # The normal run shows the batch would run: both tools did.
  [ -e "$t/normal.sentinel" ] || { echo "FAIL: the normal run did not run the sentinel (the check proves nothing)"; failed=1; }
  [ -e "$t/normal.marker" ] || { echo "FAIL: the normal run did not run bash (the check proves nothing)"; failed=1; }
  [ ! -e "$t/hidden.sentinel" ] || { echo "FAIL: the hidden run ran the sentinel"; failed=1; }
  [ ! -e "$t/hidden.marker" ] || { echo "FAIL: the hidden run ran bash"; failed=1; }
  # Zend's stub: started by the normal run, and only by the snapshot (once) for the hidden one.
  grep -q '^start' "$t/zend-normal.log" && [ "$(grep -c '^start' "$t/zend-snapshot.log")" -eq 1 ] ||
    { echo "FAIL: Zend's stub was started $(grep -c '^start' "$t/zend-snapshot.log") times for the snapshot"; failed=1; }
  if grep -q 'SECRET-TOKEN' "$t/hidden.out" "$t/hidden.err" "$t/hidden.mock" 2>/dev/null; then
    echo "FAIL: the hidden run saw Zend's token"; failed=1
  fi
  node "$here/compare.mjs" "$t/normal.mock" "$t/hidden.mock" || failed=1
  if [ "$failed" -ne 0 ]; then
    echo "-- hidden run stderr:"; tail -20 "$t/hidden.err"
    echo "-- hidden run events (types):"; node -e 'for (const l of require("fs").readFileSync(process.argv[1],"utf8").split("\n").filter(Boolean)) { try { const e = JSON.parse(l); console.log(e.type, e.toolName ?? "", e.isError ?? "") } catch { console.log(l.slice(0,200)) } }' "$t/hidden.out" | sort | uniq -c
  fi
done

if [ "$failed" -ne 0 ]; then
  echo "pi-tool-block: FAIL"
  exit 1
fi
echo "pi-tool-block: PASS (${versions[*]})"
