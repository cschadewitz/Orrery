/**
 * Files in the folder that a run worked in, as a client on another machine reads them (`files.stat` and
 * `files.read` of a workspace ref, flag `remote-files`), on this machine and on SSH hosts: what is there, by every
 * way of writing its path, and what must not be served: whatever is outside, behind a link out or Orrery's own.
 * Then who may read them, what is written to the audit log, what a protected value does to them, which copy is
 * sent once a file changed, and files and folders that something swaps all the time while they are read.
 *
 * `ORRERY_COMPARE_SEED=<n>` makes up other paths, `PATHS=<n>` more of them.
 */
import { execFileSync, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import {
  chmodSync,
  existsSync,
  linkSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  statSync,
  symlinkSync,
  truncateSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { chance } from "../chance.mjs";
import { SSHD, startHosts } from "../ssh.mjs";
import { storedLog, storesOf } from "../stores.mjs";
import { needsLinux } from "../systems.mjs";

export const about = "files of a run's workspace: what is served, to whom, and that nothing outside it ever is";
export const env = { ORRERY_INCUBATING: "remote-files" };
export const programs = [SSHD];

const AGENT = fileURLToPath(new URL("../asking-agent.mjs", import.meta.url));
const COUNT = Number(process.env.PATHS ?? 150);
const HELLO = { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" };
const MIB = 1_048_576;
/** `FILE_MAX_BYTES`. */
const MOST = 256 * MIB;
/** `REFUSAL_STEP_MS`, less what a clock of milliseconds rounds away. */
const STEP_MS = 249;

const PHRASE = "sëcret-hunter2-value";
const OUTSIDE = "This is outside of the workspace.\n";
const PNG = Buffer.from("\x89PNG\r\n\x1a\n", "latin1");

const sha256 = (body) => createHash("sha256").update(body).digest("hex");
/** A hash in pairs: as one word it would be taken for one that is new on each run, and only be paired. */
const spelled = (hash) => hash.replace(/..(?=.)/g, "$&:");
const described = (base64) => {
  const body = Buffer.from(base64, "base64");
  return { size: body.length, sha256: spelled(sha256(body)), start: body.subarray(0, 60).toString("latin1") };
};
const legible = (value) =>
  JSON.parse(
    JSON.stringify(value ?? null, (key, inner) => {
      if (typeof inner !== "string") return inner;
      if (key === "contentHash" && /^[0-9a-f]{64}$/.test(inner)) return spelled(inner);
      return key === "data" ? described(inner) : inner;
    }),
  );
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// ------------------------------------------------------------------ the folders

/** What is in the workspace, by path. A link is `[target]`. */
const treeOf = (tree, outside) => ({
  "plain.txt": "A plain text.\n",
  "back.txt": "Back in.\n",
  ".hidden": "hidden",
  "notes.md": "# Notes\n",
  "data.json": '{"n":1}\n',
  "page.html": "<b>page</b>",
  "drawing.svg": "<svg xmlns='http://www.w3.org/2000/svg'/>",
  "script.sh": "#!/bin/sh\necho hello\n",
  Makefile: "all:\n",
  empty: "",
  "empty.png": "",
  "shot é.png": Buffer.concat([PNG, Buffer.alloc(300, 7)]),
  "SHOT.PNG": PNG,
  "lie.png": "<script>alert(1)</script>",
  "letters.txt": Buffer.from("caf\xe9\r\n", "latin1"),
  "nul.txt": "a\0b",
  "core.bin": Buffer.from([0, 1, 2, 255]),
  "movie.mp4": "no movie",
  "archive.tar.gz": Buffer.from([0x1f, 0x8b, 8]),
  "e\u0301clair.txt": "decomposed",
  "\u00e9clair.txt": "composed",
  "日本.txt": "日本",
  "photo\u202egpj.exe": "turned around",
  "two\u2028lines.txt": "separator",
  " lead": "a space first",
  "trail ": "a space last",
  trail: "no space last",
  "back\\slash.txt": "backslash",
  "100%.txt": "percent",
  "%2e%2e": "not decoded",
  "-rf": "an option",
  "~": "tilde",
  $HOME: "dollar",
  "*": "star",
  "a'b\"c`d.txt": "quotes",
  "...": "three dots",
  [`${"long".repeat(60)}.txt`]: "a long name",
  "src/main.ts": "export {};\n",
  "src/deep/er/x.yaml": "x: 1\n",
  "auth/credentials.json": "one's own file of that name",
  ".git/config": "[core]\n",
  "in-file": ["plain.txt"],
  "in-folder": ["src"],
  "in-absolute": [join(tree, "src/main.ts")],
  "in-chain": ["in-chain-2"],
  "in-chain-2": ["in-folder/deep/../main.ts"],
  "out-and-in": ["../tree/plain.txt"],
  "src/up": [".."],
  "src/up-file": ["../plain.txt"],
  "out-file": ["../outside/there.txt"],
  "out-absolute": [join(outside, "there.txt")],
  "out-folder": ["../outside"],
  "out-dangling": ["../outside/nothing"],
  "in-dangling": ["nothing"],
  "out-back": ["../outside/back"],
  "out-chain": ["src/out"],
  "src/out": ["../../outside/there.txt"],
  loop: ["loop"],
  "loop-2": ["src/loop-3"],
  "src/loop-3": ["../loop-2"],
  self: ["."],
  zeros: ["/dev/zero"],
  null: ["/dev/null"],
  "a-descriptor": ["/proc/self/fd/0"],
  "its-folder": ["/proc/self/cwd"],
  "its-root": ["/proc/self/root"],
});

function makeFolders(home) {
  const [tree, outside] = [join(home, "tree"), join(home, "outside")];
  for (const [path, body] of Object.entries(treeOf(tree, outside))) {
    mkdirSync(join(tree, path, ".."), { recursive: true });
    if (Array.isArray(body)) symlinkSync(body[0], join(tree, path));
    else writeFileSync(join(tree, path), body);
  }
  mkdirSync(join(tree, "empty-folder"));
  execFileSync("mkfifo", [join(tree, "fifo")]);
  mkdirSync(outside);
  writeFileSync(join(outside, "there.txt"), OUTSIDE);
  symlinkSync("../tree", join(outside, "back"));
  // Another name of a file outside is a file inside: nothing tells which name was first.
  linkSync(join(outside, "there.txt"), join(tree, "hard-link"));
  mkdirSync(join(home, "tree-2"));
  writeFileSync(join(home, "tree-2/plain.txt"), "A folder whose name begins alike.\n");
  symlinkSync("tree", join(home, "tree-link"));
  symlinkSync("nowhere", join(home, "tree-dangling"));
}

const PATHS = [
  ...["src", "src/", "empty-folder", ".", "./", "/", "..", "../", "./plain.txt", ".//plain.txt", "//plain.txt"],
  ...["plain.txt/", "plain.txt/.", "plain.txt/..", "plain.txt/x", "src/../plain.txt", "nothing/../plain.txt"],
  ...["src/./main.ts", "src//main.ts", "src/deep/../main.ts", "src/deep/../../plain.txt", "in-folder/main.ts"],
  ...["in-folder/../plain.txt", "in-folder/deep/er/x.yaml", "in-folder/up/plain.txt", "src/up/src/up/plain.txt"],
  ...["self/self/plain.txt", "self/../tree/plain.txt", "../tree/plain.txt", "../tree-2/plain.txt", "../tree-link"],
  ...["../outside/there.txt", "src/../../outside/there.txt", "../outside/nothing", "out-folder/there.txt"],
  ...["out-folder/nothing", "out-folder/back/plain.txt", "out-back/plain.txt", "out-folder/../tree/plain.txt"],
  ...["out-file/x", "loop/x", "zeros/x", "its-folder/orrery.config.yaml", "its-root/etc/passwd", "fifo", "fifo/x"],
  ...["/etc/passwd", "/etc/shadow", "/proc/self/environ", "/proc/self/mem", "/dev/zero", "/dev/stdin", "/no/such/file"],
  ...["PLAIN.TXT", "Plain.txt", "nothing", "nothing/at/all", "%2e%2e/outside/there.txt", "..%2foutside", "..\\outside"],
  ...["~/tree/plain.txt", "$HOME/tree/plain.txt", "$(id)", "`id`", "'", '"', "file:///etc/passwd", "C:\\x", "\\\\x\\y"],
  ...[
    "x".repeat(255),
    "x".repeat(256),
    "x/".repeat(2_047),
    "x".repeat(4_096),
    "é".repeat(4_096),
    `${"./".repeat(2_000)}plain.txt`,
  ],
  ...["\ufeffplain.txt", "plain.txt\u200b", "plain.txt ", " plain.txt", "\u00a0", "\ufffd", "\ud83d\ude00"],
];
/** What no path may hold, or is not one. */
const NO_PATHS = [
  ...[
    "",
    "a\0",
    "\0",
    "plain.txt\n",
    "\tplain.txt",
    "a\u007f",
    "a\u0085",
    "a\u009f",
    "\ud800",
    "a\udc00b",
    "\ude00\ud83d",
  ],
  ...["x".repeat(4_097), 7, null, undefined, ["plain.txt"], { path: "plain.txt" }, true],
];

const workflow = {
  id: "works",
  name: "Works",
  version: "1",
  inputSchema: { fields: { phrase: { type: "string", required: true, sensitive: true } } },
  start: "start",
  nodes: {
    start: { type: "start" },
    one: { type: "agent", agent: { id: "worker" }, prompt: "Please play nothing", completion: { maxFollowUps: 0 } },
    two: { type: "agent", agent: { id: "worker" }, prompt: "Please play nothing", completion: { maxFollowUps: 0 } },
    end: { type: "end", outcome: "success" },
  },
  edges: [
    { from: "start", to: "one" },
    { from: "one", to: "two" },
    { from: "two", to: "end" },
  ],
};

let hosts;

export async function prepare(workspace, home) {
  needsLinux("only there can a host show that what it opened is in the workspace");
  hosts = await startHosts(home);
  makeFolders(home);
  const inside = (path) => join(workspace, path);
  writeFileSync(inside("works.yaml"), JSON.stringify(workflow, undefined, 2));
  writeFileSync(inside("plays.json"), JSON.stringify({ nothing: [] }));
  writeFileSync(inside("orrery.permissions.json"), JSON.stringify({ version: 1, rules: [] }));
  writeFileSync(inside("mine.txt"), "Beside Orrery's own files.\n");
  linkSync(inside("orrery.config.yaml"), inside("config-too.txt"));
  linkSync(inside("orrery.permissions.json"), join(home, "tree/rules-too.txt"));
  symlinkSync("auth", inside("auth-link"));
  const worker = {
    id: "worker",
    name: "Works",
    type: "acp",
    command: process.execPath,
    args: [AGENT, inside("plays.json")],
    hostId: "local",
  };
  const config = inside("orrery.config.yaml");
  // Written into the same file, which has a second name.
  writeFileSync(
    config,
    readFileSync(config, "utf8")
      .replace(/^hosts:\n(?: .*\n)+/m, `hosts: ${JSON.stringify(hosts.hosts)}\n`)
      .replace(/^agents:\n/m, `agents:\n  - ${JSON.stringify(worker)}\n`)
      .replace(/^workflows:\n/m, `workflows:\n  - ${inside("works.yaml")}\n`),
  );
}

/** Where each run is said to have worked, and its two steps where they had folders of their own. */
const RUNS = (workspace, home) => {
  const tree = join(home, "tree");
  const worktree = { provider: "git-worktree", repo: workspace };
  return {
    tree: { run: { cwd: tree } },
    own: { run: {} },
    home: { run: { cwd: home } },
    root: { run: { cwd: "/" } },
    "with a slash": { run: { cwd: `${tree}/` } },
    "with dots": { run: { cwd: `${home}/tree-2/../tree/./` } },
    "in a part": { run: { cwd: `${tree}/src` } },
    "a link a person chose": { run: { cwd: `${tree}-link` } },
    "a link for a checkout": { run: { cwd: `${tree}-link`, ...worktree } },
    "a link that is the repository": { run: { cwd: `${tree}-link`, ...worktree, repo: `${tree}-link` } },
    "a checkout": { run: { cwd: tree, ...worktree } },
    "a file": { run: { cwd: `${tree}/plain.txt` } },
    "a pipe": { run: { cwd: `${tree}/fifo` } },
    "not there": { run: { cwd: join(home, "nowhere") } },
    "a link to nothing": { run: { cwd: `${tree}-dangling` } },
    "a relative folder": { run: { cwd: "tree" } },
    "a host that is not there": { run: { cwd: tree, hostId: "nowhere" } },
    box: { run: { cwd: tree, hostId: "box" } },
    "box, a link a person chose": { run: { cwd: `${tree}-link`, hostId: "box" } },
    "box, a link for a checkout": { run: { cwd: `${tree}-link`, hostId: "box", ...worktree } },
    "box, a file": { run: { cwd: `${tree}/plain.txt`, hostId: "box" } },
    "box, not there": { run: { cwd: join(home, "nowhere"), hostId: "box" } },
    "box, a relative folder": { run: { cwd: "tree", hostId: "box" } },
    bare: { run: { cwd: tree, hostId: "bare" } },
    gone: { run: { cwd: tree, hostId: "gone" } },
    "steps apart": {
      run: { cwd: tree },
      one: [{ cwd: `${tree}/src` }, { cwd: `${tree}-2` }],
      two: [{ hostId: "box" }],
    },
    "steps of links": {
      run: { cwd: `${tree}-link` },
      one: [{ cwd: `${tree}-link` }],
      two: [{ cwd: `${home}/tree-link/` }],
    },
    "steps without one": { run: { cwd: `${tree}-link` }, one: [], two: [{ cwd: tree }] },
  };
};

// ------------------------------------------------------------------ what the scenario does

export async function session(options) {
  const swapping = [];
  try {
    await play({ ...options, swapping });
  } finally {
    for (const child of swapping) child.kill("SIGKILL");
    await hosts.close();
    // Pipes and devices are nothing to read the contents of.
    rmSync(join(options.home, "tree"), { recursive: true, force: true });
  }
}

async function play({ start, cli, workspace, home, record, swapping }) {
  const tree = join(home, "tree");
  const at = (path) => join(tree, path);
  const { execution } = storesOf(workspace);
  const cache = join(home, ".cache/orrery/workspace-files");
  const audit = join(workspace, "auth/audit.jsonl");

  const issue = async (name, principal, ...options) => {
    const { token, credential } = JSON.parse(await cli(["auth", "issue", principal, ...options, "--json"]));
    return { name, token, id: credential.id };
  };
  const only = (...permissions) => permissions.flatMap((permission) => ["--permission", permission]);
  const client = (...options) => ["--preset", "client", ...options];
  const alice = await issue("alice", "alice", ...client());
  const bob = await issue("bob", "bob", ...client());
  const others = [
    await issue("alice's reader of files", "alice", ...client(...only("files.read"))),
    await issue("alice's reader of artifacts", "alice", ...client(...only("artifacts.read", "runs.read"))),
    await issue("alice's reader of both", "alice", ...client(...only("artifacts.read", "files.read"))),
    await issue("a viewer", "watcher", "--preset", "viewer"),
    await issue("a viewer of files", "watcher", "--preset", "viewer", ...only("files.read")),
    await issue("a warden", "warden", ...client("--runs-scope", "all")),
    await issue("one of another workflow", "alice", ...client("--workflow-scope", "bootstrap")),
    await issue("an operator", "olga", "--preset", "operator"),
    await issue("a second owner", "second-owner", "--preset", "owner"),
  ];

  let daemon = await start();
  const owner = { name: "the owner", token: daemon.token };
  const nobody = { name: "nobody" };
  const everyone = [owner, alice, bob, ...others, { name: "a stranger", token: "none" }, nobody];

  // ---------------------------------------------------------------- runs, and where they are said to have worked

  const runs = {};
  const works = async (named, someone, phrase = PHRASE) => {
    const { result } = await daemon.call(
      "runs.start",
      { workflowId: "works", vars: { phrase } },
      { as: someone.token },
    );
    const { runId } = result;
    await daemon.until("runs.get", { runId }, ({ run }) => ["failed", "succeeded"].includes(run.status));
    runs[named] = { runId, steps: {} };
  };
  const wanted = RUNS(workspace, home);
  for (const named of Object.keys(wanted)) await works(named, alice);
  await works("bob's", bob);
  wanted["bob's"] = { run: { cwd: tree } };
  await daemon.stop();
  for (const [named, { run, ...opened }] of Object.entries(wanted)) {
    const { runId, steps } = runs[named];
    const log = storedLog(workspace, runId);
    const events = log.lines.map((line) => JSON.parse(line));
    for (const { type, payload } of events) if (type === "step.started") steps[payload.nodeId] = payload.stepRunId;
    log.write(
      events.flatMap((event) => {
        const { type, payload } = event;
        const { executionPayloadRef: _, ...bare } = event;
        if (type === "run.created")
          return JSON.stringify({ ...bare, payload: { ...payload, workspace: { ...payload.workspace, ...run } } });
        const node = Object.keys(steps).find((node) => steps[node] === payload.stepRunId);
        if (type !== "agent.session.opened") return JSON.stringify(event);
        const cwd = run.cwd ?? workspace;
        // Every one that is not said to be elsewhere is where the run is.
        const all = opened[node] ?? [{}];
        return all.map((more) => JSON.stringify({ ...bare, payload: { ...payload, cwd, ...run, ...more } }));
      }),
    );
  }
  daemon = await start();
  owner.token = daemon.token;

  // ---------------------------------------------------------------- to ask

  const ref = (run, path, more) => ({ kind: "workspace", runId: runs[run]?.runId ?? run, path, ...more });
  const post = async (someone, method, params) => {
    const began = performance.now();
    const { status, body } = await daemon.exchange({
      headers: {
        "content-type": "application/json",
        ...(someone.token && { authorization: `Bearer ${someone.token}` }),
      },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    const early = body?.error?.code === "FILE_NOT_FOUND" && performance.now() - began < STEP_MS;
    return { status, body, early };
  };
  const noted = (step, { status, body, early }) => record(step, legible({ status, body, ...(early && { early }) }));
  const shown = (value) => {
    const text = typeof value === "string" ? JSON.stringify(value) : (JSON.stringify(value) ?? "nothing");
    return text.length > 120 ? `${text.slice(0, 60)}… (${text.length})` : text;
  };
  const ask = async (someone, method, params, named = shown(params)) => {
    const answer = await post(someone, method, params);
    noted(`${method} ${named} as ${someone.name}`, answer);
    return answer.body ?? {};
  };
  const stat = async (run, path, someone = alice, more) =>
    (await ask(someone, "files.stat", { ref: ref(run, path, more) }, `${run}: ${shown(path)}`)).result?.file;
  const piece = (file, offset, length, someone = alice, named = shown(file.ref.path)) =>
    ask(
      someone,
      "files.read",
      { ref: file.ref, contentHash: file.contentHash, offset, length },
      `${named} from ${offset}, ${length}`,
    );
  /** Many questions of `[named, someone, method, params]`, some at a time, recorded in their order. */
  const askAll = async (questions, width = 16) => {
    const answers = [];
    for (let i = 0; i < questions.length; i += width)
      answers.push(
        ...(await Promise.all(
          questions.slice(i, i + width).map(([, someone, method, params]) => post(someone, method, params)),
        )),
      );
    questions.forEach(([named, someone, method], i) => noted(`${method} ${named} as ${someone.name}`, answers[i]));
    return answers.map(({ body }) => body ?? {});
  };
  /** Each path described and read: with the hash it is described with, or that of what is outside. */
  const explore = async (run, paths, someone = alice, more) => {
    const named = paths.map((path) => `${run}: ${shown(path)}${more ? ` ${Object.keys(more)}` : ""}`);
    const found = await askAll(
      paths.map((path, i) => [named[i], someone, "files.stat", { ref: ref(run, path, more) }]),
    );
    await askAll(
      paths.map((path, i) => {
        const contentHash = found[i].result?.file?.contentHash ?? sha256(OUTSIDE);
        return [named[i], someone, "files.read", { ref: ref(run, path, more), contentHash, offset: 0, length: 4_000 }];
      }),
    );
    return found;
  };

  // ---------------------------------------------------------------- every path

  const made = Object.keys(treeOf(tree, ""));
  const { below, one } = chance();
  const PARTS = [
    ...["..", "..", "..", ".", "", "src", "deep", "er", "x.yaml", "main.ts", "plain.txt", "in-folder", "out-folder"],
    ...["self", "up", "tree", "tree", "tree-link", "outside", "there.txt", "back", "out-back", "loop", "nothing"],
    ...["hard-link", "home", "workspace", "auth", "credentials.json", "its-folder", "fifo"],
  ];
  const random = Array.from({ length: COUNT }, () => {
    const parts = Array.from({ length: 1 + below(7) }, () => one(PARTS));
    return one(["", "", "", "./", "/", `${tree}/`, `${home}/`, `${workspace}/`]) + parts.join("/") || ".";
  });
  const absolute = [
    ...["plain.txt", "src/main.ts", "out-file", "../outside/there.txt", "nothing", "", ".", "in-folder/main.ts"].map(
      at,
    ),
    ...[`${tree}/`, `/${tree}/plain.txt`, `${tree}-link/plain.txt`, `${tree}-2/plain.txt`, `${home}/./tree/plain.txt`],
    ...[`${home}/tree-2/../tree/plain.txt`, `${home}/outside/back/plain.txt`],
  ];
  for (const run of ["tree", "box"]) await explore(run, [...made, "hard-link", "rules-too.txt", ...PATHS, ...absolute]);
  for (const run of ["tree", "box"]) await explore(run, random);

  /** Those that tell one folder from another. */
  const FEW = [
    ...["plain.txt", "src/main.ts", "main.ts", "../plain.txt", "out-file", "../outside/there.txt", "nothing", ".", ""],
    ...["tree/plain.txt", at("plain.txt").slice(1), at("plain.txt"), `${tree}-link/plain.txt`, "/", "x.yaml"],
  ];
  for (const run of Object.keys(wanted)) await explore(run, FEW.filter(Boolean), owner);
  const steps = [{ stepRunId: "nothing" }, { stepRunId: "constructor" }, { stepRunId: "__proto__" }];
  for (const run of ["tree", "steps apart", "steps of links", "steps without one", "a checkout", "not there"]) {
    for (const stepRunId of Object.values(runs[run].steps))
      await explore(run, FEW.filter(Boolean), alice, { stepRunId });
    for (const more of steps) await explore(run, ["plain.txt", "nothing"], alice, more);
  }

  // Orrery's own, by every name.
  const mine = (dir, prefix = "") =>
    readdirSync(join(workspace, dir))
      .filter((name) => !/^\d|^\.store|lock/.test(name))
      .map((name) => `${prefix}${dir}/${name}`);
  const its = [
    ...["mine.txt", "works.yaml", "orrery.config.yaml", "orrery.permissions.json", "config-too.txt", "auth", ".orrery"],
    ...[
      "auth/",
      "auth/nothing",
      ".orrery/nothing",
      "ORRERY.CONFIG.YAML",
      "Auth/credentials.json",
      "./auth/audit.jsonl",
    ],
    ...["auth-link/credentials.json", "auth-link/audit.jsonl", "auth-link", "templates/../auth/credentials.json"],
    ...mine("auth"),
    `.orrery/runs/${runs.tree.runId}.jsonl`,
  ];
  const named = (path) => path.replace(runs.tree.runId, "<run>");
  for (const [run, prefix] of [
    ["own", ""],
    ["home", "../workspace/"],
    ["root", `${workspace.slice(1)}/`],
  ])
    await askAll(
      its.map((path) => [`${run}: ${named(prefix + path)}`, alice, "files.stat", { ref: ref(run, prefix + path) }]),
    );

  // ---------------------------------------------------------------- the copies

  /** The copies there are, by what is in them. */
  const copies = () =>
    existsSync(cache)
      ? readdirSync(cache).map((folder) => ({
          folder: spelled(folder),
          mode: (statSync(join(cache, folder)).mode & 0o7777).toString(8),
          files: readdirSync(join(cache, folder))
            .sort()
            .map((name) => {
              const { mode, size } = statSync(join(cache, folder, name));
              return `${/^[0-9a-f]{64}$/.test(name) ? spelled(name) : name} ${(mode & 0o7777).toString(8)} ${size}`;
            }),
        }))
      : "none";
  record("the copies after many files", copies());
  const [folder] = readdirSync(cache);
  const copyOf = (body) => join(cache, folder, sha256(body));
  const inCache = `.cache/orrery/workspace-files/${folder}`;
  linkSync(copyOf("A plain text.\n"), join(home, "tree/copy-too.txt"));
  await explore(
    "home",
    [`${inCache}/${sha256("A plain text.\n")}`, inCache, ".cache/orrery", "tree/copy-too.txt"],
    owner,
  );
  await explore("box", ["copy-too.txt"]);
  unlinkSync(join(home, "tree/copy-too.txt"));

  // ---------------------------------------------------------------- what is no request for one

  for (const path of NO_PATHS) await ask(alice, "files.stat", { ref: ref("tree", path) }, `of ${shown(path)}`);
  const good = ref("tree", "plain.txt");
  for (const other of [
    ...[
      { ...good, more: 1 },
      { ...good, kind: "Workspace" },
      { ...good, runId: "" },
      { ...good, runId: 7 },
    ],
    ...[{ ...good, stepRunId: "" }, { ...good, stepRunId: null }, { ...good, stepRunId: 7 }, { kind: "workspace" }],
    ...[
      { kind: "workspace", path: "plain.txt" },
      { ...good, kind: undefined },
      { ...good, kind: "artifact" },
    ],
    ...[
      { ...good, artifactId: "x" },
      { ...good, kind: "media", mediaId: "x" },
      { ...good, hostId: "box" },
    ],
  ])
    for (const someone of [alice, others[1], nobody]) {
      await ask(someone, "files.stat", { ref: other }, `of ${shown({ ...other, runId: other.runId && "…" })}`);
      await ask(someone, "files.read", { ref: other }, `of ${shown({ ...other, runId: other.runId && "…" })}`);
    }
  const plain = await stat("tree", "plain.txt");
  for (const [offset, length] of [
    ...[0, 1, plain.size - 1, plain.size, plain.size + 1, Number.MAX_SAFE_INTEGER, -1, 0.5].map((from) => [from, 5]),
    ...[1, MIB, MIB + 1, 0, -1].map((most) => [0, most]),
  ])
    await piece(plain, offset, length);
  for (const contentHash of ["0".repeat(64), "", plain.contentHash.toUpperCase()])
    await piece({ ...plain, contentHash }, 0, 8);

  // ---------------------------------------------------------------- who may read

  for (const someone of everyone) {
    const { result } = await ask(someone, "hello", HELLO, "");
    record(
      `${someone.name} is told of files`,
      result?.methods?.filter((method) => method.startsWith("files.")) ?? null,
    );
    const asked = ["tree", "bob's", "own", "box", "not there", "gone", "run_nothing", "../runs", "__proto__"].flatMap(
      (run) => ["plain.txt", "nothing"].map((path) => [`${run}: ${path}`, { ref: ref(run, path) }]),
    );
    await askAll(asked.map(([named, params]) => [named, someone, "files.stat", params]));
    const read = { contentHash: plain.contentHash, offset: 0, length: 8 };
    await askAll(asked.map(([named, params]) => [named, someone, "files.read", { ...params, ...read }]));
  }
  for (const runId of [
    "a/b",
    "x".repeat(128),
    "x".repeat(129),
    `${runs.tree.runId}\u200b`,
    ` ${runs.tree.runId}`,
    "run",
  ])
    await ask(owner, "files.stat", { ref: { ...good, runId } }, `of the run ${shown(named(runId))}`);

  // As somebody may have written it into the file by hand.
  const credentials = join(workspace, "auth/credentials.json");
  const were = readFileSync(credentials);
  for (const [said, change] of [
    ["nothing", { filePermissions: [] }],
    ["twice", { filePermissions: ["files.read", "files.read"] }],
    ["another", { filePermissions: ["files.write"] }],
    ["one and another", { filePermissions: ["files.read", "runs.read"] }],
    ["no list", { filePermissions: "files.read" }],
    ["null", { filePermissions: null }],
    ["it among the others", { filePermissions: undefined, permissions: ["runs.read", "files.read"] }],
  ]) {
    const file = JSON.parse(were);
    Object.assign(
      file.credentials.find(({ id }) => id === alice.id),
      change,
    );
    writeFileSync(credentials, JSON.stringify(file));
    await wait(50);
    for (const someone of [alice, bob]) {
      await ask(someone, "files.stat", { ref: good }, `with ${said}`);
      await ask(someone, "runs.get", { runId: runs.tree.runId }, `with ${said}`);
    }
  }
  writeFileSync(credentials, were);
  await wait(50);
  await stat("tree", "plain.txt");

  // ---------------------------------------------------------------- what a run protects

  for (const run of ["tree", "box"]) {
    const files = {
      "secret.md": `token ${PHRASE} end, ${PHRASE}\n`,
      "secret.bin": Buffer.concat([Buffer.from([0, 1]), Buffer.from(PHRASE)]),
      "secret.png": Buffer.concat([PNG, Buffer.from(PHRASE)]),
      [`${PHRASE}.txt`]: "named",
      [`${PHRASE}/${PHRASE}`]: `in ${PHRASE}`,
      "later.txt": "password: opensesame\n",
      "later.bin": Buffer.concat([Buffer.from([0]), Buffer.from("opensesame")]),
    };
    mkdirSync(at(PHRASE), { recursive: true });
    for (const [path, body] of Object.entries(files)) writeFileSync(at(path), body);
    await explore(run, [...Object.keys(files), `${PHRASE}/nothing`, `../${PHRASE}`, PHRASE]);
    const before = await stat(run, "later.txt");
    const binary = await stat(run, "later.bin");
    await piece(before, 0, 9);
    await execution.addSensitivity(runs[run].runId, {
      sensitiveNames: [],
      secrets: ["opensesame", { a: ["plain text"] }],
    });
    for (const file of [before, binary, plain])
      await piece({ ...file, ref: { ...file.ref, runId: runs[run].runId } }, 0, 9);
    await explore(run, ["later.txt", "later.bin", "plain.txt", "notes.md"]);
  }

  // ---------------------------------------------------------------- a file that changes

  for (const run of ["tree", "box"]) {
    const big = (letter) => Buffer.alloc(2 * MIB + 5, letter);
    writeFileSync(at("log.txt"), big("A"));
    const first = await stat(run, "log.txt");
    await piece(first, 0, MIB);
    writeFileSync(at("log.txt"), big("B"));
    await piece(first, MIB, MIB);
    // By another way to write its path nobody was given that version.
    await piece({ ...first, ref: { ...first.ref, path: "./log.txt" } }, MIB, MIB);
    await piece({ ...first, ref: { ...first.ref, runId: runs[run === "box" ? "tree" : "box"].runId } }, MIB, MIB);
    const second = await stat(run, "log.txt");
    for (const file of [first, second]) await piece(file, 2 * MIB, MIB);
    writeFileSync(at("log-2.txt"), big("C"));
    renameSync(at("log-2.txt"), at("log.txt"));
    await piece(second, 0, 5);
    await piece({ ...second, contentHash: sha256(big("C")) }, 0, 5);
    unlinkSync(at("log.txt"));
    for (const file of [first, second]) await piece(file, 0, 5);
    await stat(run, "log.txt");
    symlinkSync("../outside/there.txt", at("log.txt"));
    await piece(first, 0, 5);
    await piece({ ...first, contentHash: sha256(OUTSIDE) }, 0, 5);
    await stat(run, "log.txt");
    unlinkSync(at("log.txt"));
    // Sixteen versions of a file are remembered.
    const versions = [];
    for (let i = 0; i < 18; i++) {
      writeFileSync(at("log.txt"), `version ${i}`);
      versions.push(await stat(run, "log.txt"));
    }
    for (const file of versions) await piece(file, 0, 20);
    unlinkSync(at("log.txt"));
    for (const file of versions) await piece(file, 0, 20);
  }

  // ---------------------------------------------------------------- a copy that something changes

  const kept = "What is kept of it.\n";
  writeFileSync(at("kept.txt"), kept);
  const copy = copyOf(kept);
  for (const [said, tamper] of [
    ["is there", () => {}],
    ["is away", () => rmSync(copy)],
    ["is cut short", () => truncateSync(copy, 3)],
    ["says something else", () => writeFileSync(copy, "What someone writes.")],
    ["says more", () => writeFileSync(copy, `${kept}${kept}`)],
    ["is a link out", () => (rmSync(copy), symlinkSync(join(home, "outside/there.txt"), copy))],
    ["is a folder", () => (rmSync(copy), mkdirSync(copy))],
    ["is for everybody", () => chmodSync(copy, 0o644)],
    ["is in an open folder", () => chmodSync(join(cache, folder), 0o755)],
    ["is in a folder that is away", () => rmSync(join(cache, folder), { recursive: true })],
    [
      "is in a folder that is a link",
      () => {
        renameSync(join(cache, folder), join(home, "moved"));
        symlinkSync(join(home, "moved"), join(cache, folder));
      },
    ],
  ]) {
    const file = await stat("tree", "kept.txt");
    if (existsSync(copy)) tamper();
    if (file) await piece(file, 0, 8);
    // With another value to look for, what is sent is made from the copy again.
    await execution.addSensitivity(runs.tree.runId, { sensitiveNames: [], secrets: [`a copy that ${said}`] });
    if (file) await piece(file, 0, 8);
    await stat("tree", "kept.txt");
    if (file) await piece(file, 8, 80);
    record(`a copy that ${said}`, copies());
    rmSync(copy, { recursive: true, force: true });
    if (existsSync(join(home, "moved"))) {
      rmSync(join(cache, folder));
      renameSync(join(home, "moved"), join(cache, folder));
    }
    if (existsSync(join(cache, folder))) chmodSync(join(cache, folder), 0o700);
  }

  // ---------------------------------------------------------------- the largest

  for (const size of [MOST + 1, MOST]) {
    writeFileSync(at("large"), "");
    truncateSync(at("large"), size);
    const file = await stat("tree", "large");
    if (file) for (const offset of [0, size - 5, size]) await piece(file, offset, MIB);
    if (size > MOST) await stat("box", "large");
  }
  unlinkSync(at("large"));

  // ---------------------------------------------------------------- what is swapped while it is read

  mkdirSync(at("swing"));
  writeFileSync(at("swing/there.txt"), "Inside.\n");
  writeFileSync(at("either"), "Inside.\n");
  const uniform = (i) => Buffer.alloc(MIB, String(i));
  writeFileSync(at("busy"), uniform(0));
  const script = `
    const fs = require("node:fs");
    process.chdir(${JSON.stringify(tree)});
    fs.symlinkSync("../outside", "swing-out");
    const busy = fs.openSync("busy", "r+");
    const still = new Int32Array(new SharedArrayBuffer(4));
    for (let i = 0; ; i++) {
      fs.symlinkSync("../outside/there.txt", "either-2");
      fs.renameSync("either-2", "either");
      fs.renameSync("swing", "swing-in");
      fs.renameSync("swing-out", "swing");
      // A rest now and then, either way round, or no file would stay the same for as long as a copy takes.
      if (i % 200 === 0) Atomics.wait(still, 0, 0, 30);
      if (i % 1000 === 0) fs.writeSync(busy, Buffer.alloc(${MIB}, String(i / 1000 % 10)), 0, ${MIB}, 0);
      fs.writeFileSync("either-2", "Inside.\\n");
      fs.renameSync("either-2", "either");
      fs.renameSync("swing", "swing-out");
      fs.renameSync("swing-in", "swing");
      if (i % 200 === 100) Atomics.wait(still, 0, 0, 30);
    }`;
  const child = spawn(process.execPath, ["-e", script], { stdio: "ignore" });
  swapping.push(child);
  const allowed = {
    either: [sha256("Inside.\n")],
    "swing/there.txt": [sha256("Inside.\n")],
    busy: Array.from({ length: 10 }, (_, i) => sha256(uniform(i))),
  };
  for (const run of ["tree", "box"])
    for (const [path, hashes] of Object.entries(allowed)) {
      const answers = [];
      for (let i = 0; i < 12; i++)
        answers.push(
          ...(await Promise.all(Array.from({ length: 16 }, () => post(alice, "files.stat", { ref: ref(run, path) })))),
        );
      const served = answers.flatMap(({ body }) => body.result?.file?.contentHash ?? []);
      const errors = new Set(answers.flatMap(({ body }) => body.error?.code ?? []));
      record(`${run}: ${path} while it is swapped`, {
        // How often is a matter of the moment.
        answers: answers.length,
        served: served.length > 0,
        other: served.filter((hash) => !hashes.includes(hash)).map(spelled),
        errors: [...errors].filter((code) => !["FILE_NOT_FOUND", "FILE_CHANGED"].includes(code)),
        early: answers.filter(({ early }) => early).length,
      });
    }
  child.kill("SIGKILL");
  await new Promise((resolve) => ((child.exitCode ?? child.signalCode) ? resolve() : child.once("exit", resolve)));

  // ---------------------------------------------------------------- over a socket

  // Its copy went with the folder. Two that miss it at once are a matter of speed.
  await stat("tree", "plain.txt");
  const socket = await daemon.socket("alice's socket", { headers: { authorization: `Bearer ${alice.token}` } });
  const asked = [
    ["files.stat", { ref: good }],
    ["files.read", { ref: good, contentHash: plain.contentHash, offset: 2, length: 5 }],
    ["files.stat", { ref: ref("tree", "out-file") }],
    ["files.stat", { ref: ref("bob's", "plain.txt") }],
    ["files.stat", { ref: ref("box", "src/main.ts") }],
    ["files.stat", { ref: 7 }],
  ];
  const answers = await Promise.all(asked.map(([method, params], i) => socket.request(i + 1, method, params)));
  answers.forEach((answer, i) => record(`${asked[i][0]} ${i} on a socket`, legible(answer)));
  socket.close();
  await cli(["auth", "revoke", alice.id]);
  await piece(plain, 0, 8);

  // ---------------------------------------------------------------- after a restart, and for others

  record("the copies at the end", existsSync(join(cache, folder)));
  await daemon.stop();
  for (const [said, options] of [
    ["once more", {}],
    ["only to read", { args: ["--read-only"] }],
    ["that knows nobody", { args: ["--unauthenticated-loopback"] }],
    ["without the flag", { env: { ORRERY_INCUBATING: "" } }],
    ["with the flag among the experimental", { env: { ORRERY_INCUBATING: "", ORRERY_EXPERIMENTAL: "remote-files" } }],
  ]) {
    daemon = await start(options);
    record("a daemon", said);
    for (
      let left = 100;
      left > 0 && existsSync(join(cache, folder)) && readdirSync(join(cache, folder)).length > 0;
      left--
    )
      await wait(50);
    record("its copies", copies());
    owner.token = daemon.token;
    for (const someone of [owner, bob, others[0], others[5], nobody]) {
      const { result } = await ask(someone, "hello", HELLO, said);
      record(`its methods for ${someone.name}`, result?.methods ?? null);
      for (const run of ["bob's", "tree"])
        for (const path of ["plain.txt", "nothing"]) {
          const file = await stat(run, path, someone);
          await piece(file ?? { ref: ref(run, path), contentHash: plain.contentHash }, 0, 8, someone);
        }
      await ask(someone, "files.stat", { ref: { kind: "artifact", artifactId: "none" } });
    }
    await daemon.stop();
  }

  // ---------------------------------------------------------------- what was written down of it

  const runNames = new Map(Object.entries(runs).map(([name, { runId }]) => [runId, name]));
  const names = new Map([alice, bob, ...others].map(({ id, name }) => [id, name]));
  const written = readFileSync(audit, "utf8")
    .trimEnd()
    .split("\n")
    .map((line) => JSON.parse(line))
    .filter(
      ({ operation, target }) => operation?.startsWith("files.") && !/^(either|swing|busy)/.test(target?.path ?? ""),
    )
    .map(({ at: _, target, actor, ...line }) => ({
      ...line,
      actor: names.get(actor?.credential) ?? actor?.kind ?? null,
      target: target && {
        ...target,
        ...(target.runId && { runId: runNames.get(target.runId) ?? named(target.runId) }),
        ...(target.path && { path: named(target.path) }),
        ...(target.stepRunId && {
          stepRunId:
            Object.values(runs)
              .flatMap(({ steps }) => Object.entries(steps))
              .find(([, id]) => id === target.stepRunId)?.[0] ?? target.stepRunId,
        }),
      },
    }));
  // Many were asked at once, so their order is a matter of speed.
  const sorted = written.map((line) => legible(line)).map((line) => [JSON.stringify(sortKeys(line)), line]);
  sorted.sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
  record("how many lines the audit log has of files", sorted.length);
  for (const [, line] of sorted) record("in the audit log", line);
}

const sortKeys = (value) =>
  value && typeof value === "object" && !Array.isArray(value)
    ? Object.fromEntries(
        Object.keys(value)
          .sort()
          .map((key) => [key, sortKeys(value[key])]),
      )
    : value;
