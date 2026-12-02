# Projects view review — `c0ef8a48...824201cb`

**Recommendation: fix R1–R3 before staging.** Static review only; I did not build, run tests, or use an installed Zend.

## Verified by reading the code

| ID | Severity | File:line | Finding and repro/reason | Suggested fix |
|---|---|---|---|---|
| R1 | must | `apps/zgx/ui/ds/sidebar.luau:2003–2014,2048–2054,3925–3939` | **P4: an owning project can lose its count, header and new-chat action.** A real project B whose only chat is a child under project A disappears when the child is rerouted. The child can be asking for input and neither header counts it. The P2 paging test explicitly expects no Cosmos header in this case (`sidebar_projects_nesting.test.luau:301–317`); the P4 test leaves another row in Cosmos (`sidebar_projects_status.test.luau:173–184`). Also, a pinned or hand-section child is excluded when its header does exist. | Keep real project headers for owned chats even when none are placed there; keep suppressing the synthetic Chats bucket. Tally by ownership, independently of placement. Reconcile the P2 test with P4 and test the sole child and hand-placed cases. |
| R2 | must | `apps/zgx/ui/screens/shell/sidebar.luau:230–241,587`; `apps/zgx/ui/ds/sidebar.luau:606–643,800–809` | **P6 counts device names, not IDs.** Give two devices different IDs and the same name; adding the second device's child still yields `one_device = true`. The level stays hidden and the child cannot be marked as cross-device. The fixture uses distinct names, so it cannot catch this. | Key cardinality, grouping, comparisons and group actions by device ID; use the name for display only. Add a same-name fixture, including a second device reachable only through a child. |
| R3 | must | `apps/zgx/ui/screens/shell/sidebar.luau:559–583`; `apps/zgx/ui/ds/sidebar.luau:1922–1972`; `apps/zgx/ui/ds/session_row.luau:187–207` | **P5 mixes wake countdown, status and Updated ordering.** An idle chat updated two hours ago and due to wake in two minutes sorts as if it were updated two minutes ago. Each minute can move rows or groups across the pager without any chat activity. A sleeper with a non-nil status, e.g. completed unseen, instead draws its status glyph and no countdown at all. The tests use an idle sleeper and assert the corner, not order. | Keep the update timestamp as the sort key and use a separate wake value for display. In Projects show the countdown for a sleeping row without hiding actionable status; test sorting across a minute tick and a sleeping unread completion. Preserve Activity's existing status priority. |
| R4 | should | `apps/zgx/ui/ds/sidebar.luau:781–795,2910–2913,2982–2989,3053` | **The child subtitle follows nesting eligibility, not placement.** Fold a project with an idle parent and an input-waiting child (default Keep active enabled): the child stays visible flat but is not labeled “Child of …”. A same-group grandchild has the same mismatch: `nested` returns true via `parent_here`, but `nesting` rejects a parent with a parent. MCP forbids deeper delegation; the workspace create path merely stores the parent link (`crates/engine/src/workspace_host.rs:1206–1232`). | Use the emitted row's nesting state to decide whether to name the parent. Add a folded-group case and a deep-link fallback case; this does not require adding recursive delegation. |
| R5 | should | `docs/mcp.md:434–447`; `docs/decisions/0008-a-child-takes-its-parents-project.md:14–25,35–36`; `crates/mcp/src/tools.rs:136,152,223` | **P3's public rules disagree.** “Device alone” and “Neither argument” describe a projectless chat even when inheritance applies. The explicit-`cwd`/project-root guarantees are unqualified: the restricted peer path refuses explicit `cwd`, while the full-grant non-agent path accepts a cwd outside Zend’s fenced data directories and does not require a separate unconfined grant (`crates/engine/src/rpc/peer_gate.rs:455–488,502–536,617–651`). | Present one resolution rule with inheritance before projectless fallback. Qualify cwd/root in the schema and docs; distinguish local, restricted peer (parent root or working copy as applicable), and full non-agent peer. No gate change needed for this correction. |
| R6 | should | `apps/zgx/ui/screens/shell/sidebar.luau:328–355,589–590`; `apps/zgx/ui/ds/sidebar.luau:3513–3523` | **P8 omits the Archived shelf in Projects.** Archive a worktree chat and open the Projects Archived shelf: its row has a branch but no `folder`, because only live rows compute it. The archived chat still carries its cwd/project. | Reuse the own-project path lookup for archived rows, keeping the display Projects-only, or explicitly narrow P8 to live rows. |
| R7 | should | `apps/zgx/ui/tests/sidebar_projects_nesting.test.luau:351–404`; `apps/zgx/ui/tests/sidebar_projects_view.test.luau:52–81` | **Two guards prove less than their names imply.** The class tests match selectors under rendered nodes but don't read the plugin's session/group context. The remount test toggles a subtree in one process with the persisted state still loaded; it doesn't demonstrate a new process restores the choice. | Add a probe plugin that outputs the delivered context and assert IDs on normal, cross-project and reopened child rows. Keep the remount test and check actual persistence in a fresh offscreen window. |

## Suspected / unmeasured

| ID | Severity | File:line | Concern and reason | Suggested check/fix |
|---|---|---|---|---|
| S1 | should | `apps/zgx/ui/ds/sidebar.luau:3925–3978,3989` | Each badge's visibility and text independently rebuild the global hand-placement map and scan/allocate the project's owned rows; the folded tile can do it again. The repeated work is visible in code; its impact with many projects or pinned/section chats is not measured. | Measure a status change and a minute tick with a large workspace. Derive counts and badge priority in one cached pass per ownership bucket; share the placement index if needed. |

**Looks sound by inspection.** P1 uses the existing persisted Activity state for both controls. P2's rendered fixtures verify order/indent, ownership filtering and the tested rail flyouts. P7 separates idle folds from actionable children and is disabled in Activity; the two-child threshold is documented and tested. Existing Activity control fixtures are untouched; shelves, ranking and archive sweep remain on the Activity path. P8 covers regular and compact live rows, including a flat child's branch. P3 passes the resolved inherited project to the existing host resolver, keeps explicit target and Cloud rules, and the local tests assert both the queued cwd and the engine's received cwd (at separate seams). No peer permission change was found.

**Not judged at runtime.** Installed behavior, live paired or Cloud launches, plug-in context delivery, localized/narrow layouts, and responsiveness under load. English and Simplified Chinese keys exist for the switch and done fold; widgets weren't rendered in either locale in this review.


## Lead's triage (2026-12-01)

| ID | Call | Why |
|---|---|---|
| R1 | act | P4 says every project header counts its own chats; a real project emptied by rerouting must keep its header and counts (the synthetic Chats bucket still goes). Overrides the lead's step-3 choice "an emptied group is dropped" for real projects. |
| R2 | act | P6 says distinct device ids; the code counts names. The lead's step-4 acceptance of names was wrong. |
| R3 | act | Sorting by the wake time moves rows each minute; a sleeper with a status loses its countdown. |
| R4 | act | Name the parent by the emitted row's nesting state; folded-group case and deep-link fallback. |
| R5 | act | docs/mcp.md, schema text and ADR 0008: one resolution rule; cwd/root qualified per local, restricted peer, full peer. |
| R6 | act | Archived shelf rows in Projects name the folder too. |
| R7 | backlog | The guards are as the plan wrote them; a context-probe plugin and a fresh-window persistence test are new test infrastructure, filed for later. |
| S1 | act where touched | R1 rewrites the tally: one pass per ownership bucket; no separate measurement this generation. |

Each act item is fixed test-first: the new test fails on 824201cb, then passes. No second review round (owner's rule: one per piece).

