/**
 * The editor's one connection to its draft (#180): open it, send edits, undo, review,
 * publish, discard - each through `window.orrery.workflowDrafts`, each against the revision the
 * editor last saw.
 *
 * **Edits are sent one at a time, in order.** A drag, a rename and a connect can land within
 * a few hundred milliseconds of each other; each names the revision the previous one
 * produced, so they are queued here rather than racing to the daemon and refusing each other.
 * Every result replaces the draft wholesale - the daemon's view is the truth, including its
 * validation. A dry run (#183) is queued the same way, so it simulates exactly the revision
 * the edits before it produced.
 *
 * **A refusal keeps the draft.** `CONFIG_STALE` means another window moved the draft on: the
 * editor re-reads it and says so, rather than re-sending an edit made against bytes it no
 * longer has. Any other refusal is said in the bar and the draft is left as it was.
 *
 * **Validation is bound to a revision and a context (#182).** The findings arrive inside the
 * view, so an older view - a re-read that answers after an edit's result - never replaces a
 * newer one, and of two re-reads only the last one asked counts. Every view-producing call
 * also carries the *freshness* it was sent under: losing the daemon, a different daemon
 * behind the window, a changed configuration or another workflow moves it on, marks the
 * findings `checking`, and re-reads the draft. Any answer sent before that - an edit's reply
 * included - is dropped, so the last rows stay on screen as stale rather than an old
 * context's answer clearing the mark; only a view sent under the current freshness does.
 * Queued calls wait for that re-read first, so they name the revision it found.
 *
 * **A view belongs to the daemon it was asked of.** The main process can be on another daemon
 * before this window is told, so freshness alone does not say who answered. `ask` takes the
 * daemon and the connection as the call goes out, the main process refuses the call on any other
 * connection, and an answer that arrives with another daemon in front is dropped, its findings
 * left `checking` until the push that follows re-reads. What is accepted keeps its daemon beside
 * it in the state, for a write made from what is on screen. Review, publish, discard and a dry
 * run go the same way: each is about one daemon's draft, and a copied store can hold the same one
 * at the same revision, so none is sent once another daemon is in front.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import type {
  DraftOperation,
  DryRunFixtures,
  ProtocolError,
  WorkflowDraftDryRunResult,
  WorkflowDraftGetResult,
  WorkflowDraftPublishResult,
  WorkflowDraftReview,
  WorkflowDraftView,
} from "@orrery/protocol";
import type { BridgeResult } from "../../../../src/bridge.js";
import { connectionScopeOf } from "../../chrome/use-connection-scope.js";
import { holdUntilAnswered } from "../../typed-text.js";
import { readDaemon, sameDaemon, type Daemon } from "../create-offer.js";

export type DraftPhase =
  | { phase: "loading" }
  | { phase: "unavailable"; reason: string }
  | { phase: "error"; error: string }
  /** The daemon answering for this window now has no draft of the workflow (#182). */
  | { phase: "missing" }
  /** `daemon`: the one that answered with `draft`. */
  | { phase: "ready"; draft: WorkflowDraftView; daemon: Daemon };

export interface WorkflowDraftController {
  state: DraftPhase;
  /** A call is out. */
  busy: boolean;
  /** The last refusal or result, in a sentence. */
  message: string | undefined;
  /** The draft moved on in another window; the editor has re-read it. */
  conflict: string | undefined;
  /**
   * The findings on screen are not yet known to be current: the daemon went away, or the
   * configuration they were checked against changed, and the re-read has not answered.
   */
  checking: boolean;
  /*
   * `readFrom` is the daemon of the draft the press was made on, as rendered. The hook can hold
   * another daemon's draft before the screen shows it, and a press from the old screen is for the
   * old draft: it is sent to that daemon or not at all.
   */
  apply(ops: DraftOperation[], readFrom: Daemon): Promise<boolean>;
  undo(readFrom: Daemon): Promise<void>;
  redo(readFrom: Daemon): Promise<void>;
  review(readFrom: Daemon): Promise<WorkflowDraftReview | undefined>;
  /** `reviewedOn`: the daemon whose review the token is from; it is published there or not at all. */
  publish(reviewToken: string, reviewedOn: Daemon): Promise<WorkflowDraftPublishResult | undefined>;
  discard(readFrom: Daemon): Promise<boolean>;
  /**
   * Simulate the draft at `revision` (#183) - the one on screen when the fixtures were chosen -
   * with these fixtures. Queued behind any edit already sent; if one of those moved the draft
   * past `revision`, nothing is sent and the answer is `moved`, so the choices can be checked
   * against the new revision first. Answers once the simulation has stopped; a refusal is said
   * in the bar like any other.
   *
   * `current` is the caller's binding of the press to its scope - the draft, the daemon target
   * and the grant it was pressed under. It is asked again immediately before the call goes out
   * and when the answer comes back: if the scope moved while the run waited in the queue,
   * nothing is sent; if it moved while the run was out, the answer (or refusal) is dropped.
   */
  dryRun(
    fixtures: DryRunFixtures,
    revision: number,
    readFrom: Daemon,
    current: () => boolean,
  ): Promise<{ kind: "result"; result: WorkflowDraftDryRunResult } | { kind: "moved" } | undefined>;
  reload(): Promise<void>;
  /** Resolves when everything sent so far has been answered. */
  settled(this: void): Promise<unknown>;
  /** Mark the findings as not current and re-read the draft, which validates it again. */
  revalidate(this: void): Promise<void>;
  clearMessage(): void;
}

