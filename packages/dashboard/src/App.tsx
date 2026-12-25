/**
 * The dashboard page (#2009): the controller's state, the route, and the screen for both. Signed
 * out, every route shows sign-in and nothing else, so a back navigation after sign-out shows no
 * data. Signed in, the route names the reads the controller follows (`readsOf`), with the cursors
 * of any list paged past its first page, held here in memory and dropped on a new screen.
 *
 * On a hub (#2013) the Fleet screen is where a sign-in lands, and the row screens show one daemon
 * at a time (`OnDaemon`, the `DaemonLine`). On a daemon that is not a hub none of that is drawn.
 */
import { useCallback, useEffect, useMemo, useRef, useState, type JSX } from "react";
import type { RunStatus } from "@orrery/design";
import type { DashboardClient } from "./client.js";
import { OVERVIEW_READ, readOf, useDashboard, type ReadSpec, type SignedIn } from "./controller.js";
import { BASE, href, navigate, useRoute, type Route } from "./route.js";
import { DaemonLine } from "./screens/daemon.js";
import { Fleet } from "./screens/fleet.js";
import { Agents } from "./screens/agents.js";
import { Attention } from "./screens/attention.js";
import { Overview } from "./screens/overview.js";
import type { Paging } from "./screens/paging.js";
import { Run } from "./screens/run.js";
import { ACTIVE_STATUSES, FINISHED_STATUSES, Runs } from "./screens/runs.js";
import { SessionCard } from "./screens/session.js";
import { askingText, errorText, NOTICES, SignIn } from "./screens/sign-in.js";
import { Shell } from "./Shell.js";
import type { DashboardSource } from "./source.js";
import { Connection, OnDaemon, ScreenTitle } from "./ui.js";

/** The lists a route shows, each with its id, its title and the status filter the daemon applies. */
function listsOf(route: Route): { id: string; title: string; status?: RunStatus[] }[] {
  if (route.screen === "attention") return [{ id: "attention", title: "Waiting on a person" }];
  if (route.screen !== "runs") return [];
  if (route.status) return [{ id: `runs-${route.status}`, title: "Runs", status: [route.status] }];
  return [
    { id: "runs-active", title: "Active", status: [...ACTIVE_STATUSES] },
    { id: "runs-finished", title: "Recent", status: [...FINISHED_STATUSES] },
  ];
}

/** The reads a route shows, given the cursors of the pages before the ones shown. */
function readsOf(route: Route, pages: Readonly<Record<string, readonly string[]>>): ReadSpec[] {
  const cursor = (id: string) => pages[id]?.at(-1);
  const daemon = "daemon" in route ? route.daemon : undefined;
  switch (route.screen) {
    case "overview":
      return [OVERVIEW_READ];
    case "fleet":
      return [OVERVIEW_READ, { kind: "fleet" }];
    case "run":
      return [
        { kind: "run", runId: route.runId, daemon },
        { kind: "files", runId: route.runId, daemon },
      ];
    case "agents":
      return [{ kind: "agents", daemon }];
    case "attention":
      return [{ kind: "attention", cursor: cursor("attention"), daemon }];
    case "runs":
      return listsOf(route).map((list) => ({
        kind: "runs",
        status: list.status,
        cursor: cursor(list.id),
        daemon,
      }));
  }
}

/** A screen of the hub's member `daemon`, on a daemon that is not a hub: none of it is drawn. */
function NotAHub(): JSX.Element {
  return (
    <>
      <ScreenTitle>Not a hub</ScreenTitle>
      <p className="orrery-text-body">This daemon reads no other daemons, so it shows only its own.</p>
    </>
  );
}

function Screen({
  state,
  route,
  reads,
  paging,
}: {
  state: SignedIn;
  route: Route;
  reads: readonly ReadSpec[];
  paging: (id: string) => Paging;
}) {
  const hub = state.session.data.role === "hub";
  if (route.screen === "fleet")
    return (
      <Fleet
        hub={hub}
        overview={readOf(state, OVERVIEW_READ)}
        fleet={readOf(state, { kind: "fleet" })}
        link={state.link}
      />
    );
  if (route.screen === "overview") return <OverviewScreen state={state} />;
  const daemon = route.daemon;
  if (daemon !== undefined && !hub) return <NotAHub />;
  const member = readOf(state, reads[0] as never).shown?.member;
  return (
    <OnDaemon.Provider value={daemon}>
      {hub && <DaemonLine route={route} member={member} />}
      <RowScreen state={state} route={route} reads={reads} paging={paging} />
    </OnDaemon.Provider>
  );
}

function RowScreen({
  state,
  route,
  reads,
  paging,
}: {
  state: SignedIn;
  route: Extract<Route, { screen: "runs" | "run" | "attention" | "agents" }>;
  reads: readonly ReadSpec[];
  paging: (id: string) => Paging;
}) {
  switch (route.screen) {
    case "run":
      return (
        <Run
          read={readOf(state, reads[0] as Extract<ReadSpec, { kind: "run" }>)}
          // Only where the daemon says it lists them (#2547); without, the page has no such section.
          files={state.session.data.files && readOf(state, reads[1] as Extract<ReadSpec, { kind: "files" }>)}
        />
      );
    case "agents":
      return <Agents read={readOf(state, reads[0] as Extract<ReadSpec, { kind: "agents" }>)} />;
    case "attention":
      return (
        <Attention
          read={readOf(state, reads[0] as Extract<ReadSpec, { kind: "attention" }>)}
          paging={paging("attention")}
        />
      );
    case "runs":
      return (
        <Runs
          status={route.status}
          lists={listsOf(route).map((list, i) => ({
            id: list.id,
            title: list.title,
            read: readOf(state, reads[i] as Extract<ReadSpec, { kind: "runs" }>),
            paging: paging(list.id),
          }))}
        />
      );
  }
}

