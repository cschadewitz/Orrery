/**
 * The orchestrator's peer seam (#373; experimental flag `peer-collaboration`): what turns an agent
 * step whose node selects `collaboration` into a peer participant, and lets it go again.
 *
 * - **Identity.** A step visit is one participant: its address is derived from the scope and the
 *   visit's `delegationId` (the first attempt's step run), so a retry, a resumed run or a replaced
 *   session is the same participant at the next generation, never a new one.
 * - **Open.** Before the session opens, the step's tool servers (`servers`, workstream B's
 *   `peerSessionTools`) are offered with a seat read at every call. Once it opened, the delivery
 *   mode is read back from what the session actually serves (`deliveryMode`), the participant is
 *   registered (or, already registered by an earlier attempt or session, advanced to the next
 *   generation), and only then does the seat answer: no call reaches the service before.
 * - **Close.** On the step's completion, its final failure, a cancel or the run's end. A retry
 *   keeps it open: the next attempt advances it.
 *
 * Nothing here is authoritative: the service's journal is. The seat is the engine's binding of
 * the calling session to a participant and generation, which no agent can name.
 */
import {
  OrreryError,
  peerParticipantId,
  peerRunScopeId,
  type PeerAction,
  type PeerCaller,
  type PeerCloseReason,
  type PeerCollaborationConfig,
  type PeerDeliveryMode,
  type PeerParticipant,
  type PeerService,
  type ResolvedNodeCollaboration,
} from "@orrery/core";
import {
  ORRERY_PEERS_SERVER,
  type AgentSession,
  type LocalMcpServer,
  type LocalMcpStdioFallback,
  type PeerToolBinding,
  type PeerToolHandlersWithReceipts,
} from "@orrery/agents";
import type { StepPeerDelivery } from "./checkpoint.js";
import { peerSessionRefusal } from "./refusals.js";
import { peerDeliveryMode, peerSessionTools, peerToolsServed, type PeerSessionTools } from "./tool-server.js";

/** The one server the peer tools are served under, on every route (`ORRERY_PEERS_SERVER`). */
export const PEER_TOOLS_SERVER_NAME = ORRERY_PEERS_SERVER;

/** The participant a step's session acts as, as the engine holds it now (B's `StepPeerSeat`). */
export interface PeerStepSeat {
  readonly scopeId: string;
  readonly participantId: string;
  readonly generation: number;
  readonly runId: string;
  readonly stepRunId: string;
  readonly delegationId: string;
  /** The node's grant (`collaboration.can`). */
  readonly can: readonly PeerAction[];
  /** It opted in to in-turn steering (`collaboration.steer`). */
  readonly steer: boolean;
}

/** What a step's session is offered, for the tool servers. */
export interface PeerSessionServersInput {
  readonly service: PeerService;
  /** The participant now; undefined before it registered and once the step let go of it. */
  readonly seat: () => PeerStepSeat | undefined;
  readonly collaboration: ResolvedNodeCollaboration;
  /**
   * The generation the session about to open holds once it opened: undefined until the seam
   * registered or advanced the participant for this open. A server binds its calls to it, never
   * to whatever generation the participant reaches later (`PeerSessionToolsOptions.enrolled`).
   */
  readonly enrolled: () => number | undefined;
}

/** A step's participant for checkpoint delivery: workstream B's `StepPeerDelivery`. */
export type PeerStepDelivery = StepPeerDelivery;

/**
 * The step session's peer tools by default: workstream B's `peerSessionTools`, the one
 * `orrery-peers` server every route adapts (the relay serves it, the Claude Agent SDK and Codex
 * app-server carry its handlers in process, and the stdio shim reaches the same handlers through
 * `PeerStepSeam.handlersOf`).
 */
export function defaultPeerSessionServers(input: PeerSessionServersInput): LocalMcpServer[] {
  return [
    peerSessionTools({
      service: input.service,
      seat: input.seat,
      enrolled: input.enrolled,
      can: input.collaboration.can,
      limits: input.collaboration.limits,
      // A steer request is always taken: the service delivers it in-turn where the recipient opted
      // in and its route can steer, at the checkpoint otherwise (#1854).
      steerAvailable: () => true,
    }),
  ];
}

