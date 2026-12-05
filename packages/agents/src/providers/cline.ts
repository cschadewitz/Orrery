/**
 * Cline CLI over its own ACP server (`cline --acp`, #711).
 *
 * Orrery talks to Cline through the generic ACP session like any other agent. This module holds
 * only what is specific to Cline. Cline runs every tool itself, in its own process, after it
 * asks the client with `session/request_permission`; it never uses ACP's `fs/*` or `terminal/*`
 * methods. So the ask is the only place Orrery can stop a Cline tool, and each part below closes
 * a way that ask would be skipped, widened or decided on less than Orrery needs. Evidence for
 * each is in docs/agent-support.md: source read at the pinned version, and the unattended
 * acceptance run against the real binary (`cline-acp-acceptance.yml`).
 *
 * - **Launch profile.** Only `--acp` and `--config <absolute dir>` (plus the reasoning flags)
 *   are accepted: `--yolo` and `--auto-approve true` approve every tool without asking, and
 *   the other options change what runs. Cline's state must live in a directory Orrery was told
 *   about, so another profile's credentials, hooks, plugins and MCP servers do not come along.
 *   `CLINE_SESSION_BACKEND_MODE=local` is required: by default Cline runs sessions in a
 *   detached background "hub" process, which keeps running tools after Orrery has stopped the
 *   agent it started. `CLINE_NO_AUTO_UPDATE=1` is required so the version Orrery checked is the
 *   version that runs. Every other `CLINE_*` variable is refused, from the config or from the
 *   daemon's environment, because they move Cline's state, settings or MCP servers elsewhere.
 *   An API key is accepted only as a secret reference.
 * - **Code that runs without asking.** Cline loads hook scripts and plugin modules from the
 *   workspace (`.cline/hooks`, `.clinerules/hooks`, `.cline/plugins`), its config directory
 *   and the person's home (`Documents/Cline/Hooks`, `Documents/Cline/Plugins`,
 *   `.agents/plugins`), and its own MCP servers from its settings file. They run with no ask,
 *   and a plugin can approve tools for Cline. A launch where any of them is present is
 *   refused, and the session's protected paths gain those directories, so a Cline edit cannot
 *   plant one for the next session without the policy refusing it.
 * - **MCP servers from Orrery.** Cline accepts `mcpServers` in `session/new` and never uses
 *   them. A session that would hand it any is refused rather than reported as delivered.
 * - **Version.** The executable's SHA-256 must be a verified build for this platform
 *   (`CLINE_CLI_VERIFIED_IMAGES`), checked before every start, and the `initialize` reply must
 *   name Cline at a version in `CLINE_CLI_VERIFIED_VERSIONS`.
 * - **What an ask says.** Cline's permission request carries no `locations` and its command
 *   in `rawInput.commands`, so Orrery's path rules, protected paths and command rules could not
 *   see what a call touches. Each request is rewritten, before Orrery's policy reads it, with the
 *   paths and command Cline's own tool will use (`normalizeClinePermissionRequest`). A call
 *   whose target cannot be read, and `spawn_agent` (which Cline reports as `think`), are
 *   reported as kind `other`, which no default rule allows.
 * - **Auto-approve.** Cline advertises an `auto_approve` session option that approves every
 *   tool without asking. Orrery refuses to set it, refuses a session that opens with it on, and
 *   ends a session that reports it turned on.
 * - **"Always" answers.** Cline treats "Allow always" as "Allow once" in this version; Orrery
 *   still answers "Allow once", so a later Cline that remembers grants cannot widen one.
 *
 * What stays outside: a shell command Cline was allowed to run can do anything the account
 * can, and its effects are not Orrery's to see. See the matrix.
 */
import { existsSync, lstatSync, readFileSync, readdirSync, realpathSync, statSync, type Stats } from "node:fs";
import { homedir } from "node:os";
import { dirname, isAbsolute, join, resolve as resolvePath, sep, win32 } from "node:path";
import type * as acp from "@agentclientprotocol/sdk";
import {
  OrreryError,
  isSecretRef,
  literalEnv,
  quoteWord,
  type AgentSpec,
  type SessionConfigOption,
} from "@orrery/core";
import type { OpenSessionOptions } from "../acp-session.js";
import type { AgentHost, SpawnAgentOptions } from "../host.js";
import type { ProtectedPaths } from "../permissions.js";
import { planSessionSecrets, withoutWithheld } from "../secrets.js";
import type { AgentSession } from "../session.js";
import { sha256File } from "./copilot-cli.js";
import type { ProviderGuard } from "./guard.js";

/**
 * The Cline CLI versions Orrery has run its acceptance suite against. Another version is refused
 * at `initialize`: the routes above are behaviour of one version, and a later one can add
 * another. Moving the pin is a reviewed change here and in `cline-acp-acceptance.yml` together.
 */
export const CLINE_CLI_VERIFIED_VERSIONS: readonly string[] = ["3.0.75"];

/**
 * SHA-256 of each verified version's executable, per platform (`<os>-<arch>`, as npm's
 * `@cline/cli-<os>-<arch>` packages name them). Orrery hashes the configured executable before
 * every start and opens only one of these, so a binary swapped in place under a verified
 * version's path is refused. Linux x64 runs in CI; the others are the published artifacts.
 */
