#!/usr/bin/env bash
# The server half of on-server.sh: on-server.sh uploads this file and runs it there.
# Do not run it by hand.
#
#   on-server-remote.sh run <base|default> <name> <sha> <runid> <host 0|1> <bg 0|1> <base64 of the NUL-joined command>
#   on-server-remote.sh selftest <base|default>
#
# Checkouts live in a namespace of the runner's own: <base>/checkouts/<name>. Nothing else
# is ever reset or cleaned: <name> must match ^[a-z0-9][a-z0-9-]{1,40}$ and not be a reserved
# word, the folder must not be a symlink and must carry the runner's marker (.git/zend-runner-checkout,
# written when the runner cloned it). The shared clone <base>/zend is only read (cloned from, fetched into).
# One run per checkout at a time: a lock held for the whole run (a background run keeps it until it ends).
# The real exit status, the HEAD run and the state go to <base>/status/<name>; a background run's output
# to <base>/logs/<name>.log. base: default = ~/zend-build.
set -euo pipefail
RESERVED=" zend checkouts status logs runs main master head origin "

die() { echo "on-server: $1" >&2; exit "${2:-2}"; }

valid_name() { [[ "$1" =~ ^[a-z0-9][a-z0-9-]{1,40}$ ]] && [[ "$RESERVED" != *" $1 "* ]]; }

# The status file: written whole and moved into place, so a poller never reads half of it.
write_status() {  # state exit
  printf 'state=%s\nexit=%s\nsha=%s\nrun=%s\nname=%s\npid=%s\nlog=%s\nupdated=%s\n' \
    "$1" "$2" "$ZB_SHA" "$ZB_RUN" "$ZB_NAME" "$$" "$ZB_LOG" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" > "$ZB_STATUS.tmp.$$"
  mv "$ZB_STATUS.tmp.$$" "$ZB_STATUS"
}

