# Sourced by the check runner scripts (zgx.sh, require-tests.sh, suite.sh); runs
# inside the build container (infra/dev/run.sh, reached through on-server.sh).
#
# The checks run on the stable toolchain, as CI builds, whatever run.sh was told:
# on-server.sh starts the container with run.sh's defaults (nightly, with
# -Zunstable-options in RUSTFLAGS), and the environment can't be passed through
# it. So the scripts set the toolchain themselves and keep their artifacts in
# directories of their own under /opt/target, apart from the nightly ones.
# Nothing here reads an environment variable of the caller.
[ -d /opt/target ] || { echo "${0##*/}: run this in the build container: infra/dev/on-server.sh $0 ..." >&2; exit 2; }
export RUSTUP_TOOLCHAIN=stable
unset RUSTFLAGS CARGO_ENCODED_RUSTFLAGS
export CARGO_TERM_COLOR=never NO_COLOR=1
# The zgx CLI without Luau's asserts, as zgx-tests.yml builds it.
export LUAU_CXXFLAGS=-DNDEBUG
