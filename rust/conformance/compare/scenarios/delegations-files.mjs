/**
 * Files of steps that another daemon does, over SSH (#2543, flag `remote-files`): a person who asks this daemon for a
 * file the step works on, and pictures, recordings and what else is not text, which this one brings back. Which files
 * are shown to whom, what is asked of the other daemon for it, what either end withholds, and what either writes in its
 * audit log. Then a way there that is cut, and another daemon that refuses, is an older one, or says something that
 * is not so. The daemon at the other end is the TypeScript one both times.
 *
 * `ORRERY_COMPARE_SEED=<n>` makes up other cuts and sizes, `FILES=<n>` more of them.
 */
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { PRESETS } from "../../../../packages/daemon/dist/index.js";
import { configure as withAgents, step, wait } from "../agents.mjs";
import { chance } from "../chance.mjs";
import { everyFeature } from "../features.mjs";
import { SSHD } from "../ssh.mjs";
import { storesOf } from "../stores.mjs";
import { needsLinux } from "../systems.mjs";
import { bothEnds, gate, nameless } from "./delegations.mjs";
import { line } from "./runs-nodes.mjs";
import { auditOf, credentialsOf } from "./wire-auth.mjs";
import { configured, endOf, enrollAt, neighbours } from "./wire-remotes.mjs";

export const about = "files of steps another daemon does: shown through this one and brought back, or why not";
export const env = everyFeature;
export const programs = [SSHD];
export const prepare = () =>
  needsLinux("only there can a daemon show that a file it opened is in the folder a step works in");

const AGENT = fileURLToPath(new URL("../asking-agent.mjs", import.meta.url));
const COUNT = Number(process.env.FILES ?? 8);
const MIB = 1_048_576;

/** What only the run here protects, and what only the run there does. */
const OURS = "wörd-of-the-giver-4711";
const THEIRS = "value-of-the-taker-0815";

const latin = (text) => Buffer.from(text, "latin1");
const png = (...parts) => Buffer.concat([latin("\x89PNG\r\n\x1a\n"), ...parts.map((part) => Buffer.from(part))]);
/** So many bytes that are no text, and others for each `seed`. */
const noise = (size, seed = 1) =>
  Buffer.from(Uint8Array.from({ length: size }, (_, i) => (i * 31 + (i >> 8) * seed) % 256));
const PICTURE = png(noise(2 * MIB + 77));
const SOUND = Buffer.concat([latin("ID3\x04\x00"), noise(500)]);

const sha256 = (body) => createHash("sha256").update(body).digest("hex");
/** A hash in pairs: as one word it would be taken for one that is new on each run, and only be paired. */
const spelled = (hash) => hash.replace(/..(?=.)/g, "$&:");
const legible = (value) =>
  JSON.parse(
    JSON.stringify(value ?? null, (key, inner) => {
      if (typeof inner !== "string") return inner;
      if (key === "contentHash" && /^[0-9a-f]{64}$/.test(inner)) return spelled(inner);
      if (key !== "data") return inner;
      const body = Buffer.from(inner, "base64");
      const start = body.subarray(0, 40).toString("latin1");
      return { size: body.length, plain: body.toString("base64") === inner, sha256: spelled(sha256(body)), start };
    }),
  );

// ------------------------------------------------------------------ what is made there, and given from here

const shows = (toolCallId, ...blocks) => ({
  tell: {
    ...{ sessionUpdate: "tool_call", toolCallId, title: `Shows ${toolCallId}`, kind: "read", status: "completed" },
    content: blocks.map((content) => ({ type: "content", content })),
  },
});
const image = (body, mimeType = "image/png", more = {}) => ({
  ...{ type: "image", mimeType, data: body.toString("base64") },
  ...more,
});
const deliver = (name, body) => ({ deliver: name, base64: Buffer.from(body).toString("base64") });
const PAGE = png("the first page");
const PAINTS = [
  shows("one", image(PAGE, "image/png", { uri: "file:///work/page%201.png" }), { type: "text", text: "A page." }),
  shows("again", image(PAGE)),
  shows("sound", { type: "audio", mimeType: "audio/mpeg", data: SOUND.toString("base64") }),
  shows("spills", image(png("It says ", OURS)), image(png("and ", noise(300)))),
  shows("hides", image(png("It says ", THEIRS))),
  shows("lies", image(latin("<script>alert(1)</script>"))),
  shows("large", image(png(noise(MIB + 5, 3)))),
  deliver("picture.png", PICTURE),
  deliver("sound.mp3", SOUND),
  deliver("report.md", `# Report\n\nIt says ${OURS}, and ${THEIRS}.\n`),
];
const PLAYS = {
  paints: PAINTS,
  spills: [deliver("picture.png", png(noise(900), OURS, noise(900))), deliver("report.md", "Nothing to see.\n")],
  nothing: [],
};

