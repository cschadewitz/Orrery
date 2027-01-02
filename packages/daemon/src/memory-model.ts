/**
 * Project memory's daemon methods (#1397, protocol 2.15; experimental flag `project-memory`, ADR 0012).
 *
 * A thin layer over the engine's one memory writer (`MemoryService`): every call names the
 * verified actor the guard bound to it (`MethodContext.mutationActor`), and the service decides
 * from that actor's exact credential who it is (memory-people.ts). Nothing here takes an owner,
 * a person or a principal from the params. A place is named by kind; this layer fills in the
 * workspace identity and the repository the workspace's configuration names, never a caller's
 * string. Constructed only when the service is, so with the flag off the methods are not in the
 * table at all and answer as unknown methods do.
 */
import {
  OrreryError,
  type MemoryEntry,
  type MemoryPlace,
  type MemoryPromotionSettings,
  type MutationActor,
} from "@orrery/core";
import type { MemoryService, MemoryWrite } from "@orrery/engine";
import type { MemoryChangeSource } from "./subscriptions.js";
import { MEMORY_HISTORY_MAX } from "@orrery/protocol";
import type {
  MemoryAcceptParams,
  MemoryAddParams,
  MemoryDeclinePinParams,
  MemoryDeclinePinResult,
  MemoryDigestParams,
  MemoryDigestResult,
  MemoryEntryResult,
  MemoryForgetParams,
  MemoryForgetResult,
  MemoryGetParams,
  MemoryHistoryParams,
  MemoryHistoryResult,
  MemoryLevelParams,
  MemoryListParams,
  MemoryListResult,
  MemoryPlaceKindParam,
  MemoryRejectParams,
  MemorySupersedeParams,
  MemoryUndoParams,
} from "@orrery/protocol";

export interface MemoryModelOptions {
  service: MemoryService;
  /** The workspace identity: every `project` place here. */
  workspace: string;
  /** The repository identity the workspace's configuration names now, if any. */
  repo: () => string | undefined;
  /**
   * Values a write is redacted with before it is stored: the active configuration's secrets.
   * A person's own words carry no run, so these are the only secrets the daemon knows of.
   */
  secrets?: () => readonly unknown[];
  /**
   * The promotion rules the live configuration sets (`memory.promotion`), for the pin suggestions
   * a digest lists (#1404 part 2). Absent: a digest lists none.
   */
  promotion?: () => MemoryPromotionSettings;
  now?: () => string;
}

export interface MemoryModel {
  list(params: MemoryListParams, actor: MutationActor | undefined): Promise<MemoryListResult>;
  get(params: MemoryGetParams, actor: MutationActor | undefined): Promise<MemoryEntryResult>;
  /** The moves one entry has made (#1407, protocol 2.190). */
  history(params: MemoryHistoryParams, actor: MutationActor | undefined): Promise<MemoryHistoryResult>;
  add(params: MemoryAddParams, actor: MutationActor | undefined): Promise<MemoryEntryResult>;
  supersede(params: MemorySupersedeParams, actor: MutationActor | undefined): Promise<MemoryEntryResult>;
  pin(params: MemoryLevelParams, actor: MutationActor | undefined): Promise<MemoryEntryResult>;
  unpin(params: MemoryLevelParams, actor: MutationActor | undefined): Promise<MemoryEntryResult>;
  forget(params: MemoryForgetParams, actor: MutationActor | undefined): Promise<MemoryForgetResult>;
  /** What admission made active in a period, and what waits for a person (#1403). */
  digest(params: MemoryDigestParams, actor: MutationActor | undefined): Promise<MemoryDigestResult>;
  accept(params: MemoryAcceptParams, actor: MutationActor | undefined): Promise<MemoryEntryResult>;
  reject(params: MemoryRejectParams, actor: MutationActor | undefined): Promise<MemoryForgetResult>;
  undo(params: MemoryUndoParams, actor: MutationActor | undefined): Promise<MemoryForgetResult>;
  /** A person says no to a pin suggestion (#1404 part 2). */
  declinePin(params: MemoryDeclinePinParams, actor: MutationActor | undefined): Promise<MemoryDeclinePinResult>;
  /**
   * The service's change seam for one subscriber, for `memory.changed`: only the changes that
   * can alter what `viewer` (read as each change lands) sees through `memory.list`. A change to
   * another person's own entry is not told to them at all, not even that it happened.
   */
  changesFor(viewer: () => MutationActor | undefined): MemoryChangeSource;
}

/** No bound actor is no call: the guard always binds one, so this is an embedder's mistake. */
function required(actor: MutationActor | undefined): MutationActor {
  if (!actor) throw new OrreryError("NOT_SUPPORTED", "project memory needs an authenticated caller");
  return actor;
}

