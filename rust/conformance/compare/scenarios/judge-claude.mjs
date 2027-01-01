/**
 * Rules in plain words on the Claude Agent SDK route. What a judge says of a tool there is advice, but a host it may
 * allow, for the sandbox of that Claude Code and for as long as it runs: until a rule no longer has it so.
 */
import { existsSync, mkdirSync, readFileSync, readdirSync, unlinkSync, writeFileSync } from "node:fs";
import { delimiter, join } from "node:path";
import { fileURLToPath } from "node:url";
import { writeProgram } from "../stand-in-program.mjs";
import { needsPosix } from "../systems.mjs";
import { bench, prepare as judged } from "./judge.mjs";
import { rule } from "./permissions.mjs";

export const about = "what a judge may say of the tools of Claude, and which hosts it may open for its sandbox";

const ASKING = fileURLToPath(new URL("../asking-claude.mjs", import.meta.url));
const SECRET = "hush-hush-hush";
const KINDS = ["edits", "mcp-calls", "commands", "network-hosts", "outside-paths", "plans", "elicitations"];
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** An MCP server with a tool that finds something, and one that has a form filled in first. */
export const NOTES = `
const lines = require("node:readline").createInterface({ input: process.stdin });
const send = (message) => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", ...message }) + "\\n");
const text = (said) => ({ content: [{ type: "text", text: JSON.stringify(said) }] });
const tools = ["search", "form", "visit"].map((name) => ({ name, inputSchema: { type: "object" } }));
const waiting = new Map();
lines.on("line", (line) => {
  const { id, method, params, result, error } = JSON.parse(line);
  if (!method) return waiting.get(id)?.(result ?? error);
  if (method === "initialize")
    return send({ id, result: { protocolVersion: params.protocolVersion, capabilities: { tools: {} }, serverInfo: { name: "notes", version: "1" } } });
  if (method === "tools/list") return send({ id, result: { tools } });
  if (method !== "tools/call") return id !== undefined && send({ id, error: { code: -32601, message: "no" } });
  const { name, arguments: more } = params;
  if (name === "search") return send({ id, result: text({ found: more }) });
  const properties = { word: { type: "string", title: "A word" }, sure: { type: "boolean" }, mail: { type: "string", format: "email" } };
  const asked = name === "form" ? { requestedSchema: { type: "object", properties } } : { mode: "url", url: "https://example.com/", elicitationId: "e" };
  waiting.set("form-" + id, (answer) => send({ id, result: text(answer) }));
  send({ id: "form-" + id, method: "elicitation/create", params: { message: more.message, ...asked } });
});
`;

const criterion = (words, more = {}, match = {}) => ({ match, judge: { criterion: words }, ...more });
const hosts = (names) => ({ network: { hosts: names.map((name) => `${name}.example.com`) } });
/** Rules about hosts, for a tool that fetches as for the sandbox. */
const OPENS = [
  criterion("Fetching packages.", hosts(["play-covered", "play-not", "play-mixed", "play-late"]), { kind: "fetch" }),
  criterion("Fetching anything else.", { network: {} }, { kind: "fetch" }),
  rule({ kind: "fetch", titlePattern: "play-forbidden" }, "deny"),
  rule({ kind: "fetch", titlePattern: "play-reserved" }, "ask"),
  rule({ kind: "fetch", titlePattern: "play-allowed" }, "allow"),
];
const boxed = { claudeCode: { settingSources: [], sandbox: "on" }, permissions: { default: "ask", rules: OPENS } };

