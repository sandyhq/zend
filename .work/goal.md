# Right-clicking a Pi session offers "Suggest titles…": a hidden native fork of the session proposes three titles, and the one the owner clicks renames the session (never its branch)

Ticket: none · Branch: feat/suggest-titles
Review: yes
Follows: builds on feat/improve-prompt (its hidden native fork primitive, being re-planned there; not yet built) · Why now: the owner, 2026-11-30: "Wenn ich Rechtsklick mache auf eine Session, will ich das anhand von der gesamten Session ... eine Überschrift ... dass das nicht einfach automatisch ersetzt wird, sondern dass du ... drei verschiedene Optionen kriegst zur Auswahl ... und dann halt eben anklicken kannst, welches von denen du haben willst."

## How the checks run

- On the build server through `infra/dev/on-server.sh` (committed HEAD only; it comes with feat/improve-prompt step 1). It force-checks out one folder per `CHECKOUT` name (`~/zend-build/<name>`): the lead's checks use `zend-suggest-titles`, each child its own `zend-suggest-titles-<step>`; no two writers share a name.
- `infra/dev/exact-tests.sh` (plan step 2) runs named tests and nothing less: it prints `HEAD <sha>` first, then
  - `nextest <package> <test>...`: lists the exact names (`test(=<name>)`) and fails when one is missing, runs them with `--no-fail-fast --no-tests=fail`, and exits 0 only when nextest exits 0 and every name has a PASS line;
  - `zgx-ui <filter> <test>...`: runs `zgx test ui <filter>` in apps/zgx (`infra/dev/zgx.sh`, from feat/projects-view step 1) and exits 0 only when zgx exits 0, no line starts with `FAIL`, and every name has its exact `ok   <name> (` line (zgx exits 0 on zero matches and matches names by substring, so a count proves nothing).
- Engine tests: crates/engine/tests/it/suggest_titles.rs (`suggest_titles::<name>`) and unit tests in crates/engine/src/suggest_titles.rs (`suggest_titles::tests::<name>`), on fake-pi-rpc.py with scripted replies. UI tests: apps/zgx/ui/tests/suggest_titles.test.luau on a fixture of its own (apps/zgx/ui/suggest_titles_fixture.luau) whose fake host records every `sessions.*` call; UI tests assert the rendered tree (`app:has`, `app:tree` of the menu and the dialog), not states alone.

## Done when

