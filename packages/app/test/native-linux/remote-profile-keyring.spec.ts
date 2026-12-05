/**
 * #1460 on the installed package: saving a remote profile's credential asks the Linux keyring
 * without blocking Orrery, and refuses as before when the prompt is cancelled.
 *
 * Before the fix the credential slots used Electron's synchronous `safeStorage` calls, so the
 * main process stayed inside the call while the unlock prompt was up and the whole window froze
 * (the run-intent journal had the same freeze, fixed in #1293).
 *
 * 1. Locked keyring, prompt held open, import a credential: the main process keeps answering
 *    and the window keeps taking input while the same prompt waits; then Unlock stores it,
 *    sealed with the keyring's key (`v11`).
 * 2. Locked again, reopen, Cancel: the import is refused with the keychain refusal and no
 *    credential bytes are written.
 *
 * Profiles are saved and imported through the app's own bridge (`window.orrery.daemonConnection.profiles`), with
 * the file picker stubbed to the token file, as the Machines surface does on a click.
 */
import { test, expect, type ElectronApplication, type Page } from "@playwright/test";
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { mkdtemp } from "node:fs/promises";
import { join } from "node:path";
import { NativeSession } from "./session.js";
import { launchInstalled, quit, type Launched } from "./app.js";
import { stubDirectoryChoices } from "./flows.js";

const TOKEN = "orrery_native_1460_0123456789abcdef";
const STORAGE_REFUSAL = /The system keychain is not available/;

test.describe.configure({ mode: "serial" });

let session: NativeSession;
let profile: string;
let tokenFile: string;
let open: Launched | undefined;

type ProfileResult<T> = { ok: true; value: T } | { ok: false; message: string };
interface ProfileView {
  id: string;
  hasCredential: boolean;
}
interface Profiles {
  save(input: unknown): Promise<ProfileResult<ProfileView>>;
  list(): Promise<ProfileView[]>;
  importCredential(id: string): Promise<ProfileResult<ProfileView | null>>;
}

const vault = () => {
  try {
    return readdirSync(join(profile, "remote-daemons", "credentials", "vault")).filter((f) =>
      f.endsWith(".credential"),
    );
  } catch {
    return [];
  }
};

async function saveProfile(page: Page): Promise<string> {
  const saved = await page.evaluate(() =>
    (
      window as unknown as { orrery: { daemonConnection: { profiles: Profiles } } }
    ).orrery.daemonConnection.profiles.save({
      name: "Keyring lab",
      destination: "tester@127.0.0.1",
    }),
  );
  if (!saved.ok) throw new Error(saved.message);
  return saved.value.id;
}

/** Start an import through the bridge; the picker answers with the token file. */
async function startImport(app: ElectronApplication, page: Page, id: string) {
  await stubDirectoryChoices(app, [tokenFile]);
  return page.evaluate(
    (profileId) =>
      (
        window as unknown as { orrery: { daemonConnection: { profiles: Profiles } } }
      ).orrery.daemonConnection.profiles.importCredential(profileId),
    id,
  );
}

test.beforeAll(async () => {
  session = await NativeSession.start();
  profile = await mkdtemp(join(session.root, "profile-"));
  tokenFile = join(await mkdtemp(join(session.root, "token-")), "daemon.token");
  writeFileSync(tokenFile, `${TOKEN}\n`, { mode: 0o600 });
  await session.lockedKeyring();
});

test.afterEach(async () => {
  const info = test.info();
  if (info.status !== info.expectedStatus) {
    await info.attach("keyring-prompts", {
      body: JSON.stringify(session.prompts, null, 2),
      contentType: "application/json",
    });
    const shot = await open?.page.screenshot().catch(() => undefined);
    if (shot) await info.attach("orrery-window", { body: shot, contentType: "image/png" });
  }
  if (open) {
    await quit(session, open, "x11").catch(() => open?.app.close());
    open = undefined;
  }
});

test.afterAll(async () => {
  await session?.stop();
});

test("the prompt held open while a credential is saved: Orrery keeps answering, then Unlock stores it", async () => {
  // Leave every prompt up for 8 s before unlocking, long enough to look at Orrery meanwhile.
  session.answerPrompts("unlock", { holdMs: 8_000 });
  open = await launchInstalled(session, profile);
  const { app, page } = open;
  const id = await saveProfile(page);
  const before = session.prompts.length;
  // Not awaited: before #1460 the main process was inside the synchronous keyring call until
  // the prompt was answered, and Playwright, which reaches the window through it, waited here.
  const importing = startImport(app, page, id);
  const prompt = await session.promptShown();

  const answers: number[] = [];
  for (let i = 0; i < 10; i++) {
    const started = Date.now();
    await app.evaluate(() => process.uptime());
    answers.push(Date.now() - started);
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
  await test
    .info()
    .attach("main-process-answers-ms", { body: JSON.stringify(answers), contentType: "application/json" });
  expect(Math.max(...answers)).toBeLessThan(1_000);
  // The window takes input and the main process serves it: the saved profile is listed.
  const listed = await page.evaluate(() =>
    (
      window as unknown as { orrery: { daemonConnection: { profiles: Profiles } } }
    ).orrery.daemonConnection.profiles.list(),
  );
  expect(listed.map((p) => p.id)).toContain(id);
  await test.info().attach("window-while-prompt-open", { body: await page.screenshot(), contentType: "image/png" });
  // All of that while the same prompt still waited for an answer.
  expect(await session.promptOpen(prompt)).toBe(true);

  await expect.poll(() => session.prompts.length, { timeout: 30_000 }).toBeGreaterThan(before);
  expect(session.prompts.at(-1)?.action).toBe("unlock");
  const result = await importing;
  expect(result).toMatchObject({ ok: true, value: { id, hasCredential: true } });
  const files = vault();
  expect(files).toHaveLength(1);
  const sealed = readFileSync(join(profile, "remote-daemons", "credentials", "vault", files[0]!));
  expect(sealed.subarray(0, 3).toString("latin1")).toBe("v11");
  expect(sealed.toString("latin1")).not.toContain(TOKEN);
});

test("locked again, Cancel: the import is refused and no credential bytes are written", async () => {
  await session.lockedKeyring();
  session.answerPrompts("cancel");
  open = await launchInstalled(session, profile);
  const { app, page } = open;
  const id = (
    await page.evaluate(() =>
      (
        window as unknown as { orrery: { daemonConnection: { profiles: Profiles } } }
      ).orrery.daemonConnection.profiles.list(),
    )
  )[0]!.id;
  const before = vault();
  const prompts = session.prompts.length;
  const result = await startImport(app, page, id);
  expect(result.ok ? "imported" : result.message).toMatch(STORAGE_REFUSAL);
  // The watcher logs a prompt once it saw the window go, which can be just after Orrery already
  // answered the import, so wait for the entry rather than read it at once.
  await expect.poll(() => session.prompts.length, { timeout: 15_000 }).toBeGreaterThan(prompts);
  expect(session.prompts.at(-1)?.action).toBe("cancel");
  // Nothing new in the vault: the credential imported under Unlock is the only one.
  expect(vault()).toEqual(before);
});
