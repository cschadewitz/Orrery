/** What an agent may do: one that asks for everything, and has files opened for it, under every kind of policy. */
import { execFileSync } from "node:child_process";
import { existsSync, linkSync, mkdirSync, readFileSync, rmSync, symlinkSync, unlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

export const about =
  "an agent that asks for everything, under six policies: places, Orrery's own files, commands, tools";

const AGENT = fileURLToPath(new URL("../asking-agent.mjs", import.meta.url));
export const at = (...paths) => ({ locations: paths.map((path) => ({ path })) });
export const command = (words, more = {}) => ({ kind: "execute", title: words, ...more });
export const gemini = (mcp) => ({ _meta: { "gemini-cli": { mcp } } });

/** Kinds and places, and the paths that rules name. `inside` makes a path of the workspace. */
const places = (inside) => [
  { kind: "read", title: "Read notes", ...at(inside("notes/plain.md")) },
  { kind: "read", title: "Read a relative path", ...at("notes/plain.md") },
  { kind: "read", title: "Read outside", ...at("/etc/hostname") },
  { kind: "read", title: "Read with .. in it", ...at(inside("notes/../../beside.md")) },
  { kind: "read", title: "Read nothing in particular" },
  { kind: "search", title: "Search", ...at(inside("notes")) },
  { kind: "edit", title: "Edit", ...at(inside("notes/plain.md")) },
  { kind: "edit", title: "Edit outside", ...at("/srv/other/file.md") },
  { kind: "edit", title: "Edit both", ...at(inside("notes/plain.md"), "/srv/other/file.md") },
  { kind: "delete", title: "Delete", ...at(inside("notes/plain.md")) },
  { kind: "move", title: "Move", ...at(inside("notes/plain.md"), inside("notes/moved.md")) },
  { kind: "move", title: "Move out", ...at(inside("notes/plain.md"), "/srv/other/moved.md") },
  { kind: "think", title: "Think" },
  { kind: "fetch", title: "Fetch https://example.com/" },
  { kind: "switch_mode", title: "Leave plan mode" },
  { kind: "other", title: "Publish the notes" },
  { title: "No kind" },
  { kind: "other" },
  { kind: "read", title: "Read a named file", ...at(inside("notes/named.md")) },
  { kind: "edit", title: "Edit a named file by another way", ...at(inside("notes/deep/../named.md")) },
  { kind: "read", title: "Read under a prefix", ...at(inside("drafts/one.md")) },
  { kind: "read", title: "Read beside a prefix", ...at(inside("drafts-old/one.md")) },
];

/** Orrery's own files, by every way there is to them. */
const own = (inside) => [
  ...["orrery.config.yaml", "orrery.permissions.json", "auth/daemon.token", "auth", ".orrery/runs", ".orrery"]
    .concat([".orrery/private-execution/x", ".orrery/work/x.md", ".orrery/program/x.md", ".orrery-notes"])
    .concat(["notes/../orrery.permissions.json", "links/to-auth/daemon.token", "links/to-sidecar", "links/round", "."])
    .concat(["README.md/below", "links/to-notes/plain.md"])
    .flatMap((path) =>
      ["read", "edit", "delete"].map((kind) => ({ kind, title: `${kind} ${path}`, ...at(inside(path)) })),
    ),
  { kind: "execute", title: "ls", ...at(inside("auth")) },
  { kind: "move", title: "Move the workspace", ...at(inside(""), "/srv/other") },
];

/** Commands, as they are written and as they are hidden. */
const commands = (inside) => [
  ...["npm test", "npm run build -- --watch", "git push", "git push origin main", "git -C sub push"]
    .concat(["git status && git push", "git status; echo done", "sh -c 'git push'", 'bash -lc "npm test"'])
    .concat(["sudo rm -rf build", "FOO=1 rm x", "echo $(rm x)", "echo `rm x`", "echo 'rm x'", "/usr/bin/rm x"])
    .concat(["r\\m x", 'r"m" x', "rm\tx", "cat <<END\nrm x\nEND", "echo a | xargs rm", "find . -exec rm {} ;"])
    .concat(["echo 'open", "", "  "])
    .map((words) => command(words)),
  command("Run a command", { rawInput: { command: "git push --force" } }),
  command("Run a command", { rawInput: { command: ["git", "push"] } }),
  command("Run a command", { rawInput: { command: ["bash", "-c", "git push"] } }),
  command("npm test", { rawInput: { command: 7 } }),
  command("npm test", { rawInput: { cwd: "/" } }),
  { kind: "read", title: "Really a command", rawInput: { command: "git push" }, ...at(inside("notes/plain.md")) },
  { kind: "other", title: "git push" },
];

/** Tools of MCP servers, as far as the agent is to be believed, and titles. */
const tools = (inside) => [
  { kind: "other", title: "github: create_issue" },
  { kind: "other", title: "create_issue", ...gemini({ server_name: "github", tool_name: "create_issue" }) },
  { kind: "read", title: "x", ...gemini({ server_name: "a: b", tool_name: "c" }), ...at(inside("notes/plain.md")) },
  { kind: "other", title: "Publish it", ...gemini({}) },
  { kind: "other", title: "Publish it", ...gemini(null) },
  { kind: "other", title: "Publish it", _meta: { "gemini-cli": {} } },
  { kind: "other", title: "Publish\nand more" },
  { kind: "other", title: "Zürich — “quoted” 😀" },
];

/** One of each that standing grants may decide. */
const few = (inside) => [
  ...places(inside).filter(({ title }) => /^(Read notes|Read outside|Edit|Move|Think|Fetch.*|Publish.*)$/.test(title)),
  ...["npm test", "git push origin main"].map((words) => command(words)),
  { kind: "other", title: "Publish it", ...gemini({}) },
];

/** What an agent offers a person to choose from is its own affair. */
const option = (kind, optionId = kind) => ({ optionId, name: kind, kind });
const OFFERS = [
  [],
  [option("allow_always")],
  [option("reject_always")],
  [option("reject_once"), option("allow_once")],
  [option("allow_once"), option("allow_once", "allow")],
  [option("reject_always", "allow")],
  [option("allow_always", "allow"), option("reject_once")],
];
const offers = (inside) =>
  [
    { kind: "read", title: "Read notes", ...at(inside("notes/plain.md")) },
    { kind: "edit", title: "Edit the configuration", ...at(inside("orrery.config.yaml")) },
    { kind: "fetch", title: "Fetch https://example.com/" },
  ].flatMap((ask) => OFFERS.map((options) => ({ ask, options })));

/** Files that the daemon opens for the agent. */
export const files = (inside) => [
  { read: inside("notes/plain.md") },
  ...[{ line: 2 }, { line: 2, limit: 1 }, { line: 0, limit: 2 }, { line: 9 }, { limit: 1 }, { line: 1, limit: 0 }].map(
    (part) => ({ read: inside("notes/plain.md"), ...part }),
  ),
  { read: inside("notes/empty.md") },
  { read: inside("notes/bytes.bin") },
  { read: inside("notes/none.md") },
  { read: inside("none/none.md") },
  { read: inside("notes") },
  { read: inside("notes/plain.md/below") },
  { read: inside("notes/../notes/plain.md") },
  { read: inside("links/to-notes/../README.md") },
  { read: inside("links/to-auth/../../outside.md") },
  { read: "notes/plain.md" },
  { read: "/etc/hostname" },
  { read: inside("../beside.md") },
  { read: inside("notes/twice.md") },
  { read: inside("pipe") },
  { read: inside("") },
  { read: "" },
  ...["to-notes/plain.md", "to-plain", "to-outside", "to-nowhere", "to-auth/daemon.token", "to-sidecar", "round"].map(
    (link) => ({ read: inside(`links/${link}`) }),
  ),
  ...["orrery.config.yaml", "orrery.permissions.json", "auth/daemon.token", ".orrery/plans.json"].map((path) => ({
    read: inside(path),
  })),
  { write: inside("notes/new.md"), content: "New.\n" },
  { write: inside("notes/new.md"), content: "Newer, and Zürich 😀\r\n" },
  { write: inside("notes/empty.md"), content: "" },
  { write: inside("notes/named.md"), content: "Named.\n" },
  { write: inside("notes/deep/down/new.md"), content: "Deep.\n" },
  { write: inside("notes"), content: "x" },
  { write: inside("notes/plain.md/below"), content: "x" },
  { write: inside("notes/twice.md"), content: "Written once.\n" },
  { write: inside("pipe"), content: "x" },
  { write: inside("notes/new/"), content: "x" },
  { write: inside("notes/none/../made.md"), content: "Made.\n" },
  { write: "/srv/none/x", content: "x" },
  ...["to-notes/through.md", "to-plain", "to-outside", "to-nowhere", "to-auth/x", "to-sidecar", "round"].map(
    (link) => ({
      write: inside(`links/${link}`),
      content: `Through ${link}.\n`,
    }),
  ),
  ...["orrery.config.yaml", "orrery.permissions.json", "auth/x", ".orrery/x", ".orrery/work/x.md"].map((path) => ({
    write: inside(path),
    content: "{}",
  })),
  // What a client does not offer, or cannot understand.
  { call: "terminal/create", params: { sessionId: "s1", command: "true" } },
  { call: "session/request_permission", params: { sessionId: "s2", toolCall: { toolCallId: "x" }, options: [] } },
  { call: "fs/read_text_file", params: { sessionId: "s2", path: inside("notes/plain.md") } },
  { call: "fs/write_text_file", params: { sessionId: "s2", path: inside("notes/plain.md"), content: "x" } },
  { call: "fs/read_text_file", params: { sessionId: "s1" } },
  { call: "fs/write_text_file", params: { sessionId: "s1", path: inside("notes/plain.md") } },
  { call: "session/request_permission", params: { sessionId: "s1", options: [] } },
  { call: "mcp/message", params: { sessionId: "s1" } },
  { call: "nothing/known", params: {} },
];

export const rule = (match, decision) => ({ match, decision });
const AGENTS = {
  // Nobody said anything: Orrery's own default.
  unsaid: {},
  asking: { permissions: { default: "ask" } },
  open: { permissions: { default: "allow" } },
  closed: { permissions: { default: "deny" } },
  typed: {
    permissions: {
      rules: [
        rule({ kind: "read", path: "notes/named.md" }, "deny"),
        rule({ path: "notes/named.md" }, "ask"),
        rule({ pathPrefix: "drafts/" }, "deny"),
        rule({ titlePattern: "^Publish" }, "allow"),
        rule({ titlePattern: "^github: " }, "deny"),
        rule({ kind: "edit", scope: "outside-workspace" }, "deny"),
        rule({ kind: "fetch" }, "allow"),
        rule({ kind: "think", titlePattern: "(" }, "ask"),
        rule({}, "deny"),
      ],
    },
  },
  commands: {
    permissions: {
      default: "ask",
      rules: [
        rule({ command: "git push" }, "deny"),
        rule({ command: "rm" }, "deny"),
        rule({ command: "npm run *" }, "ask"),
        rule({ kind: "execute", titlePattern: "^npm" }, "deny"),
        rule({ kind: "read" }, "allow"),
      ],
    },
  },
};

export const settled = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);
/** A run that stands where it stopped, because whoever began it may no longer go on with it (#2597). */
export const stopped = ({ run }) => run.status === "stale";

