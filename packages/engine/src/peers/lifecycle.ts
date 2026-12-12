/**
 * The orchestrator's peer seam (#373; incubating flag `peer-collaboration`): what turns an agent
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
  type PeerLimits,
  type PeerParticipant,
  type PeerService,
  type ResolvedNodeCollaboration,
} from "@orrery/core";
import type { AgentSession, LocalMcpServer, LocalMcpStdioFallback } from "@orrery/agents";

/** The session server name workstream B serves the peer tools under (`ORRERY_PEERS_SERVER`). */
export const PEER_TOOLS_SERVER_NAME = "orrery-peers";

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
}

/** A step's participant for checkpoint delivery (B's `StepPeerDelivery`). */
export interface PeerStepDelivery {
  readonly service: PeerService;
  readonly caller: () => PeerCaller | undefined;
  readonly inboxTurns: number;
  readonly limits: Pick<PeerLimits, "maxBatchMessages" | "maxBatchBytes">;
  readonly now?: () => number;
}

export interface PeerStepSeamOptions {
  readonly service: PeerService;
  /**
   * The workspace's `collaboration` configuration, for a run admitted without a configuration
   * generation. A run pinned to one always uses its generation's.
   */
  readonly collaboration?: () => PeerCollaborationConfig | undefined;
  /** The step session's tool servers (workstream B's `peerSessionTools`). Absent: none (checkpoint only). */
  readonly servers?: (input: PeerSessionServersInput) => readonly LocalMcpServer[];
  /**
   * How the open session can receive (workstream B's `peerDeliveryMode`). Default: `tools` when
   * it reports serving `orrery-peers`, `checkpoint` otherwise, `none` without `receive`.
   */
  readonly deliveryMode?: (session: AgentSession, can: readonly PeerAction[]) => PeerDeliveryMode;
  /**
   * Refuse a session that cannot do what the node asks (workstream B's `peerSessionRefusal`).
   * Default: a node that may `send` or `discover` needs `tools`.
   */
  readonly refusal?: (input: {
    nodeId: string;
    agentId: string;
    can: readonly PeerAction[];
    mode: PeerDeliveryMode;
  }) => Error | undefined;
  readonly now?: () => number;
  /**
   * The stdio shim for an agent that cannot take the peer tools over ACP (#1855): `orrery mcp
   * --toolset peers` with a provisional session token for the participant. The seat's generation
   * is 0: it is not known until the session opens, when `bind` names the one registration reserved.
   * Absent: such an agent gets no tools (checkpoint delivery only).
   */
  readonly shim?: (input: { readonly seat: PeerStepSeat }) => Promise<PeerShimLaunch | undefined>;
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

/** The default delivery mode reading, as workstream B's `peerDeliveryMode`. */
export function servedPeerDeliveryMode(session: AgentSession, can: readonly PeerAction[]): PeerDeliveryMode {
  if (!can.includes("receive")) return "none";
  const served = (session as { readonly servedLocalMcpServers?: readonly string[] }).servedLocalMcpServers;
  return served?.includes(PEER_TOOLS_SERVER_NAME) ? "tools" : "checkpoint";
}

function defaultRefusal(input: {
  nodeId: string;
  agentId: string;
  can: readonly PeerAction[];
  mode: PeerDeliveryMode;
}): Error | undefined {
  if (input.mode === "tools") return undefined;
  const needs = input.can.filter((action) => action === "send" || action === "discover");
  if (needs.length === 0) return undefined;
  return new OrreryError(
    "PEER_UNSUPPORTED",
    `step ${input.nodeId} may ${needs.join(" and ")} in its collaboration group, but agent ${input.agentId}'s ` +
      `session cannot carry Orrery's peer tools`,
    { nodeId: input.nodeId, agentId: input.agentId, needs },
  );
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

  /** The servers to offer the session about to open (the seat answers once it registered). */
  servers(): LocalMcpServer[] {
    const servers = [
      ...(this.options.servers?.({
        service: this.options.service,
        seat: () => this.seat(),
        collaboration: this.input.collaboration,
      }) ?? []),
    ];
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
    try {
      const participant = await this.register(session, agentId);
      if (launch) launch.bind(participant.generation);
      this.session = session;
      this.registry.set(this.participantId, this);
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

  /** The step put its session back (to a pool, or closed it): no turn of it is this step's any more. */
  sessionReleased(session: AgentSession): void {
    if (this.session === session) this.session = undefined;
  }

  private async register(session: AgentSession, agentId: string): Promise<PeerParticipant> {
    if (this.closed) throw new OrreryError("PEER_CLOSED", "the step let go of its participant");
    const { collaboration } = this.input;
    const mode = (this.options.deliveryMode ?? servedPeerDeliveryMode)(session, collaboration.can);
    const refusal = (this.options.refusal ?? defaultRefusal)({
      nodeId: this.input.nodeId,
      agentId,
      can: collaboration.can,
      mode,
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
      inboxTurns: this.input.collaboration.inboxTurns,
      limits: { maxBatchMessages: limits.maxBatchMessages, maxBatchBytes: limits.maxBatchBytes },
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
    this.session = undefined;
    this.launch?.release();
    this.launch = undefined;
    if (this.registry.get(this.participantId) === this) this.registry.delete(this.participantId);
  }
}
