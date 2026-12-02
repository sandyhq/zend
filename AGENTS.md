# Working in this repository

For agents and people changing code here. Short on purpose; each line points at the file that holds the detail.

## What this is
The sandyhq fork of Zend: a controller for coding agents. A Rust engine (`crates/engine`) runs the agents; a window (`apps/zgx`, Luau interface under `apps/zgx/ui`) shows them; an MCP server (`crates/mcp`) lets agents drive Zend. What the fork adds: [docs/features.md](docs/features.md). How the parts fit: [docs/architecture-fork.md](docs/architecture-fork.md). Branches and upstream: [docs/fork.md](docs/fork.md). Words: [docs/domain/glossary.md](docs/domain/glossary.md). Vision and rules that must hold: [docs/vision.md](docs/vision.md). Map of the parts and of every doc: [docs/README.md](docs/README.md).

## Where things are
| You change | Look in |
|---|---|
| An MCP tool, its description | `crates/mcp/src/tools.rs`, `crates/mcp/src/tools/`, `crates/mcp/src/zend.rs`; list it in [docs/mcp.md](docs/mcp.md) |
| Plugins, engine side (logs, check, preview, instructions, signing) | `crates/engine/src/plugins/` |
| Plugins, window side (loading, grants, consent, placing) | `apps/zgx/src/plugins/` |
| The plugin SDK and guide | `apps/zgx/plugins-sdk/zend.luau`, [apps/zgx/docs/plugins.md](apps/zgx/docs/plugins.md) |
| Example plugins | `apps/zgx/plugins-dev/` (dev), `apps/zgx/plugins-builtin/` (shipped) |
| Visuals (`show_visual`) | `crates/visual` (script, nodes), `crates/ui/src/visuals.rs`, `apps/zgx/src/visuals.rs`, `apps/zgx/ui/ds/visual.luau`; [docs/visuals.md](docs/visuals.md) |
| Child sessions and child events | `crates/engine/src/child_events.rs`; [docs/mcp.md](docs/mcp.md) |
| Harness adapters (Pi, Claude Code, Codex, …) | `crates/harness`; [docs/pi.md](docs/pi.md) |
| The CLI | `apps/zend/src`, `crates/cli` |
| The interface's components | `apps/zgx/ui/ds/`, screens in `apps/zgx/ui/screens/` |

`apps/zgx` is a Cargo workspace of its own (own `Cargo.lock`); build and test it from `apps/zgx`.

## Build and test
Full rules and numbers: [docs/reference/testing.md](docs/reference/testing.md).
- **Every Rust build and test runs in the build container, on the build server**: prefix the command with `infra/dev/run.sh` ([infra/dev/README.md](infra/dev/README.md)). The owner's laptop builds nothing; reach the server with `ssh AI '<command>'`, its checkouts are under `~/zend-build/`. The container has CI's packages, stable and nightly, nextest and kache; run.sh defaults to nightly (parallel frontend) and kache with incremental kept, `NIGHTLY=0` for stable as CI builds; don't install toolchains or wrappers on a host.
- While editing: `infra/dev/run.sh cargo check -p <crate>`, tests with `infra/dev/run.sh cargo nextest run --no-fail-fast -p <crate>`. nextest skips doctests: also `cargo test --doc`.
- An installable build: `infra/dev/stage.sh` stages `target/zend-next` ([build-and-deploy.md](docs/reference/build-and-deploy.md)).
- Before calling work done: the whole workspace once, and `apps/zgx` if you touched it.
- About 10 tests fail on unmodified `main` on the dev machine (see testing.md, "Known failures"), about 11 more in `apps/zgx`. Compare against that baseline; don't chase them in unrelated work.
- Integration tests go into `tests/it/` of the crate, never a new top-level `tests/*.rs`.
- Long builds: in the background with `nohup`, poll the log; foreground calls get aborted. Each checkout gets its own target volume from run.sh (by folder name, `TARGET=` to choose). One benchmark at a time; time cold, warm and after-edit runs separately, and an after-edit run needs a real edit (kache keys by content, `touch` is a cache hit).
- A green build is not installed behaviour. To try a change, run a stand-in instance: [docs/reference/test-instance.md](docs/reference/test-instance.md).
- A UI change reaches the owner only with its pictures. Run the flow that covers it with `scripts/e2e/run.sh <flow>` on the server, look at each step's picture, and hand over the pictures with the change. If no flow covers it, add one first: [scripts/e2e/README.md](scripts/e2e/README.md).

## Never
- Never stop, restart or reinstall a running installed Zend from inside one of its chats: its engine hosts the chat you are in. Installing is the owner's step: [docs/reference/build-and-deploy.md](docs/reference/build-and-deploy.md).
- Never open a window on the person's screen for a test. Use `ZGX_OFFSCREEN=1` (test-instance.md).
- Never spend real model usage for a live check without saying so; use a mock model.
- Never push, merge to `main`, or force-push without the owner's word.
- Never allow a plugin or keep a preview for the person; those are theirs, in Zend's window.

## Docs to keep in step
A change that adds or changes a feature also changes, in the same commit:
- [CHANGELOG.md](CHANGELOG.md): one line.
- [docs/features.md](docs/features.md) if it is something new a person or agent can use; [docs/roadmap.md](docs/roadmap.md) when an item moves.
- The guide that tells how to use it: `apps/zgx/docs/plugins.md` (plugin authors), `docs/mcp.md` (tools), `docs/visuals.md` (visual scripts), `docs/using-plugins.md` and `docs/working-with-agents.md` (people).
- A decision that will still matter in a year: an ADR in `docs/decisions/` and a row in its [log](docs/decisions/README.md). A new word: [docs/domain/glossary.md](docs/domain/glossary.md).

## Lessons

- A drafting child on its own branch cannot run zen check (goal.md names feat/zen-setup); the lead runs it after the merge.
- Decisions about shipped behaviour (D11/D12) must be read from the code and the plan's later rounds, not from the agent's earlier recommendation: the review caught D12 recorded as an open proposal although the code already falls back.
- Moving the ADR folder and the glossary file breaks relative links in files nobody named (docs/architecture-fork.md); a grep for the old path is the check.