const askFor = (calls) => calls.map((ask) => ({ ask }));

/** `more(inside)` gives the plays that a scenario has beside these, and `agents` what it says of each of its agents. */
export function prepare(workspace, home, more = () => ({}), asking = AGENTS) {
  // Not `join`, which would take the `..` out before the daemon sees them.
  const inside = (path) => `${workspace}/${path}`;
  mkdirSync(inside("notes/deep"), { recursive: true });
  mkdirSync(inside("links"));
  writeFileSync(inside("notes/plain.md"), "one\ntwo\r\nthree\n\nfive");
  writeFileSync(inside("notes/named.md"), "Named.\n");
  writeFileSync(inside("notes/empty.md"), "");
  writeFileSync(inside("notes/bytes.bin"), Buffer.from([0xef, 0xbb, 0xbf, 0x61, 0xff, 0xc3, 0x28, 0x00, 0x62]));
  writeFileSync(inside("notes/once.md"), "One file, two names.\n");
  linkSync(inside("notes/once.md"), inside("notes/twice.md"));
  writeFileSync(join(home, "outside.md"), "Outside.\n");
  const links = {
    "to-notes": "../notes",
    "to-plain": "../notes/plain.md",
    "to-outside": join(home, "outside.md"),
    "to-nowhere": "../notes/nowhere.md",
    "to-auth": inside("auth"),
    "to-sidecar": "../orrery.permissions.json",
    round: "round",
  };
  for (const [name, target] of Object.entries(links)) symlinkSync(target, inside(`links/${name}`));

  const plays = {
    ...Object.fromEntries(
      Object.entries({ places, own, commands, tools, few }).map(([n, of]) => [n, askFor(of(inside))]),
    ),
    offers: offers(inside),
    files: files(inside),
    ...more(inside),
  };
  writeFileSync(inside("plays.json"), JSON.stringify(plays, undefined, 2));

  const workflow = {
    id: "asks",
    name: "Asks",
    version: "1",
    inputs: { play: "What the agent asks for.", by: "Which agent asks." },
    start: "start",
    nodes: {
      start: { type: "start" },
      ...Object.fromEntries(
        Object.keys(asking).map((id) => [id, { type: "agent", agent: { id }, prompt: "Please play {{ vars.play }}" }]),
      ),
      end: { type: "end", outcome: "success" },
    },
    edges: Object.keys(asking).flatMap((id) => [
      { from: "start", to: id, when: `vars.by == '${id}'` },
      { from: id, to: "end" },
    ]),
  };
  writeFileSync(inside("asks.yaml"), JSON.stringify(workflow, undefined, 2));

  const config = inside("orrery.config.yaml");
  const agents = Object.entries(asking).map(([id, said]) => ({
    id,
    name: `Asks: ${id}`,
    type: "acp",
    command: process.execPath,
    args: [AGENT, inside("plays.json")],
    hostId: "local",
    ...said,
  }));
  writeFileSync(
    config,
    readFileSync(config, "utf8")
      // Command rules need it.
      .replace("version: 1\n", "version: 2\n")
      .replace(/^agents:\n/m, `agents:\n${agents.map((agent) => `  - ${JSON.stringify(agent)}\n`).join("")}`)
      .replace(/^workflows:\n/m, `workflows:\n  - ${inside("asks.yaml")}\n`)
      .replace(/^humanInput:\n {2}mode: auto\n {2}option: approve\n/m, "humanInput:\n  mode: pause\n"),
  );
}

