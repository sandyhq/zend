# Resources

External sources this repo depends on: link, what it is for, when to read it. Copies, if any, are kept outside the repo in `${XDG_CACHE_HOME:-~/.cache}/zen/resources/`; none have been made yet.

| Source | Link | What it is for | Read it when |
|---|---|---|---|
| Upstream Zend (Zeron) | https://github.com/zeronsh/zend | The app this fork came from. Its history is in `main` up to 2026-11-10 ([fork.md](../fork.md)) | taking an upstream change, or reading why upstream did something |
| zengx | https://github.com/sandyhq/zengx | The zgx toolkit the window builds against, pinned at one commit (every `rev` in `apps/zgx/Cargo.toml`); its `FORK.md` lists the fork's edits to upstream zgx | changing the window's toolkit, moving the pin, taking upstream zgx ([fork.md](../fork.md), "zgx") |
| Upstream zgx | https://github.com/zeronsh/zgx (inferred from fork.md: "zeronsh/zgx's `main`") | The toolkit zengx is based on | taking upstream zgx into zengx |
| Pi docs | `/home/feysen/.pi/agent/install/releases/1.5.2/node_modules/@earendil-works/pi-coding-agent/docs` (pi 1.5.2, on the owner's machine) | The harness the owner uses most: RPC mode, extensions, SDK. Zend launches `pi --mode rpc` ([pi.md](../pi.md)) | changing the Pi adapter, native fork, anything that depends on Pi's behaviour |
| Plans | `sandyhq/zend-home-repo`, folder `plans/` | The owner's plans (proposal, design, tasks, reports) for this fork, one folder per plan, e.g. `pi-native-fork`, `client-server`, `android-zgx-app`. [roadmap.md](../roadmap.md) names them | starting work that a plan describes; finding why a feature was built |
| Program Status Protocol (OSC 7501) | https://www.superlogical.com/rex/docs/build/program-status | How terminals report an agent's status ([program-status.md](../program-status.md)) | changing terminal status handling |
