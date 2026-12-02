# e2e flows: a stand-in Zend you can see

`scripts/e2e/run.sh <flow>` runs a stand-in Zend ([docs/reference/test-instance.md](../../docs/reference/test-instance.md)): its own engine, data folder and window. The window is drawn on a private Xvfb display and never shown (`ZGX_OFFSCREEN=1`). The script drives it through `zgx inspect` as a person would: it clicks, types and waits. Each step saves a picture and its assertions. Use it for any change to what the window shows. A node-tree test against a stand-in engine never sees the screen.

```sh
CHECKOUT=<name> infra/dev/on-server.sh --host scripts/e2e/run.sh improve-prompt
CHECKOUT=<name> infra/dev/on-server.sh --host env E2E_TEMPLATE=$HOME/zend-build/e2e-templates/<id> scripts/e2e/run.sh improve-prompt
```

It runs on the build server's host. The build runs in the container (`infra/dev/run.sh`); Xvfb, Mesa's software Vulkan (lavapipe) and node 22+ for Pi are on the host. Commit first: only HEAD travels. Then copy the pictures back and look at each one:

```sh
ssh AI 'tar -C ~/zend-build/checkouts/<name>/target -cf - e2e' | tar -C target -xf -
```

## What a run makes

For each flow, `target/e2e/<flow>/`:

| File | What |
|---|---|
| `NN-<step>.png` | the window at that step (`-<part>.png`: one node alone, e.g. `-strip`) |
| `index.md`, `index.tsv`, `index.json` | each step's picture and assertions, pass or FAIL, with the numbers |
| `logs/` | engine, window, Xvfb and mock model logs, the requests the model got, and each step's `zgx inspect tree --all` |

The run exits 0 when every assertion passed, 1 when one failed (the summary names each one), and 2 when the stand-in couldn't be set up.

A picture of a node is drawn alone (`Ui::draw`: Linux can't read the window's last frame). Nothing behind the node is in it, and where it paints nothing the picture is transparent. To see one node drawn over another, take a picture of a node that holds both (the whole window by default).

## The stand-in

- A fresh data folder each run, with a project (a git folder) and a local Pi chat, "E2E chat", that has one finished turn.
- The model is `mock/mock-model` ([lib/provider.mjs](lib/provider.mjs)), offline and free. An Improve prompt request (`<draft>`) gets `IMPROVED`; any other request gets "Mock reply N".
- The flow's `plugins` are copied into the data folder as own plugins and allowed what they ask. A plugin preview arranges its copy the same way. Nothing is signed: the engine treats an own plugin as yours.
- `E2E_TEMPLATE=<dir>` copies that template into the data folder and makes it active. It runs as a preview, as an agent's `use_template` would.
- The build and Pi are kept in `~/.cache/zend-e2e/<checkout folder>` (`E2E_CACHE`), outside the checkout, which the server's runner cleans before each run (so copy the pictures back before the next run). `E2E_SKIP_BUILD=1` reuses that build. `E2E_KEEP=1` keeps the scratch folder.

## Adding a flow

Write `flows/<name>.mjs`:

```js
export const plugins = [];                  // plugin folders to allow, relative to the repo

export async function run(t) {
  t.step('new chat');                       // NN-new-chat.png
  t.click('role:button "New chat"');        // targets as `zgx inspect` takes them
  t.check('a new chat page shows', t.wait('#chat-home', 15000));
  t.shoot();                                // the window; t.shoot('#id', 'part') for one node
}
```

`t` has `step`, `shoot`, `check(what, ok, detail)`, `note`, `click`, `type`, `key`, `wait(target, ms, ...flags)`, `exists`, `first(...targets)`, `box(target)` (`{x, y, w, h}` in window points), `tree`, `state`, `set`, and `chat` (`{id, title}`). For questions about a picture, [lib/png.mjs](lib/png.mjs) has `opacity` and `ink`. Don't compare a picture with a stored one: ask what a person would ask about it. Each step gets one picture, and an agent and a reviewer look at each one. [flows/new-chat.mjs](flows/new-chat.mjs) is the smallest flow.