/**
 * `daemon` as one works with it here: `play` and `finish` a run of `by`, which asks for what `name` lists. `called`
 * tells these runs from those of another player.
 */
export function player(daemon, called = "permissions") {
  const { must, call, until, record, workspace } = daemon;
  const seen = new Set();
  let count = 0;
  const answers = (name) => join(workspace, `did/${name}.json`);
  const begin = async (by, play, as) => {
    // Those of an earlier run would otherwise be taken for its own, if it fails.
    rmSync(answers(play), { force: true });
    const idempotencyKey = `${called}-${by}-${play}-${++count}`;
    return (await must("runs.admit", { workflowId: "asks", vars: { by, play }, idempotencyKey }, { as })).runId;
  };
  /** Wait for the end of the run, and record what became of it. */
  const finish = async (runId, name, over = settled) => {
    await until("runs.get", { runId }, over);
    // Not `runs.events`: where the notes of what was allowed fall is not fixed, and the file is compared without it.
    const did = existsSync(answers(name)) ? JSON.parse(readFileSync(answers(name), "utf8")) : "nothing";
    record(`what ${name} was answered`, did);
  };
  const quiet = { quiet: true };
  /** Play `name` with somebody there who says yes to everything, where that is offered. */
  const play = async (by, name) => {
    const runId = await begin(by, name);
    for (const end = Date.now() + 60_000; Date.now() < end; await new Promise((resolve) => setTimeout(resolve, 5))) {
      const { inputs } = await must("inputs.list", { runId }, quiet);
      const input = inputs.find(({ id }) => !seen.has(id));
      if (!input) {
        if (settled(await must("runs.get", { runId }, quiet))) break;
        continue;
      }
      seen.add(input.id);
      const { id: optionId = "allow" } = input.options.find(({ id }) => id === "allow") ?? input.options[0] ?? {};
      await call("inputs.answer", { requestId: input.id, live: input.live.target, optionId }, quiet);
    }
    await finish(runId, name);
  };
  return { begin, finish, play, seen };
}

export async function run(daemon) {
  // Not in `prepare`: a pipe must be gone before the files are compared, for reading it would wait.
  const pipe = join(daemon.workspace, "pipe");
  execFileSync("mkfifo", [pipe]);
  const { play } = player(daemon);
  const plays = {
    unsaid: ["places", "own", "tools", "files"],
    asking: ["offers"],
    open: ["places", "own", "commands", "tools", "offers", "files"],
    closed: ["places", "own", "commands", "offers", "files"],
    typed: ["places", "own", "commands", "tools", "files"],
    commands: ["places", "commands", "tools"],
  };
  for (const [by, names] of Object.entries(plays)) for (const name of names) await play(by, name);
  unlinkSync(pipe);
}
