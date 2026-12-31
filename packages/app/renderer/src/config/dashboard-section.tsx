/**
 * Settings › Dashboard (#2018, experimental flag `daemon-dashboard`): whether the daemon serves its
 * browser dashboard and where, the browser sessions open on it, and the browsers waiting for
 * approve-in-app sign-in, each with its code, where it arrived from and when it ends, and
 * **Approve** or **Deny**.
 *
 * Shown only by a daemon whose `hello.methods` lists `dashboard.status`, which it does only with
 * the flag on; each part beneath it only where its own method is listed. The waiting list is
 * read again when the daemon pushes `dashboard.signin.changed` (protocol 2.106), never on a
 * timer. The code on screen came from the read, never from the push, which carries none.
 *
 * Approving issues a read-only credential for that browser alone; the app never sees its token.
 * The daemon decides who may: an app whose credential lacks `permissions.grant` is refused
 * (`AUTH_FORBIDDEN`), and the row says so in words.
 *
 * **Sign out confirms on the row** (RULES.md 17): Keep first and focused, ✕ Confirm sign out in the
 * danger tone, and what it does on the row's second line (#2017). Each address has a Copy.
 */
import { useId, useMemo, useRef, useState, type JSX } from "react";
import { CHROME_GLYPHS } from "@orrery/design";
import type {
  DashboardStatusResult,
  DashboardSessionRow,
  DashboardSignInPreset,
  DashboardSignInRequest,
} from "@orrery/protocol";
import { useAnnounce } from "../a11y/announce-context.js";
import { useConnection, useWritability } from "../chrome/use-connection.js";
import { Button, Chip, Text, Time, counted, textClass, useRowAsk } from "../ui/index.js";
import { useTick } from "../ui/ticker.js";
import { EXPIRY_CHOICES, PRESET_CHOICES, ended, listenerWords, type ExpiryChoice } from "./dashboard-model.js";
import { sessionKey, signInKey, useDashboard, type Dashboard, type Read } from "./use-dashboard.js";
import { useLeavingFocus, useListFocus } from "./use-list-focus.js";

/** What a read says while it has no answer: nothing when it is not offered. */
function Pending<T>({ read, what }: { read: Read<T>; what: string }): JSX.Element | null {
  if (read.phase === "loading")
    return (
      <Text style="caption" className="orrery-config__none">
        Reading {what}…
      </Text>
    );
  if (read.phase === "error")
    return (
      <Text style="caption" className="orrery-config__remote-error" data-dashboard-error="">
        {read.message}
      </Text>
    );
  return null;
}

/** What the last act came to, in words. */
function ReportLine({ report }: { report: NonNullable<Dashboard["report"]> }): JSX.Element {
  return (
    <Text
      style="caption"
      as="p"
      className={report.failed ? "orrery-config__remote-error" : undefined}
      data-dashboard-report={report.failed ? "failed" : "ok"}
    >
      {report.message}
    </Text>
  );
}

/** The report of the last act, on the row it was about. */
function Report({ dashboard, rowKey }: { dashboard: Dashboard; rowKey: string }): JSX.Element | null {
  return dashboard.report?.key === rowKey ? <ReportLine report={dashboard.report} /> : null;
}

/** The last act's report once its row has left the list `keys` names, under that list. */
function OrphanedReport({
  dashboard,
  prefix,
  keys,
}: {
  dashboard: Dashboard;
  prefix: "signin:" | "session:";
  keys: readonly string[];
}): JSX.Element | null {
  const report = dashboard.report;
  return report?.key.startsWith(prefix) && !keys.includes(report.key) ? <ReportLine report={report} /> : null;
}

