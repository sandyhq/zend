# A restored draft keeps a chip whose file is gone

Kind: task · Found: 2026-11-30, keep every chat's draft across restarts (feat/voice-recording)

Drafts of every chat are now restored after a restart (apps/zgx/ui/screens/chat/shared.luau, ui.persist "chat_drafts"). A chip whose file was deleted meanwhile still loads as a chip; sending it probably fails at upload (untested). Wanted: on restore, drop or mark chips whose file no longer exists (a host exists check).
