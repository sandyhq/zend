# Vision

Living doc. Statements marked "(inferred)" were not read in the repo or given by the owner as such; they are the setup agent's reading and wait for the owner's yes.

## Problem

Zend is the owner's fork of the Zeron app (`zeronsh/zend`), renamed Zend throughout ([fork.md](fork.md)) (inferred: that the fork is for the owner's own use first; [features.md](features.md) is written that way). It is a controller for coding agents: a Rust engine runs the agents, a window shows them, an MCP server lets agents drive Zend. The upstream app does not do what the owner needs across their own machines: agent chats on the laptop, the AI server and the phone, with the server's agents under grants and a sandbox (inferred).

## Goal

A controller for coding agents built for one owner first (inferred): agent chats across laptop, AI server and phone; a peer link between the owner's servers with grants and a sandbox; agents that start and read each other's chats; plugins and visuals that agents can write and try themselves. What the fork has added so far: [features.md](features.md).

## Non-goals

(All three inferred, from the owner's earlier decisions as passed on to the setup agent.)

- A Cloud or edge relay. The edge is removed from the owner's setup; the code in `edge/` is upstream's.
- Netcup or k3s hosting.
- Sending changes upstream. The fork takes upstream changes only when the owner says so ([fork.md](fork.md), "Taking upstream changes").

## Frame

Rules that must hold, in the owner's words. Each cites where it is written.

- never stop the installed Zend from its own chat (AGENTS.md, "Never")
- no window on screen in tests (AGENTS.md, "Never"; [test-instance](reference/test-instance.md))
- no push or merge to main without the owner (AGENTS.md, "Never"; [fork.md](fork.md), "How work lands")
- never allow a plugin or keep a preview for the owner (AGENTS.md, "Never")
- peer grants and their Never list hold ([features.md](features.md), "Grants by area"; decision [D10](decisions/README.md))
- nothing builds on the laptop (AGENTS.md, "Build and test"; [build container](../infra/dev/README.md))

## Stakeholders

- Owner and only decider: Falk Eysen (GitHub `nesyeklaf`).
- Reviewers: models. AGENTS.md of the owner's setup says the reviewer is the other model family than the author, and risky changes go to Opus (read in the owner's global `~/.pi/agent/AGENTS.md`, not in this repo).
- No other team is involved (given by the owner, 2026-11-29).