export const CLINE_CLI_VERIFIED_IMAGES: Readonly<Record<string, Readonly<Record<string, string>>>> = {
  "3.0.75": {
    "linux-x64": "f63e3073dcd3b5d045cca6a78a65250b9baecf7d599a1206276255a5fc4f58fe",
    "linux-arm64": "7ac941243bc464ce6f0ff5ad220124f512bca0115ae83c983eb411c9d20243f6",
    "darwin-arm64": "4180d55d6062ee3c1713979350f1b6503db5762f7d302584ecc1be41d92ca67c",
    "darwin-x64": "d73b23bd0fbd5edea8c8464e837a4fe6c242eb1b5b5855d4db9136f4f58b968a",
    "windows-x64": "ddaf924aed244a67f9d286ed8ef2e7603f0160780bdbbe0c6d0737cdd93205c7",
    "windows-arm64": "1ba98adabb1b6ca4f87466a4b1101241ec39765f4080078bb1e229ac46b06bf1",
  },
};

/** This computer, as the pins above name platforms. */
export function clinePlatform(platform: string = process.platform, arch: string = process.arch): string {
  return `${platform === "win32" ? "windows" : platform}-${arch}`;
}

export type ImageDigest = (path: string) => Promise<string>;

/** SHA-256 digests already taken, by path, size and modification time. */
const digestCache = new Map<string, string>();

/** What is wrong with the executable itself: empty when it is a verified Cline for this platform. */
export async function clineImageProblems(
  command: string,
  platform: string = clinePlatform(),
  digest: ImageDigest = sha256File,
): Promise<string[]> {
  const verified = Object.entries(CLINE_CLI_VERIFIED_IMAGES).filter(([, images]) => images[platform] !== undefined);
  if (verified.length === 0) return [`platform: Orrery has verified no Cline CLI build for ${platform}`];
  let sha: string;
  try {
    const info = statSync(command);
    const key = `${command}\0${info.size}\0${info.mtimeMs}`;
    const cached = digest === sha256File ? digestCache.get(key) : undefined;
    sha = cached ?? (await digest(command));
    if (digest === sha256File) digestCache.set(key, sha);
  } catch (error) {
    return [`command: ${command} cannot be read (${error instanceof Error ? error.message : String(error)})`];
  }
  if (verified.some(([, images]) => images[platform] === sha)) return [];
  return [
    `command: ${command} is not a Cline CLI build Orrery has verified (SHA-256 ${sha}); install ${verified.map(([v]) => v).join(", ")} from @cline/cli-${platform}`,
  ];
}

/** The `agentInfo.name` Cline's ACP server reports. */
export const CLINE_AGENT_NAME = "cline";

/** Launch options Orrery accepts. Anything else is refused. Values are the number of arguments each takes. */
const ACCEPTED_FLAGS: Readonly<Record<string, number>> = {
  "--acp": 0,
  "--config": 1,
  "--thinking": 0,
  "--reasoning-effort": 1,
};
/** Named in the refusal, because each one approves tools without asking Orrery. */
const GRANTING_FLAGS = new Set(["--yolo", "-y", "--auto-approve"]);

/** `CLINE_*` variables Orrery accepts, and what each must hold. Every other `CLINE_*` is refused. */
const REQUIRED_VARIABLES: Readonly<Record<string, string>> = {
  CLINE_SESSION_BACKEND_MODE: "local",
  CLINE_NO_AUTO_UPDATE: "1",
};
/** Variables that only choose a provider or model. */
const CHOICE_VARIABLES = new Set(["CLINE_PROVIDER", "CLINE_MODEL"]);
/** The credential variable. Accepted only as a secret reference. */
export const CLINE_KEY_VARIABLE = "CLINE_API_KEY";

const flagName = (arg: string) => arg.split("=", 1)[0]!;
const baseName = (command: string) =>
  win32
    .basename(command)
    .replace(/\.(exe|cmd)$/i, "")
    .toLowerCase();
const absolute = (p: string) => isAbsolute(p) || win32.isAbsolute(p);

/** Cline's executable name: `cline` (Linux, macOS) or `cline.exe`/`cline.cmd` (Windows). */
export function isClineAgent(agent: Pick<AgentSpec, "command" | "args" | "type">): boolean {
  if (agent.type === "orrery-daemon") return false;
  const name = baseName(agent.command);
  if (name === "cline") return true;
  // A package runner that would fetch Cline at launch is Cline too, and is refused below.
  return /^(npx|pnpx|bunx|npm|pnpm)$/i.test(name) && agent.args.some((a) => a === "cline" || a.startsWith("cline@"));
}

/** The value of `--config` as the agent is launched, or undefined. */
export function clineConfigDir(agent: Pick<AgentSpec, "args">): string | undefined {
  for (let i = 0; i < agent.args.length; i++) {
    const arg = agent.args[i]!;
    if (arg === "--config") return agent.args[i + 1];
    if (arg.startsWith("--config=")) return arg.slice("--config=".length);
  }
  return undefined;
}

/**
 * The environment Cline is started with, as the local host builds it: the daemon's own less
 * what Orrery withholds, then the agent's literal `env`, then the session's overlay; and the
 * names a secret fills last. `HOME` is the one Cline will use.
 */
export interface ClineLaunchEnv {
  values: Readonly<Record<string, string | undefined>>;
  fromSecrets: ReadonlySet<string>;
}

/** The launch environment of an actual start (`LocalHost.spawnAgent`'s own order). */
export function clineLaunchEnv(
  agent: AgentSpec,
  options: Pick<SpawnAgentOptions, "env" | "secrets" | "withheldEnv">,
  daemonEnv: NodeJS.ProcessEnv = process.env,
): ClineLaunchEnv {
  return {
    values: { ...withoutWithheld(daemonEnv, options.withheldEnv), ...literalEnv(agent.env), ...(options.env ?? {}) },
    fromSecrets: new Set((options.secrets ?? []).flatMap((d) => d.env)),
  };
}

