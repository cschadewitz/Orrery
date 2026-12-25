// What `remotes.list` and `remotes.binding` answer for a configuration and the files beside it, with the
// text a binding is the hash of, and what `remotes.enroll` refuses before it opens a tunnel.
import crypto from "node:crypto";
import { chmodSync, mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { syncBuiltinESMExports } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import "../../../packages/daemon/src/index.ts";
import { remotesModel } from "../../../packages/daemon/src/delegation/remotes-model.ts";

const credentialId = "AAAAAAAAAAA_";
const token = (id) => `orca1.${id}.${"s".repeat(43)}`;
const key = "AAAAC3NzaC1lZDI1NTE5AAAAIJ1PEXp5bQcW4Nwqk9sTVx0yBdaWuBTnbmYPKwVNEoHk";
const pin = `build.example ssh-ed25519 ${key}\n`;
const fingerprint = `SHA256:${"A".repeat(43)}`;

/** Runs `run` with the TypeScript's own `createHash` watched: its answer, and each text hashed on the way. */
function watched(run) {
  const { createHash } = crypto;
  const texts = [];
  crypto.createHash = (...args) => {
    const hash = createHash(...args);
    const update = hash.update.bind(hash);
    hash.update = (data, ...rest) => {
      if (typeof data === "string") texts.push(data);
      update(data, ...rest);
      return hash;
    };
    return hash;
  };
  syncBuiltinESMExports();
  try {
    return { answer: run(), texts };
  } finally {
    crypto.createHash = createHash;
    syncBuiltinESMExports();
  }
}
const sha256 = (text) => crypto.createHash("sha256").update(text).digest("hex");

/** Writes `files` below `dir`, readable by this user alone but for those whose mode is given. `null` is a directory. */
function write(dir, files) {
  for (const [name, content] of Object.entries(files)) {
    const file = join(dir, name);
    if (content === null) {
      mkdirSync(file, { recursive: true });
      continue;
    }
    mkdirSync(dirname(file), { recursive: true });
    writeFileSync(file, content.text ?? content);
    chmodSync(file, content.mode ?? 0o600);
  }
}

const FLAGS = { "coordinator-remote": "ORRERY_INCUBATING" };
/** Runs `run` in a directory of its own that holds `files`, with only `flags` on. */
async function beside({ files = {}, flags = [] }, run) {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), "orrery-remotes-")));
  const saved = { ...process.env };
  delete process.env.ORRERY_INCUBATING;
  process.env.ORRERY_EXPERIMENTAL = flags.filter((flag) => !FLAGS[flag]).join(",");
  const incubating = flags.filter((flag) => FLAGS[flag]);
  if (incubating.length) process.env.ORRERY_INCUBATING = incubating.join(",");
  try {
    write(dir, files);
    return await run(dir);
  } finally {
    for (const name of ["ORRERY_EXPERIMENTAL", "ORRERY_INCUBATING"])
      if (saved[name] === undefined) delete process.env[name];
      else process.env[name] = saved[name];
    rmSync(dir, { recursive: true });
  }
}

/** A refusal, with the directory left out. */
const refusal = (error, dir) => ({
  code: error.code ?? null,
  message: error.message.replaceAll(dir, "{dir}"),
  details: error.details ?? null,
});

const source = (dir, config, more = {}) => ({
  configDir: dir,
  config: () => config,
  receiptsDir: join(dir, "delegations"),
  principal: async (purpose = "delegation") => `${purpose}-principal`,
  admitted: () => true,
  tunnel: () => {
    throw new Error("no tunnel may be opened");
  },
  ...more,
});

