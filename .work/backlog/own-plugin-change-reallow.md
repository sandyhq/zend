# Changing an own plugin forces remove and reinstall, and wipes what it keeps

Kind: task · Found: 2026-11-29, building the todos plugin (zend-home-repo, feat/agent-todos)

Owner, 2026-11-29: "i have to remove it every time since it changed".

Each reinstall of a changed own plugin (same permissions, same version) leaves it tampered/pending; with service and session.instructions the person must allow it again, and in practice removed it first. Removing it deleted its service store (~/.zend/plugins/.storage/todos.service.json): every chat's todo list was gone.

Wanted: a changed own plugin with the same permissions shows "changed, allow again" and one click re-allows it; removing a plugin keeps (or asks about) what it stored.
