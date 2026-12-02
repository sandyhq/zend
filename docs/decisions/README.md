# Decisions

The decision log. Frozen: a row is never edited; a new decision supersedes an old one with a new row. One ID series, `D<n>`.

Size: easy to reverse and local, a log row; expensive to change or affecting others, an ADR in this folder (`NNNN-title.md`, with its own row); hard to reverse or touching contracts, an RFC in `docs/rfcs/` first, then an ADR.

| ID | Date | Decision | Kind/link |
|---|---|---|---|
| D1 | 2026-08-22 | Compile custom theme sources into resolved families | ADR [0001](0001-custom-themes-compile-to-resolved-families.md) |
| D2 | 2026-08-22 (date of the file's first commit; the ADR has none) | Separate the surface preference from theme selection | ADR [0002](0002-separate-surface-preference-from-theme-selection.md) |
| D3 | 2026-11-15 | Plugin logs live in the engine | ADR [0003](0003-plugin-logs-live-in-the-engine.md) |
| D4 | 2026-11-15 | A plugin preview is a second Zend, then the person's window | ADR [0004](0004-plugin-preview-is-a-second-zend.md) |
| D5 | 2026-11-15 | Plugin instructions go into the agent's system prompt | ADR [0005](0005-plugin-instructions-go-into-the-system-prompt.md) |
| D6 | 2026-11-15 | What a person enters in a visual is kept by Zend, not by the script | ADR [0006](0006-visual-entries-are-kept-by-zend.md) |
| D7 | 2026-11-17 | A Stop names the sends it stops | ADR [0007](0007-a-stop-names-what-it-stops.md) |
| D8 | not recorded | The owner uses subscription logins; API keys stay possible (per server, [features.md](../features.md) step 4d-3, `zend peer key set`) | owner, 2026-11-29 |
| D9 | not recorded | The AI server is reached by the peer link, not by the edge relay | log line; [features.md](../features.md), "Paired servers (peer link)" |
| D10 | not recorded | A full grant is everything the client can do, minus the Never list | log line; [features.md](../features.md), "Grants by area (step 6)" and "`full` means full (6g)"; code `crates/rpc/src/peer_scope.rs` |
| D11 | not recorded | A Pi fork starts on a copy of the source's Pi session when it can; in every other case, and on every other harness, it gets the copied history in front of the prompt | log line; [features.md](../features.md), "Native Pi fork"; plan `pi-native-fork` in zend-home-repo `plans/` |
| D12 | not recorded | Shipped: a fork's source is read only from the session files the host's own Pi keeps (`Store::locate`), so a fork of a sandboxed chat's session falls back to the copied history | log line; `crates/harness/src/pi/mod.rs` (`native_fork`), plan `pi-native-fork`, review round 2 |
| D13 | 2026-12-01 | Without project, a child session takes its parent's project, its device and (without cwd) the project's root folder; explicit project, standalone, Cloud and another device take none | ADR [0008](0008-a-child-takes-its-parents-project.md) |
| D14 | 2026-12-01 | A hidden fork is no chat: a private scope, strict, Zend's tools read in the engine | ADR [0009](0009-a-hidden-fork-is-no-chat.md) |

## Open

- Policy question, not yet decided by the owner: should a sandboxed chat's state folder become a fork source? D12 records only today's behaviour (no). When decided, add a new row; don't edit D11 or D12.
- D9 and the docs disagree in part: [features.md](../features.md) still describes the relay (edge) for the QR-code phone link, and `edge/` is still in the tree (the QR-code phone link uses it; legacy path for the owner).
