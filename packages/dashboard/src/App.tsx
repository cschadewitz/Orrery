/**
 * The dashboard page (#2009): the controller's state, the route, and the screen for both. Signed
 * out, every route shows sign-in and nothing else, so a back navigation after sign-out shows no
 * data. Signed in, the route names the reads the controller follows (`readsOf`), with the cursors
 * of any list paged past its first page, held here in memory and dropped on a new screen.
 */
import { useCallback, useEffect, useMemo, useRef, useState, type JSX } from "react";
import type { RunStatus } from "@orrery/design";
import type { DashboardClient } from "./client.js";
import { OVERVIEW_READ, readOf, useDashboard, type ReadSpec, type ShownOverview, type SignedIn } from "./controller.js";
import type { OverviewData } from "./read-packet.js";
import { BASE, href, navigate, useRoute, type Route } from "./route.js";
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
import { Connection, ScreenTitle } from "./ui.js";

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
  switch (route.screen) {
    case "overview":
      return [OVERVIEW_READ];
    case "run":
      return [{ kind: "run", runId: route.runId }];
    case "agents":
      return [{ kind: "agents" }];
    case "attention":
      return [{ kind: "attention", cursor: cursor("attention") }];
    case "runs":
      return listsOf(route).map((list) => ({
        kind: "runs",
        status: list.status,
        cursor: cursor(list.id),
      }));
  }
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
  switch (route.screen) {
    case "run":
      return <Run read={readOf(state, { kind: "run", runId: route.runId })} />;
    case "agents":
      return <Agents read={readOf(state, { kind: "agents" })} />;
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
    case "overview":
      break;
  }
  const overview = readOf(state, OVERVIEW_READ);
  const reach = <SessionCard session={state.session} principal={state.who.principal} />;
  if (overview.shown) return <Overview overview={overview.shown as ShownOverview}>{reach}</Overview>;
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
  const key = `${state.phase}:${route.screen === "run" ? where : route.screen}`;
  useEffect(() => {
    if (main.current !== undefined && main.current !== key && state.phase === "signed-in")
      document.getElementById("main")?.focus();
    main.current = key;
  }, [key, state.phase]);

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
          />
        )}
      </Shell>
    );

  const overview = readOf(state, OVERVIEW_READ).shown?.data as OverviewData | undefined;
  const shownAny = reads.some((spec) => readOf(state, spec as never).shown);
  return (
    <Shell
      source={source}
      announcement={announcement}
      signedIn={{
        route,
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