function OverviewScreen({ state }: { state: SignedIn }) {
  const overview = readOf(state, OVERVIEW_READ);
  const reach = <SessionCard session={state.session} principal={state.who.principal} />;
  if (overview.shown) return <Overview overview={overview.shown}>{reach}</Overview>;
  return (
    <>
      <ScreenTitle>Overview</ScreenTitle>
      <p className="orrery-text-body">
        {overview.problem
          ? `Nothing is shown: the daemon's answer was refused (${overview.problem}).`
          : "Reading the overview."}
      </p>
      <div className="orrery-dash-grid">{reach}</div>
    </>
  );
}

export function App({
  client,
  source,
  host,
}: {
  client: DashboardClient;
  source: DashboardSource;
  host: string;
}): JSX.Element {
  const route = useRoute();
  // A route read from the history always has a path; `BASE` only satisfies the type.
  const where = href(route) ?? BASE;
  // The cursors of the pages before the ones shown, by list; a new screen starts at page one.
  const [paged, setPaged] = useState<{ where: string; pages: Record<string, string[]> }>({ where, pages: {} });
  const pages = paged.where === where ? paged.pages : {};
  const reads = useMemo(() => readsOf(route, pages), [route, pages]);
  const { state, announcement, signIn, signOut, askOwner, cancelAsk } = useDashboard(client, reads);
  const main = useRef<string | undefined>(undefined);
  const turn = useCallback(
    (id: string, change: (stack: string[]) => string[]) =>
      setPaged((p) => {
        const base = p.where === where ? p.pages : {};
        const before = base[id] ?? [];
        const after = change(before);
        return after === before && p.where === where ? p : { where, pages: { ...base, [id]: after } };
      }),
    [where],
  );
  const paging = useCallback(
    (id: string): Paging => {
      const stack = pages[id] ?? [];
      return {
        page: stack.length,
        newer: stack.length ? () => turn(id, (s) => s.slice(0, -1)) : undefined,
        older: (cursor) => turn(id, (s) => [...s, cursor]),
        restart: () => turn(id, (s) => (s.length ? [] : s)),
      };
    },
    [pages, turn],
  );

  // A move to another screen takes focus to the new screen's content, as a page load would.
  // Another daemon's screen is another screen too; a status filter is not. A sign-in counts (the
  // form it leaves is gone), but a session restored as the page loads does not, nor does the hub's
  // own move from the root to the Fleet that follows it: focus stays where the browser put it, so
  // the first Tab still reaches the skip link.
  const key = `${state.phase}:${where.split("?")[0]}`;
  /** Set while the page is still loading: a restored session and the hub's landing move. */
  const loading = useRef(false);
  useEffect(() => {
    const before = main.current;
    main.current = key;
    if (before === undefined || before === key || state.phase !== "signed-in") return;
    if (before.startsWith("starting:")) {
      loading.current = true;
      return;
    }
    if (loading.current) {
      loading.current = false;
      return;
    }
    document.getElementById("main")?.focus();
  }, [key, state.phase]);

  // A hub's landing page is the Fleet (#2013): a sign-in that arrives at the root goes there once.
  const hub = state.phase === "signed-in" && state.session.data.role === "hub";
  const landed = useRef(false);
  useEffect(() => {
    if (state.phase !== "signed-in") {
      landed.current = false;
      return;
    }
    if (landed.current) return;
    landed.current = true;
    if (hub && route.screen === "overview" && location.pathname === BASE) navigate(href({ screen: "fleet" }), true);
    // No landing move: whatever the user does next is theirs, and takes focus as usual.
    else loading.current = false;
  }, [state.phase, hub, route.screen]);

  if (state.phase !== "signed-in")
    return (
      <Shell
        source={source}
        announcement={
          state.phase === "signed-out" && state.error
            ? errorText(state.error)
            : state.phase === "signed-out" && state.asking
              ? askingText(state.asking)
              : state.phase === "signed-out" && state.notice
                ? NOTICES[state.notice]
                : ""
        }
      >
        {state.phase === "starting" ? (
          <p className="orrery-text-body">Checking for a session.</p>
        ) : (
          <SignIn
            host={host}
            notice={state.notice}
            error={state.error}
            busy={state.busy}
            onSignIn={(c) => void signIn(c)}
            asking={state.asking}
            onAsk={askOwner ? () => void askOwner() : undefined}
            onCancelAsk={cancelAsk}
            onRetrySignOut={() => void signOut()}
          />
        )}
      </Shell>
    );

  const overview = readOf(state, OVERVIEW_READ).shown?.data;
  const shownAny = reads.some((spec) => readOf(state, spec as never).shown);
  return (
    <Shell
      source={source}
      announcement={announcement}
      signedIn={{
        route,
        hub,
        daemonName: overview?.daemon.name,
        connection: <Connection link={state.link} lastHeard={state.lastHeard} />,
        onSignOut: () => {
          void signOut();
          navigate(BASE, true);
        },
      }}
    >
      {state.link !== "live" && shownAny && (
        <p className="orrery-banner orrery-banner--stale orrery-text-label">
          Not current: this is what the daemon last said.
        </p>
      )}
      <div className={state.link === "live" ? undefined : "orrery-stale-value"}>
        <Screen state={state} route={route} reads={reads} paging={paging} />
      </div>
    </Shell>
  );
}
