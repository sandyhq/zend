// Hidden fork guard (zend_proto::HiddenRun): the fork sees every tool the
// source chat sees, so its prompt prefix stays the source's, and runs none.
// Loaded before every other extension Zend adds; each tool call, built-in,
// Zend's, a plugin's or one of the owner's extensions', is refused before it
// runs, and `terminate` ends the agent after that batch with no follow-up
// request. The fork is one request: every compaction is cancelled (it would
// rewrite the prefix; the run ends as too big), and any turn after the
// first (a follow-up after a refused batch, an auto-retry) is aborted.
// All of it holds in this process only: no setting of the owner's changes.
export default function (pi) {
  let turns = 0;
  pi.on("tool_call", () => {
    return {block: true, reason: "This is a hidden fork: it runs no tools. Answer in text.", terminate: true};
  });
  pi.on("session_before_compact", () => ({cancel: true}));
  pi.on("turn_start", (_event, ctx) => {
    turns += 1;
    if (turns > 1) ctx.abort();
  });
}