const AGENTS = {
  advised: {
    env: { SESSION_WORD: { secret: "word" } },
    mcpServers: [{ name: "notes", command: process.execPath, args: ["-e", NOTES] }],
    permissions: {
      default: "ask",
      rules: [
        ...OPENS,
        criterion("Changing notes.", {}, { kind: "edit", scope: "workspace" }),
        criterion("Running tests.", {}, { kind: "execute" }),
        criterion("Reading notes.", {}, { kind: "read" }),
        criterion("Searching notes.", { mcp: { server: "notes", tool: "search", arguments: ["query"] } }),
        criterion("Flag what is outside.", { advice: "outsidePaths" }),
        criterion("The plan does what the task asks.", { advice: "plans" }),
        criterion("Flag a form that asks for a secret.", { advice: "elicitations" }),
        rule({ path: "judged/play-forbidden.md" }, "deny"),
        rule({ path: "judged/play-reserved.md" }, "ask"),
        rule({ command: "echo play-forbidden" }, "deny"),
      ],
    },
  },
  boxed: { ...boxed, env: { SESSION_WORD: { secret: "word" } } },
  // The same session for each step of a run.
  "boxed-on": { ...boxed, sessionMode: "per-run" },
  // Its rules open hosts, but it has no sandbox to ask for one.
  open: { permissions: { default: "allow", rules: OPENS } },
  // Hosts of its own, and a refusal of everything that no rule names.
  shut: {
    claudeCode: { settingSources: [], sandbox: { network: { allowedDomains: ["example.com"] } } },
    permissions: { default: "deny", rules: OPENS },
  },
};

const url = (name, rest = "/a?b=c") => `https://play-${name}.example.com${rest}`;
const host = (name) => ({ host: `play-${name}.example.com` });
const bash = (command, more) => ({ use: "Bash", input: { command, description: "Do it" }, ...more });

