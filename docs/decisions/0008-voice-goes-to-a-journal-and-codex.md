# ADR 0008: Voice goes to a journal on disk, then to Codex

- Status: Accepted
- Date: 2026-11-30

## Context

The owner's most important feature (2026-11-30): voice recording must be stable for many minutes, with fallbacks so no audio is lost, transcribed with the Codex login. Dictation held up to 60 s in memory and transcribed with the local Parakeet model at the end; a crash lost everything. sandy (`plugins/provider-codex/src/ai/chatgpt-client.ts`) already transcribes through ChatGPT's private endpoint with the Codex login, one recording up to 20 MB per request.

## Decision

- **Endpoint.** `POST https://chatgpt.com/backend-api/transcribe`, multipart `file`, `model=gpt-transcribe`, optional `prompt`, with the ChatGPT headers sandy sends (`crates/voice/src/codex.rs`). reqwest from Rust; chatgpt.com answered without a Cloudflare challenge (20 s: HTTP 200 in 1.0–1.3 s). The token is read from the Codex CLI's or pi's login and never written.
- **Journal.** Per recording a folder with `journal.json` and one raw 16 kHz mono 16-bit PCM file per part, fsynced every second; recovery reads whole frames. The audio callback only fills a lock-free ring buffer.
- **Parts, not a stream.** Parts cut at pauses (8–30 s) go to Codex one by one, in order, as they close: near-live text, and a failed request costs one part, not the recording.
- **Fallback chain.** Codex (4 tries) → Parakeet on the device → the part is kept with its audio and retried later. A part is never deleted while it isn't transcribed.

Rejected:
- One growing WAV: its header is wrong after a crash.
- Opus or FLAC on the fly: an encoder in the real-time path and a codec dependency, for 58 MB per 30 min that disk holds easily.
- Fixed 20 s parts: they split words. Overlapping parts: duplicate words to remove.
- The Realtime API: not known to be open to the Codex login; parts give near-live text with the endpoint sandy proves.
- Running sandy's TypeScript, or curl: reqwest works and keeps it in one process.

## Consequences

- The endpoint is private: an OpenAI change can break it at any time. The fallback keeps the audio and the text (slower, from Parakeet), not the quality.
- 30 minutes is about 90 requests against the subscription's quota; whether the endpoint limits that is unknown. A quota error is not retried.
- Audio now leaves the device (to OpenAI) and is kept on disk: dictation for 7 days after its words are in the draft (a part marked `delivered`; one never delivered is kept and offered again), memos until the memo is deleted. Only the person's × on a held recording deletes at once.
- Parakeet slower than real time on a weak machine makes the text lag while Codex is down; the audio is safe either way.
