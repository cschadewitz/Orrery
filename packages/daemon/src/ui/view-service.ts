/**
 * The daemon's view service (#1967, protocol 2.141; incubating flag `agent-ui`, ADR 0016): who an
 * agent-designed view belongs to, which revision its owner sees, and who may change what.
 *
 * It is the one writer of the view journal (`<store>/ui-views/`, #1966). What it holds, whatever
 * calls it:
 *
 * - **Ownership comes from the credential.** Every call names the actor the guard bound to it
 *   (`MethodContext.mutationActor`); no params name an owner. A view that is another principal's
 *   answers exactly as one that does not exist, on every method, with the same error.
 * - **A spec is validated before it is written and again when it is read.** `validateUiSpec` is
 *   the only thing that decides what a spec is; core carries it as opaque sealed JSON.
 * - **A save never changes what the person sees.** It appends a revision; only the person's own
 *   `activate` moves the current revision, and only their own call keeps, pins, renames or
 *   deletes.
 * - **Who wrote what comes from the verified call** (`UiCaller`, caller.ts; ADR 0016,
 *   "Authority"). A save is recorded as the person's only when the call carries owner authority
 *   (the credential holds `ui.manage`, on the person's own client) and as an agent's otherwise,
 *   with the credential it came through. No params say either. The guard refuses a proposer
 *   every method but the reads and `save`; this service refuses again, so a lifecycle change is
 *   never written for a caller without owner authority.
 * - **A view's thread comes from the verified call too** (#1973, protocol 2.144). An agent's
 *   revision carries the route the daemon verified, and the coordinator thread only when the
 *   daemon's own gateway made the call for that thread's session. `threadId` on a summary and
 *   the `ui.views.list` filter read that and nothing a request said.
 * - **Bounded.** 100 views and 20 drafts an owner, 50 revisions a view (the journal drops the
 *   oldest that is neither current nor latest), and a draft nobody kept is removed 14 days after
 *   it last changed.
 * - **A comment is the person's own** (#1972, protocol 2.143). It is anchored to a revision the
 *   view holds and optionally to a node of that revision's spec, and only its owner resolves it:
 *   writing and resolving one need owner authority, as a lifecycle change does. A proposer reads
 *   the comments, and a revision it saves may say which open ones it addresses; that marks them
 *   and resolves nothing.
 *
 * Constructed only while the flag is on, and constructing it touches nothing on disk: the
 * journal's directory appears with the first save.
 */
import {
  newId,
  openUiViewFeedback,
  OrreryError,
  sealUiSpec,
  UI_VIEW_LIMITS,
  uiViewRefusal,
  uiViewRevision,
  type Logger,
  type MutationActor,
  type UiView,
  type UiViewAuthor,
  type UiViewEvent,
  type UiViewEventInput,
  type UiViewRevision,
  type UiViewState,
} from "@orrery/core";
import {
  UI_VIEW_QUOTAS,
  validateUiSpec,
  type UiFeedbackAddParams,
  type UiFeedbackListParams,
  type UiFeedbackListResult,
  type UiFeedbackRefusalReason,
  type UiFeedbackResolveParams,
  type UiFeedbackResult,
  type UiSpecIssue,
  type UiViewRefusalReason,
  type UiViewResult,
  type UiViewRevisionInfo,
  type UiViewSpec,
  type UiViewSummary,
  type UiViewsActivateParams,
  type UiViewsDeleteParams,
  type UiViewsDeleteResult,
  type UiViewsGetParams,
  type UiViewsGetResult,
  type UiViewsListParams,
  type UiViewsListResult,
  type UiViewsPinParams,
  type UiViewsRenameParams,
  type UiViewsSaveParams,
  type UiViewsSaveResult,
} from "@orrery/protocol";
import { UI_VIEW_PURGE_REMAINS, type UiViewJournal, type UiViewPurgeResult } from "@orrery/store";
import { authForbidden } from "../auth/errors.js";
import type { UiChangeSource } from "../subscriptions.js";
import type { UiCaller } from "./caller.js";
import { uiFeedbackItem, uiSpecNodeIds } from "./feedback.js";