const PICTURES = { kind: "picture", name: "picture", mediaType: "image/png" };
const SOUNDS = { kind: "sound", name: "sound", mediaType: "audio/mpeg" };
const REPORT = { kind: "report", name: "report" };
/** As a step's `produces`, in `folder`. */
const into = (folder, ...wanted) => {
  const end = { picture: ".png", sound: ".mp3", report: ".md" };
  return wanted.map((one) => ({ ...one, path: `${folder}/${one.name}${end[one.kind]}` }));
};
const plays = (name, ...wanted) =>
  step("asker", { prompt: `play ${name}`, ...(wanted.length > 0 && { produces: into("out", ...wanted) }) });
const THERE = [
  line("there-looks", {
    paint: plays("paints", PICTURES, SOUNDS, REPORT),
    look: gate("Look at it?", ["yes", "no"]),
    done: { type: "end" },
  }),
  line("there-paints", { paint: plays("paints", PICTURES, SOUNDS, REPORT), done: { type: "end" } }),
  line("there-spills", { paint: plays("spills", PICTURES, REPORT), done: { type: "end" } }),
];

const at = (id, workflow) => ({ id, type: "orrery-daemon", profile: "builder", workflow });
const protects = { inputSchema: { fields: { word: { type: "string", sensitive: true } } } };
const gives = (id, agent, wanted, { completion, ...more } = {}) =>
  line(
    `give-${id}`,
    {
      give: step(
        { id: agent },
        { prompt: "Paint it.", produces: into("brought", ...wanted), ...(completion && { completion }) },
      ),
      ...more,
      done: { type: "end" },
    },
    protects,
  );
const optional = (one) => ({ ...one, required: false });
const { mediaType: _, ...UNTYPED } = PICTURES;
const HERE = {
  agents: [at("looks", "there-looks"), at("paints", "there-paints"), at("spills", "there-spills")],
  workflows: [
    gives("looks", "looks", [PICTURES, SOUNDS, REPORT], { own: plays("nothing") }),
    gives("paints", "paints", [PICTURES, SOUNDS, REPORT]),
    gives("optional", "paints", [PICTURES, SOUNDS, REPORT].map(optional)),
    gives("again", "paints", [PICTURES], { completion: { maxFollowUps: 0, maxAttempts: 2 } }),
    gives("untyped", "paints", [optional(UNTYPED), REPORT]),
    gives("spills", "spills", [optional(PICTURES), REPORT]),
  ],
};

