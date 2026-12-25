/**
 * A picture in a run's workspace, in the real window, over an SSH profile that was signed in before its
 * server had workspace files (#2540): the app signs in again by itself once the server is updated under
 * it, and nobody is asked anything. The server is a real `orrery serve` with the real `orrery auth`
 * beside it (`test/files/own-server.ts`).
 *
 * What is stood in for: the `ssh` program (`test/files/stand-in-ssh.ts`) and the OS keychain, as in
 * `remote-files.spec.ts`. Each way it can be stopped is `test/workspace-files-sign-in-2540.test.ts`'s.
 *
 * Prerequisite: `pnpm run build`.
 */
import { readFileSync } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { test, expect, _electron as electron, type ElectronApplication, type Page } from "@playwright/test";
import { FILES_READ_METHOD, type FileRef } from "@orrery/protocol";
import type { OrreryBridge } from "../../src/bridge.js";
import { OwnServer } from "../files/own-server.js";
import { standInSsh } from "../files/stand-in-ssh.js";

const appDir = resolve(fileURLToPath(new URL("../../", import.meta.url)));
/** Same local-only opt-out as `app-shell.spec.ts`; CI never sets it. */
const osSandboxArgs = process.env.ORRERY_SMOKE_NO_SANDBOX ? ["--no-sandbox"] : [];
type OrreryWindow = Window & { orrery: OrreryBridge };

let dir: string;
let server: OwnServer;
let app: ElectronApplication | undefined;

test.beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-workspace-files-"));
  server = new OwnServer(join(dir, "server"));
});
test.afterEach(async () => {
  await app?.close();
  await server.stop();
  await rm(dir, { recursive: true, force: true });
});

const snapshot = (page: Page) => page.evaluate(() => (window as unknown as OrreryWindow).orrery.connection.read());

test("shows after the server's update, with the sign-in there was and nothing asked", async () => {
  await server.start(false);
  const ssh = standInSsh(dir);
  const env: Record<string, string> = {};
  for (const [key, value] of Object.entries(process.env))
    if (value !== undefined && key !== "ELECTRON_RUN_AS_NODE" && !key.startsWith("ORRERY_")) env[key] = value;
  Object.assign(env, { HOME: dir, PATH: `${ssh.bin}:${process.env.PATH}`, ORRERY_INCUBATING: "remote-files" });
  app = await electron.launch({
    args: [...osSandboxArgs, `--user-data-dir=${join(dir, "profile")}`, appDir],
    env,
  });
  const log: string[] = [];
  app.process().stderr!.on("data", (chunk: Buffer) => log.push(chunk.toString()));
  const page = await app.firstWindow();
  await page.waitForLoadState("domcontentloaded");
  // In this process only: a cipher in place of the keychain.
  await app.evaluate(({ safeStorage }) => {
    const turn = (bytes: Buffer) => Buffer.from(bytes.map((byte) => byte ^ 0x5a));
    const seal = (value: string) => Buffer.concat([Buffer.from("v11"), turn(Buffer.from(value))]);
    const open = (sealed: Buffer) => turn(sealed.subarray(3)).toString();
    Object.assign(safeStorage, {
      getSelectedStorageBackend: () => "gnome_libsecret",
      isEncryptionAvailable: () => true,
      isAsyncEncryptionAvailable: () => Promise.resolve(true),
      encryptString: seal,
      decryptString: open,
      encryptStringAsync: (value: string) => Promise.resolve(seal(value)),
      decryptStringAsync: (sealed: Buffer) => Promise.resolve({ result: open(sealed), shouldReEncrypt: false }),
    });
  });

  // Signed in, with a run of its own, on the server as it was.
  const connected = await page.evaluate(
    async ({ remotePort, serverCommand, serverConfig }) => {
      const connection = (window as unknown as OrreryWindow).orrery.daemonConnection!;
      const saved = await connection.profiles!.save({
        name: "Lab",
        destination: "tester@lab.invalid",
        remotePort,
        serverCommand,
        serverConfig,
      });
      if (!saved.ok) throw new Error(saved.message);
      return connection.connect({ profile: saved.value.id });
    },
    { remotePort: server.port, serverCommand: server.command, serverConfig: server.config },
  );
  expect(connected).toEqual({ ok: true });
  await expect.poll(async () => (await snapshot(page)).state).toBe("live");
  expect((await snapshot(page)).methods).not.toContain(FILES_READ_METHOD);
  const started = await page.evaluate(() =>
    (window as unknown as OrreryWindow).orrery.runs.start({ workflowId: "gated" }),
  );
  if (!started.ok) throw new Error(JSON.stringify(started));
  const { runId } = started.result;
  expect(server.credentials()).toHaveLength(1);

  // Updated under the app, which stays where it is.
  await server.start(true);
  await expect.poll(async () => (await snapshot(page)).methods, { timeout: 60_000 }).toContain(FILES_READ_METHOD);
  const ref: FileRef = { kind: "workspace", runId, path: "plot.png" };
  const shown = await page.evaluate(async (ref) => {
    const answer = await (window as unknown as OrreryWindow).orrery.files!.open({ ref });
    if (!answer.ok || answer.result.state !== "ready") return JSON.stringify(answer);
    const { url } = answer.result;
    return new Promise<string | number[]>((done) => {
      const element = document.createElement("img");
      element.addEventListener("load", () => done([element.naturalWidth, element.naturalHeight]), { once: true });
      element.addEventListener("error", () => done("error"), { once: true });
      element.src = url;
      document.body.append(element);
    });
  }, ref);
  expect(shown).toEqual([300, 200]);

  const [old, now, ...more] = server.credentials();
  expect(more).toEqual([]);
  await expect.poll(() => server.credentials()[0]!.revokedAt).toBeDefined();
  expect(now).toMatchObject({ principal: old!.principal, filePermissions: ["files.read"] });
  expect((await snapshot(page)).state).toBe("live");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  const ran = readFileSync(ssh.log, "utf8").match(/^\$ .* auth \w+/gm)!;
  expect(ran.map((line) => line.split(" ").at(-1))).toEqual(["issue", "issue", "revoke"]);
  expect(log.join("").match(/^Signed in again to SSH profile .*$/gm)).toEqual([
    "Signed in again to SSH profile lab, so that it may read workspace files",
  ]);
  expect(log.join("")).not.toContain("orca1.");
});
