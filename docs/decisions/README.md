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
| D8 | not recorded | Subscriptions only, no API keys | log line, taken but not written down before; the code and [features.md](../features.md) still have API keys per server (see Open) |
| D9 | not recorded | The AI server is reached by the peer link, not by the edge relay | log line; [features.md](../features.md), "Paired servers (peer link)" |
| D10 | not recorded | A full grant is everything the client can do, minus the Never list | log line; [features.md](../features.md), "Grants by area (step 6)" and "`full` means full (6g)"; code `crates/rpc/src/peer_scope.rs` |
| D11 | not recorded | Pi forks natively; every other harness gets the history prompt | log line; [features.md](../features.md), "Native Pi fork"; plan `pi-native-fork` in zend-home-repo `plans/` |
| D12 | not recorded | **Proposed, not decided:** a sandboxed chat's state folder is not a fork source | log line; the agent's recommendation, the owner has not answered (inferred) |

## Open

- D12 waits for the owner. When decided, add a new row that says so; don't edit D12.
- D8 and the code disagree: [features.md](../features.md) documents "API keys per server (step 4d-3)" (`zend peer key set`) next to the subscription login. The owner may want a row that supersedes the key path, or a note that it stays as a fallback.
- D9 and the docs disagree in part: [features.md](../features.md) still describes the relay (edge) for the QR-code phone link, and `edge/` is still in the tree.