/** Files in the folder where the run there works, which are sent or not for what they are. */
const FILES = {
  "src/notes.md": "# Notes\n\nNothing to hide.\n",
  "src/ours.md": `She said: ${OURS}! And ${OURS}.\n`,
  "src/theirs.md": `They said: ${THEIRS}!\n`,
  "src/both.json": JSON.stringify({ ours: OURS, theirs: THEIRS }),
  "src/ours.png": png(OURS),
  "src/theirs.png": png(THEIRS),
  [`src/${OURS}.txt`]: "Its name is protected here.",
  [`src/${THEIRS}.txt`]: "Its name is protected there.",
  "src/plain.png": PICTURE,
  "src/across.txt": `${"x".repeat(MIB - 9)}${OURS}${"ü".repeat(MIB)}${THEIRS}${"z".repeat(50)}`,
  "src/empty": "",
  "src/.env": `KEY=${OURS}\n`,
  "src/lie.png": "<script>alert(1)</script>",
  "src/page.html": "<h1>Hi</h1>",
  "src/letters.txt": latin("caf\xe9\r\n"),
  "src/ünï/日本語 😀.txt": "umlauts",
  "src/quote'\"$HOME`id`*?[a].txt": "for a shell",
  "src/deep/orrery.config.yaml": "version: 1\n",
};
const LINKS = {
  "src/to-notes": "notes.md",
  "src/to-passwd": "/etc/passwd",
  "src/to-parent": "..",
  "src/to-deep": "deep",
};
const PATHS = [
  ...[".", "..", "/", "src", "src/", "./src/notes.md", "src/../src/notes.md", "src//notes.md", "SRC/notes.md"],
  ...["nothing", "src/nothing", "src/notes.md/more", "../outside.txt", "/etc/passwd", "src/to-parent/src/notes.md"],
  ...["orrery.config.yaml", ".orrery/index.json", "auth/credentials.json", "auth/audit.jsonl", "there-looks.yaml"],
  ...["brought/picture.png", "out/picture.png", "out/sound.mp3", "out/report.md", "src/to-deep/orrery.config.yaml"],
  ...["", "\0", "a\nb", "constructor", "\ud800", "y".repeat(300), "z".repeat(5_000)],
];

// ------------------------------------------------------------------ the scenario

export async function session(given) {
  const { workspace } = given;
  const file = join(workspace, "..", "plays.json");
  writeFileSync(file, JSON.stringify(PLAYS));
  const asker = { id: "asker", command: process.execPath, args: [AGENT, file], permissions: { default: "allow" } };
  const near = await neighbours(workspace, ["builder"], { there: { workflows: THERE, config: { agents: [asker] } } });
  try {
    withAgents(workspace, [...HERE.agents, asker], HERE.workflows);
    configured(workspace, { remotes: near.remotes });
    await play({ ...given, near });
  } finally {
    await near.close();
  }
}