const plain = { id: "box", destination: "ops@build.example" };
const whole = {
  id: "box",
  name: 'Bü"ild\\ box\u2028',
  destination: "build.example",
  sshPort: 2222,
  identityFile: "/keys/id",
  jump: { destination: "me@gate", sshPort: 22, identityFile: "/keys/gate" },
  remotePort: 9000,
  serverCommand: "/opt/orrery",
  serverConfig: "/srv/orrery/orrery.config.yaml",
  credentialFile: "secrets/box.token",
};
const bound = { ...plain, tailnet: { node: "nABC123" } };
const delegates = (more) => ({ id: "a", type: "orrery-daemon", workflow: "build", profile: "box", ...more });

const route = {
  destination: "ops@build.example",
  sshPort: null,
  jump: null,
  remotePort: 6722,
  serverCommand: null,
  serverConfig: null,
};
const record = {
  version: 1,
  profile: "box",
  route,
  keys: "keys",
  workspaceId: "workspace",
  principalId: "me",
  credentialId,
  enrolledAt: "2026-12-25T00:00:00.000Z",
};
const named = (purpose) => (purpose === "delegation" ? "" : `.${purpose}`);
/** A purpose's record and its token file, as an enrollment that issued the credential leaves them. */
const issued = (purpose, more = {}) => ({
  [`auth/remotes/box${named(purpose)}.json`]: JSON.stringify({
    ...record,
    ...(purpose === "delegation" ? {} : { purpose }),
    issued: true,
    tokenFile: `box${named(purpose)}.${credentialId}.token`,
    label: `orrery-${purpose}-box-0123456789abcdef`,
    ...more,
  }),
  [`auth/remotes/box${named(purpose)}.${credentialId}.token`]: `${token(credentialId)}\n`,
});
const pasted = {
  "auth/remotes/box.json": JSON.stringify({ ...record, tokenFile: `box.${credentialId}.token` }),
  [`auth/remotes/box.${credentialId}.token`]: `${token(credentialId)}\n`,
};
const saved = (text = token("BBBBBBBBBBBB")) => ({ "auth/remotes/box.token": text });
const every = ["daemon-dashboard", "coordinator", "coordinator-remote"];

const reviews = {
  "nothing beside it": { remotes: [plain] },
  "every field": { remotes: [whole], files: { "secrets/box.token": token(credentialId) } },
  "a saved credential": { remotes: [plain], files: saved() },
  "a saved answer of auth issue": { remotes: [plain], files: saved(JSON.stringify({ token: token("BBBBBBBBBBBB") })) },
  "a file that holds no credential": { remotes: [plain], files: saved("password") },
  "a file that cannot be read": { remotes: [plain], files: saved(null) },
  pins: {
    remotes: [plain, { ...whole, id: "far" }, { ...whole, id: "near" }],
    files: {
      "auth/remotes/box.known_hosts": pin + pin.replace("J1P", "K2P"),
      "auth/remotes/box.known_hosts.jump": pin,
      "auth/remotes/far.known_hosts": pin,
      "auth/remotes/far.known_hosts.jump": pin.replace("J1P", "K2P"),
    },
  },
  "an issued credential": { remotes: [plain], files: { ...issued("delegation"), ...saved() } },
  "a route that changed": { remotes: [{ ...plain, sshPort: 22 }], files: issued("delegation") },
  "a route that is none": { remotes: [{ ...plain, destination: "-oProxyCommand=x" }], files: issued("delegation") },
  "a pasted credential": { remotes: [plain], files: { ...pasted, ...saved() } },
  "a pasted credential that is gone": {
    remotes: [plain],
    files: { "auth/remotes/box.json": pasted["auth/remotes/box.json"] },
  },
  "a pasted credential of another id": {
    remotes: [plain],
    files: { ...pasted, [`auth/remotes/box.${credentialId}.token`]: token("BBBBBBBBBBBB") },
  },
  "a record that is none": { remotes: [plain], files: { "auth/remotes/box.json": "{" } },
  "another remote's record": {
    remotes: [plain],
    files: { "auth/remotes/box.json": JSON.stringify({ ...record, profile: "other" }) },
  },
  "purposes offered": { remotes: [plain], flags: every },
  "one purpose offered": { remotes: [plain], flags: ["daemon-dashboard", "coordinator"] },
  "purposes enrolled": {
    remotes: [plain],
    flags: every,
    files: { ...issued("dashboard", { expiresAt: "2027-03-25T00:00:00.000Z" }), ...issued("coordinator") },
  },
  "purposes unreadable": {
    remotes: [plain],
    flags: every,
    files: {
      "auth/remotes/box.dashboard.json": JSON.stringify(record),
      ...issued("coordinator", { profile: "other", tokenFile: undefined, label: undefined, issued: undefined }),
    },
  },
  "purposes enrolled and not offered": { remotes: [plain], files: issued("dashboard") },
  "a tailnet node": { remotes: [bound], flags: ["tailnet-hosts"], files: issued("delegation") },
  "a named tailnet node over its route": {
    remotes: [{ ...plain, tailnet: { node: "nABC123", name: "Box.Tail.ts.net" } }],
    flags: ["tailnet-hosts"],
    files: issued("delegation", { route: { ...route, tailnet: "nABC123" } }),
  },
  "a tailnet node without the flag": {
    remotes: [bound],
    files: issued("delegation", { route: { ...route, tailnet: "nABC123" } }),
  },
  workflows: {
    remotes: [plain, { ...plain, id: "old" }],
    flags: ["tailnet-hosts"],
    agents: [
      delegates({ id: "a", workflow: "fix" }),
      delegates({ id: "b", workflow: "Fix" }),
      delegates({ id: "c", workflow: "assemble", profile: undefined, pool: "builders" }),
      delegates({ id: "d", workflow: "fix", profile: undefined, pool: "builders" }),
      delegates({ id: "e", workflow: "zip", profile: undefined, pool: "other" }),
      { id: "f", type: "acp", command: "codex" },
    ],
    pools: [
      { id: "builders", remotes: ["old", "box"] },
      { id: "other", remotes: ["old"] },
    ],
  },
};

