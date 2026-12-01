# Zend's sidebar switches Activity and Projects with one button, and Projects mode shows child sessions under their parent and what needs you per project

Ticket: none · Branch: feat/projects-view
Review: yes
Follows: none · Why now: the owner, 2026-11-30: "mir fehlt eine ansicht für projekte und ich würd das gern direkt über einen button in der linken sidebar switchen können" … "the project view right now is not good. it cant show children as subsessions, etc..."

Evidence and proposals P1-P11: zend-home-repo `plans/projects-view/research.md`. Scope decided by the owner: P1-P8; P9-P11 are non-goals.
Checks run on the build server through `infra/dev/on-server.sh` (committed HEAD only; step 1 brings it and the zgx CLI runner). `infra/dev/zgx-ui.sh <filter> <min>` runs `zgx test ui <filter>` in `apps/zgx` and exits 0 only when nothing fails and at least <min> tests ran (zgx alone exits 0 when no name matches). New tests are named `Projects view P<n>: …`.

## Done when

- [ ] P1: one button in the sidebar header switches Activity ↔ Projects and back, keeps the choice (`shell_sidebar_activity`), and the view menu's Activity row still works — check: `CHECKOUT=zend-projects-view infra/dev/on-server.sh infra/dev/zgx-ui.sh "Projects view P1:" 2`
- [ ] P2: in Projects mode a child session stands under its parent whatever its own project or device; a child in project B under a parent in A carries B's project tile on its row; a child whose parent is archived or filtered out, or put by hand in another section, stands flat as today — check: `CHECKOUT=zend-projects-view infra/dev/on-server.sh infra/dev/zgx-ui.sh "Projects view P2:" 4`
- [ ] P3: `create_chat` from a chat, without `project`, creates the child in the caller's project (as if it had passed it); an explicit `project` wins; a top-level chat without project is unchanged (scratch folder); docs/mcp.md and the tool's description say so — check: `CHECKOUT=zend-projects-view infra/dev/on-server.sh cargo nextest run --no-fail-fast --no-tests=fail -p zend-mcp -E 'test(/inherit/)' && grep -qi "parent's project" docs/mcp.md`
- [ ] P4: every project header shows how many of its chats wait on you, failed, are done and unseen, or woke, folded or open — check: `CHECKOUT=zend-projects-view infra/dev/on-server.sh infra/dev/zgx-ui.sh "Projects view P4:" 2`
- [ ] P5: in Projects mode an asleep chat's row counts down to its wake, and a woken chat wears the alarm — check: `CHECKOUT=zend-projects-view infra/dev/on-server.sh infra/dev/zgx-ui.sh "Projects view P5:" 2`
- [ ] P6: with sessions on one device the Projects tree has no device level (no device header); a second device's session brings it back with no setting changed — check: `CHECKOUT=zend-projects-view infra/dev/on-server.sh infra/dev/zgx-ui.sh "Projects view P6:" 2`
- [ ] P7: a parent's idle and done children fold behind one "N done" row that opens them; its working, waiting, failed and woken children stay listed — check: `CHECKOUT=zend-projects-view infra/dev/on-server.sh infra/dev/zgx-ui.sh "Projects view P7:" 2`
- [ ] P8: a row whose folder is not its project's folder names the worktree folder on its second line; a flat child keeps its branch next to "child of …" — check: `CHECKOUT=zend-projects-view infra/dev/on-server.sh infra/dev/zgx-ui.sh "Projects view P8:" 2`
- [ ] Plugins keep their places: in Projects mode, with nested and folded children, `.session-title` is on every row, and `.section-header`, `.group-pager` and `.empty-projects` still match — check: `CHECKOUT=zend-projects-view infra/dev/on-server.sh infra/dev/zgx-ui.sh "Projects view classes:" 1`
- [ ] Activity mode behaves as today: its tests are unchanged and all 14 tests named for Activity pass — check: `git diff --exit-code 35d93f39 HEAD -- apps/zgx/ui/tests/sidebar_activity.test.luau apps/zgx/ui/tests/sidebar_defaults.test.luau && CHECKOUT=zend-projects-view infra/dev/on-server.sh infra/dev/zgx-ui.sh "Activity" 14`
- [ ] No new failures in apps/zgx: the Luau UI suite and the zgx unit tests pass with CI's known-failure list — check: `CHECKOUT=zend-projects-view infra/dev/on-server.sh scripts/ci/test-zgx.sh ui /src/infra/dev/zgx.sh && CHECKOUT=zend-projects-view infra/dev/on-server.sh scripts/ci/test-zgx.sh rust`
- [ ] The docs say it: a CHANGELOG line, docs/features.md, docs/working-with-agents.md (children under their parent, the button), an ADR for the project inheritance with its log row — check: `for f in CHANGELOG.md docs/features.md docs/working-with-agents.md; do git diff 35d93f39 HEAD -- $f | grep -q '^+.*[Pp]roject' || exit 1; done && git diff --name-only --diff-filter=A 35d93f39 HEAD -- docs/decisions | grep -q . && git diff 35d93f39 HEAD -- docs/decisions/README.md | grep -q '^+| D13'`
- [ ] In the owner's installed Zend: one click in the sidebar header switches the view; in Projects mode an orchestrator's children stand under it, each with its own project's tile, finished ones folded behind "N done"; project headers show what waits; no lone device header; worktree names on rows — accepted:

