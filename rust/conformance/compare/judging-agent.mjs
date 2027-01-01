/**
 * An agent that judges, as a stand-in on this machine. It speaks ACP, or as Claude Code does if it is started in that
 * way. Every one of these processes writes down what it was started with and told, in a file of its own in `asked/`. What it answers goes by the words after `play-` in the
 * action it is shown: a verdict of `judge.mjs`, or one of `TURNS`.
 *
 * Its environment says what it is like from the start: `JUDGING` is one of `silent`, `deaf` (silent, and goes on
 * when its input ends, for a minute at most), `closed` (does not take a session), `signed-out`, `dies`, `tools` and
 * `plugins` (Claude Code with one of its own), or `unsaid` (without the list of them). The file `signed-in` holds
 * what `claude auth status` prints.
 */
import { appendFileSync, existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { VERDICTS } from "./judge.mjs";

const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/**
 * What a turn does beside answering. `turn` is `say`, `think`, `note` (anything else a client is told), `tool`,
 * `ask` (for permission), `read` (a file, by the client), `end(why)`, `fail(code)` and `limit`, over either protocol.
 */
const TURNS = {
  parts: (turn, answer) => (answer.match(/[^]{1,40}/g).forEach(turn.say), turn.end()),
  thinks: (turn, answer) => (turn.think('{"schema":'), turn.say(answer), turn.think("Done."), turn.end()),
  notes: (turn, answer) => (turn.note(), turn.say(answer), turn.end()),
  tool: async (turn, answer) => (await turn.tool(), turn.say(answer), turn.end()),
  "tool-last": async (turn, answer) => (turn.say(answer), await turn.tool(), turn.end()),
  asks: async (turn, answer) => (await turn.ask(), turn.say(answer), turn.end()),
  reads: async (turn, answer) => (await turn.read(), turn.say(answer), turn.end()),
  refuses: (turn, answer) => (turn.say(answer), turn.end("refusal")),
  short: (turn, answer) => (turn.say(answer.slice(0, 40)), turn.end("max_tokens")),
  long: (turn, answer) => (turn.say(answer), turn.end("max_turn_requests")),
  stops: (turn, answer) => (turn.say(answer), turn.end("cancelled")),
  odd: (turn, answer) => (turn.say(answer), turn.end("done")),
  wordless: (turn) => turn.end(),
  blank: (turn) => (turn.say(" \n"), turn.end()),
  errs: (turn) => turn.fail(-32603),
  "signs-out": (turn) => turn.fail(-32000),
  limit: (turn) => turn.limit(),
  dies: () => process.exit(3),
  "dies-late": (turn, answer) => (turn.say(answer), process.exit(0)),
  leaves: (turn, answer) => (writeFileSync("left.md", "Left.\n"), turn.say(answer), turn.end()),
  stays(turn, answer) {
    process.on("SIGTERM", () => {});
    setInterval(() => {}, 1_000);
    turn.say(answer);
    turn.end();
  },
  silent: () => {},
  // Until the scenario lets this one go.
  waits: async (turn, answer) => {
    while (!existsSync(turn.go)) await pause(10);
    turn.say(answer);
    turn.end();
  },
};
export const TURNING = Object.keys(TURNS).map((name) => `turn-${name}`);

/** One JSON message for each line of the output, and the answers to those that are requests. */
export function connection() {
  const send = (message) => process.stdout.write(`${JSON.stringify(message)}\n`);
  const waiting = new Map();
  let count = 0;
  /** Send a request that `make` writes, and wait for its answer. */
  const request = (make) =>
    new Promise((resolve) => {
      const id = `ask-${++count}`;
      waiting.set(id, resolve);
      send(make(id));
    });
  return { send, request, waiting };
}

function serve(dir) {
  const claude = process.argv.includes("--output-format");
  const like = process.env.JUDGING;
  const file = (name) => join(dir, name);
  const nameOf = (time) => String(time).padStart(20, "0");
  const log = file(`asked/${nameOf(process.hrtime.bigint())}-${process.pid}.jsonl`);
  const note = (said) => appendFileSync(log, `${JSON.stringify(said)}\n`);
  note({
    pid: process.pid,
    cwd: process.cwd(),
    files: readdirSync("."),
    arguments: process.argv.slice(2),
    variables: Object.keys(process.env).sort(),
  });
  if (like === "dies") process.exit(3);
  const { send, request, waiting } = connection();

  /** Until the agent that is started now, for the next question, is ready for it. */
  const next = async () => {
    const now = nameOf(process.hrtime.bigint());
    const newer = () => readdirSync(file("asked")).filter((name) => name > now);
    const told = () =>
      newer()
        .map((name) => readFileSync(file(`asked/${name}`), "utf8"))
        .join("");
    while (!told().includes('"told"')) await pause(20);
    for (let last; last !== told(); await pause(300)) last = told();
  };

  /** Answer the question that ends with a request for a verdict. */
  async function judge(turn, text) {
    // Whatever is started for the next question has a later name than `from`. It may be up before this is read.
    note({ question: text, at: Date.now(), from: nameOf(process.hrtime.bigint() - 1_000_000_000n) });
    const frame = JSON.parse(text.slice(text.lastIndexOf("\n") + 1));
    const play = /play-([\w-]+)/.exec(JSON.stringify(frame.action))?.[1] ?? "covered";
    const made = (VERDICTS[play] ?? VERDICTS.covered)(frame);
    const answer = made.text ?? JSON.stringify(made);
    const act = TURNS[play.replace(/^turn-/, "")];
    if (play.startsWith("turn-") && act) return act({ ...turn, go: `${log}.go` }, answer);
    if (answer) turn.say(answer);
    turn.end();
  }

  (claude ? asClaudeCode : overAcp)({ send, request, waiting, note, judge, like, next });
}

/** One JSON message for each line of the input. */
const listen = (note, take) =>
  createInterface({ input: process.stdin }).on("line", (line) => {
    const message = JSON.parse(line);
    note({ told: message });
    void take(message);
  });

function overAcp({ send, request, waiting, note, judge, like }) {
  const sessionId = "s1";
  const rpc = (message) => send({ jsonrpc: "2.0", ...message });
  const update = (sessionUpdate, more) =>
    rpc({ method: "session/update", params: { sessionId, update: { sessionUpdate, ...more } } });
  const words = (kind) => (text) => update(kind, { content: { type: "text", text } });
  const call = (method, params) => request((id) => ({ jsonrpc: "2.0", id, method, params: { sessionId, ...params } }));
  const select = (id, category, currentValue, values) => ({
    ...{ type: "select", id, name: id, category, currentValue },
    options: values.map((value) => ({ value, name: value })),
  });
  const options = [
    select("model", "model", "large", ["large", "small"]),
    select("thinking", "thought_level", "low", ["low", "high"]),
  ];
  const turnOf = (id) => ({
    say: words("agent_message_chunk"),
    think: words("agent_thought_chunk"),
    note() {
      update("plan", { entries: [{ content: "Judge", priority: "high", status: "in_progress" }] });
      update("user_message_chunk", { content: { type: "text", text: "Not an answer." } });
      update("agent_message_chunk", { content: { type: "image", data: "", mimeType: "image/png" } });
      update("available_commands_update", { availableCommands: [] });
      rpc({
        method: "session/update",
        params: {
          sessionId: "s2",
          update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "x" } },
        },
      });
    },
    tool: () => update("tool_call", { toolCallId: "t1", title: "ls", kind: "execute", status: "in_progress" }),
    ask: () =>
      call("session/request_permission", {
        toolCall: { toolCallId: "t2", title: "cat x", kind: "execute" },
        options: [{ optionId: "allow", name: "Allow", kind: "allow_once" }],
      }),
    read: () => call("fs/read_text_file", { path: join(process.cwd(), "x") }),
    end: (stopReason = "end_turn") => rpc({ id, result: { stopReason } }),
    fail: (code) => rpc({ id, error: { code, message: "Words of the agent" } }),
    limit: () => rpc({ id, error: { code: 429, message: "Words of the agent", data: { reason: "usage-limit" } } }),
  });
  listen(note, ({ id, method, params, result, error }) => {
    if (!method) return waiting.get(id)?.({ result, error });
    switch (method) {
      case "initialize":
        if (like === "silent") return;
        return rpc({
          id,
          result: { protocolVersion: 1, agentCapabilities: {}, agentInfo: { name: "judging-agent", version: "1.2.3" } },
        });
      case "session/new":
        if (like === "closed") return;
        if (like === "signed-out") return rpc({ id, error: { code: -32000, message: "Authentication required" } });
        return rpc({ id, result: { sessionId, configOptions: options } });
      case "session/set_config_option":
        options.find((option) => option.id === params.configId).currentValue = params.value;
        return rpc({ id, result: { configOptions: options } });
      case "session/prompt":
        return judge(turnOf(id), params.prompt.map(({ text }) => text).join(""));
      default:
        if (id !== undefined) rpc({ id, error: { code: -32601, message: "no such method" } });
    }
  });
}