/** The calls about the draft, and what each answers. */
interface DraftCalls {
  "workflowDrafts.open": { params: { workflowId: string }; result: WorkflowDraftView };
  "workflowDrafts.get": { params: { workflowId: string }; result: WorkflowDraftGetResult };
  "workflowDrafts.apply": {
    params: { workflowId: string; expectedRevision: number; ops: DraftOperation[] };
    result: WorkflowDraftView;
  };
  "workflowDrafts.undo": { params: { workflowId: string; expectedRevision: number }; result: WorkflowDraftView };
  "workflowDrafts.redo": { params: { workflowId: string; expectedRevision: number }; result: WorkflowDraftView };
  "workflowDrafts.review": { params: { workflowId: string; expectedRevision: number }; result: WorkflowDraftReview };
  "workflowDrafts.publish": {
    params: { workflowId: string; expectedRevision: number; reviewToken: string };
    result: WorkflowDraftPublishResult;
  };
  "workflowDrafts.discard": { params: { workflowId: string; expectedRevision: number }; result: unknown };
  "workflowDrafts.dryRun": {
    params: { workflowId: string; expectedRevision: number; fixtures: DryRunFixtures };
    result: WorkflowDraftDryRunResult;
  };
}

/** A call held back here: the daemon in front is not the one its draft was read from. */
const NOT_SENT = {
  ok: false as const,
  error: {
    code: "CONNECTION_STALE" as const,
    message: "The daemon changed or restarted since this draft was read, so nothing was sent.",
  },
};

const describe = (error: ProtocolError): string => error.message || error.code;

