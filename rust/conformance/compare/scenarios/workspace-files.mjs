/**
 * Files in the folders that runs work in, as a client on another machine reads them (`files.stat` and
 * `files.read` with a workspace ref, flag `remote-files`): every kind of file, name and way to spell a path, links
 * and Orrery's own files, who may read, what a protected value does, and what is answered once a file or its copy
 * changed between two pieces; and what somebody is told who has a version already (`knownHash`). Then the
 * folder of a step, of another machine, and one that is not there.
 *
 * Such files are sent on Linux only (#2539). On another system every one of these questions is refused, which is asked
 * there of a few plain files: most of the names above are no names there.
 *
 * A refusal is given a quarter of a second after the call at the earliest, so most of the time goes there.
 * `ORRERY_COMPARE_SEED=<n>` makes up other files, `FILES=<n>` more of them.
 */
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  chmodSync,
  copyFileSync,
  existsSync,
  linkSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  symlinkSync,
  truncateSync,
  utimesSync,
  writeFileSync,
} from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { workflowOf } from "../agents.mjs";
import { chance } from "../chance.mjs";
import { SSHD, startHosts } from "../ssh.mjs";
import { storedLog, storesOf } from "../stores.mjs";

export const about =
  "files in the folders runs work in: which are sent, to whom, in which version, and what is withheld";
export const env = { ORRERY_INCUBATING: "remote-files" };