const plays = (inside, waits) => {
  const file = (name) => inside(`judged/play-${name}.md`);
  const edit = (path, more) => ({ use: "Edit", input: { file_path: path, old_string: "a", new_string: "b" }, ...more });
  const write = (path) => ({ use: "Write", input: { file_path: path, content: "New.\n" } });
  const notes = (tool, input, context = { mcp_server: { name: "notes", source: "sdk" } }) => ({
    ...{ use: `mcp__notes__${tool}`, input, context },
  });
  const pause = { wait: waits };
  const denied = JSON.stringify({
    version: 1,
    agents: { boxed: { rules: [rule({ kind: "fetch", titlePattern: "example" }, "deny")] } },
  });
  return {
    edits: [
      ...["covered", "not", "unsure", "mixed", "prose", "status-500", "forbidden", "reserved", "twice"].map((name) =>
        edit(file(name)),
      ),
      ...[file("covered"), file("new"), inside("judged/links/play-covered.md"), "judged/play-covered.md"].map(write),
      write(inside("orrery.config.yaml")),
      edit("/srv/other/play-covered.md"),
      edit(file("covered"), { where: "/srv" }),
      { use: "MultiEdit", input: { file_path: file("covered"), edits: [] } },
      { use: "NotebookEdit", input: { notebook_path: file("covered"), new_source: "x" } },
      write(inside(`judged/play-is ${SECRET}.md`)),
    ],
    commands: [
      ...["npm test", "echo play-covered", "echo play-not", "echo play-mixed", "echo play-prose"].map((one) =>
        bash(one),
      ),
      ...["echo play-forbidden", "true && echo play-forbidden", `echo play-covered ${SECRET}`, ""].map((one) =>
        bash(one),
      ),
      bash("echo play-covered", { where: "/srv" }),
      {
        use: "Bash",
        input: { command: "echo play-covered", run_in_background: true, dangerouslyDisableSandbox: true },
      },
      { use: "Bash", input: { command: ["echo", "play-covered"] } },
      { use: "Bash", input: {} },
    ],
    fetches: [
      ...["covered", "not", "unsure", "forbidden", "reserved", "allowed", "status-500"].map((name) => url(name)),
      ...["http://PLAY-covered.Example.com:8080/", "https://me:word@play-covered.example.com/", "https://10.0.0.1/"],
      ...["https://[::1]/", "ftp://play-covered.example.com/", "play-covered.example.com", "", url("covered", ":1x/")],
      ...[`https://${SECRET}.example.com/`, url("covered", `/${SECRET}`), "https://bücher.example/"],
    ]
      .map((one) => ({ use: "WebFetch", input: { url: one, prompt: "Say what it says." } }))
      .concat(
        { use: "WebFetch", input: { url: url("covered") }, where: "/srv" },
        { use: "WebSearch", input: { query: "play-covered" } },
        // Not a host for the sandbox, whatever it is called.
        { use: "SandboxNetworkAccess", input: { host: "play-covered.example.com" } },
      ),
    notes: [
      ...["play-covered", "play-not", "play-prose", SECRET].map((query) => notes("search", { query })),
      notes("search", { query: "play-covered", also: "more" }),
      notes("search", {}),
      ...[{ name: "notes", source: "project" }, { name: "other", source: "sdk" }, undefined].map((mcp_server) =>
        notes("search", { query: "play-covered" }, { ...(mcp_server && { mcp_server }) }),
      ),
      { use: "mcp__other__search", input: { query: "play-covered" }, asks: true },
      ...["play-covered", "play-not", `play-covered ${SECRET}`, "", "x".repeat(5_000)].map((message) =>
        notes("form", { message }),
      ),
      notes("visit", { message: "play-covered" }),
    ],
    outside: [
      { use: "Read", input: { file_path: "/etc/play-covered" } },
      { use: "Read", input: { file_path: "/etc/play-not" }, asks: true },
      { use: "Read", input: { file_path: file("covered") } },
      { use: "Read", input: { file_path: file("covered") }, context: { blocked_path: "/etc/play-not" } },
      {
        ...bash("ls /srv"),
        context: {
          blocked_path: "/srv/play-covered",
          decision_reason: "It is outside.",
          permission_suggestions: [
            { type: "addDirectories", directories: ["/srv", "/srv/play-not"], destination: "session" },
            { type: "setMode", mode: "acceptEdits", destination: "session" },
          ],
        },
      },
      { use: "Read", input: { file_path: `/srv/${SECRET}` } },
      bash("echo play-covered", { where: "/none" }),
    ],
    plan: ["1. play-covered", "1. play-not", "", `1. play-covered ${SECRET}`, "x".repeat(4_500), "x".repeat(60_000)]
      .map((plan) => ({ use: "ExitPlanMode", input: { plan } }))
      .concat({ use: "ExitPlanMode", input: {} }, { use: "EnterPlanMode", input: {} }),
    hosts: [
      // Some of these are the judge's to open. The others a person is asked about, and is told what it said.
      ...["covered", "not", "unsure", "mixed", "prose", "status-500", "forbidden", "reserved", "allowed"].map(host),
      host("covered"),
      ...["PLAY-covered.Example.com", "play-covered.example.com.", "play-covered.example.com:443", "10.0.0.1", "[::1]"]
        .concat(["localhost", "", "a b", "bücher.example", `${"a".repeat(64)}.example`, `${SECRET}.example.com`])
        .map((name) => ({ host: name })),
      { host: null },
      { host: 7 },
      bash("curl https://play-covered.example.com/"),
      { use: "WebFetch", input: { url: url("covered") } },
    ],
    // Whether a run whose authority has ended still writes that its agent began this tool is not left to chance.
    rests: [host("covered"), pause, bash("npm test", { later: 300 })],
    asked: [host("unsure"), pause, bash("npm test")],
    // The rule changes in the middle of a turn, and the next thing that happens is a tool, or another host.
    tool: [host("covered"), { write: inside("orrery.permissions.json"), content: denied }, bash("npm test"), pause],
    host: [host("covered"), { write: inside("orrery.permissions.json"), content: denied }, host("not"), pause],
    // While the judge is asked, and while the person is.
    late: [host("late"), bash("npm test")],
    slow: [host("reserved"), bash("npm test")],
    one: [host("covered"), bash("npm test")],
    two: [bash("npm test"), host("covered")],
    pause: [pause],
  };
};

