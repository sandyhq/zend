// Hidden fork guard (zend_proto::HiddenRun): the fork sees every tool the
// source chat sees, so its prompt prefix stays the source's, and runs none.
// Loaded before every other extension Zend adds; each tool call, built-in,
// Zend's, a plugin's or one of the owner's extensions', is refused before it
// runs, and `terminate` ends the agent after that batch with no follow-up
// request. Should a Pi ever start another turn after a refused batch, the
// guard aborts it there.
export default function (pi) {
  let refused = false;
  pi.on("agent_start", () => { refused = false; });
  pi.on("tool_call", () => {
    refused = true;
    return {block: true, reason: "This is a hidden fork: it runs no tools. Answer in text.", terminate: true};
  });
  pi.on("turn_start", (_event, ctx) => {
    if (refused) ctx.abort();
  });
}
