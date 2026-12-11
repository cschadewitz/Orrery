/**
 * The dashboard page (#2009): the controller's state, the route, and the screen for both. Signed
 * out, every route shows sign-in and nothing else, so a back navigation after sign-out shows no
 * data.
 */
import { useEffect, useRef, type JSX } from "react";
import type { DashboardClient } from "./client.js";
import { useDashboard, type DashboardState } from "./controller.js";
import { BASE, navigate, useRoute, type Route } from "./route.js";
import { NotYet } from "./screens/not-yet.js";
import { Overview } from "./screens/overview.js";
import { SessionCard } from "./screens/session.js";
import { errorText, NOTICES, SignIn } from "./screens/sign-in.js";
import { Shell } from "./Shell.js";
import type { DashboardSource } from "./source.js";
import { Connection, ScreenTitle } from "./ui.js";

function Screen({ state, route }: { state: Extract<DashboardState, { phase: "signed-in" }>; route: Route }) {
  if (route.screen !== "overview") return <NotYet route={route} />;
  const reach = <SessionCard session={state.session} principal={state.who.principal} />;
  if (state.overview)
    return (
      <div className={state.link === "live" ? undefined : "orrery-stale-value"}>
        <Overview overview={state.overview}>{reach}</Overview>
      </div>
    );
  return (
    <>
      <ScreenTitle>Overview</ScreenTitle>
      <p className="orrery-text-body">
        {state.problem
          ? `Nothing is shown: the daemon's answer was refused (${state.problem}).`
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
  const { state, announcement, signIn, signOut } = useDashboard(client);
  const route = useRoute();
  const main = useRef<string | undefined>(undefined);

  // A move to another screen takes focus to the new screen's content, as a page load would.
  const key = `${state.phase}:${route.screen}`;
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
          />
        )}
      </Shell>
    );

  return (
    <Shell
      source={source}
      announcement={announcement}
      signedIn={{
        route,
        daemonName: state.overview?.data.daemon.name,
        connection: <Connection link={state.link} lastHeard={state.lastHeard} />,
        onSignOut: () => {
          void signOut();
          navigate(BASE, true);
        },
      }}
    >
      {state.link !== "live" && state.overview && (
        <p className="orrery-banner orrery-banner--stale orrery-text-label">
          Not current: this is what the daemon last said.
        </p>
      )}
      <Screen state={state} route={route} />
    </Shell>
  );
}
