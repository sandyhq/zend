# A Pi chat's composer offers "Improve prompt": a hidden native fork of the chat rewrites the draft with its context and cache, shown as a preview to accept, discard or undo

Ticket: none · Branch: feat/improve-prompt
Review: yes
Follows: none · Why now: owner asked 2026-11-30 ("wir brauchen einen 'improve prompt' button …"); research (zend-home-repo plans/improve-prompt/research.md) chose design B: an engine native fork hit 93% cacheRead, a CLI copy 0-18%

## Done when

- [ ] Improving a Pi chat's draft runs a hidden native fork of that chat's Pi session (same model, effort and options as the chat, the chat's tools and instructions, so the same prompt prefix), sends it one fixed instruction plus the draft, and returns the rewritten text; the fork's input holds the chat's earlier turns — check: `CHECKOUT=zend-improve-prompt infra/dev/on-server.sh cargo nextest run --no-fail-fast -p zend-engine -E 'test(/improve_prompt::reply/)'`
- [ ] The hidden fork leaves nothing: no chat row (sidebar, list_chats), no child session or child event, no session file and no session-index entry, after a success, a failure, a timeout and a cancelled request alike — check: `CHECKOUT=zend-improve-prompt infra/dev/on-server.sh cargo nextest run --no-fail-fast -p zend-engine -E 'test(/improve_prompt::leaves_nothing/)'`
- [ ] Where a native fork is impossible (not Pi, provider switched, rewound or moved, no finished turn yet, chat unknown) improving is refused with the reason native_fork gives, and nothing runs; an availability call answers the same without running — check: `CHECKOUT=zend-improve-prompt infra/dev/on-server.sh cargo nextest run --no-fail-fast -p zend-engine -E 'test(/improve_prompt::refused/)'`
- [ ] The fork changes nothing: every tool call it makes is blocked by Zend's Pi extension before it runs (the tool list, hence the prompt prefix, stays the chat's) and ends the run — check: `CHECKOUT=zend-improve-prompt infra/dev/on-server.sh cargo nextest run --no-fail-fast -p zend-harness -E 'test(/improve_prompt_blocks_tools/)'`
- [ ] Cache: on a real Pi chat (two turns of history, then improve), the fork's first request reads at least 80% of its input from the cache (cacheRead / (input + cacheRead + cacheWrite), from the fork's own usage); real model usage, Claude Haiku, a few cents a run — check: `scripts/live/improve-prompt-cache.sh`
- [ ] Plugins can read the draft (`zend.draft()`) and replace it (`zend.compose.replace(text)`) under a permission of their own; a replace is one native undo step, so Ctrl+Z in Zend's own composer brings the text from before it back — check: `CHECKOUT=zend-improve-prompt infra/dev/on-server.sh sh -c 'cd apps/zgx && cargo nextest run --no-fail-fast -p zend-zgx -E "test(/compose_replace/)"'`
- [ ] The improve-prompt plugin (apps/zgx/plugins-dev/improve-prompt), in Zend's shell headless: its row in the Functions slot shows only for a Pi chat; disabled with the refusal's reason when the chat can't be forked; a press shows a strip above the composer with the original and the improved text and Accept / Discard, and the strip stays when the Functions panel closes; Accept replaces the draft and offers Undo, which restores the original; Discard leaves the draft as it was — check: `CHECKOUT=zend-improve-prompt infra/dev/on-server.sh sh -c 'cd apps/zgx && cargo nextest run --no-fail-fast -p zend-zgx -E "test(/improve_prompt/)"'`
- [ ] The guides say how to use it: apps/zgx/docs/plugins.md names `zend.draft`, `zend.compose.replace`, `zend.improve_prompt` and the new permissions; docs/features.md and CHANGELOG.md have a line — check: `grep -q 'zend.compose.replace' apps/zgx/docs/plugins.md && grep -q 'zend.draft' apps/zgx/docs/plugins.md && grep -q 'improve_prompt' apps/zgx/docs/plugins.md && grep -qi 'improve prompt' docs/features.md && grep -qi 'improve prompt' CHANGELOG.md`
- [ ] In the owner's window (template intent-mode, the plugin installed): on a real Pi chat the Functions panel has "Improve prompt"; the strip shows original and improved; Accept replaces, the Undo button and Ctrl+Z each restore the original; in a Claude Code or Codex chat the row is absent — accepted:

## Decisions

