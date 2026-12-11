/**
 * The delegation bridge over the wire (#376, protocol 2.102; incubating flag `peer-collaboration`):
 * the remote end a parent's bridge pumps against.
 *
 * - **Server** (`peerBridgeModel`, on the daemon running the delegated run): the `peers.bridge.*`
 *   methods over this daemon's own `PeerService`, in the delegated run's tree scope. The guard has
 *   already checked `runs.control` on the run, which the parent's enrolled principal holds because
 *   it admitted it. Beyond that, the caller acts only as a mirror: `claim`, `confirm`, `release`,
 *   `send` and `closeMirror` refuse any participant that is not a registered mirror (`bridged`) of
 *   the bridged group in that scope, exactly as an unknown one (`PEER_NOT_FOUND`). Mirrors run under
 *   the caller's own `peers.use`, so the remote's grants decide what crosses, as at home.
 * - **Client** (`remotePeerBridgeEnd`, on the parent): a `PeerBridgeEnd` whose every operation is
 *   one of those calls, so `createPeerBridge` pumps it like a local end. Peer refusals come back as
 *   `OrreryError`s with their peer code, so the pump tells a refusal from a transport failure.
 */
import {
  OrreryError,
  isPeerErrorCode,
  peerRunScopeId,
  type PeerAction,
  type PeerCaller,
  type PeerParticipant,
  type PeerSendInput,
  type PeerService,
} from "@orrery/core";
import {
  PEERS_BRIDGE_CLAIM_METHOD,
  PEERS_BRIDGE_CLOSE_MIRROR_METHOD,
  PEERS_BRIDGE_CONFIRM_METHOD,
  PEERS_BRIDGE_COUNTERPARTS_METHOD,
  PEERS_BRIDGE_MIRROR_METHOD,
  PEERS_BRIDGE_PARTICIPANTS_METHOD,
  PEERS_BRIDGE_RELEASE_METHOD,
  PEERS_BRIDGE_SEND_METHOD,
  PeersBridgeClaimResultSchema,
  PeersBridgeCounterpartsResultSchema,
  PeersBridgeMirrorResultSchema,
  PeersBridgeParticipantsResultSchema,
  PeersBridgeSendResultSchema,
  type PeerBridgeCaller,
  type PeerBridgeParticipant,
  type PeersBridgeClaimParams,
  type PeersBridgeClaimResult,
  type PeersBridgeMirrorParams,
  type PeersBridgeSendParams,
  type PeersBridgeSendResult,
} from "@orrery/protocol";
import { localPeerBridgeEnd, type PeerBridgeEnd } from "./peer-bridge.js";

/** Every bridge call names the delegated run and the bridged group. */
export interface PeerBridgeTarget {
  readonly runId: string;
  readonly group: string;
}

export interface PeerBridgeModelOptions {
  readonly service: PeerService;
  /** This daemon's workspace: what its mirrors on the parent carry as their origin. */
  readonly workspaceId: string;
  /** The root of `runId`'s tree on this daemon, or undefined for an unknown run (`RUN_NOT_FOUND`). */
  readonly rootOf: (runId: string) => Promise<string | undefined>;
}

/** The server side of the `peers.bridge.*` methods; `principalId` is the authenticated caller. */
export interface PeerBridgeModel {
  participants(params: PeerBridgeTarget): Promise<{ participants: PeerBridgeParticipant[] }>;
  mirror(params: PeersBridgeMirrorParams, principalId: string): Promise<{ caller: PeerBridgeCaller }>;
  closeMirror(params: PeerBridgeTarget & { mirror: PeerBridgeCaller }, principalId: string): Promise<object>;
  claim(params: PeersBridgeClaimParams, principalId: string): Promise<PeersBridgeClaimResult>;
  confirm(params: PeerBridgeTarget & { as: PeerBridgeCaller; claimId: string }, principalId: string): Promise<object>;
  release(
    params: PeerBridgeTarget & { as: PeerBridgeCaller; claimId: string; mayHaveReached: boolean },
    principalId: string,
  ): Promise<object>;
  send(params: PeersBridgeSendParams, principalId: string): Promise<PeersBridgeSendResult>;
  counterparts(params: PeerBridgeTarget): Promise<{ pairs: [string, string][] }>;
}

