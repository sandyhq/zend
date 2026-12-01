# A plugin service can't return an empty JSON array

Kind: task · Found: 2026-11-29, todos plugin (zend-home-repo, feat/agent-todos)

`to_json` (crates/engine/src/plugins/service/vm.rs:1061) emits an array only for a table with len > 0, so an empty list goes to MCP clients as `{}`. The todos tool returns "tasks": {} for an empty list. Wanted: a marker (e.g. `zend.array()`) or a schema-driven rule so empty arrays stay `[]`.
