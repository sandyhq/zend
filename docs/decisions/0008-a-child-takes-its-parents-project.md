# ADR 0008: A child takes its parent's project

- Status: Accepted
- Date: 2026-12-01

## Context

An agent delegates by `create_chat` (or `create_chats`): the new chat is its child. Until now a child created without a `project` had no project, ran on the local engine and worked in a scratch folder. Agents rarely pass `project`, so most children landed in the sidebar's "Chats" group, far from their parent, and worked outside the repository their parent works in. The Projects view (plan `.work/goal.md` of the generation, P2) puts a child under its parent; the child's own project and folder should match where its work happens. The owner approved the behaviour change at Gate 2 (2026-12-01: "P3: Yes, change it").

## Decision

Without `project`, a child takes its parent's project (`crates/mcp/src/tools.rs`, `create_chat`). The parent is the explicit `parent` or the origin chat. Taking the project means:

- **Device.** The device follows the project: a child of a chat whose project is on another device (a paired server) runs there.
- **Folder.** Without `cwd`, the child starts in the project's root folder, not a scratch folder. An explicit `cwd` stays the folder (a hand-made worktree, for example).
- **Result.** `projectInherited` in the result says whether the project was taken.

Carve-outs, where nothing is taken, as before:

- An explicit `project` wins.
- A standalone chat (`kind: "chat"`) has no parent, so it takes nothing.
- A Cloud chat (`cloud: true`) keeps today's rule: Cloud clones its own repository.
- A call whose `device` doesn't hold the parent's project takes none: the caller asked for another machine.

The sandbox root rule is unchanged: the peer gate (`crates/rpc/src/peer_gate.rs`) already judges a run by its project and folder, and a child's run is judged as any run in that project (read from the code, not run against a live peer).

Rejected:

- Taking the parent's `cwd` too. A parent often works in a worktree of its own; a child that writes there clashes with it. The project root is the shared default, and `cwd` stays open for the caller.
- Leaving it to the agents (document `project` better). They seldom pass it, and the sidebar would keep the stray children.
- Placing a child under its parent in the sidebar only, without changing its project. The view would be right and the folder wrong: the child would still work outside the repository.

## Consequences

- A behaviour change for every harness that delegates: a child without `project` now works in its parent's repository, with that project's grants on that project's device.
- On a paired server a child needs the same run grant as its parent's project (`sessions.run.unconfined:<project>` where the parent runs unconfined); where the grant is missing, the run is refused as any run there would be.
- The tool schema's `project` and `cwd` descriptions, the `create_chats` text and [docs/mcp.md](../mcp.md) state the rule. Tests: `crates/mcp/src/tools.rs` `create_chat_*inherit*` and friends; `crates/engine/tests/it/child_project_root.rs`.
- Log row D13.
