/**
 * #1372 on the installed package: in **Connect an agent**, only an agent build ORCA verified is
 * signed in from the app, and nothing else is run.
 *
 * - Codex has no verified build, so it offers no in-app sign-in: its sign-in command is there to
 *   copy, and it still connects (the connection test passes).
 * - A GitHub Copilot CLI that is not the pinned build is refused before the person is asked:
 *   no confirmation dialog, and the executable never runs.
 *
 * Codex needs an account, so `codex-acp` here starts ORCA's scripted ACP agent. The pinned
 * Copilot build cannot be stood in for (its SHA-256 is the check), so the sign-in that does run
 * is covered by the unit tests against real processes (`test/local-agent-sign-in.test.ts`).
 */
import { test, expect } from "@playwright/test";
import { chmod, mkdir, mkdtemp, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { repoRoot } from "../../../testing/src/child-bundle.js";
import { NativeSession } from "./session.js";
import { launchInstalled, noneLeft, quit } from "./app.js";
import { connected, disposableWorkspace, firstRunSetup } from "./flows.js";

const SCRIPTED = join(repoRoot, "packages", "testing", "dist", "scripted-agent", "main.js");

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

test("signs in from the app only a verified build, and Codex still connects", async () => {
  test.setTimeout(6 * 60_000);
  await noneLeft();
  const profile = await mkdtemp(join(session.root, "profile-agent-sign-in-"));
  const chosen = await disposableWorkspace(join(session.root, "agent-sign-in"), session.env);
  const bin = join(session.root, "agent-sign-in", "stand-ins");
  await mkdir(bin, { recursive: true });
  const adapter = join(bin, "codex-acp");
  await executable(adapter, `exec '${process.execPath}' '${SCRIPTED}'`);
  const ran = join(bin, "copilot.ran");
  const copilot = join(bin, "copilot");
  await executable(
    copilot,
    [`echo $$ >> '${ran}'`, "echo 'Open https://github.com/login/device and enter ABCD-1234'"].join("\n"),
  );
  const copilotHome = join(session.root, "agent-sign-in", "copilot-profile");

  const launched = await launchInstalled(session, profile, "x11");
  const page = launched.page;
  try {
    await firstRunSetup(launched.app, page, chosen);
    // Any sign-in confirmation the app asks for is recorded, and answered "Run sign-in".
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

    // A Copilot CLI that is not the pinned build: refused before anyone is asked, never run.
    await panel.getByRole("radio", { name: /^GitHub Copilot CLI/ }).check();
    await panel.getByRole("button", { name: "Next" }).click();
    await panel.getByLabel(/^Command/).fill(copilot);
    await panel.getByRole("button", { name: /Look for it|Recheck/ }).click();
    await expect(panel.getByText(`Found at ${copilot}`)).toBeVisible();
    await panel.getByLabel(/Copilot profile/).fill(copilotHome);
    await panel.getByRole("button", { name: "Sign in to GitHub Copilot CLI" }).click();
    await expect(panel.getByText(/is not the GitHub Copilot CLI build ORCA verified/)).toBeVisible({
      timeout: 30_000,
    });
    await expect(panel.getByLabel("Sign-in code")).toHaveCount(0);
    expect(await launched.app.evaluate(() => (globalThis as { signInAsked?: string[] }).signInAsked ?? [])).toEqual([]);
    await expect(readFile(ran, "utf8")).rejects.toThrow();

    // Codex: no in-app sign-in, its command to copy, and it connects.
    await panel.getByRole("button", { name: "Back" }).click();
    await panel.getByRole("radio", { name: /^Codex/ }).check();
    await panel.getByRole("button", { name: "Next" }).click();
    await panel.getByLabel(/^Command/).fill(adapter);
    await panel.getByRole("button", { name: /Look for it|Recheck/ }).click();
    await expect(panel.getByText(`Found at ${adapter}`)).toBeVisible();
    await expect(panel.getByRole("button", { name: /^Sign in to/ })).toHaveCount(0);
    await expect(panel.getByText("Then sign in yourself")).toBeVisible();
    await panel.getByRole("button", { name: "Next" }).click();
    await panel.getByRole("button", { name: "Next" }).click();
    await panel.getByRole("button", { name: "Save and test" }).click();
    await expect(
      page.getByRole("complementary", { name: "Connect an agent" }).getByText(/Codex is connected and ready/),
    ).toBeVisible({ timeout: 120_000 });
    await connected(page);
    await test.info().attach("codex-connected", { body: await page.screenshot(), contentType: "image/png" });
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
