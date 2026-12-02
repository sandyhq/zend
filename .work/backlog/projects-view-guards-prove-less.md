# Two Projects view guards prove less than their names say

Kind: task · Found: 2026-12-01, review of the Projects view generation (review.md R7)

The class tests (apps/zgx/ui/tests/sidebar_projects_nesting.test.luau:351-404) match selectors under rendered nodes but don't read the context a plugin gets. The remount test (sidebar_projects_view.test.luau:52-81) toggles a subtree in one process with the stored state loaded; it doesn't show a new process restores the choice.

Wanted: a probe plugin that outputs the context it gets, asserting ids on normal, cross-project and reopened child rows; a persistence check in a fresh offscreen window.