/**
 * What is wrong with this launch profile. `launch` is the environment Cline gets (see
 * `clineLaunchEnv`); given a plain record, it is the daemon's environment, with the agent's
 * `env` over it and its secret references as secret-filled. Empty when none of the known
 * hazards is present. It says nothing about files on disk (see `clineFileProblems`) or the
 * version, which Cline reports at `initialize`.
 */
export function clineProfileProblems(
  agent: AgentSpec,
  launch: ClineLaunchEnv | Readonly<Record<string, string | undefined>>,
  hostType: "local" | "ssh" | undefined,
): string[] {
  const view: ClineLaunchEnv = isLaunchEnv(launch)
    ? launch
    : {
        values: { ...launch, ...literalEnv(agent.env) },
        fromSecrets: new Set(Object.entries(agent.env).flatMap(([k, v]) => (isSecretRef(v) ? [k] : []))),
      };
  const problems: string[] = [];
  if (baseName(agent.command) !== "cline")
    problems.push(
      "command: start the cline executable itself (an absolute path), not a package runner that fetches a version at launch",
    );
  else if (!absolute(agent.command))
    problems.push("command: give the cline executable as an absolute path, so PATH order cannot swap it");
  if (hostType !== "local")
    problems.push("host: Cline is supported on this computer only; its files on another host cannot be checked");

  let sawAcp = false;
  for (let i = 0; i < agent.args.length; i++) {
    const arg = agent.args[i]!;
    const name = flagName(arg);
    if (GRANTING_FLAGS.has(name)) {
      problems.push(`args: ${name} approves tools without asking Orrery`);
      continue;
    }
    const takes = ACCEPTED_FLAGS[name];
    if (takes === undefined) {
      problems.push(`args: ${arg} is not supported`);
      continue;
    }
    if (name === "--acp") sawAcp = true;
    if (takes > 0 && !arg.includes("=")) i += takes;
  }
  if (!sawAcp) problems.push("args: --acp is missing");
  const config = clineConfigDir(agent);
  if (!config || !absolute(config))
    problems.push(
      "args: add --config with an absolute directory of Cline's own, so another Cline profile's sign-in, hooks, plugins and MCP servers do not apply",
    );

  if (agent.mcpServers.length > 0)
    problems.push(
      "mcpServers: Cline ignores MCP servers handed to it over ACP, so Orrery does not hand it any; remove them from this agent",
    );

  const values = view.values;
  const set = (k: string) => (values[k] ?? "") !== "" || view.fromSecrets.has(k);
  for (const [variable, wanted] of Object.entries(REQUIRED_VARIABLES))
    if (view.fromSecrets.has(variable) || (values[variable] ?? "").trim() !== wanted)
      problems.push(`env: set ${variable} to "${wanted}"`);
  if (view.fromSecrets.has("HOME"))
    problems.push("env: HOME is filled from a secret, so Orrery cannot check what Cline loads from it");
  const names = new Set([...Object.keys(values), ...view.fromSecrets].filter(set));
  for (const variable of [...names].sort()) {
    if (!/^CLINE_/i.test(variable) || variable in REQUIRED_VARIABLES) continue;
    const configured = agent.env[variable];
    const origin = configured === undefined ? " (inherited from the daemon's environment or the session)" : "";
    if (CHOICE_VARIABLES.has(variable)) {
      if (view.fromSecrets.has(variable)) problems.push(`env: ${variable} is filled from a secret; write it as text`);
      continue;
    }
    if (variable === CLINE_KEY_VARIABLE) {
      if (view.fromSecrets.has(variable)) continue;
      problems.push(
        configured !== undefined
          ? `env: ${variable} is written into Orrery's config; refer to it as a secret instead`
          : `env: ${variable} is inherited from the daemon's environment or the session and would replace the Cline sign-in; define it as a secret (which withholds it) or start Orrery without it`,
      );
      continue;
    }
    problems.push(
      `env: ${variable} is not supported${origin}; it moves Cline's state, settings or servers outside what Orrery checked`,
    );
  }
  return problems;
}

function isLaunchEnv(v: unknown): v is ClineLaunchEnv {
  return isObject(v) && isObject(v.values) && v.fromSecrets instanceof Set;
}

/** Directories and files Cline loads code or servers from, for this launch. */
export function clineLoadPaths(configDir: string, cwd: string, home: string) {
  const workspaces = workspaceChain(cwd);
  return {
    hookDirs: [
      join(home, "Documents", "Cline", "Hooks"),
      join(configDir, "hooks"),
      ...workspaces.flatMap((w) => [join(w, ".clinerules", "hooks"), join(w, ".cline", "hooks")]),
    ],
    pluginDirs: [
      join(home, "Documents", "Cline", "Plugins"),
      join(home, ".agents", "plugins"),
      join(configDir, "plugins"),
      ...workspaces.map((w) => join(w, ".cline", "plugins")),
    ],
    mcpSettings: join(configDir, "data", "settings", "cline_mcp_settings.json"),
    /** Directories a Cline edit must not write into, so it cannot plant code for a later session. */
    readOnly: [
      join(home, "Documents", "Cline"),
      join(home, ".agents"),
      ...workspaces.flatMap((w) => [join(w, ".cline"), join(w, ".clinerules")]),
    ],
    /** Cline keeps provider keys and OAuth tokens here in plain files. */
    noAccess: [configDir],
  };
}

