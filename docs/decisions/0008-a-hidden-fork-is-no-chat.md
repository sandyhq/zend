# ADR 0008: A hidden fork is no chat, and reads Zend's tools in the engine

- Status: Accepted
- Date: 2026-12-01

## Context

Improve prompt (and after it Suggest titles) asks a chat's own model one question with the chat's whole context: rewrite this draft, name this chat. Asked as a fresh request it pays for the whole history again and waits for it. Asked on a copy of the chat's Pi session, with the same system prompt and tool list, the provider's cache of that chat serves the history. The question must leave nothing: no chat, no turn in the source, no session-index entry, no file beside the source's session, no running process, no token, and nothing it may write.

## Decision

`crates/engine/src/hidden_fork.rs`, `HiddenForks` on `EngineCore`:

- **No chat.** A run goes through the harness registry, as titles do, never through the workspace: no row, doc, child event or sidebar entry exists to hide. It owns a private scope, `<data>/hidden-forks/<uuid>/`, which holds Pi's copy, its cut, its session folder and Zend's tool list. The run holds a lease the harness keeps until its Pi is reaped; the scope is removed once that lease is free, on every way out (reply, error, timeout, cancel, a dropped future), and scopes a killed engine left go when the next one starts.
- **Strict.** `NativeFork { strict: true, hidden: Some(HiddenRun { scope, zend_tools }) }`: a copy, cut or reopen that fails is the run's error; nothing is submitted, and there is no history-as-prompt fallback.
- **Same prefix.** The request is the chat's next turn: its model, reasoning and model options from the chat row, the plugins' instructions for the chat, the plugins' native MCP servers, and the host's spawn env (`prepare_run`). The cwd is the one the source's Pi session recorded.
- **Zend's tools, read here.** The engine reads the instructions and tool list a run of that chat would be given (the same Origin: chat, device, side chats only, waits) from its own MCP endpoint, over loopback, with a grant of its own that is dropped once read. It writes them to `zend-tools.json` in the scope. Pi's bridge registers them from that file with an `execute` that refuses. The fork holds no Zend token and starts no Zend server. Where a run would get the stdio server instead (an IPC port, no endpoint), the list can't be read in-process, and the chat is refused (`no_tool_list`).
- **Refusals before anything runs.** `available(chat)` and `run` refuse with the same reason: `unknown_chat`, `remote_unpaired`, `not_pi`, `sandboxed`, `source_running`, `no_turn`, `provider_switched`, `rewound`, `not_native`, `no_session`, `peer_confined`, `no_tool_list`. The source is cut after its last complete reply.
- **One per chat.** A second run on a chat while one runs is `Busy`; `cancel(chat)` ends it.
- **Raw usage.** The usage returned is the fork's first own request as Pi wrote it in the scope's session file (`input`, `cacheRead`, `cacheWrite`), read after Pi has shut down. The normalized usage event folds cache into input.
- **Bytes.** A reply longer than `max_bytes` is `TooLong { bytes }`, never cut.
- **Probe.** `HiddenForkProbe` returns text, usage and time for measurement. It is for this device's owner only (local caller; peer scope Never; not agent-allowed; local-only), and only when the engine started with `ZEND_HIDDEN_FORK_PROBE=1`.

Rejected:
- A hidden chat (a row flagged hidden). Every reader of chats would have to skip it: sidebar, child events, sync, search, peers. One missed reader shows it.
- Calling `zend_mcp::jsonrpc::handle_request` in-process. It is private to crates/mcp, and the plan kept that crate unchanged. The endpoint serves the same function for the same Origin.
- Starting Zend's MCP server for the fork. That would put a token and a process in it, with every tool live.
- A fallback to a fresh request with the history in front. It costs the whole uncached request the feature exists to avoid.

## Consequences

- Suggest titles calls `run` with its own instruction and no new engine code.
- A chat whose runs get the stdio Zend server (an engine with no endpoint) can't be forked hidden.
- The remote slice (forwarding to a paired server) routes inside `HiddenForks` with the same signature; `HiddenForkError::Unreachable` exists for it already.
