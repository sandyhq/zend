#!/usr/bin/env python3
"""The check runner behind require-tests.sh and suite.sh (infra/dev/README.md).

Runs in the build container. Each check runs a command, reads its whole output
and exits 0 only when the output proves what was asked: a run that crashed, ran
nothing, ran a lookalike or ran a name twice is a failure, never a pass.

  runner.py require ui <filter> <name>...        zgx test ui <filter>, each name one ok line
  runner.py require nextest <package> <fn>...    each fn one test of the package, all passed
  runner.py suite <ui|zgx|workspace|doc> [--baseline FILE] [--record]
  runner.py self-test require | suite

The parsers are plain functions over text, so the self-tests feed them canned
output (a real run is too slow); only the package lookup runs cargo.
"""
import collections
import json
import os
import re
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
ZGX_SH = os.path.join(HERE, "zgx.sh")
WORKSPACES = [ROOT, os.path.join(ROOT, "apps", "zgx")]  # each holds a Cargo.toml
# Stable artifacts live beside the nightly ones in the target volume, apart per workspace.
TARGET_DIRS = {WORKSPACES[0]: "/opt/target/stable", WORKSPACES[1]: "/opt/target/stable-zgx"}


# ---------------------------------------------------------------- zgx test ui

UI_OK = re.compile(r"^ok   (.+) \((\d+) ms\)$")
UI_FAIL = re.compile(r"^FAIL (.+) \(([^()]*)\)$")
UI_SUMMARY = re.compile(r"^(\d+) passed, (\d+) failed$")


def parse_ui(text):
    """-> dict(oks=[name], fails=[(file, name)], fail_lines=int, summary=(passed, failed) or None)"""
    oks, fails, fail_lines, summary = [], [], 0, None
    for line in text.splitlines():
        if m := UI_OK.match(line):
            oks.append(m.group(1))
        elif line == "FAIL" or line.startswith("FAIL "):
            fail_lines += 1
            if m := UI_FAIL.match(line):
                fails.append((m.group(2), m.group(1)))
            else:
                fails.append(("?", line[5:]))
        elif m := UI_SUMMARY.match(line):
            summary = (int(m.group(1)), int(m.group(2)))
    return dict(oks=oks, fails=fails, fail_lines=fail_lines, summary=summary)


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


