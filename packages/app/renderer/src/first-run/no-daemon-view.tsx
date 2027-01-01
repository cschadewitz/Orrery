/**
 * The first screen with no daemon behind it. In the desktop app the daemon is the app's own, started for
 * the workspace chosen in Project setup, so "run orrery serve" is the wrong advice there (#1109, #1192).
 * This reads Project setup's status and says why the workspace did not open and where to fix it. Without
 * the setup bridge, or against a daemon named by ORRERY_DAEMON_URL, it keeps the command-line advice.
 *
 * An app pointed at a saved remote daemon says which one it cannot reach, why, and whether it is still
 * trying (#2679): setting up a local project is not the way back to that one.
 */
import { useEffect, useState, type JSX } from "react";
import type { FirstRunStatus } from "../../../src/first-run-contract.js";
import type { DaemonTargetSnapshot } from "../../../src/daemon-connection.js";
import { useDaemonTarget } from "../chrome/use-daemon-target.js";
import { StateView } from "../ui/index.js";

const SERVE = "Start one with orrery serve, then try again.";

/** What the first screen says for a Project setup state. Exported for tests. */
export function noDaemonReason(status: FirstRunStatus): string {
  switch (status.state) {
    case "selection-required":
      return status.changedConfiguration
        ? status.reason
        : "Set up a project in Settings. The app then starts its own local daemon for it.";
    case "prepared":
      return "The app's local daemon for this workspace is not running. In Settings, under Project setup, choose Connect selected local workspace.";
    case "recovery":
      return "The last session for this workspace needs recovery before it reopens. Open Settings and review it under Project setup.";
    case "review":
    case "configuration-review":
      return "Finish project setup in Settings.";
  }
}

/** What the first screen says about a saved remote daemon; undefined when the app is not set to one. */
export function unreachedRemote(
  target: DaemonTargetSnapshot | undefined,
  authorized: boolean,
): { title: string; body: string } | undefined {
  if (target?.unreached) {
    const { name, destination, reason, retrying } = target.unreached;
    return {
      title: `Not connected to ${name}`,
      body: `${destination ? `${destination}: ` : ""}${reason}${retrying ? " Orrery keeps trying, and connects when it answers." : ""}`,
    };
  }
  if (target?.source !== "saved" || (!target.profile && !target.url)) return undefined;
  const where = target.profile ? `${target.profile.name} (${target.profile.destination})` : target.url;
  return authorized
    ? {
        title: `Not connected to ${target.profile?.name ?? "the saved daemon"}`,
        body: `The app is set to ${where}, which is not answering. If it does not come back by itself, connect to it again.`,
      }
    : {
        title: `Not signed in to ${target.profile?.name ?? "the saved daemon"}`,
        body: `The app is set to ${where}, which does not accept the app's sign-in. Connect to it again to sign in.`,
      };
}

export function NoDaemonView({
  title,
  onRetry,
  onOpenConfig,
}: {
  title: string;
  onRetry: () => void;
  onOpenConfig?: () => void;
}): JSX.Element {
  const bridge = window.orrery.firstRun;
  const external = window.orrery.workspace.read().source === "env";
  const [status, setStatus] = useState<FirstRunStatus>();
  const remote = unreachedRemote(useDaemonTarget(), window.orrery.connection.read().authority !== undefined);
  useEffect(() => {
    if (!bridge || external) return;
    let alive = true;
    bridge.status().then(
      (result) => {
        if (alive && result.ok) setStatus(result.result);
      },
      () => undefined,
    );
    return () => {
      alive = false;
    };
  }, [bridge, external]);
  if (remote)
    return (
      <StateView
        kind="disconnected"
        {...remote}
        action={{ label: "Connect to a daemon…", onClick: () => window.orrery.daemonConnection?.show() }}
      />
    );
  if (!bridge || external)
    return (
      <StateView kind="disconnected" title={title} body={SERVE} action={{ label: "Try again", onClick: onRetry }} />
    );
  return (
    <StateView
      kind="disconnected"
      title={status?.state === "selection-required" && status.changedConfiguration ? "Workspace did not reopen" : title}
      body={status ? noDaemonReason(status) : "Open Settings to set up or reopen a workspace."}
      action={
        onOpenConfig ? { label: "Open Settings", onClick: onOpenConfig } : { label: "Try again", onClick: onRetry }
      }
    />
  );
}
