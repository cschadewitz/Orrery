/**
 * Install and sign in agents on a managed server from the client (#1236), Node-only like
 * `server-courier`: the server needs no npm, no registry access and no terminal.
 *
 * This computer downloads the pinned npm tarballs for the agent (`HOST_AGENT_LOCK`, each
 * checked against npm's sha512 integrity, and kept in a cache here so a second server needs no
 * download), carries them over the profile's pinned ssh into a courier directory, and
 * `tools/deploy/orrery-host-agents.py`, sent as `python3 -` like the setup, checks them again and
 * unpacks them under the server root. No package's install script runs anywhere.
 *
 * Sign-in is the agent's own, run on the server on the agent's own profile there: with no
 * terminal it prints a link and a one-time code, which this module picks out of its output and
 * hands to the caller to show. The person approves in their own browser; the credential is
 * written by the agent, on the server. No key or token goes from this computer to the server.
 *
 * Behind the experimental `tailnet-hosts` flag: nothing calls it while the flag is off.
 */
import { createHash } from "node:crypto";
import {
  createReadStream,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  renameSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { HOST_AGENT_LOCK, type HostAgentPackage } from "./host-agents-lock.js";
export type { HostAgentPackage } from "./host-agents-lock.js";
import type { RemoteCommand } from "./remote-access.js";
import {
  CourierRefused,
  dropCourier,
  fileSha256,
  pushCourier,
  type CourierFetch,
  type CourierFile,
  type CourierPackage,
  type CourierTransport,
} from "./server-courier.js";

/** The program the server runs, as shipped: `server-setup/` in a packaged app, `tools/deploy/` in a checkout. */
export const HOST_AGENTS_SCRIPT = "orrery-host-agents.py";
/** The reviewed lock it checks every carried package against, shipped beside it. */
export const HOST_AGENTS_LOCK_FILE = "host-agents.lock.json";

/** What this Orrery can put on a server, by agent id. */
export interface HostAgent {
  id: string;
  name: string;
  version: string;
  /** The origins its sign-in link may be on: any other link it prints is not shown. */
  loginOrigins: readonly string[];
  /**
   * How it is signed in: `device-code`, Orrery runs its own sign-in on the server and shows the
   * link and code; `yourself`, the person runs its sign-in on the server and Orrery never takes
   * part (Claude Code: the unmodified binary, the person's own account).
   */
  signIn: "device-code" | "yourself";
  /** The executable inside the install (`files/…`), as the server program records it. */
  binary: string;
  /** For `yourself`: the executable inside the install (`files/…`) whose own sign-in the person runs. */
  executable?: string;
}

export const HOST_AGENTS: Readonly<Record<string, HostAgent>> = {
  codex: {
    id: "codex",
    name: "Codex",
    version: HOST_AGENT_LOCK.codex!.version,
    loginOrigins: ["https://auth.openai.com"],
    signIn: "device-code",
    binary: "node_modules/@openai/codex-linux-x64/vendor/x86_64-unknown-linux-musl/bin/codex",
  },
  copilot: {
    id: "copilot",
    name: "GitHub Copilot CLI",
    version: HOST_AGENT_LOCK.copilot!.version,
    loginOrigins: ["https://github.com"],
    signIn: "device-code",
    binary: "node_modules/@github/copilot-linux-x64/copilot",
  },
  claude: {
    id: "claude",
    name: "Claude Code",
    version: HOST_AGENT_LOCK.claude!.version,
    loginOrigins: [],
    signIn: "yourself",
    binary: "node_modules/@anthropic-ai/claude-agent-sdk-linux-x64/claude",
    executable: "node_modules/@anthropic-ai/claude-agent-sdk-linux-x64/claude",
  },
};

/** Thrown when an agent cannot be installed or signed in; the server says what changed, if anything. */
export class HostAgentRefused extends Error {
  override readonly name = "HostAgentRefused";
}

/** The agent for `id`, or a refusal naming the ones there are. */
export function hostAgent(id: string): HostAgent {
  const agent = Object.hasOwn(HOST_AGENTS, id) ? HOST_AGENTS[id] : undefined;
  if (!agent) throw new HostAgentRefused(`No agent called ${id}: choose ${Object.keys(HOST_AGENTS).join(" or ")}.`);
  return agent;
}

/**
 * `orrery-host-agents.py`, from the directory the setup's scripts are in, with the lock shipped
 * beside it embedded ahead of it: the server checks what was carried against this lock, never
 * against the carried list alone. `testing` replaces the lock and lowers the entry limit.
 */
export function hostAgentsProgram(dir: string, testing?: { lock?: string; entryLimit?: number }): string {
  const lock = testing?.lock ?? readFileSync(join(dir, HOST_AGENTS_LOCK_FILE), "utf8");
  const limit = testing?.entryLimit === undefined ? "" : `ENTRY_LIMIT = ${Math.trunc(testing.entryLimit)}\n`;
  return `EMBEDDED_LOCK = "${Buffer.from(lock).toString("base64")}"\n${limit}${readFileSync(join(dir, HOST_AGENTS_SCRIPT), "utf8")}`;
}

const TARBALL_LIMIT = 1024 ** 3;

function integrityOf(path: string): Promise<string> {
  return new Promise((resolve, reject) => {
    const hash = createHash("sha512");
    createReadStream(path)
      .on("error", reject)
      .on("data", (chunk) => hash.update(chunk))
      .on("end", () => resolve(`sha512-${hash.digest("base64")}`));
  });
}

/** An agent ready to carry: the courier package, and a directory the caller removes. */
export interface PreparedHostAgent {
  agent: HostAgent;
  dir: string;
  pkg: CourierPackage;
}

export interface PrepareHostAgentOptions {
  fetch: CourierFetch;
  /** Where downloaded tarballs are kept, by integrity, for the next server. */
  cacheDir: string;
  /** Test seam: the packages instead of the pinned ones. */
  packages?: readonly HostAgentPackage[];
}

/**
 * Every pinned tarball for the agent, from the cache here or downloaded into it, each checked
 * against its sha512 integrity; then `agent.json`, the list the server checks them against.
 */
export async function prepareHostAgent(id: string, options: PrepareHostAgentOptions): Promise<PreparedHostAgent> {
  const agent = hostAgent(id);
  const packages = options.packages ?? HOST_AGENT_LOCK[agent.id]?.packages ?? [];
  if (!packages.length) throw new HostAgentRefused(`No packages are pinned for ${agent.name}.`);
  mkdirSync(options.cacheDir, { recursive: true, mode: 0o700 });
  const dir = mkdtempSync(join(tmpdir(), "orrery-host-agent-"));
  try {
    const files: CourierFile[] = [];
    const listed: { path: string; file: string; integrity: string }[] = [];
    for (const [index, entry] of packages.entries()) {
      const key = Buffer.from(entry.integrity.slice("sha512-".length), "base64").toString("hex");
      const cached = join(options.cacheDir, `${key}.tgz`);
      if (!existsSync(cached) || (await integrityOf(cached)) !== entry.integrity) {
        const bytes = await options.fetch(entry.tarball, TARBALL_LIMIT);
        const got = `sha512-${createHash("sha512").update(bytes).digest("base64")}`;
        if (got !== entry.integrity)
          throw new HostAgentRefused(`${entry.path} ${entry.version} does not match its pinned integrity.`);
        const partial = `${cached}.${process.pid}.partial`;
        writeFileSync(partial, bytes, { mode: 0o600 });
        renameSync(partial, cached);
      }
      const name = `${String(index).padStart(3, "0")}.tgz`;
      files.push({ name, path: cached, sha256: await fileSha256(cached), size: statSync(cached).size });
      listed.push({ path: entry.path, file: name, integrity: entry.integrity });
    }
    const manifest = join(dir, "agent.json");
    writeFileSync(
      manifest,
      JSON.stringify({ agent: agent.id, version: agent.version, packages: listed }, null, 2) + "\n",
    );
    files.push({
      name: "agent.json",
      path: manifest,
      sha256: await fileSha256(manifest),
      size: statSync(manifest).size,
    });
    return { agent, dir, pkg: { version: agent.version, files } };
  } catch (error) {
    rmSync(dir, { recursive: true, force: true });
    throw error;
  }
}

/** What the server's program needs: the courier's commands, and one run with `python3 -` on stdin. */
export interface HostAgentTransport extends CourierTransport {
  exec(command: readonly string[], timeoutMs?: number, input?: string): Promise<{ code: number; stdout: string }>;
}

/** Unpacking a large agent on a small host. */
const INSTALL_TIMEOUT_MS = 10 * 60_000;
const STATUS_TIMEOUT_MS = 3 * 60_000;
const LINE = /^orrery-agents: (\{.*\})$/;

function records(stdout: string): Record<string, unknown>[] {
  const found: Record<string, unknown>[] = [];
  for (const line of stdout.split("\n")) {
    const match = LINE.exec(line);
    if (!match) continue;
    try {
      const value: unknown = JSON.parse(match[1]!);
      if (value && typeof value === "object" && !Array.isArray(value)) found.push(value as Record<string, unknown>);
    } catch {
      // Not ours.
    }
  }
  return found;
}

function refusal(found: readonly Record<string, unknown>[]): string | undefined {
  const refused = found.find((record) => record.result === "refused");
  return refused
    ? (typeof refused.detail === "string" ? refused.detail : "The server refused.").slice(0, 2000)
    : undefined;
}

/** Where an agent is on the server once installed. */
export interface HostAgentInstalled {
  agent: string;
  version: string;
  /** `changed`: installed now; `ok`: exactly this install was already there. */
  result: "changed" | "ok";
  dir: string;
  /** The agent's own profile on the server (`CODEX_HOME`, `COPILOT_HOME`). */
  home: string;
  binary: string;
}

const SERVER_PATH = /^\/[A-Za-z0-9._/@-]{1,1000}$/;

/** Carry a prepared agent to the server and install it there. */
export async function installHostAgent(
  transport: HostAgentTransport,
  prepared: PreparedHostAgent,
  program: string,
): Promise<HostAgentInstalled> {
  let scratch;
  try {
    scratch = await pushCourier(transport, prepared.pkg);
  } catch (error) {
    if (error instanceof CourierRefused) throw new HostAgentRefused(`${error.message}. Nothing was installed.`);
    throw error;
  }
  try {
    const ran = await transport.exec(
      ["python3", "-", "install", "--scratch", scratch.path],
      INSTALL_TIMEOUT_MS,
      program,
    );
    const found = records(ran.stdout);
    const refused = refusal(found);
    if (refused) throw new HostAgentRefused(refused);
    const done = found.find((record) => record.step === "install");
    if (ran.code !== 0 || !done || (done.result !== "changed" && done.result !== "ok"))
      throw new HostAgentRefused(
        ran.code === 127 ? "The server has no python3." : `The server could not install ${prepared.agent.name}.`,
      );
    const { dir, home, binary } = done;
    if (
      done.agent !== prepared.agent.id ||
      done.version !== prepared.agent.version ||
      ![dir, home, binary].every((path) => typeof path === "string" && SERVER_PATH.test(path))
    )
      throw new HostAgentRefused("The server reported an install this computer did not ask for.");
    return {
      agent: prepared.agent.id,
      version: prepared.agent.version,
      result: done.result,
      dir: dir as string,
      home: home as string,
      binary: binary as string,
    };
  } finally {
    await dropCourier(transport, scratch);
  }
}

/** One agent's state on the server. */
export interface HostAgentStatus {
  agent: string;
  /** The pinned version, when it is installed exactly as recorded. */
  versions: string[];
  /** Other versions found there, which this Orrery does not run. */
  others: string[];
  signedIn: "yes" | "no" | "unknown";
  /** Why the pinned version there cannot be used (changed since install, say). */
  problem?: string;
  /**
   * The server config entry that runs it, once the pinned version is installed: built here from
   * the managed root the server reports, like `signInCommand`, never taken from the server.
   */
  entry?: HostAgentConfigEntry;
  /**
   * For an agent the person signs in themselves, installed: what to run on the server to do it.
   * Built here, never taken from the server: only from the root it reports, and only when that
   * is a managed root (see `managedRoot`).
   */
  signInCommand?: string;
}

/**
 * The server root as the server reports it, when it is one a setup makes:
 * `<absolute home>/.local/share/orrery-server`, in plain path characters, with no `.` or `..`
 * component. Anything else is not used to build a command.
 */
function managedRoot(value: unknown): string | undefined {
  if (typeof value !== "string" || value.length > 512) return undefined;
  if (!/^(?:\/[A-Za-z0-9._-]+)+$/.test(value)) return undefined;
  if (!value.endsWith("/.local/share/orrery-server")) return undefined;
  if (value.split("/").some((part) => part === "." || part === "..")) return undefined;
  return value;
}

/**
 * What the person runs on the server to sign an agent in themselves: the agent's own sign-in, on
 * its profile, from the install this Orrery pins under `root`. Every part is fixed here.
 */
function signInCommandFor(agent: HostAgent, root: string): string | undefined {
  if (agent.signIn !== "yourself" || !agent.executable) return undefined;
  const { dir, home } = managedLayout(agent, root);
  return `CLAUDE_CONFIG_DIR=${home} ${dir}/files/${agent.executable} auth login`;
}

/** Where the pinned version of `agent` lives under the managed `root`: one layout for status, install and config. */
function managedLayout(agent: HostAgent, root: string): { dir: string; home: string; binary: string } {
  const dir = `${root}/agents/${agent.id}/${agent.version}`;
  return { dir, home: `${root}/agents/${agent.id}/home`, binary: `${dir}/files/${agent.binary}` };
}

/**
 * The managed root of an install the server reported, only when it is the pinned version laid
 * out exactly as a managed one is: its directory, profile and executable where `managedLayout`
 * puts them, under a managed root. Nothing is built from any other install.
 */
function installedRoot(installed: HostAgentInstalled): string | undefined {
  const agent = hostAgent(installed.agent);
  if (installed.version !== agent.version) return undefined;
  const suffix = `/agents/${agent.id}/${agent.version}`;
  if (!installed.dir.endsWith(suffix)) return undefined;
  const root = managedRoot(installed.dir.slice(0, -suffix.length));
  if (!root) return undefined;
  const layout = managedLayout(agent, root);
  return installed.dir === layout.dir && installed.home === layout.home && installed.binary === layout.binary
    ? root
    : undefined;
}

/** Every known agent's state on the server, from one run of the program there. */
export async function hostAgentStatus(transport: HostAgentTransport, program: string): Promise<HostAgentStatus[]> {
  const ran = await transport.exec(["python3", "-", "status"], STATUS_TIMEOUT_MS, program);
  const found = records(ran.stdout);
  const refused = refusal(found);
  if (refused) throw new HostAgentRefused(refused);
  const list = found.find((record) => Array.isArray(record.status))?.status as unknown[] | undefined;
  if (ran.code !== 0 || !list) throw new HostAgentRefused("The server could not report its agents.");
  return list.flatMap((item): HostAgentStatus[] => {
    if (!item || typeof item !== "object") return [];
    const { agent, versions, others, signedIn, problem } = item as Record<string, unknown>;
    if (typeof agent !== "string" || !Object.hasOwn(HOST_AGENTS, agent)) return [];
    const list = (value: unknown) =>
      Array.isArray(value) ? value.filter((v): v is string => typeof v === "string" && /^\d+\.\d+\.\d+$/.test(v)) : [];
    return [
      {
        agent,
        versions: list(versions),
        others: list(others),
        signedIn: signedIn === "yes" || signedIn === "no" ? signedIn : "unknown",
        ...(typeof problem === "string" ? { problem: problem.slice(0, 2000) } : {}),
        ...(command(agent, list(versions)) ?? {}),
        ...(configEntry(agent, list(versions)) ?? {}),
      },
    ];
  });
  function configEntry(id: string, versions: readonly string[]): { entry: HostAgentConfigEntry } | undefined {
    const agent = HOST_AGENTS[id]!;
    const root = managedRoot(found.find((record) => Array.isArray(record.status))?.root);
    return root && versions.includes(agent.version) ? { entry: hostAgentEntry(agent.id, root) } : undefined;
  }
  function command(id: string, versions: readonly string[]): { signInCommand: string } | undefined {
    const agent = HOST_AGENTS[id]!;
    const root = managedRoot(found.find((record) => Array.isArray(record.status))?.root);
    if (!root || !versions.includes(agent.version)) return undefined;
    const made = signInCommandFor(agent, root);
    return made ? { signInCommand: made } : undefined;
  }
}

/** What the person needs to approve a sign-in: the link to open, and the code to enter there. */
export interface HostAgentLoginPrompt {
  url?: string;
  code?: string;
}

/** Terminal escapes: CSI sequences and OSC strings (which cannot hold another escape). */
// eslint-disable-next-line no-control-regex
const ANSI = /\x1b\[[0-9;?]{0,64}[ -/]{0,8}[@-~]|\x1b\][^\x07\x1b]{0,2048}\x07/g;
/** The most of one line that is looked at: a sign-in prompt is short. */
const PROMPT_LINE_LIMIT = 4096;
/** A device code as Codex and GitHub print them: `ABCD-EFGH`, `ABCD-EFGHI`. */
const CODE = /\b([A-Z0-9]{4}-[A-Z0-9]{4,5})\b/;

/**
 * The sign-in link and code in one line of an agent's output, if any. Only an https link with
 * no credentials on one of `origins` is taken: an agent's output is shown to no one, and a link
 * elsewhere is never offered.
 */
export function loginPrompt(line: string, origins: readonly string[]): HostAgentLoginPrompt {
  const text = line.slice(0, PROMPT_LINE_LIMIT).replace(ANSI, "");
  const prompt: HostAgentLoginPrompt = {};
  for (const candidate of text.match(/https:\/\/[^\s"'<>]{1,2000}/g) ?? []) {
    try {
      const url = new URL(candidate.replace(/[.,;:)]+$/, ""));
      if (url.protocol === "https:" && !url.username && !url.password && origins.includes(url.origin)) {
        prompt.url = url.href;
        break;
      }
    } catch {
      // Not a link.
    }
  }
  const code = CODE.exec(text);
  if (code) prompt.code = code[1]!;
  return prompt;
}

/** Run a command on the server, following its lines, with `input` on stdin (`SshTunnel.execStreaming`). */
export type HostAgentStream = (
  command: readonly string[],
  onLine: (stream: "stdout" | "stderr", line: string) => void,
  input?: string,
) => RemoteCommand;

/** How long the person has to approve a sign-in in their browser. */
export const LOGIN_TIMEOUT_MS = 15 * 60_000;

/**
 * Sign the agent in on the server with its own device-code sign-in. `onPrompt` is called with
 * the link and the code as soon as the agent has printed both (or either, when it prints only
 * one), then again only if they change. Resolves once the agent reports success.
 */
export async function signInHostAgent(
  stream: HostAgentStream,
  id: string,
  program: string,
  onPrompt: (prompt: HostAgentLoginPrompt) => void,
  timeoutMs = LOGIN_TIMEOUT_MS,
  /** Ends the sign-in on the server: the person went away (its window closed, say). */
  signal?: AbortSignal,
): Promise<void> {
  if (signal?.aborted) throw new HostAgentRefused("The sign-in was cancelled.");
  const agent = hostAgent(id);
  if (agent.signIn === "yourself")
    throw new HostAgentRefused(
      `Orrery does not sign ${agent.name} in. Sign it in on the server yourself: its status shows the command to run there.`,
    );
  const seen: HostAgentLoginPrompt = {};
  let shown = "";
  let refused: string | undefined;
  let started = false;
  const command = stream(
    ["python3", "-", "login", "--agent", agent.id],
    (_, line) => {
      const ours = LINE.exec(line);
      if (ours) {
        const found = records(line);
        refused ??= refusal(found);
        if (found.some((record) => record.step === "login" && record.result === "started")) started = true;
        return;
      }
      if (!started) return;
      const prompt = loginPrompt(line, agent.loginOrigins);
      if (prompt.url) seen.url = prompt.url;
      if (prompt.code) seen.code = prompt.code;
      const key = `${seen.url ?? ""} ${seen.code ?? ""}`;
      if (key.trim() && key !== shown) {
        shown = key;
        onPrompt({ ...seen });
      }
    },
    program,
  );
  const timer = setTimeout(() => command.kill(), timeoutMs);
  const cancel = () => command.kill();
  signal?.addEventListener("abort", cancel, { once: true });
  try {
    const exit = await command.exit;
    if (signal?.aborted) throw new HostAgentRefused(`${agent.name}'s sign-in was cancelled.`);
    if (refused) throw new HostAgentRefused(refused);
    if (exit.kind === "exited" && exit.code === 0 && started) return;
    if (exit.kind === "exited" && exit.code === 127) throw new HostAgentRefused("The server has no python3.");
    if (exit.kind === "signalled" || exit.kind === "refused")
      throw new HostAgentRefused(`${agent.name} was not signed in: the sign-in was stopped or the connection ended.`);
    throw new HostAgentRefused(`${agent.name} was not signed in on the server.`);
  } finally {
    clearTimeout(timer);
    signal?.removeEventListener("abort", cancel);
  }
}

/** For an agent the person signs in themselves: what to run on the server, from where it was installed. */
export function hostAgentSignInCommand(installed: HostAgentInstalled): string | undefined {
  const agent = hostAgent(installed.agent);
  // Only from an install laid out exactly as a managed one is (see `installedRoot`).
  const root = installedRoot(installed);
  return root ? signInCommandFor(agent, root) : undefined;
}

/** One `agents:` entry of the server's own config: what runs an installed agent there. */
export interface HostAgentConfigEntry {
  id: string;
  name: string;
  command: string;
  args: string[];
  env: Record<string, string>;
}

/**
 * The `agents:` entry that runs the pinned version of `id` installed under the managed `root` (see
 * `managedRoot`; any other root is refused), as `hostAgentSettings` writes it for an install
 * there. Every part is fixed here.
 */
export function hostAgentEntry(id: string, root: string): HostAgentConfigEntry {
  const agent = hostAgent(id);
  if (managedRoot(root) !== root) throw new HostAgentRefused("That is not a managed server root.");
  const { dir, home, binary } = managedLayout(agent, root);
  const node = `${root}/current/runtime/bin/node`;
  if (agent.id === "claude")
    return {
      id: "claude",
      name: agent.name,
      command: node,
      args: [`${dir}/files/node_modules/@agentclientprotocol/claude-agent-acp/dist/index.js`],
      env: { CLAUDE_CONFIG_DIR: home },
    };
  if (agent.id === "codex")
    return {
      id: "codex",
      name: agent.name,
      command: node,
      args: [`${dir}/files/node_modules/@agentclientprotocol/codex-acp/dist/index.js`],
      env: { CODEX_HOME: home },
    };
  return {
    id: "copilot",
    name: agent.name,
    command: binary,
    args: ["--acp", "--stdio", "--no-auto-update", "--disable-builtin-mcps", "--no-ask-user"],
    env: { COPILOT_HOME: home, COPILOT_AUTO_UPDATE: "false", COPILOT_ALLOW_ALL: "false" },
  };
}

/** The YAML for the server's own config that runs an installed agent, under `agents:`. */
export function hostAgentSettings(installed: HostAgentInstalled): string {
  const agent = hostAgent(installed.agent);
  // Only from an install laid out exactly as a managed one is, like the sign-in command and status.
  const root = installedRoot(installed);
  if (!root)
    throw new HostAgentRefused(
      `${agent.name} ${installed.version} is not laid out as a managed install at ${installed.dir}, so no configuration is suggested for it.`,
    );
  const entry = hostAgentEntry(agent.id, root);
  const quote = (value: string) =>
    /^[A-Za-z0-9._/@-]+$/.test(value) && !/^(?:true|false|null|~|[0-9.]+)$/.test(value) ? value : JSON.stringify(value);
  return [
    "agents:",
    `  - id: ${entry.id}`,
    `    name: ${entry.name}`,
    `    command: ${entry.command}`,
    `    args: [${entry.args.join(", ")}]`,
    "    env:",
    ...Object.entries(entry.env).map(([name, value]) => `      ${name}: ${quote(value)}`),
  ].join("\n");
}