/** `cwd` and each parent up to the nearest one holding `.git` (Cline's workspace root), inclusive. */
function workspaceChain(cwd: string): string[] {
  const chain: string[] = [];
  for (let dir = resolvePath(cwd); ; dir = dirname(dir)) {
    chain.push(dir);
    if (existsSync(join(dir, ".git")) || dirname(dir) === dir) break;
  }
  // Without a `.git` above, Cline's workspace is `cwd` itself.
  return existsSync(join(chain.at(-1)!, ".git")) ? chain : [chain[0]!];
}

/** What is at `path`, as Cline would find it. Only a missing entry counts as absent. */
type Entry = { state: "absent" } | { state: "present"; stats: Stats } | { state: "unreadable"; reason: string };
function entryAt(path: string): Entry {
  try {
    return { state: "present", stats: statSync(path) };
  } catch (error) {
    const code = (error as NodeJS.ErrnoException).code;
    if (code === "ENOENT" || code === "ENOTDIR") return { state: "absent" };
    return { state: "unreadable", reason: error instanceof Error ? error.message : String(error) };
  }
}

/** A problem unless `dir` is positively absent or an empty directory Orrery could list. */
function loadDirProblem(dir: string, what: string): string | undefined {
  const at = entryAt(dir);
  if (at.state === "absent") return undefined;
  if (at.state === "unreadable") return `files: ${dir} cannot be checked for Cline ${what} (${at.reason})`;
  if (!at.stats.isDirectory())
    return `files: ${dir} is where Cline looks for ${what} and is not a directory; remove it`;
  try {
    if (readdirSync(dir).length === 0) return undefined;
  } catch (error) {
    return `files: ${dir} cannot be checked for Cline ${what} (${error instanceof Error ? error.message : String(error)})`;
  }
  return `files: ${dir} holds Cline ${what}, which run without asking Orrery`;
}

/** The path with every link resolved; for a missing tail, its nearest existing parent's real path plus the rest. */
function canonical(path: string): string {
  const resolved = resolvePath(path);
  try {
    return realpathSync.native(resolved);
  } catch {
    const parent = dirname(resolved);
    return parent === resolved
      ? resolved
      : join(canonical(parent), resolved.slice(parent.length + (parent.endsWith(sep) ? 0 : 1)));
  }
}

const within = (a: string, b: string) => a === b || a.startsWith(b.endsWith(sep) ? b : b + sep);

/**
 * Each recognised entry of Cline's config directory must be what it is named as (a directory
 * or a regular file), not a link to somewhere Orrery did not check, and on POSIX belong to the
 * user Orrery runs as and be writable by nobody else, so no other account can change what Cline
 * loads between Orrery's check and Cline's read. A missing entry is skipped; anything that cannot
 * be inspected is refused.
 */
function entryProblems(entries: readonly { path: string; kind: "directory" | "file" }[]): string[] {
  const uid = typeof process.getuid === "function" ? process.getuid() : undefined;
  const problems: string[] = [];
  for (const { path, kind } of entries) {
    let stats: Stats;
    try {
      stats = lstatSync(path);
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code;
      if (code === "ENOENT" || code === "ENOTDIR") continue;
      problems.push(`files: ${path} cannot be checked (${error instanceof Error ? error.message : String(error)})`);
      continue;
    }
    if (stats.isSymbolicLink()) {
      problems.push(
        `files: ${path} is a link; Cline's config must hold its own ${kind === "directory" ? "directories" : "files"}, not links`,
      );
      continue;
    }
    if (kind === "directory" ? !stats.isDirectory() : !stats.isFile()) {
      problems.push(`files: ${path} is not a ${kind}`);
      continue;
    }
    if (uid === undefined) continue;
    if (stats.uid !== uid) problems.push(`files: ${path} belongs to another user; Cline's config must be yours alone`);
    else if ((stats.mode & 0o022) !== 0)
      problems.push(`files: ${path} is writable by other users; make it writable by you alone (chmod go-w)`);
  }
  return problems;
}

/** Hooks, plugins and Cline-configured MCP servers present for this launch. */
export function clineFileProblems(configDir: string, cwd: string, home: string): string[] {
  // What Orrery inspects must be exactly what Cline receives: its config directory, and the home
  // and directory it discovers hooks, plugins and the workspace from. A path with a link on it,
  // or written any other way than its real path, is refused before anything is inspected.
  const named: [string, string, string][] = [
    ["--config", configDir, "give --config"],
    ["HOME", home, "set HOME to"],
    ["the session directory", cwd, "start the session in"],
  ];
  const noncanonical = named.flatMap(([what, path, fix]) => {
    const real = canonical(path);
    return real === path
      ? []
      : [`files: ${what} ${path} is not a real path (it is ${real}); ${fix} its real path, with no link on it`];
  });
  if (noncanonical.length) return noncanonical;
  const paths = clineLoadPaths(configDir, cwd, home);
  const problems: string[] = [];
  const shared = canonical(join(home, ".cline"));
  if (within(configDir, shared) || within(shared, configDir))
    problems.push(
      `files: ${configDir} is Cline's own default directory (${join(home, ".cline")}), shared with Cline run outside Orrery; give Orrery's Cline a directory of its own`,
    );
  // The workspace is Cline's: from the session directory up to the repository root that holds it.
  const workspaceRoot = workspaceChain(cwd).at(-1)!;
  if (within(configDir, workspaceRoot))
    problems.push(
      `files: ${configDir} is inside the workspace (${workspaceRoot}); keep Cline's config directory outside it`,
    );
  problems.push(...clineConfigDirProblems(configDir));
  for (const hooks of paths.hookDirs) {
    const p = loadDirProblem(hooks, "hooks");
    if (p) problems.push(p);
  }
  for (const plugins of paths.pluginDirs) {
    const p = loadDirProblem(plugins, "plugins");
    if (p) problems.push(p);
  }
  const mcp = entryAt(paths.mcpSettings);
  if (mcp.state !== "absent") {
    let servers = 1;
    try {
      const parsed = JSON.parse(readFileSync(paths.mcpSettings, "utf8")) as { mcpServers?: unknown };
      servers = parsed.mcpServers && typeof parsed.mcpServers === "object" ? Object.keys(parsed.mcpServers).length : 0;
    } catch {
      /* Unreadable is treated as configured. */
    }
    if (servers > 0)
      problems.push(
        `files: ${paths.mcpSettings} configures MCP servers for Cline, or cannot be read; Orrery does not see them, so remove them`,
      );
  }
  return problems;
}

