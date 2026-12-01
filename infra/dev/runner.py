#!/usr/bin/env python3
"""The check runner behind require-tests.sh and suite.sh (infra/dev/README.md).

Runs in the build container. Each check runs a command, reads its whole output
and exits 0 only when the output proves what was asked: a run that crashed, ran
nothing, ran a lookalike or ran a name twice is a failure, never a pass.

  runner.py require ui <filter> <name>...        zgx test ui <filter>, each name one ok line
  runner.py require nextest <package> <fn>...    each fn one test of the package, all passed
  runner.py suite <ui|zgx|workspace|doc> [--baseline FILE] [--record]
  runner.py self-test require | suite [--offline]

The parsers are plain functions over text. The self-tests feed them output that
real runs wrote (infra/dev/fixtures/, captured on the build server from a scratch
crate and a scratch zgx app); only the package lookup runs cargo (--offline skips it).
"""
import collections
import concurrent.futures
import json
import os
import posixpath
import queue
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
FIXTURES = os.path.join(HERE, "fixtures")
ZGX_SH = os.path.join(HERE, "zgx.sh")
UI_REL = "apps/zgx/ui"
UI_DIR = os.path.join(ROOT, UI_REL)
WORKSPACES = [ROOT, os.path.join(ROOT, "apps", "zgx")]  # each holds a Cargo.toml
# Stable artifacts live beside the nightly ones in the target volume, apart per workspace.
TARGET_DIRS = {WORKSPACES[0]: "/opt/target/stable", WORKSPACES[1]: "/opt/target/stable-zgx"}
UI_WORKERS = 4
UI_FILE_TIMEOUT = 900  # seconds for one test file


# ----------------------------------------------------------------- running

def run_command(cmd, cwd, env=None, merge=True, echo_out=True, timeout=None):
    """Run cmd, echo its output as it comes, return (exit code, stdout, stderr).
    merge: stderr goes into stdout (and err is ""). echo_out=False keeps stdout
    (a JSON event stream) to itself and shows only stderr. A run over timeout
    seconds is killed and returns exit code -9."""
    proc = subprocess.Popen(cmd, cwd=cwd, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT if merge else subprocess.PIPE)
    timed_out = []
    timer = None
    if timeout:
        def kill():
            timed_out.append(True)
            proc.kill()
        timer = threading.Timer(timeout, kill)
        timer.start()
    chunks = {"out": [], "err": []}

    def pump(stream, key, sink):
        for raw in iter(stream.readline, b""):
            line = raw.decode("utf-8", "replace")
            if sink is not None:
                sink.write(line)
                sink.flush()
            chunks[key].append(line)

    threads = [threading.Thread(target=pump, args=(proc.stdout, "out", sys.stdout if echo_out else None))]
    if not merge:
        threads.append(threading.Thread(target=pump, args=(proc.stderr, "err", sys.stderr)))
    for t in threads:
        t.start()
    rc = proc.wait()
    for t in threads:
        t.join()
    if timer:
        timer.cancel()
    if timed_out:
        rc = -9
    return rc, "".join(chunks["out"]), "".join(chunks["err"])


def cargo_env(workspace):
    env = dict(os.environ)
    env["CARGO_TARGET_DIR"] = TARGET_DIRS.get(workspace, "/opt/target/stable")
    return env


def head_sha():
    out = subprocess.run(["git", "-C", ROOT, "rev-parse", "HEAD"], capture_output=True, text=True)
    return out.stdout.strip() if out.returncode == 0 else "unknown"


# ---------------------------------------------------------------- zgx test ui

UI_OK = re.compile(r"^ok   (.+) \((\d+) ms\)$")
UI_FAIL = re.compile(r"^FAIL (.+) \(([^()]*)\)$")
UI_SUMMARY = re.compile(r"^(\d+) passed, (\d+) failed$")


def parse_ui(text):
    """-> dict(oks=[name], fails=[(file, name)], summary=(passed, failed) or None)
    zgx prints a file only for a failure: a passing test is told by its name alone."""
    oks, fails, summary = [], [], None
    for line in text.splitlines():
        if m := UI_OK.match(line):
            oks.append(m.group(1))
        elif line == "FAIL" or line.startswith("FAIL "):
            if m := UI_FAIL.match(line):
                fails.append((m.group(2), m.group(1)))
            else:
                fails.append(("?", line[5:]))
        elif m := UI_SUMMARY.match(line):
            summary = (int(m.group(1)), int(m.group(2)))
    return dict(oks=oks, fails=fails, summary=summary)


def ui_problems(parsed, rc):
    """What makes this zgx test run not a completed one (shared by require and suite)."""
    p = []
    s = parsed["summary"]
    if s is None:
        p.append(f"zgx exited {rc} and printed no summary line (a crash, or the run never finished)")
        return p
    if s[0] != len(parsed["oks"]) or s[1] != len(parsed["fails"]):
        p.append(f"the summary says {s[0]} passed, {s[1]} failed, but the output has "
                 f"{len(parsed['oks'])} ok and {len(parsed['fails'])} FAIL lines")
    if (rc == 0) != (s[1] == 0):
        p.append(f"zgx exited {rc} with {s[1]} failed")
    return p


def require_ui(text, rc, filt, names):
    if not names:
        return ["no test names given"]
    parsed = parse_ui(text)
    problems = ui_problems(parsed, rc)
    if rc != 0 and not any("exited" in x for x in problems):
        problems.append(f"zgx exited {rc}")
    if parsed["summary"] is not None and parsed["summary"][0] + parsed["summary"][1] == 0:
        problems.append(f"zero tests matched the filter {filt!r}")
    for file, name in parsed["fails"]:
        problems.append(f"FAIL {name} ({file})")
    counts = collections.Counter(parsed["oks"])
    for name in names:
        n = counts[name]
        if n == 0:
            problems.append(f"not run (no ok line with exactly this name): {name}")
        elif n > 1:
            problems.append(f"ran {n} times (want exactly one ok line): {name}")
    return problems


def zgx_path():
    """The zgx CLI (installed once per target volume by zgx.sh); its build chatter is not test output."""
    out = subprocess.run([ZGX_SH, "--install-only"], cwd=ROOT, stdout=subprocess.PIPE, text=True, check=True)
    return out.stdout.strip().splitlines()[-1]


def run_ui_filter(filt):
    return run_command([zgx_path(), "test", "ui", filt], os.path.join(ROOT, "apps", "zgx"))[:2]


def ui_files():
    """Repo-relative paths of the test files under apps/zgx/ui, sorted."""
    found = []
    for dirpath, _, names in os.walk(UI_DIR):
        for n in names:
            if n.endswith(".test.luau"):
                found.append(os.path.relpath(os.path.join(dirpath, n), ROOT).replace(os.sep, "/"))
    return sorted(found)


