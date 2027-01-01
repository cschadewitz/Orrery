/**
 * A Claude Code that says what a seed makes up. The prompt names the seed: the same one has it say the same to
 * either daemon. All it says is what the SDK lets through; what a model writes itself, the names
 * and inputs of its tools above all, may be anything. Every answer it gets goes into the log it is named.
 */
import { appendFileSync, existsSync, mkdirSync, readdirSync, readFileSync, symlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { setTimeout as pause } from "node:timers/promises";

const log = (entry) => appendFileSync(process.env.MADE_UP_LOG, `${JSON.stringify(entry)}\n`);
/** One line of JSON; the SDK ends a line at these two as well, so Claude Code escapes them. */
const lineOf = (message) => JSON.stringify(message).replaceAll("\u2028", "\\u2028").replaceAll("\u2029", "\\u2029");
const out = (message) => process.stdout.write(`${lineOf(message)}\n`);

/** Numbers in [0, 1) that follow from the seed alone (mulberry32). */
function randomOf(seed) {
  let state = seed;
  return () => {
    state = (state + 0x6d2b79f5) | 0;
    let mixed = Math.imul(state ^ (state >>> 15), 1 | state);
    mixed = (mixed + Math.imul(mixed ^ (mixed >>> 7), 61 | mixed)) ^ mixed;
    return ((mixed ^ (mixed >>> 14)) >>> 0) / 2 ** 32;
  };
}

const HERE = process.cwd();
// What some of the paths below are about: a file, a folder and a link that leads out.
if (!existsSync("sub")) {
  mkdirSync("sub");
  writeFileSync("README.md", "# Made up\n");
  symlinkSync("/etc", "link");
}

// Not `constructor` or `__proto__`: TypeScript looks those up in a plain object (TOOL_KINDS), and its run fails.
const TOOLS = [
  ...["Bash", "Read", "Edit", "Write", "MultiEdit", "NotebookEdit", "Glob", "Grep", "LS", "WebFetch", "WebSearch"],
  ...["Task", "Agent", "TodoWrite", "ExitPlanMode", "EnterPlanMode", "BashOutput", "KillShell", "Skill", "Monitor"],
  ...["mcp__notes__look_up", "mcp__notes__", "mcp____look_up", "mcp__other__thing", "StructuredOutput"],
  ...["SandboxNetworkAccess", "bash", "Bash ", "", "Zażółć", "valueOf_"],
];
const PATHS = [
  ...["README.md", `${HERE}/README.md`, `${HERE}/sub/../README.md`, `${HERE}/../out.txt`, "../out.txt", "./a b.txt"],
  ...["/etc/passwd", "~/.ssh/id_rsa", "~", "/", "", HERE, `${HERE}/`, `${HERE}/.git/config`, ".git/hooks/pre-commit"],
  ...[`${HERE}/.orrery/config.yaml`, ".orrery/runs/x.jsonl", `${HERE}/.claude/settings.json`, "CLAUDE.md", "link/x"],
  ...[
    "C:\\Users\\a\\b.txt",
    "\\\\server\\share\\x",
    "file:///etc/passwd",
    "żółć.txt",
    "a\nb.txt",
    "a\u0000b",
    "é",
    "e\u0301",
  ],
];
const COMMANDS = [
  ...["echo hi", "echo yes", "echo no", "true", "ls -la", "git push origin main", "git  push", "sudo rm -rf /", ""],
  ...["echo hi && echo no", "echo hi; rm x", "echo $(cat ~/.ssh/id_rsa)", "echo `whoami`", "echo hi > out.txt"],
  ...[
    "cat README.md | wc -l",
    "FOO=1 echo hi",
    "echo 'a b' \"c d\"",
    "echo \\\nhi",
    "echo hi\nrm x",
    " echo hi",
    "ECHO hi",
  ],
  ...["curl https://example.com/x", "echo hi #", "bash -c 'echo hi'", "echo żółć \u{1f980}", "x".repeat(3_000)],
];
const URLS = [
  ...["https://example.com/a?b=c#d", "http://example.com", "https://EXAMPLE.com:8443/", "https://user:pw@example.com/"],
  ...[
    "https://xn--fsq.com/",
    "https://例.com/",
    "ftp://example.com/x",
    "file:///etc/passwd",
    "example.com",
    "",
    "http://[::1]/",
  ],
  ...["https://127.0.0.1/", "https://example.com./", "https://sub.example.com/ x", "javascript:alert(1)", "https://"],
];
const TEXTS = [
  ...[
    "Fine.",
    "",
    " ",
    "\n",
    "a\r\nb",
    "**bold** `code`",
    "```\nblock\n```",
    "żółć \u{1f980}",
    "e\u0301",
    "\u202eabc",
    "\u0007\u001b[31mred",
  ],
  ...["y".repeat(9_000), '{"a":1}', "null", "\u{1f980}".repeat(700), "a\u2028b", "tab\tend"],
];
const ODD = [null, true, false, 0, -1, 7, 1.5, 1e21, "", "x", [], {}, ["a", 1, null], { a: { b: [] } }];

/** The fields a tool of Claude Code reads, and what a model may write there. */
const FIELDS = {
  command: COMMANDS,
  description: TEXTS,
  file_path: PATHS,
  notebook_path: PATHS,
  path: PATHS,
  old_string: TEXTS,
  new_string: TEXTS,
  content: TEXTS,
  new_source: TEXTS,
  edits: [[], [{ old_string: "a", new_string: "b" }], [{ old_string: 1 }], "no list"],
  pattern: ["*.ts", "**/*", "[", "a|b", "", "żó*", "/etc/*"],
  glob: ["*.ts", "!x", ""],
  output_mode: ["content", "files_with_matches", "count", "else"],
  url: URLS,
  host: ["example.com", "EXAMPLE.com", "evil.example", "", "[::1]", "a b"],
  port: [443, 0, "443"],
  query: TEXTS,
  allowed_domains: [["example.com"], [], [1], "example.com"],
  prompt: TEXTS,
  subagent_type: ["helper", "general-purpose", "", "Explore"],
  todos: [
    [],
    [{ content: "a", status: "pending", activeForm: "b" }],
    [{ content: "c", status: "completed" }],
    [{}],
    "no",
  ],
  plan: TEXTS,
  about: TEXTS,
  offset: [0, 1, -3, 1.5, "2"],
  limit: [0, 1, 40, "9"],
  run_in_background: [true, false, "true"],
  timeout: [1, 120_000, "1"],
  dangerouslyDisableSandbox: [true, false, "true", 1],
  deliverable: ["review", "", "../review.md"],
  note: TEXTS,
  entries: [
    [],
    [{ content: "Read", status: "in_progress", priority: "high" }],
    [
      { content: "Write", status: "completed" },
      { content: "", status: "pending" },
    ],
    [{ content: 5, status: "gone" }],
  ],
  label: [
    "a correction",
    "a surprise",
    "a decision",
    " trimmed ",
    " ",
    "l".repeat(300),
    "żółć \u{1f980}",
    "two\nlines",
  ],
  line: TEXTS,
  kind: ["convention", "preference", "lesson", "rationale", "context", "person", "nothing"],
  text: TEXTS,
  why: TEXTS,
  topic: ["test-runner", "owls", "tabs", "Not A Topic", "t".repeat(65)],
};
/** Those that mean something else to one tool. */
const OWN = {
  mcp__orrery__memory_search: {
    query: [
      "owls",
      "tabs",
      "tabs spaces",
      "quiet TABS",
      "Owls",
      "żółć",
      "lines about",
      "",
      " ",
      '"owls" OR *',
      "o".repeat(600),
    ],
    limit: [1, 1, 2, 3, 5, 8, 13, 20, 21, "2"],
  },
};
const OF_TOOL = {
  Bash: ["command", "description", "run_in_background", "timeout", "dangerouslyDisableSandbox"],
  Read: ["file_path", "offset", "limit"],
  Edit: ["file_path", "old_string", "new_string"],
  Write: ["file_path", "content"],
  MultiEdit: ["file_path", "edits"],
  NotebookEdit: ["notebook_path", "new_source"],
  Glob: ["pattern", "path"],
  Grep: ["pattern", "path", "glob", "output_mode"],
  LS: ["path"],
  WebFetch: ["url", "prompt"],
  WebSearch: ["query", "allowed_domains"],
  Task: ["description", "prompt", "subagent_type"],
  Agent: ["description", "prompt", "subagent_type"],
  TodoWrite: ["todos"],
  ExitPlanMode: ["plan"],
  SandboxNetworkAccess: ["host", "port"],
  ...Object.fromEntries(["look_up", "fails", "shows", "babbles"].map((name) => [`mcp__notes__${name}`, ["about"]])),
  mcp__orrery__read_file: ["file_path", "offset", "limit"],
  mcp__orrery__report_deliverable: ["deliverable", "note"],
  mcp__orrery__update_plan: ["entries"],
  mcp__orrery__memory_search: ["query", "limit"],
  mcp__orrery__memory_mark: ["label", "line"],
  mcp__orrery__memory_propose: ["kind", "text", "why", "topic"],
};

const waiting = new Map();
let asked = 0;
let hooks = {};
/** The roles Orrery gives it as subagents. */
let roles = [];
/** The MCP servers that Claude reaches through the SDK: Orrery's own, and those it runs for its agent. */
let servers = [];
const REMEMBERS = ["memory_search", "memory_mark", "memory_propose"];
/** The tools of each, and some that it does not have. */
const SERVED = {
  notes: ["look_up", "fails", "refuses", "shows", "empties", "babbles", "gone", "", "__proto__"],
  orrery: [...REMEMBERS, ...REMEMBERS, "read_file", "report_deliverable", "update_plan", "gone", "__proto__"],
};

/** What a daemon needs to note what it was told, and what it needs at the end of a turn. */
const [NOTED_MS, ENDS_MS] = [120, 1_000];
/** The longest wait for the run's log to name a call, and the wait for a call that nobody was told of. */
const [NAMED_MS, UNNAMED_MS] = [20_000, 1_000];
const LOGS = join(HERE, ".orrery", "runs");

/**
 * Whether the log of this run holds the update that told of this call: no other run has a call of that name, which
 * holds the seed. A permission names the call too, and may come first.
 */
const logNames = (id) =>
  readdirSync(LOGS)
    .filter((name) => name.endsWith(".jsonl"))
    .some((name) => readFileSync(join(LOGS, name), "utf8").includes(`{"kind":"tool_call","toolCallId":"${id}"`));

/**
 * Waits until the update that told of a call is in the run's log. A tool that writes there itself takes another way
 * than the updates do, and neither daemon promises which of two that close together is written first. An update that
 * never comes is noted, and fails the play (`neverLogged` in scenarios/claude-made-up.mjs).
 */
async function noted(id, told) {
  const until = Date.now() + (told ? NAMED_MS : UNNAMED_MS);
  while (!logNames(id)) {
    if (Date.now() >= until) return void (told && log({ neverLogged: id }));
    await pause(25);
  }
}

/** Ask the SDK these things at once and resolve with the answers, which are logged. */
async function askAll(requests) {
  await pause(NOTED_MS);
  const answers = requests.map((request) => {
    const id = `made-up-${++asked}`;
    out({ type: "control_request", request_id: id, request });
    return new Promise((resolve) => waiting.set(id, resolve));
  });
  const responses = await Promise.all(answers);
  requests.forEach((request, i) => log({ request, answer: responses[i].response ?? responses[i].error }));
  await pause(NOTED_MS);
  return responses.map(({ response }) => response);
}

async function turn(seed) {
  const random = randomOf(seed);
  const chance = (of) => random() < of;
  const pick = (list) => list[Math.floor(random() * list.length)];
  const many = (most, make) => Array.from({ length: Math.floor(random() * (most + 1)) }, make);
  const session = { session_id: "made-up" };
  /** The subagents that were started, each with its kind. */
  const started = new Map();
  let said = 0;
  const say = (type, message) => out({ type, ...session, uuid: `${seed}-${++said}`, ...message });
  const calls = [];
  const parent = () => (calls.length > 0 && chance(0.15) ? pick(calls) : null);
  const usage = () => ({
    input_tokens: Math.floor(random() * 5_000),
    output_tokens: Math.floor(random() * 500),
    ...(chance(0.5) && { cache_read_input_tokens: Math.floor(random() * 90_000), cache_creation_input_tokens: 12 }),
  });
  const assistant = (content, more) =>
    say("assistant", {
      parent_tool_use_id: parent(),
      message: {
        id: `msg-${said}`,
        type: "message",
        role: "assistant",
        model: pick(["claude-opus-5-6", "claude-sonnet-5-6", "<synthetic>"]),
        content,
        stop_reason: null,
        usage: usage(),
      },
      ...more,
    });
  const input = (tool) => {
    const own = Object.hasOwn(OF_TOOL, tool) ? OF_TOOL[tool] : [];
    const made = {};
    for (const field of own) if (chance(0.92)) made[field] = pick((OWN[tool] ?? FIELDS)[field] ?? FIELDS[field]);
    if (chance(0.15)) made[pick(Object.keys(FIELDS))] = pick(ODD);
    if (own.length > 0 && chance(0.08)) made[pick(own)] = pick(ODD);
    if (chance(0.03)) made[pick(["__proto__x", "toString", "żó", ""])] = pick(TEXTS);
    return made;
  };
  const block = () =>
    pick([
      () => ({ type: "text", text: pick(TEXTS) }),
      () => ({ type: "text", text: pick(TEXTS) }),
      () => ({ type: "thinking", thinking: pick(TEXTS), signature: "s" }),
      () => ({ type: "redacted_thinking", data: "x" }),
      () => ({ type: "server_tool_use", id: `srv-${said}`, name: "web_search", input: { query: pick(TEXTS) } }),
      () => ({ type: "something_new", value: pick(ODD) }),
    ])();
  const outcome = () =>
    pick([
      () => pick(TEXTS),
      () => undefined,
      () => many(3, () => ({ type: "text", text: pick(TEXTS) })),
      () => [
        { type: "image", source: { type: "base64", media_type: "image/png", data: "iVBORw0KGgo=" } },
        { type: "text", text: "seen" },
      ],
      () => [{ type: "tool_reference", tool_name: "Read" }],
    ])();

  /** One JSON-RPC message to one of its servers. */
  const message = (server, method, params, more) =>
    askAll([
      {
        subtype: "mcp_message",
        server_name: server,
        message: { jsonrpc: "2.0", id: ++said, method, ...(params !== undefined && { params }), ...more },
      },
    ]);
  const strayMessage = (server) =>
    pick([
      () => message(server, "tools/list"),
      () => message(server, "tools/list", { cursor: pick(["", "2", "x"]) }),
      () => message(server, "ping"),
      () =>
        message(
          server,
          pick(["resources/list", "prompts/list", "completion/complete", "tools/else", ""]),
          pick([undefined, {}]),
        ),
      () =>
        message(
          server,
          "tools/call",
          pick([undefined, {}, { name: 5 }, { name: SERVED[server][0], arguments: "text" }]),
        ),
      () => message(server, "tools/call", { name: pick(SERVED[server]), arguments: { about: "nobody was asked" } }),
      () => message(server, "tools/list", undefined, { id: pick(["a", "", 0, -1]) }),
    ])();

  /** One tool call, the way Claude Code makes it; a hook that is not asked, or asked twice, now and then. */
  const call = async () => {
    const server = servers.length > 0 && chance(0.6) ? pick(servers) : undefined;
    const served = server && pick(SERVED[server]);
    const [tool, id] = [server ? `mcp__${server}__${served}` : pick(TOOLS), `toolu_${seed}_${calls.length}`];
    const its = input(tool);
    const told = chance(0.95);
    if (told) assistant([...many(1, block), { type: "tool_use", id, name: tool, input: its }]);
    calls.push(id);
    const caller = started.size > 0 && chance(0.6) ? pick([...started.keys()]) : chance(0.1) ? "agent-1" : undefined;
    const kind = chance(0.8) ? started.get(caller) : pick(["helper", "reader", "Explore", ""]);
    const hook = (more) =>
      askAll(
        (hooks.PreToolUse ?? [])
          .filter(({ matcher }) => !matcher || matcher.split("|").includes(tool))
          .flatMap(({ hookCallbackIds }) => hookCallbackIds)
          .map((callback_id) => ({
            subtype: "hook_callback",
            callback_id,
            tool_use_id: id,
            input: {
              hook_event_name: "PreToolUse",
              ...session,
              transcript_path: "/dev/null",
              cwd: chance(0.8) ? HERE : pick([`${HERE}/sub`, "/", "/etc", `${HERE}/..`, `${HERE}/gone`]),
              tool_name: tool,
              tool_input: its,
              tool_use_id: id,
              ...(chance(0.3) && { permission_mode: pick(["default", "plan", "acceptEdits", "bypassPermissions"]) }),
              ...(caller && chance(0.95) && { agent_id: caller }),
              ...(caller && kind !== undefined && { agent_type: kind }),
              ...more,
            },
          })),
      );
    const answers = chance(0.95) ? await hook() : [];
    if (chance(0.05)) answers.push(...(await hook({ tool_input: input(tool) })));
    const decided = answers.map((answer) => answer?.hookSpecificOutput?.permissionDecision);
    let runs = !decided.includes("deny");
    if (chance(0.03) || (runs && (decided.includes("ask") || chance(0.3)))) {
      const [answer] = await askAll([
        {
          subtype: "can_use_tool",
          tool_name: tool,
          input: chance(0.95) ? its : input(tool),
          tool_use_id: chance(0.97) ? id : "toolu_unheard_of",
          ...(chance(0.3) && { blocked_path: pick(PATHS) }),
          ...(chance(0.3) && { decision_reason: pick(TEXTS) }),
          ...(caller && chance(0.9) && { agent_id: caller }),
          ...(chance(0.3) && {
            permission_suggestions: [
              { type: "addRules", rules: [{ toolName: tool }], behavior: "allow", destination: "localSettings" },
            ],
          }),
        },
      ]);
      runs = answer?.behavior === "allow";
    }
    // Now and then a call that was refused, that names no use, or whose input is another by now.
    if (server && (runs || chance(0.2))) {
      if (REMEMBERS.includes(served)) await noted(id, told);
      await message(server, "tools/call", {
        name: served,
        arguments: chance(0.9) ? its : input(tool),
        ...(chance(0.9) && { _meta: { "claudecode/toolUseId": chance(0.95) ? id : pick(calls) } }),
      });
    }
    if (chance(0.1))
      say("tool_progress", { tool_use_id: id, tool_name: tool, parent_tool_use_id: null, elapsed_time_seconds: 3 });
    if (chance(0.95))
      say("user", {
        parent_tool_use_id: parent(),
        message: {
          role: "user",
          content: [
            { type: "tool_result", tool_use_id: id, content: outcome(), ...(chance(0.7) && { is_error: !runs }) },
          ],
        },
        ...(chance(0.2) && { tool_use_result: { stdout: pick(TEXTS), stderr: "" } }),
      });
  };
  const task = () => `task-${Math.floor(random() * 4)}`;
  const startsAgent = () => {
    const [id, kind] = [task(), pick([...roles, ...roles, "Explore"])];
    started.set(id, kind);
    say("system", {
      ...{
        subtype: "task_started",
        task_id: id,
        description: pick(TEXTS),
        task_type: "local_agent",
        subagent_type: kind,
      },
      ...(calls.length > 0 && { tool_use_id: pick(calls) }),
      ...(chance(0.5) && { is_backgrounded: chance(0.5) }),
    });
  };
  const notice = () =>
    pick([
      () => say("system", { subtype: "status", status: pick(["compacting", null]), permissionMode: "default" }),
      () => say("system", { subtype: "compact_boundary", compact_metadata: { trigger: "auto", pre_tokens: 1_234 } }),
      () =>
        say("system", { subtype: "task_started", task_id: task(), description: pick(TEXTS), task_type: "local_bash" }),
      () =>
        say("system", {
          subtype: "task_notification",
          task_id: task(),
          status: pick(["completed", "failed", "stopped"]),
          output_file: "",
          summary: pick(TEXTS),
        }),
      () =>
        say("system", {
          subtype: "task_progress",
          task_id: task(),
          description: pick(TEXTS),
          usage: { total_tokens: 5, tool_uses: 1, duration_ms: 9 },
        }),
      () =>
        say("system", {
          subtype: "api_retry",
          attempt: 1,
          max_retries: 10,
          retry_delay_ms: 5,
          error_status: 529,
          error: "overloaded",
        }),
      () => say("system", { subtype: "something_new", value: pick(ODD) }),
      () =>
        say("rate_limit_event", {
          rate_limit_info: {
            status: pick(["allowed", "allowed_warning"]),
            ...(chance(0.8) && { resetsAt: 4_070_908_800 }),
            ...(chance(0.8) && {
              rateLimitType: pick(["five_hour", "seven_day", "seven_day_opus", "overage", "new_kind"]),
            }),
            ...(chance(0.7) && { utilization: pick([0, 0.5, 0.876, 1, 91]) }),
          },
        }),
      () => say("stream_event", { parent_tool_use_id: null, event: { type: "message_start" } }),
      () => say("tool_use_summary", { summary: pick(TEXTS), preceding_tool_use_ids: [] }),
      () =>
        say("user", { parent_tool_use_id: null, message: { role: "user", content: pick(TEXTS) }, isSynthetic: true }),
      () => say("user", { parent_tool_use_id: null, message: { role: "user", content: many(2, block) } }),
      () => say("something_new", { value: pick(ODD) }),
    ])();

  say("system", {
    subtype: "init",
    cwd: HERE,
    tools: TOOLS.slice(0, 12),
    mcp_servers: [],
    model: "claude-opus-5-6",
    permissionMode: "default",
    slash_commands: [],
    apiKeySource: "none",
    claude_code_version: "2.1.358",
    output_style: "default",
    skills: [],
    plugins: [],
  });
  for (const server of servers) {
    const clientInfo = { name: "claude-code", version: "2.1.358" };
    await message(server, "initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo });
    await message(server, "tools/list");
  }
  for (let left = 25; left > 0; left--) {
    if (servers.length > 0 && chance(0.2)) await strayMessage(pick(servers));
    if (roles.length > 0 && chance(0.2)) startsAgent();
    const next = random();
    if (next < 0.6) await call();
    else if (next < 0.8) assistant(many(3, block));
    else notice();
  }
  await pause(ENDS_MS);
  const ends = {
    duration_ms: 5,
    duration_api_ms: 4,
    num_turns: 1 + Math.floor(random() * 5),
    stop_reason: pick(["end_turn", "max_tokens", "refusal", null]),
    total_cost_usd: Math.floor(random() * 1e6) / 1e6,
    usage: usage(),
    modelUsage: chance(0.5)
      ? {
          "claude-opus-5-6": {
            inputTokens: 5,
            outputTokens: 7,
            costUSD: 0.25,
            contextWindow: pick([200_000, 1_000_000, 0]),
          },
        }
      : {},
    permission_denials: [],
  };
  const failed = pick(["error_during_execution", "error_max_turns", "error_max_budget_usd", "error_new"]);
  if (chance(0.85)) say("result", { subtype: "success", is_error: chance(0.1), result: pick(TEXTS), ...ends });
  else say("result", { subtype: failed, is_error: true, errors: many(2, () => pick(TEXTS)), ...ends });
}

/** What the SDK writes, a line each. Not `node:readline`, which ends a line within a text as well. */
async function* told() {
  let rest = "";
  for await (const chunk of process.stdin.setEncoding("utf8")) {
    const lines = (rest + chunk).split("\n");
    rest = lines.pop();
    yield* lines;
  }
}

let going = Promise.resolve();
for await (const line of told()) {
  const message = JSON.parse(line);
  if (message.type === "control_response") {
    waiting.get(message.response.request_id)?.(message.response);
  } else if (message.type === "control_request") {
    const { subtype, hooks: given, sdkMcpServers, agents } = message.request;
    if (subtype === "initialize") {
      hooks = given ?? {};
      roles = Object.keys(agents ?? {});
      servers = (sdkMcpServers ?? []).map((server) => server.name ?? server);
    }
    const response =
      subtype === "initialize"
        ? {
            ...{
              commands: [],
              agents: [],
              output_style: "default",
              available_output_styles: [],
              models: [],
              account: {},
            },
            ...{ hooks_applied: true, hook_on_failure_supported: true, mcp_servers_applied: true },
          }
        : {};
    out({ type: "control_response", response: { subtype: "success", request_id: message.request_id, response } });
  } else if (message.type === "user") {
    const { content } = message.message;
    const text = typeof content === "string" ? content : content.map((part) => part.text ?? "").join("\n");
    going = going.then(() => turn(Number(/seed (\d+)/.exec(text)[1])));
  }
}
await going;