- D1 Where the plugin lives: `apps/zgx/plugins-dev/improve-prompt` in zend, next to the other example plugins: not built in, installed by copying (plugins-dev/install.sh), tested headless in Zend's real shell (src/plugins/examples_tests.rs) by this branch's checks. Rejected: a built-in (shipped to everyone, but the Functions slot exists only in the owner's template intent-mode, not in Zend's own composer: it would show nowhere by default); zend-home-repo/config/plugins beside modus (no check of this branch can see it; it can become a copy there after the merge).
- D2 No fallback when a native fork is impossible: the row is disabled and its tooltip gives the reason. Rejected: the history-as-prompt fallback the fork RPC uses (a full uncached request of the whole history: the cost and the wait the feature exists to avoid); a one-shot without context (not what was asked).
- D3 The hidden fork is no chat: the engine runs it through the harness registry as title generation does (titles.rs), never through the workspace's chats, so there is no row, doc or child event to hide. It starts on `native_fork::mark` over the whole transcript, with the source chat's run settings stamped as for its next turn (model, reasoning, model_options, mcp as the source chat, extra_mcp, instructions, env) so the prefix matches. Its kept session file is deleted on every way out (a guard), and the session index never records it.
- D4 Tools stay listed, calls are blocked: changing the tool list would change the prefix and miss the cache. Zend's Pi extension gets a flag (env) that answers every `tool_call` with `{ block: true, terminate: true }`. Pi ignores access modes, so this is the only stop.
- D5 Same model, effort and options as the chat: a different one misses the cache. Timeout 120 s; the reply is plain text, at most 20,000 characters (as compose).
- D6 Plugin API: `zend.draft()` and `zend.compose.replace(text)` under a new permission `draft` ("read and rewrite your message box"); `zend.improve_prompt { chat, draft }` and `zend.improve_prompt_available(chat)` through the agents call (crates/engine/src/plugins/agents.rs) under a new permission `prompts.improve` ("rewrite text with a chat's context and model; spends usage"). The replace goes through screens/chat/store.luau, not ds/composer.luau: the owner's template replaces ds/composer.luau whole.
- D7 The preview strip is placed `before` `#chat-composer` (stable) with its state in `zend.store`, so it outlives the Functions dropdown; the row in the slot only starts the request.

## Plan

- [ ] 1. Bring infra/dev/on-server.sh from feat/voice-recording (cherry-pick ec74712f), which every check here uses — doer: self
- [ ] 2. Harness: the tool-blocking flag in Zend's Pi extension (crates/harness/src/pi/), set by a RunRequest field or env; a test that a run with it blocks a tool call and ends — doer: child (sonnet) — check: promise 4
- [ ] 3. Engine: the hidden fork run (D3, D5), `improve_prompt` and `improve_prompt_available` as an engine RPC method and as plugin agents calls under `prompts.improve`; tests in crates/engine/tests/it/improve_prompt.rs on fake-pi-rpc.py (reply, leaves_nothing, refused); PROTOCOL.md and an ADR in docs/decisions for the hidden fork — doer: child (opus) — check: promises 1-3; blocked by 2
- [ ] 4. Window: `draft` permission, `zend.draft()` read and `zend.compose.replace` action (grants.rs, mod.rs, screens/plugins/init.luau, screens/chat/store.luau, plugins-sdk/zend.luau), Ctrl+Z test in Zend's own composer (apps/zgx/tests/it) — doer: child (sonnet) — check: promise 6
- [ ] 5. The plugin apps/zgx/plugins-dev/improve-prompt (D1, D2, D7) with its tests in examples_tests.rs (a composer fixture with the slot `zend.composer.functions`); README row in plugins-dev — doer: child (sonnet) — check: promise 7; blocked by 3, 4
- [ ] 6. scripts/live/improve-prompt-cache.sh: engine and CLI built on the server (stage), a stand-in engine on the laptop (docs/reference/test-instance.md) with the laptop's Pi and login, a Pi chat on anthropic/claude-haiku-5-5, two turns, then improve; prints cacheRead share and seconds, exits 0 at >= 80% — doer: child (sonnet) — check: promise 5; blocked by 3
- [ ] 7. Docs: plugins.md (permissions table, actions, a section "Rewriting the draft"), docs/features.md, CHANGELOG.md, docs/mcp.md untouched — doer: child (haiku) — check: promise 8
- [ ] 8. Review: Claude wrote it, so gpt-6.2-sol reviews; step 3 also by Opus (risky: runs a model on a chat's session) — doer: child
- [ ] 9. Owner: install the build, copy the plugin, allow it, look (promise 9) — doer: self

Non-goals: a Functions button in Zend's own composer (the slot stays the template's); improving in non-Pi chats; a fallback without a native fork; changing the sidebar, screens/shell or crates/mcp create_chat (feat/projects-view works there); choosing another model for the fork.

## Lessons

<!-- what this generation learned, one line each, ending " — check: `<cmd>`" or " — no check: <reason>" -->

## Feedback

<!-- the owner's words at close, if they give any -->

## Receipts

<!-- - yes to the proposal at <sha>: owner, <date>: "<words>" -->

## Where it stands

Planned 2026-11-30; proposal not yet shown to the owner.
