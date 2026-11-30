#!/usr/bin/env bash
# Run a command at this checkout's committed HEAD on the build server (ssh AI),
# in the build container (infra/dev/run.sh), so a laptop builds nothing.
#
#   infra/dev/on-server.sh cargo nextest run -p zend-voice
#   infra/dev/on-server.sh sh -c 'cd apps/zgx && cargo nextest run -p zend-zgx --test it dictation'
#   infra/dev/on-server.sh --host <cmd>    on the server host, not in the container
#                                          (a live check that needs the server's own login)
#
# Only committed work travels: a git bundle of HEAD on top of what the server
# already has (origin/main), checked out detached in ~/zend-build/<name>.
# <name> is $CHECKOUT, else this folder's name; keep it fixed (zen check runs
# from a temporary checkout) so the target volume and its cache are reused.
# Uncommitted changes are ignored, and said so.
set -euo pipefail
host=0
if [ "${1:-}" = --host ]; then host=1; shift; fi
[ $# -gt 0 ] || { echo "usage: $0 [--host] <command...>" >&2; exit 2; }
root="$(git rev-parse --show-toplevel)"
name="${CHECKOUT:-$(basename "$root")}"
case "$name" in *[!a-zA-Z0-9_.-]*|'') echo "on-server.sh: bad checkout name '$name'" >&2; exit 2;; esac
sha="$(git rev-parse HEAD)"
[ -z "$(git status --porcelain --untracked-files=no)" ] || echo "on-server.sh: uncommitted changes are not sent; running $sha" >&2

base="$(ssh AI "git -C ~/zend-build/zend fetch -q origin 2>/dev/null; git -C ~/zend-build/zend rev-parse origin/main")"
bundle="$(mktemp)"; trap 'rm -f "$bundle"' EXIT
if git merge-base --is-ancestor "$sha" "$base" 2>/dev/null; then
  : > "$bundle"   # the server has it already
else
  git cat-file -e "$base" 2>/dev/null || git fetch -q origin
  git bundle create -q "$bundle" HEAD "^$base"
fi
ssh AI "mkdir -p ~/zend-build/.bundles && cat > ~/zend-build/.bundles/$name.bundle" < "$bundle"
ssh AI "set -e
d=~/zend-build/$name
[ -d \$d/.git ] || git clone -q ~/zend-build/zend \$d
cd \$d
git fetch -q ~/zend-build/zend 'refs/remotes/origin/*:refs/remotes/origin/*'
[ -s ~/zend-build/.bundles/$name.bundle ] && git fetch -q ~/zend-build/.bundles/$name.bundle HEAD
git checkout -q --detach --force $sha
git clean -fdq -e target"
quoted="$(printf '%q ' "$@")"
if [ "$host" = 1 ]; then
  exec ssh AI "cd ~/zend-build/$name && $quoted"
else
  exec ssh AI "cd ~/zend-build/$name && infra/dev/run.sh $quoted"
fi