function SignInRow({
  request,
  dashboard,
  now,
  live,
  onLeaveHoldingFocus,
}: {
  request: DashboardSignInRequest;
  dashboard: Dashboard;
  now: number;
  live: boolean;
  onLeaveHoldingFocus: (key: string) => void;
}): JSX.Element {
  const key = signInKey(request.code);
  const [preset, setPreset] = useState<DashboardSignInPreset>("dashboard");
  const [expiry, setExpiry] = useState<ExpiryChoice>("default");
  const writability = useWritability();
  const row = useRef<HTMLLIElement>(null);
  useLeavingFocus(row, key, onLeaveHoldingFocus);
  const gone = ended(request.expiresAt, now);
  const busy = dashboard.busy.has(key);
  const reason = !writability.can ? writability.reason : gone ? "This request has ended." : undefined;
  const label = `Sign-in request ${request.code}`;
  return (
    <li
      ref={row}
      className="orrery-config__remote"
      aria-label={label}
      data-signin={request.code}
      data-signin-state={gone ? "ended" : "waiting"}
    >
      <div className="orrery-config__layer-head">
        <span className={`orrery-config__signin-code ${textClass("mono-strong")}`}>{request.code}</span>
        <Chip>{gone ? "ended" : "waiting"}</Chip>
      </div>
      <Text style="caption">
        From {listenerWords(request.listener)}
        {request.remote !== undefined ? `, address ${request.remote}` : ", no client address"}. Asked{" "}
        <Time at={new Date(request.createdAt)} show={live ? "relative" : "absolute"} />; {gone ? "ended " : "ends "}
        <Time at={new Date(request.expiresAt)} show="absolute" />.
      </Text>
      <Text style="caption">
        Approve only a code you can see on the browser you mean to let in. It gets a read-only credential of its own.
      </Text>
      {dashboard.support.approve && !gone && (
        <fieldset className="orrery-config__remote-source" disabled={busy}>
          <legend className={textClass("label")}>Access</legend>
          {PRESET_CHOICES.map((choice) => (
            <label key={choice.id} className={`orrery-config__remote-check ${textClass("body")}`}>
              <input
                type="radio"
                name={`${key}-preset`}
                checked={preset === choice.id}
                onChange={() => setPreset(choice.id)}
              />
              {choice.label}: {choice.detail}
            </label>
          ))}
          <label className={`orrery-config__remote-check ${textClass("body")}`}>
            Ends after
            <select
              className={textClass("body")}
              value={expiry}
              onChange={(event) => setExpiry(event.target.value as ExpiryChoice)}
            >
              {EXPIRY_CHOICES.map((choice) => (
                <option key={choice.id} value={choice.id}>
                  {choice.label}
                </option>
              ))}
            </select>
          </label>
        </fieldset>
      )}
      <Report dashboard={dashboard} rowKey={key} />
      {(dashboard.support.approve || dashboard.support.deny) && (
        <div className="orrery-config__remote-actions">
          {dashboard.support.approve && (
            <Button
              tone="primary"
              size="sm"
              data-signin-action="approve"
              aria-label={`Approve ${request.code}`}
              disabled={busy || reason !== undefined}
              {...(reason ? { disabledReason: reason } : {})}
              onClick={() => dashboard.approve(request.code, preset, expiry)}
            >
              {busy ? "Working" : "Approve"}
            </Button>
          )}
          {dashboard.support.deny && (
            <Button
              tone="ghost"
              size="sm"
              data-signin-action="deny"
              aria-label={`Deny ${request.code}`}
              disabled={busy || !writability.can}
              {...(!writability.can && writability.reason ? { disabledReason: writability.reason } : {})}
              onClick={() => dashboard.deny(request.code)}
            >
              Deny
            </Button>
          )}
        </div>
      )}
    </li>
  );
}

