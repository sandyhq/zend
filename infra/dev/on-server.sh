#!/usr/bin/env bash
# Run a command at this checkout's committed HEAD on the build server (ssh AI),
# in the build container (infra/dev/run.sh), so a laptop builds nothing.
#
#   infra/dev/on-server.sh cargo nextest run -p zend-voice
#   infra/dev/on-server.sh sh -c 'cd apps/zgx && cargo nextest run -p zend-zgx --test it dictation'
#   infra/dev/on-server.sh --host <cmd>    on the server host, not in the container
#                                          (a live check that needs the server's own login)
#   infra/dev/on-server.sh --bg <cmd>      start it, return at once; poll the status file it names
#   infra/dev/on-server.sh --self-test     the server half's own checks (names, symlinks, lock, exit status)
#
# Only committed work travels: a git bundle of HEAD on top of what the server already has
# (origin/main), checked out detached in ~/zend-build/checkouts/<name> (a namespace of the
# runner's own: the shared clone ~/zend-build/zend is only read). <name> is $CHECKOUT, else
# this folder's name; it must match ^[a-z0-9][a-z0-9-]{1,40}$ and not be a reserved word. Keep
# it fixed (zen check runs from a temporary checkout) so the target volume and its cache are reused.
# Uncommitted changes are ignored, and said so.
# One run per <name> at a time (a lock on the server: exit 75 when it is taken). The exit status
# is the command's own. Server side files: ~/zend-build/status/<name> (state=, exit=, sha=),
# ~/zend-build/logs/<name>.log (--bg). What the server half does: on-server-remote.sh.
set -euo pipefail
host=0 bg=0 selftest=0
while [ $# -gt 0 ]; do
  case "$1" in
    --host) host=1; shift ;;
    --bg) bg=1; shift ;;
    --self-test) selftest=1; shift ;;
    *) break ;;
  esac
done
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
runid="$(date +%s)-$$-$RANDOM"
cleanup() { ssh AI "rm -f ~/zend-build/runs/remote-$runid.sh ~/zend-build/runs/$runid.bundle" >/dev/null 2>&1 || true; }
trap cleanup EXIT
upload_remote() {
  ssh AI "mkdir -p ~/zend-build/runs && cat > ~/zend-build/runs/remote-$runid.sh" < "$here/on-server-remote.sh"
}
if [ "$selftest" = 1 ]; then
  [ $# -eq 0 ] || { echo "usage: $0 --self-test" >&2; exit 2; }
  upload_remote
  rc=0
  ssh AI bash "~/zend-build/runs/remote-$runid.sh" selftest default || rc=$?
  exit "$rc"
fi
[ $# -gt 0 ] || { echo "usage: $0 [--host] [--bg] <command...>   |   $0 --self-test" >&2; exit 2; }
root="$(git rev-parse --show-toplevel)"
name="${CHECKOUT:-$(basename "$root")}"
reserved=" zend checkouts status logs runs main master head origin "
if ! [[ "$name" =~ ^[a-z0-9][a-z0-9-]{1,40}$ ]] || [[ "$reserved" == *" $name "* ]]; then
  echo "on-server.sh: bad checkout name '$name': want ^[a-z0-9][a-z0-9-]{1,40}$ and not one of$reserved" >&2
  exit 2
fi
sha="$(git rev-parse HEAD)"
[ -z "$(git status --porcelain --untracked-files=no)" ] || echo "on-server.sh: uncommitted changes are not sent; running $sha" >&2

base="$(ssh AI "git -C ~/zend-build/zend fetch -q origin 2>/dev/null; git -C ~/zend-build/zend rev-parse origin/main")"
bundle="$(mktemp)"
trap 'rm -f "$bundle"; cleanup' EXIT
if git merge-base --is-ancestor "$sha" "$base" 2>/dev/null; then
  : > "$bundle"   # the server has it already
else
  git cat-file -e "$base" 2>/dev/null || git fetch -q origin
  git bundle create -q "$bundle" HEAD "^$base"
fi
upload_remote
ssh AI "mkdir -p ~/zend-build/runs && cat > ~/zend-build/runs/$runid.bundle" < "$bundle"
cmd64="$(printf '%s\0' "$@" | base64 -w0)"
rc=0
ssh AI bash "~/zend-build/runs/remote-$runid.sh" run default "$(printf '%q' "$name")" "$sha" "$runid" "$host" "$bg" "$cmd64" || rc=$?
exit "$rc"
