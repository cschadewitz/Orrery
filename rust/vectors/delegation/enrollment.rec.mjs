// Enrollment records and journals as they are read, and what a configured remote turns into.
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, sep } from "node:path";
import "../../../packages/daemon/src/index.ts";
import {
  credentialIdOf,
  normalizeFingerprint,
  pendingRevokeFile,
  pinFingerprints,
  readEnrollment,
  readPendingRevokes,
  remoteCliCommand,
  routeOf,
} from "../../../packages/daemon/src/delegation/enrollment.ts";
import {
  delegationBinding,
  parseRemoteCredential,
  remoteFiles,
  remoteProfile,
} from "../../../packages/daemon/src/delegation/index.ts";
import { purposeRecordName } from "../../../packages/daemon/src/delegation/purposes.ts";

const route = {
  destination: "ops@build.example",
  sshPort: null,
  jump: null,
  remotePort: 7717,
  serverCommand: "orrery",
  serverConfig: null,
};
const credentialId = "AAAAAAAAAAA_";
const delegation = {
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
const tokenFile = (purpose) => `box${named(purpose)}.${credentialId}.token`;
const label = (purpose) => `orrery-${purpose}-box-0123456789abcdef`;
const recordOf = (purpose) => (purpose === "delegation" ? delegation : { ...delegation, purpose });
const issued = (purpose) => ({
  ...recordOf(purpose),
  issued: true,
  tokenFile: tokenFile(purpose),
  label: label(purpose),
});

/** Records of a purpose, whole and spoilt. */
const records = (purpose) => [
  recordOf(purpose),
  issued(purpose),
  { ...recordOf(purpose), tokenFile: tokenFile(purpose) },
  // Keys in another order are read into the record's own.
  Object.fromEntries(Object.entries(issued(purpose)).reverse()),
  {
    ...issued(purpose),
    route: { ...route, sshPort: 2222, jump: { destination: "gate", sshPort: 22 }, tailnet: "n1", serverConfig: "a b" },
  },
  { ...issued(purpose), label: undefined },
  { ...issued(purpose), tokenFile: undefined },
  { ...issued(purpose), issued: false },
  { ...recordOf(purpose), label: label(purpose) },
  { ...issued(purpose), credentialId: "BBBBBBBBBBBB" },
  { ...issued(purpose), profile: "other" },
  { ...issued(purpose), tokenFile: undefined, label: label("elsewhere") },
  { ...issued(purpose), tokenFile: tokenFile(purpose === "dashboard" ? "delegation" : "dashboard") },
  { ...issued(purpose), tokenFile: `../${tokenFile(purpose)}` },
  { ...recordOf(purpose), expiresAt: "2027-01-01T00:00:00.000Z" },
  { ...recordOf(purpose), expiresAt: "someday" },
  { ...recordOf(purpose), enrolledBy: "local-owner" },
  { ...recordOf(purpose), enrolledBy: "" },
  { ...recordOf(purpose), enrolledBy: "x".repeat(257) },
  { ...recordOf(purpose), enrolledBy: null },
  { ...recordOf(purpose), extra: 1 },
  { ...recordOf(purpose), version: 2, keys: "", route: { ...route, extra: true, tailnet: "" } },
  { ...recordOf(purpose), route: undefined },
];
const read = [
  ...["delegation", "dashboard", "coordinator"].flatMap((purpose) =>
    records(purpose).map((record) => ({ input: { purpose, text: JSON.stringify(record) } })),
  ),
  { input: { purpose: "dashboard", text: JSON.stringify(delegation) } },
  { input: { purpose: "delegation", text: JSON.stringify(recordOf("dashboard")) } },
  { input: { purpose: "delegation", text: JSON.stringify({ ...delegation, purpose: "delegation" }) } },
  { input: { purpose: "coordinator", text: JSON.stringify({ ...delegation, purpose: 7 }) } },
  { input: { purpose: "delegation", text: "[]" } },
  { input: { purpose: "delegation", text: "null" } },
  { input: { purpose: "delegation", text: '"text"' } },
];

const entry = (purpose) => ({
  label: label(purpose),
  principal: "me",
  credentialId,
  tokenFile: tokenFile(purpose),
  route,
  keys: "keys",
  workspaceId: "workspace",
  reason: "replaced by a newer enrollment",
  since: "2026-12-25T00:00:00.000Z",
  unresolved: "why",
});
const { credentialId: _id, tokenFile: _file, workspaceId: _at, unresolved: _why, ...asked } = entry("delegation");
const journals = ["delegation", "dashboard", "coordinator"].flatMap((purpose) =>
  [
    { version: 1, entries: [] },
    { version: 1, entries: [entry(purpose), { ...asked, label: label(purpose) }] },
    { version: 1, entries: [entry(purpose), { ...entry(purpose), credentialId: "BBBBBBBBBBBB" }] },
    { version: 1, entries: [{ ...entry(purpose), credentialId: undefined }] },
    { version: 1, entries: [{ ...entry(purpose), label: label("elsewhere"), keys: "", extra: 1 }] },
    // A failed format lets the refinement run; a wrong type or a stray key does not.
    {
      version: 1,
      entries: [
        { ...entry(purpose), tokenFile: "elsewhere" },
        { ...entry(purpose), tokenFile: "elsewhere", keys: 1 },
        { ...entry(purpose), tokenFile: "elsewhere", reason: undefined },
        entry(purpose),
      ],
    },
    { version: 2, entries: [], more: true },
    { version: 1 },
  ].map((journal) => ({ input: { purpose, text: JSON.stringify(journal) } })),
);

/** A value read from a file, or the error with the file's directory left out. */
function inFile(purpose, suffix, text, reading) {
  const dir = mkdtempSync(join(tmpdir(), "orrery-record-"));
  try {
    const file = join(dir, purposeRecordName("box", purpose));
    writeFileSync(suffix(file), text);
    // The text, because what is written back and digested depends on the order of the keys.
    return { text: JSON.stringify(reading(file)) };
  } catch (error) {
    return { code: error.code ?? null, message: error.message.replaceAll(dir + sep, "") };
  } finally {
    rmSync(dir, { recursive: true });
  }
}

const remotes = [
  { id: "box", destination: "ops@build.example" },
  {
    id: "box",
    name: "Build box",
    destination: "build.example",
    sshPort: 2222,
    identityFile: "/keys/id",
    jump: { destination: "me@gate", sshPort: 22, identityFile: "/keys/gate" },
    remotePort: 9000,
    serverCommand: "/opt/orrery",
    serverConfig: "/srv/orrery/orrery.config.yaml",
    credentialFile: "secrets/box.token",
  },
  { id: "box", destination: "ops@Build.Example", tailnet: { node: "nABC123" }, credentialFile: "/abs/box.token" },
  { id: "box", destination: "build", tailnet: { node: "nABC123", name: "Box.Tail.ts.net" }, serverConfig: "" },
  { id: "box", destination: "-oProxyCommand=x", sshPort: 70000, serverCommand: "a;b" },
  { id: "Box Two", destination: "build.example", jump: { destination: "-J" } },
];
const agents = [
  { id: "a", workflow: "fix" },
  { id: "a", workflow: "fix", promptVar: "task", gitRef: "main" },
];
/** A result, or the refusal. */
const attempt = (run) => {
  try {
    return run();
  } catch (error) {
    return { code: error.code, message: error.message, details: error.details };
  }
};
const withTailnet = (run) => {
  process.env.ORRERY_EXPERIMENTAL = "tailnet-hosts";
  try {
    return run();
  } finally {
    delete process.env.ORRERY_EXPERIMENTAL;
  }
};

const key = "AAAAC3NzaC1lZDI1NTE5AAAAIJ1PEXp5bQcW4Nwqk9sTVx0yBdaWuBTnbmYPKwVNEoHk";
const token = `orca1.${credentialId}.${"s".repeat(43)}`;

export default {
  read: {
    run: ({ purpose, text }) =>
      inFile(
        purpose,
        (file) => file,
        text,
        (file) => readEnrollment(file, purpose),
      ),
    cases: read,
  },
  journal: {
    run: ({ purpose, text }) => inFile(purpose, pendingRevokeFile, text, (file) => readPendingRevokes(file, purpose)),
    cases: journals,
  },
  remote: {
    run: (remote) =>
      attempt(() => {
        const profile = withTailnet(() => remoteProfile(remote));
        return {
          profile,
          route: JSON.stringify(routeOf(profile)),
          files: remoteFiles("/etc/orrery", remote),
          command: remoteCliCommand(remote, "auth", "list"),
          bindings: agents.map((agent) => delegationBinding(issued("delegation"), profile, agent, "g1")),
        };
      }),
    cases: remotes.map((input) => ({ input })),
  },
  "flag-off": {
    run: (remote) => attempt(() => remoteProfile(remote)),
    cases: [{ input: remotes[0] }, { input: remotes[2] }],
  },
  fingerprint: {
    run: (text) => attempt(() => normalizeFingerprint(text)),
    cases: [
      `SHA256:${"a".repeat(43)}`,
      ` SHA256:${"a".repeat(43)}=\n`,
      `SHA256:${"a".repeat(43)}==`,
      `SHA256:${"a".repeat(42)}`,
      `sha256:${"a".repeat(43)}`,
      "",
    ].map((input) => ({ input })),
  },
  pins: {
    run: (text) => {
      const dir = mkdtempSync(join(tmpdir(), "orrery-pins-"));
      try {
        writeFileSync(join(dir, "known_hosts"), text);
        return pinFingerprints(join(dir, "known_hosts"));
      } finally {
        rmSync(dir, { recursive: true });
      }
    },
    cases: [
      "",
      `build.example ssh-ed25519 ${key}\n`,
      `# comment ssh-ed25519 ${key}\n[build.example]:2222 ssh-ed25519 ${key} a comment\r\n|1|x|y ssh-rsa AAAA==\n`,
      ` indented ssh-ed25519 ${key}\nshort ssh-ed25519\nodd ssh-ed25519 not*base64\n`,
    ].map((input) => ({ input })),
  },
  credential: {
    run: (text) => ({ token: parseRemoteCredential(text) ?? null, id: credentialIdOf(text) }),
    cases: [
      token,
      `\n ${token}\n`,
      JSON.stringify({ token, credential: { id: credentialId } }),
      JSON.stringify({ token: 7 }),
      "{",
      "{}",
      `${token}x`,
      "",
    ].map((input) => ({ input })),
  },
};
