/**
 * The Evals surface (#2475; incubating `evals`): what a workspace's eval suites found out.
 *
 * It has two places, both the route's. `orrery://evals[/<suite id>]` is the suites beside their
 * experiments, where one is started (`evals-home.tsx`); `orrery://eval/<experiment id>` is one
 * experiment (`experiment-page.tsx`). Moving between them is following a link, so Copy link and the
 * way back are the crumbs', like any other object's.
 *
 * The surface is in the rail only while the focused daemon lists `evals.suites.list`. A control
 * for an act is absent where the daemon does not offer the method (a `--read-only` daemon lists the
 * reads alone) and disabled with the reason while the daemon is away. Suites are files, written in
 * an editor: nothing here changes one.
 */
import { useEffect, useMemo, useRef, type JSX, type ReactNode } from "react";
import { EVALS_CANCEL_METHOD, EVALS_PLAN_METHOD, EVALS_START_METHOD } from "@orrery/protocol";
import { writability, type Connection } from "../connection.js";
import type { Crumb } from "../ui/index.js";
import { EvalsHome } from "./evals-home.js";
import { ExperimentPage } from "./experiment-page.js";
import "./evals.css";

/** What a link asked for: one object per navigation. */
export type EvalsRequest = { experimentId: string } | { suiteId?: string };

/** What the docked panel shows for Evals: the trials of a cell, and the word its head says. */
export interface EvalsPanel {
  label: string;
  body: ReactNode;
}

/** The object header's content, handed up to the chrome. */
export interface EvalsHeader {
  crumbs: readonly Crumb[];
  actions: ReactNode;
}

export interface EvalsSurfaceProps {
  connection: Connection;
  open?: EvalsRequest | undefined;
  /** The route table's opener. */
  onOpen: (url: string) => void;
  onHeader?: (header: EvalsHeader) => void;
  /** `open` says the person asked to see it; the same panel with newer content must not reopen the dock. */
  onPanel?: (panel: EvalsPanel | null, options: { open: boolean }) => void;
}

/** What this daemon takes from a person, and why nothing can be sent right now. */
export interface EvalAccess {
  live: boolean;
  start: boolean;
  cancel: boolean;
  /** For `Button`'s `disabledReason`; undefined while the daemon answers. */
  blocked: string | undefined;
}

const NO_HEADER: EvalsHeader = { crumbs: [], actions: null };

export function EvalsSurface({ connection, open, onOpen, onHeader, onPanel }: EvalsSurfaceProps): JSX.Element {
  const live = connection.state === "live";
  const access = useMemo<EvalAccess>(() => {
    const has = (method: string): boolean => window.orrery.evals !== undefined && connection.methods.includes(method);
    const answer = writability(connection);
    return {
      live,
      start: has(EVALS_PLAN_METHOD) && has(EVALS_START_METHOD),
      cancel: has(EVALS_CANCEL_METHOD),
      blocked: live ? undefined : answer.can ? "the daemon is not answering" : answer.reason,
    };
  }, [connection, live]);

  const experimentId = open !== undefined && "experimentId" in open ? open.experimentId : undefined;
  const suiteId = open !== undefined && "suiteId" in open ? open.suiteId : undefined;

  const report = useRef({ onHeader, onPanel });
  report.current = { onHeader, onPanel };
  /* The suites have no object header of their own, and no panel. */
  useEffect(() => {
    if (experimentId === undefined) report.current.onHeader?.(NO_HEADER);
  }, [experimentId]);
  /* Leaving an experiment, or the surface, takes its trials out of the dock. */
  useEffect(() => () => report.current.onPanel?.(null, { open: false }), [experimentId]);

  return experimentId === undefined ? (
    <EvalsHome suiteId={suiteId} access={access} onOpen={onOpen} />
  ) : (
    <ExperimentPage
      key={experimentId}
      experimentId={experimentId}
      access={access}
      onOpen={onOpen}
      onHeader={onHeader}
      onPanel={onPanel}
    />
  );
}
