# Voice recording in Zend is stable for 30 minutes, loses no audio, and transcribes near-live with the Codex login, falling back to Parakeet

Ticket: none · Branch: feat/voice-recording
Review: yes
Follows: none · Why now: the owner's most important feature (2026-11-30): "die sprachaufnahme MUSS STABIL SEIN und viele minuten aufnehmen können und fallbacks haben, dass die daten nicht verloren gehen"

Plan and decisions: zend-home-repo `plans/voice-recording/` (proposal.md, design.md, tasks.md, commit e08ffc0). Checks run on the build server through `infra/dev/on-server.sh` (committed HEAD only).

## Done when

- [ ] A 20-second speech clip is transcribed by Codex `gpt-transcribe` from Rust with the server's own Codex login (real call, about 20 s of subscription quota per run) — check: `CHECKOUT=zend-voice infra/dev/on-server.sh --host crates/voice/scripts/codex-live.sh`
- [ ] A recording's audio is on disk within 1 s: a journal cut off mid-write recovers every whole frame, and segments are cut in pauses — check: `CHECKOUT=zend-voice infra/dev/on-server.sh cargo nextest run --no-fail-fast -p zend-voice -E 'test(/journal|segment/)'`
- [ ] 30 minutes of speech (fed faster than real time through the whole pipeline, mock Codex server) come back as a transcript of every segment in recording order, with resident memory within +50 MB of its start — check: `CHECKOUT=zend-voice infra/dev/on-server.sh cargo nextest run --no-fail-fast -p zend-voice --run-ignored all -E 'test(/thirty_minutes/)'`
- [ ] A recording process killed with SIGKILL at minute 10 leaves a journal that recovers at least 599 s of audio — check: `CHECKOUT=zend-voice infra/dev/on-server.sh cargo nextest run --no-fail-fast -p zend-voice --run-ignored all -E 'test(/killed_at_minute_ten/)'`
- [ ] Codex unreachable, failing, or logged out → the segment is transcribed by Parakeet and marked local (logged out also gives a hint naming `codex login`); Parakeet missing too → the segment is kept with its audio, and a retry transcribes it later; the text stays in recording order — check: `CHECKOUT=zend-voice infra/dev/on-server.sh cargo nextest run --no-fail-fast -p zend-voice -E 'test(/queue/)'`
- [ ] Composer dictation: a tap locks the recording, blur keeps a locked recording, segments arrive in order at the dictation point as separate undo steps, a warning at 25 min, a stop at 30 min, an unfinished recording is offered at the next start, Settings → Voice shows the service and the login state — check: `CHECKOUT=zend-voice infra/dev/on-server.sh sh -c 'cd apps/zgx && cargo nextest run --no-fail-fast -p zend-zgx --test it -E "test(/dictation/)"'`
- [ ] Ideas memos: a memo killed mid-recording is recovered with its audio, and its transcript grows while it records — check: `CHECKOUT=zend-voice infra/dev/on-server.sh sh -c 'cd apps/zgx && cargo nextest run --no-fail-fast -p zend-zgx -E "test(/ideas/)"'`
- [ ] A complete dictation journal is deleted after 7 days; a journal with a kept segment and Ideas memos never — check: `CHECKOUT=zend-voice infra/dev/on-server.sh cargo nextest run --no-fail-fast -p zend-voice -E 'test(/retention/)'`
- [ ] The owner dictates 20 minutes in the installed app; text appears a few seconds after each pause and nothing is missing — accepted:

## Plan

- [x] 1. G1: speech fixtures (public domain), Codex transcribe client, token from `~/.codex/auth.json` or pi's `openai-codex` login (read only), live example and `crates/voice/scripts/codex-live.sh` — doer: child
- [x] 2. G2: lock-free ring buffer from the audio callback, disk journal (`journal.json` + `seg-NNNN.pcm`, fsync every 1 s), segmenter, recovery listing — doer: child
- [x] 3. G3: transcription queue with retry and fallbacks, the long-recording session that joins capture, journal, segmenter and queue (30 min cap, 25 min warning), the 30-minute and SIGKILL tests — doer: child
- [x] 4. G4: composer dictation on the long session (tap to lock, live segments, undo steps, recording bar, recovery prompt, test microphone, Settings → Voice) — doer: child
- [x] 5. G5: Ideas memos on the journal, live transcript, crash recovery — doer: child
- [x] 6. G6: retention sweep at start and every 6 h — doer: child
- [x] 7. Docs: CHANGELOG.md, docs/features.md, docs/reference/desktop-dictation.md, an ADR for the endpoint and the journal — doer: self
- [x] 8. Whole workspace and apps/zgx test runs compared with the main baseline — doer: child
- [x] 9. Review round (GPT-6.2 Sol, the code was written by Claude) — doer: child
- [ ] 10. Stage an installable build and a switch script for the owner — doer: self

## Lessons

<!-- what this generation learned, one line each, ending " — check: `<cmd>`" or " — no check: <reason>" -->
- pi's read tool truncates large files; writing its output back cut 64 lines from CHANGELOG.md and docs/features.md. Edit big files in place (edit tool, python), and look at the diff stat before committing — check: `git diff --stat HEAD~1` shows only the lines meant

## Feedback

<!-- the owner's words at close, if any -->

## Receipts

- yes to the proposal at e08ffc0 (zend-home-repo plans/voice-recording): owner, 2026-11-30: "just build it"

## Where it stands

2026-11-30: generation started; steps 1 and 2 go to children in parallel.