const notFound = () => new OrreryError("PEER_NOT_FOUND", "no such mirror in this collaboration");

function wireParticipant(p: PeerParticipant): PeerBridgeParticipant {
  return {
    participantId: p.participantId,
    scopeId: p.scopeId,
    generation: p.generation,
    label: p.label,
    ...(p.role ? { role: p.role } : {}),
    groups: [...p.groups],
    can: [...p.can],
    state: p.state,
    ...(p.bridged ? { bridged: { ...p.bridged } } : {}),
  };
}

export function peerBridgeModel(options: PeerBridgeModelOptions): PeerBridgeModel {
  const { service } = options;
  /** The run tree's scope and an end over it, for one call. */
  const endFor = async (target: PeerBridgeTarget, principalId: string) => {
    const rootRunId = await options.rootOf(target.runId);
    if (!rootRunId) throw new OrreryError("RUN_NOT_FOUND", `run ${target.runId} not found`, { runId: target.runId });
    const scope = { kind: "run" as const, scopeId: peerRunScopeId(rootRunId), rootRunId };
    const end = localPeerBridgeEnd({
      service,
      scope,
      workspaceId: options.workspaceId,
      group: target.group,
      binding: {
        kind: "step",
        runId: target.runId,
        delegationId: `bridge:${target.runId}`,
        nodeId: "delegation-bridge",
      },
      attempt: { stepRunId: `bridge:${target.runId}` },
      ownerPrincipalId: principalId,
    });
    return { scope, end };
  };
  /** `as` must be a registered mirror of the group in the run's scope, at its generation. */
  const asMirror = async (target: PeerBridgeTarget, as: PeerBridgeCaller, principalId: string) => {
    const { scope, end } = await endFor(target, principalId);
    if (as.scopeId !== scope.scopeId) throw notFound();
    const found = (await end.participants()).find((p) => p.participantId === as.participantId);
    if (!found?.bridged) throw notFound();
    const caller: PeerCaller = { scopeId: as.scopeId, participantId: as.participantId, generation: as.generation };
    return { end, caller };
  };
  return {
    participants: async (target) => {
      // A read of the group's participants: the caller's own principal does not matter here.
      const { end } = await endFor(target, "");
      return { participants: (await end.participants()).map(wireParticipant) };
    },
    mirror: async (params, principalId) => {
      const { end } = await endFor(params, principalId);
      const of = {
        participantId: params.of.participantId,
        label: params.of.label,
        ...(params.of.role ? { role: params.of.role } : {}),
        can: [...params.of.can] as PeerAction[],
      } as unknown as PeerParticipant;
      const caller = await end.mirror(of, params.fromWorkspaceId);
      return {
        caller: { scopeId: caller.scopeId, participantId: caller.participantId, generation: caller.generation },
      };
    },
    closeMirror: async (params, principalId) => {
      const { end, caller } = await asMirror(params, params.mirror, principalId);
      await end.closeMirror(caller);
      return {};
    },
    claim: async (params, principalId) => {
      const { end, caller } = await asMirror(params, params.as, principalId);
      const batch = await end.claim(caller, { maxMessages: params.maxMessages, maxBytes: params.maxBytes });
      return {
        ...(batch.claimId ? { claimId: batch.claimId } : {}),
        messages: batch.messages.map((m) => ({
          ...m,
          sender: { ...m.sender },
          artifactRefs: m.artifactRefs.map((r) => ({ ...r })),
        })),
        remaining: batch.remaining,
      };
    },
    confirm: async (params, principalId) => {
      const { end, caller } = await asMirror(params, params.as, principalId);
      await end.confirm(caller, params.claimId);
      return {};
    },
    release: async (params, principalId) => {
      const { end, caller } = await asMirror(params, params.as, principalId);
      await end.release(caller, params.claimId, params.mayHaveReached);
      return {};
    },
    send: async (params, principalId) => {
      const { end, caller } = await asMirror(params, params.as, principalId);
      const i = params.input;
      const input: PeerSendInput = {
        to: [...i.to],
        body: i.body,
        idempotencyKey: i.idempotencyKey,
        ...(i.kind ? { kind: i.kind } : {}),
        ...(i.priority ? { priority: i.priority } : {}),
        ...(i.intent ? { intent: i.intent } : {}),
        ...(i.inReplyTo ? { inReplyTo: i.inReplyTo } : {}),
        ...(i.threadId ? { threadId: i.threadId } : {}),
      };
      return { ...(await end.send(caller, input)) };
    },
    counterparts: async (target) => {
      const { end } = await endFor(target, "");
      return { pairs: ((await end.counterparts?.()) ?? []).slice(-10_000).map(([a, b]) => [a, b] as [string, string]) };
    },
  };
}