def ui_file_entries(relfile, rc, text, worker_root):
    """One test file's run -> (entries [(result, file, name)], problems). The file is known
    because the run held this file alone: zgx names it only for a failure, and that must agree."""
    parsed = parse_ui(text)
    problems = [f"{relfile}: {x}" for x in ui_problems(parsed, rc)]
    entries = [("ok", relfile, n) for n in parsed["oks"]]
    prefix = worker_root.rstrip("/") + "/"
    for file, name in parsed["fails"]:
        shown = file[len(prefix):] if file.startswith(prefix) else file
        if relfile != UI_REL + "/" + shown:
            problems.append(f"{relfile}: a FAIL line names another file ({file}): {name}")
        entries.append(("FAIL", relfile, name))
    return entries, problems


def ui_suite_collect(file_runs):
    """file_runs: [(relfile, rc, text, worker_root)] -> (entries, totals, problems)"""
    entries, problems = [], []
    for relfile, rc, text, root in file_runs:
        e, p = ui_file_entries(relfile, rc, text, root)
        entries += e
        problems += p
    if not file_runs:
        problems.append("no test files found under " + UI_REL)
    elif not entries and not problems:
        problems.append("no tests ran")
    return entries, totals_of(entries), problems


def run_ui_suite():
    """Every test file alone, in worker folders of its own: a real copy of apps/zgx/ui without
    its test files (zgx refuses a symlinked tree), one test file copied in per run. Four at a
    time; each zgx run is its own process, as zgx keeps the files of a test side by side safe."""
    zgx = zgx_path()
    files = ui_files()
    tmp = tempfile.mkdtemp(prefix="zgx-ui-")
    try:
        free = queue.Queue()
        for i in range(UI_WORKERS):
            d = os.path.join(tmp, f"w{i}")
            shutil.copytree(UI_DIR, d, symlinks=True, ignore=lambda _dir, names: [n for n in names if n.endswith(".test.luau")])
            free.put(d)

        def one(rel):
            d = free.get()
            try:
                dest = os.path.join(d, os.path.relpath(os.path.join(ROOT, rel), UI_DIR))
                shutil.copy2(os.path.join(ROOT, rel), dest)
                try:
                    rc, text, _ = run_command([zgx, "test", d], d, echo_out=False, timeout=UI_FILE_TIMEOUT)
                finally:
                    os.remove(dest)
                if rc == -9:
                    text += "\n(runner: killed after %d s)\n" % UI_FILE_TIMEOUT
                return rel, rc, text, d
            finally:
                free.put(d)

        runs = []
        with concurrent.futures.ThreadPoolExecutor(max_workers=UI_WORKERS) as pool:
            for n, result in enumerate(pool.map(one, files), 1):
                runs.append(result)
                rel, rc, text, _ = result
                if rc != 0:
                    print(f"[{n}/{len(files)}] {rel}: exit {rc}\n{text}", flush=True)
                elif n % 20 == 0 or n == len(files):
                    print(f"[{n}/{len(files)}] files run", flush=True)
        return ui_suite_collect(runs)
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


# -------------------------------------------------------------------- nextest

SUMMARY_LINE = re.compile(r"^\s*Summary \[\s*[\d.]+s\]\s+(\d+) tests? run: (.*)$", re.M)
SUMMARY_CLAUSE = re.compile(r"^(\d+) (passed|failed|timed out|exec failed|skipped)$")


def parse_nextest_json(text):
    """The final result of each test from nextest's libtest-json-plus events.
    -> dict(results={(binary, test): 'ok' | 'FAIL'}, started=set, ignored=set, problems=[...])
    A 'started' event without a result is no problem here: nextest emits one for a #[ignore]d test
    too. A test that died mid-run is caught by the Summary line, which counts it, and by its absence.
    Only a test's last attempt is a result: its name carries '#<attempt>' after a retry, which goes.
    A time-limit failure is a 'failed' event with a reason. A second final result of one test is a problem."""
    results, started, ignored, problems = {}, set(), set(), []

    def key_of(name):
        binary, _, test = re.sub(r"#\d+$", "", name).partition("$")
        return binary, test

    for line in text.splitlines():
        s = line.strip()
        if not s:
            continue
        try:
            ev = json.loads(s)
        except ValueError:
            problems.append(f"stdout is not nextest JSON: {s[:80]!r}")
            continue
        if not isinstance(ev, dict) or ev.get("type") != "test":
            continue
        event, name = ev.get("event"), ev.get("name")
        if not isinstance(name, str):
            problems.append(f"a test event without a name: {s[:80]!r}")
            continue
        key = key_of(name)
        if event == "started":
            started.add(key)
        elif event == "ignored":
            ignored.add(key)
        elif event in ("ok", "failed"):
            if key in results:
                problems.append(f"a second final result for {key[0]} {key[1]}")
            results[key] = "ok" if event == "ok" else "FAIL"
        else:
            problems.append(f"an event this runner does not know ({event!r}) for {key[0]} {key[1]}")
    return dict(results=results, started=started, ignored=ignored, problems=problems)


def parse_nextest_summary(err):
    """The human Summary line (stderr) -> ((run, passed, failed), problems) or (None, problems).
    failed counts failed, timed out and exec failed; skipped is not run. An unknown clause is a problem."""
    lines = SUMMARY_LINE.findall(err)
    if len(lines) != 1:
        return None, [f"want exactly one nextest Summary line, found {len(lines)} (a build failure, a crash, or no run)"]
    run, rest = int(lines[0][0]), re.sub(r"\([^)]*\)", "", lines[0][1])
    counts, problems = collections.Counter(), []
    for clause in (c.strip() for c in rest.split(",")):
        m = SUMMARY_CLAUSE.match(clause)
        if m:
            counts[m.group(2)] += int(m.group(1))
        else:
            problems.append(f"a Summary clause this runner does not know: {clause!r}")
    failed = counts["failed"] + counts["timed out"] + counts["exec failed"]
    return (run, counts["passed"], failed), problems


def nextest_check(out, err, rc):
    """-> (results, problems) for one completed nextest run: events, Summary and exit code must agree."""
    j = parse_nextest_json(out)
    problems = list(j["problems"])
    s, sp = parse_nextest_summary(err)
    problems += sp
    results = j["results"]
    n_ok = sum(1 for v in results.values() if v == "ok")
    n_fail = len(results) - n_ok
    if s is not None and s != (len(results), n_ok, n_fail):
        problems.append(f"the Summary says {s[0]} run, {s[1]} passed, {s[2]} failed, but the JSON events have "
                        f"{len(results)} final results, {n_ok} ok, {n_fail} failed")
    if (rc == 0) != (n_fail == 0 and s is not None and s[0] > 0):
        problems.append(f"nextest exited {rc} with {n_fail} failed of {len(results)} results")
    return results, problems


def nextest_pin(install_script_text):
    m = re.search(r"^VERSION=(\S+)$", install_script_text, re.M)
    return m.group(1) if m else None


