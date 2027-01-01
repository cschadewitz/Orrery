/**
 * Which files a run or a step has (`files.list`, flag `remote-files`): what steps delivered and agents returned, what
 * their file tools wrote and what git calls changed, in checkouts, in plain folders, on another machine and where
 * nothing is or nobody answers; to whom, a page at a time, while files and the log change between two pages.
 *
 * What the agents did is made up, the same for both daemons, and written to the logs between two starts.
 * `ORRERY_COMPARE_SEED=<n>` makes up something else, `FILES=<n>` more of it.
 */
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  existsSync,
  mkdirSync,
  readFileSync,
  renameSync,
  rmSync,
  symlinkSync,
  unlinkSync,
  utimesSync,
  writeFileSync,
} from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { workflowOf } from "../agents.mjs";
import { chance } from "../chance.mjs";
import { SSHD, startHosts } from "../ssh.mjs";
import { storedLog, storesOf } from "../stores.mjs";
import { needsLinux } from "../systems.mjs";

export const about = "which files runs and steps have: recorded, written and changed, a page at a time, and to whom";
export const env = { ORRERY_INCUBATING: "remote-files" };

const AGENT = fileURLToPath(new URL("../asking-agent.mjs", import.meta.url));
const COUNT = Number(process.env.FILES ?? 100);
const HELLO = { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" };
const PHRASE = "sëcret-hunter2-value";
const sha256 = (text) => createHash("sha256").update(text).digest("hex");

const WHEN = "2026-01-02T03:04:05Z";
const git = (cwd, ...args) =>
  execFileSync("git", ["-c", "user.name=Compare", "-c", "user.email=compare@example.invalid", ...args], {
    cwd,
    encoding: "utf8",
    stdio: "pipe",
    env: { ...process.env, GIT_AUTHOR_DATE: WHEN, GIT_COMMITTER_DATE: WHEN, GIT_CONFIG_GLOBAL: "/dev/null" },
  }).trim();

let clock;
/** A file with a time of its own, which has a fraction of a second. */
function put(folder, path, body = path) {
  const file = join(folder, path);
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(file, body);
  clock += 1.234_567;
  utimesSync(file, clock, clock);
}

/** What was committed before any run. */
const BEFORE = [
  ...["kept.txt", "edited.txt", "deleted.txt", "renamed.md", "deep/er/old.txt", "mode.sh", "to-be-link", "z.log"],
  ...[".hidden", "ünï/日本語.txt", "-dash", "both.txt", "folder-to-be", "again/and/again.txt"],
];
/** Names of files that a run made, which a page may have to order, cut or leave out. */
const MADE = [
  ...[
    "a.txt",
    "B.txt",
    "b.txt",
    "a/b.txt",
    "a-b.txt",
    "a b.txt",
    "10.txt",
    "9.txt",
    "~",
    "%2e",
    "é.txt",
    "e\u0301.txt",
  ],
  ...["\uffff.txt", "\u{1f600}.txt", "\ue000.txt", "photo\u202egpj.exe", "deep/\u200fturned/x.txt", "trailing.", "..."],
  ...["shot.png", "movie.WEBM", "report.pdf", "data.json", "Makefile", "archive.tar.gz", "sound.mp3", "page.html"],
  ...["quote'\"$HOME`id`*?[a].txt", "back\\slash.txt", "con.txt", `${"n".repeat(251)}.txt`, "constructor", "__proto__"],
  ...[`${PHRASE}.txt`, `in/${PHRASE}/x.txt`, "two\nlines.txt", "tab\there.txt", "del\u007f.txt", "nel\u0085.txt"],
  ...[".orrery-attempts/x/y/plan.md", "out/.orrery-attempts/z.md", ".git-not/x", ` spaced  out .txt`],
];

const agentStep = (play) => ({
  ...{ type: "agent", agent: { id: "maker" }, prompt: `Please play ${play}` },
  completion: { maxFollowUps: 0, maxAttempts: 1 },
});
let hosts;

export async function prepare(workspace, home) {
  needsLinux("each run it asks about has a checkout of its own");
  clock = 1_767_000_000; // The same for both daemons.
  hosts = existsSync(SSHD) ? await startHosts(home) : undefined;
  const inside = (path) => join(workspace, path);
  // Beside the workspace, so that git's own files, which hold the time and place of others, are not compared.
  const [repo, trees] = ["repo", "trees"].map((name) => join(dirname(workspace), name));
  mkdirSync(repo);
  git(repo, "init", "--quiet", "--initial-branch", "main");
  for (const path of BEFORE) put(repo, path, `${path}, a text long enough to be found again after it was renamed\n`);
  put(repo, ".gitignore", "*.log\nignored/\n");
  git(repo, "add", "--all", "--force");
  git(repo, "commit", "--quiet", "--message", "The first.");

  const inputSchema = { fields: { phrase: { type: "string", required: true, sensitive: true } } };
  const ask = { type: "gate", question: "Good?", options: [{ id: "approve", label: "Yes" }] };
  // Without an agent a run waits at once. What its steps did is made up as for the others.
  const [one, two, three, four] = ["nothing", "nothing", "nothing", "more"].map(agentStep);
  const workflows = { works: { one, two, three, ask, four }, quick: { ask } };
  for (const [id, nodes] of Object.entries(workflows))
    writeFileSync(inside(`${id}.yaml`), JSON.stringify({ ...workflowOf(id, nodes), inputSchema }, undefined, 2));
  writeFileSync(inside("plays.json"), JSON.stringify({ nothing: [] }));
  const maker = {
    ...{ id: "maker", name: "Does nothing", type: "acp", command: process.execPath },
    ...{ args: [AGENT, inside("plays.json")], hostId: "local", permissions: { default: "allow" } },
  };
  const config = inside("orrery.config.yaml");
  writeFileSync(
    config,
    readFileSync(config, "utf8")
      .replace(/^version: 1$/m, "version: 2")
      .replace(/^hosts:\n(?: .*\n)+/m, (all) =>
        hosts ? `hosts:\n${hosts.hosts.map((host) => `  - ${JSON.stringify(host)}\n`).join("")}` : all,
      )
      .replace(/^agents:\n/m, `agents:\n  - ${JSON.stringify(maker)}\n`)
      .replace(/^workflows:\n/m, `workflows:\n  - ${inside("works.yaml")}\n  - ${inside("quick.yaml")}\n`)
      .replace(/^humanInput:\n {2}mode: auto\n {2}option: approve\n/m, "humanInput:\n  mode: pause\n")
      .replace(
        /^ {2}provider: local\n {2}root: .*\n/m,
        `  provider: git-worktree\n  repo: ${repo}\n  worktreeRoot: ${trees}\n  isolateRoots: true\n`,
      ),
  );
}

export async function session(given) {
  try {
    await play(given);
  } finally {
    await hosts?.close();
  }
}

/** Everything git can say of a checkout, and what it leaves out. */
function change(tree, outside) {
  for (const path of MADE) put(tree, path);
  put(tree, "edited.txt", "edited");
  put(tree, "both.txt", "staged");
  git(tree, "add", "both.txt");
  put(tree, "both.txt", "and edited again");
  unlinkSync(join(tree, "deleted.txt"));
  git(tree, "mv", "renamed.md", "moved.md");
  git(tree, "update-index", "--chmod=+x", "mode.sh");
  unlinkSync(join(tree, "to-be-link"));
  symlinkSync("kept.txt", join(tree, "to-be-link"));
  unlinkSync(join(tree, "folder-to-be"));
  put(tree, "folder-to-be/inner.txt");
  put(tree, "committed.txt");
  git(tree, "add", "committed.txt");
  git(tree, "commit", "--quiet", "--message", "By a command.", "committed.txt");
  put(tree, "made.log");
  put(tree, "ignored/made.txt");
  put(tree, "z.log", "committed though ignored");
  for (const [name, target] of Object.entries({
    ...{ "to-file": "edited.txt", "to-kept": "kept.txt", "to-folder": "deep", "to-itself": "to-itself" },
    ...{ "to-nothing": "nothing", "to-outside": outside, "to-passwd": "/etc/passwd", "to-top": "." },
  }))
    symlinkSync(target, join(tree, name));
  put(tree, "another/a.txt");
  git(join(tree, "another"), "init", "--quiet", "--initial-branch", "main");
  for (let n = 0; n < COUNT; n++) put(tree, `many/${(n * 7_919) % 1_000}/${n}.txt`, "x".repeat(n % 9));
}

async function play({ start, cli, workspace, home, record }) {
  const { below, one, maybe } = chance();
  const beside = (path) => join(dirname(workspace), path);
  put(beside("."), "outside.txt", "outside");

  const issue = async (name, principal, ...options) => {
    const { token, credential } = JSON.parse(await cli(["auth", "issue", principal, ...options, "--json"]));
    return { name, token, id: credential.id };
  };
  const only = (...permissions) => permissions.flatMap((permission) => ["--permission", permission]);
  const client = (...options) => ["--preset", "client", ...options];
  const alice = await issue("alice", "alice", ...client());
  const bob = await issue("bob", "bob", ...client());
  const artifacts = await issue(
    "alice who reads artifacts",
    "alice",
    ...client(...only("runs.read", "artifacts.read")),
  );
  const others = [
    await issue("alice who reads files", "alice", ...client(...only("runs.read", "files.read"))),
    await issue("alice who sees no runs", "alice", ...client(...only("files.read", "artifacts.read"))),
    await issue("a viewer", "watcher", "--preset", "viewer"),
    await issue("a warden", "warden", ...client("--runs-scope", "all")),
    await issue("one of another workflow", "alice", ...client("--workflow-scope", "others")),
    await issue("an operator", "olga", "--preset", "operator"),
  ];
  let daemon = await start();
  const owner = { name: "the owner", token: daemon.token };
  const everyone = [owner, alice, bob, artifacts, ...others, { name: "a stranger", token: "none" }, { name: "nobody" }];

  /** One call, recorded with whether there is another page: a cursor is another on each run. */
  const asked = async (someone, params, method) => {
    const { status, body, hungUp } = await daemon.exchange({
      headers: {
        "content-type": "application/json",
        ...(someone.token && { authorization: `Bearer ${someone.token}` }),
      },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    const { nextCursor, ...result } = body?.result ?? {};
    const answer = body?.result ? { result: { ...result, more: nextCursor !== undefined } } : body;
    return { seen: { status, answer, hungUp }, result: body?.result };
  };
  const ask = async (someone, params, named, method = "files.list") => {
    const { seen, result } = await asked(someone, params, method);
    record(`${named} as ${someone.name}`, seen);
    return result;
  };
  /** Every page to the last, and `between` before each but the first. */
  const walk = async (someone, params, named, between) => {
    const entries = [];
    let page = await ask(someone, params, `${named}, page 1`);
    for (let n = 2; page; n++) {
      entries.push(...page.entries);
      if (page.nextCursor === undefined || n > 400) break;
      await between?.(n);
      page = await ask(someone, { ...params, cursor: page.nextCursor }, `${named}, page ${n}`);
    }
    const places = entries.map(({ ref }) => JSON.stringify(ref));
    record(`${named}, all pages`, { entries: entries.length, once: new Set(places).size === places.length });
    return entries;
  };

  // ---------------------------------------------------------------- the runs

  const begin = async (someone, workflowId) => {
    const vars = { phrase: PHRASE };
    const { result } = await daemon.call("runs.start", { workflowId, vars }, { as: someone.token });
    const { runId } = result;
    const over = ({ run }) => ["waiting", "failed", "succeeded"].includes(run.status);
    const { workspace: place, steps } = (await daemon.until("runs.get", { runId }, over)).result;
    return { runId, cwd: place.cwd, steps: Object.fromEntries(steps.map(({ nodeId, id }) => [nodeId, id])) };
  };
  const hers = await begin(alice, "works");
  const his = await begin(bob, "quick");
  const more = {};
  for (const name of [
    "plain",
    "compared",
    "elsewhere",
    "lost",
    "far",
    "gone",
    "nowhere",
    "unread",
    "barred",
    "crowded",
  ])
    more[name] = await begin(alice, "quick");
  await daemon.stop();

  change(hers.cwd, beside("outside.txt"));
  change(more.far.cwd, beside("outside.txt"));
  for (const place of ["apart", "remote", "plain"]) {
    for (const path of MADE) put(join(home, place), path);
    put(join(home, place), "own.txt");
    symlinkSync("own.txt", join(home, place, "to-own"));
  }
  put(join(home, "plain"), ".orrery/x", "not of this workspace");

  /** Adds to the log what `made` answers for the number of the next event, and changes what is in it. */
  const rewrite = (run, edit, made = []) => {
    const log = storedLog(workspace, run.runId);
    const events = log.lines.map((line) => JSON.parse(line));
    for (const event of events) edit?.(event);
    const last = events.at(-1);
    for (const { type, payload } of made) {
      const seq = events.at(-1).seq + 1;
      const { source: _, executionPayloadRef: __, ...rest } = last;
      events.push({ ...rest, seq, id: `made-${run.runId}-${seq}`, at: new Date(1.767e12 + seq * 997).toISOString() });
      Object.assign(events.at(-1), { type, payload });
    }
    log.write(events.map((event) => JSON.stringify(event)));
  };

  let made = 0;
  // Nobody has the bytes of what is made up, and a run that goes on reads all of its texts.
  const BINARY = ["application/pdf", "application/zip", "image/png"];
  const update = (stepRunId, body) => ({
    type: "agent.update",
    payload: { stepRunId, sessionId: `s-${stepRunId}`, update: body },
  });
  const deliver = (run, stepRunId, name, more = {}) => {
    const id = `made-${++made}`;
    return {
      type: "artifact.recorded",
      payload: {
        stepRunId,
        artifact: {
          ...{ id, kind: "report", name, mediaType: one(BINARY), contentHash: sha256(id), size: made },
          ...{ version: made, producedBy: { runId: run.runId, stepRunId }, parents: [], data: {}, createdAt: WHEN },
          ...more,
        },
      },
    };
  };
  const returned = (stepRunId, ...names) =>
    update(stepRunId, {
      ...{ kind: "agent_message_chunk", text: "[image]" },
      media: names.map((name) => {
        const [id, mediaType] = [`media-${++made}`, one(["image/png", "audio/mpeg", "image/svg+xml"])];
        return { id, mediaType, size: made, contentHash: sha256(id), ...(name && { name }) };
      }),
    });
  /** What the tools of `run` say they did to files in and around `folders`. */
  const tools = (run, count, folders) => {
    const steps = Object.values(run.steps);
    const names = [...BEFORE, ...MADE, "moved.md", "made.log", "ignored/made.txt", "committed.txt", "nothing.txt"];
    names.push("to-file", "to-kept", "to-folder/er/old.txt", "to-top/edited.txt", "to-outside", "to-passwd", "deep");
    names.push(
      "to-top/to-top/a.txt",
      "another/a.txt",
      "to-own",
      "own.txt",
      "",
      ".",
      "..",
      "../outside.txt",
      ".git/HEAD",
    );
    for (let n = 0; n < COUNT; n += 3) names.push(`many/${(n * 7_919) % 1_000}/${n}.txt`);
    const spelled = (name) => {
      const at = one(folders);
      return one([
        ...[`${at}/${name}`, `${at}/${name}`, `${at}/${name}`, name, name, `./${name}`, `${at}/x/../${name}`],
        ...[`${at}//${name}`, `/elsewhere/${name}`, `${at}/${name}/`],
      ]);
    };
    const events = [];
    for (let n = 0; n < count; n++) {
      const stepRunId = one(steps);
      const toolCallId = `call-${maybe(0.2) ? below(20) : n + 100}`;
      const locations = Array.from({ length: below(6) }, () => spelled(one(names)));
      const kind = one(["edit", "edit", "edit", "create", "create", "read", "execute", undefined]);
      const status = () => one(["completed", "completed", "completed", "failed", "in_progress", "pending", undefined]);
      const tool = (body) => update(stepRunId, { ...body, toolCallId });
      if (maybe(0.7)) events.push(tool({ kind: "tool_call", toolKind: kind, status: status(), locations }));
      if (maybe(0.3)) events.push(returned(stepRunId, ...Array.from({ length: 1 + below(3) }, () => one(PICTURES))));
      if (maybe(0.2)) {
        const [name, path] = [one(names), one([undefined, spelled(one(names)), spelled(attempt(run, stepRunId))])];
        events.push(deliver(run, stepRunId, name.slice(0, 40) || "none", path === undefined ? {} : { path }));
      }
      const again = maybe(0.3) ? { locations: [spelled(one(names))] } : {};
      if (maybe(0.8)) events.push(tool({ kind: "tool_call_update", status: status(), ...again }));
    }
    return events;
  };
  const PICTURES = [undefined, "shot.png", "../up.png", `${PHRASE}.png`, "same name", "a\u202eb.gif", ""];
  const attempt = ({ runId }, stepRunId) => `out/.orrery-attempts/${runId}/${stepRunId}/plan-${below(4)}.md`;

  const opened = (stepRunId, hostId, cwd) => ({
    type: "agent.session.opened",
    payload: { stepRunId, sessionId: `s-${stepRunId}`, agentId: "maker", hostId, cwd },
  });
  const moved = (to) => (event) => {
    if (event.type === "run.created") to(event.payload.workspace);
    if (event.type === "agent.session.opened") to(event.payload);
  };
  const { one: first, two, three, start: begun } = hers.steps;
  rewrite(hers, undefined, [
    ...[opened(two, "local", join(home, "apart")), opened(begun, "local", join(home, "apart"))],
    ...(hosts ? [opened(three, "box", join(home, "remote"))] : []),
    ...tools(hers, COUNT, [hers.cwd, hers.cwd, join(home, "apart"), join(home, "remote")]),
  ]);
  rewrite(his, undefined, tools(his, 5, [his.cwd]));
  const plain = (workspace) => {
    Object.assign(workspace, { cwd: join(home, "plain") });
    delete workspace.rootProvisioning;
  };
  rewrite(more.plain, moved(plain), tools(more.plain, COUNT / 3, [join(home, "plain")]));
  // One that git does not know, a folder inside a checkout, and one with no git at all.
  const base = (baseCommit) => (workspace) =>
    workspace.rootProvisioning && Object.assign(workspace.rootProvisioning, { baseCommit });
  rewrite(more.compared, moved(base("0123456789".repeat(4))), tools(more.compared, 5, [more.compared.cwd]));
  const deeper = join(hers.cwd, "deep");
  rewrite(
    more.elsewhere,
    moved((workspace) => Object.assign(workspace, { cwd: deeper })),
    [
      update(more.elsewhere.steps.start, {
        ...{ kind: "tool_call", toolCallId: "t", toolKind: "edit", status: "completed" },
        locations: ["er/old.txt", join(deeper, "\u200fturned/x.txt"), join(hers.cwd, "edited.txt")],
      }),
    ],
  );
  rewrite(more.lost, undefined, [...tools(more.lost, 8, [more.lost.cwd]), returned(more.lost.steps.start, "x.png")]);
  renameSync(more.lost.cwd, `${more.lost.cwd}-away`);
  const on = (hostId) => (workspace) => Object.assign(workspace, { hostId });
  rewrite(more.far, hosts && moved(on("box")), tools(more.far, COUNT / 3, [more.far.cwd]));
  for (const [name, host] of Object.entries({ gone: hosts ? "gone" : "local", nowhere: "nowhere" }))
    rewrite(more[name], moved(on(host)), tools(more[name], 8, [more[name].cwd]));
  // Folders that nobody can open: a name no file system takes, here and on another machine, and a file.
  const long = join(home, "n".repeat(300));
  rewrite(more.unread, undefined, [
    opened(more.unread.steps.start, "local", long),
    ...(hosts ? [opened(more.unread.steps.ask, "box", long)] : []),
    ...tools(more.unread, COUNT / 3, [more.unread.cwd, long]),
  ]);
  put(home, "no-folder");
  const barred = (workspace) => Object.assign(workspace, { cwd: join(home, "no-folder") });
  rewrite(more.barred, moved(barred), tools(more.barred, 8, [join(home, "no-folder")]));
  // More than a list holds, by a tool and by an agent.
  const crowd = Array.from({ length: 20_010 }, (_, n) => `crowd/${n}.txt`);
  for (const n of [1, 7, 19_999, 20_005]) put(more.crowded.cwd, `crowd/${n}.txt`);
  rewrite(more.crowded, undefined, [
    update(first, { kind: "tool_call", toolCallId: "t", toolKind: "edit", status: "completed", locations: crowd }),
    ...Array.from({ length: 41 }, () => returned(more.crowded.steps.ask, ...crowd.slice(0, 490))),
  ]);

  daemon = await start();
  owner.token = daemon.token;

  // ---------------------------------------------------------------- a run and its steps

  const { runId } = hers;
  const all = await walk(alice, { runId, limit: 200 }, "her run");
  for (const limit of [37, 100, undefined]) await walk(alice, { runId, limit }, `her run by ${limit}`);
  await walk(alice, { runId, stepRunId: hers.steps.two, limit: 1 }, "her step two by 1");
  for (const [node, stepRunId] of Object.entries(hers.steps))
    await walk(alice, { runId, stepRunId, limit: 30 }, `her step ${node}`);
  for (const [name, run] of Object.entries(more)) {
    if (name === "crowded") continue;
    await walk(alice, { runId: run.runId, limit: 50 }, `the run ${name}`);
    for (const node of ["start", "ask"])
      await walk(
        alice,
        { runId: run.runId, stepRunId: run.steps[node], limit: 50 },
        `the step ${node} of the run ${name}`,
      );
  }
  await ask(alice, { runId: more.crowded.runId, limit: 200 }, "the run crowded");
  await ask(alice, { runId: more.crowded.runId, stepRunId: more.crowded.steps.start }, "a step of the run crowded");
  await ask(alice, { runId: more.crowded.runId, stepRunId: first }, "a step of another run");
  // What is listed can be described, and is what it says.
  for (const { ref } of all.filter((_, n) => n % 9 === 0))
    await ask(alice, { ref }, `files.stat ${JSON.stringify(ref).slice(0, 120)}`, "files.stat");

  // ---------------------------------------------------------------- who may ask, and what

  for (const someone of everyone) {
    await ask(someone, HELLO, "hello", "hello");
    await walk(someone, { runId, limit: 150 }, "her run");
    await ask(someone, { runId: his.runId }, "his run");
    await ask(someone, { runId: "run_none" }, "no run");
  }
  for (const params of [
    ...[{}, { runId: "" }, { runId: "../index" }, { runId: "x".repeat(129) }, { runId: "x".repeat(201) }, { runId: 7 }],
    ...[{ stepRunId: "" }, { stepRunId: "constructor" }, { stepRunId: "step_none" }, { stepRunId: null }],
    ...[{ limit: 0 }, { limit: 200 }, { limit: 201 }, { limit: 1.5 }, { limit: "5" }, { limit: -1 }, { folder: "x" }],
    ...[{ cursor: "" }, { cursor: "x" }, { cursor: "x".repeat(32_768) }, { cursor: "x".repeat(32_769) }],
  ])
    await ask(alice, { runId, ...params }, JSON.stringify(params).slice(0, 80));

  // ---------------------------------------------------------------- between two pages

  const { nextCursor } = await ask(alice, { runId, limit: 3 }, "a page to go on from");
  const bytes = Buffer.from(nextCursor, "base64url");
  const flipped = (at) => Buffer.from(bytes.map((byte, n) => (n === at ? byte ^ 1 : byte))).toString("base64url");
  for (const [named, someone, params] of [
    ["for a step", alice, { stepRunId: first }],
    ["for another run", owner, { runId: his.runId }],
    ["of another who may see it", owner, {}],
    ["of one who reads no files", artifacts, { limit: 200 }],
    ["in the other alphabet", alice, { cursor: bytes.toString("base64") }],
    ["with a space", alice, { cursor: ` ${nextCursor}` }],
    ["cut short", alice, { cursor: nextCursor.slice(0, 30) }],
    ["with another start", alice, { cursor: flipped(0) }],
    ["with another end", alice, { cursor: flipped(bytes.length - 1) }],
    ["a second time", alice, { limit: 5 }],
  ])
    await ask(someone, { runId, cursor: nextCursor, ...params }, `the cursor ${named}`);
  await walk(alice, { runId, limit: 40 }, "her run while it changes", (page) => {
    for (const name of ["0-new", "many/500-new", "zz-new"]) put(hers.cwd, `${name}-${page}.txt`);
    rmSync(join(hers.cwd, `0-new-${page - 1}.txt`), { force: true });
    if (page === 6) unlinkSync(join(hers.cwd, "to-top"));
  });
  const { execution } = storesOf(workspace);
  await walk(alice, { runId: more.plain.runId, limit: 10 }, "a run that learns a secret", async (page) => {
    if (page === 5) await execution.addSensitivity(more.plain.runId, { sensitiveNames: [], secrets: ["shot", "many"] });
  });
  const together = await Promise.all(
    [3, 50, 200, 7, 90].map((limit, n) => asked(alice, { runId: n % 2 ? more.far.runId : runId, limit }, "files.list")),
  );
  record(
    "several at once",
    together.map(({ seen }) => seen),
  );
  // The run goes on while its files are listed: what it does now is on the next listing.
  const page = await ask(alice, { runId, limit: 2 }, "before the run goes on");
  const waiting = (await daemon.call("inputs.list", { runId }, { as: alice.token })).result.inputs[0];
  const plays = { more: ["more.txt", "deep/more.txt"].map((path) => ({ write: join(hers.cwd, path) })) };
  writeFileSync(join(workspace, "plays.json"), JSON.stringify(plays));
  await daemon.call("inputs.answer", { requestId: waiting.id, optionId: "approve" }, { as: alice.token });
  const { timedOut } = await daemon.until("runs.get", { runId }, ({ run }) =>
    ["succeeded", "failed"].includes(run.status),
  );
  if (timedOut) throw new Error("the run does not go on");
  await ask(alice, { runId, limit: 200, cursor: page.nextCursor }, "after the run went on");
  await ask(alice, { runId, limit: 200 }, "a run that is over");

  // ---------------------------------------------------------------- a run that cannot be read

  const inputs = join(workspace, ".orrery/private-execution", `${his.runId}.inputs.json`);
  const log = storedLog(workspace, his.runId);
  const saved = readFileSync(inputs);
  const unread = async (named) => {
    for (const someone of [owner, bob]) await ask(someone, { runId: his.runId }, named);
  };
  writeFileSync(inputs, "{}");
  await unread("a run whose inputs say nothing");
  writeFileSync(inputs, saved, { mode: 0o600 });
  log.write(["nonsense"]);
  await unread("a run that says nonsense");
  log.remove();
  await unread("a run that is gone");
  log.write(log.lines);
  await unread("a run that is back");

  // ---------------------------------------------------------------- once it starts again

  await daemon.stop();
  for (const [named, options] of [
    ["only to read", { args: ["--read-only"] }],
    ["without the flag", { env: { ORRERY_INCUBATING: "" } }],
  ]) {
    daemon = await start(options);
    owner.token = daemon.token;
    for (const someone of [owner, alice, artifacts]) {
      const { methods } = await ask(someone, HELLO, `hello ${named}`, "hello");
      record(`a daemon ${named} lists files for ${someone.name}`, methods.includes("files.list"));
      await ask(someone, { runId, cursor: nextCursor }, `the cursor of a daemon before, ${named}`);
      await ask(someone, { runId }, `her run, ${named}`);
    }
    await daemon.stop();
  }
}
