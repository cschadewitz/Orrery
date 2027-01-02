/**
 * Project memory's calls bound to the connection they were shown under (#1403, #1404, #1407,
 * experimental flag `project-memory`): the dispatch-boundary half of the fence the renderer keeps
 * (`renderer/src/memory/use-memory.ts`, `renderer/src/attention/use-memory-review.ts`).
 *
 * The workspace epoch every bridge call carries says which target the window was on. It does not
 * say which daemon answered there, or under which grant, and the window hears of either by a
 * pushed update, a moment after the main process has moved. A note is private to a person until
 * they say otherwise, so its words may go only to the connection they were written for. The fence
 * is the one Views use (`./bound-calls.ts`, `boundCalls`):
 *
 * - **A read** (`list`, `history`, `digest`) names the connection its screen is drawn for (`expected`). It is
 *   refused before a client is selected unless that is the connection of the moment, and refused
 *   on its reply when the connection moved meanwhile.
 * - **A change** (`add`, `supersede`, `pin`, `unpin`, `forget`, and the answers `accept`, `reject`,
 *   `undo`, `declinePin`) carries the `binding` of the screen it was made on, and is refused before
 *   a client is selected unless that is still the connection of the moment. So a draft written for
 *   one daemon or grant is never sent to another.
 *
 * Both answer with the binding they ran under, which the renderer compares with its own before it
 * draws anything. `handle` in `./index.ts` runs these only after the workspace is ready, so the
 * comparison is made after that wait, in the same turn as the client is taken.
 *
 * **A change answered after the connection moved** has been made, or refused, on the daemon it was
 * written for. Its answer is that connection's note, and its refusal that daemon's words, so either
 * is withheld, and what is said is that the outcome is not known rather than that nothing changed.
 * Only a change refused before it was sent says that.
 */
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
  MemoryHistoryParams,
  MemoryHistoryResult,
  MemoryListParams,
  MemoryListResult,
  MemoryPinParams,
  MemoryRejectParams,
  MemorySupersedeParams,
  MemoryUndoParams,
  MemoryUnpinParams,
} from "@orrery/protocol";
import type { UiAct, UiBound } from "../bridge.js";
import { DaemonClientError, type DaemonClient } from "../client/daemon-client.js";
import { boundCalls } from "./bound-calls.js";
import { UI_BINDING_STALE, type UiConnectionFacts } from "./ui-binding.js";

export type MemoryClient = Pick<
  DaemonClient,
  | "memoryDigest"
  | "memoryAccept"
  | "memoryReject"
  | "memoryUndo"
  | "memoryPin"
  | "memoryDeclinePin"
  | "memoryList"
  | "memoryHistory"
  | "memoryAdd"
  | "memorySupersede"
  | "memoryUnpin"
  | "memoryForget"
>;

export interface MemoryBindingDeps {
  connection: () => UiConnectionFacts;
  /** The client of the moment; called only once the binding has been checked. */
  client: () => MemoryClient;
}

/** What a change says when its answer came back to another connection than it was sent on. */
export const MEMORY_OUTCOME_UNKNOWN =
  "The connection changed before this was answered, so it may or may not have been made. Look at the note again before repeating it.";

export function memoryBindingHandlers(deps: MemoryBindingDeps) {
  const { read, checked, settledOn } = boundCalls<MemoryClient>(deps);

  const unknown = (): DaemonClientError =>
    new DaemonClientError({ code: UI_BINDING_STALE, message: MEMORY_OUTCOME_UNKNOWN });

  /** A change: refused before it is sent, or sent, and then what came back withheld if the connection moved. */
  const change =
    <P extends object, R extends object>(run: (client: MemoryClient, params: P) => Promise<R>) =>
    async (params: UiAct<P>): Promise<UiBound<R>> => {
      const { binding, ...rest } = params ?? ({} as UiAct<P>);
      const client = checked(binding);
      const result = await settledOn(binding, unknown, () => run(client, rest as unknown as P));
      return { ...result, binding };
    };

  return {
    digest: read<MemoryDigestParams, MemoryDigestResult>((client, params) => client.memoryDigest(params)),
    accept: change<MemoryAcceptParams, MemoryEntryResult>((client, params) => client.memoryAccept(params)),
    reject: change<MemoryRejectParams, MemoryForgetResult>((client, params) => client.memoryReject(params)),
    undo: change<MemoryUndoParams, MemoryForgetResult>((client, params) => client.memoryUndo(params)),
    pin: change<MemoryPinParams, MemoryEntryResult>((client, params) => client.memoryPin(params)),
    declinePin: change<MemoryDeclinePinParams, MemoryDeclinePinResult>((client, params) =>
      client.memoryDeclinePin(params),
    ),
    list: read<MemoryListParams, MemoryListResult>((client, params) => client.memoryList(params)),
    history: read<MemoryHistoryParams, MemoryHistoryResult>((client, params) => client.memoryHistory(params)),
    add: change<MemoryAddParams, MemoryEntryResult>((client, params) => client.memoryAdd(params)),
    supersede: change<MemorySupersedeParams, MemoryEntryResult>((client, params) => client.memorySupersede(params)),
    unpin: change<MemoryUnpinParams, MemoryEntryResult>((client, params) => client.memoryUnpin(params)),
    forget: change<MemoryForgetParams, MemoryForgetResult>((client, params) => client.memoryForget(params)),
  };
}