def nextest_version_problems(version_text, pin):
    m = re.match(r"cargo-nextest (\d+\.\d+\.\d+)", version_text.strip())
    if not m or not pin:
        return [f"cannot read the nextest version ({version_text.strip()[:60]!r}) or its pin (scripts/ci/install-nextest.sh)"]
    if m.group(1) != pin:
        return [f"nextest is {m.group(1)}, but this runner reads the output of the pinned {pin} (scripts/ci/install-nextest.sh)"]
    return []


def check_nextest_pin():
    with open(os.path.join(ROOT, "scripts", "ci", "install-nextest.sh")) as f:
        pin = nextest_pin(f.read())
    out = subprocess.run(["cargo", "nextest", "--version"], capture_output=True, text=True)
    return nextest_version_problems(out.stdout, pin)


def cargo_metadata_packages(workspace):
    """Names of the packages in the Cargo workspace at this folder (its members)."""
    out = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version", "1", "--manifest-path",
         os.path.join(workspace, "Cargo.toml")],
        capture_output=True, text=True)
    if out.returncode != 0:
        raise RuntimeError(f"cargo metadata failed in {workspace}: {out.stderr.strip()[-300:]}")
    return [pkg["name"] for pkg in json.loads(out.stdout)["packages"]]


def find_workspace(package, packages_of=cargo_metadata_packages, workspaces=None):
    """-> (workspace folder, None) or (None, why it can't be found)."""
    workspaces = workspaces or WORKSPACES
    where = [w for w in workspaces if package in packages_of(w)]
    shown = ", ".join(os.path.relpath(os.path.join(w, "Cargo.toml"), ROOT) for w in workspaces)
    if not where:
        return None, f"package {package!r} is in no Cargo workspace (looked at {shown})"
    if len(where) > 1:
        return None, f"package {package!r} is in both Cargo workspaces ({shown}): can't tell which to run"
    return where[0], None


def parse_nextest_list(text):
    """-> [(binary_id, json binary, test name, ignored)] from cargo nextest list --message-format json.
    binary_id is what -E binary_id() takes; the run's events name the binary '<package>::<binary>'."""
    start = text.find('{"rust-build-meta"')
    if start < 0:
        raise ValueError("no JSON test list in the output")
    data = json.JSONDecoder().raw_decode(text[start:])[0]
    return [(bid, f"{suite['package-name']}::{suite['binary-name']}", name, bool(case.get("ignored")))
            for bid, suite in data["rust-suites"].items()
            for name, case in suite["testcases"].items()]


def resolve_fns(fns, tests):
    """Each fn must name exactly one test, by its last path segment.
    -> ([(binary_id, json binary, test name)], [problem])"""
    chosen, problems, seen = [], [], set()
    for fn in fns:
        if fn in seen:
            problems.append(f"{fn} is named twice")
            continue
        seen.add(fn)
        hits = [t for t in tests if t[2].rsplit("::", 1)[-1] == fn]
        if not hits:
            problems.append(f"no test named {fn} in the package (a test's last path segment must equal it)")
        elif len(hits) > 1:
            problems.append(f"{fn} names {len(hits)} tests, want exactly one: " + ", ".join(f"{t[0]} {t[2]}" for t in hits))
        elif hits[0][3]:
            problems.append(f"{fn} is #[ignore]d ({hits[0][0]} {hits[0][2]}): it would not run")
        else:
            chosen.append(hits[0][:3])
    return chosen, problems


def require_nextest_results(out, err, rc, chosen):
    results, problems = nextest_check(out, err, rc)
    want = {(jb, name) for _, jb, name in chosen}
    for key in sorted(want):
        got = results.get(key)
        if got is None:
            problems.append(f"did not run: {key[0]} {key[1]}")
        elif got != "ok":
            problems.append(f"did not pass: {key[0]} {key[1]}")
    if len(results) != len(want):
        problems.append(f"{len(results)} tests ran, expected {len(want)}")
    return problems


NEXTEST_ENV = {"NEXTEST_EXPERIMENTAL_LIBTEST_JSON": "1"}
RUN_FLAGS = ["--no-fail-fast", "--color", "never", "--status-level", "fail", "--final-status-level", "none",
             "--message-format", "libtest-json-plus"]


def run_nextest(workspace, args):
    env = cargo_env(workspace)
    env.update(NEXTEST_ENV)
    return run_command(["cargo", "nextest", "run", "--locked", *args, *RUN_FLAGS], workspace, env, merge=False, echo_out=False)


def run_nextest_list(package, workspace):
    proc = subprocess.run(
        ["cargo", "nextest", "list", "--locked", "-p", package, "--message-format", "json"],
        cwd=workspace, env=cargo_env(workspace), stdout=subprocess.PIPE, text=True)
    if proc.returncode != 0:
        raise RuntimeError(f"cargo nextest list -p {package} exited {proc.returncode}")
    return parse_nextest_list(proc.stdout)


# ------------------------------------------------------------------- doctests

LIBTEST_RESULT = re.compile(r"^test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured")
DOC_TEST = re.compile(r"^test (.+) \.\.\. (ok|FAILED|ignored)(?:, .*)?$")
DOC_HEADER = re.compile(r"^\s+Doc-tests (\S+)\s*$")
DOC_RUNNING = re.compile(r"^running (\d+) tests?$")


def parse_doc(text):
    """cargo test --doc output, harness by harness (one 'Doc-tests <crate>' block each).
    -> dict(harnesses=[dict(name, expected, entries, result, problems)], broken=bool)
    A harness completes when its 'test result:' line closes it: it must have said how many
    tests it runs, listed exactly that many, and its result line must agree with the list.
    A harness with zero runnable tests (only ignored examples) is a completed one."""
    harnesses, cur = [], None
    for line in text.splitlines():
        if m := DOC_HEADER.match(line):
            cur = dict(name=m.group(1), expected=None, entries=[], result=None, problems=[])
            harnesses.append(cur)
        elif cur is None or cur["result"] is not None:
            continue
        elif m := DOC_RUNNING.match(line):
            if cur["expected"] is not None:
                cur["problems"].append("two 'running' lines")
            cur["expected"] = int(m.group(1))
        elif m := DOC_TEST.match(line):
            cur["entries"].append(({"ok": "ok", "FAILED": "FAIL", "ignored": "ignored"}[m.group(2)], m.group(1)))
        elif m := LIBTEST_RESULT.match(line):
            cur["result"] = tuple(int(m.group(i)) for i in (1, 2, 3, 4))
    for h in harnesses:
        n = collections.Counter(r for r, _ in h["entries"])
        names = collections.Counter(name for _, name in h["entries"])
        if h["result"] is None:
            h["problems"].append("no 'test result' line (the harness never finished)")
            continue
        passed, failed, ign, measured = h["result"]
        if h["expected"] is None:
            h["problems"].append("no 'running N tests' line")
        elif h["expected"] != len(h["entries"]):
            h["problems"].append(f"'running {h['expected']} tests' but {len(h['entries'])} test lines")
        if (passed, failed, ign) != (n["ok"], n["FAIL"], n["ignored"]) or measured:
            h["problems"].append(f"the 'test result' line says {passed} passed, {failed} failed, {ign} ignored, "
                                 f"{measured} measured, but the lines are {n['ok']} ok, {n['FAIL']} FAILED, {n['ignored']} ignored")
        for name, c in names.items():
            if c > 1:
                h["problems"].append(f"the test {name!r} appears {c} times")
    broken = bool(re.search(r"^error(\[E\d+\])?: could not compile|^error: failed to ", text, re.M))
    return dict(harnesses=harnesses, broken=broken)


