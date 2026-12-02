# Plugins can't tell a fork from its source

Kind: task · Found: 2026-11-29, while planning the agent todos plugin (zend-home-repo, feat/agent-todos)

Owner, 2026-11-29: "a fork copies the parents list" (the todos plugin's per-chat todo list), and "after: plugin first, zend change as its own generation".

A plugin sees a chat's parent (`run.preparing` with sessions.read), but not that it is a fork: a side-chat fork carries `parent_chat_id` and kind side or none, the same as a side chat the person started; a standalone fork has no parent and no kind (`crates/engine/src/rpc.rs:4351-4366`, `crates/proto/src/entities.rs:315-330`). The plugin service can't read a transcript either.

Wanted: plugins with sessions.read learn that a chat is a fork, of which chat, and at which cut (the copied message), e.g. a `forkedFrom` on the chat record or a `chat.forked` event. Then the todos plugin copies the source's list as it stood (or as it stands now: decide in the plan).
