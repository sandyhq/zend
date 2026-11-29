# Docs: summary and source map

The root [README.md](../README.md) is for people who use Zend. This page is for whoever changes it: the parts, how they connect, and where each kind of doc lives. Vision, goals and the rules that must hold: [vision.md](vision.md). How an agent works here: [AGENTS.md](../AGENTS.md).

Living doc. Statements marked "(inferred)" were not read in the repo.

## Parts

| Part | What it does | Design page | Code |
|---|---|---|---|
| Engine | Runs agents, hosts chats and their docs; the only thing the window, MCP server and CLI talk to | [architecture-fork.md](architecture-fork.md), upstream's [ARCHITECTURE.md](../ARCHITECTURE.md) | `crates/engine` (binary `zend-engine`), `crates/rpc`, `crates/doc`, `crates/proto` |
| Harness adapters | One adapter per agent (Pi, Claude Code, Codex, Cursor, …); sandbox for confined chats | [pi.md](pi.md), `crates/harness/src/pi/PROTOCOL.md` | `crates/harness` (`sandbox.rs`) |
| Window | Desktop interface: Rust host plus Luau interface | [apps/zgx/README.md](../apps/zgx/README.md), [apps/zgx/docs/](../apps/zgx/docs/) | `apps/zgx` (`src/`, `ui/screens`, `ui/ds`) on the zgx toolkit ([resources](resources/README.md)) |
| MCP server | The tools agents use to drive Zend; child sessions and child events | [mcp.md](mcp.md) | `crates/mcp`, `crates/engine/src/child_events.rs` |
| CLI | `zend status`, `zend mcp`, `zend plugin …`, `zend peer …`, `zend worker …` | [mcp.md](mcp.md), [features.md](features.md) | `apps/zend`, `crates/cli` |
| Plugins | Signed folders with a window part and a service; grants, logs, check, preview, instructions | [apps/zgx/docs/plugins.md](../apps/zgx/docs/plugins.md), [using-plugins.md](using-plugins.md), decisions [D3–D5](decisions/README.md) | `crates/engine/src/plugins`, `apps/zgx/src/plugins`, `apps/zgx/plugins-sdk`, `crates/plugin-guard` |
| Visuals | `show_visual`: agent-written Luau scripts drawn natively | [visuals.md](visuals.md), decision [D6](decisions/README.md) | `crates/visual`, `crates/visual-gpu`, `apps/zgx/src/visuals.rs`, `apps/zgx/ui/ds/visual.luau` |
| Peer link, grants, workers | Pairing the owner's servers over the tailnet; what a paired server may do; agents in Podman workers | [features.md](features.md), "Paired servers", "Grants by area", "Workers"; decisions [D9, D10](decisions/README.md) | `crates/rpc/src/peer_*.rs`, `crates/engine/src/peer_*.rs`, `crates/engine/src/worker*.rs`, `apps/zend/src/peer_cli.rs`, `infra/worker` |
| Phone | The Android app: the window with its own engine on a thread; it can also be a client of a computer's engine. Three links, kept apart (see below) | [features.md](features.md), "A phone link over the tailnet", "Connect a phone by QR code", [apps/zgx/android/README.md](../apps/zgx/android/README.md) | `apps/zgx/android` (the app), `apps/zgx/src/phone_link.rs`, `crates/engine/src/phone_link.rs`, `crates/rpc/src/remote.rs`. `apps/zgx-android` is a separate proof-of-concept APK (`app.zend.zgxpoc`), not the app |
| Relay (`edge/`), legacy for the owner | Cloudflare relay: the QR-code phone link and Cloud devices. The owner's deployment doesn't use it ([D9](decisions/README.md)); the code stays in the tree, with fork commits (`cbae7d75` self-hosted mode, `19527cf4` rebrand) | [features.md](features.md), "Connect a phone by QR code"; upstream's [design/](design/) | `edge` |
| Build and release | Build container, packaging, CI | [reference/build-and-deploy.md](reference/build-and-deploy.md), [reference/testing.md](reference/testing.md), [reference/ci.md](reference/ci.md) | `infra/dev`, `dist`, `scripts` |
| Upstream, not worked on by the fork (inferred) | Sync, voice, terminals, previews, iOS and web apps, gpui interface | upstream's [ARCHITECTURE.md](../ARCHITECTURE.md) and [research/](research/) | `crates/sync`, `crates/voice*`, `crates/term*`, `crates/preview*`, `crates/ui`, `apps/ios`, `apps/android`, `apps/landing`, `apps/card-web` |