const DAY_MS = 24 * 60 * 60 * 1000;
/** How often a running daemon looks for drafts that expired. */
const SWEEP_MS = 60 * 60 * 1000;
/** How long a daemon that does not write trusts what it read: another process may be the writer. */
const READ_ONLY_FRESH_MS = 2000;

export interface UiViewServiceOptions {
  journal: UiViewJournal;
  /**
   * A daemon that must not write (`--read-only`): it answers the reads from the journal as it
   * stands, re-read every couple of seconds, and never removes an expired draft.
   */
  readOnly?: boolean | undefined;
  now?: (() => Date) | undefined;
  logger?: Pick<Logger, "warn"> | undefined;
  /** Narrower bounds, for a test that cannot write a hundred views. */
  quotas?: Partial<UiViewOwnerQuotas> | undefined;
}

/** The bounds this service holds an owner to; the defaults are `UI_VIEW_QUOTAS`. */
export interface UiViewOwnerQuotas {
  views: number;
  drafts: number;
  draftDays: number;
}

/** One change to one view, told to this process's listeners. The owner stays in the daemon. */
export interface UiViewChange {
  viewId: string;
  owner: string;
  /** The view journal's last sequence number after the change. */
  seq: number;
  at: string;
}

const invalid = (
  reason: UiViewRefusalReason | UiFeedbackRefusalReason,
  message: string,
  details: Record<string, unknown> = {},
): OrreryError => new OrreryError("UI_VIEW_INVALID", message, { reason, ...details });

/**
 * The one answer for a view this caller has none of: another principal's, a deleted one, an id
 * nobody used. The message and details are built from the id the caller sent and nothing else.
 */
const missing = (viewId: string): OrreryError => invalid("missing", `no view ${viewId}`, { viewId });

/** No bound actor is no call: the guard always binds one, so this is an embedder's mistake. */
function required(actor: MutationActor | undefined): MutationActor {
  if (!actor) throw new OrreryError("NOT_SUPPORTED", "views need an authenticated caller");
  return actor;
}

/** The same for a write, which needs to know what the caller may do as well as who it is. */
function requiredCaller(caller: UiCaller | undefined): UiCaller {
  required(caller?.actor);
  return caller!;
}

const credentialOf = ({ actor }: UiCaller) => (actor.credentialId ? { credentialId: actor.credentialId } : {});

/**
 * The author of a save, from the verified caller: the person with owner authority, an agent
 * without it. The credential the call came through is recorded either way, and for an agent the
 * route the daemon verified (#1973), with the thread only when its own gateway bound one.
 */
function authorOf(caller: UiCaller): Extract<UiViewAuthor, { kind: "person" | "agent" }> {
  const principal = caller.actor.principalId;
  return caller.authority === "owner"
    ? { kind: "person", principal, ...credentialOf(caller) }
    : { kind: "agent", principal, ...credentialOf(caller), ...(caller.via ? { via: { ...caller.via } } : {}) };
}

/**
 * The person behind one of their own decisions (activate, pin, unpin, rename, delete). The guard
 * has required `ui.manage`; this refuses again, so no such event is written for a proposer.
 */
function personOf(caller: UiCaller | undefined): Extract<UiViewAuthor, { kind: "person" }> {
  const who = requiredCaller(caller);
  if (who.authority !== "owner") throw authForbidden();
  return { kind: "person", principal: who.actor.principalId, ...credentialOf(who) };
}

type Live = UiViewState & { view: UiView };
const live = (state: UiViewState | undefined): state is Live => state?.view !== undefined;

export class UiViewService {
  private readonly journal: UiViewJournal;
  private readonly readOnly: boolean;
  private readonly now: () => Date;
  private readonly logger: Pick<Logger, "warn"> | undefined;
  private readonly quotas: UiViewOwnerQuotas;