def doc_problems(parsed, rc):
    p = []
    hs = parsed["harnesses"]
    if not hs:
        p.append(f"cargo test --doc exited {rc} and ran no doctest harness (no 'Doc-tests' line)")
    for h in hs:
        p += [f"Doc-tests {h['name']}: {x}" for x in h["problems"]]
    if parsed["broken"]:
        p.append("a crate did not compile (error: could not compile ...)")
    failed = sum(1 for h in hs for r, _ in h["entries"] if r == "FAIL")
    if hs and (rc == 0) != (failed == 0 and not parsed["broken"]):
        p.append(f"cargo test exited {rc} with {failed} failed doctests")
    return p


def doc_entries(parsed):
    return [(r, h["name"], name) for h in parsed["harnesses"] for r, name in h["entries"] if r != "ignored"]


def run_doc():
    return run_command(["cargo", "test", "--locked", "--doc", "--workspace", "--no-fail-fast", "--color", "never"],
                       WORKSPACES[0], cargo_env(WORKSPACES[0]))[:2]


# ------------------------------------------------------------------ baselines

def totals_of(entries):
    p = sum(1 for e in entries if e[0] == "ok")
    f = sum(1 for e in entries if e[0] == "FAIL")
    return dict(run=p + f, passed=p, failed=f)


def collect_nextest_suite(out, err, rc):
    results, problems = nextest_check(out, err, rc)
    entries = [(v, b, n) for (b, n), v in sorted(results.items())]
    if not results:
        problems.append("no tests ran")
    return entries, totals_of(entries), problems


def collect_doc_suite(text, rc):
    parsed = parse_doc(text)
    entries = doc_entries(parsed)
    return entries, totals_of(entries), doc_problems(parsed, rc)


BASELINE_HEAD = "# check baseline v1"
TOTAL_LINE = re.compile(r"^# total run (\d+) passed (\d+) failed (\d+)$")
SUITES = ("ui", "zgx", "workspace", "doc")


def format_baseline(suite, entries, totals, head):
    lines = [BASELINE_HEAD, f"# suite {suite}", f"# head {head}",
             f"# total run {totals['run']} passed {totals['passed']} failed {totals['failed']}",
             "# rows (tab separated): result (ok or FAIL), file (ui) or binary (nextest, doc), test name"]
    lines += [f"{r}\t{w}\t{n}" for r, w, n in sorted(entries, key=lambda e: (e[1], e[2], e[0]))]
    return "\n".join(lines) + "\n"


def parse_baseline(text):
    """-> (suite, entries [(result, where, name)], totals). Strict: one header, one '# suite', one
    '# total run N passed P failed F' line that the rows add up to; any other line is an error.
    No rows is valid only for a doc run that ran no doctests."""
    suite, total, heads, entries = None, None, 0, []
    for line in text.splitlines():
        if line == BASELINE_HEAD:
            heads += 1
        elif line.startswith("# suite "):
            if suite is not None:
                raise ValueError("two '# suite' lines")
            suite = line[len("# suite "):]
        elif line.startswith("# total "):
            if total is not None:
                raise ValueError("two '# total' lines")
            m = TOTAL_LINE.match(line)
            if not m:
                raise ValueError(f"a '# total' line that is not '# total run N passed P failed F': {line!r}")
            total = dict(run=int(m.group(1)), passed=int(m.group(2)), failed=int(m.group(3)))
        elif line.startswith("# head ") or line.startswith("# rows "):
            pass
        elif line.startswith("#"):
            raise ValueError(f"an unknown '#' line: {line!r}")
        elif line:
            parts = line.split("\t", 2)
            if len(parts) != 3 or parts[0] not in ("ok", "FAIL") or not parts[1] or not parts[2]:
                raise ValueError(f"not a baseline row: {line!r}")
            entries.append(tuple(parts))
    if heads != 1:
        raise ValueError(f"want one '{BASELINE_HEAD}' line, found {heads}")
    if suite not in SUITES:
        raise ValueError(f"no valid '# suite' line (one of {', '.join(SUITES)}): {suite!r}")
    if total is None:
        raise ValueError("no '# total' line: not a completed run's baseline")
    if total != totals_of(entries) or total["run"] != total["passed"] + total["failed"]:
        raise ValueError(f"'# total run {total['run']} passed {total['passed']} failed {total['failed']}' does not match "
                         f"its {len(entries)} rows ({totals_of(entries)})")
    if not entries and suite != "doc":
        raise ValueError(f"a {suite} baseline holds no tests (only a doc run may hold none)")
    return suite, entries, total


def fmt_key(key):
    return f"{key[0]} :: {key[1]}"


def compare_baseline(base, now):
    """Problems of a completed run against its baseline: a baseline test (file or binary, name) that did
    not run again, and a failure the baseline does not hold."""
    problems = []
    vanished = collections.Counter((e[1], e[2]) for e in base) - collections.Counter((e[1], e[2]) for e in now)
    for key, n in sorted(vanished.items()):
        problems.append(f"vanished (in the baseline, did not run again){f' x{n}' if n > 1 else ''}: {fmt_key(key)}")
    base_fail = collections.Counter((e[1], e[2]) for e in base if e[0] == "FAIL")
    now_fail = collections.Counter((e[1], e[2]) for e in now if e[0] == "FAIL")
    for key, _ in sorted((now_fail - base_fail).items()):
        problems.append(f"new failure (not in the baseline): {fmt_key(key)}")
    return problems


def read_committed_baseline(path):
    """The baseline as committed at HEAD (git show HEAD:<path>), by a path relative to the repository."""
    norm = posixpath.normpath(path)
    if os.path.isabs(path) or norm == "." or norm == ".." or norm.startswith("../"):
        raise ValueError(f"the baseline path must be relative to the repository, inside it: {path}")
    out = subprocess.run(["git", "-C", ROOT, "show", f"HEAD:{norm}"], capture_output=True, text=True)
    if out.returncode != 0:
        raise ValueError(f"{norm} is not committed at HEAD ({out.stderr.strip()[-200:]})")
    return out.stdout


