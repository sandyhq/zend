# ADR 0008: A child takes its parent's project

- Status: Accepted
- Date: 2026-12-01

## Context

An agent delegates by `create_chat` (or `create_chats`): the new chat is its child. Until now a child created without a `project` had no project, ran on the local engine and worked in a scratch folder. Agents rarely pass `project`, so most children landed in the sidebar's "Chats" group, far from their parent, and worked outside the repository their parent works in. The Projects view (plan `.work/goal.md` of the generation, P2) puts a child under its parent; the child's own project and folder should match where its work happens. The owner approved the behaviour change at Gate 2 (2026-12-01: "P3: Yes, change it").

## Decision

One rule picks the project, in this order: an explicit `project`; else, for a child, its parent's project (inheritance comes before the projectless fallback); else none (`device` alone puts a projectless chat on that device, neither argument on the local engine). Without `project`, a child takes its parent's project (`crates/mcp/src/tools.rs`, `create_chat`). The parent is the explicit `parent` or the origin chat. Taking the project means:

- **Device.** The device follows the project: a child of a chat whose project is on another device (a paired server) runs there.
- **Folder.** On the local engine, without `cwd` the child starts in the project's root folder, not a scratch folder; an explicit `cwd` stays the folder (a hand-made worktree, for example). Who asks qualifies that, see below.
- **Result.** `projectInherited` in the result says whether the project was taken.

Carve-outs, where nothing is taken, as before:

- An explicit `project` wins.
- A standalone chat (`kind: "chat"`) has no parent, so it takes nothing.
- A Cloud chat (`cloud: true`) keeps today's rule: Cloud clones its own repository.
- A call whose `device` doesn't hold the parent's project takes none: the caller asked for another machine.

The sandbox root rule is unchanged, and `cwd` depends on who asks (`crates/engine/src/rpc/peer_gate.rs`, `createChat`; read from the code, not run against a live peer):

- Local engine: the root folder, or the `cwd` given.
- A server's chat (restricted peer): no `cwd` is accepted (the gate refuses it) and the folder comes from the project, never the request. A child of a sandboxed chat stays confined to its parent's folder, in its parent's project only; any other chat without an unconfined grant gets a working copy of the project in Zend's data, not the owner's folder.
- A full-grant peer that is not an agent in a server's chat (the window on another device): it may send a `cwd`, refused only inside Zend's own data folders, with no separate unconfined grant.

Rejected (the lead's reasons at the ADR; the plan names only the rule):

- Taking the parent's `cwd` too. A parent often works in a worktree of its own; a child that writes there clashes with it. The project root is the shared default, and `cwd` stays open for the caller.
- Leaving it to the agents (document `project` better). They seldom pass it, and the sidebar would keep the stray children.
- Placing a child under its parent in the sidebar only, without changing its project. The view would be right and the folder wrong: the child would still work outside the repository.

## Consequences

- A behaviour change for every harness that delegates: a child without `project` now works in its parent's repository, with that project's grants on that project's device.
- On a paired server a child works in the project's own folder only with the grant `sessions.run.unconfined:<project>`; without it the gate gives it a working copy, as for any chat there.
- The tool schema's `project` and `cwd` descriptions, the `create_chats` text and [docs/mcp.md](../mcp.md) state the rule. Tests: `crates/mcp/src/tools.rs` `create_chat_*inherit*` and friends; `crates/engine/tests/it/child_project_root.rs`.
- Log row D13.
