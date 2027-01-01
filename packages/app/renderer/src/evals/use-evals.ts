/**
 * The Evals surface's data (#2475): the suites, the experiments, one experiment and its trials,
 * and a person's two acts.
 *
 * **Everything is read, and read again when the daemon says an experiment changed.**
 * `evals.changed` names an experiment and carries nothing else, at most twice a second for each,
 * so it is an invalidation and not a patch. Reads are coalesced: a change that arrives while a
 * read is on its way is followed by exactly one more. There is no polling. Suites are files and
 * the daemon does not say when one changes, so theirs is read when the surface opens and when the
 * person asks.
 *
 * **What is held belongs to one daemon and one grant**, as in the Views surface
 * (`views/use-views.ts` says it at length): each read names the connection its screen is drawn for,
 * an answer from any other is dropped, and what was read is hidden in the render the connection
 * moves. What is held outlives a transient loss of the same connection, and a failed re-read,
 * but not a refusal of access.
 *
 * **A start and a cancel carry the binding of what the person was shown.** The main process refuses
 * one whose daemon or grant has changed since.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  EVALS_CHANGED,
  EVALS_EXPERIMENTS_LIMIT_MAX,
  EVALS_SUITES_LIMIT_MAX,
  EVALS_TRIALS_LIMIT_MAX,
  type EvalExperimentSummaryView,
  type EvalSuiteDocument,
  type EvalSuiteView,
  type EvalsCasesFromRunResult,
  type EvalsExperimentsGetResult,
  type EvalsPlanResult,
  type EvalsStartParams,
  type EvalsSuitesCheckResult,
  type EvalsSuitesChoicesResult,
  type EvalsSuitesGetResult,
  type EvalsSuitesSaveParams,
  type EvalsSuitesSaveResult,
  type EvalsTrialsListResult,
  type ProtocolError,
} from "@orrery/protocol";
import type { BridgeResult, OrreryBridge, UiBound } from "../../../src/bridge.js";
import { readConnectionScope, useConnectionScope } from "../chrome/use-connection-scope.js";
import { useSubscriptionGeneration } from "../chrome/use-connection.js";
import { useNotifications } from "../notifications-context.js";
import { accessLost, readOn } from "../views/use-views.js";

type EvalsBridge = NonNullable<OrreryBridge["evals"]>;

const NO_BRIDGE: ProtocolError = { code: "METHOD_NOT_FOUND", message: "This app cannot ask a daemon for evals." };

export type Reading<T> =
  | { phase: "loading" }
  | { phase: "error"; error: ProtocolError }
  /** `binding` is the connection it was read under: what an act on it sends back. */
  | { phase: "ready"; value: T; binding: string };

export interface Feed<T> {
  state: Reading<T>;
  reload: () => void;
}

const LOADING: Reading<never> = { phase: "loading" };

interface BoundReadOptions {
  /** Read again when this experiment changes. */
  experimentId?: string | undefined;
  /** Read once and hold it: a plan the person is looking at is not replaced under them. */
  once?: boolean;
}

/**
 * One bound read, held under `key` (`undefined`: nothing to read). `call` may be a new function on
 * every render; the one of the moment is used.
 */