  /** Every view that exists, by id. Written through on each append; this process is the writer. */
  private states = new Map<string, Live>();
  private loading: Promise<void> | undefined;
  private loadedAt = 0;
  /** Writes run one at a time, so a quota is checked against the views the write will follow. */
  private tail: Promise<unknown> = Promise.resolve();
  private readonly listeners = new Set<(change: UiViewChange) => void>();
  private timer: NodeJS.Timeout | undefined;
  private closed = false;

  constructor(options: UiViewServiceOptions) {
    this.journal = options.journal;
    this.readOnly = options.readOnly ?? false;
    this.now = options.now ?? (() => new Date());
    this.logger = options.logger;
    this.quotas = {
      views: options.quotas?.views ?? UI_VIEW_QUOTAS.views,
      drafts: options.quotas?.drafts ?? UI_VIEW_QUOTAS.drafts,
      draftDays: options.quotas?.draftDays ?? UI_VIEW_QUOTAS.draftDays,
    };
  }

  /** Whether this service answers the writes. */
  get writable(): boolean {
    return !this.readOnly;
  }

  /**
   * Remove the drafts that expired while the daemon was down, then look again on a timer, which
   * never keeps the process alive. Reading a store that holds no views leaves it as it was.
   */
  start(): void {
    if (this.readOnly || this.timer || this.closed) return;
    const sweep = () => void this.sweep().catch((error: unknown) => this.warn("sweep", "drafts", error));
    sweep();
    this.timer = setInterval(sweep, SWEEP_MS);
    this.timer.unref();
  }

  /** Stop the timer and wait for the write in flight. */
  async close(): Promise<void> {
    this.closed = true;
    if (this.timer) clearInterval(this.timer);
    this.timer = undefined;
    await this.tail.catch(() => undefined);
  }

  // Reads.

  async list(params: UiViewsListParams, actor: MutationActor | undefined): Promise<UiViewsListResult> {
    const owner = required(actor).principalId;
    await this.fresh();
    const views = [...this.states.values()]
      .filter((state) => state.view.owner === owner)
      .filter((state) => params.status === undefined || state.view.status === params.status)
      .filter((state) => params.pinned === undefined || state.view.pinned === params.pinned)
      .filter((state) => params.threadId === undefined || threadOf(state.view) === params.threadId)
      .map((state) => this.summary(state))
      .sort((a, b) => (a.updatedAt < b.updatedAt ? 1 : a.updatedAt > b.updatedAt ? -1 : a.id < b.id ? -1 : 1));
    return {
      views,
      quotas: {
        views: this.quotas.views,
        drafts: this.quotas.drafts,
        revisions: UI_VIEW_QUOTAS.revisions,
        draftDays: this.quotas.draftDays,
      },
      asOf: this.now().toISOString(),
    };
  }

  async get(params: UiViewsGetParams, actor: MutationActor | undefined): Promise<UiViewsGetResult> {
    const owner = required(actor).principalId;
    await this.fresh();
    const state = this.owned(owner, params.viewId);
    const number = params.revision ?? state.view.currentRevision;
    const revision = uiViewRevision(state.view, number);
    if (!revision)
      throw invalid("revision-missing", `view ${params.viewId} holds no revision ${number}`, {
        viewId: params.viewId,
        revision: number,
      });
    // The journal checked this text when it was appended: canonical JSON of an object.
    const spec = JSON.parse(revision.spec) as Record<string, unknown>;
    // Validated again on the way out: a spec saved under another build's catalog is said to be one.
    const check = validateUiSpec(spec);
    return {
      view: this.summary(state),
      revision: { ...info(revision), spec, ...(check.ok ? {} : { issues: check.issues }) },
      history: state.view.revisions.map(info),
      asOf: this.now().toISOString(),
    };
  }

