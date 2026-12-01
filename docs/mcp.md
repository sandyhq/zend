# Zend MCP server

`zend mcp` serves the Model Context Protocol on stdin/stdout and proxies every
tool into the running engine's localhost IPC (`ws://127.0.0.1:$ZEND_IPC_PORT`,
default 27654) — the same `zend_rpc` surface the headed app and `zend sync`
dial. It is a subcommand of the one `zend` binary: no Node runtime, no extra
install, a few MB resident.

Crate: `crates/mcp` (`zend-mcp`). The protocol layer is hand-rolled
(`initialize`, `ping`, `tools/list`, `tools/call`; newline-delimited JSON-RPC
2.0) — the repo already owns JSON-RPC framing for the Codex and ACP drivers and
the stdio tool-server subset is tiny, so no SDK dependency was taken.

## Identity

The engine can inject this server into a harness's MCP config with the
originating chat in the environment:

| Variable                | Meaning                                                  |
| ----------------------- | -------------------------------------------------------- |
| `ZEND_IPC_PORT`        | Engine to proxy (default 27654).                         |
| `ZEND_IPC_TOKEN_FILE`  | The engine's IPC bearer file (see below).                |
| `ZEND_CHAT_ID`         | The chat whose agent spawned this server.                |
| `ZEND_DEVICE_ID`       | That chat's host device.                                 |
| `ZEND_SIDE_CHATS_ONLY` | `1`: the agent has no subagent tools of its own (below). |

`ZEND_SIDE_CHATS_ONLY=1`: the host device turned the provider's native
subagents off (Settings → Providers), so `initialize` tells the agent to
delegate with `create_chats`. Never set for a chat that has a parent, nor
for one whose host doesn't know its parent yet.

### IPC authentication

