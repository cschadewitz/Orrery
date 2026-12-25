/**
 * What Orrery says of the machine it runs on: why a namespace could not be made (#1862), what in a
 * host's tables is a communication endpoint (#1026), and what keeps a host off the Codex gate's route.
 */
import { namespacePreflightLine, probeAgentSandbox } from "../../../packages/agents/src/agent-sandbox-probe.js";
import { codexExecGateHostProblems } from "../../../packages/agents/src/codex-exec-gate-session.js";
import { hostIpcCaveat, hostIpcInventory } from "../../../packages/agents/src/host-ipc-inventory.js";

const SAID = [
  "",
  "bwrap: No permissions to create new namespace: Operation not permitted",
  "bwrap: No permissions to create a new namespace, likely because the kernel does not allow non-privileged user namespaces.",
  "bwrap: Creating new namespace failed: No space left on device",
  "bwrap: Creating new namespace failed: Permission denied",
  "bwrap: setting up uid map: Permission denied",
  "unshare: unshare failed: Operation not permitted",
  "unshare: cannot open /proc/self/uid_map: Permission denied",
  "bwrap: Failed to make / slave: Permission denied",
  "bwrap: pivot_root: Permission denied",
  "bwrap: Can't mount proc on /newroot/proc: Operation not permitted",
  "bwrap: Can't mount proc on /newroot/proc: Permission denied",
  "unshare: mount proc on\n  /proc failed",
  "bwrap: execvp /bin/true:\tNo such file or directory",
  "PERMISSION DENIED",
  "timed out",
];
const USERNS = "/proc/sys/kernel/apparmor_restrict_unprivileged_userns";
const LABEL = "/proc/self/attr/current";
const HOSTS = [
  {},
  { [USERNS]: "1" },
  { [USERNS]: "0", [LABEL]: "docker-default (enforce)\n" },
  { [USERNS]: "1", [LABEL]: "docker-default (enforce)\0" },
  { [USERNS]: "1", [LABEL]: "unconfined" },
  { [USERNS]: "1", [LABEL]: "" },
  { [USERNS]: "1", "/proc/self/attr/apparmor/current": "unconfined", [LABEL]: "docker-default" },
  { "/proc/sys/user/max_user_namespaces": "0" },
  { "/proc/sys/kernel/unprivileged_userns_clone": "0", [USERNS]: "1" },
];

function* attempts() {
  for (const host of HOSTS)
    for (const stderr of SAID) yield { input: { host, bubblewrap: "/usr/bin/bwrap", ran: { code: 1, stderr } } };
  for (const ran of [
    { code: 0, stderr: "a warning" },
    { code: null, stderr: "timed out" },
    { code: 2, stderr: "" },
  ])
    for (const programs of [
      { bubblewrap: "/usr/bin/bwrap" },
      { unshare: "/bin/unshare" },
      { bubblewrap: "/bin/bwrap", unshare: "/bin/unshare" },
      {},
      { platform: "darwin", bubblewrap: "/usr/bin/bwrap" },
    ])
      yield { input: { host: {}, ...programs, ran } };
}

async function probed({ platform = "linux", host, bubblewrap = null, unshare = null, ran }) {
  const runs = [];
  const run = async (...asked) => (runs.push(asked), ran);
  const readSysctl = (path) => host[path];
  const status = await probeAgentSandbox({ platform, bubblewrap, unshare, readSysctl, run });
  return { runs, line: namespacePreflightLine(status) };
}

const UNIX = "Num       RefCount Protocol Flags    Type St Inode Path";
const TCP = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode";
const unix = (flags, path) => `0000000000000001: 00000002 00000000 ${flags} 0001 01  101${path}`;
const tcp = (local, state) => `   0: ${local} 00000000:0000 ${state} 00000000:00000000 00:00000000 00000000 0 0 1 1`;

function* tables() {
  const files = (rows) => ({
    "/proc/net/unix": [UNIX, ...(rows.unix ?? []), ""].join("\n"),
    "/proc/net/tcp": [TCP, ...(rows.tcp ?? []), ""].join("\n"),
    "/proc/net/tcp6": [TCP, ...(rows.tcp6 ?? []), ""].join("\n"),
  });
  for (const flags of ["00010000", "00000000", "00030000", "0001ffff", "00020000", "zz", ""])
    for (const path of [" /run/a.sock", " @abstract", " @", " relative", " /with  two   spaces", "", " ", " /closed"])
      yield { input: { files: files({ unix: [unix(flags, path)] }) } };
  for (const state of ["0A", "01", "0a", ""])
    for (const local of ["0100007F:1F90", "00000000:0016", "FFFFFFFF:FFFF", "0100007F", ":", ""])
      yield { input: { files: files({ tcp: [tcp(local, state)] }) } };
  for (const local of [
    "00000000000000000000000001000000:0050",
    "00000000000000000000000000000000:1F90",
    "B80D0120000000000000000001000000:01BB",
    "0000000000000000FFFF00000100007F:0016",
    "000080FE00000000FF565002BD2C0AFE:0277",
  ])
    yield { input: { files: files({ tcp6: [tcp(local, "0A"), tcp(local, "0A")] }) } };
  yield { input: { files: {} } };
  yield { input: { files: { "/proc/net/unix": "", "/proc/net/tcp": "", "/proc/net/tcp6": "" } } };
  for (const env of [
    {},
    { HOME: "/tmp" },
    { HOME: "relative", XDG_RUNTIME_DIR: "" },
    { XDG_RUNTIME_DIR: "/run/u/1", HOME: "/h" },
  ])
    yield { input: { files: files({}), env } };
}

async function looked({ files, env = {} }) {
  const inventory = await hostIpcInventory(env, {
    reads: {
      readFile: async (path) => {
        if (files[path] === undefined) throw Object.assign(new Error("gone"), { code: "ENOENT" });
        return files[path];
      },
      readdir: async function* () {},
      writable: async (path) => path !== "/closed",
    },
  });
  return { inventory, caveat: hostIpcCaveat(inventory) };
}

function* hosts() {
  const good = { platform: "linux", arch: "x64", bubblewrap: "/usr/bin/bwrap", unshare: "/usr/bin/unshare" };
  yield { input: good };
  for (const more of [{ platform: "darwin" }, { arch: "arm64" }, { bubblewrap: null }, { unshare: null }])
    yield { input: { ...good, ...more } };
  for (const systemCodexConfig of [[], ["config.toml"], ["managed_config.toml", "requirements.toml"]])
    yield { input: { ...good, systemCodexConfig } };
}

const undefinedForNull = (given) => Object.fromEntries(Object.entries(given).map(([k, v]) => [k, v ?? undefined]));

export default {
  sandbox: { run: probed, cases: attempts },
  inventory: { run: looked, cases: tables },
  gate: { run: (host) => codexExecGateHostProblems(undefinedForNull(host)), cases: hosts },
};