run() {
  local base=$1 name=$2 sha=$3 runid=$4 host=$5 bg=$6 cmdb64=$7
  [ "$base" = default ] && base="$HOME/zend-build"
  valid_name "$name" || die "bad checkout name '$name': want ^[a-z0-9][a-z0-9-]{1,40}$ and not one of$RESERVED"
  [[ "$sha" =~ ^[0-9a-f]{40}$ ]] || die "bad commit id '$sha'"
  [[ "$runid" =~ ^[0-9a-z-]{8,64}$ ]] || die "bad run id '$runid'"
  [[ "$host" =~ ^[01]$ && "$bg" =~ ^[01]$ ]] || die "bad mode"
  [[ "$cmdb64" =~ ^[A-Za-z0-9+/=]+$ ]] || die "bad command"
  [[ "$base" = /* ]] || die "base must be an absolute path"
  local ns="$base/checkouts" d="$base/checkouts/$name"
  mkdir -p "$base/status" "$base/logs" "$base/runs" "$ns"
  [ ! -L "$ns" ] || die "$ns is a symlink"
  local bundle="$base/runs/$runid.bundle" fresh="$ns/.new-$runid"
  trap "rm -rf '$bundle' '$fresh'" EXIT   # expanded now: a local is gone when the trap runs
  # The lock first: two runs of one checkout never overlap, and the second says so.
  exec 9>"$ns/.$name.lock"
  flock -n 9 || die "another run holds the checkout $name (status: $base/status/$name)" 75
  if [ -L "$d" ]; then die "$d is a symlink: refusing it"; fi
  if [ -e "$d" ]; then
    [ -d "$d" ] || die "$d is not a folder"
    { [ -d "$d/.git" ] && [ ! -L "$d/.git" ]; } || die "$d has no plain .git folder: refusing it"
    { [ -f "$d/.git/zend-runner-checkout" ] && [ "$(cat "$d/.git/zend-runner-checkout")" = "$name" ]; } \
      || die "$d is not a runner checkout (no marker): refusing to reset or clean it"
    [ "$(git -C "$d" rev-parse --show-toplevel)" = "$(cd "$d" && pwd -P)" ] || die "$d is not the top of its git checkout"
  else
    [ -d "$base/zend/.git" ] || die "no shared clone $base/zend to clone from"
    git clone -q "$base/zend" "$fresh"
    printf '%s\n' "$name" > "$fresh/.git/zend-runner-checkout"
    mv "$fresh" "$d"
  fi
  git -C "$d" fetch -q "$base/zend" 'refs/remotes/origin/*:refs/remotes/origin/*'
  if [ -s "$bundle" ]; then git -C "$d" fetch -q "$bundle" HEAD; fi
  git -C "$d" cat-file -e "$sha^{commit}" || die "the server does not have commit $sha"
  git -C "$d" checkout -q --detach --force "$sha"
  git -C "$d" clean -ffdxq
  [ "$(git -C "$d" rev-parse HEAD)" = "$sha" ] || die "checkout of $sha did not land"
  rm -f "$bundle"

  export ZB_DIR="$d" ZB_NAME="$name" ZB_SHA="$sha" ZB_RUN="$runid" ZB_STATUS="$base/status/$name" ZB_HOSTMODE="$host" ZB_CMD="$cmdb64"
  export ZB_LOG="-"
  [ "$bg" = 1 ] && ZB_LOG="$base/logs/$name.log"
  local worker="$base/runs/$runid.worker.sh"
  {
    echo '#!/usr/bin/env bash'
    declare -f write_status
    cat <<'WORKER'
set -uo pipefail
finished=0
trap 'rc=$?; [ "$finished" = 1 ] || write_status killed "$rc"; rm -f "$0"' EXIT
trap 'exit 143' TERM HUP INT
cd "$ZB_DIR"
mapfile -d '' -t argv < <(printf '%s' "$ZB_CMD" | base64 -d)
write_status running ""
if [ "$ZB_HOSTMODE" = 1 ]; then
  "${argv[@]}" < /dev/null
else
  infra/dev/run.sh "${argv[@]}" < /dev/null
fi
rc=$?
finished=1
write_status done "$rc"
exit "$rc"
WORKER
  } > "$worker"
  write_status starting ""
  if [ "$bg" = 1 ]; then
    : > "$ZB_LOG"
    # The child keeps fd 9, so the lock holds until it ends.
    setsid nohup bash "$worker" > "$ZB_LOG" 2>&1 < /dev/null &
    echo "on-server: started in the background at $sha in $d"
    echo "  log:    ssh AI tail -f $ZB_LOG"
    echo "  status: ssh AI cat $ZB_STATUS   (state=done and exit=<code> when it ended; state=running with no lock held: it was killed)"
    exit 0
  fi
  local rc=0
  bash "$worker" || rc=$?
  exit "$rc"
}

selftest() {
  local base=$1 this n=0 bad=0
  this="$(readlink -f "$0")"
  [ "$base" = default ] && base="$HOME/zend-build/.selftest-$$"
  rm -rf "$base"; mkdir -p "$base"
  trap "rm -rf '$base'" EXIT
  local git=(git -c user.name=t -c user.email=t@t)
  git init -q "$base/zend"
  echo tracked > "$base/zend/tracked"
  "${git[@]}" -C "$base/zend" add tracked && "${git[@]}" -C "$base/zend" commit -qm one
  echo "precious" > "$base/zend/shared-clone-work"          # work in the shared clone: nothing may touch it
  local sha; sha="$(git -C "$base/zend" rev-parse HEAD)"
  check() {  # label want-exit-code command...
    local label=$1 want=$2; shift 2
    local got=0; "$@" > "$base/out" 2>&1 < /dev/null || got=$?
    n=$((n + 1))
    if [ "$got" = "$want" ]; then echo "  ok   $label"; else bad=$((bad + 1)); echo "  FAIL $label (exit $got, want $want)"; sed 's/^/       /' "$base/out"; fi
  }
  yes_if() { local label=$1; shift; n=$((n + 1)); if "$@"; then echo "  ok   $label"; else bad=$((bad + 1)); echo "  FAIL $label"; fi; }
  local cmd_true cmd_exit7 cmd_sleep
  cmd_true="$(printf '%s\0' true | base64 -w0)"
  cmd_exit7="$(printf '%s\0' sh -c 'exit 7' | base64 -w0)"
  cmd_sleep="$(printf '%s\0' sleep 2 | base64 -w0)"
  r() { bash "$this" run "$base" "$1" "$sha" "selftest-$RANDOM$RANDOM" 1 "${3:-0}" "${2:-$cmd_true}"; }

  echo "on-server-remote self-test (names, symlinks, markers, lock, exit status):"
  for bad_name in zend checkouts status logs runs main '..' '.' Zend a -ab 'a b' 'a/b' 'a;b' '../zend' '' "$(printf 'a\nb')"; do
    check "a checkout named '${bad_name//$'\n'/\\n}' is refused" 2 r "$bad_name"
  done
  yes_if "refused names touched nothing: no checkouts folder, shared clone work intact" \
    bash -c '[ ! -e "$1/checkouts" ] && [ "$(cat "$1/zend/shared-clone-work")" = precious ]' _ "$base"
  check "a good name runs the command" 0 r selftest-a
  yes_if "the checkout has the marker and the commit" bash -c '[ -f "$1/checkouts/selftest-a/.git/zend-runner-checkout" ] && [ "$(git -C "$1/checkouts/selftest-a" rev-parse HEAD)" = "$2" ]' _ "$base" "$sha"
  yes_if "the status file says done with exit 0 at that commit" bash -c 'grep -qx state=done "$1/status/selftest-a" && grep -qx exit=0 "$1/status/selftest-a" && grep -qx "sha=$2" "$1/status/selftest-a"' _ "$base" "$sha"
  echo "dirt" > "$base/checkouts/selftest-a/untracked"; echo more >> "$base/checkouts/selftest-a/tracked"
  check "a second run" 0 r selftest-a
  yes_if "it reset and cleaned the runner checkout" bash -c '[ ! -e "$1/untracked" ] && [ "$(cat "$1/tracked")" = tracked ]' _ "$base/checkouts/selftest-a"
  check "the command's own exit status comes back" 7 r selftest-a "$cmd_exit7"
  yes_if "and is in the status file" grep -qx exit=7 "$base/status/selftest-a"
  ln -s "$base/zend" "$base/checkouts/linked"
  check "a symlink in the checkouts is refused" 2 r linked
  git clone -q "$base/zend" "$base/elsewhere"; echo linked-ok > "$base/elsewhere/.git/zend-runner-checkout"; echo mine > "$base/elsewhere/untracked"
  ln -s "$base/elsewhere" "$base/checkouts/linked-ok"
  check "a symlink to a folder with the right marker is refused too" 2 r linked-ok
  yes_if "the folder behind it is untouched" test -f "$base/elsewhere/untracked"
  yes_if "the shared clone behind it is untouched" bash -c '[ "$(cat "$1/zend/shared-clone-work")" = precious ] && [ "$(git -C "$1/zend" rev-parse HEAD)" = "$2" ]' _ "$base" "$sha"
  git clone -q "$base/zend" "$base/checkouts/foreign"; echo precious > "$base/checkouts/foreign/untracked"
  check "a folder that is no runner checkout (no marker) is refused" 2 r foreign
  yes_if "its files are untouched" test -f "$base/checkouts/foreign/untracked"
  mkdir "$base/checkouts/gitlink"; ln -s "$base/zend/.git" "$base/checkouts/gitlink/.git"
  check "a folder whose .git is a symlink is refused" 2 r gitlink
  git clone -q "$base/zend" "$base/elsewhere2"; echo gitlink2 > "$base/elsewhere2/.git/zend-runner-checkout"
  mkdir "$base/checkouts/gitlink2"; ln -s "$base/elsewhere2/.git" "$base/checkouts/gitlink2/.git"
  check "a folder whose .git is a symlink to a marked one is refused too" 2 r gitlink2
  yes_if "the shared clone is still intact" test -f "$base/zend/shared-clone-work"
  ( exec 8> "$base/checkouts/.selftest-a.lock"; flock 8; sleep 3 ) &
  sleep 1
  check "a checkout held by a running run is refused (exit 75)" 75 r selftest-a
  wait
  echo stale > "$base/runs/selftest-bundle1.bundle"
  bash "$this" run "$base" selftest-b "$sha" selftest-bundle1 1 0 "$cmd_true" > /dev/null 2>&1 || true
  yes_if "the bundle of a run is removed" test ! -e "$base/runs/selftest-bundle1.bundle"
  check "a background run returns at once" 0 r selftest-c "$cmd_sleep" 1
  check "and holds its checkout while it runs" 75 r selftest-c
  for _ in 1 2 3 4 5 6 7 8 9 10; do grep -qx state=done "$base/status/selftest-c" && break; sleep 1; done
  yes_if "the background run ends with state=done, exit=0 in its status" bash -c 'grep -qx state=done "$1" && grep -qx exit=0 "$1"' _ "$base/status/selftest-c"
  sleep 1
  yes_if "its worker script removed itself" bash -c 'ls "$1"/runs/*.worker.sh >/dev/null 2>&1 && exit 1 || exit 0' _ "$base"
  echo "on-server-remote self-test: $((n - bad))/$n checks held"
  [ "$bad" = 0 ]
}

case "${1:-}" in
  run) [ $# -eq 8 ] || die "usage: run <base> <name> <sha> <runid> <host> <bg> <cmd>"; shift; run "$@" ;;
  selftest) [ $# -eq 2 ] || die "usage: selftest <base>"; selftest "$2" ;;
  *) die "usage: on-server-remote.sh run|selftest ..." ;;
esac