/** A call on the remote daemon: resolves with the result, rejects with the remote's error. */
export type PeerBridgeCall = (method: string, params: unknown) => Promise<unknown>;

export interface RemotePeerBridgeEndOptions extends PeerBridgeTarget {
  readonly call: PeerBridgeCall;
  /** The remote daemon's workspace (its `hello.identity`). */
  readonly workspaceId: string;
}

/**
 * The remote end, as the parent's bridge sees it. An error whose code is a peer code becomes an
 * `OrreryError` with it (a refusal); anything else is left as it is (the pass stops and retries).
 */
export function remotePeerBridgeEnd(options: RemotePeerBridgeEndOptions): PeerBridgeEnd {
  const target = { runId: options.runId, group: options.group };
  const call = async (method: string, params: object): Promise<unknown> => {
    try {
      return await options.call(method, { ...target, ...params });
    } catch (error) {
      const code = (error as { code?: unknown }).code;
      if (typeof code === "string" && isPeerErrorCode(code) && !(error instanceof OrreryError))
        throw new OrreryError(code, error instanceof Error ? error.message : code);
      throw error;
    }
  };
  const wire = (as: PeerCaller): PeerBridgeCaller => ({
    scopeId: as.scopeId,
    participantId: as.participantId,
    generation: as.generation,
  });
  return {
    workspaceId: options.workspaceId,
    participants: async () =>
      PeersBridgeParticipantsResultSchema.parse(await call(PEERS_BRIDGE_PARTICIPANTS_METHOD, {})).participants.map(
        (p) => p as unknown as PeerParticipant,
      ),
    mirror: async (of, fromWorkspaceId) =>
      PeersBridgeMirrorResultSchema.parse(
        await call(PEERS_BRIDGE_MIRROR_METHOD, {
          of: {
            participantId: of.participantId,
            label: of.label,
            ...(of.role ? { role: of.role } : {}),
            can: [...of.can],
          },
          fromWorkspaceId,
        }),
      ).caller,
    closeMirror: async (mirror) => void (await call(PEERS_BRIDGE_CLOSE_MIRROR_METHOD, { mirror: wire(mirror) })),
    claim: async (as, o) => {
      const batch = PeersBridgeClaimResultSchema.parse(
        await call(PEERS_BRIDGE_CLAIM_METHOD, { as: wire(as), maxMessages: o.maxMessages, maxBytes: o.maxBytes }),
      );
      return batch as Awaited<ReturnType<PeerBridgeEnd["claim"]>>;
    },
    confirm: async (as, claimId) => void (await call(PEERS_BRIDGE_CONFIRM_METHOD, { as: wire(as), claimId })),
    release: async (as, claimId, mayHaveReached) =>
      void (await call(PEERS_BRIDGE_RELEASE_METHOD, { as: wire(as), claimId, mayHaveReached })),
    send: async (as, input) =>
      PeersBridgeSendResultSchema.parse(
        await call(PEERS_BRIDGE_SEND_METHOD, {
          as: wire(as),
          input: {
            to: [...input.to],
            body: input.body,
            ...(input.kind ? { kind: input.kind } : {}),
            ...(input.priority ? { priority: input.priority } : {}),
            ...(input.intent ? { intent: input.intent } : {}),
            ...(input.inReplyTo ? { inReplyTo: input.inReplyTo } : {}),
            ...(input.threadId ? { threadId: input.threadId } : {}),
            idempotencyKey: input.idempotencyKey,
          },
        }),
      ),
    counterparts: async () =>
      PeersBridgeCounterpartsResultSchema.parse(await call(PEERS_BRIDGE_COUNTERPARTS_METHOD, {})).pairs,
  };
}
