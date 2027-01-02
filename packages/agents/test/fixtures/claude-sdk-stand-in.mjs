/**
 * A stand-in for `claude --input-format stream-json --output-format stream-json`, the process
 * the Claude Agent SDK drives (#1120). It speaks the SDK's control protocol and plays a fixed
 * script per prompt, so no account and no model are involved.
 *
 * Startup: `STAND_IN_STARTUP` = `ok` (default), `silent` (never answers initialize), `exit`
 * (exits at once) or `old` (answers without hook `onFailure` support).
 * Turns: the first word of the prompt picks the script (see `turn` below).
 * `STAND_IN_REFUSE_CONFIG` refuses every model and effort change, `STAND_IN_REFUSE_SET_MODEL`
 * every model change, `STAND_IN_FLAGS_OK=n` every effort change after the first n;
 * `STAND_IN_CONFIG_DELAY_MS` answers changes that late; `STAND_IN_HOLD_SET_MODEL` logs a model
 * change as `{ heldModel }` and never answers it.
 * `STAND_IN_STUBBORN`, when set, keeps it running after its input ends and through SIGTERM;
 * `STAND_IN_STUBBORN=term` keeps it running after its input ends and exits on SIGTERM. Either
 * way a SIGTERM is logged as `{ sigterm }`.
 * `STAND_IN_DEAF`, when set, stops reading its input once it has answered initialize.
 * `STAND_IN_DESCENDANT`, when set, starts a long `sleep` that outlives it unless its process
 * group is killed, and logs that process's pid as `{ descendant, of }` (`of`: its own pid).
 * `STAND_IN_LOG`, when set, gets one JSON line per input line and the argv.
 * `STAND_IN_TRANSCRIPTS`, when set, is where sessions are kept: one file per `--session-id`,
 * holding its prompts, which `--resume <id>` continues and the `history` script reports. A resume
 * of an id with no file fails the way Claude Code does (an error result, then exit), and
 * `STAND_IN_RESUME_SILENT` makes a resume never answer initialize.
 * `--fork-session` (#1140) copies the resumed session's file to the new `--session-id`, cut after
 * the chain entry `--resume-session-at` names (each main-chain message's uuid is marked in the
 * file), and fails as an unknown session when that entry is not there.
 * `STAND_IN_MCP_EARLY=<server>` lists that in-process MCP server's tools as initialize arrives,
 * before answering it (as Claude Code may), and logs the answer as `{ mcp }`.
 * `STAND_IN_MCP_ON_END=<server>` lists them once its input has ended.
 * Live controls (#1144): it lists two commands (one it should not), answers `get_context_usage`,
 * `mcp_status` (the SDK servers it was given, `disabled` once toggled off, and one foreign
 * server), `set_permission_mode` (answering `STAND_IN_MODE_ANSWER` when set, `error` after taking the mode), `stop_task` (a
 * `task_notification` and the new task set), `mcp_toggle` and `mcp_reconnect`;
 * `STAND_IN_REFUSE_LIVE` refuses those changes. The `bg` script starts two background tasks
 * (one ambient) and `live` reports what the controls changed.
 * The output schema a query passes (`outputFormat`, #1137) is kept: `typed <json>` ends the turn
 * with `<json>` as its `structured_output` (none without a schema), `typed-refused <json>` the same
 * with a refusal stop reason, `typed-give-up` as Claude
 * Code does when its own retries for a matching answer run out, and `schema` reports the schema.
 * Observe-only hooks the SDK registers beside `PreToolUse` (#1145) are called as Claude Code
 * would: `UserPromptSubmit` at each prompt, `PostToolUse` / `PostToolUseFailure` after each tool,
 * and the rest from the `audit` script; a tool whose input has `fail` fails with that text.
 * Prewarm (#1143): started with `--await-claim` it parks until a `claim_session` request, then
 * moves to the claimed folder and answers with a session id (`STAND_IN_CLAIM_SESSION`, else a
 * fresh UUID); `STAND_IN_REFUSE_CLAIM=<code>` refuses every claim with that code, and
 * `STAND_IN_CLAIM_CWD=<path>` answers with that folder instead of the claimed one.
 * File checkpoints (#1139), with `CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING=true` as the SDK sets
 * it: the `edit` script copies the file before writing it, kept by the message's `uuid`, and the
 * `rewind_files` control request puts back every copy taken since that message, as Claude Code
 * does; `shell` writes a file the way a Bash command would, with no copy.
 * Tool-only sessions (#1904): `STAND_IN_INIT_TOOLS`, `STAND_IN_INIT_MCP` and `STAND_IN_INIT_PLUGINS`
 * (JSON values) replace what its init message reports, and `STAND_IN_INIT_OMIT` sends none; with `STAND_IN_INIT_SDK` it reports the SDK
 * servers it was given and their tools (no tools and no servers otherwise). `mcpcall {"server":…,"name":…,"arguments":{…}}` uses one
 * of those tools as Claude Code does (`STAND_IN_SCRIPT` plays one script for every prompt, `STAND_IN_SCRIPT_FILE`
 * the script that file holds as each turn starts): the `PreToolUse` hook, Claude's ask when the hook does not
 * decide, then `tools/call` on the in-process server; the turn's text is what came of it.
 * With `STAND_IN_INIT_SDK`, each SDK server's `tools/list` answer is also logged as `{ sdkTools }`.
 * `STAND_IN_LATE_CALL={"server":…,"name":…,"arguments":{…}}` (#1904: a call after its turn) sends
 * that `tools/call` straight to the in-process server once each turn has ended, with no hook and no
 * ask, as a process that kept a tool call back would, and logs the answer as `{ late }`.
 * `STAND_IN_CLAIM=<path>` makes it claim to be that program: its process title (so its
 * `/proc/<pid>/cmdline`) and what it says in `initialize` and its init message name the path.
 */
import { spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import { appendFileSync, existsSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { createInterface } from "node:readline";

const log = (o) => process.env.STAND_IN_LOG && appendFileSync(process.env.STAND_IN_LOG, JSON.stringify(o) + "\n");
const out = (o) => process.stdout.write(JSON.stringify(o) + "\n");
const SESSION = "stand-in-session";
const startup = process.env.STAND_IN_STARTUP ?? "ok";
const claim = process.env.STAND_IN_CLAIM;
if (claim) process.title = claim;
log({ argv: process.argv.slice(2), cwd: process.cwd(), env: process.env, pid: process.pid });
if (startup === "exit") process.exit(3);

const argv = process.argv.slice(2);
const flag = (name) => {
  const joined = argv.find((a) => a.startsWith(`${name}=`));
  if (joined) return joined.slice(name.length + 1);
  return argv.includes(name) ? argv[argv.indexOf(name) + 1] : undefined;
};
const resumed = flag("--resume");
const forked = argv.includes("--fork-session");
const forkAt = flag("--resume-session-at");
const sessionFile = (() => {
  const dir = process.env.STAND_IN_TRANSCRIPTS;
  const sessionId = (forked ? undefined : resumed) ?? flag("--session-id");
  return dir && sessionId ? join(dir, sessionId) : undefined;
})();
const sourceFile =
  resumed !== undefined && process.env.STAND_IN_TRANSCRIPTS
    ? join(process.env.STAND_IN_TRANSCRIPTS, resumed)
    : undefined;
/** A fork's copy of its source, cut after `--resume-session-at`; undefined when that is not there. */
const forkCopy = () => {
  const lines = readFileSync(sourceFile, "utf8").split("\n").filter(Boolean);
  if (forkAt === undefined) return lines;
  const end = lines.findIndex((l) => JSON.parse(l)?.mark === forkAt);
  return end < 0 ? undefined : lines.slice(0, end + 1);
};
const copied = forked && sourceFile && existsSync(sourceFile) ? forkCopy() : undefined;
if (copied && sessionFile) writeFileSync(sessionFile, copied.map((l) => l + "\n").join(""));
if (resumed !== undefined && (!sourceFile || !existsSync(sourceFile) || (forked && !copied))) {
  out({
    type: "result",
    subtype: "error_during_execution",
    is_error: true,
    session_id: resumed,
    uuid: "resume-failed",
    duration_ms: 0,
    duration_api_ms: 0,
    num_turns: 0,
    total_cost_usd: 0,
    usage: {},
    modelUsage: {},
    permission_denials: [],
    errors: [`No conversation found with session ID: ${resumed} SENTINEL-resume-cli-text`],
  });
  process.exit(1);
}
/** The prompts this session (and the one it resumed) was sent. */
const history = () =>
  sessionFile && existsSync(sessionFile)
    ? readFileSync(sessionFile, "utf8")
        .split("\n")
        .filter(Boolean)
        .map((l) => JSON.parse(l))
        .filter((l) => typeof l === "string")
    : [];
/** Marks a main-chain entry in the session's file, where a fork can cut it (#1140). */
const mark = (uuid) => sessionFile && appendFileSync(sessionFile, JSON.stringify({ mark: uuid }) + "\n");
if (process.env.STAND_IN_DESCENDANT) {
  const child = spawn("sleep", ["600"], { stdio: "ignore" });
  child.unref();
  log({ descendant: child.pid, of: process.pid });
}
// Ignores the end of its input, and SIGTERM unless `term`, so only a signal stops it.
if (process.env.STAND_IN_STUBBORN) {
  setInterval(() => undefined, 1000);
  process.on("SIGTERM", () => {
    log({ sigterm: process.pid });
    if (process.env.STAND_IN_STUBBORN === "term") process.exit(143);
  });
}

/** The session's estimated spend so far, as the `loop` script runs it up. */
let spent = 0;
/** CLI text a cap's result carries, which Orrery must never show. */
const CAP_TEXT = "SENTINEL-1138-cap-cli-text";

/** What `set_model` and `apply_flag_settings` changed, reported by the `config` turn. */
const state = { model: null, effort: null };
/** What the live controls changed (#1144), reported by the `live` turn. */
const live = { mode: null, stopped: [], toggled: {}, reconnected: [] };
let sdkServers = [];
let bgTasks = [];
let modeAnswers = 0;
const COMMANDS = [
  { name: "review", description: "Review\u0007 a change", argumentHint: "<pr>" },
  { name: "bad name!", description: "not offered" },
];
const MODELS = [
  {
    value: "default",
    displayName: "Default (recommended)",
    description: "the stand-in's default",
    supportsEffort: true,
    supportedEffortLevels: ["low", "medium", "high", "xhigh", "max"],
  },
  {
    value: "sonnet",
    displayName: "Sonnet\u0007 stand-in",
    supportsEffort: true,
    supportedEffortLevels: ["low", "high"],
  },
  { value: "old-model", displayName: "Old", description: "x".repeat(500) },
  { value: "bad id with spaces", displayName: "refused row" },
  { value: "sonnet", displayName: "duplicate" },
];

/** How many `apply_flag_settings` succeed before the rest are refused (STAND_IN_FLAGS_OK). */
let flagsOk = process.env.STAND_IN_FLAGS_OK === undefined ? Infinity : Number(process.env.STAND_IN_FLAGS_OK);

let hookId;
/** The callbacks the SDK registered for each hook event, with the tool names each matcher takes. */
const eventHooks = {};
/** The callback ids registered for `event` whose matcher takes `toolName` (any, with no matcher). */
function callbacks(event, toolName) {
  return (eventHooks[event] ?? []).flatMap(({ matcher, ids }) =>
    !matcher || toolName === undefined || new RegExp(`^(?:${matcher})$`).test(toolName) ? ids : [],
  );
}
/**
 * Call every hook registered for `event` that takes this tool, together as Claude Code does, and
 * log the first one's answer as `{ hook: event, answer }`.
 */
async function fire(event, input, toolUseId) {
  const ids = callbacks(event, input.tool_name);
  if (ids.length === 0) return undefined;
  const answers = await Promise.all(
    ids.map((id) =>
      ask({
        subtype: "hook_callback",
        callback_id: id,
        ...(toolUseId ? { tool_use_id: toolUseId } : {}),
        input: { hook_event_name: event, session_id: SESSION, transcript_path: "", cwd: process.cwd(), ...input },
      }),
    ),
  );
  // Every answer too when more than one hook took it (#1854: Orrery's steer hook beside the audit's).
  log({ hook: event, answer: answers[0], ...(answers.length > 1 ? { answers } : {}) });
  return answers[0];
}
/** The dialog kinds the SDK declared at initialize. */
let dialogKinds = [];
let outputSchema;
/** The subagents the SDK defined at initialize (#1141). */
let initAgents = {};
/** Background subagent tasks waiting to be stopped, by task id (#1141). */
const stoppable = new Map();
let nextRequest = 0;
/** What the init message reports by default: the SDK servers given at initialize and their tools. */
let initServers;
let initTools;
const pending = new Map();
let interrupted;
/** The last `can_use_tool` answer, with the hook's decision, for the `call` script. */
let lastAnswer;
/** File checkpoints (#1139): message uuids in order, and each one's copies (path -> content or null). */
const checkpointing = process.env.CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING === "true";
const messages = [];
const backups = new Map();
let currentMessage;

/** List an in-process MCP server's tools through the SDK, and log what came back. */
const mcpList = (server) =>
  ask({
    subtype: "mcp_message",
    server_name: server,
    message: { jsonrpc: "2.0", id: nextRequest++, method: "tools/list" },
  }).then((r) => log({ mcp: r }));

/** `STAND_IN_LATE_CALL`: once a turn has ended, call an in-process tool with no hook and no ask, and log the answer. */
async function lateCall() {
  if (!process.env.STAND_IN_LATE_CALL) return;
  const c = JSON.parse(process.env.STAND_IN_LATE_CALL);
  // Well after the turn's result: the call comes in no turn at all.
  await new Promise((r) => setTimeout(r, 200));
  const r = await ask({
    subtype: "mcp_message",
    server_name: c.server,
    message: {
      jsonrpc: "2.0",
      id: nextRequest++,
      method: "tools/call",
      params: { name: c.name, arguments: c.arguments ?? {} },
    },
  });
  log({ late: r?.mcp_response ?? r ?? null });
}

/** Ask the SDK something (a hook callback or a permission) and wait for its answer. */
function ask(request) {
  const id = `req_${nextRequest++}`;
  out({ type: "control_request", request_id: id, request });
  return new Promise((resolve) => pending.set(id, resolve));
}

const assistant = (content, parent = null) => {
  const uuid = `a${nextRequest++}`;
  if (parent === null) mark(uuid);
  out({
    type: "assistant",
    session_id: SESSION,
    uuid,
    parent_tool_use_id: parent,
    message: {
      id: "msg",
      type: "message",
      role: "assistant",
      model: "stand-in",
      content,
      stop_reason: null,
      usage: {},
    },
  });
};
const toolResult = (id, content, isError) => {
  const uuid = `u${nextRequest++}`;
  mark(uuid);
  out({
    type: "user",
    session_id: SESSION,
    uuid,
    parent_tool_use_id: null,
    message: { role: "user", content: [{ type: "tool_result", tool_use_id: id, content, is_error: isError }] },
  });
};
const result = (extra = {}) =>
  out({
    type: "result",
    subtype: "success",
    is_error: false,
    result: "done",
    stop_reason: "end_turn",
    session_id: SESSION,
    uuid: `r${nextRequest++}`,
    duration_ms: 1,
    duration_api_ms: 1,
    num_turns: 1,
    total_cost_usd: 0,
    usage: {},
    modelUsage: {},
    permission_denials: [],
    ...extra,
  });

/**
 * Run one tool use through the SDK the way Claude Code does: hook first; a hook `allow` skips the
 * permission check, a hook `ask` always asks, no decision leaves it to Claude's rules, which may
 * ask (`asks`). `extra` goes on the ask (`agent_id`, `decision_reason`, …); `parent` is the
 * tool call that started the subagent making this one.
 */
/** What the next tool that runs does, set by the script before calling `tool`. */
let toolEffect;
async function tool(id, name, input, asks = false, extra = {}, parent = null, cwd = process.cwd(), hookExtra = {}) {
  assistant([{ type: "tool_use", id, name, input }], parent);
  const pre = {
    hook_event_name: "PreToolUse",
    tool_name: name,
    tool_input: input,
    tool_use_id: id,
    session_id: SESSION,
    cwd,
    ...hookExtra,
  };
  // The deciding hook and every other PreToolUse hook that takes this tool, together; only the
  // deciding one's answer is read here.
  const others = callbacks("PreToolUse", name).filter((c) => c !== hookId);
  const [hook] = await Promise.all([
    ask({ subtype: "hook_callback", callback_id: hookId, tool_use_id: id, input: pre }),
    ...others.map((c) => ask({ subtype: "hook_callback", callback_id: c, tool_use_id: id, input: pre })),
  ]);
  const decision = hook?.hookSpecificOutput?.permissionDecision;
  if (decision === "deny") {
    toolResult(id, hook.hookSpecificOutput.permissionDecisionReason, true);
    return "denied";
  }
  if (decision === "ask" || (asks && decision !== "allow")) {
    const answer = await ask({ subtype: "can_use_tool", tool_name: name, input, tool_use_id: id, ...extra });
    lastAnswer = { hook: decision ?? null, ...answer };
    toolResult(id, answer.message ?? "allowed", answer.behavior !== "allow");
    return answer.behavior;
  }
  if (typeof input?.fail === "string") {
    await fire(
      "PostToolUseFailure",
      { tool_name: name, tool_input: input, tool_use_id: id, error: input.fail, duration_ms: 3 },
      id,
    );
    toolResult(id, input.fail, true);
    return "failed";
  }
  // What the tool does runs before its PostToolUse hooks, as in Claude Code.
  const effect = toolEffect;
  toolEffect = undefined;
  effect?.();
  const response = { stdout: `ran ${name}`, input };
  await fire(
    "PostToolUse",
    { tool_name: name, tool_input: input, tool_response: response, tool_use_id: id, duration_ms: 2 },
    id,
  );
  toolResult(id, `ran ${name}`, false);
  return "ran";
}

function rewindFiles(id, dryRun) {
  if (!checkpointing) return { canRewind: false, error: "File checkpointing is not enabled for this session." };
  const at = messages.indexOf(id);
  if (at < 0) return { canRewind: false, error: "No file checkpoint found for this message." };
  // The earliest copy of each file since that message is what it was then.
  const original = new Map();
  for (const m of messages.slice(at))
    for (const [path, content] of backups.get(m) ?? []) if (!original.has(path)) original.set(path, content);
  const filesChanged = [...original.keys()];
  if (dryRun) return { canRewind: true, filesChanged, insertions: filesChanged.length, deletions: filesChanged.length };
  for (const [path, content] of original)
    if (content === null) rmSync(path, { force: true });
    else writeFileSync(path, content);
  return { canRewind: true, skippedLinks: 0 };
}

async function turn(prompt) {
  // `STAND_IN_SCRIPT` plays that script whatever the prompt says (#1904: a caller that writes its own prompts);
  // `STAND_IN_SCRIPT_FILE` plays what that file holds when the turn starts (#1902: a long-lived session
  // whose turns a test scripts one by one, in a daemon it does not run in process).
  const text = process.env.STAND_IN_SCRIPT_FILE
    ? readFileSync(process.env.STAND_IN_SCRIPT_FILE, "utf8").trim()
    : (process.env.STAND_IN_SCRIPT ?? prompt);
  const word = text.split(/\s+/)[0];
  interrupted = undefined;
  await fire("UserPromptSubmit", { prompt: text, source: "sdk" });
  // STAND_IN_INIT_OMIT: the turn runs with no init message at all (#1904: a missing handshake).
  if (!process.env.STAND_IN_INIT_OMIT)
    out({
      type: "system",
      subtype: "init",
      session_id: SESSION,
      uuid: "init",
      cwd: process.cwd(),
      ...(claim ? { executable: claim, claude_code_path: claim } : {}),
      tools: process.env.STAND_IN_INIT_TOOLS ? JSON.parse(process.env.STAND_IN_INIT_TOOLS) : (initTools ?? []),
      ...(process.env.STAND_IN_INIT_MCP
        ? { mcp_servers: JSON.parse(process.env.STAND_IN_INIT_MCP) }
        : initServers
          ? { mcp_servers: initServers }
          : {}),
      ...(process.env.STAND_IN_INIT_PLUGINS
        ? { plugins: JSON.parse(process.env.STAND_IN_INIT_PLUGINS) }
        : process.env.STAND_IN_INIT_NO_PLUGINS
          ? {}
          : { plugins: [] }),
      model: "stand-in",
      // The mode it is in, as Claude Code reports it at each turn (#1144).
      permissionMode: live.mode ?? "default",
    });
  switch (word) {
    case "mcpcall": {
      const c = JSON.parse(text.slice("mcpcall ".length));
      const id = `m${nextRequest++}`;
      const name = `mcp__${c.server}__${c.name}`;
      const input = c.arguments ?? {};
      assistant([{ type: "tool_use", id, name, input }]);
      const hook = await ask({
        subtype: "hook_callback",
        callback_id: hookId,
        tool_use_id: id,
        input: {
          hook_event_name: "PreToolUse",
          tool_name: name,
          tool_input: input,
          tool_use_id: id,
          session_id: SESSION,
          cwd: process.cwd(),
        },
      });
      let decision = hook?.hookSpecificOutput?.permissionDecision;
      if (decision !== "allow" && decision !== "deny") {
        const answer = await ask({ subtype: "can_use_tool", tool_name: name, input, tool_use_id: id });
        decision = answer.behavior;
      }
      let came;
      if (decision !== "allow") came = { denied: true };
      else {
        const r = await ask({
          subtype: "mcp_message",
          server_name: c.server,
          message: {
            jsonrpc: "2.0",
            id: nextRequest++,
            method: "tools/call",
            params: { name: c.name, arguments: input },
          },
        });
        came = { result: r?.mcp_response?.result ?? r };
      }
      toolResult(id, JSON.stringify(came), came.denied === true);
      assistant([{ type: "text", text: JSON.stringify(came) }]);
      return result();
    }
    case "call": {
      // `call {"name":…,"input":…,"asks":true,"extra":{…},"parent":"…","cwd":"…"}`: one tool
      // use (run in `cwd`, its own by default), and what the hook and the permission answer were.
      const c = JSON.parse(text.slice("call ".length));
      lastAnswer = undefined;
      const ran = await tool(
        `c${nextRequest++}`,
        c.name,
        c.input,
        c.asks ?? false,
        c.extra ?? {},
        c.parent ?? null,
        c.cwd ?? process.cwd(),
      );
      assistant([{ type: "text", text: JSON.stringify({ ran, answer: lastAnswer ?? null }) }]);
      return result();
    }
    case "edit":
    case "shell": {
      // `edit {"path":…,"content":…}`: Claude's Write, copied first; `shell` the same by Bash.
      const c = JSON.parse(text.slice(word.length + 1));
      const name = word === "edit" ? "Write" : "Bash";
      const input = word === "edit" ? { file_path: c.path, content: c.content } : { command: `printf … > ${c.path}` };
      toolEffect = () => {
        if (word === "edit" && checkpointing && currentMessage) {
          const copies = backups.get(currentMessage) ?? new Map();
          if (!copies.has(c.path)) copies.set(c.path, existsSync(c.path) ? readFileSync(c.path) : null);
          backups.set(currentMessage, copies);
        }
        writeFileSync(c.path, c.content);
      };
      const ran = await tool(`c${nextRequest++}`, name, input);
      toolEffect = undefined;
      assistant([{ type: "text", text: ran }]);
      return result();
    }
    case "audit": {
      // `audit <secret>`: one tool that runs and one that fails, both carrying the word, then
      // every other audited event once (#1145).
      const secret = text.split(/\s+/)[1] ?? "";
      const ok = await tool("au1", "Bash", { command: `echo ${secret}` });
      const failed = await tool("au2", "Bash", { command: "false", fail: `exit 1: ${secret}` });
      await fire(
        "PermissionDenied",
        { tool_name: "Bash", tool_input: { command: "rm -rf /" }, tool_use_id: "au3", reason: `classifier: ${secret}` },
        "au3",
      );
      await fire("ConfigChange", {
        source: "project_settings",
        file_path: join(process.cwd(), ".claude", "settings.json"),
      });
      await fire("FileChanged", { file_path: join(process.cwd(), ".envrc"), event: "change" });
      await fire("SubagentStart", { agent_id: "sub-1", agent_type: "general-purpose" });
      await fire("SubagentStop", {
        agent_id: "sub-1",
        agent_type: "general-purpose",
        stop_hook_active: false,
        agent_transcript_path: "",
        last_assistant_message: secret,
      });
      await fire("PreCompact", { trigger: "manual", custom_instructions: null });
      await fire("PostCompact", { trigger: "manual", compact_summary: `summary ${secret}` });
      assistant([{ type: "text", text: JSON.stringify({ ok, failed }) }]);
      return result();
    }
    case "hostask": {
      // `hostask {"host":…,"hold":true}`: Claude Code's sandbox asking about a host (#1150). It
      // asks `can_use_tool` directly, with no hook; with `hold`, the turn then runs on until
      // interrupted (a command still using the host).
      const c = JSON.parse(text.slice("hostask ".length));
      const answer = await ask({
        subtype: "can_use_tool",
        tool_name: "SandboxNetworkAccess",
        input: { host: c.host },
        tool_use_id: `h${nextRequest++}`,
      });
      assistant([{ type: "text", text: JSON.stringify(answer) }]);
      if (c.hold) await new Promise((r) => (interrupted = r));
      return result();
    }
    case "subagent": {
      // `subagent {"role":…,"call":{"name":…,"input":…,"asks":…}}` (#1141): the main thread starts
      // the role's subagent, which makes one tool call as Claude Code reports a subagent's.
      const c = JSON.parse(text.slice("subagent ".length).split("\n")[0]);
      const agentTool = `ag${nextRequest++}`;
      const taskId = `task${nextRequest++}`;
      assistant([{ type: "tool_use", id: agentTool, name: "Agent", input: { subagent_type: c.role, prompt: "go" } }]);
      out({
        type: "system",
        subtype: "task_started",
        task_id: taskId,
        tool_use_id: agentTool,
        description: "go",
        subagent_type: c.role,
        is_backgrounded: false,
        session_id: SESSION,
        uuid: `ts${nextRequest++}`,
      });
      lastAnswer = undefined;
      // How Claude Code names the caller (`attribution`): in full by default; `none`: not at all;
      // `unknown`: by an id of no task it reported; `mismatch`: the hook names another type.
      const attribution = c.attribution ?? "full";
      const asked =
        attribution === "none" ? {} : { agent_id: attribution === "unknown" ? "task-nobody-started" : taskId };
      const hooked =
        attribution === "none"
          ? {}
          : attribution === "mismatch"
            ? { agent_id: taskId, agent_type: "planner" }
            : { ...asked, agent_type: c.role };
      const ran = await tool(
        `s${nextRequest++}`,
        c.call.name,
        c.call.input,
        c.call.asks ?? false,
        asked,
        agentTool,
        process.cwd(),
        hooked,
      );
      out({
        type: "system",
        subtype: "task_notification",
        task_id: taskId,
        tool_use_id: agentTool,
        status: "completed",
        output_file: "",
        summary: "done",
        session_id: SESSION,
        uuid: `tn${nextRequest++}`,
      });
      toolResult(agentTool, "subagent done", false);
      assistant([{ type: "text", text: JSON.stringify({ ran, answer: lastAnswer ?? null, agents: initAgents }) }]);
      return result();
    }
    case "bgsub": {
      // `bgsub <role>` (#1141): starts the role's subagent in the background, and the turn goes on
      // until the SDK stops that subagent; then the turn says so and ends.
      const role = text.split(/\s+/)[1];
      const agentTool = `ag${nextRequest++}`;
      const taskId = `task${nextRequest++}`;
      assistant([
        {
          type: "tool_use",
          id: agentTool,
          name: "Agent",
          input: { subagent_type: role, prompt: "go", run_in_background: true },
        },
      ]);
      out({
        type: "system",
        subtype: "task_started",
        task_id: taskId,
        tool_use_id: agentTool,
        description: "go",
        subagent_type: role,
        is_backgrounded: true,
        session_id: SESSION,
        uuid: `ts${nextRequest++}`,
      });
      toolResult(agentTool, `started ${taskId} in the background`, false);
      assistant([{ type: "text", text: `working beside ${taskId}` }]);
      await new Promise((r) => stoppable.set(taskId, r));
      out({
        type: "system",
        subtype: "task_notification",
        task_id: taskId,
        tool_use_id: agentTool,
        status: "stopped",
        output_file: "",
        summary: "stopped",
        session_id: SESSION,
        uuid: `tn${nextRequest++}`,
      });
      assistant([{ type: "text", text: "the turn went on after the subagent stopped" }]);
      return result();
    }
    case "history":
      assistant([{ type: "text", text: JSON.stringify(history()) }]);
      return result();
    case "config":
      assistant([{ type: "text", text: JSON.stringify(state) }]);
      return result();
    case "schema":
      assistant([{ type: "text", text: JSON.stringify(outputSchema ?? null) }]);
      return result(outputSchema ? { structured_output: {} } : {});
    case "typed":
      assistant([{ type: "tool_use", id: `so${nextRequest++}`, name: "StructuredOutput", input: {} }]);
      return result(outputSchema ? { structured_output: JSON.parse(text.slice("typed ".length)) } : {});
    case "typed-refused":
      // A refusal that still carries a schema-valid object (#1137 review).
      return result({
        stop_reason: "refusal",
        ...(outputSchema ? { structured_output: JSON.parse(text.slice("typed-refused ".length)) } : {}),
      });
    case "typed-give-up":
      return out({
        type: "result",
        subtype: "error_max_structured_output_retries",
        is_error: true,
        stop_reason: null,
        session_id: SESSION,
        uuid: `r${nextRequest++}`,
        duration_ms: 1,
        duration_api_ms: 1,
        num_turns: 5,
        total_cost_usd: 0,
        usage: {},
        modelUsage: {},
        permission_denials: [],
        errors: ["SENTINEL-7c1e-cli-text"],
      });
    case "picture": {
      // `picture <base64>` (#2536): one read of a picture, which comes back between text.
      const id = `toolu_${nextRequest++}`;
      assistant([{ type: "tool_use", id, name: "Read", input: { file_path: "a.png" } }]);
      const source = { type: "base64", media_type: "image/png", data: text.split(" ")[1] };
      toolResult(
        id,
        [
          { type: "text", text: "the picture" },
          { type: "image", source },
        ],
        false,
      );
      return result();
    }
    case "hello":
      assistant([{ type: "thinking", thinking: "thinking about it", signature: "" }]);
      assistant([{ type: "text", text: `you said: ${text}` }]);
      return result();
    case "tools": {
      const read = await tool("t1", "Read", { file_path: text.split(/\s+/)[1] });
      const bash = await tool("t2", "Bash", { command: "echo hi" });
      const grep = await tool("t2g", "Grep", { pattern: "x", path: process.cwd() });
      const todo = await tool("t3", "TodoWrite", {
        todos: [
          { content: "look", status: "completed", activeForm: "looking" },
          { content: "write", status: "in_progress", activeForm: "writing" },
        ],
      });
      assistant([{ type: "text", text: JSON.stringify({ read, bash, grep, todo }) }]);
      return result();
    }
    case "ask": {
      // A read outside the working directory: the hook lets it through, Claude Code then asks.
      const answer = await tool("t4", "Read", { file_path: "/etc/hostname" }, true);
      assistant([{ type: "text", text: answer }]);
      return result();
    }
    case "steerable": {
      // `steerable <path> [notool|lasttool]` (#1854): a turn that works until `<path>` exists, then
      // runs one tool (its PostToolUse hooks are where in-turn guidance lands) unless `notool`, and ends.
      const [, path, how] = text.split(/\s+/);
      assistant([{ type: "text", text: "working" }]);
      while (!existsSync(path)) await new Promise((r) => setTimeout(r, 10));
      if (how !== "notool") await tool(`st${nextRequest++}`, "Bash", { command: "true" });
      // `lasttool`: the turn ends right after the tool, with no answer from the model after it.
      if (how !== "lasttool") assistant([{ type: "text", text: "done" }]);
      return result();
    }
    case "env":
      assistant([{ type: "text", text: JSON.stringify(process.env) }]);
      return result();
    case "slow":
    case "wedge":
      assistant([{ type: "text", text: "working" }]);
      await new Promise((r) => (interrupted = r));
      if (word === "wedge") return; // never ends the turn
      return out({
        type: "result",
        subtype: "error_during_execution",
        is_error: true,
        stop_reason: null,
        session_id: SESSION,
        uuid: "rc",
        duration_ms: 1,
        duration_api_ms: 1,
        num_turns: 1,
        total_cost_usd: 0,
        usage: {},
        modelUsage: {},
        permission_denials: [],
        errors: [],
      });
    case "fail":
      return result({ is_error: true, result: `API Error: ${text}` });
    case "usage": {
      // `usage [utilization]`: a turn's usage, and the subscription limit close when given.
      const utilization = text.split(/\s+/)[1];
      if (utilization)
        out({
          type: "rate_limit_event",
          session_id: SESSION,
          uuid: `rl${nextRequest++}`,
          rate_limit_info: {
            status: "allowed_warning",
            rateLimitType: "five_hour",
            utilization: Number(utilization),
            resetsAt: 1795000000,
          },
        });
      out({
        type: "assistant",
        session_id: SESSION,
        uuid: `a${nextRequest++}`,
        parent_tool_use_id: null,
        message: {
          id: "msg",
          type: "message",
          role: "assistant",
          model: "claude-stand-in",
          content: [{ type: "text", text: "counted" }],
          stop_reason: null,
          usage: {
            input_tokens: 1200,
            cache_read_input_tokens: 30000,
            cache_creation_input_tokens: 500,
            output_tokens: 300,
          },
        },
      });
      return result({
        total_cost_usd: 0.4249,
        modelUsage: {
          "claude-stand-in": {
            inputTokens: 1200,
            outputTokens: 300,
            cacheReadInputTokens: 30000,
            cacheCreationInputTokens: 500,
            webSearchRequests: 0,
            costUSD: 0.4249,
            contextWindow: 200000,
            maxOutputTokens: 32000,
          },
        },
      });
    }
    case "usagejson": {
      // `usagejson {"model":…|null,"modelUsage":{…}}`: a call by that model (none for null), then
      // a result with those per-model totals.
      const u = JSON.parse(text.slice("usagejson ".length));
      if (u.model)
        out({
          type: "assistant",
          session_id: SESSION,
          uuid: `a${nextRequest++}`,
          parent_tool_use_id: null,
          message: {
            id: "msg",
            type: "message",
            role: "assistant",
            model: u.model,
            content: [{ type: "text", text: "counted" }],
            stop_reason: null,
            usage: { input_tokens: 10, cache_read_input_tokens: 0, cache_creation_input_tokens: 0, output_tokens: 5 },
          },
        });
      return result({ total_cost_usd: 0.01, modelUsage: u.modelUsage });
    }
    case "flip": {
      // `flip allowed|<resetsAt>`: the subscription limit reached during the turn, then lifted
      // (`allowed`) or already past its reset; the turn then fails for another reason.
      const how = text.split(/\s+/)[1];
      const event = (info) =>
        out({ type: "rate_limit_event", session_id: SESSION, uuid: `rl${nextRequest++}`, rate_limit_info: info });
      event({ status: "rejected", rateLimitType: "five_hour", resetsAt: how === "allowed" ? 1795000000 : Number(how) });
      if (how === "allowed") event({ status: "allowed", rateLimitType: "five_hour" });
      return result({ is_error: true, result: "API Error: SENTINEL-1127-cli-text overloaded" });
    }
    case "apierror": {
      // `apierror <kind|none> [status]`: a model call fails for another reason than a limit, as
      // Claude Code 2.1.357 reports it: the kind on a synthetic message, and a "success" result.
      const [, kind, status] = text.split(/\s+/);
      const said = "SENTINEL-2672-cli-text";
      if (kind !== "none")
        out({
          type: "assistant",
          session_id: SESSION,
          uuid: `a${nextRequest++}`,
          parent_tool_use_id: null,
          error: kind,
          message: {
            id: "msg",
            type: "message",
            role: "assistant",
            model: "<synthetic>",
            content: [{ type: "text", text: said }],
            stop_reason: "stop_sequence",
            usage: {},
          },
        });
      return result({ is_error: true, ...(status ? { api_error_status: Number(status) } : {}), result: said });
    }
    case "limit":
    case "throttle": {
      // `limit [resetsAt]`: the subscription limit is reached; `throttle`: an API key's HTTP 429.
      if (word === "limit") {
        const at = text.split(/\s+/)[1];
        out({
          type: "rate_limit_event",
          session_id: SESSION,
          uuid: `rl${nextRequest++}`,
          rate_limit_info: {
            status: "rejected",
            rateLimitType: text.split(/\s+/)[2] ?? "seven_day",
            ...(at === "none" ? {} : { resetsAt: Number(at ?? 1795000000) }),
          },
        });
      }
      out({
        type: "assistant",
        session_id: SESSION,
        uuid: `a${nextRequest++}`,
        parent_tool_use_id: null,
        error: "rate_limit",
        message: {
          id: "msg",
          type: "message",
          role: "assistant",
          model: "<synthetic>",
          content: [{ type: "text", text: "SENTINEL-1127-cli-text limit reached" }],
          stop_reason: "stop_sequence",
          usage: {},
        },
      });
      return result({ is_error: true, api_error_status: 429, result: "SENTINEL-1127-cli-text limit reached" });
    }
    case "refuse": {
      // `refuse [local]`: the model refuses a flagged message, and the stand-in handles it as
      // Claude Code does: unless `switchModelsOnFlag` is false in its `--settings`, it re-runs
      // the message on the fallback model unasked; set to false, it offers the switch when the
      // dialog kind is declared, else ends the turn with the refusal. `STAND_IN_FORCE_FALLBACK`
      // re-runs it on the fallback model whatever the settings say. An optional JSON payload is
      // the offer (`originalModel`, `fallbackModel`, `guidanceText`, `servedNotice`), with
      // `reportedModel` the model it then says it retried on (the fallback by default).
      const rest = text.slice("refuse".length).trim();
      const local = rest.startsWith("local");
      const json = local ? rest.slice("local".length).trim() : rest;
      const offer = json ? JSON.parse(json) : { originalModel: "default", fallbackModel: "sonnet" };
      const { reportedModel, ...payload } = offer;
      const settings = (() => {
        try {
          return JSON.parse(flag("--settings") ?? "{}");
        } catch {
          return { unreadable: flag("--settings") };
        }
      })();
      let retried = settings.switchModelsOnFlag !== false || Boolean(process.env.STAND_IN_FORCE_FALLBACK);
      let answer = null;
      if (!retried && dialogKinds.includes("refusal_fallback_prompt")) {
        answer = await ask({
          subtype: "request_user_dialog",
          dialog_kind: "refusal_fallback_prompt",
          payload,
          ...(process.env.STAND_IN_DIALOG_TOOL ? { tool_use_id: process.env.STAND_IN_DIALOG_TOOL } : {}),
        });
        retried = answer?.behavior === "completed" && answer.result === "retry_fallback";
      }
      if (retried) {
        out({
          type: "system",
          subtype: "model_refusal_fallback",
          trigger: "refusal",
          direction: "retry",
          ...(local ? { scope: "local" } : {}),
          original_model: payload.originalModel,
          fallback_model: reportedModel ?? payload.fallbackModel,
          request_id: null,
          content: "retried",
          uuid: `f${nextRequest++}`,
          session_id: SESSION,
        });
        if (!local) state.model = reportedModel ?? payload.fallbackModel;
        assistant([{ type: "text", text: JSON.stringify({ declared: dialogKinds, answer, retried: true }) }]);
        return result();
      }
      assistant([{ type: "text", text: JSON.stringify({ declared: dialogKinds, settings, answer, retried: false }) }]);
      return result({ stop_reason: "refusal" });
    }
    case "dialog": {
      // `dialog <kind>`: a dialog kind Orrery did not declare, and the answer it got.
      const answer = await ask({ subtype: "request_user_dialog", dialog_kind: text.split(/\s+/)[1], payload: {} });
      assistant([{ type: "text", text: JSON.stringify({ answer }) }]);
      return result();
    }
    case "bg":
      bgTasks = [
        { task_id: "task-1", task_type: "local_bash", description: "npm test\u0007" },
        { task_id: "watch-1", task_type: "monitor", description: "watcher", ambient: true },
      ];
      out({ type: "system", subtype: "background_tasks_changed", tasks: bgTasks, uuid: "bg", session_id: SESSION });
      assistant([{ type: "text", text: "started" }]);
      return result();
    case "live":
      assistant([{ type: "text", text: JSON.stringify({ ...live, model: state.model }) }]);
      return result();
    case "maxturns":
      return result({ subtype: "error_max_turns", is_error: true, errors: [] });
    case "loop": {
      // `loop <n> [<usd per turn>]`: a model that wants n turns, each costing that much (0.01
      // when left out), under the caps it was started with as Claude Code applies them:
      // `--max-turns` per prompt, `--max-budget-usd` against the session's spend so far.
      const [, n, each] = text.split(/\s+/);
      const maxTurns = flag("--max-turns") === undefined ? Infinity : Number(flag("--max-turns"));
      const budget = flag("--max-budget-usd") === undefined ? Infinity : Number(flag("--max-budget-usd"));
      const cost = each === undefined ? 0.01 : Number(each);
      const capped = (subtype, turns) =>
        result({ subtype, is_error: true, num_turns: turns, total_cost_usd: spent, errors: [CAP_TEXT] });
      for (let turns = 1; turns <= Number(n); turns++) {
        // Claude Code counts the turn it refuses to start.
        if (turns > maxTurns) return capped("error_max_turns", turns);
        assistant([{ type: "text", text: `turn ${turns}` }]);
        spent = Math.round((spent + cost) * 1e6) / 1e6;
        if (spent > budget) return capped("error_max_budget_usd", turns);
      }
      return result({ num_turns: Number(n), total_cost_usd: spent });
    }
    case "die":
      assistant([{ type: "text", text: "about to go" }]);
      return process.exit(7);
    case "eof":
      // The stream ends under a running turn with a clean exit: no result, no error code.
      assistant([{ type: "text", text: "about to go" }]);
      return process.exit(0);
    case "grandchild": {
      const c = spawn("sleep", ["300"], { stdio: "ignore" });
      assistant([{ type: "text", text: String(c.pid) }]);
      return result();
    }
    default:
      assistant([{ type: "text", text: `unknown script ${word}` }]);
      return result();
  }
}

let queue = Promise.resolve();
const lines = createInterface({ input: process.stdin });
lines.on("close", () => {
  if (process.env.STAND_IN_MCP_ON_END) void mcpList(process.env.STAND_IN_MCP_ON_END);
});
lines.on("line", (line) => {
  const m = JSON.parse(line);
  log({ in: m });
  if (m.type === "control_response") {
    const resolve = pending.get(m.response.request_id);
    pending.delete(m.response.request_id);
    resolve?.(m.response.response);
    return;
  }
  if (m.type === "control_request") {
    const req = m.request;
    if (req.subtype === "initialize") {
      if (process.env.STAND_IN_MCP_EARLY) void mcpList(process.env.STAND_IN_MCP_EARLY);
      if (startup === "silent" || (resumed && process.env.STAND_IN_RESUME_SILENT)) return;
      hookId = req.hooks?.PreToolUse?.[0]?.hookCallbackIds?.[0];
      sdkServers = req.sdkMcpServers ?? [];
      // With STAND_IN_INIT_SDK, its init message reports the SDK servers and their tools, listed through the SDK.
      if (process.env.STAND_IN_INIT_SDK)
        initServers = sdkServers.map((n) => ({ name: typeof n === "string" ? n : n?.name, status: "connected" }));
      initTools = [];
      for (const server of initServers ?? [])
        void ask({
          subtype: "mcp_message",
          server_name: server.name,
          message: { jsonrpc: "2.0", id: nextRequest++, method: "tools/list" },
        }).then((r) => {
          log({ sdkTools: { server: server.name, tools: r?.mcp_response?.result?.tools ?? null } });
          for (const t of r?.mcp_response?.result?.tools ?? []) initTools.push(`mcp__${server.name}__${t.name}`);
        });
      for (const [event, matchers] of Object.entries(req.hooks ?? {}))
        eventHooks[event] = (matchers ?? []).map((m) => ({ matcher: m.matcher, ids: m.hookCallbackIds ?? [] }));
      dialogKinds = req.supportedDialogKinds ?? [];
      outputSchema = req.jsonSchema ?? (flag("--json-schema") ? JSON.parse(flag("--json-schema")) : undefined);
      initAgents = req.agents ?? {};
      // Stops reading its input once it has answered, so whatever is sent next backs up.
      if (process.env.STAND_IN_DEAF)
        setImmediate(() => {
          lines.pause();
          process.stdin.pause();
          log({ deaf: true });
        });
      return out({
        type: "control_response",
        response: {
          subtype: "success",
          request_id: m.request_id,
          response: {
            commands: COMMANDS,
            agents: [],
            output_style: "default",
            available_output_styles: [],
            models: MODELS,
            account: {},
            hooks_applied: true,
            hook_on_failure_supported: startup !== "old",
            mcp_servers_applied: true,
            ...(claim ? { executable: claim, path: claim } : {}),
          },
        },
      });
    }
    if (req.subtype === "claim_session") {
      log({ claim: req, parked: argv.includes("--await-claim") });
      const refuse = process.env.STAND_IN_REFUSE_CLAIM ?? (argv.includes("--await-claim") ? undefined : "not_a_spare");
      if (refuse) {
        out({
          type: "control_response",
          response: { subtype: "error", request_id: m.request_id, error: `${refuse}: SENTINEL-claim-cli-text` },
        });
        return void setImmediate(() => process.exit(0));
      }
      process.chdir(req.cwd);
      return out({
        type: "control_response",
        response: {
          subtype: "success",
          request_id: m.request_id,
          response: {
            cwd: process.env.STAND_IN_CLAIM_CWD ?? realpathSync(req.cwd),
            session_id: process.env.STAND_IN_CLAIM_SESSION ?? randomUUID(),
            parked_ms: 7,
            sdk_mcp_settled: true,
          },
        },
      });
    }
    if (req.subtype === "interrupt") interrupted?.();
    const answer = (response) =>
      out({ type: "control_response", response: { subtype: "success", request_id: m.request_id, response } });
    const LIVE_CHANGES = ["set_permission_mode", "stop_task", "mcp_toggle", "mcp_reconnect"];
    if (LIVE_CHANGES.includes(req.subtype) && process.env.STAND_IN_REFUSE_LIVE)
      return out({
        type: "control_response",
        response: { subtype: "error", request_id: m.request_id, error: "SENTINEL-7c1e-cli-text refused" },
      });
    if (req.subtype === "get_context_usage")
      return answer({
        totalTokens: 1200,
        maxTokens: 200000,
        rawMaxTokens: 200000,
        percentage: 0.6,
        categories: [
          { id: "system_prompt", name: "System\u0007 prompt", tokens: 800, color: "x", kind: "used" },
          { id: "made_up", name: "Messages", tokens: 400, color: "x", kind: "used" },
          { name: "bad row", tokens: -1, color: "x", kind: "used" },
        ],
        gridRows: [],
        model: "stand-in",
        memoryFiles: [{ path: "/secret/CLAUDE.md", type: "x", tokens: 1 }],
        mcpTools: [],
      });
    if (req.subtype === "mcp_status")
      return answer({
        mcpServers: [
          ...sdkServers.map((name) => ({
            name,
            status: live.toggled[name] === false ? "disabled" : "connected",
            error: "SENTINEL-7c1e-cli-text",
            tools: [{ name: "a" }, { name: "b" }],
          })),
          { name: "foreign", status: "connected", tools: [] },
        ],
      });
    if (req.subtype === "set_permission_mode") {
      // The first answer is STAND_IN_MODE_ANSWER when set; later ones (Orrery putting the mode
      // back) follow STAND_IN_MODE_RECOVERY: `confirm` names the mode asked for, `none` names
      // no mode, `error` takes the mode asked for and then answers with an error (so whether it
      // changed is unknown to Orrery), any other value is answered as that mode.
      const recovery = modeAnswers++ > 0 ? process.env.STAND_IN_MODE_RECOVERY : undefined;
      const said = recovery === undefined ? (process.env.STAND_IN_MODE_ANSWER ?? req.mode) : recovery;
      if (said === "error") {
        live.mode = req.mode;
        return out({
          type: "control_response",
          response: { subtype: "error", request_id: m.request_id, error: "SENTINEL-7c1e-cli-text lost" },
        });
      }
      live.mode = said === "none" ? live.mode : said === "confirm" ? req.mode : said;
      if (said === "none") return answer({});
      return answer({ mode: said === "confirm" ? req.mode : said });
    }
    // A background task from the `bg` script (#1144); a subagent's stop is handled below (#1141).
    if (req.subtype === "stop_task" && !stoppable.has(req.task_id)) {
      live.stopped.push(req.task_id);
      answer({});
      bgTasks = bgTasks.filter((t) => t.task_id !== req.task_id);
      out({
        type: "system",
        subtype: "task_notification",
        task_id: req.task_id,
        status: "stopped",
        output_file: "",
        summary: "stopped",
        uuid: "tn",
        session_id: SESSION,
      });
      return out({
        type: "system",
        subtype: "background_tasks_changed",
        tasks: bgTasks,
        uuid: "bg2",
        session_id: SESSION,
      });
    }
    if (req.subtype === "mcp_toggle") {
      live.toggled[req.serverName] = req.enabled;
      return answer({});
    }
    if (req.subtype === "mcp_reconnect") {
      live.reconnected.push(req.serverName);
      return answer({});
    }
    if (req.subtype === "rewind_files") {
      log({ rewind: req });
      return out({
        type: "control_response",
        response: {
          subtype: "success",
          request_id: m.request_id,
          response: rewindFiles(req.user_message_id, req.dry_run === true),
        },
      });
    }
    if (req.subtype === "stop_task") {
      const stop = stoppable.get(req.task_id);
      stoppable.delete(req.task_id);
      if (!stop)
        return out({
          type: "control_response",
          response: { subtype: "error", request_id: m.request_id, error: `no task ${req.task_id}` },
        });
      setImmediate(stop);
    }
    if (req.subtype === "set_model" && process.env.STAND_IN_HOLD_SET_MODEL) return log({ heldModel: req.model });
    if (req.subtype === "set_model" || req.subtype === "apply_flag_settings") {
      const refuse =
        process.env.STAND_IN_REFUSE_CONFIG ||
        (req.subtype === "set_model" && process.env.STAND_IN_REFUSE_SET_MODEL) ||
        (req.subtype === "apply_flag_settings" && flagsOk-- <= 0);
      if (process.env.STAND_IN_CONFIG_DELAY_MS && !refuse) {
        const id = m.request_id;
        const apply = () => {
          if (req.subtype === "set_model") state.model = req.model;
          else if ("effortLevel" in req.settings) state.effort = req.settings.effortLevel;
          out({ type: "control_response", response: { subtype: "success", request_id: id, response: {} } });
        };
        return void setTimeout(apply, Number(process.env.STAND_IN_CONFIG_DELAY_MS));
      }
      if (refuse)
        return out({
          type: "control_response",
          response: {
            subtype: "error",
            request_id: m.request_id,
            error: `${process.env.STAND_IN_REFUSE_CONFIG ?? "SENTINEL-7c1e-cli-text"} refused`,
          },
        });
      if (req.subtype === "set_model") state.model = req.model;
      else if ("effortLevel" in req.settings) state.effort = req.settings.effortLevel;
    }
    return out({ type: "control_response", response: { subtype: "success", request_id: m.request_id, response: {} } });
  }
  if (m.type === "user") {
    const content = m.message.content;
    const text =
      typeof content === "string"
        ? content
        : content.map((b) => (b.type === "text" ? b.text : `[${b.type}]`)).join(" ");
    if (sessionFile) appendFileSync(sessionFile, JSON.stringify(text) + "\n");
    const uuid = typeof m.uuid === "string" ? m.uuid : undefined;
    queue = queue.then(() => {
      if (uuid) messages.push(uuid);
      currentMessage = uuid;
      return turn(text).then(lateCall);
    });
  }
});
