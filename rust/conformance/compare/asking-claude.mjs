/**
 * A Claude Code that uses exactly the tools a scenario tells it to, in that order, and writes down what it was told
 * about each. A prompt that says `play <name>` plays that list, and the answers are in `did/<name>.json`, as with
 * `asking-agent.mjs`.
 *
 * What it can do: `{ use: tool, input, where?, asks?, context?, later? }` puts a tool to the hooks, says that it runs
 * `where`, and asks whether it may use it if they say so, or if it `asks` anyway, with more `context` for whoever
 * decides. It asks `later` by that many milliseconds, so that what it said before is written by then. A tool of an MCP
 * server is then called. `{ host }` has its sandbox ask for a host, and `{ write, content }` writes a file without
 * asking anybody, before anything else happens. `{ together: [action, …] }` does several, each without waiting for
 * the one before, and `{ wait: file }` waits until the scenario takes away the file that it makes. With `leaves` it then
 * leaves open what it asks: it `withdraws` that, `ends` its turn or `exits`. `{ told: file }` makes the file and waits
 * until its turn is interrupted.
 */
import { appendFileSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { cancelled, letGo, together, wroteDown } from "./asking.mjs";
import { asClaudeCode, connection } from "./judging-agent.mjs";

function serve({ plays, log }) {
  const note = (said) => appendFileSync(log, `${JSON.stringify(said)}\n`);
  note({ pid: process.pid, arguments: process.argv.slice(2), variables: Object.keys(process.env).sort() });
  let count = 0;

  async function use(turn, { use: tool_name, input: tool_input = {}, where = process.cwd(), asks, context, later }) {
    const tool_use_id = `toolu_${++count}`;
    const what = { tool_name, tool_input, tool_use_id };
    turn.content([{ type: "tool_use", id: tool_use_id, name: tool_name, input: tool_input }]);
    const input = { hook_event_name: "PreToolUse", ...turn.ids, transcript_path: "", cwd: where, ...what };
    const hooked = [];
    for (const callback_id of turn.hooks("PreToolUse", tool_name)) {
      const { response } = await turn.control({ subtype: "hook_callback", callback_id, tool_use_id, input });
      const { permissionDecision: said, permissionDecisionReason: why } = response?.hookSpecificOutput ?? {};
      if (said) hooked.push({ said, why });
    }
    const said = (one) => hooked.some((hook) => hook.said === one);
    const did = { ...(hooked.length > 0 && { hooked }) };
    if (!said("deny") && (asks || said("ask"))) {
      if (later) await new Promise((resolve) => setTimeout(resolve, later));
      const asked = { subtype: "can_use_tool", tool_name, input: tool_input, tool_use_id, ...context };
      const { response, error } = await turn.control(asked);
      did.answer = response ?? { error };
    }
    const may = !said("deny") && (did.answer ?? { behavior: "allow" }).behavior === "allow";
    const [, server_name, name] = /^mcp__(.+?)__(.+)$/.exec(tool_name) ?? [];
    if (may && server_name) {
      const params = { name, arguments: tool_input, _meta: { "claudecode/toolUseId": tool_use_id } };
      const message = { jsonrpc: "2.0", id: count, method: "tools/call", params };
      const { response } = await turn.control({ subtype: "mcp_message", server_name, message });
      did.came = response?.mcp_response?.result ?? response?.mcp_response ?? response;
    }
    turn.gave(tool_use_id, may ? "Done." : "Refused.", !may);
    return did;
  }

  const wire = connection();
  const leave = {
    withdraws() {
      for (const request_id of wire.waiting.keys()) wire.send({ type: "control_cancel_request", request_id });
    },
    ends: (turn) => turn.end(),
    exits: () => process.exit(3),
  };
  const stop = cancelled();

  async function act(turn, action) {
    if (action.wait) {
      const waited = await letGo(action.wait);
      leave[action.leaves]?.(turn);
      return waited;
    }
    if (action.told) return stop.told(action.told);
    if (action.together) return together(action.together, (one) => act(turn, one));
    if (action.write) return writeFileSync(action.write, action.content);
    if (!("host" in action)) return use(turn, action);
    const { host } = action;
    const asked = { subtype: "can_use_tool", tool_name: "SandboxNetworkAccess", input: { host } };
    const { response, error } = await turn.control({ ...asked, tool_use_id: `host_${++count}` });
    return response ?? { error };
  }

  async function play(turn, prompt) {
    const name = /play (\S+)/.exec(prompt)[1];
    note({ plays: name });
    const did = [];
    let over = false;
    const end = () => {
      over = true;
      turn.end();
    };
    for (const action of JSON.parse(readFileSync(plays, "utf8"))[name])
      did.push({ action, answer: await act({ ...turn, end }, action) });
    if (over) return;
    await wroteDown(process.cwd(), name, did);
    turn.say("Played.");
    end();
  }

  const hear = ({ told }) => told.request?.subtype === "interrupt" && stop.now();
  asClaudeCode({ ...wire, note: hear, judge: play });
}

/** Be Claude Code. `plays` is the file with the plays, and `dir` is where each of these processes keeps a log. */
export function run({ plays, dir }) {
  const [word, what] = process.argv.slice(2);
  if (word === "--version") console.log("2.1.357 (Claude Code)");
  else if (word === "auth" && what === "status")
    console.log(JSON.stringify({ loggedIn: true, authMethod: "claude.ai", apiProvider: "firstParty" }));
  else serve({ plays, log: join(dir, `${String(process.hrtime.bigint()).padStart(20, "0")}-${process.pid}.jsonl`) });
}