function useBoundRead<T>(
  key: string | undefined,
  live: boolean,
  call: (evals: EvalsBridge, expected: string) => Promise<BridgeResult<UiBound<T>>>,
  { experimentId, once = false }: BoundReadOptions = {},
): Feed<T> {
  const stream = useNotifications();
  const generation = useSubscriptionGeneration();
  const scope = useConnectionScope();
  const at = key === undefined ? undefined : JSON.stringify([scope, key]);
  const [held, setHeld] = useState<{ at: string; state: Reading<T> } | undefined>(undefined);

  const now = useRef({ at, scope, live, call, once, held });
  now.current = { at, scope, live, call, once, held };
  const mounted = useRef(true);
  const reading = useRef<string | undefined>(undefined);
  const again = useRef(false);

  const read = useCallback((): void => {
    const { at: here, scope: expected, live: answering, call: ask } = now.current;
    if (here === undefined || !answering) return;
    if (reading.current === here) {
      again.current = true;
      return;
    }
    const evals = window.orrery.evals;
    if (evals === undefined) {
      setHeld({ at: here, state: { phase: "error", error: NO_BRIDGE } });
      return;
    }
    reading.current = here;
    again.current = false;
    void ask(evals, expected).then((answer) => {
      if (reading.current === here) reading.current = undefined;
      /* Something else is asked for now, or the daemon or the grant has moved. */
      if (!mounted.current || now.current.at !== here || readConnectionScope() !== expected) return;
      const result = readOn(answer, expected);
      setHeld((before) => {
        if (result.ok) {
          return { at: here, state: { phase: "ready", value: result.result, binding: result.result.binding } };
        }
        return before?.at === here && before.state.phase === "ready" && !accessLost(result.error)
          ? before
          : { at: here, state: { phase: "error", error: result.error } };
      });
      if (again.current) {
        again.current = false;
        read();
      }
    });
  }, []);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);
  useEffect(() => {
    const { once: single, held: has } = now.current;
    if (single && has !== undefined && has.at === at && has.state.phase === "ready") return;
    read();
  }, [at, live, generation, read]);
  useEffect(() => {
    if (experimentId === undefined) return;
    return stream.on(EVALS_CHANGED, (change) => {
      if (change.experimentId === experimentId) read();
    });
  }, [stream, experimentId, read]);

  return { state: held !== undefined && held.at === at ? held.state : LOADING, reload: read };
}

/** Every suite file the daemon can see. There is no push for a file: `reload` is the person's. */
export function useSuites(live: boolean): Feed<{ suites: readonly EvalSuiteView[] }> {
  return useBoundRead("suites", live, async (evals, expected) => {
    const suites: EvalSuiteView[] = [];
    let cursor: string | undefined;
    for (;;) {
      const page = readOn(
        await evals.suites({ expected, limit: EVALS_SUITES_LIMIT_MAX, ...(cursor === undefined ? {} : { cursor }) }),
        expected,
      );
      if (!page.ok) return page;
      suites.push(...page.result.suites);
      cursor = page.result.nextCursor;
      if (cursor === undefined) return { ok: true, result: { suites, binding: page.result.binding } };
    }
  });
}

/** One experiment and its report, kept current while it runs. */
export function useExperiment(experimentId: string, live: boolean): Feed<EvalsExperimentsGetResult> {
  return useBoundRead(experimentId, live, (evals, expected) => evals.experiment({ expected, experimentId }), {
    experimentId,
  });
}

/** The trials of one case under one version. A cell never holds more than a page of them. */
export function useCellTrials(
  experimentId: string,
  caseId: string,
  variantId: string,
  live: boolean,
): Feed<EvalsTrialsListResult> {
  return useBoundRead(
    JSON.stringify([experimentId, caseId, variantId]),
    live,
    (evals, expected) => evals.trials({ expected, experimentId, caseId, variantId, limit: EVALS_TRIALS_LIMIT_MAX }),
    { experimentId },
  );
}

/**
 * What a start of `suiteId` would run. Held once read: a plan names the experiment it would start,
 * so sending the same one twice starts one experiment, and a new one is made only when the person
 * needs one (`attempt`).
 */
export function usePlan(suiteId: string, attempt: number, live: boolean): Feed<EvalsPlanResult> {
  return useBoundRead(
    JSON.stringify([suiteId, attempt]),
    live,
    (evals, expected) => evals.plan({ expected, suiteId }),
    {
      once: true,
    },
  );
}

// ---------------------------------------------------------- writing a suite

/** One suite file as it is written (#2476), or nothing to read for a new one. */
export function useSuiteFile(file: string | undefined, live: boolean): Feed<EvalsSuitesGetResult> {
  return useBoundRead(file, live, (evals, expected) => evals.suite({ expected, file: file! }));
}

/** What a suite on this daemon can name. */
export function useSuiteChoices(live: boolean): Feed<EvalsSuitesChoicesResult> {
  return useBoundRead("choices", live, (evals, expected) => evals.choices({ expected }));
}