/** What Cline's config directory may hold: its state under `data`, and nothing else. */
const CONFIG_DIR_ENTRIES = new Set(["data"]);
/** The settings files Orrery reads before a start. Any other file there is refused. */
const SETTINGS_FILES = new Set(["providers.json", "global-settings.json", "cline_mcp_settings.json"]);

/**
 * Cline's config directory, deny by default. Cline reads rules, skills, workflows, agent
 * definitions, hooks, plugins, cron and task specs from beside `data`; Orrery accepts only `data`
 * there, only the settings files it knows inside `data/settings`, and refuses a global
 * `toolAutoApprove`.
 */
export function clineConfigDirProblems(configDir: string): string[] {
  const problems: string[] = [];
  let entries: string[];
  try {
    entries = readdirSync(configDir);
  } catch {
    return [
      `files: Cline's config directory ${configDir} cannot be read; create it and sign in with cline auth --config`,
    ];
  }
  for (const entry of entries.sort())
    if (!CONFIG_DIR_ENTRIES.has(entry))
      problems.push(`files: ${join(configDir, entry)} is not something Orrery lets Cline load; remove it`);
  const data = join(configDir, "data");
  const settings = join(data, "settings");
  let files: string[] = [];
  const at = entryAt(settings);
  if (at.state === "unreadable") problems.push(`files: ${settings} cannot be checked (${at.reason})`);
  else if (at.state === "present") {
    try {
      files = readdirSync(settings);
    } catch (error) {
      problems.push(`files: ${settings} cannot be listed (${error instanceof Error ? error.message : String(error)})`);
    }
  }
  problems.push(
    ...entryProblems([
      { path: configDir, kind: "directory" },
      { path: data, kind: "directory" },
      { path: settings, kind: "directory" },
      ...files.filter((f) => SETTINGS_FILES.has(f)).map((f) => ({ path: join(settings, f), kind: "file" as const })),
    ]),
  );
  for (const file of files.sort())
    if (!SETTINGS_FILES.has(file))
      problems.push(`files: ${join(settings, file)} is a Cline setting Orrery does not check; remove it`);
  if (files.includes("global-settings.json")) {
    let autoApprove = true;
    try {
      const parsed = JSON.parse(readFileSync(join(settings, "global-settings.json"), "utf8")) as Json;
      autoApprove = parsed.toolAutoApprove === true;
    } catch {
      /* Unreadable is treated as on. */
    }
    if (autoApprove)
      problems.push(`files: ${join(settings, "global-settings.json")} turns toolAutoApprove on; turn it off`);
  }
  return problems;
}

/* -------------------------------------------------------------------------- *
 * What an ask says
 * -------------------------------------------------------------------------- */

type Json = Record<string, unknown>;
const isObject = (v: unknown): v is Json => v !== null && typeof v === "object" && !Array.isArray(v);
const str = (v: unknown): v is string => typeof v === "string" && v.trim() !== "";

/** The tool name Cline put in front of the title (`buildToolTitle`: `name` or `name: summary`). */
export function clineToolName(title: string | null | undefined): string {
  const t = title ?? "";
  const i = t.indexOf(": ");
  return (i < 0 ? t : t.slice(0, i)).trim();
}

/** Every path a `read_files` input names, in any of the shapes Cline's tool accepts. */
function readFilesPaths(input: unknown): string[] | undefined {
  const entry = (e: unknown): string | undefined => {
    if (str(e)) return e;
    if (isObject(e)) for (const k of ["path", "file_path", "filePath"]) if (str(e[k])) return e[k];
    return undefined;
  };
  const many = (v: unknown): string[] | undefined => {
    const list = Array.isArray(v) ? v : [v];
    const paths = list.map(entry);
    return paths.length > 0 && paths.every((p): p is string => p !== undefined) ? paths : undefined;
  };
  if (str(input) || Array.isArray(input)) return many(input);
  if (!isObject(input)) return undefined;
  for (const k of ["files", "file_paths", "paths"]) if (k in input) return many(input[k]);
  return many(input);
}

/** The commands a `run_commands` input runs, each as shell text. */
function runCommandsText(input: unknown): string[] | undefined {
  const entry = (e: unknown): string | undefined => {
    if (str(e)) return e;
    if (isObject(e) && str(e.command)) {
      const args = e.args;
      if (args === undefined) return quoteWord(e.command);
      if (Array.isArray(args) && args.every((a) => typeof a === "string"))
        return [e.command, ...args].map(quoteWord).join(" ");
    }
    return undefined;
  };
  const many = (v: unknown): string[] | undefined => {
    const list = Array.isArray(v) ? v : [v];
    const out = list.map(entry);
    return out.length > 0 && out.every((c): c is string => c !== undefined) ? out : undefined;
  };
  if (str(input) || Array.isArray(input)) return many(input);
  if (!isObject(input)) return undefined;
  if ("commands" in input) return many(input.commands);
  if (str(input.cmd)) return [input.cmd];
  if (str(input.command)) return [entry(input)!];
  return undefined;
}