export interface PeerStepSeamOptions {
  readonly service: PeerService;
  /**
   * The workspace's `collaboration` configuration, for a run admitted without a configuration
   * generation. A run pinned to one always uses its generation's.
   */
  readonly collaboration?: () => PeerCollaborationConfig | undefined;
  /**
   * The step session's tool servers. Default: `defaultPeerSessionServers` (workstream B's
   * `peerSessionTools`). Tests may pass their own.
   */
  readonly servers?: (input: PeerSessionServersInput) => readonly LocalMcpServer[];
  /**
   * How the open session can receive. Default: workstream B's `peerDeliveryMode`: `tools` when it
   * reports serving `orrery-peers`, `checkpoint` otherwise, `none` without `receive`.
   */
  readonly deliveryMode?: (session: AgentSession, can: readonly PeerAction[]) => PeerDeliveryMode;
  /**
   * Refuse a session that cannot do what the node asks. Default: workstream B's
   * `peerSessionRefusal` (a node that may `send` or `discover` needs the peer tools, whether or not it may `receive`).
   */
  readonly refusal?: (input: {
    nodeId: string;
    agentId: string;
    can: readonly PeerAction[];
    /** The session serves the peer tools. */
    tools: boolean;
  }) => Error | undefined;
  readonly now?: () => number;
  /**
   * The stdio shim for an agent that cannot take the peer tools over ACP (#1855): `orrery mcp
   * --toolset peers` with a provisional session token for the participant. The seat's generation
   * is 0: it is not known until the session opens, when `bind` names the one registration reserved.
   * Absent: such an agent gets no tools (checkpoint delivery only).
   */
  readonly shim?: (input: { readonly seat: PeerStepSeat }) => Promise<PeerShimLaunch | undefined>;
  /**
   * The participant's presence may read differently now (#2254): a turn the step sent began or
   * ended, or the step took or let go of its session. `createPeerRuntime` passes the service's
   * `presenceChanged`, which coalesces them per scope; absent, nobody is told.
   */
  readonly presenceChanged?: (scopeId: string) => void;
}

/** One shim launch, for one session about to open (#1855). */
export interface PeerShimLaunch extends LocalMcpStdioFallback {
  /**
   * The session opened and the participant took `generation`: the token now speaks for that
   * generation only. False when the token is gone (revoked or expired meanwhile).
   */
  bind(generation: number): boolean;
  /** This launch will not be the participant's session: revoke its token. Idempotent. */
  release(): void;
}

/** One step visit's place in a scope, as the orchestrator knows it before the session opens. */
export interface PeerStepInput {
  readonly rootRunId: string;
  /** The root run's starter, whose `peers.use` the participant runs under. */
  readonly ownerPrincipalId: string;
  readonly runId: string;
  readonly stepRunId: string;
  /** The visit's first attempt's step run (`firstAttemptOf`). */
  readonly delegationId: string;
  readonly nodeId: string;
  readonly label: string;
  readonly role?: string;
  readonly branchKey?: string;
  readonly collaboration: ResolvedNodeCollaboration;
}

export class PeerStepSeam {
  /** The participants whose step holds an open session in this process, by participant id. */
  private readonly open = new Map<string, PeerStepParticipant>();

  constructor(readonly options: PeerStepSeamOptions) {}

  get service(): PeerService {
    return this.options.service;
  }

  /** The participant of one step visit. Nothing is written until its session opens. */
  forStep(input: PeerStepInput): PeerStepParticipant {
    return new PeerStepParticipant(this.options, input, this.open);
  }

  /**
   * The live turn a shim call of `seat` belongs to (#1855): the id of the turn the step's session
   * is running now, as the session itself reports it, while that step holds the session in this
   * process at that generation. Undefined between turns, once the step let go of its session or
   * participant, and for any other generation or step: the call is then refused as outside a turn.
   * Each turn has its own id, so a call still running when its turn ends is never answered to the
   * next one (the toolset checks the turn again before it answers).
   */
  turnOf(seat: {
    readonly participantId: string;
    readonly generation: number;
    readonly stepRunId: string;
  }): string | undefined {
    const held = this.open.get(seat.participantId);
    const now = held?.seat();
    if (!held || !now || now.generation !== seat.generation || now.stepRunId !== seat.stepRunId) return undefined;
    return held.liveTurn();
  }