/** A finished run as a case. */
export function useRunCase(runId: string, live: boolean): Feed<EvalsCasesFromRunResult> {
  return useBoundRead(runId, live, (evals, expected) => evals.caseFromRun({ expected, runId }));
}

export interface SuiteCheck {
  /** The last answer, and the draft it was for: the one on screen may already have moved on. */
  answer: { document: EvalSuiteDocument; result: EvalsSuitesCheckResult } | undefined;
  /** Why the last check could not be made. */
  error: ProtocolError | undefined;
}

/** How long typing rests before the draft is checked. Behaviour, not motion. */
const CHECK_AFTER_MS = 250;

/** What is wrong with a draft, asked again when it has been still for a moment. The newest draft's answer wins. */
export function useSuiteCheck(
  document: EvalSuiteDocument | undefined,
  file: string | undefined,
  live: boolean,
): SuiteCheck {
  const scope = useConnectionScope();
  const generation = useSubscriptionGeneration();
  const [held, setHeld] = useState<(SuiteCheck & { at: string }) | undefined>(undefined);
  const at = JSON.stringify([scope, file ?? null]);
  useEffect(() => {
    const evals = window.orrery.evals;
    if (document === undefined || !live || evals === undefined) return;
    let current = true;
    const timer = setTimeout(() => {
      void evals.check({ expected: scope, document, ...(file === undefined ? {} : { file }) }).then((answer) => {
        if (!current || readConnectionScope() !== scope) return;
        const result = readOn(answer, scope);
        setHeld((before) =>
          result.ok
            ? { at, answer: { document, result: result.result }, error: undefined }
            : { at, answer: before?.at === at ? before.answer : undefined, error: result.error },
        );
      });
    }, CHECK_AFTER_MS);
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [at, scope, generation, document, file, live]);
  return held?.at === at ? held : { answer: undefined, error: undefined };
}

export interface SuiteActs {
  save: (params: EvalsSuitesSaveParams, binding: string) => Promise<BridgeResult<EvalsSuitesSaveResult>>;
  /** The reads answer `undefined` when the daemon or the grant moved meanwhile. */
  read: (file: string) => Promise<BridgeResult<EvalsSuitesGetResult> | undefined>;
  caseFor: (runId: string, document: EvalSuiteDocument) => Promise<BridgeResult<EvalsCasesFromRunResult> | undefined>;
}

/**
 * A save, and the two reads a person's press makes. A save's answer is given even to a screen that
 * has been left, because the draft it is about is held above the screen.
 */
export function useSuiteActs(): SuiteActs {
  return useMemo(() => {
    const ask = async <T>(
      call: (evals: EvalsBridge, scope: string) => Promise<BridgeResult<T>>,
    ): Promise<BridgeResult<T> | undefined> => {
      const evals = window.orrery.evals;
      if (evals === undefined) return { ok: false, error: NO_BRIDGE };
      const scope = readConnectionScope();
      const answer = await call(evals, scope);
      return readConnectionScope() === scope ? answer : undefined;
    };
    return {
      save: async (params, binding) => {
        const evals = window.orrery.evals;
        if (evals === undefined) return { ok: false, error: NO_BRIDGE };
        return evals
          .save({ ...params, binding })
          .catch((error: unknown) => ({ ok: false, error: { code: "AGENT_TRANSPORT", message: String(error) } }));
      },
      read: (file) => ask(async (evals, expected) => readOn(await evals.suite({ expected, file }), expected)),
      caseFor: (runId, document) =>
        ask(async (evals, expected) => readOn(await evals.caseFromRun({ expected, runId, document }), expected)),
    };
  }, []);
}

// -------------------------------------------------------------- experiments

export interface ExperimentsPage {
  /** Newest first. */
  experiments: readonly EvalExperimentSummaryView[];
  /** Ids the daemon holds and could not read. */
  unreadable: readonly string[];
  /** Older ones the daemon has not been asked for yet. */
  more: boolean;
}

export interface ExperimentsFeed extends Feed<ExperimentsPage> {
  showOlder: () => void;
  readingOlder: boolean;
  /** Why the last ask for older ones failed. */
  olderError: ProtocolError | undefined;
}

interface HeldExperiments {
  at: string;
  /** By id, with the order its read was started in: the newest read of an experiment is the one kept. */
  byId: ReadonlyMap<string, { order: number; experiment: EvalExperimentSummaryView }>;
  first: { phase: "loading" } | { phase: "error"; error: ProtocolError } | { phase: "ready"; binding: string };
  unreadable: readonly string[];
  cursor: string | undefined;
}

const newer = (
  held: HeldExperiments["byId"],
  order: number,
  experiments: readonly EvalExperimentSummaryView[],
): HeldExperiments["byId"] => {
  const next = new Map(held);
  for (const experiment of experiments) {
    const before = next.get(experiment.experimentId);
    if (before === undefined || before.order < order) next.set(experiment.experimentId, { order, experiment });
  }
  return next;
};

/**
 * The experiments, of one suite or of all: the newest page, older ones when asked for, and each one
 * that changes read again by itself, so a running experiment moves in the list and a new one joins
 * it without the pages being read again.
 */
export function useExperiments(suiteId: string | undefined, live: boolean): ExperimentsFeed {
  const stream = useNotifications();
  const generation = useSubscriptionGeneration();
  const scope = useConnectionScope();
  const at = JSON.stringify([scope, suiteId ?? null]);
  const [held, setHeld] = useState<HeldExperiments | undefined>(undefined);
  const [older, setOlder] = useState<{ at: string; reading: boolean; error?: ProtocolError } | undefined>(undefined);

  const now = useRef({ at, scope, live, suiteId, held });
  now.current = { at, scope, live, suiteId, held };
  const mounted = useRef(true);
  const order = useRef(0);
  const firstRead = useRef(0);
  const patching = useRef(new Map<string, { again: boolean }>());

  const current = useCallback(
    (here: string, expected: string): boolean =>
      mounted.current && now.current.at === here && readConnectionScope() === expected,
    [],
  );
  const fold = useCallback((here: string, change: (before: HeldExperiments) => HeldExperiments) => {
    setHeld((before) =>
      change(
        before?.at === here
          ? before
          : { at: here, byId: new Map(), first: { phase: "loading" }, unreadable: [], cursor: undefined },
      ),
    );
  }, []);

  const read = useCallback((): void => {
    const { at: here, scope: expected, live: answering, suiteId: suite } = now.current;
    if (!answering) return;
    const evals = window.orrery.evals;
    if (evals === undefined) {
      fold(here, (before) => ({ ...before, first: { phase: "error", error: NO_BRIDGE } }));
      return;
    }
    const mine = ++order.current;
    firstRead.current = mine;
    void evals
      .experiments({ expected, limit: EVALS_EXPERIMENTS_LIMIT_MAX, ...(suite === undefined ? {} : { suiteId: suite }) })
      .then((answer) => {
        if (!current(here, expected) || firstRead.current !== mine) return;
        const result = readOn(answer, expected);
        fold(here, (before) => {
          if (!result.ok) {
            return before.first.phase === "ready" && !accessLost(result.error)
              ? before
              : {
                  at: here,
                  byId: new Map(),
                  first: { phase: "error", error: result.error },
                  unreadable: [],
                  cursor: undefined,
                };
          }
          const { experiments, unreadable, nextCursor, binding } = result.result;
          /* The newest page again is a fresh start: older pages are asked for from its end. Only
             what was read after it began is kept over it. */
          const since = new Map([...before.byId].filter(([, entry]) => entry.order > mine));
          return {
            at: here,
            byId: newer(since, mine, experiments),
            first: { phase: "ready", binding },
            unreadable,
            cursor: nextCursor,
          };
        });
      });
  }, [current, fold]);

  const showOlder = useCallback((): void => {
    const { at: here, scope: expected, live: answering, suiteId: suite, held: has } = now.current;
    const evals = window.orrery.evals;
    if (!answering || evals === undefined || has?.at !== here || has.cursor === undefined) return;
    const { cursor } = has;
    const mine = ++order.current;
    setOlder({ at: here, reading: true });
    void evals
      .experiments({
        expected,
        cursor,
        limit: EVALS_EXPERIMENTS_LIMIT_MAX,
        ...(suite === undefined ? {} : { suiteId: suite }),
      })
      .then((answer) => {
        if (!current(here, expected)) return;
        const result = readOn(answer, expected);
        setOlder({ at: here, reading: false, ...(result.ok ? {} : { error: result.error }) });
        if (!result.ok) return;
        fold(here, (before) =>
          /* The first page was read again meanwhile: this page follows an end that is no longer there. */
          before.cursor !== cursor
            ? before
            : {
                ...before,
                byId: newer(before.byId, mine, result.result.experiments),
                unreadable: [...new Set([...before.unreadable, ...result.result.unreadable])],
                cursor: result.result.nextCursor,
              },
        );
      });
  }, [current, fold]);

  const patch = useCallback(
    (experimentId: string): void => {
      const { at: here, scope: expected, live: answering, suiteId: suite } = now.current;
      const evals = window.orrery.evals;
      if (!answering || evals === undefined) return;
      const key = JSON.stringify([here, experimentId]);
      const busy = patching.current.get(key);
      if (busy !== undefined) {
        busy.again = true;
        return;
      }
      const mark = { again: false };
      patching.current.set(key, mark);
      const mine = ++order.current;
      void evals.experiment({ expected, experimentId }).then((answer) => {
        patching.current.delete(key);
        if (!current(here, expected)) return;
        const result = readOn(answer, expected);
        if (result.ok && (suite === undefined || result.result.experiment.suiteId === suite)) {
          fold(here, (before) => ({ ...before, byId: newer(before.byId, mine, [result.result.experiment]) }));
        }
        if (mark.again) patch(experimentId);
      });
    },
    [current, fold],
  );

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);
  useEffect(() => read(), [at, live, generation, read]);
  useEffect(() => stream.on(EVALS_CHANGED, (change) => patch(change.experimentId)), [stream, patch]);

  const mine = held?.at === at ? held : undefined;
  const state = useMemo<Reading<ExperimentsPage>>(() => {
    if (mine === undefined || mine.first.phase === "loading") return LOADING;
    if (mine.first.phase === "error") return mine.first;
    const { cursor } = mine;
    /* An id is a ULID, so the order of ids is the order they were started in. One older than the
       page in hand waits for its page, or the list would have a gap nobody can see. */
    const experiments = [...mine.byId.values()]
      .map((entry) => entry.experiment)
      .filter((experiment) => cursor === undefined || experiment.experimentId >= cursor)
      .sort((a, b) => (a.experimentId < b.experimentId ? 1 : -1));
    return {
      phase: "ready",
      value: { experiments, unreadable: mine.unreadable, more: cursor !== undefined },
      binding: mine.first.binding,
    };
  }, [mine]);
  const asked = older?.at === at ? older : undefined;

  return { state, reload: read, showOlder, readingOlder: asked?.reading === true, olderError: asked?.error };
}