def run_suite(suite):
    """-> (entries, totals, problems)"""
    if suite == "ui":
        return run_ui_suite()
    if suite in ("zgx", "workspace"):
        pin = check_nextest_pin()
        if pin:
            return [], totals_of([]), pin
        ws, args = (WORKSPACES[1], ["-p", "zend-zgx"]) if suite == "zgx" else (WORKSPACES[0], ["--workspace"])
        rc, out, err = run_nextest(ws, args)
        return collect_nextest_suite(out, err, rc)
    if suite == "doc":
        rc, text = run_doc()
        return collect_doc_suite(text, rc)
    raise ValueError(suite)


def finish(what, problems, ok_note=""):
    if problems:
        print(f"\n{what}: FAIL", file=sys.stderr)
        for x in problems:
            print(f"  - {x}", file=sys.stderr)
        return 1
    print(f"\n{what}: PASS{ok_note}")
    return 0


# ------------------------------------------------------------------------ CLI

def cmd_require(args):
    if len(args) < 3 or args[0] not in ("ui", "nextest"):
        print('usage: require-tests.sh ui "<filter>" <exact test name>...\n'
              "       require-tests.sh nextest <package> <fn>...\n"
              "       require-tests.sh self-test", file=sys.stderr)
        return 2
    print(f"require-tests: HEAD {head_sha()}")
    if args[0] == "ui":
        rc, text = run_ui_filter(args[1])
        return finish("require-tests ui", require_ui(text, rc, args[1], args[2:]), f" ({len(args) - 2} named)")
    package, fns = args[1], args[2:]
    pin = check_nextest_pin()
    if pin:
        return finish("require-tests nextest", pin)
    workspace, why = find_workspace(package)
    if why:
        return finish("require-tests nextest", [why])
    print(f"require-tests: {package} is in {os.path.relpath(workspace, ROOT)}")
    chosen, problems = resolve_fns(fns, run_nextest_list(package, workspace))
    if problems:
        return finish("require-tests nextest", problems)
    expr = " | ".join(f"(binary_id(={b}) & test(={n}))" for b, _, n in chosen)
    rc, out, err = run_nextest(workspace, ["-p", package, "-E", expr])
    return finish("require-tests nextest", require_nextest_results(out, err, rc, chosen), f" ({len(chosen)} named)")


def cmd_suite(args):
    suite, rest = (args[0] if args else ""), args[1:]
    baseline, record = None, False
    while rest and suite:
        if rest[0] == "--baseline" and len(rest) > 1:
            baseline, rest = rest[1], rest[2:]
        elif rest[0] == "--record":
            record, rest = True, rest[1:]
        else:
            suite = ""
    if suite not in SUITES or not (baseline or record):
        print("usage: suite.sh <ui|zgx|workspace|doc> --baseline <file> [--record]\n"
              "       suite.sh <ui|zgx|workspace|doc> --record     print the run as a baseline file\n"
              "       suite.sh self-test", file=sys.stderr)
        return 2
    base = None
    if baseline:
        try:
            base_suite, base, _ = parse_baseline(read_committed_baseline(baseline))
            if base_suite != suite:
                raise ValueError(f"it is a baseline of the {base_suite} suite, not {suite}")
        except ValueError as e:
            return finish(f"suite {suite}", [f"baseline {baseline}: {e}"])
    head = head_sha()
    print(f"suite {suite}: HEAD {head}")
    started = time.time()
    entries, totals, problems = run_suite(suite)
    secs = int(time.time() - started)
    if record and not problems:
        print("BASELINE-BEGIN " + suite)
        print(format_baseline(suite, entries, totals, head), end="")
        print("BASELINE-END")
    if base is not None and not problems:
        problems += compare_baseline(base, entries)
    note = f" ({totals['run']} tests, {totals['failed']} failed" + (", all as in the baseline" if base is not None else "") + f"; {secs} s)"
    return finish(f"suite {suite}", problems, note)


# ----------------------------------------------------------------- self-tests

class Checks:
    def __init__(self):
        self.failed = 0
        self.n = 0

    def expect(self, label, problems, want):
        """want: None = no problems; a string = some problem contains it."""
        self.n += 1
        ok = (not problems) if want is None else any(want in x for x in problems)
        print(f"  {'ok  ' if ok else 'FAIL'} {label}" + ("" if ok else f"\n       want {want!r}, got {problems}"))
        self.failed += 0 if ok else 1

    def end(self, what):
        print(f"{what} self-test: {self.n - self.failed}/{self.n} checks held")
        return 1 if self.failed else 0


def fx(name):
    """A fixture: the output and exit code a real run wrote (infra/dev/fixtures/<name>.out .err .rc)."""
    def rd(ext):
        p = os.path.join(FIXTURES, f"{name}.{ext}")
        return open(p).read() if os.path.exists(p) else ""
    return rd("out"), rd("err"), int(rd("rc").strip() or 0)


def fx_ui(name):
    out, err, rc = fx("ui-" + name)
    return out + err, rc  # zgx prints its summary on stderr, after the test lines


def flip(entries, where, name, result):
    return [(result if (e[1], e[2]) == (where, name) else e[0], e[1], e[2]) for e in entries]


def drop(entries, where, name):
    return [e for e in entries if (e[1], e[2]) != (where, name)]


UI_A, UI_B, UI_G = (f"{UI_REL}/tests/{n}.test.luau" for n in ("alpha", "beta", "gamma"))
LIB, IT = "scratch-nx::scratch_nx", "scratch-nx::it"


def ui_real_runs():
    runs = []
    for rel, n in ((UI_A, "alpha"), (UI_B, "beta"), (UI_G, "gamma")):
        text, rc = fx_ui(n)
        runs.append((rel, rc, text, "/tmp/zs-" + n))
    return runs