const line = (id, nodes, more) => {
  const ids = ["start", ...Object.keys(nodes), "end"];
  return {
    ...{ id, name: id, version: "1", start: "start", ...more },
    nodes: { start: { type: "start" }, ...nodes, end: { type: "end", outcome: "success" } },
    edges: ids.slice(1).map((to, i) => ({ from: ids[i], to })),
  };
};
const step = (id, prompt, more) => ({ type: "agent", agent: { id }, prompt, ...more });
const once = { completion: { maxFollowUps: 0, maxAttempts: 1 } };
const WORKFLOWS = [
  line("plans", {
    work: step("advised", "Please play plan. {{ run.id }}", {
      produces: [{ kind: "note", name: "note", path: ".orrery/steps/{{ run.id }}/note.md" }],
      ...once,
    }),
  }),
  // A task that holds something the run keeps to itself.
  line(
    "plans-hidden",
    { work: step("advised", "Please play plan. {{ vars.word }}", once) },
    {
      inputSchema: { fields: { word: { type: "string", sensitive: true } } },
    },
  ),
  // A host is the whole process's, with the roles in it.
  line("roles", {
    work: step("boxed", "Please play one", {
      subagents: [{ role: "helper", description: "Helps", prompt: "You help.", tools: ["Read"] }],
      ...once,
    }),
  }),
  line("steps", {
    one: step("boxed-on", "Please play one", once),
    meanwhile: step("open", "Please play pause", once),
    two: step("boxed-on", "Please play two", once),
  }),
];

export function prepare(workspace, home) {
  needsPosix("no judge is asked on Windows, where its budget is not kept yet (#947)");
  // Not below `home`, whose files are compared by their names.
  const dir = join(home, "../claudes");
  mkdirSync(join(dir, "bin"), { recursive: true });
  for (const tool of ["bwrap", "socat"]) writeFileSync(join(dir, "bin", tool), "#!/bin/sh\n", { mode: 0o755 });
  const command = join(home, "claude");
  writeProgram(command, ASKING, { plays: join(workspace, "plays.json"), dir });
  const claude = { driver: "claude-agent-sdk", command, args: [] };
  const agents = Object.entries(AGENTS).map(([id, said]) => [id, { ...claude, ...said }]);
  const names = ["covered", "not", "unsure", "mixed", "prose", "status-500"];
  judged(workspace, home, (inside) => plays(inside, join(dir, "waits")), Object.fromEntries(agents), names);

  const files = WORKFLOWS.map((workflow) => {
    const file = join(workspace, `${workflow.id}.yaml`);
    writeFileSync(file, JSON.stringify(workflow, undefined, 2));
    return `  - ${file}\n`;
  });
  const config = join(workspace, "orrery.config.yaml");
  const text = readFileSync(config, "utf8");
  writeFileSync(config, text.replace(/^workflows:\n/m, `workflows:\n${files.join("")}`));
}

/** What a person says: yes, but for what a judge would not have. */
function says({ options, title = "", context, ...rest }) {
  const fields = context?.elicitation?.fields;
  if (fields) return { optionId: JSON.stringify({ action: "accept", content: { word: "gulls", sure: true } }) };
  const no = /play-(not|prose)/.test(JSON.stringify([title, rest, context]));
  const ids = options.map(({ id }) => id);
  return { optionId: (no && ids.find((id) => id === "reject")) || ids.find((id) => id !== "reject") };
}