function SessionRow({
  session,
  dashboard,
  onLeaveHoldingFocus,
}: {
  session: DashboardSessionRow;
  dashboard: Dashboard;
  onLeaveHoldingFocus: (key: string) => void;
}): JSX.Element {
  const key = sessionKey(session.id);
  const writability = useWritability();
  const consequence = useId();
  const [armed, setArmed] = useState(false);
  const busy = dashboard.busy.has(key);
  const asking = armed && dashboard.support.revoke && writability.can && !busy;
  const { element, disarm, onBlur } = useRowAsk("dashboard-sign-out", asking, () => setArmed(false));
  useLeavingFocus(element, key, onLeaveHoldingFocus);
  return (
    <li
      ref={element}
      className={`orrery-config__remote${asking ? " orrery-config__remote--armed" : ""}`}
      onBlur={onBlur}
      data-dashboard-session={session.id}
    >
      <div className="orrery-config__layer-head">
        <Text style="label-strong">{session.principal}</Text>
        <Chip>{listenerWords(session.listener)}</Chip>
      </div>
      <span className={`orrery-config__path ${textClass("mono-id")}`}>
        credential {session.credentialId}
        {session.remote !== undefined ? ` · ${session.remote}` : ""}
      </span>
      {asking ? (
        <Text style="caption" id={consequence}>
          This signs that browser out. Its credential is not revoked, so it can sign in again with it.
        </Text>
      ) : (
        <Text style="caption">
          Last seen <Time at={new Date(session.lastSeenAt)} show="absolute" />; ends{" "}
          <Time at={new Date(session.expiresAt)} show="absolute" />.
        </Text>
      )}
      <Report dashboard={dashboard} rowKey={key} />
      {dashboard.support.revoke &&
        (asking ? (
          <div
            role="group"
            className="orrery-config__remote-actions"
            aria-label={`Sign out ${session.principal}?`}
            aria-describedby={consequence}
          >
            <Button size="sm" data-row-keep="" onClick={() => disarm(true)}>
              Keep
            </Button>
            <Button
              tone="danger"
              size="sm"
              aria-label={`Confirm sign out of ${session.principal}`}
              aria-describedby={consequence}
              onClick={() => {
                disarm(true);
                dashboard.revoke(session.id);
              }}
            >
              <span aria-hidden="true">{CHROME_GLYPHS.danger}</span> Confirm sign out
            </Button>
          </div>
        ) : (
          <div className="orrery-config__remote-actions">
            <Button
              tone="ghost"
              size="sm"
              data-row-ask=""
              aria-label={`Sign out ${session.principal}`}
              disabled={busy || !writability.can}
              {...(!writability.can && writability.reason ? { disabledReason: writability.reason } : {})}
              onClick={() => setArmed(true)}
            >
              Sign out
            </Button>
          </div>
        ))}
    </li>
  );
}

/** One address the dashboard is served at, with a copy of the address itself. */
function ListenerRow({ listener }: { listener: DashboardStatusResult["listeners"][number] }): JSX.Element {
  const announce = useAnnounce();
  // The address the clipboard took, not that it took one: a refresh can change the row's address.
  const [copied, setCopied] = useState<string | undefined>(undefined);
  const words = listenerWords(listener.name);
  // Copied is said only once the clipboard took it; a refusal (or no clipboard) is said too.
  const copy = async () => {
    const { url } = listener;
    const took = await Promise.resolve(navigator.clipboard?.writeText(url).then(() => true)).catch(() => false);
    setCopied(took === true ? url : undefined);
    announce(took === true ? `Copied the address on ${words}.` : "The address was not copied.");
  };
  return (
    <li className="orrery-config__remote" data-dashboard-listener={listener.name}>
      <Text style="label-strong">On {words}</Text>
      <span className={`orrery-config__path ${textClass("mono-id")}`}>{listener.url}</span>
      {listener.fingerprint !== undefined && (
        <span className={`orrery-config__path ${textClass("mono-id")}`}>certificate {listener.fingerprint}</span>
      )}
      <div className="orrery-config__remote-actions">
        <Button tone="ghost" size="sm" aria-label={`Copy the address on ${words}`} onClick={() => void copy()}>
          {copied === listener.url ? "Copied" : "Copy address"}
        </Button>
      </div>
    </li>
  );
}

