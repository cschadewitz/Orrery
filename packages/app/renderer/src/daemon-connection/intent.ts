/**
 * What the next opening of the connection dialog is for (#1233). The dialog is shown through
 * the main process (`daemonConnection.show()`), which carries no arguments; a surface in this
 * window that opens it for one purpose, such as Machines' "Add a machine", says so here first,
 * and the boundary takes it once, when the dialog opens.
 */
import type { DaemonConnectionBridge } from "../../../src/daemon-connection.js";

export type ConnectionIntent = "add-machine";

let pending: ConnectionIntent | undefined;

/** Open the connection dialog straight into adding a machine. */
export function showAddMachine(bridge: Pick<DaemonConnectionBridge, "show">): void {
  pending = "add-machine";
  bridge.show();
}

/** The intent of the opening that is happening now, once; undefined for a plain opening. */
export function takeConnectionIntent(): ConnectionIntent | undefined {
  const intent = pending;
  pending = undefined;
  return intent;
}