  /**
   * One revision's spec, validated, for something that is about to act on it as the caller (the
   * data query, #1968). The same ownership rule as `get`: a view that is not the caller's is
   * `missing`. A stored spec this daemon's validator no longer accepts is refused with reason
   * `spec` and its issues, so nothing downstream ever runs on a spec that did not validate here.
   */
  async validated(
    params: { viewId: string; revision: number },
    actor: MutationActor | undefined,
  ): Promise<{ viewId: string; revision: number; digest: string; spec: UiViewSpec }> {
    const owner = required(actor).principalId;
    await this.fresh();
    const state = this.owned(owner, params.viewId);
    const revision = uiViewRevision(state.view, params.revision);
    if (!revision)
      throw invalid("revision-missing", `view ${params.viewId} holds no revision ${params.revision}`, {
        viewId: params.viewId,
        revision: params.revision,
      });
    const check = validateUiSpec(JSON.parse(revision.spec));
    if (!check.ok) throw refusedSpec(check.issues);
    return { viewId: params.viewId, revision: revision.number, digest: revision.digest, spec: check.spec };
  }

  /**
   * The comments on one of the caller's own views (#1972), oldest first: every one the view
   * holds, or only the open or only the resolved ones.
   */
  async feedbackList(params: UiFeedbackListParams, actor: MutationActor | undefined): Promise<UiFeedbackListResult> {
    const owner = required(actor).principalId;
    await this.fresh();
    const state = this.owned(owner, params.viewId);
    const feedback = state.view.feedback
      .filter((item) => params.open === undefined || (item.resolvedAt === undefined) === params.open)
      .map(uiFeedbackItem);
    return { view: this.summary(state), feedback, asOf: this.now().toISOString() };
  }

  // Writes. Each is the caller's own, over a view the caller owns.

  /**
   * `options.guard`, when given, is asked under the view journal's write lock with nothing written
   * yet (a covered coordinator revision's last check, #1974): it throws to refuse, and the view is
   * left as it was.
   */
  async save(
    params: UiViewsSaveParams,
    caller: UiCaller | undefined,
    options: { readonly guard?: () => void } = {},
  ): Promise<UiViewsSaveResult> {
    const who = requiredCaller(caller);
    const owner = who.actor.principalId;
    // Before anything is read or queued: a spec that does not validate changes nothing.
    const check = validateUiSpec(params.spec);
    if (!check.ok) throw refusedSpec(check.issues);
    const { spec, digest } = sealUiSpec(check.spec);
    // From the call the guard verified and nothing the request said: the person's own save only
    // with owner authority, an agent's for every other caller. Neither moves the current revision.
    const author = authorOf(who);
    const note = params.note === undefined ? {} : { note: params.note };
    // The open comments this revision says it addresses (#1972). The journal checks each is one.
    const addresses = params.addresses === undefined ? {} : { addresses: [...params.addresses] };

    return this.write(async () => {
      let viewId: string;
      let input: UiViewEventInput;
      if (params.viewId === undefined) {
        this.admit(owner);
        viewId = newId("view", this.now().getTime());
        input = {
          type: "view.created",
          author,
          payload: { viewId, owner, title: check.spec.title, spec, digest, ...note },
        };
      } else {
        viewId = params.viewId;
        const { view } = this.owned(owner, viewId);
        const expected = params.expectedRevision!;
        if (expected !== view.latestRevision) throw stale(view, expected);
        if (uiViewRevision(view, view.latestRevision)?.digest === digest)
          throw invalid("unchanged", `revision ${view.latestRevision} of view ${viewId} is already this spec`, {
            viewId,
            latestRevision: view.latestRevision,
            currentRevision: view.currentRevision,
          });
        input = {
          type: "view.revised",
          author,
          payload: { number: expected + 1, spec, digest, ...note, ...addresses },
        };
      }
      const state = await this.append(viewId, input, options.guard);
      // Past the quota the journal still carries what the view dropped: empty those events.
      if (input.type === "view.revised" && state.view.revisions.length >= UI_VIEW_QUOTAS.revisions)
        await this.journal.compact(viewId).catch((error: unknown) => this.warn("compact", viewId, error));
      return {
        view: this.summary(state),
        revision: state.view.latestRevision,
        created: input.type === "view.created",
        warnings: check.warnings,
        asOf: this.now().toISOString(),
      };
    });
  }

