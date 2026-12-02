# A recovered dictation lands at the caret, not where its words belong

Kind: task · Found: 2026-11-30, voice review round 2 (feat/voice-recording)

When a locked recording has a part that was kept (not transcribed) and later parts were inserted, recovering the kept part at the next start inserts it at the current caret (apps/zgx/ui/screens/chat/dictation.luau ~205-208, 289-297; apps/zgx/src/dictation.rs skips delivered parts ~485-496). With A kept and B inserted, the draft can read "B A". No words are lost, only their order. Wanted: remember each part's position in the draft (or the neighbour's text) and insert there, or at least insert before the first delivered part of the same recording. Ideas rebuilds the transcript by index and is not affected.