// --------------------------------------------------------------------- acts

export type ActResult = { ok: true; experiment: EvalExperimentSummaryView } | { ok: false; error: ProtocolError };

export interface EvalActs {
  /** Each answers `undefined` when the daemon or the grant moved meanwhile: nothing here to say it to. */
  start: (params: EvalsStartParams, binding: string) => Promise<ActResult | undefined>;
  cancel: (experimentId: string, binding: string) => Promise<ActResult | undefined>;
}

export function useEvalActs(): EvalActs {
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);
  return useMemo(() => {
    const act = async (
      call: (evals: EvalsBridge) => Promise<BridgeResult<{ experiment: EvalExperimentSummaryView }>>,
    ): Promise<ActResult | undefined> => {
      const evals = window.orrery.evals;
      if (evals === undefined) return { ok: false, error: NO_BRIDGE };
      const at = readConnectionScope();
      const answer = await call(evals);
      if (!mounted.current || readConnectionScope() !== at) return undefined;
      return answer.ok ? { ok: true, experiment: answer.result.experiment } : answer;
    };
    return {
      start: (params, binding) => act((evals) => evals.start({ ...params, binding })),
      cancel: (experimentId, binding) => act((evals) => evals.cancel({ experimentId, binding })),
    };
  }, []);
}