## Plan

Each child works on its own branch `feat/projects-view-<n>`, from the last commit of this branch, and runs its own promise checks there before reporting. UI children add their tests in a test file of their own (`apps/zgx/ui/tests/sidebar_projects_<topic>.test.luau`) and, when the data needs it, a fixture of their own (`apps/zgx/ui/<topic>_fixture.luau`), never editing `shell_fixture.luau`'s base model or `sidebar_activity`/`sidebar_defaults` tests; an existing test that pins old Projects behaviour (a cross-group child standing flat) is changed only when its promise says so, and the report names it. Stay out of the composer, the plugin SDK and the engine's fork code (feat/improve-prompt).

- [ ] 1. Check runner: cherry-pick `infra/dev/on-server.sh` (ec74712f, feat/voice-recording); add `infra/dev/zgx.sh` (installs the zgx CLI once into the target volume, `/opt/target/zgx-cli/<rev>`, at the sandyhq/zengx rev in `apps/zgx/Cargo.lock`, `zgx-script --bin zgx --features inspect`, then execs it) and `infra/dev/zgx-ui.sh <filter> <min>`; run the Activity check and both suite checks at 35d93f39 and report their result (a check that fails on unmodified main on the server: the report lists its failing tests, and the lead re-plans that check before step 2) — doer: child
- [ ] 2. P3: `create_chat` without `project` takes the caller's project (`crates/mcp/src/tools.rs` ~1314, resolve_target), tests next to the existing create_chat tests named `…inherit…`, the tool description, docs/mcp.md. No engine change: the sandbox root rule (`crates/engine/src/sessions.rs` run_sandbox) only binds chats marked through the peer gate, which already keeps a sandboxed chat's children in its project — doer: child
- [ ] 3. P1 + P6: the header button beside the view menu (`ds/sidebar.luau` top ~2156, menu ~5170), the lone device level hidden (`ds/sidebar.luau` level_groups ~1957); tests `sidebar_projects_switch` — doer: child
- [ ] 4. P2 + P7 + plugin classes: a child in its parent's group whatever its project or device, its own project's tile on its row (`screens/shell/sidebar.luau` 529-581, `ds/sidebar.luau` nested ~712), the "N done" fold (kids_chain ~2776); tests `sidebar_projects_children` including `Projects view classes:` — doer: child
- [ ] 5. P4 + P5 (after 4): woke and asleep in Projects mode (`screens/shell/sidebar.luau` 540-555, `screens/shell/activity.luau` shelf/wakes_in), per-kind counts on every project header (group header, group_tile ~1758); tests `sidebar_projects_status` — doer: child
- [ ] 6. P8 (after 4): the worktree folder on the second line (`ds/session_row.luau` 462-472), branch kept beside "child of …" (`ds/sidebar.luau` 744-755), the chat's cwd and its project's path brought to the row; tests `sidebar_projects_rows` — doer: child
- [ ] 7. Docs: CHANGELOG.md, docs/features.md, docs/working-with-agents.md, ADR "a child session takes its parent's project" and row D13 in docs/decisions/README.md — doer: self
- [ ] 8. Whole workspace (`cargo nextest run --workspace`, compared with main's ~10 known failures) and both apps/zgx suites — doer: child
- [ ] 9. Review round by GPT-6.2 Sol (the code is Claude's), into `.work/reports/review.md` — doer: child
- [ ] 10. Stage an installable build (`infra/dev/stage.sh`) for the owner's look — doer: self

## Lessons

<!-- none yet: written while the generation runs -->

## Feedback

<!-- the owner's words at close, if any -->

## Receipts

<!-- - yes to the proposal at <sha>: owner, <date>: "<words>" -->

## Where it stands

2026-11-30: planned; waiting for the owner's yes to the proposal (Gate 2). Step 1 first, then 2, 3 and 4 in parallel, then 5 and 6.
