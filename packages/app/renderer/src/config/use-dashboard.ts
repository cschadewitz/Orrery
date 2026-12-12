/**
 * The data behind Settings › Dashboard (#2018): `dashboard.status`, the open browser sessions and
 * the browsers waiting for approve-in-app sign-in, each read when the row opens, on every new
 * subscription or grant, when the person asks, and when the daemon pushes
 * `dashboard.signin.changed` (protocol 2.106). Never on a timer: lists do not poll.
 *
 * Bound to the daemon, grant and subscription it read under, like the memory review: what one
 * read is hidden in the same render the next one starts, and an act that answers afterwards is
 * dropped rather than said under the new one. That cannot recall a write already sent, so every
 * read and act also carries `expected`, the connection this row is drawn for (target epoch, grant,
 * daemon identity, as the coordinator's cards do), and the main process refuses it before it
 * picks a daemon unless that is the connection of the moment (`main/dashboard-binding.ts`).
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  formatSignInCode,
  normalizeSignInCode,
  type DashboardSessionsListResult,
  type DashboardSignInPendingResult,
  type DashboardSignInPreset,
  type DashboardStatusResult,
} from "@orrery/protocol";
import { useAnnounce } from "../a11y/announce-context.js";
import { useAuthority, useConnection, useSubscriptionGeneration } from "../chrome/use-connection.js";
import { expectedActionsBinding } from "../coordinator/actions-model.js";
import { useTarget } from "../coordinator/use-coordinator.js";
import { useNotifications } from "../notifications-context.js";
import {
  approveParams,
  dashboardSupport,
  refusal,
  type DashboardSupport,
  type ExpiryChoice,
} from "./dashboard-model.js";

/** One read's state: not offered, reading, refused, or what the daemon answered. */
export type Read<T> =
  { phase: "off" } | { phase: "loading" } | { phase: "error"; message: string } | { phase: "ready"; value: T };

/** What the last act said, on the row it was about (`signin:<code>` or `session:<id>`). */
export interface Report {
  key: string;
  message: string;
  failed: boolean;
}

export interface Dashboard {
  support: DashboardSupport;
  status: Read<DashboardStatusResult>;
  sessions: Read<DashboardSessionsListResult>;
  pending: Read<DashboardSignInPendingResult>;
  /** Rows with an act in flight: their controls are disabled until it answers. */
  busy: ReadonlySet<string>;
  report: Report | undefined;
  reload: () => void;
  approve: (code: string, preset: DashboardSignInPreset, expiry: ExpiryChoice) => void;
  deny: (code: string) => void;
  revoke: (id: string) => void;
}

const OFF = { phase: "off" } as const;
const LOADING = { phase: "loading" } as const;
const NONE: ReadonlySet<string> = new Set();
/** No grant on this daemon (an authentication refusal not yet answered): nothing is read or sent. */
const NO_GRANT = {
  phase: "error",
  message: "This app has no current access to this daemon. It reads the dashboard again once it reconnects.",
} as const;

export const signInKey = (code: string): string => `signin:${normalizeSignInCode(code) ?? code}`;
export const sessionKey = (id: string): string => `session:${id}`;

type Answer<T> = { ok: true; result: T } | { ok: false; error: { code: string; message: string } };