- [ ] Suggesting titles for a Pi session (engine RPC `SuggestTitles { chatId }`) runs improve-prompt's hidden fork once with the titles instruction and returns exactly three titles: distinct (case and spaces ignored), each one line of 1 to 60 characters, none equal to the current title — check: `CHECKOUT=zend-suggest-titles infra/dev/on-server.sh infra/dev/exact-tests.sh nextest zend-engine suggest_titles::reply_three_titles suggest_titles::tests::validate_rules`
- [ ] A reply in another shape still yields three titles or an error, never fewer: a bad reply is asked again once in a fresh fork, and a second bad one is an error that says why — check: `CHECKOUT=zend-suggest-titles infra/dev/on-server.sh infra/dev/exact-tests.sh nextest zend-engine suggest_titles::tests::parse_json_array suggest_titles::tests::parse_fenced_array suggest_titles::tests::parse_numbered_lines suggest_titles::tests::parse_bulleted_lines suggest_titles::tests::parse_prose_rejected suggest_titles::retry_once_then_ok suggest_titles::retry_twice_bad_errors`
- [ ] Nothing is replaced automatically: `SuggestTitles` only returns titles; after a success, an error and a cancel the session's title and the workspace's chat count are as before — check: `CHECKOUT=zend-suggest-titles infra/dev/on-server.sh infra/dev/exact-tests.sh nextest zend-engine suggest_titles::changes_nothing_on_success suggest_titles::changes_nothing_on_error suggest_titles::changes_nothing_on_cancel`
- [ ] A picked title renames only the session: renaming a session that sits on a `zend/<name>` worktree to a suggested title (Mutate `renameChat`, as the window does) leaves the chat's branch field and the git branch on disk as they were, and an auto title never overwrites it — check: `CHECKOUT=zend-suggest-titles infra/dev/on-server.sh infra/dev/exact-tests.sh nextest zend-engine suggest_titles::pick_keeps_branch suggest_titles::auto_title_skips_picked`
- [ ] Where a suggestion can't run (not Pi, rewound, no finished turn, unknown chat, one already running for that chat, a chat hosted on another device) `SuggestTitles` is refused with the reason and no fork starts; `SuggestTitlesAvailable { chatId }` answers the same without running — check: `CHECKOUT=zend-suggest-titles infra/dev/on-server.sh infra/dev/exact-tests.sh nextest zend-engine suggest_titles::refused_not_pi suggest_titles::refused_rewound suggest_titles::refused_no_turn suggest_titles::refused_unknown_chat suggest_titles::refused_busy suggest_titles::refused_other_device suggest_titles::available_runs_nothing`
- [ ] The session menu (a right click on a session's row; the same menu on side-chat rows and tabs) has "Suggest titles…" right after Rename for a Pi session and none for Claude Code or Codex; known refused, or on another device, it is disabled with the reason under its name; not yet answered, it is enabled and the dialog shows the refusal — check: `CHECKOUT=zend-suggest-titles infra/dev/on-server.sh infra/dev/exact-tests.sh zgx-ui 'Suggest titles' 'Suggest titles menu: pi row has it after Rename' 'Suggest titles menu: claude and codex rows have none' 'Suggest titles menu: refused is disabled with the reason' 'Suggest titles menu: another device is disabled' 'Suggest titles menu: unanswered opens and shows the refusal'`
- [ ] Choosing it opens the dialog: a progress line while the fork runs, then the three titles as rows; a click on one renames the session to it (`sessions.rename`, no other session call) and closes the dialog; Regenerate asks again and replaces the three — check: `CHECKOUT=zend-suggest-titles infra/dev/on-server.sh infra/dev/exact-tests.sh zgx-ui 'Suggest titles' 'Suggest titles pick: progress then three rows' 'Suggest titles pick: a click renames and closes' 'Suggest titles pick: regenerate replaces'`
- [ ] The dialog changes nothing until a click: with the titles shown no rename has happened; Cancel and Escape close it without a rename and cancel a running request; an error shows its reason and Try again — check: `CHECKOUT=zend-suggest-titles infra/dev/on-server.sh infra/dev/exact-tests.sh zgx-ui 'Suggest titles' 'Suggest titles cancel: no rename before a click' 'Suggest titles cancel: cancel and escape rename nothing' 'Suggest titles cancel: an error says why'`
- [ ] The dialog stays bound to the session it was opened for: switching to another session doesn't move it, a click renames that session; a rename of it in between (by the person) wins: the dialog says it was renamed to the new title and renames nothing — check: `CHECKOUT=zend-suggest-titles infra/dev/on-server.sh infra/dev/exact-tests.sh zgx-ui 'Suggest titles' 'Suggest titles bound: results go to the session it opened for' 'Suggest titles bound: a rename in between wins'`
- [ ] On a real Pi chat (Claude Haiku, two turns of history): `SuggestTitles` returns three valid titles; the raw usage of the fork's first own request (from the primitive, not the normalized event) is present and non-zero, and its cacheRead / (input + cacheRead + cacheWrite) is at least 80%; title and branch unchanged. Real model usage: the script runs only with `--budget-usd` (without it, exit 2, nothing spent) and fails when the measured cost passes it — check: `scripts/live/suggest-titles.sh --budget-usd 0.10`
- [ ] The guides say how to use it: docs/features.md, docs/working-with-agents.md and CHANGELOG.md have a line — check: `grep -qi 'suggest titles' docs/features.md && grep -qi 'suggest titles' docs/working-with-agents.md && grep -qi 'suggest titles' CHANGELOG.md`
- [ ] In the owner's installed Zend: right click on a real Pi session, Suggest titles…, three titles about the whole session, one click renames it, the branch chip is unchanged; a Claude Code session has no entry — accepted:

## Test contracts

What each named test asserts (the step's child writes them so; a reviewer checks the test against this line).

Engine (scripted fake Pi; "no fork" = the fake recorded no launch):
- `reply_three_titles`: reply `["Alpha Beta","Gamma Delta","Epsilon Zeta"]` → exactly those three, in order; one fork launched; its one user message starts with the titles instruction; its input holds the chat's earlier turns.
- `tests::validate_rules`: accepts 1 and 60 characters; rejects 61, empty, two lines, duplicates by case or spaces, the current title.
- `tests::parse_*`: a JSON array, an array in a ```json fence, `1.`-numbered lines and `-`-bulleted lines each give the three titles; prose without a list gives none.
- `retry_once_then_ok`: replies [two titles, three good] → the three good; two forks; the second instruction names why the first was refused.
- `retry_twice_bad_errors`: replies [bad, bad] → an error naming the reason; two forks; no titles.
- `changes_nothing_on_*`: title and number of chat rows read before and after are equal (success; the fake failing; the request cancelled mid-run).
- `pick_keeps_branch`: a chat in a real git worktree on `zend/foo`; suggest, then `renameChat` with the first title → chat title is it, chat branch field `zend/foo`, `git -C <worktree> rev-parse --abbrev-ref HEAD` = `zend/foo`, `git branch --list` unchanged (no branch named after the title).
- `auto_title_skips_picked`: after the pick, the auto titler run for that chat leaves the picked title.
- `refused_*`: each is refused with its reason text and no fork; `refused_busy` while a first request runs; `refused_other_device` for a chat whose host is another device, reason "on another device".
- `available_runs_nothing`: available on a forkable chat → ok; on each refused case → that case's reason; no fork in any.

UI (fake host; the menu opened by a secondary click on the row; "dialog" = its node in the tree):
- `menu: pi row has it after Rename`: the menu tree has `role:menuitem "Suggest titles…"` directly after Rename's item.
- `menu: claude and codex rows have none`: neither row's menu has the item.
- `menu: refused is disabled with the reason`: after the pointer entered the row and the fake refused, the item is disabled and the reason's text is under its name.
- `menu: another device is disabled`: a session hosted on another device: the item is disabled with "on another device"; no availability call recorded.
- `menu: unanswered opens and shows the refusal`: the fake answers nothing before the menu opens; the item is enabled; choosing it, the dialog shows the refusal's reason and no rows.
- `pick: progress then three rows`: while the fake holds the reply, the dialog shows the progress line; after, exactly three title rows with the fake's titles.
- `pick: a click renames and closes`: one `sessions.rename { id, title }` recorded with the clicked title; no other `sessions.*` mutation; no dialog in the tree.
- `pick: regenerate replaces`: two suggest calls; the rows show the second answer's three.
- `cancel: no rename before a click`: rows shown, zero rename calls, the row's title unchanged.
- `cancel: cancel and escape rename nothing`: each closes the dialog; zero rename calls; a running request gets its cancel call.
- `cancel: an error says why`: the fake errors; the dialog shows the reason and a Try again button that asks again.
- `bound: results go to the session it opened for`: opened for A, B selected before the reply; the dialog names A; a click renames A (the call's id is A's).
- `bound: a rename in between wins`: opened for A; A renamed to "Mine" before the click; the dialog says it was renamed to "Mine"; a click renames nothing (zero rename calls).

## Decisions

- D1 Built into Zend's session menu (screens/shell/sidebar.luau `menu`), not a plugin: plugin session-menu items (`zend.menu { kind = "session" }`) are one static list, with no per-session hide or disable. Rejected: a plugin (needs an SDK change; shows under the plugin's heading at the menu's end).
- D2 Generation: improve-prompt's hidden native fork primitive as that plan specifies it (no fallback, a private unindexed session cleaned through child shutdown, no write-capable authority, raw usage of the fork's first own request). This plan relies on it and doesn't specify it again; it calls the run (source chat + one instruction → plain text and that raw usage) and the availability answer.
- D3 Engine RPC methods `SuggestTitles` and `SuggestTitlesAvailable` (crates/rpc/src/lib.rs methods, crates/engine/src/rpc.rs, logic in crates/engine/src/suggest_titles.rs), local chats only: a chat hosted on another device is refused ("on another device"), as Improve prompt refuses remote sources. Not forwardable, no peer-scope row (an auth change: an option for the owner at Gate 2). Not an MCP tool or plugin call.
- D4 The engine never renames: it returns titles; the rename is the window's `sessions.rename` → Mutate `renameChat` (title only, no branch). Auto titles skip a named chat (titles.rs).
- D5 The instruction asks for a JSON array of three titles about the whole session as it stands now, in the session's main language, 2 to 7 words, at most 60 characters, no quotes or end punctuation, each from another angle (the goal, the result, a short name). Parsing lenient, validation strict, one retry with the reason, then an error. Over 60 characters is a bad title, not cut.
- D6 Availability: the window asks `SuggestTitlesAvailable` when the pointer enters a Pi session's row and again when that chat's status changes, and keeps the answer per chat; the menu, built as it opens, reads it: refused → disabled with the reason; another device → disabled without asking; no answer yet → enabled, and the dialog shows a refusal (nothing ran). This softens "disabled with the reason" for a menu opened before the answer. Rejected: waiting before opening the menu (a delay on every right click); a field on the chat row (a workspace schema change).
- D7 The dialog: one per window (as the rename dialog), titled "Suggested titles" with the current title under it, a progress line, then three rows; a click applies and closes; Regenerate; Cancel and Escape close and cancel. Bound to the chat it opened for (its id kept, not the selection). The title at opening is kept; if the session's title differs when the reply comes or at the click, the person renamed it: the dialog says so and renames nothing. Rejected: a submenu (entries are needed as the menu opens; the fork takes seconds); applying the first title; an edit field per title (Rename does that).
- D8 The UI waits for feat/projects-view to merge (it rewrites ds/sidebar.luau and screens/shell/sidebar.luau); this branch merges main then. The engine part waits only for improve-prompt's primitive.

## Plan

- [ ] 1. Base: improve-prompt's on-server.sh and hidden fork primitive on feat/improve-prompt; merge feat/improve-prompt into this branch — doer: self
- [ ] 2. infra/dev/exact-tests.sh (see How the checks run) with a self-check: a missing nextest name and a zgx filter with zero matches each exit 1, an existing passing test exits 0; the zgx mode is tried after step 5 — doer: child (haiku, high), CHECKOUT zend-suggest-titles-2
- [ ] 3. Engine: suggest_titles.rs (D5), `SuggestTitles` and `SuggestTitlesAvailable` (methods, rpc.rs dispatch, refusals D3 incl. another device, one request per chat), fake-pi-rpc.py answering from a scripted reply list; the engine tests of the contracts above — doer: child (sonnet, high), CHECKOUT zend-suggest-titles-3 — check: promises 1-5; blocked by 1, 2
- [ ] 4. scripts/live/suggest-titles.sh on the setup of improve-prompt's live cache script (stand-in engine, laptop Pi login, Haiku), `--budget-usd` required; prints the three titles, the raw first-request usage, the cache share, the cost and seconds — doer: child (sonnet, high) — check: promise 10; blocked by 3
- [ ] 5. Base: feat/projects-view merged into main; merge main into this branch (zgx.sh, the new sidebar) — doer: self
- [ ] 6. Window: host actions `sessions.suggest_titles`, `sessions.suggest_titles_available`, its cancel (apps/zgx/src/sessions.rs), account/sessions.luau, the menu entry (D1, D6) in screens/shell/sidebar.luau `menu`, the dialog screens/shell/title_picker.luau (D7), locale strings; the fixture and the UI tests of the contracts above — doer: child (sonnet, high), CHECKOUT zend-suggest-titles-6 — check: promises 6-9; blocked by 3, 5
- [ ] 7. Docs: docs/features.md, docs/working-with-agents.md (session menu), CHANGELOG.md — doer: child (haiku, high) — check: promise 11
- [ ] 8. Review: Claude wrote it, so gpt-6.2-sol reviews; step 3 also by Opus (runs a model on a session) — doer: child
- [ ] 9. Owner: install the build, look (promise 12) — doer: self

Non-goals: sessions hosted on another device (refused, "on another device"; forwarding with a peer-scope row is the owner's option); renaming the worktree branch; applying a title without a click; non-Pi sessions; a fallback without a native fork; another (cheaper) model for the fork; an MCP tool or plugin API for suggestions; editing a suggestion in the dialog (Rename does that); suggestions anywhere but the session menu.

## Lessons

<!-- what this generation learned, one line each, ending " — check: `<cmd>`" or " — no check: <reason>" -->

## Feedback

<!-- the owner's words at close, if they give any -->

## Receipts

<!-- - yes to the proposal at <sha>: owner, <date>: "<words>" -->

## Where it stands

Planned 2026-11-30, revised the same day after the orchestrator's review findings (remote out, exact tests, primitive relied on, bound dialog); proposal not yet shown to the owner. Blocked on feat/improve-prompt's primitive (engine) and feat/projects-view's merge (UI).
