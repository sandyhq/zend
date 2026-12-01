# Step 4 triage (lead, 2026-12-01)

Reviews: review-primitive-gpt.md (HF*), review-primitive-opus.md (F*, S*). One round; no second review of the fixes (owner's rule), the lead reads the diff and a verify child reruns the checks.

| IDs | Call | What |
|---|---|---|
| HF1, S1 | act | One supervised task owns the busy slot, scope, both Pi processes and cleanup; dropping the caller cancels, never skips the reap; scratch files inside the scope; startup reaps before it removes. Tests: drop during close, cancel during startup (fake Pi that spawns a child: it is gone), restart. |
| HF2 | act | Deadline and cancel cover the whole preparation (instructions, env prepare, update gate); the registry lease is held until Pi is reaped. Test with a held env/update gate. |
| HF3 | act | A short reservation through the session's busy gate from source validation to the immutable snapshot, released before model work. Tests: a source send paused before stream open; one racing the snapshot. |
| HF4, S3 | act | The instruction is literal: refuse (code invalid_instruction) or frame an instruction starting with "/" before Pi sees it; no native-invocation rendering for it. Contract in PROTOCOL.md and ADR 0009. |
| HF5 | act | The bridge awaits the plugin servers' exit after discovery (bounded kill+reap) and Pi gets the prompt only after a discovery-success handshake. Tests: slow exit, failing tools/list. |
| HF6, F7 | act | Scope created 0700 atomically; startup cleanup skips a symlinked hidden-forks. Test under umask 022. |
| HF7 | act | available() shares run()'s preflight (registry resolution, Busy after validation), reads the tool list without a scope, opens the source doc passively. Test: attached-but-failing MCP. |
| HF8, S2 | act | Per-process: no compaction and no auto-retry in the fork (CLI flags or env only, never the owner's settings); a snapshot that would need compaction is refused (code too_big). Usage = the prompt's request only, documented. |
| HF9 | act (separate child) | Offline proof of the cache prefix: a real Pi (the build server's) through the engine's HiddenForkProbe against a local fake provider that records requests; normal turn vs hidden fork: same system prompt, same tools, history a byte prefix; one request; no tool run. Plus P2 asserts no new doc and no child event. |
| F2, F3 | act | Second barrier in the engine: the first ToolCall event fails the run (code tool_attempted), kills Pi, returns no text. Version gate: backlog (the engine barrier closes it fail-safe; rerunning pi-tool-block on Pi updates is ops, step 7/11). |
| F1 | act part, owner part | Now: env ZEND_HIDDEN_FORK=1 on the fork and the limit stated in ADR 0009 and features.md ("your extensions' own hooks still run"). Owner asked: whether sandy-context (owner's repo) should skip its writes and historian under the marker. Loading the extensions stays: without them the tool list changes and the cache is lost. |
| F4 | step 7 | improve_prompt only on the chat the window shows (or with messages.read); in step 7's brief and consent words. |
| F5 | act | Global cap of 3 running hidden forks, busy beyond it; cap on the source session size (refuse too_big over 20 MB). |
| F6 | act | Clamp timeout ≤ 600 s, max_bytes ≤ 1 MiB, saturating adds. |
| F8 | act | Reword the probe's doc line. |
| S4 | act | Confirm the instance lock is taken before HiddenForks::new sweeps; fix order if not. |
| cache key (GPT suspected) | live check | Pi's new session id as OpenAI's prompt_cache_key: measured in P6 (live, budget). Anthropic is the owner's provider. |
