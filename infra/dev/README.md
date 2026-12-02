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

## UI changes: pictures from a stand-in

A UI change reaches the owner only with its pictures. [scripts/e2e/run.sh](../../scripts/e2e/run.sh) builds in this
container. On the server's host, which has Xvfb, Mesa's software Vulkan and node 22+, it runs a stand-in Zend
([test-instance.md](../../docs/reference/test-instance.md)) that is drawn but never shown. It drives a flow
through `zgx inspect` and saves one picture per step, with its assertions, under `target/e2e/<flow>/`:

```sh
CHECKOUT=<name> infra/dev/on-server.sh --host scripts/e2e/run.sh new-chat improve-prompt
```

Look at each picture before you hand the change over. How to add a flow: [scripts/e2e/README.md](../../scripts/e2e/README.md).

## Check runner: tests that must have run

For zen checks and anyone who wants a yes or no. Four scripts, all run **on the build server, at the
committed HEAD**, through [on-server.sh](on-server.sh); the laptop builds and tests nothing.

```sh
CHECKOUT=<name> infra/dev/on-server.sh infra/dev/require-tests.sh ui "<filter>" "<exact test name>"...
CHECKOUT=<name> infra/dev/on-server.sh infra/dev/require-tests.sh nextest <package> <fn>...
CHECKOUT=<name> infra/dev/on-server.sh infra/dev/suite.sh <ui|zgx|workspace|doc> --baseline <repo-relative file>
CHECKOUT=<name> infra/dev/on-server.sh infra/dev/require-tests.sh self-test
CHECKOUT=<name> infra/dev/on-server.sh infra/dev/suite.sh self-test
infra/dev/on-server.sh --self-test          # the server half: names, symlinks, marker, lock, exit status
```

- **Where it runs.** on-server.sh sends HEAD as a git bundle (on top of the server's origin/main), uploads
  [on-server-remote.sh](on-server-remote.sh) and runs it with bash on the server (no exec, so its cleanup runs:
  the bundle is per run and removed). The checkout is `~/zend-build/checkouts/<name>`, a folder the runner owns and
  nothing else: the shared clone ~/zend-build/zend is only read. `<name>` is $CHECKOUT (unset: this folder's name),
  must match `^[a-z0-9][a-z0-9-]{1,40}$` and is none of zend, checkouts, status, logs, runs, main, master, head,
  origin. Before any reset or clean the folder must be a plain folder (no symlink, no symlinked .git) with the marker
  `.git/zend-runner-checkout` holding its own name, which only the runner writes when it clones. Anything else is refused,
  exit 2, and nothing is touched. Keep $CHECKOUT fixed per plan (zen check runs from a temporary checkout): the target volume and its cache are reused.
- **One run per checkout.** A lock held for the whole run (a background run holds it until it ends); a second run exits 75.
- **Exit status.** The command's own. The server also writes `~/zend-build/status/<name>` (state=starting|running|done|killed,
  exit=, sha=, run=, log=) at each change. Only the stable toolchain, as CI: [common.sh](common.sh) sets
  `RUSTUP_TOOLCHAIN=stable`, drops nightly RUSTFLAGS, colour is off, and artifacts go to `/opt/target/stable` (root) and
  `/opt/target/stable-zgx` (apps/zgx) of the checkout's target volume. Scripts read no environment variable of the caller.
- [zgx.sh](zgx.sh) installs the zgx CLI once per target volume into `/opt/target/zgx-cli/<rev>` (the full 40-digit
  sandyhq/zengx commit pinned in apps/zgx/Cargo.lock, as zgx-tests.yml does; a failed install leaves no half-built folder) and runs it:
  `infra/dev/on-server.sh sh -c 'cd apps/zgx && ../../infra/dev/zgx.sh test ui "Activity"'`.

**require-tests.sh ui** runs `zgx test ui <filter>` in apps/zgx and exits 0 only when zgx exited 0, its summary line is there and
agrees with the test lines, no line is FAIL, and each name has **exactly one** ok line with exactly that name.

**require-tests.sh nextest** finds the Cargo workspace that lists the package (root: zend-mcp; apps/zgx: zend-zgx; none or both fails),
lists its tests and runs them. nextest 0.9.146 (pinned in install-nextest.sh, checked) runs with
`NEXTEST_EXPERIMENTAL_LIBTEST_JSON=1 --message-format libtest-json-plus`: the final result of each test (a retried test counts its last
attempt, a flaky, leaky or time-limit pass is a pass) is read from those events and must agree with the human Summary line and the exit code;
a second final result of one test, an unknown clause, or a missing result is a failure. Exit 0 only when each `<fn>` names exactly one test
(its last path segment; none, two or an #[ignore]d one fails) and each passed.

**suite.sh** runs a whole suite: `ui` (every test file on its own, 4 at a time, from a real copy of ui/ without the other test files, so a
passing test has its file too; the identity is **(file, name)**), `zgx` (nextest -p zend-zgx in apps/zgx), `workspace` (nextest --workspace),
`doc` (cargo test --doc --workspace, checked per harness: each Doc-tests block says how many it runs, lists them and closes with a result
line that agrees; a harness that never finished fails by name; a root with no runnable doctest at all is a completed run with zero tests).
Exit 0 only when the run completed, every baseline test ran again and every failure is one the baseline holds. Cost: the full ui suite
(1514 tests, 184 files) took 678 s in one serial zgx run; see the measurement at the end of this file.

**Baseline file** (`infra/dev/baselines/<suite>.txt` is the home), strict: header `# check baseline v1`, exactly one `# suite <ui|zgx|workspace|doc>`,
exactly one `# total run N passed P failed F` that the rows add up to, `# head` and `# rows` comments, then one tab separated row per test:
`ok` or `FAIL`, the file (ui) or the binary id (nextest, doc), the test name. No rows is valid only for a doc baseline. Measure one with
`suite.sh <suite> --record`: it prints the run between BASELINE-BEGIN and BASELINE-END (only for a completed run). `--baseline <path>` reads
the file as committed at HEAD (`git show HEAD:<path>`), the path relative to the repository, inside it. So commit the baseline first.
[baselines/doc.txt](baselines/doc.txt) is the root doc suite: it has no runnable doctests (0 tests).

**Long runs** go in the background; the status file is the answer, not a fragment of the log:

```sh
CHECKOUT=<name> infra/dev/on-server.sh --bg infra/dev/suite.sh workspace --record
ssh AI 'cat ~/zend-build/status/<name>'     # state=done and exit=0 (at sha=<the HEAD you meant>) is a pass
ssh AI tail -n 5 ~/zend-build/logs/<name>.log
```

state=running with no process left means it was killed (state=killed when the worker saw the signal).

**Self-tests** feed the parsers **real captured output** in [fixtures/](fixtures/) (nextest, doctest and zgx runs of throwaway scratch
crates and Luau apps with generic names, captured on the build server; `*.out` stdout, `*.err` stderr, `*.rc` exit code) and must refuse
a missing, duplicated or failing test, a zero match, a crash with no summary, a prefix or substring lookalike, a new failure or a vanished
test against a baseline, a loose or inconsistent baseline, and a package in no workspace (real cargo metadata). The server half's self-test
refuses hostile names, symlinked folders and folders without the marker, and checks the lock, the status file and the bundle cleanup.
The logic is [runner.py](runner.py).
