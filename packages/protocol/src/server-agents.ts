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
 * A Windows server (#2414) gets the Windows builds (`WINDOWS_HOST_AGENT_LOCK`) and
 * `tools/deploy/orrery-host-agents.ps1`, run in its own Windows PowerShell: the same commands, lines
 * and checks. Which of the two a server takes is asked of the server (`serverOs`), and travels
 * with the program (`hostAgentsProgram`).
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
import { HOST_AGENT_LOCK, type HostAgentLock, type HostAgentPackage } from "./host-agents-lock.js";
import { WINDOWS_HOST_AGENT_LOCK } from "./host-agents-lock-windows.js";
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
import type { ServerOs } from "./server-setup.js";
import { runWindowsProgram, windowsInvocation } from "./windows-remote.js";

/** The program the server runs, as shipped: `server-setup/` in a packaged app, `tools/deploy/` in a checkout. */
export const HOST_AGENTS_SCRIPT = "orrery-host-agents.py";
/** The reviewed lock it checks every carried package against, shipped beside it. */
export const HOST_AGENTS_LOCK_FILE = "host-agents.lock.json";
/** The same two for a Windows server (#2414). */
export const WINDOWS_HOST_AGENTS_SCRIPT = "orrery-host-agents.ps1";
export const WINDOWS_HOST_AGENTS_LOCK_FILE = "host-agents.win-x64.lock.json";

/** The packages pinned for a server's system. The versions are the same on both (a test holds them). */
const lockFor = (os: ServerOs): Readonly<Record<string, HostAgentLock>> =>
  os === "windows" ? WINDOWS_HOST_AGENT_LOCK : HOST_AGENT_LOCK;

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
  /** The executable inside the install (`files/…`), as the server program records it, for each system. */
  binary: Readonly<Record<ServerOs, string>>;
}