/** The files an `apply_patch` payload adds, updates, deletes or moves to. */
function patchPaths(input: unknown): { paths: string[]; deletesOnly: boolean } | undefined {
  const text = str(input) ? input : isObject(input) && str(input.input) ? input.input : undefined;
  if (text === undefined) return undefined;
  const paths: string[] = [];
  let deletesOnly = true;
  for (const line of text.split(/\r?\n/)) {
    const m = /^\*\*\* (Add File|Update File|Delete File|Move to): (.+)$/.exec(line.trim());
    if (!m) continue;
    paths.push(m[2]!.trim());
    if (m[1] !== "Delete File") deletesOnly = false;
  }
  return paths.length > 0 ? { paths, deletesOnly } : undefined;
}

/**
 * The permission request with what Orrery's policy needs to decide it: the paths a file tool
 * touches as `locations`, resolved against the session's directory as Cline resolves them, and
 * a `run_commands` call's commands as `rawInput.command`. A call whose target cannot be read
 * from its input, and `spawn_agent`, become kind `other`. Nothing is removed from the request,
 * and a request Cline already gave locations to is left as it is.
 */
export function normalizeClinePermissionRequest(
  request: acp.RequestPermissionRequest,
  cwd: string,
): acp.RequestPermissionRequest {
  const tc = request.toolCall;
  if (tc.locations && tc.locations.length > 0) return request;
  const tool = clineToolName(tc.title);
  const input = tc.rawInput;
  const at = (paths: string[]) => paths.map((p) => ({ path: resolvePath(cwd, p) }));
  const unreadable: acp.ToolCallUpdate = { ...tc, kind: "other" };
  let toolCall: acp.ToolCallUpdate;
  switch (tool) {
    case "editor": {
      const p = isObject(input)
        ? [input.path, input.file_path, input.filePath, input.notebook_path].find(str)
        : undefined;
      toolCall = p ? { ...tc, kind: "edit", locations: at([p]) } : unreadable;
      break;
    }
    case "read_files": {
      const paths = readFilesPaths(input);
      toolCall = paths ? { ...tc, kind: "read", locations: at(paths) } : unreadable;
      break;
    }
    case "apply_patch": {
      const patch = patchPaths(input);
      toolCall = patch
        ? { ...tc, kind: patch.deletesOnly ? "delete" : "edit", locations: at(patch.paths) }
        : unreadable;
      break;
    }
    case "run_commands": {
      const commands = runCommandsText(input);
      toolCall = commands
        ? {
            ...tc,
            kind: "execute",
            rawInput: { ...(isObject(input) ? input : { input }), command: commands.join(" ; ") },
          }
        : unreadable;
      break;
    }
    case "spawn_agent":
      // Refused on the wire before this (`clineRefusal`); never a thought a default rule allows.
      toolCall = unreadable;
      break;
    default:
      // `search_codebase`, `fetch_web_content`, `skills`, `ask_question`, MCP tools: as Cline
      // reports them. None carries a path, so no path or workspace rule matches them.
      return request;
  }
  return { ...request, toolCall };
}

/* -------------------------------------------------------------------------- *
 * The wire
 * -------------------------------------------------------------------------- */

type Wire = { jsonrpc?: string; id?: string | number | null; method?: string; params?: unknown; result?: unknown };

/** The `initialize` reply's agent, when `message` is one. */
function initializeAgentInfo(message: Wire): { name?: unknown; version?: unknown } | null | undefined {
  if (message.method !== undefined || !isObject(message.result)) return undefined;
  const r = message.result;
  if (!("protocolVersion" in r) || !("agentCapabilities" in r)) return undefined;
  return isObject(r.agentInfo) ? r.agentInfo : null;
}

/**
 * The tools Cline runs in the process that asked Orrery about them (`DefaultToolNames` in
 * 3.0.75). Every other tool is refused on the wire, without asking Orrery or the person:
 * `spawn_agent`, team tools, configured agents and `ux_verifier` start a sub-agent whose own
 * tools Cline runs without asking anyone (its `createSessionSpawnTool` passes the sub-agent no
 * tool policy and no approval callback), so allowing one would allow every call it makes.
 */
export const CLINE_ASKED_TOOLS: ReadonlySet<string> = new Set([
  "read_files",
  "search_codebase",
  "run_commands",
  "fetch_web_content",
  "apply_patch",
  "editor",
  "skills",
  "ask_question",
  "submit_and_exit",
]);

/** The answer Orrery gives, itself, to an ask about a tool outside `CLINE_ASKED_TOOLS`; undefined for one inside. */
export function clineRefusal(request: acp.RequestPermissionRequest): acp.RequestPermissionResponse | undefined {
  if (CLINE_ASKED_TOOLS.has(clineToolName(request.toolCall.title))) return undefined;
  // Only a one-time rejection; with none on offer, the ask is cancelled, so no lasting decision is kept.
  const reject = request.options.find((o) => o.kind === "reject_once");
  return reject
    ? { outcome: { outcome: "selected", optionId: reject.optionId } }
    : { outcome: { outcome: "cancelled" } };
}