/** A binding with the text it is the hash of, or the refusal. */
function review(read, dir) {
  try {
    const { answer, texts } = watched(read);
    const hashed = texts.find((text) => answer.binding === `sha256:${sha256(text)}`);
    if (hashed === undefined) throw new Error("the binding is the hash of no text seen");
    return { ...answer, binding: hashed.replaceAll(JSON.stringify(dir).slice(1, -1), "{dir}") };
  } catch (error) {
    if (error.code === undefined) throw error;
    return refusal(error, dir);
  }
}

const enrolls = { remotes: [plain], agents: [delegates()] };
const asks = (params) => ({ id: "box", hostKeys: [fingerprint], jumpHostKeys: [], ...params });
const reviewedAsks = (params) => asks({ expect: "as reviewed", ...params });
const refusals = {
  "a daemon without the fence": { ...enrolls, params: asks({ id: "nowhere", purpose: "dashboard" }), admitted: false },
  "a purpose behind a flag": { ...enrolls, params: asks({ id: "nowhere", purpose: "dashboard" }) },
  "a purpose behind two flags": {
    ...enrolls,
    params: asks({ purpose: "coordinator" }),
    flags: ["coordinator"],
    enrolledBy: "owner",
  },
  "a purpose that needs another flag": {
    ...enrolls,
    params: asks({ purpose: "coordinator" }),
    flags: ["coordinator-remote"],
    enrolledBy: "owner",
  },
  "a remote nobody configured": { ...enrolls, params: asks({ id: "nowhere", credential: "x", rotate: true }) },
  "a tailnet node nobody reviewed": { ...enrolls, remotes: [bound], params: asks(), flags: ["tailnet-hosts"] },
  "a tailnet node without the flag": { ...enrolls, remotes: [bound], params: reviewedAsks() },
  "another binding": {
    ...enrolls,
    params: asks({ expect: `sha256:${"0".repeat(64)}`, credential: "x", rotate: true }),
  },
  "a pasted credential to rotate": { ...enrolls, params: asks({ credential: "x", rotate: true }) },
  "an expiry for delegation": { ...enrolls, params: asks({ expiresAt: "2027-06-01T00:00:00.000Z" }) },
  "a remote that is no route": {
    ...enrolls,
    remotes: [{ ...plain, destination: "-oProxyCommand=x" }],
    params: asks({ credential: "x" }),
  },
  "a pasted dashboard credential": {
    ...enrolls,
    params: asks({ purpose: "dashboard", credential: token(credentialId) }),
    flags: every,
  },
  "a coordinator link nobody owns": { ...enrolls, params: asks({ purpose: "coordinator" }), flags: every },
  "a pasted coordinator credential": {
    ...enrolls,
    params: asks({ purpose: "coordinator", credential: token(credentialId) }),
    flags: every,
  },
  "a past expiry": {
    ...enrolls,
    params: asks({ purpose: "dashboard", expiresAt: "2020-01-01T00:00:00.000Z" }),
    flags: every,
  },
  "an expiry that is no date": { ...enrolls, params: asks({ purpose: "dashboard", expiresAt: "soon" }), flags: every },
  "a pasted text that is no credential": { ...enrolls, params: asks({ credential: "password" }) },
  "no host key": { ...enrolls, params: asks({ hostKeys: [], credential: token(credentialId) }) },
  "nothing to delegate": { remotes: [plain], params: asks() },
  "a saved credential others can read": {
    ...enrolls,
    params: asks(),
    files: { "auth/remotes/box.token": { text: token(credentialId), mode: 0o644 } },
  },
  "a saved file that holds no credential": { ...enrolls, params: asks(), files: saved("password") },
  ...Object.fromEntries(
    ["verified", "locked"].flatMap((stage) =>
      [
        [`a credential saved once ${stage}`, { files: pasted, change: saved() }],
        [`a credential changed once ${stage}`, { files: saved(), change: saved(token(credentialId)) }],
        [`a credential spoilt once ${stage}`, { files: saved(), change: saved("password") }],
        [`a credential pasted once ${stage}`, { files: saved(), change: pasted }],
      ].map(([name, more]) => [name, { ...enrolls, params: reviewedAsks(), ...more, at: stage }]),
    ),
  ),
  "a purpose's credential source changed": {
    ...enrolls,
    params: reviewedAsks({ purpose: "dashboard" }),
    flags: every,
    change: saved(),
    at: "locked",
  },
  "a credential changed that nobody reviewed": {
    ...enrolls,
    params: asks(),
    files: saved(),
    change: saved("password"),
    at: "locked",
  },
};
const casesOf = (cases) => Object.entries(cases).map(([name, input]) => ({ name, input }));

export default {
  reviewed: {
    run: ({ remotes, agents = [], pools = [], ...files }) =>
      beside(files, (dir) => {
        const model = remotesModel(source(dir, { remotes, agents, pools }));
        return {
          list: model.list(),
          bindings: remotes.map(({ id }) => review(() => model.binding({ id }), dir)),
          tailnetBindings: remotes.map(({ id }) => review(() => model.tailnetBinding({ id }), dir)),
        };
      }),
    cases: casesOf(reviews),
  },
  refused: {
    run: ({ remotes, agents = [], params, admitted = true, enrolledBy, at, change, ...files }) =>
      beside(files, async (dir) => {
        const more = {
          admitted: () => admitted,
          onCredentialCheck: (stage) => {
            if (stage === at) write(dir, change);
          },
        };
        const model = remotesModel(source(dir, { remotes, agents }, more));
        const expect =
          params.expect === "as reviewed" ? { expect: model.tailnetBinding({ id: params.id }).binding } : {};
        try {
          await model.enroll({ ...params, ...expect }, enrolledBy);
        } catch (error) {
          return refusal(error, dir);
        }
        throw new Error("enrolled");
      }),
    cases: casesOf(refusals),
  },
};