def selftest_require(offline):
    c = Checks()
    alpha, a_rc = fx_ui("alpha")
    beta, b_rc = fx_ui("beta")
    gamma, g_rc = fx_ui("gamma")
    every, e_rc = fx_ui("all")
    nomatch, n_rc = fx_ui("alpha-nomatch")
    A1, A2 = "alpha one passes", "alpha two passes"
    print("zgx test ui (output of real zgx runs on a scratch app):")
    c.expect("both named tests ok", require_ui(alpha, a_rc, "alpha", [A1, A2]), None)
    c.expect("a missing test", require_ui(alpha, a_rc, "alpha", [A1, "alpha three passes"]), "not run (no ok line with exactly this name): alpha three passes")
    c.expect("a duplicated test (one name in two files)", require_ui(every, e_rc, "shared", ["shared name"]), "ran 2 times")
    c.expect("a failing required test", require_ui(beta, b_rc, "beta", ["beta passes", "beta fails"]), "FAIL beta fails")
    c.expect("another failing test still fails the run", require_ui(beta, b_rc, "beta", ["beta passes"]), "FAIL beta fails")
    c.expect("a FAIL line with exit 0 is no pass", require_ui(beta, 0, "beta", ["beta passes"]), "FAIL beta fails")
    c.expect("a file that does not load fails", require_ui(gamma, g_rc, "x", ["gamma"]), "FAIL (file)")
    c.expect("zero match", require_ui(nomatch, n_rc, "zzz-none", [A1]), "zero tests matched")
    nosum = "\n".join(l for l in alpha.splitlines() if "passed," not in l) + "\n"
    c.expect("a crash with no summary", require_ui(nosum, 101, "x", [A1]), "no summary line")
    c.expect("no summary though exit 0", require_ui(nosum, 0, "x", [A1]), "no summary line")
    c.expect("a summary but a failing exit code", require_ui(alpha, 2, "x", [A1]), "exited 2")
    c.expect("a summary that disagrees with the lines", require_ui(alpha + "1 passed, 0 failed\n", 0, "x", [A1]), "the summary says")
    c.expect("a longer name is no match (prefix lookalike)", require_ui(alpha, 0, "x", [A1 + " twice"]), "not run")
    c.expect("a shorter name is no match (prefix lookalike)", require_ui(alpha, 0, "x", ["alpha one"]), "not run")
    c.expect("a name inside another is no match (substring lookalike)", require_ui(alpha, 0, "x", ["one passes"]), "not run")
    c.expect("a different case is no match", require_ui(alpha, 0, "x", [A1.upper()]), "not run")
    c.expect("no names given", require_ui(alpha, 0, "x", []), "no test names")
    fake = lambda text, code: ["sh", "-c", 'printf "%s" "$1"; exit ' + str(code), "sh", text]
    rc, text, _ = run_command(fake(alpha, 0), ROOT)
    c.expect("a run through run_command keeps output and exit code", require_ui(text, rc, "x", [A1, A2]), None)
    rc, text, _ = run_command(fake("Segmentation fault\n", 139), ROOT)
    c.expect("a crashed stand-in is a failure", require_ui(text, rc, "x", [A1]), "no summary line")
    rc, _, _ = run_command(["sleep", "5"], ROOT, timeout=1)
    c.expect("a run over its time limit is killed and fails", [] if rc == -9 else [str(rc)], None)

    print("nextest, package lookup" + (" (skipped: --offline)" if offline else " (real cargo metadata):"))
    if not offline:
        ws_mcp, why = find_workspace("zend-mcp")
        c.expect("zend-mcp is found in the root workspace", [] if ws_mcp == ROOT and not why else [str((ws_mcp, why))], None)
        ws_zgx, why = find_workspace("zend-zgx")
        c.expect("zend-zgx is found in apps/zgx", [] if ws_zgx == WORKSPACES[1] and not why else [str((ws_zgx, why))], None)
        ws, why = find_workspace("zend-no-such-package")
        c.expect("an unknown package fails and names itself", [why] if why else ["found " + str(ws)], "'zend-no-such-package' is in no Cargo workspace")
    ws, why = find_workspace("p", lambda w: ["p"], WORKSPACES)
    c.expect("a package in both workspaces fails", [why] if why else ["found"], "is in both Cargo workspaces")

    print("nextest, test lookup (real cargo nextest list output):")
    tests = parse_nextest_list(fx("nextest-list")[0])
    c.expect("the list gives binary id, the events' binary name, test and ignored",
             [] if ("scratch-nx", LIB, "tests::pass_plain", False) in tests and (IT, IT, "pass_plain", False) in tests
             and ("scratch-nx", LIB, "tests::ignored_one", True) in tests else [str(tests)], None)
    chosen, pr = resolve_fns(["fail_plain"], tests)
    c.expect("an fn matches its test by the last path segment", pr or ([] if chosen == [("scratch-nx", LIB, "tests::fail_plain")] else [str(chosen)]), None)
    c.expect("an fn that names no test", resolve_fns(["pass_plai"], tests)[1], "no test named pass_plai")
    c.expect("an fn that names two tests (two binaries)", resolve_fns(["pass_plain"], tests)[1], "pass_plain names 2 tests")
    c.expect("an ignored test", resolve_fns(["ignored_one"], tests)[1], "#[ignore]d")
    c.expect("an fn named twice", resolve_fns(["fail_plain", "fail_plain"], tests)[1], "named twice")
    c.expect("a path is no fn", resolve_fns(["tests::fail_plain"], tests)[1], "no test named")
    c.expect("a list with no JSON", _raises(parse_nextest_list, "warning: nothing\n"), "no JSON test list")

    print("nextest, results (stdout JSON events and stderr Summary of real runs):")
    P_LIB, P_IT = ("scratch-nx", LIB, "tests::pass_plain"), (IT, IT, "pass_plain")
    out, err, rc = fx("nextest-pass")
    c.expect("two named tests passed", require_nextest_results(out, err, rc, [P_LIB, P_IT]), None)
    out_f, err_f, rc_f = fx("nextest-flaky")
    c.expect("a test that passed on its second try (TRY 2 PASS, FLAKY) passes", require_nextest_results(out_f, err_f, rc_f, [("scratch-nx", LIB, "tests::flaky_once")]), None)
    out_x, err_x, rc_x = fx("nextest-filter-fail")
    c.expect("a failing test", require_nextest_results(out_x, err_x, rc_x, [("scratch-nx", LIB, "tests::fail_plain"), P_LIB, P_IT]), "did not pass: " + LIB + " tests::fail_plain")
    c.expect("a test that did not run", require_nextest_results(out, err, rc, [P_LIB, P_IT, ("scratch-nx", LIB, "tests::other")]), "did not run")
    c.expect("more tests ran than named", require_nextest_results(out, err, rc, [P_LIB]), "2 tests ran, expected 1")
    c.expect("the same name in another binary is no pass", require_nextest_results(out, err, rc, [("scratch-nx", "scratch-nx::other", "tests::pass_plain"), P_IT]), "did not run")
    c.expect("a build failure, no Summary", require_nextest_results("", "error: could not compile zend-mcp\n", 101, [P_LIB]), "exactly one nextest Summary line")
    c.expect("a passing run with a failing exit code", require_nextest_results(out, err, 100, [P_LIB, P_IT]), "exited 100")
    c.expect("a failing run with exit code 0", require_nextest_results(out_x, err_x, 0, [P_LIB]), "exited 0")
    c.expect("the Summary and the events disagree", require_nextest_results(out, err.replace("2 tests run: 2 passed", "3 tests run: 3 passed"), rc, [P_LIB, P_IT]), "the Summary says")
    c.expect("an exec failure (in the Summary, no failed event) is a failure", require_nextest_results(out, err.replace("2 passed", "1 passed, 1 exec failed"), rc, [P_LIB, P_IT]), "the Summary says")
    c.expect("a Summary clause nobody read", require_nextest_results(out, err.replace("7 skipped", "7 cancelled"), rc, [P_LIB, P_IT]), "does not know")
    dup = [l for l in out.splitlines() if '"event":"ok","name":"' + LIB + '$tests::pass_plain"' in l]
    c.expect("a second final result of one test (a real ok line repeated)", require_nextest_results(out + dup[0] + "\n", err, rc, [P_LIB, P_IT]), "a second final result")
    nofinal = "\n".join(l for l in out.splitlines() if not ('"event":"ok"' in l and "$pass_plain" in l and IT in l)) + "\n"
    c.expect("a result line that is missing (the Summary still counts the test)", require_nextest_results(nofinal, err, rc, [P_LIB, P_IT]), "the Summary says")
    c.expect("stdout that is not JSON", require_nextest_results("garbage\n" + out, err, rc, [P_LIB, P_IT]), "not nextest JSON")
    c.expect("no tests ran (nextest exit 4)", collect_nextest_suite(*fx("nextest-none"))[2], "no tests ran")
    m_out, m_err, m_rc = fx("nextest-mixed")
    results, pr = nextest_check(m_out, m_err, m_rc)
    c.expect("a retried run, a leak and a time limit: no problem of its own", pr, None)
    got = {k[1]: v for k, v in results.items()}
    c.expect("final results: pass, failed after 3 tries, flaky pass, leaky pass and fail, time-limit pass and fail",
             [] if got == {"tests::pass_plain": "ok", "pass_plain": "ok", "tests::fail_plain": "FAIL", "tests::flaky_once": "ok",
                           "tests::leaky_pass": "ok", "tests::leaky_fail": "FAIL", "tests::slow_pass": "ok", "tests::slow_fail": "FAIL"}
             else [str(got)], None)
    c.expect("a run with failures and exit 0 is no pass", nextest_check(m_out, m_err, 0)[1], "exited 0")
    ver_out, _, _ = fx("nextest-version")
    c.expect("the pinned nextest version", nextest_version_problems(ver_out, "0.9.146"), None)
    c.expect("another nextest version", nextest_version_problems(ver_out, "0.9.147"), "nextest is 0.9.146")
    c.expect("a version nobody can read", nextest_version_problems("error\n", "0.9.146"), "cannot read")
    c.expect("the pin is read from install-nextest.sh", [] if nextest_pin("set -e\nVERSION=0.9.146\nSHA256=x\n") == "0.9.146" else ["no"], None)
    return c.end("require-tests")