  /**
   * What this process's step holds for `participant` (#2254): `busy` while a turn the step sent on
   * its session runs, `idle` while the step holds the session between turns, undefined when no step
   * here holds a session for the participant at its current generation (before the session opens,
   * between attempts, once the step let go, or another process drives it). Read from the step's own
   * calls (`PeerStepParticipant.tracked`), never from the agent's say-so.
   */
  heldPresence(participant: Pick<PeerParticipant, "participantId" | "generation">): "busy" | "idle" | undefined {
    const held = this.open.get(participant.participantId);
    if (!held || held.seat()?.generation !== participant.generation) return undefined;
    return held.heldPresence();
  }

  /**
   * The handlers behind the step session's `orrery-peers` server, for a shim call of `binding`
   * (#1855): the same handlers the relay and the in-process routes use, so the shim's
   * `inbox_read` receipts settle at that session's turn end too, under the node's own limits.
   * Undefined unless the step holds its session in this process at that generation and step.
   */
  handlersOf(
    binding: Pick<PeerToolBinding, "participantId" | "generation" | "stepRunId">,
  ): PeerToolHandlersWithReceipts | undefined {
    const held = this.open.get(binding.participantId);
    const now = held?.seat();
    if (!held || !now || now.generation !== binding.generation || now.stepRunId !== binding.stepRunId) return undefined;
    return held.tools()?.handlers;
  }
}

export class PeerStepParticipant {
  readonly scopeId: string;
  readonly participantId: string;
  private participant: PeerParticipant | undefined;
  private closed = false;
  /** The session the participant answers for, while the step holds it. */
  private session: AgentSession | undefined;
  /** The shim launched for the session about to open, if the agent asked for one. */
  private launch: PeerShimLaunch | undefined;
  /**
   * The shim bound to the session the step holds now (#1855): its token is revoked when the step
   * puts that session back or lets go, so it never outlives the session it was issued for, even
   * while the participant stays registered (a retry, or a run paused at a gate).
   */
  private bound: { readonly session: AgentSession; readonly launch: PeerShimLaunch } | undefined;
  /** What the last `servers()` offered the session about to open, enrolled by `opened`. */
  private offered: { enrolled: number | undefined; servers: readonly LocalMcpServer[] } | undefined;
  /** The open session's `orrery-peers` server, once it opened with one. */
  private served: PeerSessionTools | undefined;
  /** Turns the step sent on each session and that have not ended yet (`tracked`), by session. */
  private readonly turns = new WeakMap<AgentSession, number>();

  constructor(
    private readonly options: PeerStepSeamOptions,
    readonly input: PeerStepInput,
    private readonly registry: Map<string, PeerStepParticipant> = new Map(),
  ) {
    this.scopeId = peerRunScopeId(input.rootRunId);
    this.participantId = peerParticipantId(this.scopeId, input.delegationId);
  }

  /** The seat now: undefined before the session opened and once the step let go. */
  seat(): PeerStepSeat | undefined {
    const participant = this.participant;
    if (!participant || this.closed) return undefined;
    return {
      scopeId: this.scopeId,
      participantId: this.participantId,
      generation: participant.generation,
      runId: this.input.runId,
      stepRunId: this.input.stepRunId,
      delegationId: this.input.delegationId,
      can: this.input.collaboration.can,
      steer: this.input.collaboration.steer,
    };
  }

  caller(): PeerCaller | undefined {
    const seat = this.seat();
    return seat ? { scopeId: seat.scopeId, participantId: seat.participantId, generation: seat.generation } : undefined;
  }

  /**
   * The servers to offer the session about to open. They answer only once `opened` enrolled them
   * at the generation the open registered: before that, every call is `PEER_NOT_PARTICIPANT`.
   */
  servers(): LocalMcpServer[] {
    const offered: { enrolled: number | undefined; servers: readonly LocalMcpServer[] } = {
      enrolled: undefined,
      servers: [],
    };
    const servers = [
      ...(this.options.servers ?? defaultPeerSessionServers)({
        service: this.options.service,
        seat: () => this.seat(),
        collaboration: this.input.collaboration,
        enrolled: () => offered.enrolled,
      }),
    ];
    offered.servers = servers;
    this.offered = offered;
    const shim = this.options.shim;
    if (shim)
      for (const server of servers)
        if (server.name === PEER_TOOLS_SERVER_NAME)
          // Mutated, not copied: a server may be a class whose methods a spread would drop.
          server.stdioFallback = async () => {
            const seat = await this.launchSeat();
            this.launch?.release();
            this.launch = await shim({ seat });
            return this.launch;
          };
    return servers;
  }