function SignIns({ dashboard, live }: { dashboard: Dashboard; live: boolean }): JSX.Element | null {
  const read = dashboard.pending;
  const requests = useMemo(() => (read.phase === "ready" ? read.value.requests : []), [read]);
  // This computer's 1 Hz clock, only while something waits: it is what turns a row to "ended"
  // before the daemon's push arrives. It asks the daemon nothing.
  const now = useTick(requests.length > 0);
  const keys = useMemo(() => requests.map((request) => signInKey(request.code)), [requests]);
  const { section, list, onLeaveHoldingFocus } = useListFocus(keys);
  if (read.phase === "off") return null;
  return (
    <div ref={section} tabIndex={-1} role="group" aria-label="Browsers waiting to sign in" data-dashboard-signins="">
      <Text style="label-strong" as="h3">
        Browsers waiting to sign in
      </Text>
      <Pending read={read} what="the waiting browsers" />
      {read.phase === "ready" &&
        (requests.length === 0 ? (
          <Text style="caption" className="orrery-config__none">
            No browser is waiting. On the dashboard&apos;s sign-in page, Ask the owner shows a code that appears here.
          </Text>
        ) : (
          <ul ref={list} className="orrery-config__remotes" aria-label="Waiting sign-in requests">
            {requests.map((request) => (
              <SignInRow
                key={signInKey(request.code)}
                request={request}
                dashboard={dashboard}
                now={now}
                live={live}
                onLeaveHoldingFocus={onLeaveHoldingFocus}
              />
            ))}
          </ul>
        ))}
      <OrphanedReport dashboard={dashboard} prefix="signin:" keys={keys} />
    </div>
  );
}

function Sessions({ dashboard }: { dashboard: Dashboard }): JSX.Element | null {
  const read = dashboard.sessions;
  const sessions = useMemo(() => (read.phase === "ready" ? read.value.sessions : []), [read]);
  const keys = useMemo(() => sessions.map((session) => sessionKey(session.id)), [sessions]);
  const { section, list, onLeaveHoldingFocus } = useListFocus(keys);
  if (read.phase === "off") return null;
  const count = dashboard.status.phase === "ready" ? dashboard.status.value.sessions : undefined;
  return (
    <div ref={section} tabIndex={-1} role="group" aria-label="Open browser sessions">
      <Text style="label-strong" as="h3">
        Open browser sessions
        {count !== undefined ? ` (${count.open} of ${count.max})` : ""}
      </Text>
      <Pending read={read} what="the sessions" />
      {read.phase === "ready" &&
        (sessions.length === 0 ? (
          <Text style="caption" as="p" className="orrery-config__none">
            No browser is signed in.
          </Text>
        ) : (
          <ul ref={list} className="orrery-config__remotes" aria-label={counted(sessions.length, "open session")}>
            {sessions.map((session) => (
              <SessionRow
                key={session.id}
                session={session}
                dashboard={dashboard}
                onLeaveHoldingFocus={onLeaveHoldingFocus}
              />
            ))}
          </ul>
        ))}
      <OrphanedReport dashboard={dashboard} prefix="session:" keys={keys} />
    </div>
  );
}

export function DashboardSection(): JSX.Element | null {
  const dashboard = useDashboard();
  const connection = useConnection();
  if (dashboard.status.phase === "off") return null;
  const status = dashboard.status.phase === "ready" ? dashboard.status.value : undefined;
  const live = connection.state === "live";
  return (
    <section className="orrery-config__section" aria-label="Dashboard" data-dashboard="">
      <div className="orrery-config__layer-head">
        <Text style="heading" as="h2">
          Dashboard
        </Text>
        <Button tone="ghost" size="sm" onClick={dashboard.reload}>
          Refresh
        </Button>
      </div>
      <Text style="caption">
        The daemon&apos;s read-only browser dashboard (experimental). A browser signs in with a credential, or asks you
        to approve it here.
      </Text>
      <Pending read={dashboard.status} what="the dashboard" />
      {status !== undefined &&
        (status.served ? (
          <ul className="orrery-config__remotes" aria-label="Where the dashboard is served">
            {status.listeners.map((listener) => (
              <ListenerRow key={listener.name} listener={listener} />
            ))}
          </ul>
        ) : (
          <Text style="caption" className="orrery-config__none">
            Not served. To turn it on, start the daemon with{" "}
            <span className={textClass("mono-id")}>orrery serve --dashboard</span>.
          </Text>
        ))}
      <SignIns dashboard={dashboard} live={live} />
      <Sessions dashboard={dashboard} />
    </section>
  );
}