  activate(params: UiViewsActivateParams, caller: UiCaller | undefined): Promise<UiViewResult> {
    return this.change(caller, params.viewId, { type: "view.activated", payload: { revision: params.revision } });
  }

  pin(params: UiViewsPinParams, caller: UiCaller | undefined): Promise<UiViewResult> {
    return this.change(caller, params.viewId, { type: "view.pinned", payload: {} });
  }

  unpin(params: UiViewsPinParams, caller: UiCaller | undefined): Promise<UiViewResult> {
    return this.change(caller, params.viewId, { type: "view.unpinned", payload: {} });
  }

  rename(params: UiViewsRenameParams, caller: UiCaller | undefined): Promise<UiViewResult> {
    return this.change(caller, params.viewId, { type: "view.renamed", payload: { title: params.title } });
  }

  /**
   * The person's comment on a revision the view holds, or on one node of it (#1972). Written
   * only for a caller with owner authority, and refused before the view is looked for: a
   * proposer reads the comments and writes none, so a comment is the person's because of the
   * call it came through, not because the record says so. The comment's id is the id of the
   * journal event that recorded it.
   */
  async feedbackAdd(params: UiFeedbackAddParams, caller: UiCaller | undefined): Promise<UiFeedbackResult> {
    const person = personOf(caller);
    const owner = person.principal;
    const { viewId, nodeId } = params;
    return this.write(async () => {
      const { view } = this.owned(owner, viewId);
      const revision = uiViewRevision(view, params.revision);
      if (!revision)
        throw invalid("revision-missing", `view ${viewId} holds no revision ${params.revision}`, {
          viewId,
          revision: params.revision,
        });
      // An anchor is a node of the revision it was written on; an id that names none is refused.
      if (nodeId !== undefined && !uiSpecNodeIds(revision.spec).has(nodeId))
        throw invalid("node-missing", `revision ${revision.number} of view ${viewId} has no component ${nodeId}`, {
          viewId,
          revision: revision.number,
          nodeId,
        });
      // The journal drops the oldest resolved comment to make room, and refuses when none is.
      if (view.feedback.length >= UI_VIEW_LIMITS.feedback && openUiViewFeedback(view).length === view.feedback.length)
        throw invalid(
          "quota",
          `view ${viewId} already holds ${UI_VIEW_LIMITS.feedback} open comments; resolve one first`,
          { viewId, quota: "feedback", limit: UI_VIEW_LIMITS.feedback },
        );
      const { state, event } = await this.appendEvent(viewId, {
        type: "view.feedback.added",
        author: person,
        payload: { revision: revision.number, ...(nodeId === undefined ? {} : { nodeId }), text: params.text },
      });
      return this.feedbackResult(state, event.id);
    });
  }

  /**
   * The person says a comment is dealt with (#1972). Only they do: no revision resolves one, and
   * a caller without owner authority is refused before the view is looked for.
   */
  async feedbackResolve(params: UiFeedbackResolveParams, caller: UiCaller | undefined): Promise<UiFeedbackResult> {
    const person = personOf(caller);
    const owner = person.principal;
    return this.write(async () => {
      this.owned(owner, params.viewId);
      const { state } = await this.appendEvent(params.viewId, {
        type: "view.feedback.resolved",
        author: person,
        payload: { feedbackId: params.feedbackId },
      });
      return this.feedbackResult(state, params.feedbackId);
    });
  }

  async delete(params: UiViewsDeleteParams, caller: UiCaller | undefined): Promise<UiViewsDeleteResult> {
    // Before the view is looked for: a proposer learns nothing about a view by asking to delete it.
    const person = personOf(caller);
    const owner = person.principal;
    return this.write(async () => {
      this.owned(owner, params.viewId);
      const purged = await this.remove(params.viewId, person, undefined);
      return {
        viewId: params.viewId,
        purged: purged.rewritten,
        remains: [...purged.remains],
        asOf: this.now().toISOString(),
      };
    });
  }

