# Right-clicking a Pi session offers "Suggest titles…": a hidden native fork of the session proposes three titles, and the one the owner clicks renames the session (never its branch)

Ticket: none · Branch: feat/suggest-titles
Review: yes
Follows: builds on feat/improve-prompt (its step 3, the hidden native fork, is this generation's base; not yet built) · Why now: the owner, 2026-11-30: "Wenn ich Rechtsklick mache auf eine Session, will ich das anhand von der gesamten Session ... eine Überschrift ... dass das nicht einfach automatisch ersetzt wird, sondern dass du ... drei verschiedene Optionen kriegst zur Auswahl ... und dann halt eben anklicken kannst, welches von denen du haben willst."

Checks run on the build server through `infra/dev/on-server.sh` (committed HEAD only; it comes with feat/improve-prompt step 1). `infra/dev/zgx-ui.sh <filter> <min>` comes with feat/projects-view step 1 (on main once that merges) and exits 0 only when nothing fails and at least <min> tests ran. Engine checks use `--no-tests=fail`. UI tests are named `Suggest titles <topic>: …`.

## Done when

- [ ] Suggesting titles for a Pi session (engine RPC `SuggestTitles { chatId }`) runs one hidden native fork of the whole session (improve-prompt's primitive) with the titles instruction and returns exactly three titles: distinct (case and spaces ignored), each one line of 1 to 60 characters, none equal to the current title — check: `CHECKOUT=zend-suggest-titles infra/dev/on-server.sh cargo nextest run --no-fail-fast --no-tests=fail -p zend-engine -E 'test(/suggest_titles::reply/)'`
- [ ] A reply in another shape still yields three titles or an error, never fewer: a JSON array, one in a code fence, and numbered or bulleted lines are read; a reply with fewer than three valid distinct titles (too long, empty, duplicates, prose) is asked again once in a fresh hidden fork, and a second bad reply is an error that says why — check: `CHECKOUT=zend-suggest-titles infra/dev/on-server.sh cargo nextest run --no-fail-fast --no-tests=fail -p zend-engine -E 'test(/suggest_titles::(tests::)?(parse|retry)/)'`
- [ ] Nothing is replaced automatically: `SuggestTitles` only returns titles; after a success, a refusal, an error and a cancel the session's title is as before, and the hidden fork left no chat row — check: `CHECKOUT=zend-suggest-titles infra/dev/on-server.sh cargo nextest run --no-fail-fast --no-tests=fail -p zend-engine -E 'test(/suggest_titles::changes_nothing/)'`
- [ ] A picked title renames only the session: renaming a session on a `zend/<name>` worktree branch to a suggested title (Mutate `renameChat`, as the window does) leaves the chat's branch field and the worktree's git branch as they were; auto titles never overwrite it (they skip a named chat) — check: `CHECKOUT=zend-suggest-titles infra/dev/on-server.sh cargo nextest run --no-fail-fast --no-tests=fail -p zend-engine -E 'test(/suggest_titles::keeps_branch/)'`
- [ ] Where a native fork is impossible (not Pi, provider switched, rewound or moved, no finished turn, chat unknown, a suggestion for it already running) `SuggestTitles` is refused with the primitive's reason and nothing runs; `SuggestTitlesAvailable { chatId }` answers the same without running — check: `CHECKOUT=zend-suggest-titles infra/dev/on-server.sh cargo nextest run --no-fail-fast --no-tests=fail -p zend-engine -E 'test(/suggest_titles::refused/)'`
- [ ] A session hosted on another device (the AI server) is suggested for there: both methods carry `targetDeviceId`, are forwarded to the host engine, and a paired server allows them only under `full` (as `ForkSideChat`, `RewindChat`) — check: `CHECKOUT=zend-suggest-titles infra/dev/on-server.sh cargo nextest run --no-fail-fast --no-tests=fail -p zend-engine -E 'test(/suggest_titles::forward/)'` && `grep -q 'SUGGEST_TITLES' crates/rpc/src/peer_scope.rs`
- [ ] The session menu (a right click on a session's row, and the same menu on side-chat rows and tabs) has "Suggest titles…" after Rename for a Pi session, not for a Claude Code or Codex session; known refused, it is disabled with the reason under its name — check: `CHECKOUT=zend-suggest-titles infra/dev/on-server.sh infra/dev/zgx-ui.sh "Suggest titles menu:" 3`
- [ ] Choosing it opens the picker: a progress line while the fork runs, then the three titles as rows; clicking one renames the session to it (`sessions.rename`, no branch action) and closes the picker; Regenerate asks again and replaces the three — check: `CHECKOUT=zend-suggest-titles infra/dev/on-server.sh infra/dev/zgx-ui.sh "Suggest titles pick:" 3`
- [ ] The picker changes nothing until a click: with the three titles shown no rename has happened; Cancel and Escape close it without a rename and cancel a running request; an error shows its reason and Try again — check: `CHECKOUT=zend-suggest-titles infra/dev/on-server.sh infra/dev/zgx-ui.sh "Suggest titles cancel:" 3`
- [ ] On a real Pi chat (Claude Haiku, two turns of history): `SuggestTitles` returns three valid titles, the fork's first request reads at least 80% of its input from the cache, the title and branch are unchanged; real model usage, a few cents a run — check: `scripts/live/suggest-titles.sh`
- [ ] The guides say how to use it: docs/features.md, docs/working-with-agents.md and CHANGELOG.md have a line — check: `grep -qi 'suggest titles' docs/features.md && grep -qi 'suggest titles' docs/working-with-agents.md && grep -qi 'suggest titles' CHANGELOG.md`
- [ ] In the owner's installed Zend: right click on a real Pi session, Suggest titles…, three titles about the whole session, one click renames it, the branch chip is unchanged; a Claude Code session has no entry — accepted:

## Decisions

- D1 Built into Zend's session menu (screens/shell/sidebar.luau `menu`), not a plugin: plugin session-menu items (`zend.menu { kind = "session" }`) are one static list, with no per-session hide or disable, so "Pi only" and "disabled with the reason" would need a new SDK feature; the menu is Zend's own and every template has it. Rejected: a plugin (needs that SDK change, and shows under the plugin's heading at the menu's end).
- D2 Generation: improve-prompt's hidden native fork, unchanged settings (same model, effort, tools, instructions: the cache). Pi only; no fallback without a native fork (improve-prompt D2). Rejected: a cheap title model on the transcript (owner: the fork; no cache, no full context).
- D3 Engine RPC methods `SuggestTitles` and `SuggestTitlesAvailable` (crates/rpc/src/lib.rs methods, crates/engine/src/rpc.rs, logic in crates/engine/src/suggest_titles.rs), forwardable by `targetDeviceId`, peer scope `full` (beside ForkSideChat; it runs a model on a chat's session and spends usage). Not an MCP tool or plugin call in this generation.
- D4 The engine never renames: it returns titles; the rename is the window's existing `sessions.rename` → Mutate `renameChat` (title only, no branch). A user rename always wins: a pick is a user rename; auto titles skip a named chat (titles.rs).
- D5 The instruction asks for a JSON array of three titles about the whole session as it stands now, in the session's main language, 2 to 7 words each, at most 60 characters, no quotes or end punctuation, each from another angle (the goal, the result, a short name). Parsing is lenient (array, fenced array, numbered or bulleted lines); validation strict (D: promise 1). One retry in a fresh fork with the reason; then an error. Over 60 characters is a bad title, not cut.
- D6 Availability: the window asks `SuggestTitlesAvailable` when the pointer enters a Pi session's row and again when that chat's status changes, and keeps the answer per chat; the menu, built as it opens, reads it: refused → disabled with the reason; no answer yet → enabled, and a refusal then shows in the picker (nothing ran). Rejected: waiting for the answer before opening the menu (a delay on every right click); a field on the chat row (a workspace schema change).
- D7 The picker is a dialog over the window, one per window (as the rename dialog): title "Suggested titles", the current title under it, a progress line, then three rows; a click on a row applies it and closes; Regenerate (new fork, three new titles); Cancel and Escape close and cancel the request. Rejected: a submenu (the menu needs its entries as it opens; the fork takes seconds); applying the first title (the owner: nothing replaced automatically); an edit field per title (Rename exists for that).
- D8 The UI waits for feat/projects-view to merge (it rewrites ds/sidebar.luau and screens/shell/sidebar.luau); this branch merges main then. The engine part waits only for improve-prompt step 3.

## Plan

- [ ] 1. Base: improve-prompt steps 1-3 on feat/improve-prompt; merge feat/improve-prompt into this branch (on-server.sh, the hidden fork primitive) — doer: self
- [ ] 2. Engine: suggest_titles.rs (instruction D5, parse, validate, one retry), `SuggestTitles` and `SuggestTitlesAvailable` (methods, rpc.rs dispatch, forwardable, peer_scope full), one running request per chat; fake-pi-rpc.py answers from a scripted reply list so a test gives a bad reply then a good one; tests in crates/engine/src/suggest_titles.rs (`tests::parse_*`) and crates/engine/tests/it/suggest_titles.rs (reply, retry, changes_nothing, keeps_branch, refused, forward) — doer: child (sonnet, high) — check: promises 1-6; blocked by 1
- [ ] 3. scripts/live/suggest-titles.sh on the setup of improve-prompt's scripts/live/improve-prompt-cache.sh (stand-in engine, laptop Pi login, Haiku): prints the three titles, cacheRead share and seconds; exits 0 when D5 holds, share >= 80%, title and branch unchanged — doer: child (sonnet, high) — check: promise 10; blocked by 2
- [ ] 4. Base: feat/projects-view merged into main; merge main into this branch (zgx-ui.sh, the new sidebar) — doer: self
- [ ] 5. Window: host actions `sessions.suggest_titles` and `sessions.suggest_titles_available` (apps/zgx/src/sessions.rs, with targetDeviceId as rewind_params), account/sessions.luau, the menu entry (D1, D6) in screens/shell/sidebar.luau `menu`, the picker screens/shell/title_picker.luau (D7), locale strings; a fixture of its own with a fake host for both actions; tests apps/zgx/ui/tests/suggest_titles.test.luau (menu, pick, cancel) — doer: child (sonnet, high) — check: promises 7-9; blocked by 2, 4
- [ ] 6. Docs: docs/features.md, docs/working-with-agents.md (session menu), CHANGELOG.md, a row in docs/decisions/README.md for D3 (peer scope) — doer: child (haiku, high) — check: promise 11
- [ ] 7. Review: Claude wrote it, so gpt-6.2-sol reviews; step 2 also by Opus (peer scope, runs a model on a session) — doer: child
- [ ] 8. Owner: install the build, look (promise 12) — doer: self

Non-goals: renaming the worktree branch; applying a title without a click; non-Pi sessions; a fallback without a native fork; another (cheaper) model for the fork; an MCP tool or plugin API for suggestions (backlog if wanted); editing a suggestion in the picker (Rename does that); suggestions anywhere but the session menu.

## Lessons

<!-- what this generation learned, one line each, ending " — check: `<cmd>`" or " — no check: <reason>" -->

## Feedback

<!-- the owner's words at close, if they give any -->

## Receipts

<!-- - yes to the proposal at <sha>: owner, <date>: "<words>" -->

## Where it stands

Planned 2026-11-30; proposal not yet shown to the owner. Blocked on feat/improve-prompt step 3 (engine) and feat/projects-view's merge (UI).
