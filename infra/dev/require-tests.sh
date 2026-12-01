#!/usr/bin/env bash
# Exit 0 only when the named tests ran and passed, each exactly once. Runs in the
# build container, like the other check scripts (infra/dev/README.md):
#
#   CHECKOUT=<name> infra/dev/on-server.sh infra/dev/require-tests.sh ui "<filter>" "<exact test name>"...
#   CHECKOUT=<name> infra/dev/on-server.sh infra/dev/require-tests.sh nextest <package> <fn>...
#   CHECKOUT=<name> infra/dev/on-server.sh infra/dev/require-tests.sh self-test
#
# ui       zgx test ui "<filter>" in apps/zgx. Passes when zgx exited 0, its summary
#          line is there, no line is FAIL, and each name has exactly one ok line.
# nextest  finds the workspace that lists <package> (the root Cargo.toml or
#          apps/zgx/Cargo.toml; neither or both fails, naming the package), lists the
#          package's tests there and runs them. Passes when each <fn> names exactly one
#          test (its last path segment) and every one of them passed.
# self-test  the refusals above against canned output, and the package lookup for
#          zend-mcp (root), zend-zgx (apps/zgx) and an unknown package.
#
# Prints the HEAD it ran. Stable toolchain, as CI (common.sh). Reads no environment variable.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=common.sh
. "$here/common.sh"
if [ "${1:-}" = self-test ] && [ $# -eq 1 ]; then exec python3 "$here/runner.py" self-test require; fi
exec python3 "$here/runner.py" require "$@"