  // Changes, for `ui.changed`.

  /** Every change this process writes, with its owner. Stays inside the daemon. */
  onChange(listener: (change: UiViewChange) => void): () => void {
    this.listeners.add(listener);
    return () => void this.listeners.delete(listener);
  }

  /**
   * The change seam for one subscriber: only changes to views `viewer` (read as each change
   * lands) owns. A change to another principal's view is not told to them at all.
   */
  changesFor(viewer: () => string | undefined): UiChangeSource {
    return {
      onChange: (listener) =>
        this.onChange(({ owner, ...change }) => {
          if (viewer() === owner) listener(change);
        }),
    };
  }

  /**
   * Remove every draft nobody kept within the time a draft is given. Returns how many it removed.
   * A read-only daemon removes nothing.
   */
  sweep(): Promise<number> {
    if (this.readOnly) return Promise.resolve(0);
    return this.write(async () => {
      const cutoff = this.now().getTime();
      let removed = 0;
      for (const state of [...this.states.values()]) {
        if (state.view.status !== "draft" || this.expiry(state.view) > cutoff) continue;
        try {
          await this.remove(state.view.id, { kind: "system" }, "expired");
          removed++;
        } catch (error) {
          this.warn("expire", state.view.id, error);
        }
      }
      return removed;
    });
  }

  // Internals.

  private change(
    caller: UiCaller | undefined,
    viewId: string,
    event: Omit<
      Extract<UiViewEventInput, { type: `view.${"activated" | "pinned" | "unpinned" | "renamed"}` }>,
      "author"
    >,
  ): Promise<UiViewResult> {
    return this.write(async () => {
      // Before the view is looked for: a proposer learns nothing about a view by asking to change it.
      const person = personOf(caller);
      this.owned(person.principal, viewId);
      const input = { ...event, author: person } as UiViewEventInput;
      const state = await this.append(viewId, input);
      return { view: this.summary(state), asOf: this.now().toISOString() };
    });
  }

  /** The view `owner` holds under `viewId`, or the one refusal for every other case. */
  private owned(owner: string, viewId: string): Live {
    const state = this.states.get(viewId);
    if (!state || state.view.owner !== owner) throw missing(viewId);
    return state;
  }

  /** Refuse a new view past the owner's quotas. A new view is a draft. */
  private admit(owner: string): void {
    let views = 0;
    let drafts = 0;
    for (const { view } of this.states.values()) {
      if (view.owner !== owner) continue;
      views++;
      if (view.status === "draft") drafts++;
    }
    if (views >= this.quotas.views)
      throw invalid("quota", `you already have ${views} views, the most a person keeps; delete one first`, {
        quota: "views",
        limit: this.quotas.views,
      });
    if (drafts >= this.quotas.drafts)
      throw invalid("quota", `you already have ${drafts} drafts; keep or delete one first`, {
        quota: "drafts",
        limit: this.quotas.drafts,
      });
  }

  /** The comment `feedbackId` as `state` holds it, with its view: what add and resolve answer. */
  private feedbackResult(state: Live, feedbackId: string): UiFeedbackResult {
    const item = state.view.feedback.find((candidate) => candidate.id === feedbackId);
    if (!item)
      throw new OrreryError("INTERNAL", `view journal ${state.view.id} did not replay comment ${feedbackId}`, {
        viewId: state.view.id,
      });
    return { feedback: uiFeedbackItem(item), view: this.summary(state), asOf: this.now().toISOString() };
  }

  /** Append one event, fold it into what this service holds, and tell the listeners. */
  private async append(viewId: string, input: UiViewEventInput, guard?: () => void): Promise<Live> {
    return (await this.appendEvent(viewId, input, guard)).state;
  }