The IPC port is loopback-only, but loopback is not an identity: any local
process could otherwise drive the engine (start agents, broker Cloud vault
grants). Every engine start that binds the port mints a fresh 32-byte token
and writes it to `{data_dir}/ipc-token` (owner-only `0600`, atomic replace;
on Windows the file inherits `%LOCALAPPDATA%\Zend`'s per-user ACL). The
WebSocket handshake must carry `Authorization: Bearer <token>` (compared in
constant time) and is refused with `401` otherwise; the browser `Origin`
rejection (`403`) still applies on top. In-process (in-memory) transports are
unaffected.

Clients resolve the token at every dial — `$ZEND_IPC_TOKEN`, then the file
named by `$ZEND_IPC_TOKEN_FILE`, then `{ZEND_DATA_DIR or ~/.zend}/ipc-token`
(`zend_rpc::connect_ipc`) — so they follow the rotation across engine
restarts. The engine hands injected servers the file PATH
(`ZEND_IPC_TOKEN_FILE`), never the token itself: Claude receives this env on
its command line (`--mcp-config <inline json>`), which other local users can
read with `ps`. A client run against a different data dir (e.g. a viewport on
a daemon's port) sets `ZEND_IPC_TOKEN_FILE` to the daemon's file.

When `ZEND_CHAT_ID` is set, every `send_message` is prefixed with a
`[Message from Zend chat <title> (<id8>) …]` line so the receiving agent and the
human reading that transcript can tell an agent-to-agent message from a typed
one, and the server refuses to message its own chat. The transcript renders
this routing header as “Message from **chat name**”, keeping the full routing
instructions in the stored prompt for agents.

### Parent links

`create_chat` and each request in `create_chats` accept `kind`:

| Input | Placement |
| --- | --- |
| `kind: "chat"` | Standalone session, visible in the left **Sessions** sidebar; no `parentChatId` is written. |
| `kind: "side"` | Child of the explicit `parent` or origin chat. Requires one of those. |
| Kind omitted, origin or parent supplied | Child, preserving the previous default. |
| Kind omitted, no origin or parent | Standalone, preserving terminal usage. |

`kind: "chat"` with a nonempty `parent`, `kind: "side"` without an origin/parent,
and unknown kinds fail before any writes. Empty `parent` uses the default.
The creation result includes the effective `kind`, `chatId`, `deviceId`,
`project` and `parentChatId`. Kind is derived from the parent; it is not persisted.

Children record `Chat.parent_chat_id` (proto) ⇄ `parentChatId` on the registry
row (`Mutate createChat { parentChatId? }`). Any chat may delegate to any provider.
Delegation is one level deep: a chat that has a parent creates no chats at all,
and a new chat's parent (the origin, or an explicit `parent`) must be top-level.
Standalone sessions have no parent.

`cloud: true` runs the child on a Cloud machine of its own (Codex or Claude
Code), cloning the project's GitHub repository; from a Cloud chat, the parent's
repository. Without it, a child of a Cloud chat shares the parent's machine. A
Cloud machine starts children only for the chat it runs, and sees and manages
only those children (docs/design/cloud-device.md, "Delegation").

For children, `parent` (id, prefix, or title) overrides the origin (`ZEND_CHAT_ID`).
`list_chats { parent }` returns children, and chat summaries carry `parentChatId`.
Rows from older engines read as parentless; a dangling parent id is tolerated.

The left sidebar hides chats that have a parent: `AppState::visible_chats`
(the Sessions list, project tabs, jump slots) and the Archived section both
require `parent_chat_id == None`. Children remain addressable by id, deep
link, and every MCP tool; `list_chats { parent }` is how an orchestrator
finds them.

### Child events

Agents never wait or poll for a child: the engine tells the parent.
**After launching children, end your turn. You will receive a `[Zend event: …]`
message when each settles. Do not call `wait_for_turn`, sleep or poll.**

When a chat with `parentChatId` settles a turn (completed, errored,
interrupted, or waiting for input), the engine hosting it
(`crates/engine/src/child_events.rs`, watching its own `watch_sessions`)
puts one line into the parent:

```text
[Zend event: chat <title> (<id8>) <completed|errored|was interrupted|is waiting for input>. <Last reply: first ~600 chars | It asks: <question> [options] (request <id>; answer with respond_to_input).> Read more: read_chat <id>.]
```

It goes in the way `send_message` mode `auto` does: a working parent is
steered through its live mailbox, a parent at rest starts a turn with it, and a
parent waiting on the person gets it held for that turn's end (`QueueMessage
holdForTurnEnd`). It is a durable chat command (`QueueCommand`), so it is
never lost and never blocks the child. The line is Zend's, not an agent's: it
has no `[Message from Zend chat …]` header and no reply instructions.

Children of one parent that settle within 2 s of the first are told in one
message, one line each (a window fixed from the first line, not reset by later
ones). No agent-visible timer is involved. No event is sent when:

- the parent sent that turn with `wait: true` (`create_chat`/`send_message`):
  the MCP passes `awaitedUntilMs` with its `QueueCommand`/`QueueMessage`,
  the engine records the message id in the child's doc meta
  (`SessionDoc::awaited_sends`), and the first settle of that turn is skipped,
  since the waiter has the reply;
- the child is archived, or the parent is archived or gone;
- the turn was started by an event line (no loops);
- the child's `notify_parent` is off.

After the children's lines, the message names each visual of the parent's
that is still open (it has inputs and the person hasn't sent them), newest
first, so a lead goes on updating it rather than deciding its questions or
asking them again:

```text
Open visual <id> "<title>": <n> entries so far, not sent. Don't decide its questions or ask them again; update it with update_visual.
```

`notify_parent` is a `create_chat`/`create_chats` argument (`Mutate
createChat { notifyParent? }`), kept in the child's doc meta
(`SessionDoc::notify_parent`). When it is not set, it is on for `kind: subagent`
and off for `side` and `chat`. `wait_for_turn` and `wait: true` still work, but
both are discouraged.

### Injection

The host engine stamps this server onto every run it drives
(`RunRequest.mcp`, additive): the same `zend` binary with `args: ["mcp"]`
and the variables above, pointed at the port the engine itself serves
(never a port it lost the bind race for). Each driver spells it in its own
dialect and leaves the user's configured servers alone:

| Harness | Where |
| ------- | ----- |
| Claude  | `--mcp-config <inline json>` (no `--strict-mcp-config`)             |
| ACP (Devin, Grok, Hermes, Antigravity) | `session/new` and `session/load` → `mcpServers: [{name, command, args, env}]` |
| Pi | Per-run `--extension` bridges stdio MCP into Pi tools in the native RPC process |
| OpenCode | Child-only `OPENCODE_CONFIG_CONTENT`: `mcp.zend` on 1.x, `mcp.servers.zend` on 2.x |
| Codex   | `thread/start` config overrides `mcp_servers.zend.{command,args,env}` |
| Cursor  | SDK `Agent.create` / `Agent.resume` → inline `mcpServers.zend`, plus `local.settingSources: ["user", "team", "mdm", "plugins"]` so `~/.cursor/mcp.json` and plugin servers load (not `project`: the SDK skips MCP approvals, so repo-defined servers would run unprompted) |

OpenCode preserves inherited inline configuration and other servers. Its config
shape follows the installed binary's major version. Cursor uses the SDK's
[inline MCP configuration](https://cursor.com/docs/sdk/typescript); OpenCode's
[1.x config layer](https://opencode.ai/docs/config/) and
[2.x MCP format](https://opencode.ai/v2/docs/mcp-servers) differ.
Pi's temporary extension lives only for the native RPC process lifetime;
user settings, extensions, and session arguments remain intact. The bridge
registers `zend_<tool>` tools, propagates cancellation and errors, and closes
the MCP child when the Pi session shuts down.

Title runs never carry it. A run with no served port (embedded engine that
lost the bind) gets no Zend tools rather than a dead server.

### Forks and the session card

`ForkSideChat { chatId, sourceChatId, parentChatId?, messageId?, standalone? }` copies a chat's
history through its latest completed response into a new chat and appends
a `fork` part (a system entry: `sourceChatId`, `sourceTitle`) as the seam;
the transcript draws it as "This chat was forked from <title>". The copy
settles what only the source's runtime could finish: open questions copy
answered, and a spawn chip still `running` in the source copies `failed`
(its `subagentRef` intact). `parentChatId` defaults to the source; a side
chat's own fork button passes its parent so the copy lists as a sibling.
With `standalone: true` (Fork from here in the main session) the copy is a
chat of its own instead: no parent, no kind, `parentChatId` ignored; its
provider is handed the copied history on its first turn, known by its seam
(`fork:<chatId>`), and a retry with the same id and source returns it. The lanes card, under the session card, draws
a chat as a main line with its **side chats** (its children: forks and
`kind: "side"` spawns) and **subagents** (its spawn chips) branching off it,
and opens either in the right pane.

## Tools

Chat status uses the same shared derivation as the sidebar, including OSC 7501
reports from chat-owned terminals. `status` is `working`, `awaitingInput`,
`completed` (an unseen result), `errored`, or `idle`; `sessionStatus` retains the
native execution state. `statusStale` distinguishes expired live reports, and
`terminalActivity` identifies a terminal's input reason or result. Native waits
can return `interrupted`; a lost host is never interpreted as successful
completion. See [agent and terminal status](program-status.md).

Chats are referenced by full id, a unique id prefix, or an exact title.
Projects by id, path, display name, or unique path suffix. Devices by id or
name (default: the local engine's device).

| Tool               | Engine calls                                              |
| ------------------ | --------------------------------------------------------- |
| `whoami`           | `LocalDevice`, `EngineInfo`, origin chat summary          |
| `list_devices`     | `WatchDevices` snapshot                                   |
| `list_projects`    | `WatchSpaces` snapshot                                    |
| `list_harnesses`   | `ListHarnesses` + `ListAgentAccounts` (`targetDeviceId?`) |
| `list_models`      | `ListModels {harness, targetDeviceId?}`                                    |
| `list_chats`       | `WatchChats` + `WatchSessions` snapshots (status merged)  |
| `get_chat`         | above + `WatchDocMessages` opening frame (pending input)  |
| `create_chat`      | `Mutate createChat` (+ `renameChat`; optional first send) |
| `create_chats`     | Concurrent `create_chat` requests with per-request results |
| `send_messages`    | Concurrent `send_message` requests with per-request results |
| `read_chat`        | `WatchDocMessages` opening `reset` frame, rendered        |
| `send_message`     | `QueueCommand` Run / Steer, or `QueueMessage`             |
| `wait_for_turn`    | `WatchSessions` until the chat settles (discouraged: see "Child events") |
| `interrupt_chat`   | `QueueCommand` Interrupt                                  |
| `respond_to_input` | `QueueCommand` RespondInput                               |
| `archive_chat`     | `Mutate setChatArchived`                                  |
| `show_visual`      | `PublishVisual {chatId, title, script, assets}` (origin chat only; assets base64 by name, read by the MCP server from the agent's cwd) |
| `update_visual`    | `UpdateVisual {chatId, id, script, title?, assets?}` (origin chat only, its own visuals only) |
| `read_visual`      | `ReadVisual {chatId, id}` (origin chat only, its own visuals only) |
| `show_image`       | `PublishImage {chatId, name, data}` (origin chat only; the file base64, read by the MCP server from the agent's cwd) |

Watch streams are the engine's only read surface (there is no one-shot "get
transcript" RPC); a snapshot is "subscribe, take the first item, drop" — drop
cancels server-side, exactly what the sidebar does on attach.

`send_message` mode `auto` starts idle chats and steers working chats through
their live mailbox without interrupting tools or child processes. Providers
consume it at their next supported input boundary. Only explicit `queue` mode
creates a held queue row. `awaitingInput` refuses and points at
`respond_to_input`. Quiet, long-running turns still receive steering; the host
falls back to starting a turn if the live runtime has already exited.

Claude uses `priority: "next"` and confirms consumption through replayed user
messages. Cursor uses the SDK's native `Run.steer`, waits for active tools to
finish, and retains input until its delivery acknowledgment. New injections do
not wait for earlier delivery acknowledgments; that wait serializes responses
even when the SDK reports a single active turn. These are mid-turn
paths; they do not terminate the harness process. Adapters that only accept input
between turns are labeled **Send next** in the composer.

The opt-in `steering_live` engine test checks a rapid burst, foreground and
background process survival, retained context, exactly-once effects, and ordered
normal queue delivery. For Claude, Cursor and Codex it additionally requires the
burst to finish within the original turn. Set `ZEND_TEST_BURST=6` to reproduce a
six-message burst; select an inexpensive model with `ZEND_TEST_MODEL` and the
harness with `ZEND_TEST_HARNESS`. Codex is checked for child survival during
the active tool: its runtime cleans up background jobs on normal tool completion
even without steering. Other providers also check a job that outlives that tool.

For conversational redirection, run `cargo run -p zend-harness --example
cursor_steering_probe -- gemini-3-flash`. It sends six bare digits during streamed
prose and requires only the latest requested answer. Counting turn completions
alone cannot distinguish real steering from serial responses inside one run.

`wait_for_turn` after a send is edge-triggered on the `Session` row captured
before the send: it returns on a new `last_completed_turn`, an
`awaitingInput`/`errored` stamp newer than the baseline, or a working→idle
edge. A brand-new chat has no session row until the host picks the run up, so
the wait keeps waiting in that case rather than reporting the unstarted run as
done (this was the one bug the first live run found).

### Plugin tools

For building and trying Zend plugins. How they fit together, with examples:
[plugins.md](../apps/zgx/docs/plugins.md), section "The loop". Each tool's
description says what it takes.

| Tool                | Does                                                                 | CLI                                  |
| ------------------- | -------------------------------------------------------------------- | ------------------------------------ |
| `create_plugin`     | Makes a plugin folder, signed as the person's                        |                                      |
| `list_plugins`      | Plugins on this device, with status                                  | `zend plugin list`                   |
| `plugin_status`     | Status, places, Settings row, last log lines; with `snapshot` a PNG, with `page` of one of its pages; `preview` asks its preview | |
| `plugin_logs`       | What it printed and what failed, with tracebacks (`since`, `preview`) | `zend plugin logs <id> [--follow]`   |
| `check_plugin`      | Luau syntax and types (luau-lsp), per file and line                  | `zend plugin check <id or folder>`   |
| `preview_plugin`    | Runs a folder in a Zend of its own, offscreen; `in_window` runs it in the person's window with Keep / Revert; `stop` ends it | `zend plugin preview <folder>` |
| `plugin_input`      | Click, hover or set kept values in a preview                         |                                      |
| `describe_elements` | Where a plugin can place its nodes                                   |                                      |
| `install_plugin`, `update_plugin`, `export_plugin` | Install from a file or link, check for a newer version, save as a signed file | `zend plugin export <id>` |

Keeping a preview and allowing a plugin are the person's alone, in Zend's
window; no tool does either.

### Visual replies

`show_visual` is listed only when `ZEND_CHAT_ID` is set: it shows an
interactive visual (chart, table, dashboard, diagram, simulation, 3D view)
inline in the calling chat, above the agent's final reply. A visual is a Luau
script, not a web page. The script builds its data and state once and returns a
view function; the view returns a tree of `ui.*` nodes (rows, columns, grids,
text, stats, tables, charts, tabs, toggles, sliders, buttons, links, 2D
canvases, 3D scenes, and GPU shaders). Controls call the script's handlers, and Zend renders
the view again.

`crates/visual` (`zend-visual`) is the runtime. Scripts run in a Luau sandbox
with only the `string`, `table`, `math`, `utf8` and `bit32` libraries (no I/O,
network, or `require`), a 64 MB memory cap, and a time budget per call (250 ms
for setup, renders and handlers, 60 ms per canvas or scene frame), so a runaway
script fails with an error instead of freezing the app. `math.random` is
reseeded from the visual's id before every call, so random data is identical on
every render and device. The style rules are the API rather than advice: colors
are theme tokens (`text`, `muted`, `faint`, `accent`, `on-accent`, `success`,
`warning`, `danger`, `border`, `chart1`…`chart6`), text sizes are steps on the
transcript's type scale, the font is always the interface font, and layout nodes
have no fill, border, shadow, padding, or font props; using one is an error that
names the rule. 3D scenes render on the GPU (`zend-visual-gpu`: physically
based materials, shadows, glass with dispersion, glTF models, textures,
environment maps, sprites and bloom), with the runtime's software rasterizer
(`raster.rs`) as the fallback where there's no GPU: Zend frames an orbit
camera on the geometry and draws it into one transparent image. A visual's
files (`assets`: at most 16, 8 MB each, 10 MB together) are stored beside its
script as `{id}-asset-{name}` with an `{id}-assets.json` list, and travel to
other devices like attachments. `ui.image` shows one of them (PNG, JPEG or
WebP) by name; the check refuses a name that isn't there or a file that isn't a
picture, and the zgx window decodes the bytes it already holds for the visual
(`visuals.picture`), so nothing is fetched. `ui.shader` takes Shadertoy-style GLSL
(`mainImage`, `iResolution`, `iTime`, `iMouse`, plus `iCamera` for an orbit
camera, named float inputs bound to the script's state, `iNoise`, and up to four
Shadertoy-style buffer passes read as `iChannel0`-`3`, with feedback from their
own previous frame); `zend_visual::shader` wraps each pass in a GLSL 4.50
program and validates it with naga, so a compile error reaches the agent with
its pass and line. A shader composites onto the chat by `blend` (`alpha`,
`light` for emitted light where black is clear, or `opaque`) with optional
bloom, so it never sits in a black box.

The engine runs every script before showing it (`zend_visual::check`: setup,
the first render, every canvas and scene draw, then each tab, toggle, slider
end, and button once) and returns the first error with its line, so the agent
fixes it before the reader sees anything. A passing script is stored in uploads
(`{id}-visual.luau`) and a `visual` doc part is folded into the chat's live turn
through the run's engine event channel; with no live turn on this device the
call fails and nothing is stored. The doc carries only the path and title, so
clients read the script with `ReadAttachmentChunk` like any attachment; old
clients see an empty part.

The desktop (`crates/ui/src/visuals.rs`) renders the tree with the transcript's
own GPUI elements: markdown's table treatment, the settings tab, switch, and
button idioms, canvases as GPUI paths and shaped text in theme colors, and
scenes and shaders as images. Shaders run offscreen on the GPU through wgpu
(`crates/visual-gpu`, one shared device, pipelines cached by source) and are
read back like a scene's image. Nothing foreign is hosted, so a visual scrolls, clips, blurs under
the glass composer, and takes input like any other row, identically on Linux,
macOS, and Windows, and it follows theme, appearance, and text-size changes
without rerunning the script.

### Updating a visual and reading its entries

`show_visual` returns the visual's `id`. The visual's named inputs (`ui.field`,
`ui.area`, `ui.check`, `ui.checklist`, `ui.choice`, `ui.select`, `ui.number`,
`ui.items`, `ui.rows`) keep what the
person enters as their *entries*: the window saves them beside the script
(`SaveVisualEntries`, `{id}-entries.json`). The engine keeps a meta file
beside it too (`{id}-visual-meta.json`: the chat that showed it, its title,
its update count `rev`, its inputs, and `sent`; crates/engine
`live_visuals.rs`).

- `update_visual {id, script, title?, assets?}` replaces the script in place:
  the same id, the same spot in the transcript. The engine checks the script as
  `show_visual` does (a broken one changes nothing), swaps it over the entries
  the way the window does (`zend_visual::Visual::swap`), rewrites the script at
  the same path and raises the visual part's `rev`. Each window holding it
  reads it again when that grows (apps/zgx `visuals.rs` `seen_rev`). Entries
  stay by input name, whatever the new script's `value` says; an input new with
  the script is marked `new` until the person touches it; a dropped input's
  entry is kept and comes back with its name. The reply lists `added`,
  `droppedWithEntries`, the inputs with each one's `entry`, and `entries`.
- `read_visual {id}` returns the inputs, the entries, `open` (it has inputs and
  is neither sent nor dismissed), `sent`, `dismissed` and `state` (`open`,
  `sent`, `dismissed`, or `shown` for one without inputs).
- Only the chat that showed a visual may update or read it. While a visual of
  the chat is open, `show_visual` with its title is refused and names
  `update_visual`.
- The entries are the person's draft: read-only for the agent (there is no
  tool to write one), and not answers until `sent` is true. The tool
  descriptions and every reply say so.
- `sent` is the window's to set: `MarkVisualSent {path, sent}` when the person
  sends a message holding the visual's answers (`path` is the script's, as the
  part names it). It is not an agent method. It also marks the transcript's
  visual part `sent` (zend-doc `mark_visual_part_state`), so every window
  shows it answered and stops pinning it above the composer.
- `dismissed` is the window's too: `MarkVisualSent {path, dismissed: true}`
  when the person closes the pinned visual with its × and sends nothing. Not
  sent (a later send makes it `sent`; a dismissal of one sent changes
  nothing); the part says `dismissed` ("Closed without answers"). The next
  prompt into the chat, a new turn's or a steer into the running one, carries
  one line per dismissed visual, once, to the agent only (the transcript keeps
  the person's words): `[Zend: visual "<title>" (<id>) was closed without
  answers]`.
- While a visual of a parent is open, each child event it gets ends with a
  line per open visual, newest first ("Child events"):
  `Open visual <id> "<title>": <n> entries so far, not sent. Don't decide its
  questions or ask them again; update it with update_visual.` The server's
  instructions say the same.

### Image replies

`show_image {path}` is listed under the same condition: it shows an image file
(a screenshot, a rendered PNG) inline in the calling chat as the same `image`
doc part Codex's generated images use, so every client already renders it
(the desktop's image row with its lightbox, iOS's image row). The MCP server
reads the file from the agent's working directory with the agent's own access
(at most 10 MB) and sends it base64 in `PublishImage {chatId, name, data}`. The
engine refuses anything but a PNG, JPEG, WebP, or GIF the desktop can preview
(at most 4096 pixels on a side, read from the header), stores it in uploads as
`{id}-image.{ext}`, and folds the part into the live turn through the run's
engine event channel, past the generated-image intake (whose root is Codex's
own folder). The doc carries the stored path and the file's name, never the
original path, and the image stays viewable after the source file changes or
is deleted. Codex rarely finds `show_image` (it defers MCP tools behind its
tool search) and answers "show me" with `![alt](/abs/path.png)`, the way its
own app displays local files; the transcript draws such an image in place,
from the chat's own folder only and never copied (see
[image-preview.md](image-preview.md#images-in-agent-replies)). Nothing tells
an agent about that: the tool description and server instructions name only
`show_image`, and no harness prompt changes.

## Selecting a host and project

`list_projects {device?}` filters by device id or exact name; without arguments
it lists all projects. `list_harnesses {device?}` and
`list_models {harness, device?}` query the selected host with `targetDeviceId`;
without `device` they retain the local engine catalogs.

For creation, one rule picks the project and the host, in this order:

1. An explicit `project` decides the host and wins. With `device` too, the
   project is resolved **within** that device, and a project id belonging to
   another device is rejected.
2. Without project, a child takes its parent's project: `create_chat` (and each
   request in `create_chats`) with a parent, the explicit `parent` or the origin
   chat, and no `project` creates the child in the parent's project. The device
   follows the project. A standalone chat (`kind: "chat"`), a Cloud chat
   (`cloud: true`) and a call whose `device` doesn't hold the parent's project
   take none, and fall to 3. The result's `projectInherited` says which happened.
3. Otherwise there is no project: `device` alone creates a session without a
   project on that device, and neither argument creates one on the local engine.

Repeated names or paths are errors with candidate ids and devices; use ids from
discovery.

The folder follows the project the same way, and who asks decides what a `cwd`
may do:

- On the local engine, an inherited project starts the child in that project's
  root folder, without `cwd` (before: no project, a scratch folder); an explicit
  `cwd` is the folder (a hand-made worktree, for example). With no project at
  all the child works in a scratch folder.
- A server's chat (a restricted peer, `sessions.run` grants only) can't send a
  `cwd` at all: the peer gate refuses it, and the child runs in its project's
  registered folder, never one from the request. A child of a sandboxed chat
  stays confined to its parent's folder, in its parent's project only; any other
  chat without the grant `sessions.run.unconfined:<project>` gets a working copy
  of the project in Zend's data, not the owner's folder.
- A peer holding the full grant that is not an agent in a server's chat (the
  window on another device) may send a `cwd`; it is refused only inside Zend's
  own data folders, and it needs no further unconfined grant.

(Read from `crates/engine/src/rpc/peer_gate.rs`, `createChat` and
`peer_create_chat_full`; not run against a live paired peer.)

Before writing, creation checks the chosen engine's harness catalog, chooses
its connected default (Claude Code when connected, otherwise the first connected
non-mock harness, falling back to an available provider), and validates any
explicit model against that host's catalog.
An explicit harness must be offered, installed and enabled. Catalog failures,
including model lookup failures, are returned with the device id; there is no
fallback to the local catalog. A successful remote query checks reachability;
`lastSeenAt` alone does not establish that an engine is online.

Discover and launch a standalone session:

```text
list_devices {}
list_projects { device: "<device-id>" }
list_harnesses { device: "<device-id>" }
list_models { device: "<device-id>", harness: "codex" }
create_chat {
  kind: "chat",
  device: "<device-id>",
  project: "<project-id>",
  harness: "codex",
  model: "<model-id from that host's catalog>",
  title: "Implement feature",
  prompt: "Implement the feature...",
  wait: false
}
```

Without a project (a standalone chat; the host gives it its own scratch folder unless `cwd` is given):

```json
{"kind":"chat", "device":"<device-id>", "harness":"codex", "prompt":"Reply with pong", "wait":true}
```

A mixed `create_chats` batch, with an origin chat or explicit top-level parent:

```json
{
  "requests": [
    {"kind":"chat", "device":"<device-id>", "project":"<project-id>", "title":"Feature", "prompt":"Implement the feature"},
    {"kind":"side", "parent":"<parent-chat-id>", "project":"<project-id>", "prompt":"Review the API"}
  ]
}
```

The first prompt and later sends use durable chat commands drained by the host.
Transcript reads target the chat's host; session status comes from the shared
registry. Sends remember the session and existing message ids on the MCP connection before
sending, so a subsequent `wait_for_turn` after `wait:false` waits for that send,
even before a session row appears. A separate MCP server has no send baseline
and reports the chat's current posture. Creation records the send time before dispatching its first
prompt. If completion arrives before the transcript, the wait allows the new
assistant response to arrive within the **same timeout**. A previous response
is never substituted for a missing response to a new send. An unfinished
transcript or missing response at the deadline returns `timedOut`.

## Delegating across providers

The `zend` server is injected into every real harness (table above), and
`create_chat` takes any `harness`, so every provider agent can hand work to any
other: Claude Code → Codex and the reverse, or to Cursor, OpenCode, and so on.
`list_harnesses` marks each provider:

- `available` — installed and enabled on this device.
- `signedIn` — whether a login for it is present on the selected host
  (`ListAgentAccounts`), or `null` when that could not be determined.
- `connected` — available and not known to be signed out. This is what a
  delegating agent should choose from; `create_chat` without a `harness` also
  prefers a connected provider (claude-code first).

`signedIn` is advisory: credential detection does not see every source (an API
key in the environment, say), so only an explicit `false` counts against a
provider. `create_chat` still creates the chat but returns a `warning` when the
chosen provider looks signed out, rather than refusing.

## Switching a chat's provider

A chat is not tied to the provider it started on. Picking another provider in
the composer (or `Mutate setChatConfig` with a different `harness`) moves the
conversation between turns; it is refused while a turn is running.

- A harness-native resume id only means something to the harness that minted
  it, so the chat row stores which one that was
  (`Chat.harness_session_harness`). `resume_for` turns away an id owned by a
  different harness; rows from before the tag are attributed from the run
  journal on first use.
- On the first run after a switch the host writes a `switch` part (a system
  entry: `from`, `to` display names) into the transcript, sets the session doc's
  `providerSwitched` flag, and hands the new provider's fresh session the prior
  conversation once (`Inner::fork_history_prompt`, the side-chat bootstrap,
  generalised). That replay is capped (about 80k characters, newest messages
  win; long messages and tool output are clipped), so a long chat continues
  with its recent context and a note that earlier messages were omitted.
- Later turns on the new provider resume its own session natively; switching
  back starts a fresh session there and replays again.

## Parallel side chats

Use `create_chats` with a `requests` array to launch independent workers in
one tool call, including when the harness executes its tool calls sequentially:

```json
{
  "requests": [
    {"project": "/repo", "title": "Review tests", "prompt": "Review test coverage"},
    {"project": "/repo", "title": "Review API", "prompt": "Review API compatibility"}
  ]
}
```

Use `send_messages` with the same envelope for existing chats; each item uses
`send_message` arguments. Both accept 1–32 requests, run them concurrently,
and return `results` in input order with `index`, `isError`, and either `result`
or `error`. A failed request does not cancel or roll back successful requests.
Each request defaults to `wait: false`; explicit waits also run concurrently.
Only batch independent work, not ordered messages to the same chat.

After launching, end your turn: each child's settled turn arrives as a
`[Zend event: …]` message ("Child events"). Do not collect replies with
`wait_for_turn` or by polling `get_chat`/`read_chat`.

## Smoke recipe

```sh
BIN=target/debug/zend
{ echo '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}'
  echo '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_chats","arguments":{"limit":5}}}'
  sleep 5; } | ZEND_IPC_PORT=27655 ZEND_DATA_DIR=/path/to/that/engine/data $BIN mcp
```

`create_chat` with `"prompt": "Reply with exactly the word pong", "wait": true`
against a live daemon returns the assistant's `pong` in a few seconds; archive
the chat afterwards with `archive_chat`. Unit tests (`cargo test -p zend-mcp`)
drive the whole tool set against an in-memory stub `RpcService`.

An isolated stdio instance is available with
`cargo run -p zend-engine --example mcp_standalone_smoke`. It provides a temporary
project, an origin coordinator and a scripted `codex` adapter (`smoke-1`) returning
`pong`. Discover its ids with the list tools, create `kind: "chat"` with a prompt
and `wait: true`, then check `read_chat`, `send_message` and a mixed batch. The
profile is removed on exit. This checks MCP dispatch and engine execution without
changing your running app's sessions or requiring provider credentials.

The `mcp_standalone_session_executes_on_the_selected_device` test in
`device_routing` additionally runs two engines with a shared registry and device
relay, verifies execution on the selected host (and absence of execution on the
caller), and retrieves responses through MCP.
