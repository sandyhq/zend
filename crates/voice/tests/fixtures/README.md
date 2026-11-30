# Speech fixtures

Real human speech for the Codex transcription checks (`scripts/codex-live.sh`, G2/G3 tests). No text-to-speech exists on the dev machines, so these are cut from a public-domain recording.

| | |
|---|---|
| Source | LibriVox, *Alice's Adventures in Wonderland* by Lewis Carroll, chapter 1, 64 kbps MP3 |
| URL | https://archive.org/download/alice_in_wonderland_librivox/wonderland_ch_01_64kb.mp3 (item: https://archive.org/details/alice_in_wonderland_librivox) |
| Licence | Public domain. The book is public domain, and LibriVox dedicates its recordings to the public domain (https://librivox.org/pages/public-domain/). |
| Format | 16 kHz, mono, signed 16-bit PCM WAV |

Cut with:

```sh
ffmpeg -ss 32.0 -t 20 -i wonderland_ch_01_64kb.mp3 -ar 16000 -ac 1 -c:a pcm_s16le speech-20s.wav
ffmpeg -ss 32.0 -t 60 -i wonderland_ch_01_64kb.mp3 -ar 16000 -ac 1 -c:a pcm_s16le speech-60s.wav
```

Both start 32 s into the chapter (in a pause, after the reader's intro). The 60 s clip contains 10 pauses of 0.4 s or more (`silencedetect=noise=-35dB:d=0.4`), so it exercises silence handling.

## Clips and the words they contain

Verified against the Codex transcription (`gpt-transcribe`) of each clip, which matched the book text.

| Clip | Length | Distinctive words |
|---|---|---|
| `speech-20s.wav` | 20 s | sleepy, stupid, daisy, rabbit, pink |
| `speech-60s.wav` | 60 s | waistcoat, curiosity, hedge, hurried, watch |

`speech-60s.wav` begins with the same sentences as `speech-20s.wav`, so it contains those five words too.

`codex-live.sh` reads the expected words for `speech-20s.wav` from the `speech-20s.wav` row of the table above (last column): at least 3 of them must appear in the transcript, so keep that row's format.