  /** `append`, answering the event as well: a comment's id is its event's. */
  private async appendEvent(
    viewId: string,
    input: UiViewEventInput,
    guard?: () => void,
  ): Promise<{ state: Live; event: UiViewEvent }> {
    let event: UiViewEvent;
    try {
      event = await this.journal.append(viewId, input, guard ? { guard } : {});
    } catch (error) {
      throw refusal(error, viewId);
    }
    // Re-read, not folded here: the journal is the truth, and a quota may have dropped revisions.
    const state = await this.journal.state(viewId);
    if (!live(state)) throw new OrreryError("INTERNAL", `view journal ${viewId} did not replay to a view`, { viewId });
    this.states.set(viewId, state);
    this.tell({ viewId, owner: state.view.owner, seq: event.seq, at: event.at });
    return { state, event };
  }

  /** Delete a view and empty its journal of everything that held text. */
  private async remove(
    viewId: string,
    author: UiViewAuthor,
    reason: "expired" | undefined,
  ): Promise<UiViewPurgeResult> {
    const owner = this.states.get(viewId)?.view.owner;
    let event: UiViewEvent;
    try {
      event = await this.journal.append(viewId, {
        type: "view.deleted",
        author,
        payload: reason ? { reason } : {},
      });
    } catch (error) {
      throw refusal(error, viewId);
    }
    this.states.delete(viewId);
    if (owner !== undefined) this.tell({ viewId, owner, seq: event.seq, at: event.at });
    try {
      return await this.journal.purge(viewId);
    } catch (error) {
      // The view is gone either way; the next start empties what this could not.
      this.warn("purge", viewId, error);
      return { rewritten: 0, remains: UI_VIEW_PURGE_REMAINS };
    }
  }

  private tell(change: UiViewChange): void {
    for (const listener of [...this.listeners]) {
      try {
        listener(change);
      } catch {
        // A listener's failure is its own: the write stands.
      }
    }
  }

  private write<T>(run: () => Promise<T>): Promise<T> {
    if (this.readOnly)
      return Promise.reject(new OrreryError("NOT_SUPPORTED", "this daemon is read-only and keeps no views"));
    const result = this.tail.then(async () => {
      await this.fresh();
      return run();
    });
    this.tail = result.catch(() => undefined);
    return result;
  }

  /** Load the journals once; a daemon that does not write reads them again when they may have moved. */
  private fresh(): Promise<void> {
    if (this.readOnly && this.loading && this.now().getTime() - this.loadedAt > READ_ONLY_FRESH_MS)
      this.loading = undefined;
    this.loading ??= this.load().catch((error: unknown) => {
      this.loading = undefined;
      throw error;
    });
    return this.loading;
  }

  private async load(): Promise<void> {
    const states = new Map<string, Live>();
    for (const viewId of await this.journal.list()) {
      let state: UiViewState;
      try {
        state = await this.journal.state(viewId);
      } catch (error) {
        // One journal that does not replay is one view nobody can open, not a daemon without views.
        this.warn("read", viewId, error);
        continue;
      }
      if (live(state)) {
        // A view whose current revision a rewrite emptied was changed by hand: not readable.
        if (state.hollow.includes(state.view.currentRevision)) this.warn("read", viewId, "current revision is empty");
        else states.set(viewId, state);
      } else if (state.deleted && !this.readOnly) {
        // A delete that stopped before its purge: finish it. Already purged rewrites nothing.
        await this.journal.purge(viewId).catch((error: unknown) => this.warn("purge", viewId, error));
      }
    }
    this.states = states;
    this.loadedAt = this.now().getTime();
  }

  /** When a draft is removed: the given days after it last changed. */
  private expiry(view: UiView): number {
    return Date.parse(view.updatedAt) + this.quotas.draftDays * DAY_MS;
  }

