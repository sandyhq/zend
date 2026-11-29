# Review round 1 (GPT 6.2 Sol, high; chat 1d6f3291), sorted by the lead

- act: D11 overpromises native pi forks; D12 is shipped behaviour, not a proposal: a sandboxed source falls back to copied history (crates/harness/src/pi/mod.rs, plan round 2). Record shipped behaviour; keep the open policy question (allow a sandboxed state folder as source?) as open. docs/features.md:90 says a sandboxed fork reads a copy in its own state folder: fix that sentence to match round 2.
- act: docs/README.md points the phone at the POC crate apps/zgx-android (lib.rs:1 "Android POC"); the app is apps/zgx/android. Draw standalone, direct phone client and engine peer link separately (docs/features.md:44-52).
- act: edge is not untouched upstream code (fork commits cbae7d75, 19527cf4). Label: the owner's deployment doesn't use it; the QR relay path is retained/legacy. Don't imply it was deleted.
- act: name plans/ideas-intents as the existing exception to "plans live outside this repo".
- dismiss: step 2 unticked in goal.md — already ticked by the lead (6513f622).
- consider: Frame rules cite sources, not decision rows. Label them as repo conventions confirmed at Gate 1.
- act: memory.md: the first goal after this is a candidate (inferred), not chosen.
