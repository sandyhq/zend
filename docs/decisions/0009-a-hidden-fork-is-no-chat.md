# ADR 0009: A hidden fork is no chat, and reads Zend's tools in the engine

- Status: Accepted
- Date: 2026-12-01

## Context

Improve prompt (and after it Suggest titles) asks a chat's own model one question with the chat's whole context: rewrite this draft, name this chat. Asked as a fresh request it pays for the whole history again and waits for it. Asked on a copy of the chat's Pi session, with the same system prompt and tool list, the provider's cache of that chat serves the history. The question must leave nothing: no chat, no turn in the source, no session-index entry, no file beside the source's session, no running process, no token, and nothing it may write.

## Decision

`crates/engine/src/hidden_fork.rs`, `HiddenForks` on `EngineCore`:

- **No chat.** A run goes through the harness registry, as titles do, never through the workspace: no row, doc, child event or sidebar entry exists to hide. It owns a private scope, `<data>/hidden-forks/<uuid>/` (mode 0700, made with no symlink followed), which holds a snapshot of the source's session file (copied while the chat's gate is held), Pi's copy, its cut, its session folder, Pi's scratch files and Zend's tool list. One supervised task owns the run: the busy slot, the scope, every Pi process and the cleanup. A dropped caller cancels it but never skips the reap: the slot and the scope go only once Pi and what it started are gone. Scopes a killed engine left go when the next one starts, after the harness's sweep of orphaned agent processes (under the data folder's lock).
- **Strict.** `NativeFork { strict: true, hidden: Some(HiddenRun { scope, zend_tools }) }`: a copy, cut or reopen that fails is the run's error; nothing is submitted, and there is no history-as-prompt fallback.
- **Same prefix.** The request is the chat's next turn: its model, reasoning and model options from the chat row, the plugins' instructions for the chat, the plugins' native MCP servers, and the host's spawn env (`prepare_run`). The cwd is the one the source's Pi session recorded.
- **Zend's tools, read here.** The engine reads the instructions and tool list a run of that chat would be given (the same Origin: chat, device, side chats only, waits) from its own MCP endpoint, over loopback, with a grant of its own that is dropped once read. It writes them to `zend-tools.json` in the scope. Pi's bridge registers them from that file with an `execute` that refuses. The fork holds no Zend token and starts no Zend server. Where a run would get the stdio server instead (an IPC port, no endpoint), the list can't be read in-process, and the chat is refused (`no_tool_list`).
- **Refusals before anything runs.** `available(chat)` and `run` refuse with the same reason, from the same `preflight`: `unknown_chat`, `remote_unpaired`, `not_pi`, `sandboxed`, `source_running`, `no_turn`, `provider_switched`, `rewound`, `not_native`, `no_session`, `peer_confined`, `no_tool_list`, `too_big` (a source session over 20 MiB), `pi_unavailable`. `run` also refuses `invalid_instruction`. The source is cut after its last complete reply. A send to the source that starts while the fork prepares is refused as `source_running` (the fork holds the chat idle until its snapshot is copied); after that the source runs on.
- **The instruction is literal.** It reaches Pi as the prompt's text, never rendered as a native invocation; one starting with `/` (after white space), which Pi would take as a command, is refused (`invalid_instruction`).
- **One prompt, one answer.** No compaction, no retry and no tool runs in the fork. A compaction Pi starts fails the run as `TooBig` (code `too_big`); a retry fails it as `Failed`; a tool call, even one the guard blocked, fails it as `ToolAttempted` (code `tool_attempted`). The fork's Pi gets `ZEND_HIDDEN_FORK=1` in its environment.
- **One per chat, three at a time.** A second run on a chat while one runs is `Busy`, and so is a fourth while three run on the device; `cancel(chat)` ends it.
- **Limits.** The deadline covers the whole run, preparation included (waiting for the device's run environment or an update of Pi). `timeout` is clamped to 600 s and `max_bytes` to 1 MiB.
- **Raw usage.** The usage returned is the fork's first own request as Pi wrote it in the scope's session file (`input`, `cacheRead`, `cacheWrite`), read after Pi has shut down: that prompt's request only, since a fork that would make a second (a retry, a compaction, a tool call) fails. The normalized usage event folds cache into input.
- **Bytes.** A reply longer than `max_bytes` is `TooLong { bytes }`, never cut.
- **Probe.** `HiddenForkProbe` returns text, usage and time for measurement. It is for this device's owner only (local caller; peer scope Never; not agent-allowed; local-only), and only when the engine started with `ZEND_HIDDEN_FORK_PROBE=1`.

Rejected:
- A hidden chat (a row flagged hidden). Every reader of chats would have to skip it: sidebar, child events, sync, search, peers. One missed reader shows it.
- Calling `zend_mcp::jsonrpc::handle_request` in-process. It is private to crates/mcp, and the plan kept that crate unchanged. The endpoint serves the same function for the same Origin.
- Starting Zend's MCP server for the fork. That would put a token and a process in it, with every tool live.
- A fallback to a fresh request with the history in front. It costs the whole uncached request the feature exists to avoid.

## Consequences

Limits:
- **Your extensions' own hooks still run.** The fork loads the owner's Pi extensions, since without them the tool list and the system prompt change and the cache is lost. Their tools never run (the guard blocks every call), but their hooks do: an extension that writes files or calls out at `session_start` or `before_agent_start` does so in the fork too. `ZEND_HIDDEN_FORK=1` lets one skip that; an extension that throws ends the run.
- **Compaction and retry can't be turned off per process in Pi 1.7.0.** Its only switches are `SettingsManager.setCompactionEnabled` (settings-manager.js:659) and `setRetryEnabled` (:710); both call `save()` (:487), which writes the owner's global settings. `applyOverrides` (:402) is used only by main.js:599, for the theme. So the guard cancels `session_before_compact` (agent-session.js:2658-2660 throws "Compaction cancelled" before any summary is made) and aborts every turn after the first, and the harness ends the run on the first `compaction_start` (`too_big`) or `auto_retry_start` (failed) and stops Pi.
- **Overflow is not tested against a real provider.** On a context overflow Pi writes a `context_edit` entry before any extension hook can cancel. It lands only in the scope's copy, and the run fails; the source's file is never written (P2 checks it). That path is reasoned from Pi's code, not run.

Other consequences:

- Suggest titles calls `run` with its own instruction and no new engine code.
- A chat whose runs get the stdio Zend server (an engine with no endpoint) can't be forked hidden.
- The remote slice (forwarding to a paired server) routes inside `HiddenForks` with the same signature; `HiddenForkError::Unreachable` exists for it already.
