// Per-run Zend delegation bridge. No global settings or packages are modified.
// Hidden mode (a hidden fork, zend_proto::HiddenRun): `snapshot` names a file
// {name, instructions, tools} read instead of starting a server (no process,
// no token); `hidden` starts the server, lists its tools and stops it before
// the first prompt. Either way the tools are registered as they are, so the
// prompt's prefix stays the source's, and none of them runs. In hidden mode
// session_start returns only once the server has exited (killed after a
// grace, and reaped); a failed discovery throws there, which Pi reports as an
// extension_error before it reads any command, and the run then fails
// before its prompt.
import { spawn } from "node:child_process";
import { readFileSync } from "node:fs";
import { createInterface } from "node:readline";

export default function (pi) {
  let config = JSON.parse(process.env.ZEND_PI_MCP);
  const snapshot = config.snapshot ? JSON.parse(readFileSync(config.snapshot, "utf8")) : undefined;
  if (snapshot) config = {name: snapshot.name, hidden: true};
  const hidden = config.hidden === true;
  let child, lines, nextId = 0;
  // What the server tells its client to know (MCP `instructions`), carried
  // into the system prompt as a section of its own (zend): pi lists MCP
  // servers by name alone, so this is where their guidance reaches the agent.
  let instructions = "";
  const section = `mcp-${String(config.name).toLowerCase().replace(/[^a-z0-9-]+/g, "-")}`;
  const pending = new Map();
  function fail(error) {
    for (const request of [...pending.values()]) request.reject(error);
  }
  function close() {
    fail(new Error("Zend MCP connection closed"));
    lines?.close();
    child?.kill();
    child = undefined;
  }
  // close(), then wait for the server to be gone: SIGKILL after a grace.
  async function stop() {
    const owned = child;
    close();
    if (!owned || owned.exitCode !== null || owned.signalCode !== null) return;
    await new Promise(resolve => {
      const kill = setTimeout(() => owned.kill("SIGKILL"), 2_000);
      const give = setTimeout(resolve, 5_000);
      owned.once("exit", () => { clearTimeout(kill); clearTimeout(give); resolve(); });
    });
  }
  function rpc(method, params, signal) {
    if (!child?.stdin.writable) return Promise.reject(new Error("Zend MCP is not connected"));
    if (signal?.aborted) return Promise.reject(new Error("Zend MCP request cancelled"));
    return new Promise((resolve, reject) => {
      const id = ++nextId;
      const cleanup = () => {
        clearTimeout(timer);
        signal?.removeEventListener("abort", abort);
        pending.delete(id);
      };
      const abort = () => {
        child?.stdin.write(JSON.stringify({jsonrpc: "2.0", method: "notifications/cancelled", params: {requestId: id}}) + "\n");
        cleanup();
        reject(new Error("Zend MCP request cancelled"));
      };
      // wait_for_turn can legitimately wait several minutes.
      const timer = setTimeout(() => {
        cleanup();
        reject(new Error(`Zend MCP ${method} timed out`));
      }, method === "tools/call" ? 660_000 : 15_000);
      pending.set(id, {
        resolve: value => { cleanup(); resolve(value); },
        reject: error => { cleanup(); reject(error); },
      });
      signal?.addEventListener("abort", abort, {once: true});
      child.stdin.write(JSON.stringify({jsonrpc: "2.0", id, method, params}) + "\n", error => {
        if (error) pending.get(id)?.reject(error);
      });
    });
  }
  function register(tools) {
    for (const tool of tools) {
      pi.registerTool({
        name: `${config.name}_${tool.name}`, label: `Zend: ${tool.name}`,
        description: tool.description, parameters: tool.inputSchema,
        async execute(_id, args, signal) {
          if (hidden) throw new Error("This is a hidden fork: it runs no tools.");
          const result = await rpc("tools/call", {name: tool.name, arguments: args}, signal);
          if (result.isError) throw new Error(result.content?.filter(c => c.type === "text").map(c => c.text).join("\n") || "Zend tool failed");
          return {content: result.content, details: result.structuredContent ?? {}};
        },
      });
    }
  }
  let registered = false;
  pi.on("session_start", async () => {
    if (snapshot) {
      if (!registered) {
        instructions = typeof snapshot.instructions === "string" ? snapshot.instructions.trim() : "";
        register(snapshot.tools ?? []);
        registered = true;
      }
      return;
    }
    close();
    child = spawn(config.command, config.args, {
      env: {...process.env, ...config.env}, stdio: ["pipe", "pipe", "inherit"],
    });
    const owned = child;
    const failed = error => { if (child === owned) fail(error); };
    child.on("error", failed);
    child.on("exit", () => failed(new Error("Zend MCP server exited")));
    child.stdin.on("error", failed);
    lines = createInterface({input: child.stdout});
    lines.on("line", line => {
      let message;
      try { message = JSON.parse(line); } catch { return; }
      const request = pending.get(message.id);
      if (!request) return;
      if (message.error) request.reject(new Error(message.error.message));
      else request.resolve(message.result);
    });
    try {
      const init = await rpc("initialize", {protocolVersion: "2024-11-05", capabilities: {}, clientInfo: {name: "zend-pi", version: "1"}});
      instructions = typeof init?.instructions === "string" ? init.instructions.trim() : "";
      child.stdin.write(JSON.stringify({jsonrpc: "2.0", method: "notifications/initialized"}) + "\n");
      const {tools} = await rpc("tools/list", {});
      register(tools);
      // Hidden: the list is all it needed; the server is gone before any prompt.
      if (hidden) await stop();
    } catch (error) {
      if (hidden) await stop();
      else close();
      throw error;
    }
  });
  pi.on("before_agent_start", event => {
    const sections = event.systemPromptOptions?.sections;
    if (!sections) return;
    if (instructions) sections[section] = instructions;
    else delete sections[section];
  });
  pi.on("session_shutdown", close);
  process.once("exit", close);
}