export const HOST_AGENTS: Readonly<Record<string, HostAgent>> = {
  codex: {
    id: "codex",
    name: "Codex",
    version: HOST_AGENT_LOCK.codex!.version,
    loginOrigins: ["https://auth.openai.com"],
    signIn: "device-code",
    binary: {
      linux: "node_modules/@openai/codex-linux-x64/vendor/x86_64-unknown-linux-musl/bin/codex",
      windows: "node_modules/@openai/codex-win32-x64/vendor/x86_64-pc-windows-msvc/bin/codex.exe",
    },
  },
  copilot: {
    id: "copilot",
    name: "GitHub Copilot CLI",
    version: HOST_AGENT_LOCK.copilot!.version,
    loginOrigins: ["https://github.com"],
    signIn: "device-code",
    binary: {
      linux: "node_modules/@github/copilot-linux-x64/copilot",
      windows: "node_modules/@github/copilot-win32-x64/copilot.exe",
    },
  },
  claude: {
    id: "claude",
    name: "Claude Code",
    version: HOST_AGENT_LOCK.claude!.version,
    loginOrigins: [],
    signIn: "yourself",
    binary: {
      linux: "node_modules/@anthropic-ai/claude-agent-sdk-linux-x64/claude",
      windows: "node_modules/@anthropic-ai/claude-agent-sdk-win32-x64/claude.exe",
    },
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

/** The program a server runs, with its lock embedded, and the system it is for. */
export interface HostAgentsProgram {
  os: ServerOs;
  /** Python on Linux, Windows PowerShell on Windows. */
  text: string;
}

/** Where the Windows program takes its lock: this line, empty as shipped. */
const WINDOWS_LOCK_LINE = '$EmbeddedLock = ""';

/**
 * The program for a server running `os`, from the directory the setup's scripts are in, with the
 * lock shipped beside it embedded: the server checks what was carried against this lock, never
 * against the carried list alone. `testing` replaces the lock and lowers the entry limit.
 */
export function hostAgentsProgram(
  dir: string,
  os: ServerOs = "linux",
  testing?: { lock?: string; entryLimit?: number },
): HostAgentsProgram {
  const windows = os === "windows";
  const lock =
    testing?.lock ?? readFileSync(join(dir, windows ? WINDOWS_HOST_AGENTS_LOCK_FILE : HOST_AGENTS_LOCK_FILE), "utf8");
  const embedded = Buffer.from(lock).toString("base64");
  const entries = testing?.entryLimit === undefined ? undefined : Math.trunc(testing.entryLimit);
  if (!windows) {
    const limit = entries === undefined ? "" : `ENTRY_LIMIT = ${entries}\n`;
    return {
      os,
      text: `EMBEDDED_LOCK = "${embedded}"\n${limit}${readFileSync(join(dir, HOST_AGENTS_SCRIPT), "utf8")}`,
    };
  }
  let text = readFileSync(join(dir, WINDOWS_HOST_AGENTS_SCRIPT), "utf8");
  if (text.split(WINDOWS_LOCK_LINE).length !== 2)
    throw new Error(`${WINDOWS_HOST_AGENTS_SCRIPT} has no single place for its lock`);
  text = text.replace(WINDOWS_LOCK_LINE, () => `$EmbeddedLock = "${embedded}"`);
  if (entries !== undefined) text = text.replace(/^\$EntryLimit = \d+/m, () => `$EntryLimit = ${entries}`);
  return { os, text };
}

/** One command of the Windows program. `options` are fixed words or checked paths; none holds a quote. */
function windowsRun(program: HostAgentsProgram, command: string, options: Record<string, string> = {}): string {
  const words = Object.entries({ Command: command, ...options }).map(([name, value]) => {
    if (!/^[A-Za-z0-9._:\\ -]+$/.test(value)) throw new HostAgentRefused(`Not a value the server can take: ${name}`);
    return `-${name} '${value}'`;
  });
  const script = Buffer.from(program.text, "utf8").toString("base64");
  return (
    `$script=[Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('${script}'))\n` +
    `& ([scriptblock]::Create($script)) ${words.join(" ")}\nexit $LASTEXITCODE`
  );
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
  /** The system its packages are for. */
  os: ServerOs;
  dir: string;
  pkg: CourierPackage;
}

export interface PrepareHostAgentOptions {
  fetch: CourierFetch;
  /** Where downloaded tarballs are kept, by integrity, for the next server. */
  cacheDir: string;
  /** The server's system. Default: Linux. */
  os?: ServerOs;
  /** Test seam: the packages instead of the pinned ones. */
  packages?: readonly HostAgentPackage[];
}

/**
 * Every pinned tarball for the agent, from the cache here or downloaded into it, each checked
 * against its sha512 integrity; then `agent.json`, the list the server checks them against.
 */
export async function prepareHostAgent(id: string, options: PrepareHostAgentOptions): Promise<PreparedHostAgent> {
  const agent = hostAgent(id);
  const os = options.os ?? "linux";
  const packages = options.packages ?? lockFor(os)[agent.id]?.packages ?? [];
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
    return { agent, os, dir, pkg: { version: agent.version, files } };
  } catch (error) {
    rmSync(dir, { recursive: true, force: true });
    throw error;
  }
}

/** What the server's program needs: the courier's commands, and one run with the program on stdin. */
export type HostAgentTransport = CourierTransport;

/** Unpacking a large agent on a small host. */
const INSTALL_TIMEOUT_MS = 10 * 60_000;
const STATUS_TIMEOUT_MS = 3 * 60_000;
// A Windows server ends its lines with a carriage return as well.
const LINE = /^orrery-agents: (\{.*\})\r?$/;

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

/** Run one of the program's commands to its end. */
function runProgram(
  transport: HostAgentTransport,
  program: HostAgentsProgram,
  timeoutMs: number,
  command: "install" | "status",
  scratch?: string,
): Promise<{ code: number; stdout: string }> {
  if (program.os === "windows")
    return runWindowsProgram(transport, windowsRun(program, command, scratch ? { Scratch: scratch } : {}), {
      timeoutMs,
    });
  return transport.exec(["python3", "-", command, ...(scratch ? ["--scratch", scratch] : [])], timeoutMs, program.text);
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

const SERVER_PATH: Readonly<Record<ServerOs, RegExp>> = {
  linux: /^\/[A-Za-z0-9._/@-]{1,1000}$/,
  windows: /^[A-Za-z]:\\[A-Za-z0-9._\\@-]{1,1000}$/,
};

/** Carry a prepared agent to the server and install it there. */
export async function installHostAgent(
  transport: HostAgentTransport,
  prepared: PreparedHostAgent,
  program: HostAgentsProgram,
): Promise<HostAgentInstalled> {
  if (prepared.os !== program.os) throw new HostAgentRefused(`${prepared.agent.name} was prepared for another system.`);
  let scratch;
  try {
    scratch = await pushCourier(transport, prepared.pkg, program.os);
  } catch (error) {
    if (error instanceof CourierRefused) throw new HostAgentRefused(`${error.message}. Nothing was installed.`);
    throw error;
  }
  try {
    const ran = await runProgram(transport, program, INSTALL_TIMEOUT_MS, "install", scratch.path);
    const found = records(ran.stdout);
    const refused = refusal(found);
    if (refused) throw new HostAgentRefused(refused);
    const done = found.find((record) => record.step === "install");
    if (ran.code !== 0 || !done || (done.result !== "changed" && done.result !== "ok"))
      throw new HostAgentRefused(
        ran.code === 127 && program.os === "linux"
          ? "The server has no python3."
          : `The server could not install ${prepared.agent.name}.`,
      );
    const { dir, home, binary } = done;
    if (
      done.agent !== prepared.agent.id ||
      done.version !== prepared.agent.version ||
      ![dir, home, binary].every((path) => typeof path === "string" && SERVER_PATH[program.os].test(path))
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

/** Which system a managed root is on: only a Windows path starts with a drive. */
const rootOs = (root: string): ServerOs => (/^[A-Za-z]:/.test(root) ? "windows" : "linux");

/**
 * The server root as the server reports it, when it is one a setup makes:
 * `<absolute home>/.local/share/orrery-server`, or `<profile>\AppData\Local\orrery-server` on
 * Windows, in plain path characters, with no `.` or `..` component. Anything else is not used to
 * build a command. A Windows root written with `/` (`serverTransport`) is given back as Windows
 * writes it: Copilot is opened on no other form of its profile's path.
 */
function managedRoot(root: unknown): string | undefined {
  if (typeof root !== "string" || root.length > 512) return undefined;
  const windows = rootOs(root) === "windows";
  const value = windows && !root.includes("\\") ? root.replace(/\//g, "\\") : root;
  if (!(windows ? /^[A-Za-z]:(?:\\[A-Za-z0-9._-]+)+$/ : /^(?:\/[A-Za-z0-9._-]+)+$/).test(value)) return undefined;
  if (!value.endsWith(windows ? "\\AppData\\Local\\orrery-server" : "/.local/share/orrery-server")) return undefined;
  if (value.split(windows ? "\\" : "/").some((part) => part === "." || part === "..")) return undefined;
  return value;
}

/**
 * What the person runs on the server to sign an agent in themselves: the agent's own sign-in, on
 * its profile, from the install this Orrery pins under `root`. Every part is fixed here. On Windows
 * the one line means the same in cmd.exe and in PowerShell: a managed root has no space in it.
 */
function signInCommandFor(agent: HostAgent, root: string): string | undefined {
  if (agent.signIn !== "yourself") return undefined;
  const { home, binary } = managedLayout(agent, root);
  return rootOs(root) === "windows"
    ? `cmd /d /c "set CLAUDE_CONFIG_DIR=${home}&& ${binary} auth login"`
    : `CLAUDE_CONFIG_DIR=${home} ${binary} auth login`;
}

/** Where the pinned version of `agent` lives under the managed `root`: one layout for status, install and config. */
function managedLayout(agent: HostAgent, root: string): { dir: string; home: string; binary: string } {
  const os = rootOs(root);
  const at = (...parts: string[]) => (os === "windows" ? parts.join("\\").replace(/\//g, "\\") : parts.join("/"));
  const dir = at(root, "agents", agent.id, agent.version);
  return { dir, home: at(root, "agents", agent.id, "home"), binary: at(dir, "files", agent.binary[os]) };
}

/**
 * The managed root of an install the server reported, only when it is the pinned version laid
 * out exactly as a managed one is: its directory, profile and executable where `managedLayout`
 * puts them, under a managed root. Nothing is built from any other install.
 */
function installedRoot(installed: HostAgentInstalled): string | undefined {
  const agent = hostAgent(installed.agent);
  if (installed.version !== agent.version) return undefined;
  const suffix = ["", "agents", agent.id, agent.version].join(rootOs(installed.dir) === "windows" ? "\\" : "/");
  if (!installed.dir.endsWith(suffix)) return undefined;
  const root = managedRoot(installed.dir.slice(0, -suffix.length));
  if (!root) return undefined;
  const layout = managedLayout(agent, root);
  return installed.dir === layout.dir && installed.home === layout.home && installed.binary === layout.binary
    ? root
    : undefined;
}

/** Every known agent's state on the server, from one run of the program there. */
export async function hostAgentStatus(
  transport: HostAgentTransport,
  program: HostAgentsProgram,
): Promise<HostAgentStatus[]> {
  const ran = await runProgram(transport, program, STATUS_TIMEOUT_MS, "status");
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
  function reportedRoot(): string | undefined {
    const root = managedRoot(found.find((record) => Array.isArray(record.status))?.root);
    return root && rootOs(root) === program.os ? root : undefined;
  }
  function configEntry(id: string, versions: readonly string[]): { entry: HostAgentConfigEntry } | undefined {
    const agent = HOST_AGENTS[id]!;
    const root = reportedRoot();
    return root && versions.includes(agent.version) ? { entry: hostAgentEntry(agent.id, root) } : undefined;
  }
  function command(id: string, versions: readonly string[]): { signInCommand: string } | undefined {
    const agent = HOST_AGENTS[id]!;
    const root = reportedRoot();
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
  program: HostAgentsProgram,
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
  const run =
    program.os === "windows"
      ? windowsInvocation(windowsRun(program, "login", { Agent: agent.id }))
      : { command: ["python3", "-", "login", "--agent", agent.id], input: program.text };
  const command = stream(
    run.command,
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
    run.input,
  );
  const timer = setTimeout(() => command.kill(), timeoutMs);
  const cancel = () => command.kill();
  signal?.addEventListener("abort", cancel, { once: true });
  try {
    const exit = await command.exit;
    if (signal?.aborted) throw new HostAgentRefused(`${agent.name}'s sign-in was cancelled.`);
    if (refused) throw new HostAgentRefused(refused);
    if (exit.kind === "exited" && exit.code === 0 && started) return;
    if (exit.kind === "exited" && exit.code === 127 && program.os === "linux")
      throw new HostAgentRefused("The server has no python3.");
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
export function hostAgentEntry(id: string, serverRoot: string): HostAgentConfigEntry {
  const agent = hostAgent(id);
  const root = managedRoot(serverRoot);
  if (!root) throw new HostAgentRefused("That is not a managed server root.");
  const { dir, home, binary } = managedLayout(agent, root);
  const windows = rootOs(root) === "windows";
  // A Windows server has no `current` link: the install holds its own copy of the server's Node.
  const node = windows ? `${dir}\\runtime\\node.exe` : `${root}/current/runtime/bin/node`;
  const adapter = (name: string) => {
    const path = `${dir}/files/node_modules/@agentclientprotocol/${name}/dist/index.js`;
    return windows ? path.replace(/\//g, "\\") : path;
  };
  if (agent.id === "claude")
    return {
      id: "claude",
      name: agent.name,
      command: node,
      args: [adapter("claude-agent-acp")],
      env: { CLAUDE_CONFIG_DIR: home },
    };
  if (agent.id === "codex")
    return {
      id: "codex",
      name: agent.name,
      command: node,
      args: [adapter("codex-acp")],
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