export function memoryModel(options: MemoryModelOptions): MemoryModel {
  const { service } = options;
  const now = options.now ?? (() => new Date().toISOString());
  const secrets = () => ({ secrets: [...(options.secrets?.() ?? [])] });

  const place = (kind: MemoryPlaceKindParam | undefined): MemoryPlace => {
    switch (kind ?? "project") {
      case "everywhere":
        return { kind: "everywhere" };
      case "project":
        return { kind: "project", workspace: options.workspace };
      case "repo": {
        const repo = options.repo();
        if (repo === undefined)
          throw new OrreryError(
            "MEMORY_INVALID",
            "this workspace names no repository: set memory.repo in its configuration to place an entry in it",
            { reason: "no-repo" },
          );
        return { kind: "repo", repo };
      }
    }
  };
  const write = (params: MemoryAddParams): MemoryWrite => ({
    kind: params.kind,
    text: params.text,
    ...(params.why !== undefined ? { why: params.why } : {}),
    ...(params.topic !== undefined ? { topic: params.topic } : {}),
    ...(params.owner !== undefined ? { owner: params.owner } : {}),
    place: place(params.place),
    ...(params.visibility !== undefined ? { visibility: params.visibility } : {}),
  });
  const result = (entry: MemoryEntry): MemoryEntryResult => ({ entry, asOf: now() });

  return {
    async list(params, actor) {
      const entries = await service.list(required(actor));
      const status = params.status ? new Set(params.status) : undefined;
      return { entries: status ? entries.filter((entry) => status.has(entry.status)) : entries, asOf: now() };
    },
    async get(params, actor) {
      return result(await service.get(required(actor), params.id));
    },
    async history(params, actor) {
      const moves = await service.history(required(actor), params.id);
      const kept = moves.slice(-MEMORY_HISTORY_MAX);
      return {
        id: params.id,
        moves: kept.map((move) => ("replaced" in move ? { ...move, replaced: [...move.replaced] } : { ...move })),
        earlier: moves.length - kept.length,
        asOf: now(),
      };
    },
    async add(params, actor) {
      return result(await service.add(required(actor), write(params), secrets()));
    },
    async supersede(params, actor) {
      const { id, ...rest } = params;
      return result(await service.supersede(required(actor), id, write(rest), secrets()));
    },
    async pin(params, actor) {
      const who = required(actor);
      await service.pin(who, params.id, { ...secrets(), ...(params.reason ? { reason: params.reason } : {}) });
      return result(await service.get(who, params.id));
    },
    async unpin(params, actor) {
      const who = required(actor);
      await service.unpin(who, params.id, { ...secrets(), ...(params.reason ? { reason: params.reason } : {}) });
      return result(await service.get(who, params.id));
    },
    async forget(params, actor) {
      const who = required(actor);
      // Read before the forget: afterwards the entry's content, copies included, is gone.
      const before = await service.get(who, params.id).catch(() => undefined);
      const { forgotten, purged } = await service.forget(who, params.id);
      return { forgotten, purged, remains: remainsOf(before), asOf: now() };
    },
    async digest(params, actor) {
      const who = required(actor);
      const digest = await service.digest(who, {
        ...(params.since !== undefined ? { since: params.since } : {}),
        ...(params.until !== undefined ? { until: params.until } : {}),
      });
      const settings = options.promotion?.();
      const offered = settings ? await service.pinSuggestions(who, settings) : undefined;
      const { held, ...read } = digest;
      return {
        ...read,
        admitted: [...digest.admitted],
        waiting: [...digest.waiting],
        // Hooks (#1941): the proposals a gate held, by gate id and fixed codes only; absent when none.
        ...(held ? { held: held.map((hold) => ({ ...hold })) } : {}),
        ...(offered
          ? {
              suggestions: offered.suggestions.map(({ entry, reason, counts }) => ({
                entry,
                reason,
                reads: counts.reads,
                confirmations: counts.confirmations,
              })),
              // The stable sentence only: `offered.cause` can name daemon-local paths.
              ...(offered.unknown !== undefined ? { suggestionsUnknown: offered.unknown } : {}),
            }
          : {}),
        asOf: now(),
      };
    },
    async declinePin(params, actor) {
      await service.declinePin(required(actor), params.id);
      return { declined: true, asOf: now() };
    },
    async accept(params, actor) {
      return result(
        await service.accept(required(actor), params.id, {
          ...secrets(),
          ...(params.text !== undefined ? { text: params.text } : {}),
        }),
      );
    },
    async reject(params, actor) {
      const who = required(actor);
      const before = await service.get(who, params.id).catch(() => undefined);
      const { forgotten, purged } = await service.reject(who, params.id);
      return { forgotten, purged, remains: remainsOf(before), asOf: now() };
    },
    async undo(params, actor) {
      const who = required(actor);
      const before = await service.get(who, params.id).catch(() => undefined);
      const { forgotten, purged } = await service.undo(who, params.id);
      return { forgotten, purged, remains: remainsOf(before), asOf: now() };
    },
    changesFor: (viewer) => ({
      onChange: (listener) =>
        service.onChange((change) => {
          const actor = viewer();
          // Only the time leaves: the owners stay here.
          if (actor && service.sees(actor, change)) listener({ at: change.at });
        }),
    }),
  };
}

/** Where a forgotten entry may still be, which Orrery cannot reach. Plain sentences for a person. */
function remainsOf(entry: MemoryEntry | undefined): string[] {
  const remains = [
    "Agent sessions that were given it in a brief keep their own transcripts; Orrery's run records name only its id.",
  ];
  if (entry?.copies.length)
    remains.push(`Its linked copies are separate entries and are not forgotten: ${entry.copies.join(", ")}.`);
  if (entry?.owner.kind === "user" && entry.place.kind === "everywhere")
    remains.push("Backups of your user-memory home made before now still hold it until they are deleted.");
  else remains.push("Backups or copies of this workspace's store made before now still hold it.");
  return remains;
}
