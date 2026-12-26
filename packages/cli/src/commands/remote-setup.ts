/**
 * The rest of the zero-touch host setup (#1233), after `orrery remote add --tailnet` has
 * installed and started the server: join this workspace's pool, enroll it as a delegation
 * worker, push a repository, install and sign in agents, and set the server's own configuration
 * (its workspace, those agents and workflows copied from this workspace), in that order, from
 * this computer.
 *
 * Each step that finishes is written to a journal under `$XDG_STATE_HOME/orrery/host-setup/`,
 * bound to the tailnet node, the account, the directory and the host keys the person confirmed
 * (`@orrery/protocol/host-setup`). Running the same command again resumes after the last finished
 * step; a journal for that node with anything else is refused, never reused.
 */
import { createHash } from "node:crypto";
import { mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import { OrreryError, remoteIdFor, withRemote, type RemoteDaemonSpec } from "@orrery/core";
import { ConfigModel } from "@orrery/daemon";
import { assertNoUnownedFirstRunMutation } from "@orrery/protocol/first-run-fence";
import {
  hostSetupDone,
  markHostSetupStep,
  type HostSetupJournal,
  type HostSetupStep,
} from "@orrery/protocol/host-setup";
import type { ConnectionProfile } from "@orrery/protocol/remote-access";
import { serverRootCommand } from "@orrery/protocol/server-host";
import { loadConfig } from "../bootstrap.js";
import type { CommandContext } from "./index.js";
import { enrollConfiguredRemote } from "./remote-enroll.js";

/** Where the journal for one tailnet node lives. */
export function hostSetupJournalFile(node: string, stateDir = defaultStateDir()): string {
  return join(stateDir, `${createHash("sha256").update(node).digest("hex").slice(0, 32)}.json`);
}

function defaultStateDir(): string {
  const base = process.env.XDG_STATE_HOME || join(homedir(), ".local", "state");
  return join(base, "orrery", "host-setup");
}

/** The stored journal, or undefined when there is none. Unparseable JSON is returned as text. */
export function readHostSetupJournal(file: string): unknown {
  let text: string;
  try {
    text = readFileSync(file, "utf8");
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
    throw error;
  }
  try {
    return JSON.parse(text) as unknown;
  } catch {
    return text;
  }
}

export function writeHostSetupJournal(file: string, journal: HostSetupJournal): void {
  mkdirSync(join(file, ".."), { recursive: true, mode: 0o700 });
  const temp = `${file}.${process.pid}.tmp`;
  writeFileSync(temp, `${JSON.stringify(journal, null, 2)}\n`, { mode: 0o600 });
  renameSync(temp, file);
}

export function dropHostSetupJournal(file: string): void {
  rmSync(file, { force: true });
}

/** What the rest of the setup was asked to do. */
export interface HostSetupPlan {
  /** Add it to this workspace's `remotes[]` and enroll it (`--join`, implied by `--pool`). */
  join: boolean;
  pool?: string | undefined;
  remoteId?: string | undefined;
  /** A repository to push (`--repo`). */
  repo?: string | undefined;
  /** Agents to install and sign in (`--agent`, repeatable). */
  agents: string[];
  /** Workflows from this workspace to copy there and run (`--workflow`, repeatable; #1235). */
  workflows: string[];
}

export function hostSetupPlan(ctx: CommandContext): HostSetupPlan {
  const text = (flag: string): string | undefined => {
    const value = ctx.flags[flag];
    if (value === undefined) return undefined;
    if (typeof value !== "string") throw new OrreryError("CONFIG_INVALID", `--${flag} takes a value`);
    return value;
  };
  const list = (value: CommandContext["flags"][string]) =>
    value === undefined ? [] : Array.isArray(value) ? value.map(String) : [String(value)];
  const agents = list(ctx.flags.agent);
  const workflows = list(ctx.flags.workflow);
  const pool = text("pool");
  const remoteId = text("remote-id");
  return {
    join: ctx.flags.join === true || pool !== undefined || remoteId !== undefined,
    pool,
    remoteId,
    repo: text("repo"),
    agents: [...new Set(agents)],
    workflows: [...new Set(workflows)],
  };
}

export function hostSetupRequested(plan: HostSetupPlan): boolean {
  return plan.join || plan.repo !== undefined || plan.agents.length > 0 || plan.workflows.length > 0;
}

export interface HostSetupSteps {
  /** `orrery remote push-repo <destination>` with `--repo`, as the person would run it. */
  pushRepo: (ctx: CommandContext) => Promise<number>;
  /** `orrery remote agent <action> <destination> --agent <id>`. */
  agent: (ctx: CommandContext, action: "install" | "login") => Promise<number>;
  /** Whether Orrery signs this agent in (Claude Code is signed in by the person). */
  signsIn: (agentId: string) => boolean;
  /**
   * Write and apply the server's own `workspace:` and `agents:` for what this run pushed and
   * installed, and copy and list the workflows it asked for. Idempotent, so it runs on every run
   * that asks for a repository, agents or workflows.
   */
  serverConfig: (plan: HostSetupPlan) => Promise<number>;
  /** Test seam: enrollment. */
  enroll?: (ctx: CommandContext, id: string, keys: readonly string[]) => Promise<number>;
  now?: () => string;
}

/**
 * Run each step of `plan` that `journal` does not record as finished, recording each as it
 * finishes. Stops at the first step that does not finish, with its exit code; 0 when all did.
 */
export async function continueHostSetup(
  ctx: CommandContext,
  input: {
    profile: ConnectionProfile;
    journal: HostSetupJournal;
    journalFile: string;
    plan: HostSetupPlan;
    steps: HostSetupSteps;
  },
): Promise<number> {
  const { profile, plan, steps } = input;
  let journal = input.journal;
  const now = steps.now ?? (() => new Date().toISOString());
  const finished = (step: HostSetupStep, remoteId?: string) => {
    journal = markHostSetupStep(remoteId ? { ...journal, remoteId } : journal, step, now());
    writeHostSetupJournal(input.journalFile, journal);
  };
  const skip = (step: HostSetupStep, what: string) => {
    if (!hostSetupDone(journal, step)) return false;
    ctx.err(`${what}: already done.`);
    return true;
  };

  if (plan.join) {
    if (!skip("join", "Join this workspace")) {
      const remoteId = await joinWorkspace(ctx, profile, journal, plan);
      if (remoteId === undefined) return 2;
      finished("join", remoteId);
    }
    if (!skip("enroll", "Enroll as a delegation worker")) {
      const remoteId = journal.remoteId!;
      ctx.err(`Enrolling ${remoteId} as a delegation worker with the host keys you confirmed.`);
      const enroll = steps.enroll ?? ((c, id, keys) => enrollConfiguredRemote(c, id, keys));
      let code: number;
      try {
        // The journal keeps them as ssh-keygen -l prints them (`ssh-ed25519 SHA256:…`); enrollment
        // takes the `SHA256:…` part.
        const keys = journal.binding.fingerprints.map((print) => print.slice(print.lastIndexOf(" ") + 1));
        code = await enroll(ctx, remoteId, keys);
      } catch (error) {
        if (error instanceof Error && /no workflow|No agent delegates/i.test(error.message)) {
          ctx.err(
            `Not enrolled yet: no agent delegates to ${remoteId}${plan.pool ? ` or the pool ${plan.pool}` : ""}. Add an orrery-daemon agent with ${plan.pool ? `pool: ${plan.pool}` : `profile: ${remoteId}`}, then run this again; it resumes here.`,
          );
          return 4;
        }
        throw error;
      }
      if (code !== 0) return code;
      finished("enroll");
    }
  }

  if (plan.repo !== undefined && !skip("repo", "Push the repository")) {
    const code = await steps.pushRepo(ctx);
    if (code !== 0) return code;
    finished("repo");
  }

  for (const agent of plan.agents) {
    const step = `agent:${agent}` as const;
    const agentCtx = { ...ctx, flags: { ...ctx.flags, agent } };
    if (!skip(step, `Install ${agent}`)) {
      const code = await steps.agent(agentCtx, "install");
      if (code !== 0) return code;
      finished(step);
    }
    if (!steps.signsIn(agent)) continue;
    const signin = `signin:${agent}` as const;
    if (!skip(signin, `Sign ${agent} in`)) {
      const code = await steps.agent(agentCtx, "login");
      if (code !== 0) return code;
      finished(signin);
    }
  }

  if (plan.repo !== undefined || plan.agents.length || plan.workflows.length) return steps.serverConfig(plan);
  return 0;
}

/**
 * Step 6's config half: this workspace's `remotes[]` entry for the server, and its pool
 * membership, written as field edits (comments and formatting kept), never as YAML to copy.
 */
async function joinWorkspace(
  ctx: CommandContext,
  profile: ConnectionProfile,
  journal: HostSetupJournal,
  plan: HostSetupPlan,
): Promise<string | undefined> {
  const { config, configDir, configFile } = await loadConfig(ctx.cwd, ctx.configPath);
  if (!configFile)
    throw new OrreryError(
      "CONFIG_INVALID",
      "There is no orrery.config.yaml here to add the machine to. Run this in your workspace, or pass --config.",
    );
  try {
    assertNoUnownedFirstRunMutation(configDir);
  } catch (error) {
    throw new OrreryError(
      "CONFIG_INVALID",
      `${(error as Error).message}. This workspace was set up by the desktop app, so only its own daemon may change it: add the machine from the app's Machines surface.`,
    );
  }
  const serverCommand = serverRootCommand(journal.binding.root);
  const host = profile.tailnet?.name ?? profile.destination.slice(profile.destination.lastIndexOf("@") + 1);
  // A Windows account is `DOMAIN\user`; ssh signs in as the user part, or as the person named it.
  const at = profile.destination.lastIndexOf("@");
  const account = journal.binding.account;
  const login = !account.includes("\\")
    ? account
    : at < 0
      ? account.slice(account.lastIndexOf("\\") + 1)
      : profile.destination.slice(0, at);
  const taken = new Set(config.remotes.map((remote) => remote.id));
  // An id chosen on an earlier run, or by the person, is kept; otherwise one from the host name.
  const existing = config.remotes.find(
    (remote) =>
      remote.destination === `${login}@${host}` &&
      (remote.tailnet === undefined || remote.tailnet.node === profile.tailnet?.node),
  );
  const id = journal.remoteId ?? plan.remoteId ?? existing?.id ?? remoteIdFor(host, taken);
  const remote: RemoteDaemonSpec = {
    id,
    name: host,
    destination: `${login}@${host}`,
    ...(profile.sshPort ? { sshPort: profile.sshPort } : {}),
    ...(profile.identityFile ? { identityFile: profile.identityFile } : {}),
    ...(profile.remotePort !== 6722 ? { remotePort: profile.remotePort } : {}),
    ...(serverCommand ? { serverCommand } : {}),
    // Bound to the node (#1229): delegation dials its current address, so a rename or a new
    // address on the tailnet keeps working and a different machine under the name is refused.
    ...(profile.tailnet ? { tailnet: { node: profile.tailnet.node, name: profile.tailnet.name } } : {}),
  };
  const model = new ConfigModel({ configDir, configFile });
  const document = await model.read("config");
  const planned = withRemote(document.parsed, remote, plan.pool);
  if (planned.kind === "conflict") {
    ctx.err(`Not added to this workspace: ${planned.reason} Nothing was changed.`);
    return undefined;
  }
  if (planned.kind === "edits") {
    await model.set({ document: "config", expectedRevision: document.revision, edits: planned.edits });
    ctx.err(
      `Added ${host} to ${configFile} as the remote ${id}${plan.pool ? `, in the pool ${plan.pool}` : ""}. A running daemon uses it once the configuration is applied.`,
    );
  } else ctx.err(`${configFile} already has the remote ${id}${plan.pool ? ` in the pool ${plan.pool}` : ""}.`);
  return id;
}