async function play({ start, workspace, record: kept, near }) {
  const builder = near.daemons.builder;
  const way = near.ways.builder;
  /** What is said of the folder there has another name on each run. */
  const record = (name, value) =>
    kept(name, JSON.parse(JSON.stringify(legible(value)).replaceAll(builder.dir, "/there")));
  let daemon = await start();
  await enrollAt(daemon, { id: "builder", hostKeys: near.hostKeys }, daemon.token);
  record("what the builder issued", near.issued("builder"));

  const { issue } = credentialsOf(daemon, env);
  const may = async (principal, permissions, runs = "owned") =>
    (await issue(principal, { permissions, scope: { workflows: "*", runs } })).token;
  const client = PRESETS.client.permissions.filter((one) => one !== "files.read");
  const alice = { name: "alice", token: await may("alice", [...client, "files.read"]) };
  const bob = { name: "bob", token: await may("bob", [...client, "files.read"]) };
  const everyone = [
    { name: "the owner" },
    alice,
    bob,
    { name: "alice who may not read files", token: await may("alice", client) },
    { name: "a warden", token: await may("warden", ["runs.read", "files.read"], "all") },
    { name: "a stranger", token: "none" },
  ];

  const ends = bothEnds({
    giver: (method, params) => daemon.call(method, params, { quiet: true, as: alice.token }),
    taker: nameless(builder),
    record,
  });
  const { quiet, admit, ended, asked, answer, given, story } = ends;

  /**
   * What was asked there of files since the last look, in this order. Once the run there has ended, what it handed in
   * is brought back while its last pictures still come: which of the two is asked for first is a matter of speed.
   */
  const sent = (named) =>
    record(
      `asked there, ${named}`,
      Object.groupBy(
        way.said.splice(0).flatMap(({ method, params }) => (method?.startsWith("files.") ? [{ method, params }] : [])),
        ({ params }) => params.ref.kind,
      ),
    );
  const ask = async (named, method, params, someone = alice) => {
    const said = await daemon.call(method, params, { quiet: true, as: someone.token });
    record(`${named}: ${method} as ${someone.name}`, said);
    return said.result;
  };
  const short = ({ path }) => JSON.stringify(path)?.slice(0, 60);
  /** Described and, in pieces of `length`, whole. */
  const show = async (ref, { someone = alice, named = short(ref), length = MIB } = {}) => {
    const file = (await ask(named, "files.stat", { ref }, someone))?.file;
    const pieces = [];
    for (let offset = 0; file && offset < file.size; offset += length) {
      const read = { ref: file.ref, contentHash: file.contentHash, offset, length };
      const piece = await ask(`${named} from ${offset}`, "files.read", read, someone);
      if (!piece) break;
      pieces.push(Buffer.from(piece.data, "base64"));
    }
    if (file) record(`${named} is whole`, sha256(Buffer.concat(pieces)) === file.contentHash);
    return file;
  };
  const stepsOf = async (runId) => {
    const { steps } = await quiet("runs.get", { runId });
    return Object.fromEntries(steps.map(({ nodeId, id }) => [nodeId, id]));
  };
  const audit = (() => {
    const file = join(builder.dir, "auth", "audit.jsonl");
    const lines = () =>
      readFileSync(file, "utf8")
        .split("\n")
        .filter(Boolean)
        .map((line) => JSON.parse(line));
    let seen = lines().length;
    return (named) => {
      const all = lines();
      const files = all.slice(seen).filter((line) => JSON.stringify(line).includes('"files.'));
      seen = all.length;
      record(`the audit log there, ${named}`, files);
    };
  })();
  let auditHere = auditOf(daemon);

  // ---------------------------------------------------------------- while the run there waits

  const put = (path, body) => {
    mkdirSync(dirname(join(builder.dir, path)), { recursive: true });
    writeFileSync(join(builder.dir, path), body);
  };
  for (const [path, body] of Object.entries(FILES)) put(path, body);
  for (const [path, target] of Object.entries(LINKS)) symlinkSync(target, join(builder.dir, path));
  writeFileSync(join(builder.dir, "..", "outside.txt"), "outside");

  const first = await admit("give-looks", { vars: { word: OURS } });
  const question = await asked(first);
  const [there] = await given(first);
  const mediaOf = async (runId) =>
    (await ends.eventsOf(quiet, runId)).flatMap(({ payload }) => payload?.update?.media ?? []);
  // Each picture is brought here as the run there shows it. What is protected there from now on was not yet then.
  await ends.until("the last picture", async () => (await mediaOf(first)).some(({ size }) => size > MIB));
  await storesOf(builder.dir).execution.addSensitivity(there.id, { sensitiveNames: [], secrets: [THEIRS] });
  const giving = (await stepsOf(first)).give;
  const refTo = (path, more) => ({ kind: "workspace", runId: first, stepRunId: giving, path, ...more });
  sent("while the step began");
  await auditHere("until the step waits");
  audit("until the step waits");
  for (const path of [...Object.keys(FILES), ...Object.keys(LINKS), ...PATHS]) {
    const named = short({ path });
    await show(refTo(path), { named });
    sent(named);
  }
  await auditHere("for every path");
  audit("for every path");

  // Of these it is this daemon that knows what they may see, and the other one is asked only for those who may.
  for (const someone of everyone)
    for (const [named, ref] of [
      ["a file there", refTo("src/notes.md")],
      ["no file there", refTo("src/nothing")],
      ["a file of no run", refTo("src/notes.md", { runId: "run_none" })],
      ["a file of no step", refTo("src/notes.md", { stepRunId: "step_none" })],
      ["by the run there", refTo("src/notes.md", { runId: there.id })],
      ["of the run, not the step", { kind: "workspace", runId: first, path: "src/notes.md" }],
    ]) {
      await show(ref, { someone, named });
      sent(`${named} for ${someone.name}`);
    }
  await auditHere("for everyone");
  audit("for everyone");

  // One version, whatever becomes of the file there.
  const changes = refTo("src/changes.txt");
  const piece = (file, offset, named) =>
    ask(named, "files.read", { ref: file.ref, contentHash: file.contentHash, offset, length: 40 });
  const [before, after] = ["The first version. ".repeat(200), "The second, which is longer. ".repeat(200)];
  put(changes.path, before);
  const one = await show(changes, { named: "a first version" });
  put(changes.path, after);
  await piece(one, 40, "the first version, once there is a second");
  const two = await show(changes, { named: "a second version" });
  await piece(one, 80, "the first version, once the second was shown");
  await show(changes, { named: "the second version again" });
  rmSync(join(builder.dir, changes.path));
  await show(changes, { named: "a file that is gone" });
  await piece(two, 80, "the second version of a file that is gone");
  sent("for versions");

  await answer(question, "yes");
  await ended(first);
  await story("looked at", first);
  sent("when the step ended");
  audit("when the step ended");

  // ---------------------------------------------------------------- what was brought back

  for (const [index, { id: mediaId }] of (await mediaOf(first)).entries())
    await show({ kind: "media", runId: first, mediaId }, { named: `picture ${index}` });
  const { artifacts } = await quiet("artifacts.list", { runId: first });
  for (const { id: artifactId, name } of artifacts)
    await show({ kind: "artifact", artifactId }, { named: `the ${name}` });
  sent("for what is here already");
  const own = (await stepsOf(first)).own;
  await show(refTo("did/nothing.json", { stepRunId: own }), { named: "of a step done here" });
  await show(refTo("src/notes.md", { stepRunId: own }), { named: "a file there, of a step done here" });
  // What a run has, also of the step done there: none of its paths is taken for one of this workspace.
  for (const [named, more] of [
    ["all", {}],
    ["of the step done there", { stepRunId: giving }],
    ["of the step done here", { stepRunId: own }],
  ])
    await ask(`the files of the run, ${named}`, "files.list", { runId: first, ...more });
  sent("for a step done here");
  for (const path of ["src/notes.md", "src/ours.md", "src/theirs.md", "src/nothing"])
    await show(refTo(path), { named: `${path} once it ended` });
  sent("once it ended");
  await auditHere("once it ended");

  // ---------------------------------------------------------------- what the way and the other daemon make of it

  const error = (code, more = {}) => ({ body: { ok: false, error: { code, message: `said ${code}`, ...more } } });
  const result = (value) => ({ body: { ok: true, result: value } });
  let fault = 0;
  /** A file nobody asked for yet, shown while `instead` answers for the other daemon and `change` its answers. */
  const faulty = async (named, { instead, change }, body = noise(700_000, ++fault), more = {}) => {
    const path = `faults/${++fault}.bin`;
    put(path, body);
    Object.assign(way, { instead, change });
    await show(refTo(path), { named, ...more });
    Object.assign(way, { instead: undefined, change: undefined });
    sent(named);
  };
  /** Answers the first `times` calls of `method` with `answer`, for each kind of file. */
  const upTo = (times, method, answer) => {
    const left = {};
    return {
      instead: ({ method: asked, params }) => {
        const kind = params?.ref?.kind ?? "none";
        left[kind] ??= times;
        return asked === method && left[kind]-- > 0 ? answer : undefined;
      },
    };
  };
  const always = (method, answer) => upTo(Infinity, method, answer);

  const CODES = [
    ...["AUTH_INVALID", "AUTH_REQUIRED", "AUTH_FORBIDDEN", "PROTOCOL_METHOD", "MADE_UP"],
    ...["PROTOCOL_MESSAGE", "FILE_NOT_FOUND", "FILE_CHANGED", "NOT_SUPPORTED", "RUN_NOT_FOUND"],
  ];
  for (const [method, codes] of [
    ["hello", CODES.slice(0, 5)],
    ["operator.discover", CODES.slice(0, 5)],
    ["files.stat", CODES],
    ["files.read", CODES],
  ])
    for (const code of codes) await faulty(`${code} to ${method}`, always(method, error(code)));
  await faulty("handed on", always("files.stat", error("NOT_SUPPORTED", { details: { reason: "delegated-onward" } })));
  await faulty(
    "handed on, in other words",
    always("files.stat", error("X", { details: { reason: "delegated-onward" } })),
  );
  const odd = { file: { ref: refTo("x"), name: "x", mediaType: "text/plain", size: 3, contentHash: "0".repeat(64) } };
  for (const [named, value] of [
    ["nothing", {}],
    ["no object", 7],
    ["gone", { omitted: { reason: "gone", detail: "said there" } }],
    ["protected", { omitted: { reason: "protected", detail: `said there: ${THEIRS}` } }],
    ["too large", { omitted: { reason: "tooLarge", detail: "said there" } }],
    ["a reason there is not", { omitted: { reason: "binary", detail: "said there" } }],
    ["both", { ...odd, omitted: { reason: "gone", detail: "said there" } }],
    ["larger than any", { file: { ...odd.file, size: 256 * MIB + 1 } }],
    ["a size that is none", { file: { ...odd.file, size: -1 } }],
    ["a hash that is none", { file: { ...odd.file, contentHash: "0" } }],
    ["another hash", odd],
    ["nothing in it, with another hash", { file: { ...odd.file, size: 0 } }],
  ])
    await faulty(`described as ${named}`, always("files.stat", result(value)));
  const reading = (change) => ({
    change: ({ method }, body) => (method === "files.read" ? { ...body, result: change(body.result) } : body),
  });
  const bytes = (change) => (read) => ({
    ...read,
    data: Buffer.from(change(Buffer.from(read.data, "base64"))).toString("base64"),
  });
  const flipped = (body) => body.map((one, i) => (i === body.length - 1 ? one ^ 1 : one));
  for (const [named, change] of [
    ["one bit is another", bytes(flipped)],
    ["a piece is short", bytes((body) => body.subarray(1))],
    ["a piece is long", bytes((body) => Buffer.concat([body, body]))],
    ["a piece is empty", (read) => ({ ...read, data: "" })],
    ["a piece is no base64", (read) => ({ ...read, data: "%" })],
    ["a piece is from elsewhere", (read) => ({ ...read, offset: read.offset + 1 })],
    ["a piece is of another file", (read) => ({ ...read, contentHash: "0".repeat(64) })],
    ["a piece is of one of another size", (read) => ({ ...read, size: read.size + 1 })],
    ["a piece is nothing", () => null],
  ])
    await faulty(named, reading(change), noise(MIB + 30, ++fault));
  const greeting = (method, change) => ({
    change: (seen, body) => (seen.method === method ? { ...body, result: change(body.result) } : body),
  });
  const methods = (without) => greeting("hello", (hello) => ({ ...hello, methods: hello.methods.filter(without) }));
  await faulty(
    "an older one",
    methods((one) => !one.startsWith("files.")),
  );
  await faulty(
    "one that only describes",
    methods((one) => one !== "files.read"),
  );
  await faulty(
    "one of another time",
    greeting("hello", (hello) => ({ ...hello, protocol: { major: 99, minor: 0 } })),
  );
  await faulty(
    "one that says it is another workspace",
    greeting("operator.discover", ({ target, ...more }) => ({
      ...more,
      target: { ...target, workspaceId: "00000000-0000-4000-8000-000000000000" },
    })),
  );
  await faulty(
    "one that says we are somebody else",
    greeting("operator.discover", (found) => ({ ...found, principalId: "somebody-else" })),
  );

  for (const method of ["hello", "operator.discover", "files.stat", "files.read"])
    for (const times of [1, 3])
      await faulty(`${method} cut ${times} times`, upTo(times, method, "cut"), noise(MIB + 9, ++fault));
  const { below, maybe } = chance();
  for (let i = 0; i < COUNT; i++) {
    const cuts = Array.from({ length: 12 }, () => maybe(0.3));
    const instead = ({ method }) => (method?.startsWith("files.") && cuts.shift() ? "cut" : undefined);
    await faulty(`cut by chance, ${i}`, { instead }, noise(below(3 * MIB), ++fault));
  }
  await way.offline();
  await show(refTo("src/away.txt"), { named: "with the way cut" });
  await show(refTo("src/notes.md"), { named: "a file seen before, with the way cut" });
  await way.online();
  await show(refTo("src/notes.md"), { named: "with the way back" });
  sent("around the cut");
  audit("for all of that");
  await auditHere("for all of that");

  // ---------------------------------------------------------------- steps that bring back less

  const made = async (named, workflow, faults = {}) => {
    Object.assign(way, { instead: undefined, change: undefined, ...faults });
    const runId = await admit(workflow, { vars: { word: OURS } });
    await ended(runId);
    Object.assign(way, { instead: undefined, change: undefined });
    await story(named, runId);
    sent(named);
    return runId;
  };
  /** Only for what the run there handed in. */
  const handedIn = ({ change }) => ({
    change: (seen, body) => (seen.params?.ref?.kind === "artifact" ? change(seen, body) : body),
  });
  await made("as it should be", "give-paints");
  await made("with a picture where text is taken", "give-untyped");
  await made("with a word of ours in the picture", "give-spills");
  await made(
    "from an older one",
    "give-optional",
    methods((one) => !one.startsWith("files.")),
  );
  for (const [named, faults] of [
    ["cut", upTo(3, "files.read", "cut")],
    ["not allowed", always("files.stat", error("AUTH_FORBIDDEN"))],
    ["not known", always("files.read", error("PROTOCOL_METHOD"))],
    ["not found", always("files.stat", error("FILE_NOT_FOUND"))],
    ["changed once", upTo(1, "files.read", error("FILE_CHANGED"))],
    ["changed each time", always("files.read", error("FILE_CHANGED"))],
    ["withheld", always("files.stat", result({ omitted: { reason: "protected", detail: "said there" } }))],
    ["gone", always("files.stat", result({ omitted: { reason: "gone", detail: "said there" } }))],
    ["another file", always("files.stat", result(odd))],
    ["damaged", reading(bytes(flipped))],
  ])
    await made(`all of it is ${named}`, "give-optional", faults);
  await made("damaged", "give-paints", handedIn(reading(bytes(flipped))));
  let left = 1;
  const once = (read) => (left-- > 0 ? bytes(flipped)(read) : read);
  const twice = await made("damaged the first time", "give-again", handedIn(reading(once)));
  const attempts = (await quiet("runs.get", { runId: twice })).steps.filter(({ nodeId }) => nodeId === "give");
  for (const { id, attempt } of attempts)
    await show(
      { kind: "workspace", runId: twice, stepRunId: id, path: "src/notes.md" },
      { named: `attempt ${attempt}` },
    );
  sent("for each attempt");

  // Cancelled while a piece of the picture is on its way.
  let held;
  const reached = new Promise((resolve) => (held = resolve));
  const holds = ({ method, params }) => {
    if (method !== "files.read" || params.ref.kind !== "artifact" || params.offset === 0) return undefined;
    held();
    return "nothing";
  };
  Object.assign(way, { instead: holds });
  const stopped = await admit("give-paints", { vars: { word: OURS } });
  await reached;
  // The pictures the agent returned are copied meanwhile, on connections of their own.
  await ends.until("its last picture", async () => (await mediaOf(stopped)).some(({ size }) => size > MIB));
  record("cancelled", await daemon.call("runs.cancel", { runId: stopped }, { quiet: true }));
  await ended(stopped);
  Object.assign(way, { instead: undefined });
  await story("cancelled while it is brought back", stopped);
  sent("until it was cancelled");

  // A run that was given to this daemon too: whoever gave it is told that the file may be further on.
  const origin = {
    workspaceId: "00000000-0000-4000-8000-000000000001",
    runId: "run_01ARZ3NDEKTSV4RRFFQ69G5FAV",
    stepRunId: "step_01ARZ3NDEKTSV4RRFFQ69G5FAV",
  };
  const handed = await admit("give-looks", { vars: { word: OURS }, origin });
  await asked(handed);
  const handedStep = (await stepsOf(handed)).give;
  await ends.until("its last picture", async () => (await mediaOf(handed)).some(({ size }) => size > MIB));
  way.said.splice(0);
  for (const [named, more] of [
    ["of the run", {}],
    ["of the step", { stepRunId: handedStep }],
  ])
    for (const path of ["README.md", "src/notes.md", "src/nothing", "../outside.txt"])
      await show({ kind: "workspace", runId: handed, path, ...more }, { named: `handed on, ${named}: ${path}` });
  sent("for what was handed on");
  await daemon.call("runs.cancel", { runId: handed }, { quiet: true });
  await ended(handed);
  await wait(1_000);
  way.said.splice(0);

  // ---------------------------------------------------------------- what is on record here

  const records = join(workspace, ".orrery", "delegations");
  const steps = join(records, "steps");
  const of = (dir, runId) =>
    readdirSync(dir)
      .filter((name) => name.endsWith(".json"))
      .map((name) => join(dir, name))
      .find((file) => JSON.parse(readFileSync(file, "utf8")).parentRunId === runId);
  const [stepFile, receipt] = [of(steps, first), of(records, first)];
  record("what is on record", {
    step: stepFile && JSON.parse(readFileSync(stepFile, "utf8")),
    files: readdirSync(steps).length,
    others: readdirSync(steps).filter((name) => !name.endsWith(".json")),
  });
  const look = async (named, path = "src/notes.md") => {
    await show(refTo(path), { named });
    sent(named);
  };
  const edited = async (named, file, change) => {
    const was = existsSync(file) ? readFileSync(file) : undefined;
    const now = change(was && JSON.parse(was));
    if (now === undefined) rmSync(file, { force: true });
    else writeFileSync(file, typeof now === "string" ? now : JSON.stringify(now));
    await look(named);
    if (was) writeFileSync(file, was);
  };
  for (const [named, change] of [
    ["another workspace", { workspaceId: "00000000-0000-4000-8000-000000000000" }],
    ["another principal", { principalId: "somebody-else" }],
    ["another remote", { profile: "elsewhere" }],
    ["another run there", { remoteRunId: "run_none" }],
    ["another step", { stepRunId: "step_none" }],
    ["another run here", { parentRunId: "run_none" }],
    ["another version", { version: 2 }],
    ["no run there", { remoteRunId: "" }],
  ])
    await edited(`with a record of ${named}`, stepFile, (now) => ({ ...now, ...change }));
  await edited("with a record that is none", stepFile, () => "nonsense");
  await edited("without a record of the step", stepFile, () => undefined);
  const stepRecord = readFileSync(stepFile);
  rmSync(stepFile);
  await edited("with a receipt that was at more than one run", receipt, (now) => ({ ...now, generation: 1 }));
  await edited("with a receipt of no run", receipt, ({ remoteRunId: _, ...now }) => now);
  await edited("with a receipt that is none", receipt, () => "nonsense");
  await edited("with neither record nor receipt", receipt, () => undefined);
  writeFileSync(stepFile, stepRecord);

  // ---------------------------------------------------------------- once it starts again

  await daemon.stop();
  const config = join(workspace, "orrery.config.yaml");
  const was = readFileSync(config, "utf8");
  for (const [named, options, change = (text) => text] of [
    ["only to read", { args: ["--read-only"] }],
    ["without the flag", { env: { ORRERY_INCUBATING: "", ORRERY_EXPERIMENTAL: "" } }],
    ["with another name for the other one", {}, (text) => text.replaceAll("The builder", "The “new” one")],
    ["without the other one", {}, (text) => text.replaceAll('"builder"', '"another"')],
    ["at another address", {}, (text) => text.replace(/"remotePort":\d+/, '"remotePort":1')],
  ]) {
    writeFileSync(config, change(was));
    daemon = await start(options);
    record("a daemon", named);
    await look(`${named}: a file`);
    await look(`${named}: no file`, "src/nothing");
    await daemon.stop();
  }
  writeFileSync(config, was);
  daemon = await start();
  auditHere = auditOf(daemon);
  const tokens = join(workspace, "auth", "remotes");
  const saved = readdirSync(tokens).map((name) => [join(tokens, name), readFileSync(join(tokens, name))]);
  for (const [file] of saved) rmSync(file);
  await look("once its enrollment is gone");
  for (const [file, body] of saved) writeFileSync(file, body, { mode: 0o600 });
  await look("once its enrollment is back");
  const { credentials } = JSON.parse(readFileSync(join(builder.dir, "auth", "credentials.json"), "utf8"));
  const { revoke } = credentialsOf({ workspace: builder.dir, record: () => undefined }, env);
  for (const { id, principal } of credentials)
    if (!/^local/.test(typeof principal === "string" ? principal : principal.id)) await revoke(id);
  await look("once its credential is revoked");
  await auditHere("at the end");
  audit("at the end");
  await daemon.stop();
  endOf(workspace, record);
}
