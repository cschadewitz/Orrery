/**
 * The coordinator's host session (#1881; incubating flag `coordinator`, ADR 0014): one agent
 * session for one thread, opened through the same `SessionFactory` the engine uses, so every guard,
 * secret rule and host check of a step's open applies to it.
 *
 * What makes it the coordinator's and not a step's:
 *
 * - **No tools of its own, by capability.** The open asks for `ownTools: "none"`, which a route that
 *   cannot take the agent's own tools away refuses before anything starts (`toolOnlyRefusal` in
 *   `@orrery/agents`), and the session that opens must say it took them away
 *   (`AgentSession.ownTools`); one that does not is closed and refused. The deny-all profile below
 *   is a floor under that, never the proof of it: a policy decides only the calls a route shows it.
 *   The one route that qualifies is the Claude Agent SDK's (#1904), with the `coordinator` flag and
 *   that route's experimental setting on.
 * - **Deny-all profile.** The agent is opened with a policy that denies every call it asks about,
 *   without its own MCP servers or catalog capabilities, no secrets beyond its own login, no judge,
 *   and nobody to ask.
 * - **Scratch directory.** Its working directory is an empty directory of its own under the store,
 *   never a repository. Only an agent on this daemon's own machine is opened, where that directory is.
 * - **Reserved slot.** It takes a `coordinator` slot (`SessionSlots.reserve`), outside
 *   `limits.maxAgentSessions` and every agent and host cap, bounded by `coordinator.maxLiveSessions`.
 *   The slot is returned once the agent's process is confirmed gone. A caller may take the slot
 *   first (`reserve`) and open with it, so a turn that must not start without a session asks before.
 * - **Resume.** A thread's earlier session id is asked for again (`resumeSessionId`); whether the
 *   route loaded it or opened a fresh session is reported, so the service primes a fresh one from
 *   the journal.
 */
import { mkdir } from "node:fs/promises";
import { join } from "node:path";
import { OrreryError, type AgentSpec, type Logger } from "@orrery/core";
import { startupTermination, type AgentRegistry, type AgentSession, type SessionContinuity } from "@orrery/agents";
import type { SessionFactory, SessionSlot, SessionSlots } from "@orrery/engine";
import type { CoordinatorToolTransport, GatewaySessionBinding } from "./transport.js";

/** The `coordinator:` config section as the host reads it. */
export interface CoordinatorHostConfig {
  agent?: string | undefined;
  maxLiveSessions: number;
  idleCloseMinutes: number;
}

export interface CoordinatorHostOptions {
  /** The engine's session factory (`Orchestrator.sessionFactory`). */
  sessionFactory: SessionFactory;
  /** The agents and hosts of the active configuration. */
  agents: () => AgentRegistry;
  /** The daemon's session slots (`Orchestrator.sessionSlots`). */
  slots: SessionSlots;
  /** Each thread's scratch directory is `<scratchRoot>/<threadId>`. */
  scratchRoot: string;
  transport: CoordinatorToolTransport;
  logger?: Logger;
}

/** A session open for one thread. */
export interface HostedSession {
  readonly session: AgentSession;
  /** Whether the route loaded the thread's earlier session (`loaded`) or opened a fresh one. */
  readonly continuity: SessionContinuity["mode"];
  /** Close the session, stop its tools and return its slot once its process is gone. Idempotent. */
  close(): Promise<void>;
}

/** The configured agent, where it runs, and the coordinator slot held for its session. */
export interface ReservedSession {
  readonly agentId: string;
  readonly spec: AgentSpec;
  readonly host: ReturnType<AgentRegistry["host"]>;
  readonly slot: SessionSlot;
}

/** `details.reason` when every coordinator slot is held. */
export const COORDINATOR_NO_SLOT = "no-coordinator-slot";

/** The agent as the coordinator opens it: denied every call it asks about, with nothing extra. */
export function toolOnlyProfile(spec: AgentSpec): AgentSpec {
  const { capabilities: _capabilities, ...rest } = spec;
  return { ...rest, permissions: { default: "deny", rules: [] }, mcpServers: [] };
}

export class CoordinatorHost {
  constructor(private readonly options: CoordinatorHostOptions) {}