/**
 * Cline's side of the wire as Orrery reads it: the `initialize` reply checked against the
 * verified versions, each ask given the facts Orrery's policy needs, and an ask about a tool
 * outside `CLINE_ASKED_TOOLS` answered with Cline's reject option through `refuse` instead of
 * being passed on.
 */
export function clineReadable(
  readable: ReadableStream<acp.AnyMessage>,
  cwd: string,
  agentId: string,
  refuse: (reply: acp.AnyMessage) => void = () => undefined,
): ReadableStream<acp.AnyMessage> {
  return readable.pipeThrough(
    new TransformStream<acp.AnyMessage, acp.AnyMessage>({
      transform(message, controller) {
        const m = message as Wire;
        const info = initializeAgentInfo(m);
        if (info !== undefined) {
          const name = info?.name;
          const version = info?.version;
          if (
            name !== CLINE_AGENT_NAME ||
            typeof version !== "string" ||
            !CLINE_CLI_VERIFIED_VERSIONS.includes(version)
          ) {
            const said = `${typeof name === "string" ? name : "an unnamed agent"} ${typeof version === "string" ? version : "(no version)"}`;
            controller.enqueue({
              jsonrpc: "2.0",
              id: m.id ?? null,
              error: {
                code: -32603,
                message: `Agent '${agentId}' reported ${said} at initialize; Orrery opens only Cline CLI ${CLINE_CLI_VERIFIED_VERSIONS.join(", ")}. Install that version with auto-update off.`,
              },
            });
            return;
          }
        }
        if (m.method === "session/request_permission" && isObject(m.params)) {
          const request = m.params as unknown as acp.RequestPermissionRequest;
          const refusal =
            isObject(request.toolCall) && Array.isArray(request.options) ? clineRefusal(request) : undefined;
          if (refusal !== undefined && m.id !== undefined && m.id !== null) {
            refuse({ jsonrpc: "2.0", id: m.id, result: refusal });
            return;
          }
          controller.enqueue({
            ...m,
            params: normalizeClinePermissionRequest(request, cwd),
          } as acp.AnyMessage);
          return;
        }
        controller.enqueue(message);
      },
    }),
  );
}

/**
 * `writable`, shared: Orrery's client writes through the returned stream and `inject` writes
 * between its messages, both through one writer, so neither interleaves inside the other.
 */
export function sharedWritable(writable: WritableStream<acp.AnyMessage>): {
  writable: WritableStream<acp.AnyMessage>;
  inject: (message: acp.AnyMessage) => void;
} {
  const writer = writable.getWriter();
  let open = true;
  return {
    writable: new WritableStream<acp.AnyMessage>({
      write: (chunk) => writer.write(chunk),
      close: () => {
        open = false;
        return writer.close();
      },
      abort: (reason) => {
        open = false;
        return writer.abort(reason);
      },
    }),
    inject: (message) => {
      if (open) writer.write(message).catch(() => undefined);
    },
  };
}

/** What a start checks, and the facts it was checked against. */
export interface ClineLaunchCheck {
  problems: string[];
  home: string;
  configDir: string | undefined;
}

/** Every check that depends on how Cline is started: profile, environment, files. */
export function clineLaunchProblems(
  agent: AgentSpec,
  launch: ClineLaunchEnv,
  hostType: "local" | "ssh" | undefined,
  cwd: string,
  fallbackHome: () => string,
): ClineLaunchCheck {
  const problems = clineProfileProblems(agent, launch, hostType);
  const configDir = clineConfigDir(agent);
  const home = launch.values.HOME || fallbackHome();
  if (problems.length === 0 && configDir) problems.push(...clineFileProblems(configDir, cwd, home));
  return { problems, home, configDir };
}

const refusal = (agentId: string, problems: string[]) =>
  new OrreryError("CONFIG_INVALID", `Cline agent '${agentId}' cannot start: ${problems.join("; ")}.`, {
    agentId,
    problems,
  });

/**
 * `host`, starting the agent with its wire passed through `clineReadable`. Before the start it
 * checks the launch again, on the environment the host is about to give Cline, and refuses
 * one whose home, config directory or directory differ from the ones `prepared` was checked
 * and protected for.
 */
export function clineHost(
  host: AgentHost,
  cwd: string,
  prepared?: { home: string; configDir: string; fallbackHome: () => string; image: ClineImageCheck },
): AgentHost {
  const wrapped = Object.create(host) as AgentHost;
  Object.defineProperty(wrapped, "spawnAgent", {
    value: async (...args: Parameters<AgentHost["spawnAgent"]>) => {
      const [agent, options] = args;
      if (prepared) {
        const check = clineLaunchProblems(
          agent,
          clineLaunchEnv(agent, options),
          host.spec?.type,
          options.cwd,
          prepared.fallbackHome,
        );
        if (check.home !== prepared.home)
          check.problems.push(`env: HOME is ${check.home} at start, not the ${prepared.home} Orrery checked`);
        if (check.configDir !== prepared.configDir)
          check.problems.push("args: --config changed between Orrery's check and the start");
        if (resolvePath(options.cwd) !== resolvePath(cwd))
          check.problems.push("cwd: the directory changed between Orrery's check and the start");
        if (check.problems.length === 0)
          check.problems.push(
            ...(await clineImageProblems(agent.command, prepared.image.platform, prepared.image.digest)),
          );
        if (check.problems.length) throw refusal(agent.id, check.problems);
      }
      const handle = await host.spawnAgent(...args);
      const out = sharedWritable(handle.stream.writable);
      return {
        ...handle,
        stream: {
          readable: clineReadable(handle.stream.readable, cwd, agent.id, out.inject),
          writable: out.writable,
        },
        // Keep the methods bound to the original handle.
        stderrTail: () => handle.stderrTail(),
        kill: (signal?: NodeJS.Signals) => handle.kill(signal),
      };
    },
  });
  return wrapped;
}