export function useDashboard(): Dashboard {
  const connection = useConnection();
  const generation = useSubscriptionGeneration();
  const authority = useAuthority();
  const stream = useNotifications();
  const announce = useAnnounce();
  const { epoch, identity } = useTarget();
  const workspaceId = identity?.workspaceId;
  const instanceId = identity?.instanceId;
  /** The connection this row is drawn for; none while the app has no grant to bind to. */
  const expected = useMemo(
    () =>
      expectedActionsBinding(
        epoch,
        authority,
        workspaceId !== undefined && instanceId !== undefined ? { workspaceId, instanceId } : undefined,
      ),
    [epoch, authority, workspaceId, instanceId],
  );
  const bridge = window.orrery.dashboard;
  const support = useMemo(() => dashboardSupport(connection.methods), [connection.methods]);
  const shown = support.status && bridge !== undefined;
  const scope = `${epoch}/${workspaceId ?? "-"}/${instanceId ?? "-"}/${authority ?? "refused"}#${generation}`;
  const current = useRef(scope);
  current.current = scope;

  const [reads, setReads] = useState<{
    scope: string;
    status?: Read<DashboardStatusResult>;
    sessions?: Read<DashboardSessionsListResult>;
    pending?: Read<DashboardSignInPendingResult>;
  }>({ scope });
  const [attempt, setAttempt] = useState(0);
  const [busyOf, setBusyOf] = useState<{ scope: string; keys: ReadonlySet<string> }>({ scope, keys: NONE });
  const [reportOf, setReportOf] = useState<{ scope: string; report: Report } | undefined>(undefined);
  const inFlight = useRef({ scope, keys: new Set<string>() });
  const reload = useCallback(() => setAttempt((n) => n + 1), []);

  useEffect(() => {
    if (!shown || expected === undefined) return;
    let live = true;
    const read = <T>(key: "status" | "sessions" | "pending", offered: boolean, call: () => Promise<Answer<T>>) => {
      if (!offered) return;
      void call().then((answer) => {
        if (!live || current.current !== scope) return;
        const next: Read<T> = answer.ok
          ? { phase: "ready", value: answer.result }
          : { phase: "error", message: refusal(answer.error, "read") };
        setReads((was) => ({ ...(was.scope === scope ? was : { scope }), [key]: next }));
      });
    };
    read("status", true, () => bridge.status({ expected }));
    read("sessions", support.sessions, () => bridge.sessions({ expected }));
    read("pending", support.pending, () => bridge.pending({ expected }));
    return () => {
      live = false;
    };
  }, [shown, bridge, scope, expected, attempt, support.sessions, support.pending]);

  // The daemon says the waiting list moved (2.106). An approval also opens a session, so the
  // whole row is read again; nothing in the frame is shown.
  useEffect(() => (shown ? stream.on("dashboard.signin.changed", () => reload()) : undefined), [shown, stream, reload]);

  const act = useCallback(
    <T>(
      key: string,
      call: () => Promise<Answer<T>>,
      settle: (result: T) => Report & { said: string },
      failed: (error: { code: string; message: string }) => string,
    ) => {
      const started = current.current;
      if (inFlight.current.scope !== started) inFlight.current = { scope: started, keys: new Set() };
      const keys = inFlight.current.keys;
      if (keys.has(key)) return;
      keys.add(key);
      setBusyOf({ scope: started, keys: new Set(keys) });
      void call().then((answer) => {
        keys.delete(key);
        if (current.current !== started) return;
        setBusyOf({ scope: started, keys: new Set(keys) });
        if (answer.ok) {
          const { said, ...report } = settle(answer.result);
          setReportOf({ scope: started, report });
          announce(said);
        } else {
          const message = failed(answer.error);
          setReportOf({ scope: started, report: { key, message, failed: true } });
          announce(message);
        }
        reload();
      });
    },
    [announce, reload],
  );

  const read = reads.scope === scope ? reads : { scope };
  const pick = <T>(offered: boolean, value: Read<T> | undefined): Read<T> =>
    !shown || !offered ? OFF : expected === undefined ? NO_GRANT : (value ?? LOADING);
  const status = pick(true, read.status);
  const sessions = pick(support.sessions, read.sessions);
  const pending = pick(support.pending, read.pending);
  const busy = busyOf.scope === scope ? busyOf.keys : NONE;
  const report = reportOf?.scope === scope ? reportOf.report : undefined;

  return useMemo(
    () => ({
      support,
      status,
      sessions,
      pending,
      busy,
      report,
      reload,
      approve: (code, preset, expiry) => {
        if (!bridge || !expected) return;
        const shownCode = formatSignInCode(normalizeSignInCode(code) ?? code);
        const key = signInKey(code);
        act(
          key,
          () => bridge.approve({ ...approveParams(code, preset, expiry, Date.now()), expected }),
          (result) =>
            result.approved
              ? {
                  key,
                  failed: false,
                  message: `Approved ${shownCode}. The browser signs in as ${result.principal} with credential ${result.credentialId}, which ends ${new Date(result.expiresAt).toLocaleString()}.`,
                  said: `Approved ${shownCode}. The browser is signing in.`,
                }
              : {
                  key,
                  failed: true,
                  message: `No browser waits with ${shownCode} any more: it ended, or was answered elsewhere. Nothing was issued.`,
                  said: `${shownCode} was not approved: no browser waits with it any more.`,
                },
          (error) => refusal(error, "approve"),
        );
      },
      deny: (code) => {
        if (!bridge || !expected) return;
        const shownCode = formatSignInCode(normalizeSignInCode(code) ?? code);
        const key = signInKey(code);
        act(
          key,
          () => bridge.deny({ code, expected }),
          (result) =>
            result.denied
              ? {
                  key,
                  failed: false,
                  message: `Denied ${shownCode}.`,
                  said: `Denied ${shownCode}. That browser is not signed in.`,
                }
              : {
                  key,
                  failed: true,
                  message: `No browser waits with ${shownCode} any more.`,
                  said: `${shownCode} was not denied: no browser waits with it any more.`,
                },
          (error) => refusal(error, "deny"),
        );
      },
      revoke: (id) => {
        if (!bridge || !expected) return;
        const key = sessionKey(id);
        act(
          key,
          () => bridge.revokeSession({ id, expected }),
          (result) =>
            result.revoked
              ? { key, failed: false, message: "Signed out.", said: "The browser session was ended." }
              : {
                  key,
                  failed: true,
                  message: "That session had already ended.",
                  said: "That session had already ended.",
                },
          (error) => refusal(error, "revoke"),
        );
      },
    }),
    [support, status, sessions, pending, busy, report, reload, bridge, expected, act],
  );
}