  /**
   * Hold a slot for a session of `config.agent`, or throw why there is none (`COORDINATOR_NO_SLOT`
   * when every slot is held). `open` takes what this answers; one that is not opened is released.
   */
  reserve(config: CoordinatorHostConfig): ReservedSession {
    const agentId = config.agent;
    if (agentId === undefined)
      throw new OrreryError("NOT_SUPPORTED", "no coordinator agent is configured (coordinator.agent)", {
        reason: "no-coordinator-agent",
      });
    const registry = this.options.agents();
    const spec = registry.listAgents().find((a) => a.id === agentId);
    if (!spec)
      throw new OrreryError("CONFIG_INVALID", `coordinator.agent names ${agentId}, which is not in agents[]`, {
        reason: "no-coordinator-agent",
      });
    const host = registry.host(spec.hostId);
    if (host.spec.type !== "local")
      throw new OrreryError(
        "NOT_SUPPORTED",
        `agent ${agentId} runs on host ${spec.hostId}; the coordinator's scratch directory is on this daemon's machine, so its agent must be too`,
        { reason: "coordinator-agent-not-local" },
      );
    const slot = this.options.slots.reserve({
      class: "coordinator",
      agentId,
      hostId: spec.hostId,
      max: config.maxLiveSessions,
    });
    if (!slot)
      throw new OrreryError(
        "RUN_STATE",
        `every coordinator session slot is in use (coordinator.maxLiveSessions: ${config.maxLiveSessions})`,
        { reason: COORDINATOR_NO_SLOT },
      );
    return { agentId, spec, host, slot };
  }

  /** Open `config.agent` for `threadId`, its tools reaching `binding`, in `reserved` when given. */
  async open(
    threadId: string,
    config: CoordinatorHostConfig,
    binding: GatewaySessionBinding,
    resumeSessionId?: string,
    reserved: ReservedSession = this.reserve(config),
  ): Promise<HostedSession> {
    const { agentId, spec, host, slot } = reserved;
    let attachment: Awaited<ReturnType<CoordinatorToolTransport["attach"]>> | undefined;
    let released = false;
    try {
      const cwd = join(this.options.scratchRoot, threadId);
      await mkdir(cwd, { recursive: true, mode: 0o700 });
      attachment = await this.options.transport.attach(binding);
      let continuity: SessionContinuity["mode"] = "fresh";
      const session = await this.options.sessionFactory({
        host,
        agent: toolOnlyProfile(spec),
        cwd,
        ownTools: "none",
        ...attachment.options,
        ...(this.options.logger ? { logger: this.options.logger } : {}),
        // Nobody is asked: every call the agent asks about is denied.
        askPermission: async () => undefined,
        ...(resumeSessionId !== undefined ? { resumeSessionId } : {}),
        onSessionContinuity: (state) => {
          continuity = state.mode;
        },
      });
      if (session.ownTools !== "none") {
        // The route opened it anyway: it keeps its own tools, and a policy over them is no proof.
        released = true;
        await this.release(session, slot);
        throw new OrreryError(
          "NOT_SUPPORTED",
          `agent ${agentId}'s session keeps tools of its own, so it cannot host the coordinator; it was closed`,
          { reason: "tool-only-unavailable", agentId },
        );
      }
      const attached = attachment;
      let closing: Promise<void> | undefined;
      return {
        session,
        continuity,
        close: () =>
          (closing ??= (async () => {
            attached.detach();
            await this.release(session, slot);
          })()),
      };
    } catch (error) {
      attachment?.detach();
      // A session that opened returns its slot through `release`, once its process is gone; a
      // failed open that spawned one returns it once that process has exited.
      if (!released) {
        const exited = startupTermination(error);
        if (exited)
          void exited.then(
            () => slot.release(),
            () => slot.unconfirmed(),
          );
        else slot.release();
      }
      throw error;
    }
  }

  /** Close `session` and return `slot` once its process is confirmed gone; keep it held if not. */
  private async release(session: AgentSession, slot: SessionSlot): Promise<void> {
    slot.closing();
    try {
      await session.close();
    } catch (error) {
      this.options.logger?.warn("coordinator session close failed", { error: String(error) });
    }
    try {
      await (session.terminated ?? Promise.resolve());
      slot.release();
    } catch {
      slot.unconfirmed();
    }
  }
}