def run_streaming(cmd, cwd, env=None):
    """Run cmd, echo its output as it comes, return (exit code, whole output as text)."""
    proc = subprocess.Popen(cmd, cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    chunks = []
    for raw in iter(proc.stdout.readline, b""):
        line = raw.decode("utf-8", "replace")
        sys.stdout.write(line)
        sys.stdout.flush()
        chunks.append(line)
    return proc.wait(), "".join(chunks)


def run_ui(filt=None):
    # Install the CLI first (its build chatter is not test output), then run the tests.
    subprocess.run([ZGX_SH, "--install-only"], cwd=ROOT, stdout=subprocess.DEVNULL, check=True)
    return run_streaming([ZGX_SH, "test", "ui"] + ([filt] if filt else []), os.path.join(ROOT, "apps", "zgx"))


# -------------------------------------------------------------------- nextest

NEXTEST_LINE = re.compile(
    r"^\s*(?P<status>(?:TRY \d+ )?[A-Z][A-Z-]*(?: \d+/\d+)?)\s+\[\s*(?P<dur>[^\]]*)\]\s+"
    r"(?:\(\s*\d+/\s*\d+\)\s+)?(?P<bid>\S+)\s+(?P<name>\S+)\s*$")
NEXTEST_SUMMARY = re.compile(r"^\s*Summary \[\s*[\d.]+s\]\s+(\d+) tests? run: (.*)$")
NEXTEST_PASS = {"PASS", "LEAK"}  # FLAKY n/m too: it passed on a retry


def parse_nextest(text):
    """-> dict(results={(binary_id, name): 'pass' or 'fail'}, summary=(run, passed, failed) or None)"""
    results, summary = {}, None
    for line in text.splitlines():
        if m := NEXTEST_SUMMARY.match(line):
            rest = m.group(2)
            passed = re.search(r"(\d+) passed", rest)
            failed = sum(int(x) for x in re.findall(r"(\d+) (?:failed|timed out)", rest))
            summary = (int(m.group(1)), int(passed.group(1)) if passed else 0, failed)
            continue
        m = NEXTEST_LINE.match(line)
        if not m:
            continue
        status = m.group("status")
        if status.startswith("TRY ") or status in ("SLOW", "SKIP", "START", "DELAY"):
            continue
        ok = status in NEXTEST_PASS or status.startswith("FLAKY")
        results[(m.group("bid"), m.group("name"))] = "pass" if ok else "fail"
    return dict(results=results, summary=summary)


def nextest_problems(parsed, rc):
    s = parsed["summary"]
    if s is None:
        return [f"nextest exited {rc} and printed no Summary line (a build failure, a crash, or no run)"]
    p = []
    n_pass = sum(1 for v in parsed["results"].values() if v == "pass")
    n_fail = sum(1 for v in parsed["results"].values() if v == "fail")
    if s[0] != n_pass + n_fail or s[1] != n_pass or s[2] != n_fail:
        p.append(f"the Summary says {s[0]} run, {s[1]} passed, {s[2]} failed, but the output has "
                 f"{n_pass} PASS and {n_fail} failing result lines")
    if (rc == 0) != (n_fail == 0):
        p.append(f"nextest exited {rc} with {n_fail} failing")
    return p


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
    """-> [(binary_id, test name, ignored)] from cargo nextest list --message-format json."""
    start = text.find('{"rust-build-meta"')
    if start < 0:
        raise ValueError("no JSON test list in the output")
    data = json.JSONDecoder().raw_decode(text[start:])[0]
    return [(bid, name, bool(case.get("ignored")))
            for bid, suite in data["rust-suites"].items()
            for name, case in suite["testcases"].items()]


def resolve_fns(fns, tests):
    """Each fn must name exactly one test, by its last path segment.
    -> ([(binary_id, test name)], [problem])"""
    chosen, problems, seen = [], [], set()
    for fn in fns:
        if fn in seen:
            problems.append(f"{fn} is named twice")
            continue
        seen.add(fn)
        hits = [(b, n, ig) for b, n, ig in tests if n.rsplit("::", 1)[-1] == fn]
        if not hits:
            problems.append(f"no test named {fn} in the package (a test's last path segment must equal it)")
        elif len(hits) > 1:
            problems.append(f"{fn} names {len(hits)} tests, want exactly one: "
                            + ", ".join(f"{b} {n}" for b, n, _ in hits))
        elif hits[0][2]:
            problems.append(f"{fn} is #[ignore]d ({hits[0][0]} {hits[0][1]}): it would not run")
        else:
            chosen.append((hits[0][0], hits[0][1]))
    return chosen, problems


def require_nextest_results(text, rc, chosen):
    parsed = parse_nextest(text)
    problems = nextest_problems(parsed, rc)
    if rc != 0 and not any("exited" in x for x in problems):
        problems.append(f"nextest exited {rc}")
    for key in chosen:
        got = parsed["results"].get(key)
        if got is None:
            problems.append(f"did not run: {key[0]} {key[1]}")
        elif got != "pass":
            problems.append(f"did not pass: {key[0]} {key[1]}")
    s = parsed["summary"]
    if s is not None and s[0] != len(chosen):
        problems.append(f"{s[0]} tests ran, expected {len(chosen)}")
    return problems


def cargo_env(workspace):
    env = dict(os.environ)
    env["CARGO_TARGET_DIR"] = TARGET_DIRS.get(workspace, "/opt/target/stable")
    return env


def run_nextest_list(package, workspace):
    proc = subprocess.run(
        ["cargo", "nextest", "list", "--locked", "-p", package, "--message-format", "json"],
        cwd=workspace, env=cargo_env(workspace), stdout=subprocess.PIPE, text=True)
    if proc.returncode != 0:
        raise RuntimeError(f"cargo nextest list -p {package} exited {proc.returncode}")
    return parse_nextest_list(proc.stdout)


RUN_FLAGS = ["--no-fail-fast", "--status-level", "pass", "--final-status-level", "none"]


def run_nextest(workspace, args):
    return run_streaming(["cargo", "nextest", "run", "--locked", *args, *RUN_FLAGS], workspace, cargo_env(workspace))


# --------------------------------------------------------------------- suites

LIBTEST_RESULT = re.compile(r"^test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored")
DOC_TEST = re.compile(r"^test (.+) \.\.\. (ok|FAILED|ignored)(?:, .*)?$")
DOC_HEADER = re.compile(r"^\s+Doc-tests (\S+)")


def parse_doc(text):
    """-> dict(entries=[(result, crate, name)], summary=(passed, failed, ignored) or None, broken=bool)"""
    entries, crate, sums, sections = [], "?", [0, 0, 0], 0
    for line in text.splitlines():
        if m := DOC_HEADER.match(line):
            crate = m.group(1)
        elif m := DOC_TEST.match(line):
            entries.append(({"ok": "ok", "FAILED": "FAIL", "ignored": "ignored"}[m.group(2)], crate, m.group(1)))
        elif m := LIBTEST_RESULT.match(line):
            sections += 1
            for i in range(3):
                sums[i] += int(m.group(i + 1))
    broken = bool(re.search(r"^error(\[E\d+\])?: could not compile|^error: failed to ", text, re.M))
    return dict(entries=entries, summary=tuple(sums) if sections else None, broken=broken)


def doc_problems(parsed, rc):
    s = parsed["summary"]
    if s is None:
        return [f"cargo test --doc exited {rc} and printed no 'test result' line"]
    p = []
    if parsed["broken"]:
        p.append("a crate did not compile (error: could not compile ...)")
    n = collections.Counter(r for r, _, _ in parsed["entries"])
    if s != (n["ok"], n["FAIL"], n["ignored"]):
        p.append(f"the 'test result' lines add up to {s[0]} passed, {s[1]} failed, {s[2]} ignored, "
                 f"but the output has {n['ok']} ok, {n['FAIL']} FAILED, {n['ignored']} ignored test lines")
    if (rc == 0) != (s[1] == 0 and not parsed["broken"]):
        p.append(f"cargo test exited {rc} with {s[1]} failed")
    return p


def suite_entries(suite, text, rc):
    """-> (entries [(result, where, name)] with result ok or FAIL, totals dict, problems).
    A completed run has its summary, matching totals, and an exit code that agrees with its failures."""
    if suite == "ui":
        parsed = parse_ui(text)
        problems = ui_problems(parsed, rc)
        entries = [("ok", "-", n) for n in parsed["oks"]] + [("FAIL", f, n) for f, n in parsed["fails"]]
        s = parsed["summary"]
        run = (s[0] + s[1]) if s else 0
        if s and run == 0:
            problems.append("no tests ran")
    elif suite in ("zgx", "workspace"):
        parsed = parse_nextest(text)
        problems = nextest_problems(parsed, rc)
        entries = [("ok" if v == "pass" else "FAIL", b, n) for (b, n), v in sorted(parsed["results"].items())]
        s = parsed["summary"]
        run = s[0] if s else 0
        if s and run == 0:
            problems.append("no tests ran")
    elif suite == "doc":
        parsed = parse_doc(text)
        problems = doc_problems(parsed, rc)
        entries = [(r, c, n) for r, c, n in parsed["entries"] if r != "ignored"]
        s = parsed["summary"]
        run = (s[0] + s[1]) if s else 0
        if s and run == 0:
            problems.append("no doctests ran")
    else:
        raise ValueError(suite)
    totals = dict(run=run, passed=sum(1 for e in entries if e[0] == "ok"), failed=sum(1 for e in entries if e[0] == "FAIL"))
    return entries, totals, problems


def ran_key(suite, entry):
    # zgx test ui prints no file for a passing test, so a test is told by its name there.
    return entry[2] if suite == "ui" else (entry[1], entry[2])


def format_baseline(suite, entries, totals, head):
    lines = [f"# check baseline: suite {suite}, run at {head}",
             f"# total {totals['run']} passed {totals['passed']} failed {totals['failed']}",
             "# columns (tab separated): result, file (ui) or binary (nextest, doc), test name"]
    lines += [f"{r}\t{w}\t{n}" for r, w, n in sorted(entries, key=lambda e: (e[2], e[1], e[0]))]
    return "\n".join(lines) + "\n"


def parse_baseline(text):
    """-> (entries, totals line); raises ValueError for a file that is not a completed run's baseline."""
    entries, total = [], None
    for line in text.splitlines():
        if line.startswith("# total "):
            total = line
        if not line or line.startswith("#"):
            continue
        parts = line.split("\t", 2)
        if len(parts) != 3 or parts[0] not in ("ok", "FAIL") or not parts[2]:
            raise ValueError(f"not a baseline line: {line!r}")
        entries.append(tuple(parts))
    if total is None:
        raise ValueError("no '# total' line: not a completed run's baseline")
    if not entries:
        raise ValueError("the baseline holds no tests")
    return entries, total


def fmt_key(key):
    return key if isinstance(key, str) else f"{key[0]} :: {key[1]}"


def compare_baseline(suite, base, now):
    """Problems of a completed run against its baseline: a baseline test that did not run again,
    and a failure the baseline does not hold (by file or binary, and name)."""
    problems = []
    vanished = collections.Counter(ran_key(suite, e) for e in base) - collections.Counter(ran_key(suite, e) for e in now)
    for key, n in sorted(vanished.items(), key=str):
        problems.append(f"vanished (in the baseline, did not run again){f' x{n}' if n > 1 else ''}: {fmt_key(key)}")
    base_fail = collections.Counter((e[1], e[2]) for e in base if e[0] == "FAIL")
    now_fail = collections.Counter((e[1], e[2]) for e in now if e[0] == "FAIL")
    for (w, n), _ in sorted((now_fail - base_fail).items()):
        problems.append(f"new failure (not in the baseline): {w} :: {n}")
    return problems


def head_sha():
    out = subprocess.run(["git", "-C", ROOT, "rev-parse", "HEAD"], capture_output=True, text=True)
    return out.stdout.strip() if out.returncode == 0 else "unknown"


def run_suite(suite):
    if suite == "ui":
        return run_ui(None)
    if suite == "zgx":
        return run_nextest(WORKSPACES[1], ["-p", "zend-zgx"])
    if suite == "workspace":
        return run_nextest(WORKSPACES[0], ["--workspace"])
    if suite == "doc":
        return run_streaming(["cargo", "test", "--locked", "--doc", "--workspace", "--no-fail-fast"],
                             WORKSPACES[0], cargo_env(WORKSPACES[0]))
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
        rc, text = run_ui(args[1])
        return finish("require-tests ui", require_ui(text, rc, args[1], args[2:]), f" ({len(args) - 2} named)")
    package, fns = args[1], args[2:]
    workspace, why = find_workspace(package)
    if why:
        return finish("require-tests nextest", [why])
    print(f"require-tests: {package} is in {os.path.relpath(workspace, ROOT)}")
    chosen, problems = resolve_fns(fns, run_nextest_list(package, workspace))
    if problems:
        return finish("require-tests nextest", problems)
    expr = " | ".join(f"(binary_id(={b}) & test(={n}))" for b, n in chosen)
    rc, text = run_nextest(workspace, ["-p", package, "-E", expr])
    return finish("require-tests nextest", require_nextest_results(text, rc, chosen), f" ({len(chosen)} named)")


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
    if suite not in ("ui", "zgx", "workspace", "doc") or not (baseline or record):
        print("usage: suite.sh <ui|zgx|workspace|doc> --baseline <file> [--record]\n"
              "       suite.sh <ui|zgx|workspace|doc> --record     print the run as a baseline file\n"
              "       suite.sh self-test", file=sys.stderr)
        return 2
    base = None
    if baseline:
        try:
            with open(baseline) as f:
                base, _ = parse_baseline(f.read())
        except (OSError, ValueError) as e:
            return finish(f"suite {suite}", [f"baseline {baseline}: {e}"])
    head = head_sha()
    print(f"suite {suite}: HEAD {head}")
    rc, text = run_suite(suite)
    entries, totals, problems = suite_entries(suite, text, rc)
    if record and not problems:
        print("BASELINE-BEGIN " + suite)
        print(format_baseline(suite, entries, totals, head), end="")
        print("BASELINE-END")
    if base is not None and not problems:
        problems += compare_baseline(suite, base, entries)
    note = f" ({totals['run']} tests, {totals['failed']} failed, all as in the baseline)" if base is not None else f" ({totals['run']} tests)"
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


def ui_text(oks, fails=(), summary=True):
    lines = [f"ok   {n} (12 ms)" for n in oks]
    for name, file in fails:
        lines += [f"FAIL {name} ({file})", "     assertion failed"]
    text = "\n".join(lines) + "\n"
    if summary:
        text += f"{len(oks)} passed, {len(fails)} failed\n"
    return text


def selftest_require():
    c = Checks()
    A = "Projects view P1: the header button switches to Projects and back"
    B = "Projects view P1: the choice survives a remount"
    good = ui_text([A, B, "Activity: other"])
    print("zgx test ui output:")
    c.expect("both named tests ok", require_ui(good, 0, "Projects view P1:", [A, B]), None)
    c.expect("a missing test", require_ui(ui_text([A]), 0, "Projects view P1:", [A, B]), f"not run (no ok line with exactly this name): {B}")
    c.expect("a duplicated test", require_ui(ui_text([A, A, B]), 0, "x", [A, B]), "ran 2 times")
    c.expect("a failing required test", require_ui(ui_text([A], [(B, "ui/tests/x.test.luau")]), 1, "x", [A, B]), f"FAIL {B}")
    c.expect("a failing other test still fails the run", require_ui(ui_text([A, B], [("other", "f")]), 1, "x", [A, B]), "FAIL other")
    c.expect("a FAIL line with exit 0 is no pass", require_ui(ui_text([A, B], [("other", "f")]), 0, "x", [A, B]), "FAIL other")
    c.expect("zero match", require_ui(ui_text([]), 0, "No such filter", [A]), "zero tests matched")
    c.expect("a crash with no summary", require_ui(ui_text([A, B], summary=False), 101, "x", [A, B]), "no summary line")
    c.expect("no summary though exit 0", require_ui(ui_text([A, B], summary=False), 0, "x", [A, B]), "no summary line")
    c.expect("a summary but a failing exit code", require_ui(ui_text([A, B]), 2, "x", [A, B]), "exited 2")
    c.expect("a summary that disagrees with the lines", require_ui(good + "1 passed, 0 failed\n", 0, "x", [A, B]), "the summary says")
    c.expect("a longer name is no match (prefix lookalike)", require_ui(ui_text([A + " twice"]), 0, "x", [A]), "not run")
    c.expect("a shorter name is no match (prefix lookalike)", require_ui(ui_text(["Projects view P1: the header"]), 0, "x", [A]), "not run")
    c.expect("a name inside another is no match (substring lookalike)", require_ui(ui_text(["Old " + A]), 0, "x", [A]), "not run")
    c.expect("a different case is no match", require_ui(ui_text([A.lower()]), 0, "x", [A]), "not run")
    c.expect("no names given", require_ui(good, 0, "x", []), "no test names")
    # the whole path, with a stand-in for zgx: exit codes and output come back as run
    fake = lambda text, code: ["sh", "-c", 'printf "%s" "$1"; exit ' + str(code), "sh", text]
    rc, text = run_streaming(fake(good, 0), ROOT)
    c.expect("a run through run_streaming keeps output and exit code", require_ui(text, rc, "x", [A, B]), None)
    rc, text = run_streaming(fake("Segmentation fault\n", 139), ROOT)
    c.expect("a crashed stand-in is a failure", require_ui(text, rc, "x", [A]), "no summary line")

    print("nextest, package lookup (real cargo metadata):")
    ws_mcp, why = find_workspace("zend-mcp")
    c.expect("zend-mcp is found in the root workspace", [] if ws_mcp == ROOT and not why else [str((ws_mcp, why))], None)
    ws_zgx, why = find_workspace("zend-zgx")
    c.expect("zend-zgx is found in apps/zgx", [] if ws_zgx == WORKSPACES[1] and not why else [str((ws_zgx, why))], None)
    ws, why = find_workspace("zend-no-such-package")
    c.expect("an unknown package fails and names itself", [why] if why else ["found " + str(ws)], "'zend-no-such-package' is in no Cargo workspace")
    ws, why = find_workspace("p", lambda w: ["p"], WORKSPACES)
    c.expect("a package in both workspaces fails", [why] if why else ["found"], "is in both Cargo workspaces")

    print("nextest, test lookup and results (canned output):")
    tests = [("zend-mcp", "tools::tests::create_chat_x", False), ("zend-mcp", "tools::tests::create_chat", False),
             ("zend-mcp", "http::tests::dup", False), ("zend-mcp::it", "dup", False),
             ("zend-mcp", "tools::tests::skipped_one", True), ("zend-mcp", "tools::tests::x_create_chat", False)]
    chosen, pr = resolve_fns(["create_chat"], tests)
    c.expect("an fn matches its test by the last path segment, not a lookalike", pr or ([] if chosen == [("zend-mcp", "tools::tests::create_chat")] else [str(chosen)]), None)
    c.expect("an fn that names no test", resolve_fns(["create_chats"], tests)[1], "no test named create_chats")
    c.expect("an fn that names two tests", resolve_fns(["dup"], tests)[1], "dup names 2 tests")
    c.expect("an ignored test", resolve_fns(["skipped_one"], tests)[1], "#[ignore]d")
    c.expect("an fn named twice", resolve_fns(["create_chat", "create_chat"], tests)[1], "named twice")
    c.expect("a path is no fn", resolve_fns(["tests::create_chat"], tests)[1], "no test named")
    listing = json.dumps({"rust-build-meta": {}, "test-count": 2, "rust-suites": {"zend-mcp": {"testcases": {
        "a::b": {"ignored": False}, "c": {"ignored": True}}}}})
    c.expect("the JSON test list is read", [] if parse_nextest_list("warning\n" + listing + "\n") == [("zend-mcp", "a::b", False), ("zend-mcp", "c", True)] else ["wrong"], None)
    key = [("zend-mcp", "zend::tests::space_resolution")]
    ok_run = ("   Starting 1 test across 1 binary (83 tests skipped)\n"
              "        PASS [   0.008s] (1/1) zend-mcp zend::tests::space_resolution\n"
              "------------\n     Summary [   0.009s] 1 test run: 1 passed, 83 skipped\n")
    c.expect("one named test passed", require_nextest_results(ok_run, 0, key), None)
    retried = ok_run.replace("        PASS [", "  TRY 1 FAIL [   0.1s] (1/1) zend-mcp zend::tests::space_resolution\n       FLAKY 2/3 [")
    c.expect("a flaky pass counts", require_nextest_results(retried, 0, key), None)
    bad = ok_run.replace("PASS", "FAIL").replace("1 passed", "0 passed, 1 failed")
    c.expect("a failing test", require_nextest_results(bad, 100, key), "did not pass")
    c.expect("a test that did not run", require_nextest_results(ok_run, 0, key + [("zend-mcp", "other")]), "did not run")
    c.expect("a crash with no summary", require_nextest_results("error: could not compile zend-mcp\n", 101, key), "no Summary line")
    c.expect("a passing run with a failing exit code", require_nextest_results(ok_run, 100, key), "exited 100")
    c.expect("more tests ran than named", require_nextest_results(ok_run.replace("1 test run: 1 passed", "2 tests run: 2 passed"), 0, key), "the Summary says")
    c.expect("PASS of another binary's same name is no pass", require_nextest_results(ok_run.replace("zend-mcp zend", "other zend"), 0, key), "did not run")
    return c.end("require-tests")


def selftest_suite():
    c = Checks()
    ents = lambda suite, text, rc=0: suite_entries(suite, text, rc)[0]

    print("zgx test ui:")
    run = ui_text(["a", "b", "c"], [("d", "ui/tests/d.test.luau")])
    entries, totals, pr = suite_entries("ui", run, 1)
    c.expect("a completed run with a known failure has no problem of its own", pr, None)
    c.expect("its totals are read", [] if totals == dict(run=4, passed=3, failed=1) else [str(totals)], None)
    base, _ = parse_baseline(format_baseline("ui", entries, totals, "abc"))
    c.expect("a baseline round-trips", [] if sorted(base) == sorted(entries) else ["differs"], None)
    c.expect("the same run against its baseline", compare_baseline("ui", base, entries), None)
    more = ui_text(["a", "b", "c", "new test"], [("d", "ui/tests/d.test.luau")])
    c.expect("a new passing test is no problem", compare_baseline("ui", base, ents("ui", more, 1)), None)
    now = ents("ui", ui_text(["a", "b"], [("c", "ui/tests/c.test.luau"), ("d", "ui/tests/d.test.luau")]), 1)
    c.expect("a new failure", compare_baseline("ui", base, now), "new failure (not in the baseline): ui/tests/c.test.luau :: c")
    now = ents("ui", ui_text(["a", "b", "c"], [("d", "ui/tests/other.test.luau")]), 1)
    c.expect("a known failure in another file is a new failure", compare_baseline("ui", base, now), "new failure")
    now = ents("ui", ui_text(["a", "b"], [("d", "ui/tests/d.test.luau")]), 1)
    c.expect("a vanished test", compare_baseline("ui", base, now), "vanished (in the baseline, did not run again): c")
    now = ents("ui", ui_text(["a", "b", "c extra"], [("d", "ui/tests/d.test.luau")]), 1)
    c.expect("a renamed test is a vanished one (lookalike)", compare_baseline("ui", base, now), "vanished (in the baseline, did not run again): c")
    now = ents("ui", ui_text(["a", "b", "c", "d"]), 0)
    c.expect("a known failure that passes now is fine", compare_baseline("ui", base, now), None)
    dup_entries = ents("ui", ui_text(["a", "a"]), 0)
    dup_base, _ = parse_baseline(format_baseline("ui", dup_entries, dict(run=2, passed=2, failed=0), "x"))
    c.expect("a test listed twice in the baseline that ran once", compare_baseline("ui", dup_base, ents("ui", ui_text(["a"]), 0)), "vanished (in the baseline, did not run again): a")
    c.expect("a crash with no summary", suite_entries("ui", ui_text(["a", "b"], summary=False), 101)[2], "no summary line")
    c.expect("no tests at all", suite_entries("ui", "0 passed, 0 failed\n", 0)[2], "no tests ran")
    c.expect("an exit code that hides a failure", suite_entries("ui", run, 0)[2], "exited 0 with 1 failed")
    c.expect("an exit code with no failure behind it", suite_entries("ui", ui_text(["a"]), 1)[2], "exited 1 with 0 failed")
    c.expect("a summary that disagrees with the lines", suite_entries("ui", ui_text(["a", "b"]) + "5 passed, 0 failed\n", 0)[2], "the summary says")

    print("baseline files:")
    for label, content in [("empty", ""), ("without totals", "ok\t-\ta\n"), ("a junk line", "# total 1 passed 1 failed 0\nhello\n"),
                           ("without tests", "# total 0 passed 0 failed 0\n"), ("with a bad result", "# total 1 passed 1 failed 0\nmaybe\t-\ta\n")]:
        try:
            parse_baseline(content)
            c.expect(f"a baseline {label} is refused", [], "refused")
        except ValueError as e:
            c.expect(f"a baseline {label} is refused", [str(e)], "")

    print("workspace and zgx (nextest, canned output):")
    nx = ("        PASS [   0.008s] ( 1/4) zend-mcp tools::a\n        PASS [   0.008s] ( 2/4) zend-mcp tools::b\n"
          "        FAIL [   0.010s] ( 3/4) zend-engine::it plugins::c\n  TRY 1 FAIL [   0.010s] ( 4/4) zend-ui d\n       FLAKY 2/3 [   1.010s] ( 4/4) zend-ui d\n"
          "     Summary [   1.0s] 4 tests run: 3 passed, 1 failed, 5 skipped\n")
    entries, totals, pr = suite_entries("workspace", nx, 100)
    c.expect("a completed run with a failure has no problem of its own", pr, None)
    c.expect("flaky counts as a pass, TRY lines are not results", [] if totals == dict(run=4, passed=3, failed=1) else [str(totals)], None)
    nbase, _ = parse_baseline(format_baseline("workspace", entries, totals, "abc"))
    c.expect("the same run against its baseline", compare_baseline("workspace", nbase, entries), None)
    worse = nx.replace("PASS [   0.008s] ( 1/4) zend-mcp tools::a", "FAIL [   0.008s] ( 1/4) zend-mcp tools::a").replace("3 passed, 1 failed", "2 passed, 2 failed")
    c.expect("a new failure", compare_baseline("workspace", nbase, ents("workspace", worse, 100)), "new failure (not in the baseline): zend-mcp :: tools::a")
    c.expect("the same name in another binary is another test", compare_baseline("workspace", nbase, ents("workspace", nx.replace("zend-mcp tools::b", "zend-ui tools::b"), 100)), "vanished (in the baseline, did not run again): zend-mcp :: tools::b")
    fewer = nx.replace("        PASS [   0.008s] ( 2/4) zend-mcp tools::b\n", "").replace("4 tests run: 3 passed", "3 tests run: 2 passed")
    c.expect("a vanished test", compare_baseline("workspace", nbase, ents("workspace", fewer, 100)), "vanished")
    c.expect("a build failure with no Summary", suite_entries("workspace", "error: could not compile zend-mcp\n", 101)[2], "no Summary line")
    c.expect("an exit code that hides a failure", suite_entries("workspace", nx, 0)[2], "exited 0")
    c.expect("a Summary that disagrees with the lines", suite_entries("workspace", nx.replace("4 tests run", "9 tests run"), 100)[2], "the Summary says")

    print("doc (cargo test --doc, canned output):")
    doc = ("   Doc-tests zend_a\n\nrunning 3 tests\ntest src/lib.rs - f (line 3) ... ok\ntest src/lib.rs - g (line 9) ... FAILED\ntest src/lib.rs - h (line 20) ... ignored\n"
           "\ntest result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.2s\n"
           "   Doc-tests zend_b\n\nrunning 1 test\ntest src/lib.rs - f (line 3) ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.1s\n")
    entries, totals, pr = suite_entries("doc", doc, 101)
    c.expect("a completed run with a failure has no problem of its own", pr, None)
    c.expect("ignored doctests are not counted", [] if totals == dict(run=3, passed=2, failed=1) else [str(totals)], None)
    dbase, _ = parse_baseline(format_baseline("doc", entries, totals, "abc"))
    c.expect("the same run against its baseline", compare_baseline("doc", dbase, entries), None)
    c.expect("the same doctest name in another crate is another test", compare_baseline("doc", dbase, ents("doc", doc.replace("Doc-tests zend_b", "Doc-tests zend_c"), 101)), "vanished (in the baseline, did not run again): zend_b :: src/lib.rs - f (line 3)")
    worse = doc.replace("- f (line 3) ... ok\n\ntest result: ok. 1 passed; 0 failed", "- f (line 3) ... FAILED\n\ntest result: FAILED. 0 passed; 1 failed")
    c.expect("a new failure", compare_baseline("doc", dbase, ents("doc", worse, 101)), "new failure")
    c.expect("no result line at all", suite_entries("doc", "error: could not compile zend_a\n", 101)[2], "no 'test result' line")
    c.expect("a crate that did not compile", suite_entries("doc", doc + "error[E0433]: could not compile zend_c\n", 101)[2], "did not compile")
    return c.end("suite")


def main(argv):
    if argv[:2] == ["self-test", "require"]:
        print(f"HEAD {head_sha()}")
        return selftest_require()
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
