/**
 * #1368 on the installed package: an agent added the way the app offers it, in Config > Raw
 * (Validate and review, Save reviewed changes, Apply saved configuration), applies as
 * restart-required. **Restart daemon now** in Config's Daemon restart section then stops the
 * bundled daemon, starts it again from the saved setup and reconnects, with no quit: the daemon
 * process is a new one, the app is the same one, and the agent is on Agents (screenshot attached).
 */
import { test, expect, type Page } from "@playwright/test";
import { mkdtemp, readFile } from "node:fs/promises";
import { join } from "node:path";
import { parse as parseYaml, stringify as stringifyYaml } from "yaml";
import { NativeSession } from "./session.js";
import { commandLine, installedProcesses, launchInstalled, noneLeft, quit } from "./app.js";
import { connected, disposableWorkspace, firstRunSetup, openConfig } from "./flows.js";

let session: NativeSession;

test.beforeAll(async () => {
  session = await NativeSession.start();
  // Nothing here should need the keyring; if something asks anyway, it is refused, never hung.
  session.answerPrompts("cancel");
});

test.afterAll(async () => {
  await session?.stop();
});

/** The bundled daemon's process ids: the installed executable running the daemon bundle. */
async function daemonProcesses(): Promise<number[]> {
  const pids: number[] = [];
  for (const pid of await installedProcesses())
    if ((await commandLine(pid)).includes("orca-daemon.mjs")) pids.push(pid);
  return pids;
}

/** Config > Edit YAML: replace the document, Validate and review, Save, Apply, as a person would. */
async function saveAndApply(page: Page, text: string): Promise<void> {
  await openConfig(page);
  await page.getByRole("button", { name: "Edit YAML", exact: true }).click();
  await page.getByRole("textbox", { name: "orca.config.yaml" }).fill(text);
  const bar = page.getByRole("group", { name: "Unsaved configuration changes" });
  await bar.getByRole("button", { name: "Validate and review" }).click();
  const save = bar.getByRole("button", { name: "Save reviewed changes" });
  await expect(save).not.toHaveAttribute("aria-disabled", "true");
  await save.click();
  await page.getByRole("button", { name: "Apply saved configuration" }).click();
  // restart-required, in #1358's words for the app's own daemon.
  await expect(page.getByText(/^Applied\. Quit and reopen the app/).first()).toBeVisible({ timeout: 60_000 });
}

test("an agent added and applied in Config is loaded by Restart daemon now, without quitting", async () => {
  test.setTimeout(5 * 60_000);
  await noneLeft();
  const profile = await mkdtemp(join(session.root, "profile-agent-restart-"));
  const chosen = await disposableWorkspace(join(session.root, "agent-restart"), session.env);

  const launched = await launchInstalled(session, profile, "x11");
  const page = launched.page;
  try {
    await firstRunSetup(launched.app, page, chosen);
    const doc = parseYaml(await readFile(join(chosen.workspace, "orca.config.yaml"), "utf8")) as {
      agents: unknown[];
    };
    doc.agents = [{ id: "echo", name: "Echo", command: "/bin/cat", args: [], roles: [] }];
    await saveAndApply(page, stringifyYaml(doc));

    const before = await daemonProcesses();
    expect(before).toHaveLength(1);
    const section = page.getByRole("region", { name: "Daemon restart" });
    await expect(section).toContainText("Restart the daemon to load them");
    await section.getByRole("button", { name: "Restart daemon now" }).click();
    // Reconnecting remounts the app for the new connection; it lands back on Config to say how it ended.
    await page.waitForFunction(
      () =>
        (window as unknown as { orca: { daemonRestart: { read(): { phase: string } } } }).orca.daemonRestart.read()
          .phase === "restarted",
      undefined,
      { timeout: 90_000 },
    );
    await connected(page);
    const outcome = page.getByRole("region", { name: "Daemon restart" });
    await expect(outcome.getByText(/Daemon restarted and reconnected/)).toBeVisible({ timeout: 30_000 });
    await expect(outcome.getByText("The applied configuration is active.")).toBeVisible({ timeout: 30_000 });

    const after = await daemonProcesses();
    expect(after).toHaveLength(1);
    expect(after[0]).not.toBe(before[0]);
    expect(launched.app.process().exitCode).toBeNull();

    await page.getByRole("navigation", { name: "Surfaces" }).getByRole("button", { name: "Agents" }).click();
    await expect(page.getByText(/^echo$/i).first()).toBeVisible({ timeout: 30_000 });
    await test.info().attach("agents-after-restart", { body: await page.screenshot(), contentType: "image/png" });
  } catch (error) {
    await test
      .info()
      .attach("agent-restart-failure", { body: await page.screenshot(), contentType: "image/png" })
      .catch(() => undefined);
    await launched.app.close().catch(() => undefined);
    throw error;
  }
  await quit(session, launched, "x11");
});