The other crates (`theme`, `syntax`, `markdown`, `text`, `zatex`, `client`, `launch`, `notify`, `update`, `audio`, `orb`, `veil`, `mobile*`) are libraries the parts above use (inferred from their names); the Cargo workspace lists them ([Cargo.toml](../Cargo.toml)). `apps/zgx` is a workspace of its own.

## How they connect

```
agent (Pi, Claude Code, Codex, …)
  │ stdio JSON-RPC
zend mcp (crates/mcp) ───────────┐
CLI (apps/zend) ─────────────────┤ engine RPC (crates/rpc)
window (apps/zgx) ───────────────┤
phone (apps/zgx/android) ── phone link ──┐   (direct, tailnet only)
                                         ▼
                        engine (crates/engine) ◄══ peer link ══► engine on another server
                                         ▲                       (server to server)
phone ── QR code via relay (edge/, legacy) ┘
                          harness adapters (crates/harness) → the agents, sandboxed when confined
```

The window, MCP server and CLI speak to one engine over RPC. The engine runs agents through harness adapters. Two engines of the owner's servers talk over the peer link, each side deciding alone what the other may do. A phone is not a peer: it reaches a computer's engine over the phone link (then it is a client with no engine of its own) or, the legacy path, through the relay (QR code); unlinked, it runs its own engine. A full account with more detail: [architecture-fork.md](architecture-fork.md).

## Where docs live

This repo's actual home for each layer of the zen layout. Plans (proposal, design, tasks, reports) live outside this repo, in `sandyhq/zend-home-repo` under `plans/` ([roadmap.md](roadmap.md)). One exception: `plans/ideas-intents/` is in this repo's root (proposal, design, tasks, reports G1–G4).

| Layer | Home here | State |
|---|---|---|
| Vision, goals, Frame | [vision.md](vision.md) | new |
| Summary, source map | this page | new |
| How agents work, lessons | [AGENTS.md](../AGENTS.md) (Lessons at its end); [CONTRIBUTORS.md](../CONTRIBUTORS.md) for outside contributors | existing |
| Part designs (genome) | [architecture-fork.md](architecture-fork.md), [pi.md](pi.md), [mcp.md](mcp.md), [visuals.md](visuals.md), [apps/zgx/docs/](../apps/zgx/docs/), [design/](design/) (upstream's notes on cloud and relay); a per-part `docs/design/<part>.md` is written when a goal needs it | existing, not yet per part |
| Contract | none under `docs/api/`. Contracts today: [mcp.md](mcp.md) (tools), [apps/zgx/docs/plugins.md](../apps/zgx/docs/plugins.md) (plugin SDK), [visuals.md](visuals.md) (visual scripts), `crates/harness/src/pi/PROTOCOL.md` | missing as a folder |
| Domain | [domain/glossary.md](domain/glossary.md) (today only the theme vocabulary) | moved from the repo root |
| Resources | [resources/README.md](resources/README.md) | new |
| Decisions | [decisions/README.md](decisions/README.md): log (D1 and on) with the ADRs beside it; RFCs: none (`docs/rfcs/` missing) | moved from the ADR folder |
| Lineage | `docs/lineage/`, written by `zen lineage` at the first close (no `lineage/` in this repo) | none yet |
| Memory, long | Lessons in [AGENTS.md](../AGENTS.md) | new section |
| Features and roadmap | [features.md](features.md), [roadmap.md](roadmap.md), [fork.md](fork.md) (branches, upstream), [CHANGELOG.md](../CHANGELOG.md) | existing |
| Build, test, release | [reference/](reference/) | existing |
| Research, regressions, performance | [research/](research/), [regressions/](regressions/), `performance*.md` and `performance/`, `toolcraft/` | existing |
| Upstream's plans | [plans/](plans/) (three appshots plans, 2026-08); the fork's plans are in zend-home-repo | existing, upstream's |
