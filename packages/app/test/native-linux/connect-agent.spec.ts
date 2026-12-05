/**
 * #1371 on the installed package: from a first-run workspace with no agents, **Connect an agent**
 * on the Agents surface connects Claude Code, and then Gemini CLI (an agent that needs arguments
 * and a path), without the YAML view or a terminal. Each ends on a card that reads ok.
 *
 * The real agents need accounts, so each preset's command is given as the absolute path of a
 * stand-in that speaks ACP: Orrery's scripted agent, behind a launcher named like the real one,
 * which drops the arguments the preset passes. Everything else is the product as a person uses
 * it: the four steps, Config's validate, save and apply underneath, the daemon restart the agent
 * change needs, and Test connection. The saved file holds exactly the documented entries.
 */
import { test, expect, type Page } from "@playwright/test";
import { chmod, mkdir, mkdtemp, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { parse as parseYaml } from "yaml";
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

/** An executable called `name` that starts the scripted ACP agent, whatever arguments it gets. */
async function standIn(dir: string, name: string): Promise<string> {
  const path = join(dir, name);
  await writeFile(path, `#!/bin/sh\nexec '${process.execPath}' '${SCRIPTED}'\n`);
  await chmod(path, 0o755);
  return path;
}

async function openAgents(page: Page): Promise<void> {
  await page.getByRole("navigation", { name: "Surfaces" }).getByRole("button", { name: "Agents" }).click();
}

/** The four steps, as a person takes them, ending on the panel's ready line. */
async function connect(
  page: Page,
  options: { choice: RegExp; command: string; fields?: Record<string, string>; ready: RegExp },
): Promise<void> {
  const panel = page.getByRole("complementary", { name: "Connect an agent" });
  await panel.getByRole("radio", { name: options.choice }).check();
  await panel.getByRole("button", { name: "Next" }).click();
  await panel.getByLabel(/^Command/).fill(options.command);
  await panel.getByRole("button", { name: /Look for it|Recheck/ }).click();
  await expect(panel.getByText(`Found at ${options.command}`)).toBeVisible();
  for (const [label, value] of Object.entries(options.fields ?? {})) await panel.getByLabel(label).fill(value);
  await panel.getByRole("button", { name: "Next" }).click();
  await panel.getByRole("button", { name: "Next" }).click();
  await panel.getByRole("button", { name: "Save and test" }).click();
  // Agents changed, so the daemon restarts and the app reconnects onto Agents to finish the test.
  await expect(page.getByRole("complementary", { name: "Connect an agent" }).getByText(options.ready)).toBeVisible({
    timeout: 120_000,
  });
  await connected(page);
}

test("connects Claude Code and Gemini CLI from a first-run workspace, each ending on a card that reads ok", async () => {
  test.setTimeout(8 * 60_000);
  await noneLeft();
  const profile = await mkdtemp(join(session.root, "profile-connect-agent-"));
  const chosen = await disposableWorkspace(join(session.root, "connect-agent"), session.env);
  const bin = join(session.root, "connect-agent", "stand-ins");
  await mkdir(bin, { recursive: true });
  const claude = await standIn(bin, "claude-agent-acp");
  const gemini = await standIn(bin, "gemini");
  const geminiHome = join(session.root, "connect-agent", "gemini-home");

  const launched = await launchInstalled(session, profile, "x11");
  const page = launched.page;
  try {
    // These start from no agent: first run writes none, and the agent is connected from Agents.
    await firstRunSetup(launched.app, page, chosen, "No agent yet");
    await openAgents(page);
    const empty = page.getByText("No agents configured");
    await expect(empty).toBeVisible({ timeout: 30_000 });
    await page.locator(".orrery-state").getByRole("button", { name: "Connect an agent" }).click();
    await connect(page, { choice: /^Claude Code/, command: claude, ready: /Claude Code is connected and ready/ });

    await page
      .getByRole("complementary", { name: "Connect an agent" })
      .getByRole("button", { name: "Close", exact: true })
      .click();
    await page.getByRole("button", { name: "Connect an agent" }).first().click();
    await connect(page, {
      choice: /^Gemini CLI/,
      command: gemini,
      fields: { "Gemini home": geminiHome },
      ready: /Gemini CLI is connected and ready/,
    });

    // Connecting Gemini restarted the daemon again, which has not contacted Claude Code since:
    // its card reads unknown until it is tested, as a person would from the card.
    await page.getByRole("button", { name: "Test connection to claude" }).click();
    for (const id of ["claude", "gemini"]) {
      const card = page.getByRole("article").filter({ has: page.locator(".orrery-agent__name", { hasText: id }) });
      await expect(card).toHaveAttribute("aria-label", new RegExp(`^ok, ${id}`, "i"), { timeout: 30_000 });
    }
    await test.info().attach("agents-connected", { body: await page.screenshot(), contentType: "image/png" });

    const saved = parseYaml(await readFile(join(chosen.workspace, "orrery.config.yaml"), "utf8")) as {
      agents: unknown;
    };
    expect(saved.agents).toEqual([
      { id: "claude", name: "Claude Code", command: claude, roles: ["builder", "reviewer"] },
      {
        id: "gemini",
        name: "Gemini CLI",
        command: gemini,
        args: ["--acp"],
        env: { GEMINI_CLI_HOME: geminiHome },
        roles: ["builder", "reviewer"],
      },
    ]);
  } catch (error) {
    await test
      .info()
      .attach("connect-agent-failure", { body: await page.screenshot(), contentType: "image/png" })
      .catch(() => undefined);
    await launched.app.close().catch(() => undefined);
    throw error;
  }
  await quit(session, launched, "x11");
});