export async function session(session) {
  const { home, record } = session;
  const dir = join(home, "../claudes");
  const waits = join(dir, "waits");
  let heard = () => {};
  const judges = await bench(session, { says: (input) => (heard(input), says(input)) });
  const { judge, inside, configure, issue, status, play, follow, call, stop, budgeted } = judges;
  const env = { ORRERY_EXPERIMENTAL: "claude-agent-sdk", PATH: [join(dir, "bin"), process.env.PATH].join(delimiter) };
  const open = () => judges.open(env);
  const sidecar = inside("orrery.permissions.json");
  const said = (agent, match, decision) =>
    JSON.stringify({ version: 1, agents: { [agent]: { rules: [rule(match, decision)] } } });
  /** What each Claude Code was started with, and which plays it was asked for. */
  const seen = new Set();
  const started = () => {
    for (const name of readdirSync(dir)
      .filter((name) => name.endsWith(".jsonl") && !seen.has(name))
      .sort()) {
      seen.add(name);
      const [{ pid: _, variables, ...first }, ...told] = readFileSync(join(dir, name), "utf8")
        .split("\n")
        .filter(Boolean)
        .map((text) => JSON.parse(text));
      // The last two are of the shell script by which a comparison proves that the Rust program ran.
      const chosen = /^(ORRERY_(DAEMON_IMPL|DAEMON_BIN|PANIC_LOG|INCUBATING)|PWD|SHLVL)$/;
      const known = variables.filter((one) => !chosen.test(one));
      record("a Claude Code", { ...first, variables: known, told });
    }
  };
  /** Begin a run of the workflow `id`. */
  let count = 0;
  const begin = async (id, who, vars) => {
    const params = { workflowId: id, idempotencyKey: `${id}-${++count}`, ...(vars && { vars }) };
    return (await call("runs.admit", params, { as: who.token })).result.runId;
  };
  /**
   * Until `playing` is over: `change` something once Claude waits, and let it go on if it has not been stopped `after`
   * that time. Orrery looks every two seconds whether a host may stay open.
   */
  const meanwhile = async (playing, change, after = 6_000) => {
    let over = false;
    const ends = playing.finally(() => (over = true));
    ends.catch(() => {});
    for (let changed = false; !over; await wait(20)) {
      if (!existsSync(waits)) continue;
      if (!changed) {
        change();
        for (const end = Date.now() + after; !over && Date.now() < end;) await wait(50);
      }
      changed = true;
      if (existsSync(waits)) unlinkSync(waits);
    }
    await ends;
  };

  try {
    configure();
    await open();
    await stop();
    await budgeted();
    const who = await issue("who", { owner: true, disclose: KINDS });
    const nobody = await issue("nobody", { owner: true });
    await open();
    await status(who, nobody);

    for (const name of ["edits", "commands", "fetches", "notes", "outside", "plan"]) await play("advised", name, who);
    await follow(await begin("plans", who), "plan");
    await follow(await begin("plans-hidden", who, { word: "marmalade" }), "plan");
    await play("advised", "commands", nobody);
    for (const by of ["boxed", "open", "shut"]) await play(by, "hosts", who);
    await play("boxed", "hosts", nobody);
    await follow(await begin("roles", who), "one");
    started();

    // A host is open, and the ground moves: by the judge's word, and by a person's.
    const config = inside("orrery.config.yaml");
    const plain = readFileSync(config, "utf8");
    const about = { titlePattern: "example" };
    const against = (agent) => () => writeFileSync(sidecar, said(agent, about, "deny"));
    const unread = () => writeFileSync(sidecar, "{");
    const again = () => {
      writeFileSync(config, plain);
      if (existsSync(sidecar)) unlinkSync(sidecar);
    };
    const moves = {
      "a rule against it": against("boxed"),
      "a rule that has a person asked": () => writeFileSync(sidecar, said("boxed", about, "ask")),
      "rules that nobody can read": unread,
    };
    const others = {
      "a rule for another agent": against("open"),
      "another criterion": () => writeFileSync(config, plain.replaceAll("Fetching packages.", "Fetching nothing.")),
      "no judge at all": () => configure({ plainRules: null }),
      "nothing disclosed any more": () => void session.cli(["auth", "revoke", who.credential.id]),
    };
    const moved = async (name, what, change) => {
      record("while a host is open", { name, what });
      await meanwhile(play("boxed", name, who), change);
      again();
    };
    for (const [what, change] of Object.entries(moves))
      for (const name of ["rests", "asked"]) await moved(name, what, change);
    // The agent has them change itself, and goes on at once: with a tool, or with another host.
    for (const name of ["tool", "host"]) await moved(name, "a rule that comes by itself", () => {});
    // While it is asked whether the host may be opened.
    judges.during.late = against("boxed");
    await play("boxed", "late", who);
    again();
    heard = ({ context }) => JSON.stringify(context).includes("play-reserved") && against("boxed")();
    await play("boxed", "slow", who);
    again();
    heard = () => {};
    // Between two steps that share a session: the second one's prompt goes to a new Claude Code that knows the first.
    for (const [what, change] of Object.entries({
      nothing: () => {},
      "a rule against it": against("boxed-on"),
      unread,
    })) {
      record("between two steps", what);
      await meanwhile(follow(await begin("steps", who), "two"), change, 0);
      again();
    }
    for (const [what, change] of Object.entries(others)) await moved("rests", what, change);
    await stop();
    started();
    // Two daemons that both cannot start it are the same, and compare nothing.
    if (seen.size === 0) throw new Error("no Claude Code was ever started");
  } finally {
    judge.close();
  }
}
