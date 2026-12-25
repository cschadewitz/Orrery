/**
 * The window in which the app updates itself. A daemon holds a place in it for as long as it lives, and while
 * the window is closed none may start. The app does here what it does before it puts another version in place.
 */
import { mkdirSync, rmSync } from "node:fs";
import { join } from "node:path";
import { ClosedUpdateWindow, provisionUpdateWindow } from "../../../../packages/protocol/dist/update-window.js";
import { needsOtherThanMac, needsPosix } from "../systems.mjs";
import { clearDeadWriters, patient, soon, steady } from "../../mixed/hands.mjs";
import { prepare as gated } from "./work.mjs";

export const about = "daemons that start, work and end while the app opens and closes its update window";
export const prepare = gated;

const candidate = "0".repeat(64);

export async function session({ workspace, home, transcript, record, start, attempt, cli }) {
  needsPosix("only the app for macOS provisions such a window");
  needsOtherThanMac("diskutil, which provisions the window there, knows only a volume's own folder");
  steady(transcript);
  const control = join(home, "update-window");
  mkdirSync(control, { mode: 0o700 });
  // A place is a port, and any connection may have had one of them: the system keeps it for a minute after that.
  const patience = 90_000;
  const opened = () =>
    provisionUpdateWindow(control, [workspace]).then(
      () => true,
      (error) => {
        if (error.code !== "EADDRINUSE") throw error;
      },
    );
  await soon("the window", opened, patience);
  const window = new ClosedUpdateWindow(control);
  const everyPlace = () => soon("every daemon gone from the window", () => window.capture(), patience);
  const reopen = async () => {
    window.setPhase("restoring");
    window.setPhase("restored");
    window.reopen();
    await window.detach();
  };

  // Two are in it. It cannot be closed over either, whether the other one is told to stop or dies.
  const first = await start();
  const second = await start();
  window.closeAdmission(candidate);
  record("closed over two", await window.capture());
  await attempt("serve while the window is closing", []);
  await cli(["runs"]);
  await first.stop("SIGKILL");
  record("closed over one", await window.capture());
  const greet = { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" };
  await second.call("runs.list", { limit: 1 });
  await second.call("claims.release", { workItemId: "none" });
  window.beginStop();
  for (const [method, params] of [
    ["hello", greet],
    ["runs.list", { limit: 1 }],
    ["claims.release", { workItemId: "none" }],
  ])
    await second.call(method, params);
  await second.stop();
  await everyPlace();
  await attempt("serve while the window is closed", []);
  await reopen();

  // What is at work when it begins to close may end. Nothing new begins, and in the end nothing goes on.
  const worker = patient(await start());
  const { call, until } = worker;
  const admission = (slug) => ({
    workflowId: "compare",
    vars: { topic: { slug, title: `the ${slug} one` } },
    idempotencyKey: slug,
  });
  const gate = async (slug) => {
    const { runId } = await worker.must("runs.admit", admission(slug));
    const { result } = await until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
    return { runId, requestId: result.inputs[0].id };
  };
  const ending = await gate("ending");
  const waiting = await gate("waiting");
  window.closeAdmission(candidate);
  await call("runs.admit", admission("new"));
  await call("requests.submit", { title: "New", body: "Too late.", workflowId: "compare" });
  await call("inputs.answer", { requestId: ending.requestId, optionId: "approve" });
  await call("runs.get", { runId: ending.runId });
  window.beginStop();
  await call("inputs.answer", { requestId: waiting.requestId, optionId: "approve" });
  await call("runs.resume", { runId: waiting.runId });
  await call("runs.get", { runId: waiting.runId });
  await worker.stop();
  await everyPlace();
  await reopen();

  const last = await start();
  await last.call("inputs.answer", { requestId: waiting.requestId, optionId: "approve", resume: false });
  await last.call("runs.resume", { runId: waiting.runId });
  await last.call("runs.get", { runId: waiting.runId });
  await last.stop();
  record("writers that died", clearDeadWriters(workspace));
  // They name this workspace by its inode.
  rmSync(control, { recursive: true });
  rmSync(join(workspace, ".orca-update-window.json"));
}
