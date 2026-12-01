# Build and test container

A machine with everything this repository needs to build and test: CI's
system packages (plus iproute2, passt and bubblewrap for the zend-harness sandbox tests), stable and nightly Rust, cargo-nextest (pinned) and
[kache](https://github.com/kunobi-ninja/kache)
(see [testing.md](../../docs/reference/testing.md); blaze is left out, it fails here). Used on the build server so a
laptop builds nothing.

```sh
infra/dev/run.sh cargo nextest run -p zend-harness          # nightly, kache
NIGHTLY=0 infra/dev/run.sh cargo check -p zend-engine       # stable, as CI
```

- `infra/dev/stage.sh` builds an installable Zend into `target/zend-next`
  ([build-and-deploy.md](../../docs/reference/build-and-deploy.md)).
- Each checkout has its own target volume, `zend-dev-target-<folder>` (`TARGET=` to choose).
- Caches are Docker volumes (`zend-dev-registry`, `zend-dev-git`, `zend-dev-kache` and the target volumes). `docker volume rm` them to start cold.
- Artifacts are in the target volume, not in `target/`. Copy a binary out with
  `infra/dev/run.sh cp /opt/target/release/zend-engine /src/target/`.
- Defaults: nightly with the parallel frontend (`--jobs-frontend=8`), kache on with
  `KACHE_PRESERVE_INCREMENTAL=1` (no full rebuild on the first edit). `NIGHTLY=0`, `KACHE=0`,
  `KACHE_PRESERVE_INCREMENTAL=0` turn them off. Numbers: testing.md.
- Nightly is for the dev loop, not for releases (`stage.sh` builds stable): `rust-toolchain.toml`
  stays on stable.

## Check runner: tests that must have run

For zen checks and anyone who wants a yes or no. Four scripts, all run **on the build server, at the
committed HEAD**, through [on-server.sh](on-server.sh); the laptop builds and tests nothing.

```sh
CHECKOUT=<name> infra/dev/on-server.sh infra/dev/require-tests.sh ui "<filter>" "<exact test name>"...
CHECKOUT=<name> infra/dev/on-server.sh infra/dev/require-tests.sh nextest <package> <fn>...
CHECKOUT=<name> infra/dev/on-server.sh infra/dev/suite.sh <ui|zgx|workspace|doc> --baseline <file>
CHECKOUT=<name> infra/dev/on-server.sh infra/dev/require-tests.sh self-test
CHECKOUT=<name> infra/dev/on-server.sh infra/dev/suite.sh self-test
```

- `CHECKOUT` is the server checkout's folder under `~/zend-build/` (unset: this folder's name). on-server.sh is
  the only reader of it; the scripts read no environment variable. Only committed work travels: commit first.
  Every run prints the HEAD it ran.
- **Stable toolchain, as CI.** on-server.sh starts the container with run.sh's defaults (nightly) and can't pass
  `NIGHTLY=0` through, so [common.sh](common.sh) sets `RUSTUP_TOOLCHAIN=stable`, drops the nightly `RUSTFLAGS`
  and keeps its artifacts in `/opt/target/stable` (root workspace) and `/opt/target/stable-zgx` (apps/zgx) of the
  checkout's target volume, apart from the nightly ones.
- [zgx.sh](zgx.sh) installs the zgx CLI once per target volume into `/opt/target/zgx-cli/<rev>` (the
  sandyhq/zengx commit pinned in `apps/zgx/Cargo.lock`, as zgx-tests.yml does) and runs it:
  `infra/dev/on-server.sh sh -c 'cd apps/zgx && ../../infra/dev/zgx.sh test ui "Activity"'`.
  The first run builds it (minutes), in the background.

**require-tests.sh ui** runs `zgx test ui <filter>` in apps/zgx and exits 0 only when zgx exited 0, its summary
line is there and agrees with the test lines, no line is `FAIL`, and each name has **exactly one** `ok` line with exactly
that name (a longer or shorter name doesn't count). A missing or duplicated name, a failing test, a filter that matches
nothing and a crash without summary all exit 1.

**require-tests.sh nextest** finds the Cargo workspace that lists the package (`cargo metadata --no-deps` on the root
`Cargo.toml` and on `apps/zgx/Cargo.toml`: `zend-mcp` is at the root, `zend-zgx` in apps/zgx; neither or both fails, naming
the package), lists the package's tests there and runs them. Exit 0 only when each `<fn>` names exactly one test (its last
path segment; none, two or an `#[ignore]`d one fails) and every one passed. A cold apps/zgx build is long: run it in the background.

**suite.sh** runs a whole suite: `ui` (zgx test ui), `zgx` (nextest -p zend-zgx in apps/zgx), `workspace` (nextest
--workspace at the root), `doc` (cargo test --doc --workspace; nextest skips doctests). Exit 0 only when the run
completed (summary with totals present, matching the test lines and the exit code), every test in the baseline ran again,
and every failure is one the baseline holds, by file (ui) or binary (nextest, doc) and name; a new failure or a
vanished test exits 1.

*Baseline file* (one per suite): `#` comment lines (one is `# total <run> passed <n> failed <n>`, required), then one tab separated
line per test: `ok` or `FAIL`, the file (ui; `-` for a passing test, zgx prints none) or the binary id (nextest, doc crate),
the test name. Measure one with `suite.sh <suite> --record`: it prints the run between `BASELINE-BEGIN <suite>` and
`BASELINE-END` lines (only for a completed run). The path after `--baseline` is relative to the checkout, so the file has to be committed.

**Long runs** (suites, a cold build) go to a log file on the server and get polled; a foreground ssh call gets aborted:

```sh
CHECKOUT=<name> infra/dev/on-server.sh --host sh -c 'nohup infra/dev/run.sh infra/dev/suite.sh workspace --record > ~/zend-build/<name>-ws.log 2>&1 &'
ssh AI tail -n 5 ~/zend-build/<name>-ws.log      # poll; "suite workspace: PASS|FAIL" is the last line
```

Don't start another on-server.sh run for the same `CHECKOUT` while one is running: it checks out another HEAD under it.

**Self-tests** (`require-tests.sh self-test`, `suite.sh self-test`) feed the parsers canned output and must refuse a missing,
duplicated or failing required test, a zero match, a crash with no summary, a prefix or substring lookalike, a new
failure or a vanished test against a baseline, and a package in no workspace; the package lookup runs real cargo
metadata for zend-mcp, zend-zgx and an unknown package. They take seconds. The logic is [runner.py](runner.py).
