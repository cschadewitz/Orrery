/** Standing grants: the file that holds them, in every state, and the person who gives them. */
import { mkdirSync, readFileSync, renameSync, rmSync, symlinkSync, unlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { at, command, gemini, player, prepare as asking, rule, settled } from "./permissions.mjs";

export const about =
  "standing grants: timed, for a command, judged or unreadable, and a person who gives and edits them";

/** What a person is asked about commands, addresses and tools. */
const ASKS = [
  command("npm run build -- --watch"),
  command("npm run build -- --watch"),
  command("npm run lint"),
  command("Run a command", { rawInput: { command: "git push origin main" } }),
  command("git push origin next"),
  command("git status && git diff"),
  { kind: "edit", title: "Edit outside", ...at("/srv/other/file.md") },
  { kind: "fetch", title: "Fetch https://example.com/ (a.b*c)" },
  { kind: "fetch", title: "Fetch https://example.com/ (a.b*c)" },
  { kind: "fetch", title: "Fetch https://example.com/ (aXb*c)" },
  { kind: "fetch", title: "Fetch 0123456789abcdef0" },
  { kind: "other", title: "create_issue", ...gemini({ server_name: "github", tool_name: "create_issue" }) },
  { kind: "other", title: "create_issue", ...gemini({ server_name: "github", tool_name: "create_issue" }) },
  { kind: "switch_mode", title: "" },
];

/** What a person is asked about places in the workspace. */
const places = (inside) => [
  { kind: "edit", title: "Edit", ...at(inside("notes/plain.md")) },
  { kind: "edit", title: "Edit", ...at("notes/plain.md") },
  { kind: "read", title: "Read", ...at(inside("notes/plain.md")) },
  { kind: "move", title: "Move", ...at(inside("notes/a.md"), inside("notes/b.md")) },
  { kind: "move", title: "Move", ...at(inside("notes/b.md"), inside("notes/c.md")) },
  { kind: "move", title: "Move", ...at(inside("notes/c.md"), inside("notes/a.md")) },
  { kind: "move", title: "Move", ...at(inside("notes/a.md"), "/srv/other/a.md") },
  { kind: "search", title: "Search everything", ...at(inside("")) },
  { kind: "read", title: "Read a link", ...at(inside("links/to-notes/plain.md")) },
];

const HOUR = 3_600_000;
const later = "2099-01-01T00:00:00.000Z";
const earlier = "2020-01-01T00:00:00.000Z";
const sidecar = (version, rules) => ({
  ...(version && { version }),
  agents: { unsaid: { rules }, open: { rules }, typed: { rules } },
});
/** The file of standing grants as people and other releases may leave it. */
const SIDECARS = {
  plain: sidecar(1, [
    rule({ kind: "fetch", titlePattern: "^Fetch https://example\\.com/$" }, "allow"),
    rule({ kind: "edit", path: "notes/plain.md" }, "deny"),
    { ...rule({ kind: "execute", titlePattern: "^npm test$" }, "allow"), addedAt: earlier, grantedFor: "npm test" },
    rule({}, "allow"),
    rule({ kind: "read" }, "allow"),
    rule({ kind: "other", titlePattern: "Publish" }, "allow"),
    rule({ kind: "read", scope: "outside-workspace" }, "deny"),
  ]),
  timed: sidecar(3, [
    { ...rule({ kind: "fetch" }, "deny"), expiresAt: earlier },
    { ...rule({ kind: "fetch", titlePattern: "^Fetch" }, "allow"), expiresAt: later },
    { ...rule({ kind: "edit", path: "notes/plain.md" }, "deny"), expiresAt: later },
    rule({ command: "git push *" }, "deny"),
    rule({ kind: "execute", command: "npm test" }, "allow"),
  ]),
  // Saved rules that say next to nothing decide nothing, and one with a title only decides nothing outside (#2643).
  wide: sidecar(1, [
    ...[".", "\\w+", "(Edit)?", "Edit|."].map((titlePattern) => rule({ kind: "edit", titlePattern }, "allow")),
    ...["/", "/srv/..", "/home", "C:"].map((pathPrefix) => rule({ kind: "read", pathPrefix }, "allow")),
    rule({ kind: "edit", titlePattern: "^Edit" }, "allow"),
    rule({ kind: "delete", titlePattern: "^Delete$" }, "allow"),
    rule({ kind: "move", path: "notes/plain.md" }, "allow"),
    rule({ kind: "read", pathPrefix: "/etc/host" }, "allow"),
  ]),
  judged: sidecar(4, [
    { match: { kind: "read" }, judge: { criterion: "It is harmless." } },
    rule({ kind: "read", scope: "outside-workspace" }, "allow"),
  ]),
  // Each of these cannot be read, so nothing after it allows anything.
  "timed-as-1": sidecar(1, [{ ...rule({ kind: "fetch" }, "allow"), expiresAt: later }]),
  "judged-as-3": sidecar(3, [{ match: { kind: "read" }, judge: { criterion: "It is harmless." } }]),
  "version-2": sidecar(2, []),
  broken: '{ "version": 1, "agents": {',
  list: [],
  unversioned: sidecar(undefined, [rule({ kind: "think" }, "deny")]),
  empty: "",
};

export function prepare(workspace, home) {
  asking(workspace, home, (inside) => ({
    asks: ASKS.map((ask) => ({ ask })),
    changes: places(inside).map((ask) => ({ ask })),
    opens: [
      ...["plain.md", "named.md", "asked.md", "replaced.md", "forbidden.md"].map((name) => ({
        write: inside(`notes/${name}`),
        content: "Written after asking.\n",
      })),
      { read: inside("notes/plain.md") },
    ],
    one: [{ ask: { kind: "fetch", title: "Fetch https://example.org/" } }],
  }));
}

export async function session({ start: serve, workspace }) {
  const inside = (path) => join(workspace, path);
  const file = inside("orrery.permissions.json");
  const grants = (content) =>
    writeFileSync(file, typeof content === "string" ? content : `${JSON.stringify(content, undefined, 2)}\n`);
  let daemon = await serve();
  const { begin, finish, play, seen } = player(daemon);

  for (const [name, content] of Object.entries(SIDECARS)) {
    daemon.record(`grants: ${name}`, content);
    grants(content);
    await daemon.call("config.get", { flatSchema: false });
    await play("unsaid", "few");
    if (["plain", "timed", "version-2"].includes(name)) for (const by of ["open", "typed"]) await play(by, "few");
    if (name === "wide") await play("unsaid", "places");
  }
  // A file that is not one, and one that is elsewhere.
  unlinkSync(file);
  mkdirSync(file);
  await play("open", "few");
  rmSync(file, { recursive: true });
  writeFileSync(inside("elsewhere.json"), JSON.stringify(SIDECARS.plain));
  symlinkSync("elsewhere.json", file);
  await play("open", "few");
  unlinkSync(file);

  // Now a person reads each question.
  const socket = await daemon.socket("a socket", {});
  await socket.request(1, "subscribe", { methods: ["config.changed"] });
  /**
   * What the run asks, once `done` holds. It is not recorded whole: whether the run's revisions can be read at
   * that moment, and whether the next question is there already, is a matter of speed.
   */
  const asked = async (runId, done) => {
    for (const end = Date.now() + 60_000; Date.now() < end; await new Promise((resolve) => setTimeout(resolve, 20))) {
      const { inputs } = await daemon.must("inputs.list", { runId }, { quiet: true });
      if (done(inputs)) return inputs;
    }
    throw new Error(`${runId} does not ask what it should`);
  };
  /** The next question of the run. */
  const question = async (runId) => {
    const isNew = ({ id }) => !seen.has(id);
    const input = (await asked(runId, (inputs) => inputs.some(isNew))).find(isNew);
    seen.add(input.id);
    daemon.record("a question", input);
    return input;
  };
  const answer = (input, params) =>
    daemon.call("inputs.answer", { requestId: input.id, live: input.live.target, ...params });
  /** Answer each question with the answers of its turn, the last of which must be taken. */
  const converse = async (runId, name, turns) => {
    for (const turn of turns) {
      const input = await question(runId);
      for (const params of turn(input)) await answer(input, params);
    }
    await finish(runId, name);
  };
  const [yes, no] = [{ optionId: "allow" }, { optionId: "reject" }];
  const forever = ({ standing }, decision, more = {}) => ({
    ...(decision === "allow" ? yes : no),
    always: { decision, previewRef: standing[decision].ref ?? "none", ...more },
  });

  await converse(await begin("unsaid", "asks"), "asks", [
    // The exact command, for an hour, after every way to get it wrong.
    (input) => [
      { optionId: "nothing" },
      { optionId: "always" },
      { ...no, always: { decision: "deny" } },
      { ...no, always: { decision: "deny", previewRef: "stale" } },
      { ...no, always: { decision: "deny", previewRef: input.standing.deny.ref, durationMs: 0 } },
      { ...no, always: { decision: "deny", previewRef: input.standing.deny.ref, durationMs: 91 * 24 * HOUR } },
      forever(input, "allow"),
      { ...no, live: { ...input.live.target, requestId: "other" } },
      { ...no, note: "Not now.", always: { decision: "deny", previewRef: input.standing.deny.ref, durationMs: HOUR } },
    ],
    // The second is answered by that rule. The next: everything of npm.
    ({ standing }) => [{ ...no, always: { decision: "deny", previewRef: standing.deny.broader.at(-1).ref } }],
    ({ standing }) => [{ ...no, always: { decision: "deny", previewRef: standing.deny.broader[0].ref } }],
    // `git push origin next` falls under it, two commands under nothing.
    (input) => [forever(input, "deny"), no],
    (input) => [forever(input, "allow"), forever(input, "deny"), yes],
    (input) => [forever(input, "allow")],
    (input) => [forever(input, "allow", { durationMs: HOUR })],
    (input) => [forever(input, "allow"), yes],
    (input) => [forever(input, "allow"), forever(input, "deny")],
    (input) => [forever(input, "allow"), yes],
  ]);
  await daemon.call("config.get", { flatSchema: false });
  await converse(await begin("asking", "changes"), "changes", [
    (input) => [forever(input, "allow", { durationMs: HOUR })],
    // The same file by another way is answered by that rule.
    (input) => [forever(input, "deny")],
    (input) => [forever(input, "allow")],
    // Moving one of the two elsewhere is not (#2643). Then all three may go wherever one of them was.
    (input) => [forever(input, "allow")],
    (input) => [forever(input, "allow"), no],
    (input) => [forever(input, "allow"), yes],
    (input) => [forever(input, "allow")],
  ]);
  daemon.record("the grants", readFileSync(file, "utf8").split("\n"));

  // Files that wait for a person, while the ground moves. The first is allowed by a grant from before.
  const opens = await begin("asking", "opens");
  await answer(await question(opens), no);
  await answer(await question(opens), yes);
  {
    // Another file stands there when the answer comes.
    writeFileSync(inside("notes/other.md"), "Another.\n");
    const input = await question(opens);
    renameSync(inside("notes/other.md"), inside("notes/replaced.md"));
    await answer(input, yes);
  }
  {
    // The rules say no by the time the person says yes.
    const input = await question(opens);
    const text = readFileSync(file, "utf8");
    grants({ version: 1, agents: { asking: { rules: [rule({ kind: "edit" }, "deny")] } } });
    await answer(input, yes);
    await asked(opens, (inputs) => inputs.every(({ id }) => id !== input.id));
    await answer(await question(opens), yes);
    await finish(opens, "opens");
    grants(text);
  }

  // Saving the grants by hand, and rules in plain words.
  const read = async () => (await daemon.must("config.get", { flatSchema: false })).permissions;
  const save = (params) => daemon.call("permissions.saveJudgedRule", { agentId: "unsaid", ...params });
  const harmless = { match: { kind: "read" }, criterion: "It is harmless." };
  for (const params of [
    { ...harmless, durationMs: HOUR },
    harmless,
    harmless,
    { ...harmless, criterion: "  It is harmless.  ", durationMs: HOUR },
    { ...harmless, criterion: " " },
    { ...harmless, agentId: "nobody" },
    { ...harmless, match: { kind: "edit" } },
    { ...harmless, match: { kind: "search", path: "../x" } },
    { ...harmless, match: { kind: "search", titlePattern: "(" } },
    { ...harmless, match: { kind: "search", pathPrefix: "notes/", scope: "workspace" } },
  ])
    await save(params);
  const { revision } = await read();
  const document = "permissions";
  for (const params of [
    { text: "{" },
    { text: JSON.stringify({ ...SIDECARS.plain, default: "allow" }) },
    { text: JSON.stringify(SIDECARS["timed-as-1"]), validateOnly: true },
    { text: JSON.stringify(SIDECARS.timed), expectedRevision: "stale" },
    { text: JSON.stringify(SIDECARS.timed), validateOnly: true },
    { text: JSON.stringify(SIDECARS.timed) },
    { text: JSON.stringify(SIDECARS.plain) },
  ]) {
    await daemon.call("config.set", { document, expectedRevision: revision, ...params });
    daemon.record("the grants", readFileSync(file, "utf8").split("\n"));
  }

  // Cancelled while it asks, and stopped while it asks. A question can be read a moment before the event that says
  // the run waits for it: whether a cancel or a kill comes between the two is a matter of speed.
  const waiting = async (runId) => {
    const input = await question(runId);
    await daemon.until("runs.events", { runId }, ({ events }) =>
      events.some(({ type, payload }) => type === "step.waiting" && payload.detail === input.id),
    );
    return input;
  };
  const cancelled = await begin("closed", "one");
  await daemon.until("runs.get", { runId: cancelled }, settled);
  const waits = await begin("asking", "one");
  const input = await waiting(waits);
  await daemon.call("runs.cancel", { runId: waits, reason: "Enough." });
  await daemon.until("runs.get", { runId: waits }, settled);
  await answer(input, yes);
  const left = await begin("asking", "one");
  const open = await waiting(left);
  await daemon.stop("SIGKILL");
  daemon = await serve();
  await daemon.call("inputs.list", { runId: left });
  await answer(open, yes);
  await daemon.call("runs.resume", { runId: left });
  await daemon.call("runs.events", { runId: left });
  await daemon.stop();
}