  private summary(state: Live): UiViewSummary {
    const { view } = state;
    const latest = uiViewRevision(view, view.latestRevision);
    return {
      id: view.id,
      title: view.title,
      status: view.status,
      pinned: view.pinned,
      currentRevision: view.currentRevision,
      latestRevision: view.latestRevision,
      latest: latest ? { author: latest.author, at: latest.at } : { author: { kind: "system" }, at: view.updatedAt },
      seq: state.nextSeq - 1,
      createdAt: view.createdAt,
      updatedAt: view.updatedAt,
      ...(view.status === "draft" ? { expiresAt: new Date(this.expiry(view)).toISOString() } : {}),
      openFeedback: openUiViewFeedback(view).length,
      ...(threadOf(view) === undefined ? {} : { threadId: threadOf(view)! }),
    };
  }

  private warn(what: string, viewId: string, error: unknown): void {
    this.logger?.warn(`view journal: could not ${what} ${viewId}`, {
      viewId,
      error: error instanceof Error ? error.message : String(error),
    });
  }
}

/**
 * The coordinator thread a view belongs to (#1973): the thread of the newest revision it holds
 * that the daemon's own gateway saved for a thread's session. Read only from what this service
 * recorded of a verified call (`authorOf`): a revision by any other route binds no thread, and
 * no request names one. A view no thread proposed has none.
 *
 * It says where a proposal came from and selects in a list. It is not a record that anyone
 * approved anything, and nothing here reads it as one.
 */
function threadOf(view: UiView): string | undefined {
  for (let index = view.revisions.length - 1; index >= 0; index--) {
    const { author } = view.revisions[index]!;
    if (author.kind === "agent" && author.via?.route === "coordinator" && author.via.threadId !== undefined)
      return author.via.threadId;
  }
  return undefined;
}

function info(revision: UiViewRevision): UiViewRevisionInfo {
  return {
    number: revision.number,
    digest: revision.digest,
    author: revision.author,
    at: revision.at,
    ...(revision.note === undefined ? {} : { note: revision.note }),
    ...(revision.addresses.length ? { addresses: [...revision.addresses] } : {}),
  };
}

function refusedSpec(issues: readonly UiSpecIssue[]): OrreryError {
  const first = issues[0];
  const count = issues.length === 1 ? "1 issue" : `${issues.length} issues`;
  return invalid("spec", `the spec does not validate (${count})${first ? `: ${first.message}` : ""}`, {
    issues: [...issues],
  });
}

function stale(view: UiView, expected: number): OrreryError {
  return invalid(
    "revision-stale",
    `view ${view.id} is at revision ${view.latestRevision}, not ${expected}; read it again before saving`,
    { viewId: view.id, latestRevision: view.latestRevision, currentRevision: view.currentRevision },
  );
}

/** The journal's reasons a caller can act on, in the service's words; the rest stay the journal's. */
const PASSED: ReadonlySet<string> = new Set<UiViewRefusalReason>([
  "spec",
  "quota",
  "revision-stale",
  "revision-missing",
  "unchanged",
  "feedback-missing",
]);

/**
 * A journal refusal as this service answers it. A view that was deleted under the call is the
 * same `missing` as any other view the caller has none of; a reason only the journal's own
 * bookkeeping can give (a sequence, a rewrite) is not the caller's to fix and stays as thrown.
 */
function refusal(error: unknown, viewId: string): unknown {
  const reason = uiViewRefusal(error);
  if (reason === undefined || !(error instanceof OrreryError)) return error;
  if (reason === "deleted" || reason === "missing") return missing(viewId);
  if (!PASSED.has(reason)) return error;
  const { latestRevision, currentRevision, revision, limit, feedbackId } = error.details ?? {};
  const kept = Object.fromEntries(
    Object.entries({ latestRevision, currentRevision, revision, limit, feedbackId }).filter(
      ([, value]) => value !== undefined,
    ),
  );
  // The journal's message leads with its own sequence number and event type: drop that prefix.
  const message = error.message.replace(/^view journal #\d+ \([\w.]+\): /, "");
  return invalid(reason as UiViewRefusalReason, message, { viewId, ...kept });
}
