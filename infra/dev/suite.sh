#!/usr/bin/env bash
# Run a whole test suite and exit 0 only when it completed and nothing got worse than
# a baseline. Runs in the build container, like the other check scripts (infra/dev/README.md):
#
#   CHECKOUT=<name> infra/dev/on-server.sh infra/dev/suite.sh <ui|zgx|workspace|doc> --baseline <file>
#   CHECKOUT=<name> infra/dev/on-server.sh infra/dev/suite.sh <ui|zgx|workspace|doc> --record
#   CHECKOUT=<name> infra/dev/on-server.sh infra/dev/suite.sh self-test
#
# ui         zgx test ui, in apps/zgx
# zgx        cargo nextest run -p zend-zgx, in apps/zgx
# workspace  cargo nextest run --workspace, at the root
# doc        cargo test --doc --workspace, at the root (nextest skips doctests)
#
# Passes when the run completed (its summary line with totals is there and agrees with the
# test lines and the exit code), every test in the baseline ran again, and every failure is
# one the baseline holds, by file (ui) or binary (nextest, doc) and name. --record prints the
# run as a baseline file between BASELINE-BEGIN and BASELINE-END lines (format: README.md).
# A baseline path is relative to the checkout, so the baseline must be committed.
# Prints the HEAD it ran. Stable toolchain, as CI (common.sh). Reads no environment variable.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=common.sh
. "$here/common.sh"
if [ "${1:-}" = self-test ] && [ $# -eq 1 ]; then exec python3 "$here/runner.py" self-test suite; fi
exec python3 "$here/runner.py" suite "$@"
