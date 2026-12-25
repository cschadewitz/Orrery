/**
 * "Restart daemon now" (#1368). An applied change to `agents`, or to another setting that
 * `docs/configuration-generations.md` lists as restart-required, is saved and applied but not
 * loaded until the daemon starts again. Where the app started the daemon itself, this restarts it
 * and reconnects; for any other daemon it says what to run where that daemon runs.
 *
 * The renderer never decides whether the daemon may be restarted or which one: main does, and it
 * reads the running work itself. When there is any, main answers `confirm` with that work and an
 * opaque token bound to it and to the exact daemon; the confirmation sends back only that token.
 */
import { useEffect, useState, type JSX } from "react";
import type { ConfigGenerationStatus } from "@orrery/protocol";
import type { DaemonRestartState, DaemonRestartWork } from "../../../src/daemon-restart-contract.js";
import { useAnnounce } from "../a11y/announce-context.js";
import { Button, Text } from "../ui/index.js";
import { counted } from "../ui/count.js";
import { resumeOn } from "../chrome/resume-surface.js";

/** How many items the confirmation names; the rest are counted. */
const SHOWN = 10;

/** For a daemon that keeps taking work until it stops (`DaemonRestartState.admitting`). */
export const ADMITTING_NOTE =
  "The server keeps taking new work until its daemon stops, so work that starts in the meantime is interrupted too.";

function workLine(item: DaemonRestartWork): string {
  if (item.kind === "run") return `Run: ${item.label}`;
  return item.live ? `Ask (cancelled by the restart): ${item.label}` : `Ask (stays open): ${item.label}`;
}

/** Whether the applied configuration is loaded now, from the generation the daemon reports. */
function activeLine(generation: ConfigGenerationStatus | undefined): string | undefined {
  if (!generation) return undefined;
  if (generation.state === "active") return "The applied configuration is active.";
  if (generation.state === "restart-required")
    return "The daemon still reports changes waiting for a restart. Read current configuration to check again.";
  return `The daemon reports the saved configuration as ${generation.state}.`;
}

export function DaemonRestartOffer({
  generation,
}: {
  /** The configuration generation the connected daemon reports; drives when the offer appears. */
  generation: ConfigGenerationStatus | undefined;
}): JSX.Element | null {
  const bridge = window.orrery.daemonRestart;
  const [state, setState] = useState<DaemonRestartState | undefined>(() => bridge?.read());
  const announce = useAnnounce();
  useEffect(() => bridge?.subscribe(setState), [bridge]);
  useEffect(() => {
    if (state?.message && state.phase !== "restarting") announce(state.message);
  }, [state?.phase, state?.message, announce]);
  if (!bridge || !state || state.phase === "unavailable") return null;
  const waiting = generation?.state === "restart-required";
  const shown = waiting || ["confirm", "restarting", "restarted", "error"].includes(state.phase);
  if (!shown) return null;
  const busy = state.phase === "restarting";
  const restart = (confirmation?: string) => {
    // The restart reconnects, which remounts the app: land back here to show how it ended.
    resumeOn("config");
    void bridge.restart(confirmation).then((result) => {
      // Only a restart that reconnected remounts the app (possibly after this answer arrives).
      if (!result.ok || result.result.phase !== "restarted") resumeOn(undefined);
      if (!result.ok) announce(result.error.message);
      else setState(result.result);
    });
  };
  const dismiss = () => {
    void bridge.dismiss().then((result) => {
      if (result.ok) setState(result.result);
    });
  };
  const changed = generation?.restartRequired.length ? ` (${generation.restartRequired.join(", ")})` : "";
  return (
    <section className="orrery-config__section" aria-label="Daemon restart" data-daemon-restart={state.phase}>
      <Text style="heading" as="h2">
        Daemon restart
      </Text>
      {waiting && state.phase !== "restarted" && (
        <Text style="body">
          The applied configuration changes settings that load when the daemon starts{changed}. Restart the daemon to
          load them.
        </Text>
      )}
      {state.phase === "ready" && state.admitting && waiting && <Text style="caption">{ADMITTING_NOTE}</Text>}
      {state.phase === "external" && state.command && <Text style="body">{state.command}</Text>}
      {state.phase === "restarting" && (
        <Text style="caption" role="status">
          {state.message ?? "Restarting the daemon"}
        </Text>
      )}
      {state.phase === "restarted" && (
        <>
          <Text style="body" role="status">
            {state.message}
          </Text>
          {activeLine(generation) && <Text style="caption">{activeLine(generation)}</Text>}
        </>
      )}
      {state.phase === "error" && state.message && (
        <Text style="body" role="alert">
          {state.message}
        </Text>
      )}
      {state.phase === "confirm" && state.work && (
        <div role="group" aria-label="Confirm daemon restart">
          <Text style="body">
            {state.work.length === 1
              ? "This work is in progress."
              : `${counted(state.work.length, "item")} are in progress.`}{" "}
            Restarting interrupts it. Runs continue from their logs when the daemon is back. An ask that holds an
            agent&apos;s turn is cancelled, and the agent is told so.
            {state.admitting && ` ${ADMITTING_NOTE}`}
          </Text>
          <ul>
            {state.work.slice(0, SHOWN).map((item) => (
              <li key={item.id}>
                <Text style="caption">{workLine(item)}</Text>
              </li>
            ))}
            {state.work.length > SHOWN && (
              <li>
                <Text style="caption">and {counted(state.work.length - SHOWN, "more item")}</Text>
              </li>
            )}
          </ul>
          <Button tone="primary" size="sm" onClick={() => restart(state.confirmation)}>
            Restart anyway
          </Button>
          <Button tone="ghost" size="sm" onClick={dismiss}>
            Keep running
          </Button>
        </div>
      )}
      {(state.phase === "ready" || state.phase === "restarting" || (state.phase === "error" && !state.held)) &&
        waiting && (
          <Button tone="primary" size="sm" disabled={busy} onClick={() => restart()}>
            {busy ? "Restarting daemon" : "Restart daemon now"}
          </Button>
        )}
      {(state.phase === "restarted" || (state.phase === "error" && !state.held)) && (
        <Button tone="ghost" size="sm" onClick={dismiss}>
          Dismiss
        </Button>
      )}
    </section>
  );
}