/** Open (or resume) the draft of `workflowId` and keep it current. */
export function useWorkflowDraft(workflowId: string): WorkflowDraftController {
  const [state, setState] = useState<DraftPhase>({ phase: "loading" });
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | undefined>(undefined);
  const [conflict, setConflict] = useState<string | undefined>(undefined);
  const [checking, setChecking] = useState(false);
  /** The draft every queued call reads its revision from: the latest, not the one rendered. */
  const latest = useRef<WorkflowDraftView | undefined>(undefined);
  /** Who answered with it, and under which freshness. */
  const heldFrom = useRef<{ daemon: Daemon; under: number } | undefined>(undefined);
  const queue = useRef<Promise<unknown>>(Promise.resolve());
  const live = useRef(true);
  /** Which re-read is the last one asked: an earlier one that answers late is dropped. */
  const reads = useRef(0);
  /** The context every view-producing call is sent under; see the header. */
  const freshness = useRef(0);
  /**
   * The daemon and workflow a call is sent to, which only a disconnect, a different daemon or
   * another workflow moves - not a changed configuration. A publish's own activation changes
   * the configuration, and the `config.changed` it sends can arrive before the publish's
   * answer: that answer is still this window's publish of this draft, so it is judged by this
   * scope rather than by `freshness` (#1373).
   */
  const scope = useRef(0);
  /** The re-read a revalidation started, which queued calls wait for. */
  const settling = useRef<Promise<void>>(Promise.resolve());

  /**
   * Hold `draft` unless it is older than the one already held - the same draft (same
   * creation) at a lower revision, read from the same daemon in the same context. A draft
   * discarded and opened again starts its revisions over, so a different `createdAt` is always
   * newer news; and a copied store has the same creation at a revision of its own, so what
   * another context held says nothing about this one.
   */
  const accept = useCallback((draft: WorkflowDraftView, daemon: Daemon, under: number): boolean => {
    const held = latest.current;
    const from = heldFrom.current;
    if (
      held &&
      from?.under === under &&
      sameDaemon(from.daemon, daemon) &&
      held.workflowId === draft.workflowId &&
      held.createdAt === draft.createdAt &&
      draft.revision < held.revision
    )
      return false;
    latest.current = draft;
    heldFrom.current = { daemon, under };
    if (live.current) setState({ phase: "ready", draft, daemon });
    return true;
  }, []);

  /** Take a view sent under `sentUnder`: dropped when the context has moved on since. */
  const take = useCallback(
    (draft: WorkflowDraftView, daemon: Daemon, sentUnder: number): boolean => {
      if (sentUnder !== freshness.current) return false;
      if (accept(draft, daemon, sentUnder)) setChecking(false);
      return true;
    },
    [accept],
  );

  /** The context changed: nothing sent before now may clear `checking`. */
  const invalidate = useCallback(() => {
    freshness.current += 1;
    setChecking(true);
  }, []);

  /** A call was refused as from another connection, and the re-read that settles it is not out yet. */
  const unsent = useRef(false);
  /** `revalidate`, for `ask`, which it is made of. */
  const again = useRef<() => void>(() => undefined);

  /**
   * Send a call about the draft, on the connection of this moment and no other, and
   * say which daemon it was asked of. `here` is false when another connection is in front by now,
   * or was when the call reached the main process: nothing in the answer is this window's to draw,
   * the findings are `checking`, and the draft is read again once the window is told of the move.
   *
   * `of` is the daemon the draft it is about was read from. A call that waited in the queue is not
   * sent when another one is in front by its turn: a copied store can have the same draft at the
   * same revision. Without a grant the scope named is one main never accepts, so a grant that
   * appears on the way does not make this call good for it.
   */
  const ask = useCallback(
    async <M extends keyof DraftCalls>(
      method: M,
      params: DraftCalls[M]["params"],
      of?: Daemon,
    ): Promise<{ daemon: Daemon; result: BridgeResult<DraftCalls[M]["result"]>; here: boolean }> => {
      const sentUnder = freshness.current;
      const daemon = readDaemon();
      const { authority } = window.orrery.connection.read();
      const bridge = window.orrery.workflowDrafts as unknown as {
        call(
          method: M,
          params: DraftCalls[M]["params"],
          expected?: string,
        ): Promise<BridgeResult<DraftCalls[M]["result"]>>;
      };
      const result =
        of && !sameDaemon(of, daemon)
          ? NOT_SENT
          : await bridge.call(method, params, connectionScopeOf(daemon.epoch, authority, daemon.identity));
      const refused = !result.ok && result.error.code === "CONNECTION_STALE";
      const now = window.orrery.connection.read().authority;
      // No access is an answer about this daemon, and is said; a later grant reads again.
      const denied = refused && result !== NOT_SENT && authority === undefined && now === undefined;
      if (denied) unsent.current = true;
      const here = (!refused || denied) && sameDaemon(daemon, readDaemon());
      if (!here && live.current && sentUnder === freshness.current) {
        invalidate();
        // What was not sent is said: the re-read will not show it.
        if (refused && method !== "workflowDrafts.open" && method !== "workflowDrafts.get")
          setMessage(describe(result.error));
        unsent.current = refused;
        // Told of the new grant already, so no push is coming to start the re-read.
        if (refused && now !== authority) again.current();
      }
      return { daemon, result, here };
    },
    [invalidate],
  );

  /**
   * Re-read the draft. `revalidating` (a moved context) also settles what to show when the
   * daemon now answering has no draft: a definite "missing" rather than an old context's
   * rows, or a Loading its dropped open will never end. A plain re-read keeps what it holds.
   */
  const read = useCallback(
    async (revalidating: boolean) => {
      if (!window.orrery.workflowDrafts) return;
      const ticket = ++reads.current;
      const sentUnder = freshness.current;
      const answer = await ask("workflowDrafts.get", { workflowId });
      if (!answer.here || !live.current || ticket !== reads.current || sentUnder !== freshness.current) return;
      const { daemon, result } = answer;
      if (!result.ok) {
        // With no draft held there is no bar to say it in, and nothing else ends the Loading.
        if (latest.current) setMessage(describe(result.error));
        else setState({ phase: "error", error: describe(result.error) });
        return;
      }
      const got: WorkflowDraftGetResult = result.result;
      // A re-read answers with the draft as validated now. If an edit's result has already
      // brought a newer revision in this same context, that one was validated by the same daemon
      // later still; `accept` keeps nothing else over this answer.
      if (got.draft) {
        accept(got.draft, daemon, sentUnder);
        setChecking(false);
      } else if (revalidating || !latest.current) {
        latest.current = undefined;
        setChecking(false);
        setState({ phase: "missing" });
      }
    },
    [workflowId, accept, ask],
  );
  const reload = useCallback(() => read(false), [read]);

  const revalidate = useCallback(async () => {
    unsent.current = false;
    invalidate();
    const reading = read(true);
    settling.current = reading.catch(() => undefined);
    await reading;
  }, [invalidate, read]);
  again.current = () => void revalidate();

  useEffect(() => {
    live.current = true;
    if (!window.orrery.workflowDrafts) {
      setState({ phase: "unavailable", reason: "This app cannot edit workflows on this daemon." });
      return;
    }
    setState({ phase: "loading" });
    // Another workflow is another context: nothing the previous one sent may land here.
    latest.current = undefined;
    freshness.current += 1;
    scope.current += 1;
    const sentUnder = freshness.current;
    let mine = true;
    void ask("workflowDrafts.open", { workflowId }).then((answer) => {
      // An open from a context that has moved on is dropped whole, its refusal too: the
      // re-read that move started answers for the new one, and draws the draft from there.
      if (!answer.here || !live.current || !mine || sentUnder !== freshness.current) return;
      const { daemon, result } = answer;
      if (!result.ok) {
        setState({ phase: "error", error: describe(result.error) });
        return;
      }
      take(result.result, daemon, sentUnder);
    });
    return () => {
      mine = false;
      live.current = false;
    };
  }, [workflowId, ask, take]);

  /* The daemon going away makes the findings unverified; its return, or a different daemon
     behind the same window, validates the draft again. Anything else the connection pushes
     (methods, capabilities) leaves them alone. */
  useEffect(() => {
    const connection = window.orrery.connection;
    let was = connection.read();
    return connection.subscribe((now) => {
      const before = was;
      was = now;
      if (now.state !== "live") {
        if (before.state === "live") {
          scope.current += 1;
          invalidate();
        }
        return;
      }
      if (before.state !== "live" || now.generation !== before.generation) {
        scope.current += 1;
        void revalidate();
      } else if (unsent.current && now.authority !== before.authority) {
        // The same daemon under another grant, which refused a call naming the old one.
        void revalidate();
      }
    });
  }, [revalidate, invalidate]);
  useEffect(() => {
    const target = window.orrery.daemonConnection;
    if (!target) return;
    let was: Daemon = readDaemon();
    return target.subscribe(({ epoch, identity }) => {
      const before = was;
      was = { epoch, identity };
      if (epoch === before.epoch && sameDaemon(before, was)) return;
      scope.current += 1;
      void revalidate();
    });
  }, [revalidate]);

  /**
   * Run `call` after everything already queued, under the freshness it was asked in: a call
   * asked for the previous context is never sent to the next one, against a revision it
   * never saw. `call` gets that freshness to check its own answer against.
   *
   * `of` is the daemon whose draft the call is about. The draft held by its turn can be another
   * daemon's, already read and current: the call is dropped and said, and that draft left alone.
   */
  const enqueue = useCallback(
    <T>(of: Daemon, call: (draft: WorkflowDraftView, sentUnder: number) => Promise<T>): Promise<T | undefined> => {
      const queuedUnder = freshness.current;
      const next = queue.current.then(async () => {
        await settling.current;
        const draft = latest.current;
        const elsewhere = heldFrom.current !== undefined && !sameDaemon(of, heldFrom.current.daemon);
        if (!draft || !live.current || elsewhere || queuedUnder !== freshness.current) {
          if (live.current && (elsewhere || !sameDaemon(of, readDaemon()))) setMessage(NOT_SENT.error.message);
          return undefined;
        }
        setBusy(true);
        try {
          return await call(draft, queuedUnder);
        } finally {
          if (live.current) setBusy(false);
        }
      });
      queue.current = next.catch(() => undefined);
      holdUntilAnswered(next);
      return next;
    },
    [],
  );

  /** A refusal: re-read on a conflict, otherwise say it. */
  const refused = useCallback(
    async (error: ProtocolError, sentUnder: number) => {
      // A refusal from a context that has since moved on says nothing about this one.
      if (sentUnder !== freshness.current) return;
      if (error.code === "CONFIG_STALE") {
        setConflict(describe(error));
        await reload();
      } else setMessage(describe(error));
    },
    [reload],
  );

  const mutate = useCallback(
    (method: "workflowDrafts.undo" | "workflowDrafts.redo", readFrom: Daemon) =>
      enqueue(readFrom, async (draft, sentUnder) => {
        const answer = await ask(method, { workflowId, expectedRevision: draft.revision }, readFrom);
        if (!answer.here) return;
        const { daemon, result } = answer;
        if (result.ok) {
          setConflict(undefined);
          setMessage(undefined);
          take(result.result, daemon, sentUnder);
        } else await refused(result.error, sentUnder);
      }),
    [enqueue, workflowId, ask, take, refused],
  );

  const apply = useCallback(
    async (ops: DraftOperation[], readFrom: Daemon): Promise<boolean> =>
      (await enqueue(readFrom, async (draft, sentUnder) => {
        const answer = await ask(
          "workflowDrafts.apply",
          { workflowId, expectedRevision: draft.revision, ops },
          readFrom,
        );
        // Applied where it was sent, or not sent at all; either way not this window's to show.
        if (!answer.here) return answer.result.ok;
        const { daemon, result } = answer;
        if (result.ok) {
          setConflict(undefined);
          setMessage(undefined);
          // Applied either way; a reply from an older context waits for the re-read to show it.
          take(result.result, daemon, sentUnder);
          return true;
        }
        await refused(result.error, sentUnder);
        return false;
      })) ?? false,
    [enqueue, workflowId, ask, take, refused],
  );

  const review = useCallback(
    (readFrom: Daemon) =>
      enqueue(readFrom, async (draft, sentUnder) => {
        const { result, here } = await ask(
          "workflowDrafts.review",
          { workflowId, expectedRevision: draft.revision },
          readFrom,
        );
        if (!here) return undefined;
        // A preview from a context that has moved on is evidence for nothing on screen.
        if (result.ok) return sentUnder === freshness.current ? result.result : undefined;
        await refused(result.error, sentUnder);
        return undefined;
      }),
    [enqueue, workflowId, ask, refused],
  );

  const publish = useCallback(
    (reviewToken: string, reviewedOn: Daemon) =>
      enqueue(reviewedOn, async (draft, sentUnder) => {
        const sentTo = scope.current;
        const { result, here } = await ask(
          "workflowDrafts.publish",
          { workflowId, expectedRevision: draft.revision, reviewToken },
          reviewedOn,
        );
        if (!here) return undefined;
        if (result.ok) {
          // Published where it was sent; another daemon or workflow does not hear of it. The
          // configuration the publish itself activated is not another context (see `scope`).
          if (sentTo !== scope.current) return undefined;
          latest.current = undefined;
          return result.result;
        }
        await refused(result.error, sentUnder);
        return undefined;
      }),
    [enqueue, workflowId, ask, refused],
  );

  const discard = useCallback(
    async (readFrom: Daemon): Promise<boolean> =>
      (await enqueue(readFrom, async (draft, sentUnder) => {
        const { result, here } = await ask(
          "workflowDrafts.discard",
          { workflowId, expectedRevision: draft.revision },
          readFrom,
        );
        if (!here) return false;
        if (result.ok) {
          if (sentUnder !== freshness.current) return false;
          latest.current = undefined;
          return true;
        }
        await refused(result.error, sentUnder);
        return false;
      })) ?? false,
    [enqueue, workflowId, ask, refused],
  );

  const dryRun = useCallback(
    (fixtures: DryRunFixtures, revision: number, readFrom: Daemon, current: () => boolean) =>
      enqueue(
        readFrom,
        async (
          draft,
          sentUnder,
        ): Promise<{ kind: "result"; result: WorkflowDraftDryRunResult } | { kind: "moved" } | undefined> => {
          // Rechecked here, at dispatch: the press may have waited behind edits while the
          // app was pointed elsewhere or its grant changed. Another daemon in front is `ask`'s to say.
          if ((sameDaemon(readFrom, readDaemon()) && !current()) || draft.workflowId !== workflowId) return undefined;
          if (draft.revision !== revision) return { kind: "moved" };
          const { result, here } = await ask(
            "workflowDrafts.dryRun",
            { workflowId, expectedRevision: revision, fixtures },
            readFrom,
          );
          if (!here || !current() || sentUnder !== freshness.current) return undefined;
          if (result.ok) {
            setMessage(undefined);
            return { kind: "result", result: result.result };
          }
          await refused(result.error, sentUnder);
          return undefined;
        },
      ),
    [enqueue, workflowId, ask, refused],
  );

  const settled = useCallback(() => queue.current, []);

  return {
    state,
    busy,
    message,
    conflict,
    checking,
    apply,
    undo: async (readFrom) => void (await mutate("workflowDrafts.undo", readFrom)),
    redo: async (readFrom) => void (await mutate("workflowDrafts.redo", readFrom)),
    review,
    publish,
    discard,
    dryRun,
    reload,
    settled,
    revalidate,
    clearMessage: () => {
      setMessage(undefined);
      setConflict(undefined);
    },
  };
}
