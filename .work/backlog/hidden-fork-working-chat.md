# A hidden fork of a working chat

Kind: task · Found: 2026-12-01, while re-planning Improve prompt (feat/improve-prompt, D3)

The hidden fork (crates/engine/src/hidden_fork.rs, planned) refuses a chat that is working (`source_running`): its session file is being written, and a native fork cut at the last settled turn while a turn runs is unchecked (research.md lists busy-chat forking as unverified).

Wanted: improve a draft while the agent works (the owner drafts the next message then). Needs: a cut at the last settled turn of a file being appended to, a check that the fork's prefix still hits the cache, and what the strip says when the turn settles meanwhile.
