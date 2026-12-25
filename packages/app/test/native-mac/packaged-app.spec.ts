/**
 * The packaged Mac app, installed and used (#388, #1838). One story over one fresh profile, project
 * and app workspace; README.md next to this file says what each step proves and what it does not.
 */
import { test, expect, type Page } from "@playwright/test";
import { execFile } from "node:child_process";
import { mkdir, mkdtemp, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { PROTOCOL_VERSION } from "@orrery/protocol";
import { parse as parseYaml, stringify as stringifyYaml } from "yaml";
import type { OrreryBridge } from "../../src/bridge.js";
import {
  connected,
  disposableWorkspace,
  firstRunSetup,
  launchSample,
  openConfig,
  openLaunchWork,
  runs,
  type Workspace,
} from "../native-linux/flows.js";
import {
  APP,
  DAEMON,
  daemonOf,
  endSession,
  EXECUTABLE,
  killAll,
  launchInstalled,
  listeningOn,
  listeningUrl,
  noneLeft,
  openFromFinder,
  quit,
  rpc,
  startSession,
  windowOnScreen,
  type Launched,
  type MacSession,
} from "./app.js";

const execute = promisify(execFile);
const here = (relative: string) => fileURLToPath(new URL(relative, import.meta.url));

const FILES = "mac-files";
const GATE = "mac-gate";
const FAILURE = "mac-failure";
const QUESTION = "Publish the Mac build?";
const FAILED_BECAUSE = "The Mac acceptance failure, on purpose.";

const WORKFLOWS: Record<string, string> = {
  [FILES]: `
id: ${FILES}
name: Mac file writes
version: "1"
start: start
nodes:
  start: { type: start }
  write:
    type: agent
    agent: { id: file-agent }
    prompt: "Write the acceptance files."
    produces:
      - { kind: report, name: report, path: "report.md" }
  done: { type: end, outcome: success }
edges:
  - { from: start, to: write }
  - { from: write, to: done }
`,
  [GATE]: `
id: ${GATE}
name: Mac gate
version: "1"
start: start
nodes:
  start: { type: start }
  ask:
    type: gate
    name: Publish
    question: "${QUESTION}"
    options:
      - { id: hold, label: "Hold it", consequence: "The run fails." }
      - { id: publish, label: "Publish it", consequence: "The run succeeds." }
  published: { type: end, outcome: success }
  held: { type: end, outcome: failure, message: "Held." }
edges:
  - { from: start, to: ask }
  - { from: ask, to: published, when: "choice == 'publish'" }
  - { from: ask, to: held }
`,
  [FAILURE]: `
id: ${FAILURE}
name: Mac failure
version: "1"
start: start
nodes:
  start: { type: start }
  failed: { type: end, outcome: failure, message: "${FAILED_BECAUSE}" }
edges:
  - { from: start, to: failed }
`,
};

test.describe.configure({ mode: "serial" });

let session: MacSession;
let profile: string;
let chosen: Workspace;
let open: Launched | undefined;

interface AppWindow {
  orrery: OrreryBridge;
}

test.beforeAll(async () => {
  await noneLeft(0);
  session = await startSession();
  profile = await mkdtemp(join(session.root, "profile-"));
  chosen = await disposableWorkspace(session.root, session.env);
});

test.afterEach(async () => {
  const info = test.info();
  if (info.status !== info.expectedStatus) {
    const shot = await open?.page.screenshot({ timeout: 10_000 }).catch(() => undefined);
    if (shot) await info.attach("orrery-window", { body: shot, contentType: "image/png" });
    await killAll();
  }
  open = undefined;
});

test.afterAll(async () => {
  await killAll();
  await endSession(session);
});

async function picture(name: string, page: Page) {
  await test.info().attach(name, { body: await page.screenshot(), contentType: "image/png" });
}

async function surface(page: Page, name: string) {
  await page.getByRole("navigation", { name: "Surfaces" }).getByRole("button", { name }).click();
}

/** Start a workflow through the app's own bridge; the run it answers with. */
async function start(page: Page, workflowId: string): Promise<string> {
  const answer = await page.evaluate(
    (id) => (window as unknown as AppWindow).orrery.runs.start({ workflowId: id, vars: {} }),
    workflowId,
  );
  if (!answer.ok) throw new Error(`${workflowId} did not start: ${JSON.stringify(answer.error)}`);
  return answer.result.runId;
}

async function ends(page: Page, runId: string, status: string) {
  await expect
    .poll(async () => (await runs(page)).find(({ id }) => id === runId)?.status, { timeout: 90_000 })
    .toBe(status);
}

test("a fresh install opens, sets up a workspace on its own daemon and runs the sample", async () => {
  open = await launchInstalled(session, profile);
  const { app, page, pid } = open;
  await firstRunSetup(app, page, chosen, "No agent yet");

  const main = await app.evaluate(({ app: self }) => ({
    arch: process.arch,
    translated: self.runningUnderARM64Translation,
    packaged: self.isPackaged,
    version: self.getVersion(),
    electron: process.versions.electron,
    environment: Object.keys(process.env).filter((name) => /^(ORRERY|ORCA)_/.test(name)), // rename-keep: old names must be absent too
  }));
  const { version } = JSON.parse(await readFile(here("../../../../package.json"), "utf8")) as { version: string };
  expect(main).toMatchObject({ arch: process.arch, translated: false, packaged: true, version, environment: [] });

  // The daemon is this app's child, from this bundle, serving the chosen workspace.
  const daemon = await daemonOf(pid);
  expect(daemon.command.startsWith(EXECUTABLE)).toBe(true);
  const hello = await page.evaluate(() => (window as unknown as AppWindow).orrery.hello());
  if (!hello.ok) throw new Error(`hello was refused: ${JSON.stringify(hello.error)}`);
  expect(hello.result).toMatchObject({ orreryVersion: version, processId: daemon.pid });
  expect(hello.result.storeDir?.startsWith(`${chosen.workspace}/`)).toBe(true);
  expect(hello.result.methods).toEqual(expect.arrayContaining(["runs.start", "inputs.answer", "artifacts.get"]));

  await openLaunchWork(page);
  await launchSample(page);
  await expect
    .poll(async () => (await runs(page)).map(({ status }) => status), { timeout: 90_000 })
    .toEqual(["succeeded"]);
  await picture("sample-succeeded", page);

  // It refuses a caller with no credential.
  const url = await listeningUrl(daemon.pid);
  expect((await rpc(url, "runs.list", {})).status).toBe(401);

  const listening = await listeningOn(daemon.pid);
  const { stdout: macOS } = await execute("/usr/bin/sw_vers", ["-productVersion"]);
  await test.info().attach("identity.json", {
    body: JSON.stringify({ app: APP, daemon: DAEMON, macOS: macOS.trim(), listening, served: url, ...main }, null, 2),
    contentType: "application/json",
  });
  await quit(pid);
});

// TEMPORARY: open and quit the app over and over, calling from the first moment the main process
// says live, and record which mounted tree of the window each refused read fell in (#388).
test("TEMPORARY: reopening again and again", async () => {
  test.setTimeout(600_000);
  const total = { refused: 0, refusedAfterAnswer: 0, roundsRefused: 0 };
  for (let round = 1; round <= 20; round += 1) {
    open = await launchInstalled(session, profile);
    const { page, pid } = open;
    const reads = await page.evaluate(async () => {
      const bridge = (window as unknown as AppWindow).orrery;
      const frame = () => new Promise((resolve) => requestAnimationFrame(resolve));
      const trees: Element[] = [];
      const tree = (): string => {
        const root = document.querySelector(".orrery-connection-root");
        if (!root) return "no tree";
        if (!trees.includes(root)) trees.push(root);
        return `tree ${trees.indexOf(root) + 1}`;
      };
      const epoch = () =>
        (
          window as unknown as { orrery: { daemonConnection: { read(): { epoch: number } } } }
        ).orrery.daemonConnection.read().epoch;
      const began = performance.now();
      const seen: { ok: boolean; line: string }[] = [];
      tree();
      while ((bridge.connection.read() as { state: string }).state !== "live") {
        if (performance.now() - began > 30_000) return [{ ok: false, line: "never live" }];
        tree();
        await frame();
      }
      for (let n = 0; n < 60; n += 1) {
        const at = performance.now();
        const before = tree();
        const main = epoch();
        const answer = await bridge.runs.list({});
        seen.push({
          ok: answer.ok,
          line:
            `${n} ${Math.round(at)}+${Math.round(performance.now() - at)} ms, main epoch ${main}, ${before} to ${tree()}: ` +
            (answer.ok ? `ok ${answer.result.runs.length}` : JSON.stringify(answer.error)),
        });
        if (!answer.ok) await frame();
      }
      return seen;
    });
    const answered = reads.findIndex(({ ok }) => ok);
    const refused = reads.filter(({ ok }) => !ok);
    total.refused += refused.length;
    total.refusedAfterAnswer += reads.slice(Math.max(answered, 0)).filter(({ ok }) => !ok).length;
    if (refused.length) total.roundsRefused += 1;
    console.warn(
      [
        `round ${round}: ${refused.length} refused`,
        ...refused.map(({ line }) => line),
        `first answered: ${reads[answered]?.line ?? "none"}`,
      ].join("\n  "),
    );
    await quit(pid);
  }
  console.warn(`reopened 20 times: ${JSON.stringify(total)}`);
});

test("an agent and workflows added in Settings are there after a reopen", async () => {
  await mkdir(join(chosen.workspace, "mac"));
  for (const [id, text] of Object.entries(WORKFLOWS))
    await writeFile(join(chosen.workspace, "mac", `${id}.yaml`), text);

  open = await launchInstalled(session, profile);
  const { page, pid } = open;
  await connected(page);
  expect(await runs(page)).toHaveLength(1);

  const doc = parseYaml(await readFile(join(chosen.workspace, "orrery.config.yaml"), "utf8")) as {
    workflows?: string[];
    agents?: unknown[];
  };
  doc.workflows = [...(doc.workflows ?? []), "mac/*.yaml"];
  doc.agents = [
    {
      id: "file-agent",
      command: process.execPath,
      args: [here("file-agent.mjs"), "bound.md", "made/nested.md"],
      permissions: { default: "allow" },
    },
  ];
  await openConfig(page);
  await page.getByRole("button", { name: "Edit YAML", exact: true }).click();
  await page.getByRole("textbox", { name: "orrery.config.yaml" }).fill(stringifyYaml(doc));
  const bar = page.getByRole("group", { name: "Unsaved configuration changes" });
  await bar.getByRole("button", { name: "Validate and review" }).click();
  // The new agent may act without asking, so the review wants that confirmed before it saves.
  await page.getByRole("checkbox", { name: "Confirm the reviewed permission-policy changes" }).check();
  const save = bar.getByRole("button", { name: "Save and apply" });
  await expect(save).not.toHaveAttribute("aria-disabled", "true");
  await save.click();
  await expect(page.getByText(/^Applied\. Quit and reopen the app/).first()).toBeVisible({ timeout: 60_000 });
  await expect(page.locator('[data-reopen-binding="bound"]')).toBeVisible();
  await quit(pid);

  open = await launchInstalled(session, profile);
  await connected(open.page);
  const listed = await open.page.evaluate(() => (window as unknown as AppWindow).orrery.workflows.list());
  if (!listed.ok) throw new Error("workflows.list failed");
  expect(listed.result.workflows.map(({ id }) => id)).toEqual(expect.arrayContaining([FILES, GATE, FAILURE]));
  await quit(open.pid);
});

test("an agent's new file goes through Orrery's own file executor, bound (#1838)", async () => {
  open = await launchInstalled(session, profile);
  const { page, pid } = open;
  await connected(page);
  const runId = await start(page, FILES);
  await ends(page, runId, "succeeded");

  const log = await page.evaluate(
    (id) =>
      (window as unknown as AppWindow).orrery.runs.events({
        runId: id,
        types: ["agent.fs.authorized", "agent.fs.completed"],
      }),
    runId,
  );
  if (!log.ok) throw new Error("runs.events failed");
  const writes = log.result.events.flatMap((event) =>
    event.type === "agent.fs.authorized" && event.payload.access === "write"
      ? [{ file: event.payload.display, io: event.payload.io, operation: event.payload.operationId }]
      : [],
  );
  await test
    .info()
    .attach("file-writes.json", { body: JSON.stringify(writes, null, 2), contentType: "application/json" });
  // A new file in a folder that exists is bound by the addon; one whose folder must be made first is not.
  expect(writes.find(({ file }) => file === "bound.md")?.io).toBe("bound");
  expect(writes.find(({ file }) => file === "made/nested.md")?.io).toBe("compatibility");
  const outcomes = log.result.events.flatMap((event) =>
    event.type === "agent.fs.completed" ? [event.payload.outcome] : [],
  );
  expect(outcomes).toEqual(writes.map(() => "completed"));
  expect(await readFile(join(chosen.project, "bound.md"), "utf8")).toContain("bound.md");
  expect(await readFile(join(chosen.project, "made/nested.md"), "utf8")).toContain("nested.md");

  // The deliverable is kept as an artifact, and read back through the daemon.
  const report = await page.evaluate(
    (id) => (window as unknown as AppWindow).orrery.artifacts.get({ runId: id, name: "report" }),
    runId,
  );
  if (!report.ok) throw new Error(`artifacts.get failed: ${JSON.stringify(report.error)}`);
  expect(report.result.text).toContain("written by the file agent to report.md");
  await quit(pid);
});

test("a gate waits in Attention and goes on when it is answered, and a failed run is shown there", async () => {
  open = await launchInstalled(session, profile);
  const { page, pid } = open;
  await connected(page);

  const gated = await start(page, GATE);
  await surface(page, "Attention");
  const gate = page.getByRole("region", { name: `gate, ${QUESTION}`, exact: true });
  await expect(gate).toBeVisible({ timeout: 30_000 });
  await picture("gate-waiting", page);
  await gate.getByRole("button", { name: /Publish it/ }).click();
  await gate.getByRole("button", { name: "Answer", exact: true }).click();
  await ends(page, gated, "succeeded");
  await expect(gate).toHaveCount(0);

  const failing = await start(page, FAILURE);
  await ends(page, failing, "failed");
  const failures = page.getByRole("region", { name: "Failed runs" });
  await expect(failures.getByText(FAILURE).first()).toBeVisible({ timeout: 30_000 });
  await expect(failures.getByText(FAILED_BECAUSE).first()).toBeVisible();
  await picture("failure-shown", page);
  await quit(pid);
});

test("opened as Finder opens it, the app shows its window and serves the same workspace", async () => {
  const pid = await openFromFinder(session, profile);
  const size = await windowOnScreen(pid);
  const daemon = await daemonOf(pid);
  const url = await listeningUrl(daemon.pid);
  const token = join(chosen.workspace, "auth", "local-client.token");
  const hello = await rpc(url, "hello", { client: "orrery-native-mac/0", protocol: PROTOCOL_VERSION }, token);
  expect(hello.result).toMatchObject({ processId: daemon.pid });
  // The four runs of the tests above, as this daemon reads them.
  const listed = (await rpc(url, "runs.list", {}, token)).result as { runs: { status: string }[] };
  expect(listed.runs.map(({ status }) => status).sort()).toEqual(["failed", "succeeded", "succeeded", "succeeded"]);
  await test.info().attach("finder-window.json", { body: JSON.stringify(size), contentType: "application/json" });
  await quit(pid);
});
