/**
 * #1372 on the installed package: in **Connect an agent**, Codex is signed in from the app with
 * its own device-code sign-in, and the connection test then passes. Cancelling first stops the
 * agent's sign-in process. The code it showed is written nowhere: not to the configuration, the
 * app's profile (preferences, logs, diagnostics) or the workspace.
 *
 * Codex needs an account, so the panel is given stand-ins: `codex-acp` starts ORCA's scripted ACP
 * agent, and the `codex` beside it (the one the app runs to sign in) prints a sign-in page and
 * code as Codex does, then waits until the test approves it, as a person would in a browser.
 * The app asks before it runs that `codex`, in a native dialog naming it; the test answers it
 * in main, and checks what it named.
 */
import { test, expect } from "@playwright/test";
import { chmod, mkdir, mkdtemp, readdir, readFile, stat, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { repoRoot } from "../../../testing/src/child-bundle.js";
import { NativeSession } from "./session.js";
import { launchInstalled, noneLeft, quit } from "./app.js";
import { connected, disposableWorkspace, firstRunSetup } from "./flows.js";

const SCRIPTED = join(repoRoot, "packages", "testing", "dist", "scripted-agent", "main.js");
const CODE = "QWER-12345";

let session: NativeSession;

test.beforeAll(async () => {
  session = await NativeSession.start();
  session.answerPrompts("cancel");
});

test.afterAll(async () => {
  await session?.stop();
});

async function executable(path: string, body: string): Promise<void> {
  await writeFile(path, `#!/bin/sh\n${body}\n`);
  await chmod(path, 0o755);
}

/** Every file under `dir` that holds `text`. */
async function holding(dir: string, text: string): Promise<string[]> {
  const found: string[] = [];
  for (const entry of await readdir(dir, { withFileTypes: true, recursive: true }).catch(() => [])) {
    if (!entry.isFile()) continue;
    const path = join(entry.parentPath, entry.name);
    if ((await stat(path)).size > 16 * 1024 * 1024) continue;
    if ((await readFile(path)).includes(text)) found.push(path);
  }
  return found;
}

const alive = (pid: number): boolean => {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
};

test("signs Codex in from Connect an agent, and the connection test then passes", async () => {
  test.setTimeout(6 * 60_000);
  await noneLeft();
  const profile = await mkdtemp(join(session.root, "profile-agent-sign-in-"));
  const chosen = await disposableWorkspace(join(session.root, "agent-sign-in"), session.env);
  const bin = join(session.root, "agent-sign-in", "stand-ins");
  await mkdir(bin, { recursive: true });
  const adapter = join(bin, "codex-acp");
  await executable(adapter, `exec '${process.execPath}' '${SCRIPTED}'`);
  const pids = join(bin, "sign-in.pids");
  const approve = join(bin, "approve");
  await executable(
    join(bin, "codex"),
    [
      '[ "$*" = "login --device-auth" ] || exit 3',
      `echo $$ >> '${pids}'`,
      "echo 'Follow these steps to sign in with ChatGPT using device code authorization:'",
      `echo '1. Open this link in your browser https://auth.openai.com/codex/device'`,
      `echo '2. Enter this one-time code ${CODE}'`,
      `while [ ! -e '${approve}' ]; do sleep 0.2; done`,
      "echo 'Successfully logged in'",
    ].join("\n"),
  );

  const launched = await launchInstalled(session, profile, "x11");
  const page = launched.page;
  try {
    await firstRunSetup(launched.app, page, chosen);
    // The confirmation the sign-in asks for, answered "Run sign-in" and recorded.
    await launched.app.evaluate(({ dialog }) => {
      const asked: string[] = [];
      (globalThis as { signInAsked?: string[] }).signInAsked = asked;
      const original = dialog.showMessageBox.bind(dialog);
      dialog.showMessageBox = async (...args: unknown[]) => {
        const options = (args.length > 1 ? args[1] : args[0]) as { message?: string; detail?: string };
        if (!options.message?.includes("sign-in")) return original(...(args as Parameters<typeof original>));
        asked.push(`${options.message}\n${options.detail ?? ""}`);
        return { response: 1, checkboxChecked: false };
      };
    });
    await page.getByRole("navigation", { name: "Surfaces" }).getByRole("button", { name: "Agents" }).click();
    await expect(page.getByText("No agents configured")).toBeVisible({ timeout: 30_000 });
    await page.locator(".orca-state").getByRole("button", { name: "Connect an agent" }).click();
    const panel = page.getByRole("complementary", { name: "Connect an agent" });
    await panel.getByRole("radio", { name: /^Codex/ }).check();
    await panel.getByRole("button", { name: "Next" }).click();
    await panel.getByLabel(/^Command/).fill(adapter);
    await panel.getByRole("button", { name: /Look for it|Recheck/ }).click();
    await expect(panel.getByText(`Found at ${adapter}`)).toBeVisible();

    // Started, shown, then cancelled: the agent's sign-in process is stopped.
    await panel.getByRole("button", { name: "Sign in to Codex" }).click();
    await expect(panel.getByLabel("Sign-in code")).toHaveText(CODE, { timeout: 30_000 });
    await expect(panel.getByRole("button", { name: "Open sign-in page" })).toBeVisible();
    await expect(panel.getByText("auth.openai.com", { exact: true })).toBeVisible();
    const asked = await launched.app.evaluate(() => (globalThis as { signInAsked?: string[] }).signInAsked ?? []);
    expect(asked).toHaveLength(1);
    expect(asked[0]).toContain(`${join(bin, "codex")} login --device-auth`);
    const first = Number((await readFile(pids, "utf8")).trim().split("\n")[0]);
    await panel.getByRole("button", { name: "Cancel sign-in" }).click();
    await expect.poll(() => alive(first), { timeout: 15_000 }).toBe(false);
    await expect(panel.getByRole("button", { name: "Sign in to Codex" })).toBeVisible();

    // Again, approved this time: the panel says it is signed in.
    await panel.getByRole("button", { name: "Sign in to Codex" }).click();
    await expect(panel.getByLabel("Sign-in code")).toHaveText(CODE, { timeout: 30_000 });
    await writeFile(approve, "");
    await expect(panel.getByText("Codex is signed in. Save and test checks the connection.")).toBeVisible({
      timeout: 30_000,
    });

    await panel.getByRole("button", { name: "Next" }).click();
    await panel.getByRole("button", { name: "Next" }).click();
    await panel.getByRole("button", { name: "Save and test" }).click();
    await expect(
      page.getByRole("complementary", { name: "Connect an agent" }).getByText(/Codex is connected and ready/),
    ).toBeVisible({ timeout: 120_000 });
    await connected(page);
    await test.info().attach("codex-signed-in", { body: await page.screenshot(), contentType: "image/png" });

    // The code reached the screen and nowhere else.
    expect(await holding(profile, CODE)).toEqual([]);
    expect(await holding(chosen.workspace, CODE)).toEqual([]);
  } catch (error) {
    await test
      .info()
      .attach("agent-sign-in-failure", { body: await page.screenshot(), contentType: "image/png" })
      .catch(() => undefined);
    await launched.app.close().catch(() => undefined);
    throw error;
  }
  await quit(session, launched, "x11");
});