  /**
   * The seat a shim is launched for, before the session opens. Its generation is 0: the one the
   * session will hold is reserved by `opened`, which binds the launch's token to it.
   */
  private async launchSeat(): Promise<PeerStepSeat> {
    if (this.closed) throw new OrreryError("PEER_CLOSED", "the step let go of its participant");
    const snapshot = (await this.options.service.participants(this.scopeId)).find(
      (s) => s.participant.participantId === this.participantId,
    );
    if (snapshot?.participant.state === "closed") throw new OrreryError("PEER_CLOSED", "the participant is closed");
    return {
      scopeId: this.scopeId,
      participantId: this.participantId,
      generation: 0,
      runId: this.input.runId,
      stepRunId: this.input.stepRunId,
      delegationId: this.input.delegationId,
      can: this.input.collaboration.can,
      steer: this.input.collaboration.steer,
    };
  }

  /**
   * The session opened: refuse it if it cannot do what the node asks, then register the
   * participant, or advance the one an earlier attempt or session registered.
   */
  async opened(session: AgentSession, agentId: string): Promise<PeerParticipant> {
    // The shim launched for this open (if any) is bound to the generation reserved here, or
    // revoked if the open does not go through.
    const launch = this.launch;
    this.launch = undefined;
    const offered = this.offered;
    this.offered = undefined;
    try {
      const participant = await this.register(session, agentId);
      if (launch) {
        // One shim per held session: one an earlier open of this step bound is let go now (its
        // generation is behind already, so the service's advance revoked it too).
        this.bound?.launch.release();
        this.bound = launch.bind(participant.generation) ? { session, launch } : undefined;
      }
      // The servers offered to this open now answer, as this generation only.
      if (offered) {
        offered.enrolled = participant.generation;
        this.served = offered.servers.find(isPeerSessionTools);
      }
      this.session = session;
      this.registry.set(this.participantId, this);
      this.presenceChanged();
      return participant;
    } catch (error) {
      launch?.release();
      throw error;
    }
  }

  /** The id of the turn the step's session is running now, or undefined (see `PeerStepSeam.turnOf`). */
  liveTurn(): string | undefined {
    if (!this.participant || this.closed) return undefined;
    return this.session?.activeTurnId?.();
  }

  /**
   * The step's view of `session` (#2254): the same session, whose `prompt` counts the turns the
   * step sends while they run, so presence reads `busy` from a turn the daemon itself started and
   * has not seen end, on every route. Everything else is the session's own.
   */
  tracked(session: AgentSession): AgentSession {
    const view: AgentSession = Object.create(session) as AgentSession;
    view.prompt = async (input, options) => {
      this.turns.set(session, (this.turns.get(session) ?? 0) + 1);
      this.presenceChanged();
      try {
        return await session.prompt(input, options);
      } finally {
        this.turns.set(session, (this.turns.get(session) ?? 1) - 1);
        this.presenceChanged();
      }
    };
    return view;
  }

  /** Tell whoever follows presence that this participant's may have changed (#2254). */
  private presenceChanged(): void {
    try {
      this.options.presenceChanged?.(this.scopeId);
    } catch {
      // Presence is advisory: telling it never fails the step.
    }
  }

  /** `busy` or `idle` while the step holds its session, undefined otherwise (`PeerStepSeam.heldPresence`). */
  heldPresence(): "busy" | "idle" | undefined {
    const session = this.session;
    if (!this.participant || this.closed || !session) return undefined;
    return (this.turns.get(session) ?? 0) > 0 ? "busy" : "idle";
  }

  /** The step put its session back (to a pool, or closed it): no turn of it is this step's any more. */
  sessionReleased(session: AgentSession): void {
    if (this.session === session) {
      this.session = undefined;
      this.presenceChanged();
    }
    // The shim's token ends with the session it was issued for, whatever the participant does next.
    if (this.bound?.session === session) this.releaseBound();
  }

  /** The open session's `orrery-peers` server, while the step holds it. */
  tools(): PeerSessionTools | undefined {
    return this.session && !this.closed ? this.served : undefined;
  }

