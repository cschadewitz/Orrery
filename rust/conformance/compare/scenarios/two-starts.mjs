/** Locks and announcements that a daemon finds in a store when it starts: held, and left behind. */
import { existsSync, writeFileSync } from "node:fs";
import { hostname } from "node:os";
import { join } from "node:path";
import { deadPid, leaveLock, sampleHolder, stallUnder, steady, trapLock } from "../../mixed/hands.mjs";

export const about = "starting where a lock is held or left, or the store is being switched";

export async function session({ workspace, home, transcript, record, start, attempt }) {
  steady(transcript);
  const store = join(workspace, ".orrery");
  const here = ["--port", "0", "--cwd", workspace];
  const format = join(store, ".store-format.lock");
  const credentials = join(workspace, "auth", "credentials.json.lock");
  /** It says that it listens a moment before it heeds signals. Once it has answered, it does. */
  const stop = async (daemon) => {
    await daemon.call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" }, { quiet: true });
    await daemon.stop();
  };
  /** What a holder of this computer writes, and the same from before it was last started. */
  const holder = await sampleHolder();
  const earlier = holder.earlier();

  // Somebody holds what a start needs: it waits, and then starts.
  for (const path of [format, credentials]) {
    const lock = trapLock(path);
    const starting = start();
    await lock.reached();
    record(`it waits for ${path.slice(workspace.length + 1)}`, null);
    await lock.letGo();
    await stop(await starting);
  }

  // Holders that are no more: a dead process, one of an earlier start of the computer, and that one's
  // record cut off by the power that failed.
  for (const [step, left] of [
    ["a dead process", { pid: deadPid() }],
    ["an earlier start of the computer", earlier],
    ["an earlier start, with nothing written", { ...earlier, text: "" }],
  ]) {
    // Without an identity of its start, a computer proves no holder to be of an earlier one, and a person clears the lock.
    if (process.platform === "darwin" && left.name) continue;
    for (const path of [format, credentials]) await leaveLock(path, left);
    record(`left by ${step}`, null);
    const daemon = await start();
    record(
      "the locks left",
      [format, credentials].filter((path) => existsSync(path)),
    );
    await stop(daemon);
  }

  // One that starts, and dies with the lock in its hands. The next one has been waiting for it.
  const stuck = await stallUnder(format, join(store, "store-format.json"), home, () => start());
  record("who holds it", stuck.holder);
  const next = start();
  process.kill(stuck.holder.pid, "SIGKILL");
  await stuck.acting.catch(() => record("it never served", null));
  await stuck.gone();
  await stop(await next);

  // A switch of the store that somebody is at, or was.
  const announcement = join(store, ".store-switch.json");
  const switching = (pid, host = hostname()) =>
    JSON.stringify({ pid, host, appVersion: "0.10.0", purpose: "switch", since: new Date().toISOString() });
  for (const [step, text] of [
    ["this process", switching(process.pid)],
    ["another computer", switching(1, "elsewhere")],
    ["nobody one can read", "{"],
  ]) {
    writeFileSync(announcement, text);
    await attempt(`serve while the store is switched by ${step}`, here);
  }
  writeFileSync(announcement, switching(deadPid()));
  const daemon = await start();
  record("what a dead switch announced", existsSync(announcement));
  await stop(daemon);
}