const AGENT = fileURLToPath(new URL("../asking-agent.mjs", import.meta.url));
const COUNT = Number(process.env.FILES ?? 40);
const HELLO = { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" };
const MIB = 1_048_576;
/** `FILE_MAX_BYTES`. */
const MOST = 256 * MIB;

const PHRASE = "sëcret-hunter2-value";
const latin = (text) => Buffer.from(text, "latin1");
const PNG = latin("\x89PNG\r\n\x1a\n");
const PICTURE = Buffer.concat([PNG, Buffer.alloc(4_000, "\x00\xffpixels")]);

const sha256 = (body) => createHash("sha256").update(body).digest("hex");
/** A hash in pairs: as one word it would be taken for one that is new on each run, and only be paired. */
const spelled = (hash) => hash.replace(/..(?=.)/g, "$&:");
const legible = (value) =>
  JSON.parse(
    JSON.stringify(value, (key, inner) => {
      if (typeof inner !== "string") return inner;
      if (key === "contentHash" && /^[0-9a-f]{64}$/.test(inner)) return spelled(inner);
      if (key !== "data") return inner;
      const body = Buffer.from(inner, "base64");
      return {
        size: body.length,
        plain: body.toString("base64") === inner,
        sha256: spelled(sha256(body)),
        start: body.subarray(0, 40).toString("latin1"),
      };
    }),
  );

// ------------------------------------------------------------------ what is in a folder

/** Files by their path, which are served or not for what they are. */
const FILES = {
  "main.rs": 'fn main() { println!("héllo"); }\n',
  "notes.md": `# Notes\n\nThe phrase is ${PHRASE}, she said: ${PHRASE}!\n`,
  "data.json": `{"phrase":"${PHRASE}","n":1}\n`,
  [`${PHRASE}.txt`]: "Its name is protected.",
  "table.csv": "a,b\n1,2\n",
  "page.html": "<h1>Hi</h1><script>alert(1)</script>",
  "drawing.svg": "<svg xmlns='http://www.w3.org/2000/svg'/>",
  empty: "",
  Makefile: "all:\n\techo hi\n",
  ".hidden": "dotted",
  ".env": `KEY=${PHRASE}\n`,
  "shot.png": PICTURE,
  "SHOT.PNG": PICTURE,
  "shot.jpeg": PICTURE,
  "spill.png": Buffer.concat([PICTURE, Buffer.from(PHRASE)]),
  "lie.png": "<script>alert(1)</script>",
  "picture.txt": PICTURE,
  "report.pdf": "%PDF-1.7\n",
  "sound.mp3": latin("ID3\x04\x00\x07\x07"),
  "sound.ogg": latin("OggS\x00\x02"),
  "movie.webm": "no movie",
  "letters.txt": latin("caf\xe9\r\n"),
  "zero.txt": "a\0b",
  "marked.txt": "\ufeffmarked",
  "archive.tar.gz": latin("\x1f\x8b\x08\x00"),
  "deep/er/and/deeper/file.yaml": "deep: true\n",
  "deep/orrery.config.yaml": "version: 1\n",
  "deep/.orrery/index.json": "{}",
  "ünï/日本語 😀.txt": "umlauts",
  "e\u0301clair.txt": "two characters",
  "\u00e9clair.txt": "one character",
  " spaced  out .txt": "spaces",
  "-dash": "dash",
  "quote'\"$HOME`id`*?[a].txt": "for a shell",
  "back\\slash.txt": "one name",
  "photo\u202egpj.exe": "turned around",
  "trailing.": "dot",
  "...": "three",
  "con.txt": "a device elsewhere",
  [`${"n".repeat(251)}.txt`]: "a long name",
  "~": "home",
};
/** Whether files of a workspace are sent here at all. */
const SENT = process.platform === "linux";
const PLAIN = ["main.rs", "notes.md", "shot.png", "deep/er/and/deeper/file.yaml"];
/** Links in the folder `src`, and what they say. */
const LINKS = {
  "to-file": "main.rs",
  "to-folder": "deep",
  "to-link": "to-file",
  "to-itself": "to-itself",
  "to-nothing": "nothing",
  "to-parent": "..",
  "to-config": "../orrery.config.yaml",
  "to-store": "../.orrery",
  "to-passwd": "/etc/passwd",
  "to-root": "/",
  "to-device": "/dev/null",
  "to-zeros": "/dev/zero",
  "to-process": "/proc/self/environ",
};
/** Paths that spell a file in another way, or none. */
const SPELLED = [
  ...[".", "..", "/", "./src/main.rs", "src//main.rs", "src/./main.rs", "src/deep/../main.rs", "src/main.rs/"],
  ...["src/main.rs/.", "src/main.rs/..", "src/nothing/../main.rs", "src/to-folder/../main.rs", "SRC/main.rs"],
  ...[
    "src/to-folder/er/and/deeper/file.yaml",
    "src/to-link/more",
    "src/to-parent/README.md",
    "src/to-parent/src/main.rs",
  ],
  ...["src/to-store/index.json", "src/to-parent/orrery.config.yaml", "src/to-root/etc/passwd", "src/to-parent/../x"],
  ...["../outside.txt", "src/../../outside.txt", "/etc/passwd", "etc/passwd", "src", "src/", "src/deep", "nothing"],
  ...["nothing/at/all", "src\\main.rs", "C:\\Windows\\win.ini", "~/main.rs", "$HOME", "file:///etc/passwd", "%2e%2e"],
  ...[
    "src/main.rs ",
    " src/main.rs",
    "src/main.r",
    "constructor",
    "__proto__",
    `${"d/".repeat(500)}x`,
    "y".repeat(300),
  ],
  ...["\ud800", "src/\ufffd.txt", "src/pipe"],
];
/** Orrery's own files, and names like theirs. */
const OWN = [
  ...["orrery.config.yaml", "./orrery.config.yaml", "ORRERY.config.yaml", "auth/audit.jsonl", "auth/credentials.json"],
  ...["auth/local-client.token", "auth", "auth/nothing", ".orrery/index.json", ".orrery", ".orrery/nothing"],
  ...["second-name.yaml", "src/deep/orrery.config.yaml", "src/deep/.orrery/index.json", "demo-playbook.yaml"],
  ...["README.md", "works.yaml", "plays.json"],
];

function fill(folder) {
  for (const [path, body] of Object.entries(FILES)) {
    if (!SENT && !PLAIN.includes(path)) continue;
    mkdirSync(dirname(join(folder, path)), { recursive: true });
    writeFileSync(join(folder, path), body);
  }
  if (SENT) writeFileSync(noText(folder), "no text");
}
/** A name that is no text. */
const noText = (folder) => Buffer.concat([Buffer.from(`${folder}/`), latin("\xff.txt")]);

const agentStep = { type: "agent", agent: { id: "maker" }, completion: { maxFollowUps: 0, maxAttempts: 1 } };
let hosts;

export async function prepare(workspace, home) {
  hosts = SENT && existsSync(SSHD) ? await startHosts(home) : undefined;
  const inside = (path) => join(workspace, path);
  mkdirSync(inside("src"));
  fill(inside("src"));
  if (SENT) {
    for (const [name, target] of Object.entries(LINKS)) symlinkSync(target, inside(`src/${name}`));
    linkSync(inside("orrery.config.yaml"), inside("second-name.yaml"));
    writeFileSync(join(workspace, "..", "outside.txt"), "outside");
    for (const place of ["apart", "far"]) {
      mkdirSync(join(home, place, "src"), { recursive: true });
      fill(join(home, place, "src"));
      writeFileSync(join(home, place, "where.txt"), `This is ${place}.\n`);
      symlinkSync("../where.txt", join(home, place, "src/to-top"));
      symlinkSync("/etc/passwd", join(home, place, "src/to-passwd"));
    }
    symlinkSync("apart", join(home, "linked"));
  }

  const definition = {
    ...workflowOf("works", {
      ...{ one: { ...agentStep, prompt: "Please play nothing" }, two: { ...agentStep, prompt: "Please play nothing" } },
      ...{
        three: { ...agentStep, prompt: "Please play nothing" },
        four: { ...agentStep, prompt: "Please play nothing" },
      },
      ask: { type: "gate", question: "Good?", options: [{ id: "approve", label: "Yes" }] },
    }),
    inputSchema: { fields: { phrase: { type: "string", required: true, sensitive: true } } },
  };
  writeFileSync(inside("works.yaml"), JSON.stringify(definition, undefined, 2));
  writeFileSync(inside("plays.json"), JSON.stringify({ nothing: [] }));
  const maker = {
    ...{
      id: "maker",
      name: "Does nothing",
      type: "acp",
      command: process.execPath,
      args: [AGENT, inside("plays.json")],
    },
    ...{ hostId: "local", permissions: { default: "allow" } },
  };
  // The second name stays one of the same file: it is written in its place.
  const config = inside("orrery.config.yaml");
  writeFileSync(
    config,
    readFileSync(config, "utf8")
      .replace(/^version: 1$/m, "version: 2")
      .replace(/^hosts:\n(?: .*\n)+/m, (all) =>
        hosts ? `hosts:\n${hosts.hosts.map((host) => `  - ${JSON.stringify(host)}\n`).join("")}` : all,
      )
      .replace(/^agents:\n/m, `agents:\n  - ${JSON.stringify(maker)}\n`)
      .replace(/^workflows:\n/m, `workflows:\n  - ${inside("works.yaml")}\n`)
      .replace(/^humanInput:\n {2}mode: auto\n {2}option: approve\n/m, "humanInput:\n  mode: pause\n"),
  );
}

export async function session(given) {
  try {
    await play(given);
  } finally {
    await hosts?.close();
    if (SENT) tidy(given);
  }
}

function tidy({ workspace, home }) {
  // What the comparison could not read, or would for too long.
  for (const name of ["pipe", "large"]) rmSync(join(workspace, "src", name), { force: true });
  for (const folder of [workspace, join(home, "apart"), join(home, "far")])
    rmSync(noText(join(folder, "src")), { force: true });
  rmSync(join(workspace, "..", "outside.txt"), { force: true });
}

async function play({ start, cli, workspace, home, record }) {
  const { execution } = storesOf(workspace);
  const inside = (path) => join(workspace, path);
  if (SENT) execFileSync("mkfifo", [inside("src/pipe")]);

  const issue = async (name, principal, ...options) => {
    const { token, credential } = JSON.parse(await cli(["auth", "issue", principal, ...options, "--json"]));
    return { name, token, id: credential.id };
  };
  const only = (...permissions) => permissions.flatMap((permission) => ["--permission", permission]);
  const client = (...options) => ["--preset", "client", ...options];
  const alice = await issue("alice", "alice", ...client());
  const bob = await issue("bob", "bob", ...client());
  const others = [
    await issue("alice who may read artifacts", "alice", ...client(...only("runs.read", "artifacts.read"))),
    await issue("alice who may read files", "alice", ...client(...only("runs.read", "files.read"))),
    await issue("alice who may not see runs", "alice", ...client(...only("files.read", "artifacts.read"))),
    await issue("a viewer", "watcher", "--preset", "viewer"),
    await issue("a warden", "warden", ...client("--runs-scope", "all")),
    await issue("one of another workflow", "alice", ...client("--workflow-scope", "others")),
    await issue("an operator", "olga", "--preset", "operator"),
    await issue("a second owner", "second-owner", "--preset", "owner"),
  ];
  await cli(["auth", "list"]);
  await cli(["auth", "issue", "early", "--permission", "files.read"], { ORRERY_INCUBATING: "" });

  let daemon = await start();
  const owner = { name: "the owner", token: daemon.token };
  const everyone = [owner, alice, bob, ...others, { name: "a stranger", token: "none" }, { name: "nobody" }];

  const request = (someone, method, params) =>
    daemon.exchange({
      headers: {
        "content-type": "application/json",
        ...(someone.token && { authorization: `Bearer ${someone.token}` }),
      },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
  /** Call, and record the answer so that hashes and bytes count. `named` says what `params` are. */
  const ask = async (someone, method, params, named = JSON.stringify(params)) => {
    const { status, headers, body, hungUp } = await request(someone, method, params);
    record(`${method} ${named} as ${someone.name}`, legible({ status, headers, body, hungUp }));
    return body ?? {};
  };
  const shown = ({ path }, named = "") => `${named} ${JSON.stringify(path)?.slice(0, 90)}`;
  const stat = async (ref, someone = owner, named) =>
    (await ask(someone, "files.stat", { ref }, shown(ref, named))).result?.file;
  /** `files.stat` for somebody who has the version `known`: the file, or that it is still that one. */
  const again = async (ref, known, someone = alice, named = "") => {
    const has = `${named} for who has ${JSON.stringify(known)?.slice(0, 9)} of it:`;
    return (await ask(someone, "files.stat", { ref, knownHash: known }, shown(ref, has))).result?.file;
  };
  const piece = (file, offset, length, someone = owner, named) =>
    ask(
      someone,
      "files.read",
      { ref: file.ref, contentHash: file.contentHash, offset, length },
      `${shown(file.ref, named)} from ${offset}, ${length}`,
    );
  /** The whole file in pieces of `length`, and whether it is what was described. */
  const download = async (file, length, someone = owner, named) => {
    const pieces = [];
    for (let offset = 0; offset < file.size; offset += length) {
      const { result } = await piece(file, offset, length, someone, named);
      if (!result) break;
      pieces.push(Buffer.from(result.data, "base64"));
    }
    const whole = Buffer.concat(pieces);
    record(`${shown(file.ref, named)} is whole for ${someone.name}`, {
      size: whole.length === file.size,
      hash: sha256(whole) === file.contentHash,
    });
    return whole;
  };

  // ---------------------------------------------------------------- where none is sent

  async function refused() {
    const { runId } = hers;
    const contentHash = sha256(FILES["main.rs"]);
    for (const someone of everyone) {
      await ask(someone, "hello", HELLO, "");
      for (const more of [{}, { stepRunId: hers.steps.one }, { runId: his.runId }, { runId: "run_none" }]) {
        const ref = { kind: "workspace", runId, path: "src/main.rs", ...more };
        const named = Object.keys(more)[0] ?? "";
        await stat(ref, someone, named);
        await piece({ ref, contentHash }, 0, 8, someone, named);
      }
    }
    for (const path of [...PLAIN.map((name) => `src/${name}`), "src", "nothing", "../x", "orrery.config.yaml", "", 7])
      await stat({ kind: "workspace", runId, path }, alice);
  }

  // ---------------------------------------------------------------- the runs

  const begin = async (someone, vars = { phrase: PHRASE }) => {
    const { result } = await daemon.call("runs.start", { workflowId: "works", vars }, { as: someone.token });
    const over = ({ run }) => ["waiting", "failed", "succeeded"].includes(run.status);
    const { steps } = (await daemon.until("runs.get", { runId: result.runId }, over)).result;
    const step = (nodeId) => steps.find((one) => one.nodeId === nodeId)?.id;
    return {
      runId: result.runId,
      steps: Object.fromEntries(["one", "two", "three", "four", "ask"].map((n) => [n, step(n)])),
    };
  };
  const hers = await begin(alice);
  const his = await begin(bob);
  if (!SENT) {
    await refused();
    await daemon.stop();
    return;
  }
  const lost = await begin(alice);
  const linked = await begin(alice);
  const made = await begin(alice);
  const { runId } = hers;
  const ref = (path, more) => ({ kind: "workspace", runId, path, ...more });
  await daemon.stop();

  // Where an agent has worked is what the log says of its session. These worked elsewhere.
  const change = (run, edit) => {
    const log = storedLog(workspace, run.runId);
    log.write(
      log.lines.map((line) => {
        const event = JSON.parse(line);
        edit(event);
        return JSON.stringify(event);
      }),
    );
  };
  change(hers, ({ type, payload }) => {
    if (type !== "agent.session.opened") return;
    if (payload.stepRunId === hers.steps.two) payload.cwd = join(home, "apart");
    if (payload.stepRunId === hers.steps.three) Object.assign(payload, { hostId: "box", cwd: join(home, "far") });
    if (payload.stepRunId === hers.steps.four) payload.cwd = join(home, "linked");
  });
  const moved = (more) => (event) => event.type === "run.created" && Object.assign(event.payload.workspace, more);
  change(lost, moved({ cwd: join(home, "nowhere") }));
  change(linked, moved({ cwd: join(home, "linked") }));
  change(made, moved({ cwd: join(home, "linked"), provider: "git-worktree", repo: workspace }));
  daemon = await start();
  owner.token = daemon.token;
  for (const someone of everyone) await ask(someone, "hello", HELLO, "");

  // ---------------------------------------------------------------- what is there

  for (const path of [...Object.keys(FILES), "\ufffd.txt"]) {
    const file = await stat(ref(`src/${path}`), alice);
    if (file) await download(file, 1_500, alice);
  }
  for (const path of [...Object.keys(LINKS).map((name) => `src/${name}`), ...SPELLED, ...OWN, inside("src/main.rs")]) {
    const file = await stat(ref(path), alice);
    if (file) await piece(file, 0, 30, alice);
  }
  for (const path of [
    "",
    "\0",
    "src/main.rs\0",
    "a\nb",
    "\u007f",
    "\u0085",
    "z".repeat(5_000),
    7,
    null,
    undefined,
    ["src"],
  ])
    await stat(ref(path), alice);
  for (const [named, more] of [
    ["another run", { runId: "run_none" }],
    ["a run that is a path", { runId: "../index" }],
    ["a run with no name", { runId: "" }],
    ["a step of another run", { stepRunId: his.steps.one }],
    ["a step there is not", { stepRunId: "step_none" }],
    ["a step from everywhere", { stepRunId: "constructor" }],
    ["a step with no name", { stepRunId: "" }],
    ["a number for a step", { stepRunId: 7 }],
    ["a field too many", { hostId: "local" }],
    ["an artifact's field", { artifactId: "file-1" }],
  ]) {
    const { result, error } = await ask(alice, "files.stat", { ref: ref("src/main.rs", more) }, named);
    record(`${named} is told`, { has: result !== undefined, code: error?.code ?? null });
  }

  // ---------------------------------------------------------------- pieces

  const main = await stat(ref("src/main.rs"));
  const end = main.size;
  for (const offset of [0, 1, end - 1, end, end + 1, Number.MAX_SAFE_INTEGER, -1, 0.5, "0", null])
    await piece(main, offset, 5);
  for (const length of [1, end, MIB, MIB + 1, 0, -1, "1", null]) await piece(main, 0, length);
  for (const contentHash of ["0".repeat(64), main.contentHash.toUpperCase(), "", 7, null, undefined])
    await piece({ ...main, contentHash }, 0, 8, owner, `for the hash ${JSON.stringify(contentHash)?.slice(0, 12)}`);
  await piece({ ref: ref("src/shot.png"), contentHash: main.contentHash }, 0, 8, owner, "for another file's hash");
  await piece({ ref: ref("src/nothing"), contentHash: main.contentHash }, 0, 8, owner, "for a file there is not");

  // ---------------------------------------------------------------- who may read

  const targets = {
    "her file": ref("src/main.rs"),
    "his file": { ...ref("src/main.rs"), runId: his.runId },
    "the file of no run": { ...ref("src/main.rs"), runId: "run_none" },
    "no file": ref("src/nothing"),
    "no path": ref("/etc/passwd"),
  };
  for (const someone of everyone) {
    for (const [named, target] of Object.entries(targets)) {
      const file = await stat(target, someone, named);
      await piece(file ?? { ref: target, contentHash: main.contentHash }, 0, 8, someone, named);
    }
    await ask(someone, "files.stat", { ref: { kind: "artifact", artifactId: "file-none" } });
    await ask(someone, "files.stat", { ref: { kind: "media", runId, digest: "0".repeat(64) } });
    await ask(someone, "files.stat", { ref: 7 });
  }

  // ---------------------------------------------------------------- who has it already

  for (const [named, target] of Object.entries(targets)) {
    for (const someone of everyone) await again(target, main.contentHash, someone, named);
    await again(target, "0".repeat(64), alice, named);
  }
  const phrase = await stat(ref("src/notes.md"), alice);
  await again(phrase.ref, phrase.contentHash);
  await again(phrase.ref, sha256(FILES["notes.md"]), alice, "with the value in it,");
  await again(ref("src/shot.png"), sha256(PICTURE), alice, "never asked for by name,");
  await again(ref("src/spill.png"), sha256(FILES["spill.png"]), alice, "a picture with a value in it,");
  for (const known of ["", "abc", main.contentHash.toUpperCase(), `${main.contentHash}0`, 7, null, [main.contentHash]])
    await again(main.ref, known, alice, "no hash,");
  await ask(
    alice,
    "files.read",
    { ref: main.ref, contentHash: main.contentHash, offset: 0, length: 8, knownHash: main.contentHash },
    "a piece, for who has it",
  );
  for (const target of [
    { kind: "artifact", artifactId: "file-none" },
    { kind: "media", runId, digest: "0".repeat(64) },
  ])
    await ask(alice, "files.stat", { ref: target, knownHash: "0".repeat(64) });

  // ---------------------------------------------------------------- one version, whatever becomes of the file

  const copies = () => {
    const [store] = readdirSync(join(home, ".cache/orrery/workspace-files"));
    return join(home, ".cache/orrery/workspace-files", store);
  };
  const recorded = (named) =>
    record(`the copies ${named}`, readdirSync(copies()).filter((name) => !name.startsWith("staged-")).length);
  const path = inside("src/changes.txt");
  const [before, after] = ["The first version. ".repeat(200), "The second, which is longer. ".repeat(200)];
  writeFileSync(path, before);
  const first = await stat(ref("src/changes.txt"), alice);
  await piece(first, 0, 40, alice);
  recorded("with one more");
  writeFileSync(path, after);
  await piece(first, 40, 40, alice, "the first version of");
  const second = await stat(ref("src/changes.txt"), alice);
  await piece(first, 80, 40, alice, "the first version of");
  await piece(second, 80, 40, alice, "the second version of");
  await piece(first, 0, 8, owner, "the first version, not asked for before, of");
  await piece({ ...first, ref: ref("./src/changes.txt") }, 0, 8, alice, "the first version by another path of");
  await piece({ ...first, ref: ref("src/changes.txt", { stepRunId: hers.steps.one }) }, 0, 8, alice, "for a step");
  await piece({ ...first, ref: { ...first.ref, runId: his.runId } }, 0, 8, bob, "the first version for his run of");
  await again(first.ref, first.contentHash);
  await again(first.ref, second.contentHash);
  // The same bytes again, a copy of them, and another file in its place with its times.
  writeFileSync(path, after);
  await stat(ref("src/changes.txt"), alice, "written again:");
  copyFileSync(path, `${path}.copy`);
  await stat(ref("src/changes.txt.copy"), alice, "a copy:");
  renameSync(`${path}.copy`, path);
  utimesSync(path, 1, 1);
  await stat(ref("src/changes.txt"), alice, "replaced:");
  writeFileSync(path, after.toUpperCase());
  utimesSync(path, 1, 1);
  await again(first.ref, second.contentHash, alice, "changed, with its old time,");
  await stat(ref("src/changes.txt"), alice, "changed, with its old time:");
  truncateSync(path, 10);
  await stat(ref("src/changes.txt"), alice, "cut:");
  rmSync(path);
  await stat(ref("src/changes.txt"), alice, "removed:");
  await again(first.ref, second.contentHash, alice, "removed,");
  await piece(second, 120, 40, alice, "the second version of one removed:");
  await piece(first, 120, 40, alice, "the first version of one removed:");
  symlinkSync("/etc/passwd", path);
  await stat(ref("src/changes.txt"), alice, "a link now:");
  await piece(second, 160, 40, alice, "the second version of a link now:");
  rmSync(path);
  mkdirSync(path);
  await stat(ref("src/changes.txt"), alice, "a folder now:");
  rmSync(path, { recursive: true });

  // Written again and again: the last versions can be read to their end, and no more of them are kept.
  const often = [];
  for (let i = 0; i < 8; i++) {
    writeFileSync(path, `version ${i} `.repeat(30));
    if (i === 6) await piece(often[1], 8, 8, alice, "one that is being read,");
    often.push(await again(first.ref, often.at(-1)?.contentHash ?? "0".repeat(64), alice, `version ${i},`));
  }
  await stat(ref("src/empty"), alice, "once more:");
  recorded("after eight versions");
  for (const [i, file] of often.entries()) await piece(file, 16, 8, alice, `version ${i} of`);
  writeFileSync(path, "version 3 ".repeat(30));
  await again(first.ref, often[3].contentHash, alice, "an old version again,");
  // Ten at once, while it stays as it is.
  writeFileSync(path, "for many ".repeat(100_000));
  const many = await daemon.socket("many at once", { headers: { authorization: `Bearer ${alice.token}` } });
  const heard = await Promise.all(
    Array.from({ length: 10 }, (_, i) => {
      const knownHash = i % 2 ? sha256(readFileSync(path)) : often[3].contentHash;
      return many.request(i + 1, "files.stat", { ref: first.ref, knownHash });
    }),
  );
  heard.forEach((answer, i) => record(`answer ${i} of ten at once`, legible(answer)));
  many.close();
  rmSync(path);

  // The daemon's copies, meddled with.
  const kept = "src/kept.txt";
  writeFileSync(inside(kept), "kept ".repeat(100));
  const version = await stat(ref(kept), alice);
  const copy = join(copies(), sha256(readFileSync(inside(kept))));
  record("the copy is private", { bytes: readFileSync(copy).length });
  const meddled = async (named, does, back = () => {}) => {
    does();
    await again(version.ref, version.contentHash, alice, `its copy ${named},`);
    await piece(version, 5, 8, alice, `its copy ${named}:`);
    await stat(ref(kept), alice, `its copy ${named}:`);
    back();
  };
  await meddled("removed", () => rmSync(copy));
  await meddled("cut", () => truncateSync(copy, 7));
  await meddled("longer", () => writeFileSync(copy, "kept ".repeat(101)));
  await meddled("is others' bytes", () => writeFileSync(copy, "KEPT ".repeat(100)));
  await meddled("is a link", () => {
    rmSync(copy);
    symlinkSync(inside(kept), copy);
  });
  await meddled("is a folder", () => {
    rmSync(copy, { force: true });
    mkdirSync(copy);
  });
  rmSync(copy, { recursive: true, force: true });
  await meddled("is open to all", () => chmodSync(copies(), 0o777));
  const away = `${copies()}.away`;
  await meddled("folder is away", () => renameSync(copies(), away));
  const own = readdirSync(dirname(away)).find((name) => !name.endsWith(".away"));
  const place = own ? join(dirname(away), own) : away.slice(0, -".away".length);
  rmSync(place, { recursive: true, force: true });
  await meddled(
    "folder is a link",
    () => symlinkSync(away, place),
    () => rmSync(place),
  );
  await meddled(
    "folder is a file",
    () => writeFileSync(place, "in the way"),
    () => rmSync(place),
  );
  renameSync(away, place);
  await meddled("folder is back", () => {});
  recorded("after that");

  // Removed while its copy is away: there is nothing to read again.
  rmSync(inside(kept));
  for (const name of readdirSync(place)) rmSync(join(place, name), { recursive: true, force: true });
  await piece(version, 5, 8, alice, "with neither file nor copy:");

  // ---------------------------------------------------------------- what a run protects

  const protect = (run, ...secrets) => execution.addSensitivity(run.runId, { sensitiveNames: [], secrets });
  writeFileSync(inside("src/log.txt"), "start: a value of later, end");
  writeFileSync(inside("src/late.png"), Buffer.concat([PNG, Buffer.from("a value of later")]));
  const late = [await stat(ref("src/log.txt"), alice), await stat(ref("src/late.png"), alice)];
  for (const file of late) await piece(file, 0, 8, alice);
  await protect(hers, "a value of later");
  for (const file of late) {
    await piece(file, 8, 8, alice, "once a value in it is protected:");
    await again(file.ref, file.contentHash, alice, "once a value in it is protected,");
    const now = await stat(file.ref, alice, "once a value in it is protected:");
    if (now) await piece(now, 8, 20, alice, "once a value in it is protected:");
    if (now) await again(now.ref, now.contentHash, alice, "once a value in it is protected,");
  }
  await protect(his, { key: ["abcabc", 4711, true, null, ""], "a.b*c": { deep: "ab" } }, "abcab", "é", "😀", "x\ny");
  const { below, one, maybe } = chance();
  const WORDS = [
    ...["a", "b", "ab", "abc", "abcab", "abcabc", "4711", "47", "true", "TRUE", "é", "e", "\u0301", "😀", "key", "x\n"],
    ...["a.b*c", "deep", "x\ny", "[REDACTED]", PHRASE, PHRASE.slice(0, 7), PHRASE.slice(7), " ", ".md", "\0"],
  ];
  const says = (most) => Array.from({ length: below(most + 1) }, () => one(WORDS)).join("");
  const ENDS = ["", ".txt", ".md", ".json", ".png", ".svg", ".PDF", ".webm", ".rs", ".x"];
  mkdirSync(inside("made-up"));
  for (let i = 0; i < COUNT; i++) {
    const name = `made-up/${i}-${says(3).replaceAll(/[\0\n/]/g, "_")}${one(ENDS)}`;
    writeFileSync(inside(name), maybe(0.2) ? Buffer.concat([PNG, Buffer.from(says(6))]) : says(40));
    const target = { ...ref(name), runId: his.runId };
    const file = await stat(target, one([owner, bob]));
    if (file) await piece(file, below(file.size + 2), 1 + below(file.size + 1), one([owner, bob]));
  }

  // ---------------------------------------------------------------- the large

  const large = inside("src/large");
  const across = `${"x".repeat(MIB - 3)}${PHRASE}${"y".repeat(MIB)}${"ü".repeat(MIB)}${PHRASE}${"z".repeat(50)}`;
  writeFileSync(large, across);
  const long = await stat(ref("src/large"), alice);
  const sent = await download(long, MIB, alice);
  record("what is left of the values", { values: sent.toString().split("[REDACTED]").length - 1 });
  const pieces = Array.from({ length: 12 }, (_, i) => ({
    ...long,
    offset: i * 270_000,
    length: i % 3 ? 400_000 : MIB,
  }));
  const socket = await daemon.socket("alice's socket", { headers: { authorization: `Bearer ${alice.token}` } });
  const answers = await Promise.all(
    pieces.map(({ contentHash, offset, length }, i) =>
      socket.request(i + 1, "files.read", { ref: long.ref, contentHash, offset, length }),
    ),
  );
  answers.forEach((answer, i) => record(`piece ${i} of many on a socket`, legible(answer)));
  socket.close();
  truncateSync(large, 0);
  truncateSync(large, MOST);
  const most = await stat(ref("src/large"), alice, "the largest there is:");
  for (const offset of [0, MOST - 5, MOST]) await piece(most, offset, MIB, alice, "the largest there is:");
  truncateSync(large, MOST + 1);
  await stat(ref("src/large"), alice, "larger than the largest:");
  rmSync(large);

  // ---------------------------------------------------------------- other folders

  const elsewhere = ["src/main.rs", "src/notes.md", "src/shot.png", "src/to-top", "src/to-passwd", "where.txt"];
  const there = async (named, target) => {
    for (const path of [...elsewhere, "../where.txt", "nothing", "", "src"]) {
      const file = await stat({ ...target, path }, alice, named);
      if (file) await download(file, 2_500, alice, named);
    }
  };
  for (const node of ["one", "two", ...(hosts ? ["three"] : []), "four", "ask"])
    await there(`the folder of step ${node}:`, ref("", { stepRunId: hers.steps[node] }));
  await there("a folder that is gone:", { ...ref(""), runId: lost.runId });
  await there("a folder that is a link:", { ...ref(""), runId: linked.runId });
  await there("a checkout that is a link:", { ...ref(""), runId: made.runId });
  if (hosts)
    for (const path of Object.keys(FILES)) {
      const file = await stat(ref(`src/${path}`, { stepRunId: hers.steps.three }), alice, "far away:");
      if (file) await piece(file, 0, 200, alice, "far away:");
      if (file) await again(file.ref, file.contentHash, alice, "far away,");
    }

  // ---------------------------------------------------------------- a run that cannot be read

  const inputs = join(workspace, ".orrery/private-execution", `${runId}.inputs.json`);
  const log = storedLog(workspace, runId);
  const [saved, held] = [readFileSync(inputs), await stat(ref("src/main.rs"), alice)];
  const unread = async (named) => {
    for (const someone of [owner, alice]) {
      await stat(ref("src/main.rs"), someone, named);
      await piece(held, 0, 8, someone, named);
      await again(held.ref, held.contentHash, someone, named);
    }
  };
  writeFileSync(inputs, "{}");
  await unread("a run whose inputs say nothing:");
  writeFileSync(inputs, saved, { mode: 0o600 });
  log.write(["nonsense"]);
  await unread("a run that says nonsense:");
  log.remove();
  await unread("a run that is gone:");
  log.write(log.lines);
  await unread("a run that is back:");

  // ---------------------------------------------------------------- once it starts again

  await daemon.stop();
  record("what is kept of the copies", readdirSync(place).length > 0);
  writeFileSync(join(place, `staged-${"0".repeat(8)}-0000-0000-0000-${"0".repeat(12)}`), "half a copy");
  writeFileSync(join(place, "not-a-copy"), "somebody's own");
  mkdirSync(join(place, "a".repeat(64)));
  for (const [named, options] of [
    ["only to read", { args: ["--read-only"] }],
    ["without the flag", { env: { ORRERY_INCUBATING: "" } }],
    ["with the flag among the experimental", { env: { ORRERY_INCUBATING: "", ORRERY_EXPERIMENTAL: "remote-files" } }],
    ["whose cache is elsewhere", { env: { XDG_CACHE_HOME: inside("src") } }],
    ["whose cache is no path", { env: { XDG_CACHE_HOME: "src" } }],
  ]) {
    daemon = await start(options);
    record("a daemon", named);
    owner.token = daemon.token;
    for (const someone of [owner, alice, others[1]]) {
      const { result } = await ask(someone, "hello", HELLO, named);
      record(`its methods for ${someone.name}`, result.methods);
      await piece(held, 0, 8, someone, named);
      await again(held.ref, held.contentHash, someone, named);
      await stat(ref("src/main.rs"), someone, named);
      await again(held.ref, held.contentHash, someone, named);
      await stat(ref("src/nothing"), someone, named);
    }
    if (named.includes("elsewhere")) {
      const [store] = readdirSync(inside("src/orrery/workspace-files"));
      for (const path of [
        "src/orrery/workspace-files",
        `src/orrery/workspace-files/${store}/${sha256(FILES["main.rs"])}`,
      ])
        await stat(ref(path), alice, named);
    }
    await daemon.stop();
    record(`what is in the folder of copies after a daemon ${named}`, readdirSync(place).sort());
  }
  await cli(["auth", "rotate", others[1].id, "--json"], { ORRERY_INCUBATING: "" });
  await cli(["auth", "list", "--json"]);
}