  private async register(session: AgentSession, agentId: string): Promise<PeerParticipant> {
    if (this.closed) throw new OrreryError("PEER_CLOSED", "the step let go of its participant");
    const { collaboration } = this.input;
    const mode = (this.options.deliveryMode ?? ((s, can) => peerDeliveryMode(s, can)))(session, collaboration.can);
    const refusal = (this.options.refusal ?? peerSessionRefusal)({
      nodeId: this.input.nodeId,
      agentId,
      can: collaboration.can,
      // Not the mode alone: a node that may not `receive` has mode `none` with the tools served.
      tools: mode === "tools" || peerToolsServed(session),
    });
    if (refusal) throw refusal;
    const attempt = {
      stepRunId: this.input.stepRunId,
      sessionId: session.id,
      agentId,
    };
    const registered = await this.options.service.register({
      scope: { kind: "run", scopeId: this.scopeId, rootRunId: this.input.rootRunId },
      binding: {
        kind: "step",
        runId: this.input.runId,
        delegationId: this.input.delegationId,
        nodeId: this.input.nodeId,
        ...(this.input.branchKey ? { branchKey: this.input.branchKey } : {}),
      },
      groups: collaboration.groups,
      ...(this.input.role ? { role: this.input.role } : {}),
      label: this.input.label,
      ownerPrincipalId: this.input.ownerPrincipalId,
      attempt,
      can: collaboration.can,
      deliveryMode: mode,
      steer: collaboration.steer,
      inboxTurns: collaboration.inboxTurns,
      limits: collaboration.limits,
      maxParticipants: collaboration.maxParticipants,
    });
    // A participant this visit registered before (an earlier attempt, a replaced session or a
    // resumed run) is the same one at the next generation: the old session's calls are now stale.
    const fresh =
      registered.generation === 1 &&
      registered.attempt.stepRunId === attempt.stepRunId &&
      registered.attempt.sessionId === attempt.sessionId;
    this.participant = fresh
      ? registered
      : await this.options.service.advanceGeneration({
          scopeId: this.scopeId,
          participantId: this.participantId,
          attempt,
          deliveryMode: mode,
        });
    return this.participant;
  }

  /** Checkpoint delivery's view of this participant (`StepContext.peers`). */
  delivery(): PeerStepDelivery {
    const limits = this.input.collaboration.limits;
    return {
      service: this.options.service,
      caller: () => this.caller(),
      receives: this.input.collaboration.can.includes("receive"),
      inboxTurns: this.input.collaboration.inboxTurns,
      limits: { maxBatchMessages: limits.maxBatchMessages, maxBatchBytes: limits.maxBatchBytes },
      // What the session's peer tools (relay, in process or shim) handed out in a turn and the
      // agent never acknowledged goes back as possibly delivered at that turn's end (#376).
      settleReceipts: () => this.served?.settleReceipts() ?? Promise.resolve(),
      ...(this.options.now ? { now: this.options.now } : {}),
    };
  }

  /** Let the participant go for good. Its pending deliveries become `undeliverable`. Idempotent. */
  async close(reason: PeerCloseReason): Promise<void> {
    if (this.closed) return;
    this.closed = true;
    this.letGo();
    if (!this.participant) {
      // Never opened in this process: close what an earlier one may have registered.
      const state = await this.options.service.participants(this.scopeId).catch(() => []);
      if (!state.some((s) => s.participant.participantId === this.participantId)) return;
    }
    await this.options.service.close({ scopeId: this.scopeId, participantId: this.participantId, reason });
  }

  /** Stop answering for the step without closing (a retry follows; the next attempt advances it). */
  detach(): void {
    this.participant = undefined;
    this.letGo();
  }

  private letGo(): void {
    if (this.session) this.presenceChanged();
    this.session = undefined;
    this.launch?.release();
    this.launch = undefined;
    this.releaseBound();
    if (this.registry.get(this.participantId) === this) this.registry.delete(this.participantId);
  }

  private releaseBound(): void {
    const bound = this.bound;
    this.bound = undefined;
    bound?.launch.release();
  }
}

function isPeerSessionTools(server: LocalMcpServer): server is PeerSessionTools {
  return (
    server.name === PEER_TOOLS_SERVER_NAME && typeof (server as Partial<PeerSessionTools>).settleReceipts === "function"
  );
}