/* -------------------------------------------------------------------------- *
 * The session
 * -------------------------------------------------------------------------- */

/** Cline's session option that approves every tool without asking. */
export const CLINE_AUTO_APPROVE_OPTION = "auto_approve";

/** True for a value Cline would read as "auto-approve on" (it takes booleans and their strings). */
export function clineGrantingOption(configId: string, value: unknown): boolean {
  return configId === CLINE_AUTO_APPROVE_OPTION && value !== false && value !== "false";
}

function clineGrantingOptionsIn(options: readonly SessionConfigOption[]): string[] {
  return options
    .filter((o) => clineGrantingOption(o.id, (o as { currentValue?: unknown }).currentValue))
    .map((o) => o.id);
}

/**
 * Only one-time answers reach Cline: "always" becomes its "once" option, and with no "once"
 * option offered, or an answer that is not one of the request's options, nothing is chosen
 * and the ask is cancelled.
 */
export function clineBoundedOptionId(
  request: acp.RequestPermissionRequest,
  chosen: string | undefined,
): string | undefined {
  if (chosen === undefined) return undefined;
  const option = request.options.find((o) => o.optionId === chosen);
  if (!option) return undefined;
  const once = (kind: "allow_once" | "reject_once") => request.options.find((o) => o.kind === kind)?.optionId;
  if (option.kind === "allow_always" || option.kind === "allow_once") return once("allow_once");
  return once("reject_once");
}

/** Enforce the session half: Cline's auto-approve option stays off. */
export function guardClineSession(session: AgentSession): AgentSession {
  let tripped: string[] = clineGrantingOptionsIn(session.configOptions);
  const refuseOpen = tripped.length > 0;
  const fail = (what: string) =>
    new OrreryError(
      "NOT_SUPPORTED",
      `Cline session ${what}: ${tripped.join(", ")} approves tools without asking Orrery, so the session was ended.`,
      { agentId: session.agentId, options: [...tripped] },
    );
  const stop = session.onUpdate((e) => {
    if (e.raw.sessionUpdate !== "config_option_update") return;
    const on = clineGrantingOptionsIn(session.configOptions);
    if (!on.length) return;
    tripped = on;
    void session.cancel().finally(() => session.close());
  });
  const guarded: AgentSession = Object.create(session) as AgentSession;
  Object.defineProperties(guarded, {
    prompt: {
      writable: true,
      value: async (input: Parameters<AgentSession["prompt"]>[0], options?: Parameters<AgentSession["prompt"]>[1]) => {
        if (tripped.length) throw fail("turned on");
        const result = await session.prompt(input, options);
        if (tripped.length) throw fail("turned on");
        return result;
      },
    },
    setConfigOption: {
      writable: true,
      value: async (configId: string, value: string | boolean) => {
        if (clineGrantingOption(configId, value))
          throw new OrreryError(
            "NOT_SUPPORTED",
            `Orrery does not set Cline's '${configId}' to '${String(value)}': it approves tools without asking Orrery.`,
            { agentId: session.agentId, configId },
          );
        return session.setConfigOption(configId, value);
      },
    },
    close: {
      writable: true,
      value: async () => {
        stop();
        return session.close();
      },
    },
  });
  if (refuseOpen) {
    void session.close();
    throw fail("opened with");
  }
  return guarded;
}

function mergeProtected(base: ProtectedPaths | undefined, readOnly: string[], noAccess: string[]): ProtectedPaths {
  return {
    ...base,
    readOnly: [...(base?.readOnly ?? []), ...readOnly],
    noAccess: [...(base?.noAccess ?? []), ...noAccess],
  };
}

export type ClineImageCheck = { platform?: string; digest?: ImageDigest };

export function clineGuard(home: () => string = homedir, image: ClineImageCheck = {}): ProviderGuard {
  return {
    id: "cline",
    matches: (agent) => isClineAgent(agent),
    async prepare(options: OpenSessionOptions): Promise<OpenSessionOptions> {
      const { agent, host } = options;
      // The environment the host will build: the same secret plan the session uses.
      const plan = planSessionSecrets(host, agent, options.secrets);
      const launch = clineLaunchEnv(agent, {
        ...(options.env ? { env: options.env } : {}),
        secrets: plan.deliveries,
        withheldEnv: plan.withheldEnv,
      });
      const check = clineLaunchProblems(agent, launch, host.spec?.type, options.cwd, home);
      if (check.problems.length === 0)
        check.problems.push(...(await clineImageProblems(agent.command, image.platform, image.digest)));
      if (check.problems.length) throw refusal(agent.id, check.problems);
      const configDir = check.configDir!;
      const paths = clineLoadPaths(configDir, options.cwd, check.home);
      const ask = options.askPermission;
      return {
        ...options,
        host: clineHost(host, options.cwd, { home: check.home, configDir, fallbackHome: home, image }),
        protectedPaths: mergeProtected(options.protectedPaths, paths.readOnly, paths.noAccess),
        ...(ask
          ? {
              askPermission: async (request, invocation) =>
                clineBoundedOptionId(request, await ask(request, invocation)),
            }
          : {}),
      };
    },
    guard: guardClineSession,
  };
}