def _raises(fn, *args):
    try:
        fn(*args)
    except ValueError as e:
        return [str(e)]
    return []


def selftest_suite():
    c = Checks()
    print("zgx test ui, per test file (output of real zgx runs, one file each):")
    entries, totals, pr = ui_suite_collect(ui_real_runs())
    c.expect("three files, one failing test, one file that does not load: no problem of its own", pr, None)
    c.expect("totals are read", [] if totals == dict(run=7, passed=5, failed=2) else [str(totals)], None)
    c.expect("a passing test has its file (the same name in two files is two tests)",
             [] if ("ok", UI_A, "shared name") in entries and ("ok", UI_B, "shared name") in entries else [str(entries)], None)
    c.expect("a failure has its file", [] if ("FAIL", UI_B, "beta fails") in entries and ("FAIL", UI_G, "(file)") in entries else [str(entries)], None)
    text, rc = fx_ui("beta")
    c.expect("a FAIL line for another file than the one run", ui_file_entries(UI_A, rc, text, "/tmp/zs-beta")[1], "names another file")
    c.expect("a FAIL path outside the worker folder", ui_file_entries(UI_B, rc, text, "/tmp/elsewhere")[1], "names another file")
    c.expect("an exit code that hides a failure", ui_file_entries(UI_B, 0, text, "/tmp/zs-beta")[1], "exited 0 with 1 failed")
    alpha, a_rc = fx_ui("alpha")
    nosum = "\n".join(l for l in alpha.splitlines() if "passed," not in l) + "\n"
    c.expect("a crash with no summary names its file", ui_file_entries(UI_A, 101, nosum, "/tmp/zs-alpha")[1], f"{UI_A}: zgx exited 101 and printed no summary line")
    c.expect("no tests at all", ui_suite_collect([(UI_A, 0, *fx_ui("alpha-nomatch")[:1], "/tmp/zs-alpha")])[2], "no tests ran")
    c.expect("no test files", ui_suite_collect([])[2], "no test files found")
    base_text = format_baseline("ui", entries, totals, "abc")
    suite, base, btot = parse_baseline(base_text)
    c.expect("a baseline round-trips", [] if (suite, sorted(base), btot) == ("ui", sorted(entries), totals) else ["differs"], None)
    c.expect("the same run against its baseline", compare_baseline(base, entries), None)
    c.expect("a new passing test is no problem", compare_baseline(base, entries + [("ok", UI_A, "new test")]), None)
    c.expect("a new failure", compare_baseline(base, flip(entries, UI_A, "alpha one passes", "FAIL")), f"new failure (not in the baseline): {UI_A} :: alpha one passes")
    c.expect("a known failure that passes now is fine", compare_baseline(base, flip(entries, UI_B, "beta fails", "ok")), None)
    c.expect("a vanished test", compare_baseline(base, drop(entries, UI_A, "alpha two passes")), f"vanished (in the baseline, did not run again): {UI_A} :: alpha two passes")
    c.expect("a renamed test is a vanished one", compare_baseline(base, drop(entries, UI_A, "alpha two passes") + [("ok", UI_A, "alpha two passes!")]), "vanished")
    base_f = flip(entries, UI_A, "shared name", "FAIL")
    now = flip(flip(entries, UI_A, "shared name", "ok"), UI_B, "shared name", "FAIL")
    c.expect("a known failure in one file does not cover a failure of the same name in another file", compare_baseline(base_f, now), f"new failure (not in the baseline): {UI_B} :: shared name")
    c.expect("a failing test whose file vanished is not hidden by a pass of that name elsewhere", compare_baseline(base_f, drop(entries, UI_A, "shared name")), f"vanished (in the baseline, did not run again): {UI_A} :: shared name")
    c.expect("a test listed twice in the baseline that ran once", compare_baseline(base + [base[0]], base), "vanished")

    print("baseline files:")
    row = "ok\tf\ta\n"
    head = BASELINE_HEAD + "\n# suite ui\n"
    one = "# total run 1 passed 1 failed 0\n"
    for label, content, want in [
            ("that is empty", "", "one '# check baseline v1' line"),
            ("without its header", "# suite ui\n" + one + row, "one '# check baseline v1' line"),
            ("without a suite", BASELINE_HEAD + "\n" + one + row, "no valid '# suite' line"),
            ("of a suite nobody knows", BASELINE_HEAD + "\n# suite mystery\n" + one + row, "no valid '# suite' line"),
            ("with two suite lines", head + "# suite doc\n" + one + row, "two '# suite' lines"),
            ("without a total", head + row, "no '# total' line"),
            ("with two totals", head + one + one + row, "two '# total' lines"),
            ("with the old loose total line", head + "# total 1 passed 1 failed 0\n" + row, "not '# total run N passed P failed F'"),
            ("whose total is not its rows (values are checked)", head + "# total run 99 passed 99 failed 0\n" + row, "does not match"),
            ("whose total adds up wrongly", head + "# total run 2 passed 1 failed 0\n" + row, "does not match"),
            ("with an unknown # line", head + one + "# note\n" + row, "unknown '#' line"),
            ("with a junk row", head + one + row + "hello\n", "not a baseline row"),
            ("with a bad result", head + one + "maybe\tf\ta\n", "not a baseline row"),
            ("of a ui run with no tests", head + "# total run 0 passed 0 failed 0\n", "holds no tests")]:
        c.expect(f"a baseline {label} is refused", _raises(parse_baseline, content), want)
    c.expect("a good minimal baseline is read", [] if parse_baseline(head + one + row)[2]["run"] == 1 else ["no"], None)
    for p in ("/etc/passwd", "../x", "a/../../x", ".", ".."):
        c.expect(f"the baseline path {p!r} must be repository-relative", _raises(read_committed_baseline, p), "relative to the repository")

    print("workspace and zgx (nextest, output of real runs):")
    m_out, m_err, m_rc = fx("nextest-mixed")
    entries, totals, pr = collect_nextest_suite(m_out, m_err, m_rc)
    c.expect("a completed run with failures has no problem of its own", pr, None)
    c.expect("flaky, leaky and time-limit passes count as passes", [] if totals == dict(run=8, passed=5, failed=3) else [str(totals)], None)
    suite, nbase, _ = parse_baseline(format_baseline("workspace", entries, totals, "abc"))
    c.expect("the same run against its baseline", compare_baseline(nbase, entries), None)
    c.expect("a new failure", compare_baseline(nbase, flip(entries, LIB, "tests::pass_plain", "FAIL")), f"new failure (not in the baseline): {LIB} :: tests::pass_plain")
    c.expect("a vanished test", compare_baseline(nbase, drop(entries, IT, "pass_plain")), "vanished")
    moved = [(r, IT if (w, n) == (LIB, "tests::pass_plain") else w, n) for r, w, n in entries]
    c.expect("the same name in another binary is another test", compare_baseline(nbase, moved), f"vanished (in the baseline, did not run again): {LIB} :: tests::pass_plain")
    c.expect("a build failure with no Summary", collect_nextest_suite("", "error: could not compile zend-mcp\n", 101)[2], "exactly one nextest Summary line")
    c.expect("an exit code that hides a failure", collect_nextest_suite(m_out, m_err, 0)[2], "exited 0")

    print("doc (cargo test --doc, output of real runs):")
    d_out, _, d_rc = fx("doc-mixed")
    z_out, _, z_rc = fx("doc-zero")
    entries, totals, pr = collect_doc_suite(d_out, d_rc)
    c.expect("a completed run with a failure has no problem of its own", pr, None)
    c.expect("ignored doctests are not counted", [] if totals == dict(run=2, passed=1, failed=1) else [str(totals)], None)
    _, dbase, _ = parse_baseline(format_baseline("doc", entries, totals, "abc"))
    c.expect("the same run against its baseline", compare_baseline(dbase, entries), None)
    c.expect("the same doctest in another crate is another test", compare_baseline(dbase, collect_doc_suite(d_out.replace("Doc-tests scratch_nx", "Doc-tests other_crate"), d_rc)[0]), "vanished (in the baseline, did not run again): scratch_nx :: src/lib.rs - (line 3)")
    c.expect("a new failure", compare_baseline(dbase, flip(entries, "scratch_nx", "src/lib.rs - (line 3)", "FAIL")), "new failure")
    zentries, ztotals, zpr = collect_doc_suite(z_out, z_rc)
    c.expect("a run whose only doctest is ignored completed: no problem", zpr, None)
    c.expect("it ran no doctest", [] if zentries == [] and ztotals == dict(run=0, passed=0, failed=0) else [str(ztotals)], None)
    zbase_text = format_baseline("doc", zentries, ztotals, "abc")
    c.expect("its empty baseline is written and read back", [] if parse_baseline(zbase_text) == ("doc", [], ztotals) else ["differs"], None)
    c.expect("a run against an empty doc baseline passes", compare_baseline([], zentries), None)
    c.expect("a failure against an empty doc baseline is new", compare_baseline([], entries), "new failure")
    c.expect("no doctest run at all is no run", collect_doc_suite("error: could not compile zend_a\n", 101)[2], "ran no doctest harness")
    c.expect("a crate that did not compile", collect_doc_suite(z_out + "error[E0433]: could not compile zend_c\n", 101)[2], "did not compile")
    abort = z_out + "   Doc-tests other_crate\n\nrunning 2 tests\ntest src/lib.rs - x (line 1) ... ok\n"
    c.expect("a harness that started and never finished fails by name, whatever the others did", collect_doc_suite(abort, 0)[2], "Doc-tests other_crate: no 'test result' line")
    c.expect("a harness cut right after its header", collect_doc_suite(d_out.split("running 3 tests")[0], 101)[2], "no 'test result' line")
    c.expect("a result line without a 'running' line", collect_doc_suite(d_out.replace("running 3 tests\n", ""), d_rc)[2], "no 'running N tests' line")
    c.expect("fewer test lines than 'running'", collect_doc_suite(d_out.replace("running 3 tests", "running 4 tests"), d_rc)[2], "'running 4 tests' but 3 test lines")
    c.expect("a result line that disagrees with the test lines", collect_doc_suite(d_out.replace("1 passed; 1 failed", "2 passed; 0 failed"), d_rc)[2], "the 'test result' line says")
    c.expect("an exit code that hides a failure", collect_doc_suite(d_out, 0)[2], "exited 0 with 1 failed")
    c.expect("an exit code with no failure behind it", collect_doc_suite(z_out, 101)[2], "exited 101 with 0 failed")
    twice = d_out.replace("test src/lib.rs - (line 3) ... ok\n", "test src/lib.rs - (line 3) ... ok\ntest src/lib.rs - (line 3) ... ok\n").replace("running 3 tests", "running 4 tests").replace("1 passed; 1 failed", "2 passed; 1 failed")
    c.expect("a doctest listed twice", collect_doc_suite(twice, d_rc)[2], "appears 2 times")
    return c.end("suite")


def main(argv):
    if argv[:2] == ["self-test", "require"]:
        print(f"HEAD {head_sha()}")
        return selftest_require(argv[2:] == ["--offline"])
    if argv[:2] == ["self-test", "suite"]:
        print(f"HEAD {head_sha()}")
        return selftest_suite()
    if argv[:1] == ["require"]:
        return cmd_require(argv[1:])
    if argv[:1] == ["suite"]:
        return cmd_suite(argv[1:])
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except (RuntimeError, ValueError, OSError, subprocess.CalledProcessError) as e:
        # The check could not run (a build or install failed, no cargo): that is a failure, not a pass.
        print(f"\nrunner: FAIL: {e}", file=sys.stderr)
        sys.exit(1)