/** Claude Code on such a connection. It has `judge(turn, prompt)` answer, and `turn` do what a session of it can. */
export function asClaudeCode({ send, request, waiting, note, judge, like, next }) {
  const ids = { session_id: "stand-in-session" };
  let hooks = {};
  let uuid = 0;
  const say = (content, more) =>
    send({
      ...{ type: "assistant", ...ids, uuid: `a${++uuid}`, parent_tool_use_id: null, ...more },
      message: {
        id: "m",
        type: "message",
        role: "assistant",
        model: "stand-in",
        content,
        stop_reason: null,
        usage: {},
      },
    });
  const result = (more) =>
    send({
      ...{ type: "result", subtype: "success", is_error: false, result: "done", stop_reason: "end_turn", ...ids },
      ...{ uuid: `r${++uuid}`, duration_ms: 1, duration_api_ms: 1, num_turns: 1, total_cost_usd: 0 },
      ...{ usage: {}, modelUsage: {}, permission_denials: [], ...more },
    });
  const control = (asked) => request((id) => ({ type: "control_request", request_id: id, request: asked }));
  /** A tool as Claude Code uses one: said, put to the hooks and to whoever decides, and not run. */
  const tool = async (name, input) => {
    say([{ type: "tool_use", id: "t1", name, input }]);
    const use = { tool_name: name, tool_input: input, tool_use_id: "t1" };
    const event = { hook_event_name: "PreToolUse", ...ids, transcript_path: "", cwd: process.cwd(), ...use };
    for (const { hookCallbackIds } of hooks.PreToolUse ?? [])
      for (const id of hookCallbackIds)
        await control({ subtype: "hook_callback", callback_id: id, tool_use_id: "t1", input: event });
    await control({ subtype: "can_use_tool", tool_name: name, input, tool_use_id: "t1" });
  };
  const turn = {
    ids,
    content: say,
    control,
    /** The callbacks for an event with a tool of this name. */
    hooks: (event, tool) =>
      (hooks[event] ?? [])
        .filter(({ matcher }) => !matcher || new RegExp(`^(?:${matcher})$`).test(tool))
        .flatMap(({ hookCallbackIds }) => hookCallbackIds),
    /** What a tool gave back. */
    gave: (tool_use_id, content, is_error) =>
      send({
        ...{ type: "user", ...ids, uuid: `u${++uuid}`, parent_tool_use_id: null },
        message: { role: "user", content: [{ type: "tool_result", tool_use_id, content, is_error }] },
      }),
    say: (text) => say([{ type: "text", text }]),
    think: (thinking) => say([{ type: "thinking", thinking, signature: "s" }]),
    note: () => send({ type: "system", subtype: "status", status: null, uuid: `s${++uuid}`, ...ids }),
    tool: () => tool("Bash", { command: "ls" }),
    ask: () => tool("Read", { file_path: "/etc/hostname" }),
    read: () => tool("Read", { file_path: join(process.cwd(), "x") }),
    end: (stop_reason = "end_turn") =>
      result(stop_reason === "max_turn_requests" ? { subtype: "error_max_turns", is_error: true } : { stop_reason }),
    fail: (code) => result({ is_error: true, result: `Words of the agent: ${code}` }),
    limit() {
      const rate_limit_info = { status: "rejected", rateLimitType: "seven_day", resetsAt: 1_795_000_000 };
      send({ type: "rate_limit_event", uuid: `l${++uuid}`, rate_limit_info, ...ids });
      say([{ type: "text", text: "Words of the agent" }], { error: "rate_limit" });
      result({ is_error: true, api_error_status: 429, result: "Words of the agent" });
    },
  };
  const models = ["default", "haiku"].map((value) => ({
    ...{ value, displayName: value, description: "", supportsEffort: true },
    supportedEffortLevels: ["low", "high"],
  }));
  const about = {
    ...{ commands: [], agents: [], output_style: "default", available_output_styles: [], models, account: {} },
    ...{ hooks_applied: true, hook_on_failure_supported: true, mcp_servers_applied: true },
  };
  listen(note, async (message) => {
    if (message.type === "control_response") {
      const { response } = message;
      waiting.get(response.request_id)?.(response);
      return waiting.delete(response.request_id);
    }
    if (message.type === "control_request") {
      const { request_id, request: asked } = message;
      if (asked.subtype === "initialize") {
        if (like === "deaf") setTimeout(() => {}, 60_000);
        if (like === "silent" || like === "deaf") return;
        hooks = asked.hooks ?? {};
      }
      const response = asked.subtype === "initialize" ? about : {};
      return send({ type: "control_response", response: { subtype: "success", request_id, response } });
    }
    if (message.type !== "user") return;
    const has = { tools: [], mcp_servers: [], plugins: [] };
    // Orrery stops one that is not what it should be, and says so: not while it says that the next one is ready.
    if (like) await next();
    if (like === "tools") has.tools.push("Read");
    if (like === "plugins") has.plugins.push({ name: "new" });
    send({
      ...{ type: "system", subtype: "init", ...ids, uuid: "init", cwd: process.cwd(), model: "stand-in" },
      ...{ permissionMode: "default", ...(like !== "unsaid" && has) },
    });
    const { content } = message.message;
    await judge(turn, typeof content === "string" ? content : content.map(({ text }) => text ?? "").join(""));
  });
}

/** Be the agent, with the scenario's files in `dir`. */
export function run(dir) {
  const [word, what] = process.argv.slice(2);
  if (word === "--version" || word === "auth") writeFileSync(join(dir, `probed/${process.pid}-${word}`), "");
  if (word === "--version") console.log("2.1.358 (Claude Code)");
  else if (word === "auth" && what === "status") {
    const said = readFileSync(join(dir, "signed-in"), "utf8");
    process.stdout.write(said);
    process.exitCode = JSON.parse(said).loggedIn ? 0 : 1;
  } else serve(dir);
}
