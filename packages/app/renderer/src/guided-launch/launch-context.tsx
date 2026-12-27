/** Persistent launch session above surface navigation; push/reconnect invalidation, never polling. */
import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useReducer,
  useRef,
  useState,
  type JSX,
  type ReactNode,
} from "react";
import type { RetainedLaunch } from "../../../src/configuration-launch-contract.js";
import { useNotifications } from "../notifications-context.js";
import { useAnnounce } from "../a11y/announce-context.js";
import { useUpdateDraft } from "../update-drafts.js";
import { runUrl } from "../route-table.js";
import { GuidedLaunchController, launchReceipt } from "./controller.js";
import { LaunchPortFailure, type LaunchContext, type LaunchDraft } from "./contracts.js";
import { CONFIGURED_ROOT, launchContext, productionPorts, unwrap } from "./production-bindings.js";

interface Session {
  controller?: GuidedLaunchController;
  retained: readonly RetainedLaunch[];
  selected: string;
  select: (id: string) => void;
  message: string;
  refresh: () => void;
  /**
   * A Launch link's workflow (#1373) held back because the unsent draft already has work in
   * it: the person chooses to start over with it or keep what they have.
   */
  offer?: { workflowId: string; replace: () => void; keep: () => void };
}
/** The launch mode and workspace root a new draft starts with. */
const UNTOUCHED = { mode: "direct", rootId: CONFIGURED_ROOT } as const;
const Context = createContext<Session | undefined>(undefined);
export function GuidedLaunchProvider({
  active,
  onOpen,
  preselect,
  children,
}: {
  active: boolean;
  onOpen: (url: string) => void;
  /**
   * `orrery://launch?workflow=<id>` (#1373): choose this workflow once the context lists it. The
   * object is the followed link, so following the same link again is a new request.
   */
  preselect?: { readonly workflowId: string } | undefined;
  children: ReactNode;
}): JSX.Element {
  const stream = useNotifications();
  const announce = useAnnounce();
  const owned = useRef<GuidedLaunchController | undefined>(undefined);
  const current = useRef<LaunchContext | undefined>(undefined);
  const selection = useRef("");
  const navigate = useRef(onOpen);
  navigate.current = onOpen;
  const revision = useRef(0);
  const [, change] = useReducer((v: number) => v + 1, 0);
  const [message, setMessage] = useState("Read the authorized target before launching.");
  const [retained, setRetained] = useState<readonly RetainedLaunch[]>([]);
  const refresh = useCallback(async () => {
    const bridge = window.orrery.guidedLaunch;
    const token = ++revision.current;
    setRetained([]);
    selection.current = "";
    if (current.current && owned.current) {
      current.current = {
        ...current.current,
        unavailableReason: "Reading the current authorized connection. Your original draft is retained.",
      };
      owned.current.contextChanged(current.current);
    }
    if (!bridge || window.orrery.connection.read().state !== "live") {
      setMessage(
        "Connect a writable local daemon, then configure and apply an explicit prepared project checkout. No work has been started.",
      );
      return;
    }
    try {
      const snapshot = unwrap(await bridge.snapshot());
      if (token !== revision.current) return;
      const target = window.orrery.daemonConnection?.read();
      if (
        target &&
        (target.epoch !== snapshot.target.epoch ||
          !target.identity ||
          target.identity.workspaceId !== snapshot.target.workspaceId ||
          target.identity.instanceId !== snapshot.target.instanceId)
      )
        return;
      current.current = launchContext(snapshot);
      if (owned.current) owned.current.contextChanged(current.current);
      else
        owned.current = new GuidedLaunchController(
          current.current,
          { ...UNTOUCHED, workflowId: "", vars: {}, title: "", body: "" },
          productionPorts(bridge, {
            current: () => current.current!,
            selectedIntent: () => selection.current,
            live: () => window.orrery.connection.read().state === "live",
            announce,
            navigate: (receipt) => navigate.current(runUrl(receipt.runId)),
          }),
        );
      setMessage("");
      change();
      const handles = unwrap(await bridge.retained());
      if (token === revision.current) setRetained(handles);
    } catch (error) {
      if (token !== revision.current) return;
      // Reading retained launches is often what first asks the Linux keyring (#857).
      if (error instanceof LaunchPortFailure && error.storage !== undefined)
        setMessage(
          error.storage.reason === "unavailable"
            ? `${error.storage.message} Then choose Read current launch context. Your original draft is retained.`
            : error.storage.message,
        );
      else
        setMessage(
          "Guided launch could not verify this target. Check connection, configuration and checkout, then read again. Your original draft is retained.",
        );
    }
  }, [announce]);
  useEffect(() => {
    if (!active && !owned.current) return;
    void refresh();
    const connectionOff = window.orrery.connection.subscribe(() => {
      void refresh();
    });
    const targetOff = window.orrery.daemonConnection?.subscribe(() => {
      void refresh();
    });
    const configOff = stream.on("config.changed", () => {
      void refresh();
    });
    const workflowOff = stream.on("workflows.changed", () => {
      void refresh();
    });
    return () => {
      revision.current++;
      connectionOff();
      targetOff?.();
      configOff();
      workflowOff();
    };
  }, [active, refresh, stream]);
  const controller = owned.current;
  useEffect(() => controller?.subscribe(change), [controller]);
  const state = controller?.read();
  /* "Launch this workflow" after a publish (#1373): the workflow is chosen once, when the
     context first lists it - the publish's own generation may arrive a tick after the link -
     and never again for the same link, so a person who picks another keeps their choice. */
  const preselected = useRef<{ readonly workflowId: string } | undefined>(undefined);
  /* An unsent draft with work in it is never replaced by a link: it is offered instead. */
  const [held, setHeld] = useState<string | undefined>(undefined);
  const choose = (workflowId: string): boolean => {
    const now = controller?.read();
    return (
      !!controller &&
      !!now &&
      controller.edit(
        { ...now.draft, mode: "direct", workflowId, vars: {}, title: "", body: "", overrides: undefined },
        {},
      )
    );
  };
  useEffect(() => {
    if (preselect === undefined) {
      preselected.current = undefined;
      setHeld(undefined);
      return;
    }
    if (!controller || !state || preselected.current === preselect) return;
    const wanted = preselect.workflowId;
    if (!state.context.workflows.some((workflow) => workflow.id === wanted)) return;
    if (state.draft.workflowId === wanted) {
      preselected.current = preselect;
      setHeld(undefined);
      return;
    }
    if (draftHasWork(state.draft, state.inputText)) {
      preselected.current = preselect;
      setHeld(wanted);
      return;
    }
    if (choose(wanted)) preselected.current = preselect;
  });
  const receipt = state?.result === undefined ? undefined : launchReceipt(state.result);
  const admitted = receipt?.state === "accepted" && (state?.draft.mode === "request") === "requestId" in receipt;
  /* Opening the form, choosing its workflow or starting new work leaves nothing to lose, so none
     of them holds back a reconnect (#2426). A real edit, and any launch in flight, does. */
  useUpdateDraft(
    !!state &&
      (state.busy ||
        state.unresolvedReview !== undefined ||
        (state.intent !== undefined && !admitted) ||
        (state.intent === undefined && draftHasEdits(state.draft, state.inputText))),
  );
  const select = (id: string) => {
    selection.current = id;
    change();
  };
  return (
    <Context.Provider
      value={{
        ...(controller ? { controller } : {}),
        retained,
        selected: selection.current,
        select,
        message,
        refresh: () => {
          void refresh();
        },
        ...(held !== undefined
          ? {
              offer: {
                workflowId: held,
                replace: () => {
                  if (choose(held)) setHeld(undefined);
                },
                keep: () => setHeld(undefined),
              },
            }
          : {}),
      }}
    >
      {children}
    </Context.Provider>
  );
}
/** Whether an unsent launch draft holds anything a person typed or chose beyond its workflow. */
export function draftHasWork(
  draft: { vars: Record<string, unknown>; title: string; body: string; overrides?: unknown },
  inputText: Readonly<Record<string, string>>,
): boolean {
  return (
    draft.title.trim() !== "" ||
    draft.body.trim() !== "" ||
    draft.overrides !== undefined ||
    Object.values(draft.vars).some((value) => value !== undefined && value !== "") ||
    Object.values(inputText).some((text) => text.trim() !== "")
  );
}
/**
 * Whether discarding an unsent draft would lose something the person set: its work, or a launch
 * mode or workspace root other than the ones it starts with (#2426).
 */
export function draftHasEdits(draft: LaunchDraft, inputText: Readonly<Record<string, string>>): boolean {
  return draft.mode !== UNTOUCHED.mode || draft.rootId !== UNTOUCHED.rootId || draftHasWork(draft, inputText);
}

export function useGuidedLaunch(): Session {
  const session = useContext(Context);
  if (!session) throw new Error("Guided launch requires its persistent session provider.");
  return session;
}
