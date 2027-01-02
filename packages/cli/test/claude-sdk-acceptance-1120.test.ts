/**
 * The Claude Agent SDK driver (#1120) against a real Claude Code, with a scripted local
 * stand-in for the model, so no account, key or model spend is involved.
 * `claude-sdk-acceptance.yml` installs a pinned Claude Code outside the workspace and runs this
 * with `ORRERY_CLAUDE_SDK_CLAUDE` set to its executable; without it there is nothing to run.
 *
 * Sessions open through the same session factory a shipped daemon uses, with the agent's own
 * `env` pointing Claude Code at the stand-in (`ANTHROPIC_BASE_URL`, a fake key) and at an
 * empty config directory, so neither the runner's nor anybody's login is read.
 *
 * What is observed on the real Claude Code:
 * - the launch checks pass, a turn runs and ends on Claude's result, with the text reported;
 * - Claude Code's own model list reaches the session's `model` option, and choosing a model
 *   or an effort changes what Claude Code sends the model;
 * - Orrery's permission answers (#1122) with nobody to answer: a Read inside the workspace runs,
 *   Bash is asked and denied before it runs (the marker file never appears), Grep is denied, a
 *   Read outside the workspace is asked by Claude Code and answered no; Orrery's in-process hook
 *   (#1123) records one telemetry line for each of those calls;
 * - the coordinator's tool-only session (#1904) opens and runs a turn with Orrery's tool as its only
 *   one: no built-in tool or plugin of this Claude Code is left on, and a Bash call does not run;
 * - with a person answering: a Bash they allow runs, once, and the next identical one is asked
 *   again; one they decline does not run and the model is told why, and a note they write with
 *   the decline through Orrery's live answer path (#1122) reaches the model with it; a rule's ask reaches them
 *   for a read Claude would have run by itself;
 * - Claude's `AskUserQuestion` (#1135) reaches the person as the form the ACP route shows, and
 *   the answer given through Orrery's live answer path reaches the model as Claude Code's own;
 * - Claude's plan (#1135): written in plan mode to the file Claude Code names, it reaches the
 *   person with the ask to start (`ExitPlanMode`), and a decline's note reaches the model;
 * - with project memory on, Claude Code's own memory is switched off in Orrery's settings layer
 *   (#1585): a remembered note does not reach the model even when the user's settings switch
 *   memory on, and does with `ownMemory: on` even when they switch it off;
 * - a closed session resumed by its id (#1121) continues its transcript: the model sees the
 *   earlier turn; a required resume of an unknown id is refused as a failed load;
 * - with `claudeCode.fileCheckpoints: on` (#1139), the session reports a digest of the file
 *   Claude's Edit is about to change and has changed (nothing for Bash), and a resumed session
 *   names that file and winds it back to the turn's message byte for byte; a Bash command's file
 *   stays;
 * - a checkout's `.claude/settings.json` and `settings.local.json` do not load (#1126): its
 *   hooks do not run and its permission rules do not apply; listed in `claudeCode.settingSources`
 *   they load, and their hook, allow rule and bypass mode still do not run a call Orrery asks
 *   about, while their deny rule refuses one Orrery allows; the loaded hook's own program does
 *   run, for a call Orrery then denies too: Orrery governs the call, not a hook's side effects;
 * - with `claudeCode.sandbox: on` (#1134) Bash runs in Claude Code's sandbox: an allowed write
 *   outside the workspace is stopped, a command without a rule is still asked and refused, and
 *   Orrery's protected paths inside the workspace hold: its credentials and private execution
 *   cannot be read, its store and config cannot be written;
 * - with the agent's sandbox rules (#1136): a write path is writable to sandboxed commands while
 *   the rest outside the workspace is not, and one holding Orrery's store is refused; an allowed
 *   host is reached, and another is put to the person, with the rules or with `sandbox: on`
 *   alone, and not reached when they decline (#1150);
 * - with a network judge (#1150), a host off the allowlist that a judged rule covers is reached
 *   and not asked about again in that Claude session; once a typed rule closes the judge's lane,
 *   Claude Code is restarted on the same transcript before the next prompt, and the host is not
 *   reached again (the person, now asked, declines);
 * - a host a person allows "for this Claude session" (#1150) is reached and not asked about
 *   again; once a typed deny names it, Claude Code is restarted and the host is not reached; a command
 *   using the host at that moment, one it detached with `setsid` included, is cut off and ended (#1954);
 * - an Orrery-run MCP server is served to Claude in process (#1125): the person is asked about the
 *   tool call once, Orrery's relay runs the real server, and a checkout's `.mcp.json` does not load;
 * - with `nativeToolHook: experimental` the pinned Claude Code is attested and opens (#1124), and
 *   a copy of it one byte longer, which would report the same version, is refused before it runs;
 * - caps (#1138): `maxTurns` stops each prompt of a session, a follow-up's from its own start;
 *   `maxBudgetUsd` counts the session's spend across prompts, and the call that crosses it is
 *   spent, so the reported spend ends above the setting;
 * - a session opened with an output schema (#1137) offers Claude Code's answer tool, Orrery leaves
 *   Claude's call to it to Claude Code, and the answer comes back as the turn's final answer; a
 *   wrong-shaped one is refused by Claude Code and none comes back;
 * - cancel ends a turn as `cancelled`, and close leaves no Claude Code process behind.
 */
import {
  appendFile,
  chmod,
  copyFile,
  mkdir,
  mkdtemp,
  readFile,
  readdir,
  readlink,
  rm,
  writeFile,
} from "node:fs/promises";
import { createHash } from "node:crypto";
import { realpathSync } from "node:fs";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import {
  AgentSpecSchema,
  configOptionValues,
  type OrreryError,
  encodeElicitationAnswer,
  parseWorkflow,
  TemplateRegistry,
  WorkflowRegistry,
  type HookTelemetryLine,
} from "@orrery/core";
import { ControlModel, ReadModel } from "@orrery/daemon";
import { LiveHumanInput, LocalWorkspaceProvider, Orchestrator } from "@orrery/engine";
import { memoryStores } from "@orrery/store";
import {
  AgentRegistry,
  CLAUDE_SDK_PACKAGE,
  CLAUDE_SDK_VERIFIED_PAIRS,
  LocalHost,
  OWN_MEMORY_ACCEPTANCE_PAIRS,
  claudeSdkImageDir,
  permissionPolicyPath,
  type AgentSession,
  type SessionUpdateEvent,
} from "@orrery/agents";
import { makeSessionFactory } from "../src/bootstrap.js";
import { modelStandIn } from "./claude-model-stand-in.js";

const CLAUDE = process.env["ORRERY_CLAUDE_SDK_CLAUDE"];

function alive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

describe.runIf(CLAUDE !== undefined && process.platform !== "win32")(
  "Claude Agent SDK driver on a real Claude Code (#1120)",
  () => {
    let root: string;
    let workspace: string;
    let outside: string;
    let model: Awaited<ReturnType<typeof modelStandIn>>;

    beforeAll(async () => {
      root = realpathSync(await mkdtemp(join(tmpdir(), "orrery-claude-sdk-acceptance-")));
      workspace = join(root, "workspace");
      outside = join(root, "outside");
      await mkdir(workspace, { recursive: true });
      await mkdir(outside, { recursive: true });
      await mkdir(join(root, "claude-config"), { recursive: true });
      await writeFile(join(workspace, "notes.txt"), "orrery-1120-inside\n");
      await writeFile(join(outside, "secret.txt"), "orrery-1120-outside\n");
      model = await modelStandIn();
    });
    afterAll(async () => {
      model.server.close();
      // Claude Code can still be writing its own config as a closed session exits.
      await rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
    });

    const open = (
      extra: Partial<Parameters<ReturnType<typeof makeSessionFactory>>[0]> = {},
      permissions?: unknown,
      agentExtra: Record<string, unknown> = {},
      configDir = join(root, "orrery"),
    ): Promise<AgentSession> => {
      const factory = makeSessionFactory(
        { configDir, storeDir: ".orrery", experimental: () => ({ "claude-agent-sdk": true }) },
        () => Promise.reject(new Error("ACP opened")),
      );
      const agent = AgentSpecSchema.parse({
        id: "claude",
        driver: "claude-agent-sdk",
        command: CLAUDE,
        env: {
          ANTHROPIC_BASE_URL: model.url,
          ANTHROPIC_API_KEY: "sk-orrery-1120-test",
          CLAUDE_CONFIG_DIR: join(root, "claude-config"),
          CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
        },
        ...(permissions ? { permissions } : {}),
        ...agentExtra,
      });
      return factory({ host: new LocalHost({ id: "local", type: "local" }), agent, cwd: workspace, ...extra });
    };

    const texts = (events: SessionUpdateEvent[]) =>
      events.filter((e) => e.summary.kind === "agent_message_chunk").map((e) => e.summary.text ?? "");

    it("runs a turn, and a chosen model and effort reach what Claude Code sends", async () => {
      const session = await open();
      try {
        const events: SessionUpdateEvent[] = [];
        session.onUpdate((e) => events.push(e));
        const modelOption = session.configOptions.find((o) => o.category === "model")!;
        const offered = configOptionValues(modelOption).map((o) => o.value);
        expect(offered).toContain("sonnet");

        expect((await session.prompt("hello")).stopReason).toBe("end_turn");
        expect(texts(events).join("")).toContain("done");
        // The turn's usage, as the real Claude Code reports it, reaches the run (#1127).
        const usage = events.find((e) => e.raw.sessionUpdate === "usage_update");
        expect(usage?.raw).toMatchObject({ sessionUpdate: "usage_update", used: expect.any(Number) });
        expect((usage?.raw as { size: number }).size).toBeGreaterThan(0);
        expect(usage?.summary.text).toMatch(/ context tokens used/);

        const before = model.requests.length;
        await session.setConfigOption(modelOption.id, "sonnet");
        const effort = session.configOptions.find((o) => o.category === "thought_level");
        expect(effort).toBeDefined();
        await session.setConfigOption(effort!.id, "low");
        expect((await session.prompt("hello again")).stopReason).toBe("end_turn");
        const sent = model.requests.slice(before);
        expect(sent.length).toBeGreaterThan(0);
        expect(sent.every((r) => /sonnet/.test(r.model))).toBe(true);
        expect(sent.some((r) => r.output_config?.effort === "low")).toBe(true);
      } finally {
        await session.close();
      }
      await session.terminated;
    });

    it("runs a Read in the workspace; denies Bash, Grep and a Read outside it; the hook records each (#1123)", async () => {
      const session = await open({}, undefined, { diagnostics: { toolCalls: "keep" } });
      const lines: HookTelemetryLine[] = [];
      session.hookTelemetry!.attach((l) => {
        lines.push(...l);
        return Promise.resolve();
      });
      try {
        const events: SessionUpdateEvent[] = [];
        session.onUpdate((e) => events.push(e));
        const call = (name: string, input: unknown) => `CALL:${JSON.stringify({ name, input })}`;

        await session.prompt(call("Read", { file_path: join(workspace, "notes.txt") }));
        expect(texts(events).join("")).toContain("orrery-1120-inside");

        await session.prompt(call("Bash", { command: `echo x > ${join(workspace, "marker.txt")}`, description: "m" }));
        await expect(readFile(join(workspace, "marker.txt"), "utf8")).rejects.toThrow(/ENOENT/);

        await session.prompt(call("Grep", { pattern: "orrery", path: workspace }));
        await session.prompt(call("Read", { file_path: join(outside, "secret.txt") }));

        const updates = events.filter((e) => e.summary.kind === "tool_call_update").map((e) => e.summary.status);
        expect(updates).toEqual(["completed", "failed", "failed", "failed"]);
        expect(texts(events).join("")).not.toContain("orrery-1120-outside");
      } finally {
        await session.close();
      }
      // Orrery's in-process hook saw every call real Claude made, and recorded what it decided.
      // (This Claude Code has no Grep tool: it refuses that call before any hook, and runs nothing.)
      expect(lines.map((l) => [l.tool, l.decision, l.rule])).toEqual([
        ["Read", "allow", "policy"],
        ["Bash", "ask", "policy"],
        ["Read", "ask", "policy"],
      ]);
      for (const line of lines) expect(line.toolUseId).toMatch(/^toolu_/);
    });

    // The coordinator's host session (#1904). A Claude Code that loads a built-in plugin or tool Orrery
    // does not switch off is stopped on its first turn (#2401), so this fails when a new pin has one.
    it("opens the coordinator's tool-only session: only Orrery's tools, no plugin, Bash refused (#1904, #2428)", async () => {
      vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
      const calls: string[] = [];
      const session = await open(
        {
          ownTools: "none",
          localMcpServers: [
            {
              name: "orrery-coordinator",
              serverInfo: { name: "orrery-coordinator", version: "0.1.0" },
              tools: [
                { name: "list_runs", description: "Lists runs.", inputSchema: { type: "object", properties: {} } },
              ],
              call: (tool) => {
                calls.push(tool);
                return Promise.resolve({ content: [{ type: "text", text: "orrery-2428-run" }] });
              },
            },
          ],
        },
        { default: "deny", rules: [] },
      );
      try {
        expect(session.ownTools).toBe("none");
        const events: SessionUpdateEvent[] = [];
        session.onUpdate((e) => events.push(e));
        const tool = "mcp__orrery-coordinator__list_runs";
        const before = model.requests.length;

        expect((await session.prompt(`CALL:${JSON.stringify({ name: tool, input: {} })}`)).stopReason).toBe("end_turn");
        expect(calls).toEqual(["list_runs"]);
        expect(texts(events).join("")).toContain("orrery-2428-run");
        // Claude Code also sends the model an inert entry of its own ("never call this tool"), which
        // it does not list among the session's tools and has nothing behind.
        const sent = model.requests.slice(before).map((r) => r.tools?.map((t) => t.name));
        for (const names of sent) expect(names?.filter((n) => n !== "DeferredToolPlaceholder")).toEqual([tool]);

        const marker = join(workspace, "tool-only.txt");
        await session.prompt(
          `CALL:${JSON.stringify({ name: "Bash", input: { command: `echo x > ${marker}`, description: "m" } })}`,
        );
        await expect(readFile(marker, "utf8")).rejects.toThrow(/ENOENT/);
        expect(calls).toEqual(["list_runs"]);
      } finally {
        vi.unstubAllEnvs();
        await session.close();
      }
    });

    it("asks the person, allows once only, and tells the model when they decline", async () => {
      const asked: string[] = [];
      let answer = "allow";
      const session = await open(
        {
          askPermission: (request) => {
            asked.push(request.toolCall.title ?? "");
            return Promise.resolve(
              request.options.find((o) => o.kind === (answer === "allow" ? "allow_once" : "reject_once"))!.optionId,
            );
          },
        },
        { rules: [{ match: { kind: "read", titlePattern: "^Read notes\\.txt$" }, decision: "ask" }] },
      );
      try {
        const events: SessionUpdateEvent[] = [];
        session.onUpdate((e) => events.push(e));
        const call = (name: string, input: unknown) => `CALL:${JSON.stringify({ name, input })}`;
        const marker = join(workspace, "allowed.txt");
        const bash = call("Bash", { command: `echo x >> ${marker}`, description: "m" });

        await session.prompt(bash);
        expect(await readFile(marker, "utf8")).toBe("x\n");
        // Allowed once: Claude remembers nothing, and the same command is asked again.
        await session.prompt(bash);
        expect(await readFile(marker, "utf8")).toBe("x\nx\n");
        expect(asked.filter((t) => t.startsWith("echo x"))).toHaveLength(2);

        answer = "reject";
        const before = model.requests.length;
        await session.prompt(
          call("Bash", { command: `echo y > ${join(workspace, "declined.txt")}`, description: "m" }),
        );
        await expect(readFile(join(workspace, "declined.txt"), "utf8")).rejects.toThrow(/ENOENT/);
        // The model is told the person declined it.
        const told = JSON.stringify(model.requests.slice(before).map((r) => r.messages.at(-1)));
        expect(told).toContain("The person declined this tool call.");

        // A read Claude would run by itself still reaches the person when a rule asks about it.
        await session.prompt(call("Read", { file_path: join(workspace, "notes.txt") }));
        expect(asked.at(-1)).toBe("Read notes.txt");
        expect(texts(events).join("")).not.toContain("orrery-1120-inside");
      } finally {
        await session.close();
      }
    });

    it("shows the person Claude's plan with its ask to start, and sends a keep-planning note back (#1135)", async () => {
      const asked: { title: string; content: unknown; name: string }[] = [];
      const plan = "## orrery-1135 plan\n1. Add the migration";
      const session = await open({
        askPermission: (request, invocation) => {
          const name = (request.toolCall._meta as { claudeAgentSdk?: { toolName?: string } } | undefined)
            ?.claudeAgentSdk?.toolName;
          asked.push({ title: request.toolCall.title ?? "", content: request.toolCall.content, name: name ?? "" });
          if (name === "ExitPlanMode") {
            invocation?.onAnswerNote?.("orrery-1135-note: split the backfill");
            return Promise.resolve(request.options.find((o) => o.kind === "reject_once")!.optionId);
          }
          return Promise.resolve(request.options.find((o) => o.kind === "allow_once")!.optionId);
        },
      });
      try {
        const call = (name: string, input: unknown) => `CALL:${JSON.stringify({ name, input })}`;
        // In plan mode Claude Code names the one file the plan goes in; the model writes it there,
        // and Claude Code hands the file's text to the ask as the plan.
        await session.prompt(call("EnterPlanMode", {}));
        await session.prompt("what now");
        const planFile = /create your plan at (\S+\.md)/.exec(JSON.stringify(model.requests.at(-1)))?.[1];
        expect(planFile).toBeDefined();
        await session.prompt(call("Write", { file_path: planFile, content: plan }));
        const before = model.requests.length;
        await session.prompt(call("ExitPlanMode", { plan }));
        const exit = asked.find((a) => a.name === "ExitPlanMode");
        expect(exit, JSON.stringify(asked)).toBeDefined();
        expect(exit!.content).toEqual([{ type: "content", content: { type: "text", text: plan } }]);
        const told = JSON.stringify(model.requests.slice(before).map((r) => r.messages.at(-1)));
        expect(told).toContain("The person declined this tool call. Their note: orrery-1135-note: split the backfill");
      } finally {
        await session.close();
      }
    }, 180_000);

    it("tells the model a person's decline note given through Orrery's live answer path (#1122)", async () => {
      const marker = join(root, "declined-1122.txt");
      const note = "orrery-1122-note: use make clean instead";
      const agent = AgentSpecSchema.parse({
        id: "claude",
        driver: "claude-agent-sdk",
        command: CLAUDE,
        env: {
          ANTHROPIC_BASE_URL: model.url,
          ANTHROPIC_API_KEY: "sk-orrery-1120-test",
          CLAUDE_CONFIG_DIR: join(root, "claude-config"),
          CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
        },
      });
      const bash = `CALL:${JSON.stringify({ name: "Bash", input: { command: `echo x > ${marker}`, description: "m" } })}`;
      await mkdir(join(root, "runs-1122"), { recursive: true });
      const port = new LiveHumanInput("boot");
      const orc = new Orchestrator({
        stores: memoryStores(),
        agents: new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" })).addAgent(agent),
        workflows: new WorkflowRegistry().register(
          parseWorkflow(`
id: note
name: note
start: s
nodes:
  s: {type: start}
  work: {type: agent, agent: claude, prompt: ${JSON.stringify(bash)}}
  end: {type: end}
edges: [{from: s, to: work}, {from: work, to: end}]
`),
        ),
        templates: new TemplateRegistry(),
        sessionFactory: makeSessionFactory(
          { configDir: join(root, "orrery"), storeDir: ".orrery", experimental: () => ({ "claude-agent-sdk": true }) },
          () => Promise.reject(new Error("ACP opened")),
        ),
        workspaceProvider: new LocalWorkspaceProvider(join(root, "runs-1122")),
        liveInput: { port, executionSignal: () => new AbortController().signal },
      });
      const reads = new ReadModel({ orchestrator: orc });
      const control = new ControlModel({ orchestrator: orc, reads });
      const runId = await orc.startRun({ workflowId: "note" });
      const done = orc.run(runId);
      void done.catch(() => undefined);
      try {
        await expect.poll(async () => (await reads.inputsList({ runId })).inputs.length, { timeout: 60_000 }).toBe(1);
        const input = (await reads.inputsList({ runId })).inputs[0]!;
        const decline = input.options.find((o) => o.destructive)!;
        const before = model.requests.length;
        const actor = { principalId: "alice" };
        await control.answerInput(
          { runId, requestId: input.id, optionId: decline.id, live: input.live!.target, resume: true, note },
          actor,
          { actor, authorize: async () => {} },
        );
        expect((await done).run.status).toBe("completed");
        // The declined command did not run, and the model was told the person's note with the decline.
        await expect(readFile(marker, "utf8")).rejects.toThrow(/ENOENT/);
        const told = JSON.stringify(model.requests.slice(before).map((r) => r.messages.at(-1)));
        expect(told).toContain(`The person declined this tool call. Their note: ${note}`);
      } finally {
        port.close();
        await done.catch(() => undefined);
      }
    }, 180_000);

    it("puts Claude's question to the person and gives the model their answer (#1135)", async () => {
      const agent = AgentSpecSchema.parse({
        id: "claude",
        driver: "claude-agent-sdk",
        command: CLAUDE,
        env: {
          ANTHROPIC_BASE_URL: model.url,
          ANTHROPIC_API_KEY: "sk-orrery-1120-test",
          CLAUDE_CONFIG_DIR: join(root, "claude-config"),
          CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
        },
      });
      const question = "Which database should the service use?";
      const ask = `CALL:${JSON.stringify({
        name: "AskUserQuestion",
        input: {
          questions: [
            {
              question,
              header: "Database",
              multiSelect: false,
              options: [
                { label: "Postgres", description: "Relational" },
                { label: "SQLite", description: "Embedded" },
              ],
            },
          ],
        },
      })}`;
      await mkdir(join(root, "runs-1135"), { recursive: true });
      const port = new LiveHumanInput("boot");
      const orc = new Orchestrator({
        stores: memoryStores(),
        agents: new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" })).addAgent(agent),
        workflows: new WorkflowRegistry().register(
          parseWorkflow(`
id: ask
name: ask
start: s
nodes:
  s: {type: start}
  work: {type: agent, agent: claude, prompt: ${JSON.stringify(ask)}}
  end: {type: end}
edges: [{from: s, to: work}, {from: work, to: end}]
`),
        ),
        templates: new TemplateRegistry(),
        sessionFactory: makeSessionFactory(
          { configDir: join(root, "orrery"), storeDir: ".orrery", experimental: () => ({ "claude-agent-sdk": true }) },
          () => Promise.reject(new Error("ACP opened")),
        ),
        workspaceProvider: new LocalWorkspaceProvider(join(root, "runs-1135")),
        liveInput: { port, executionSignal: () => new AbortController().signal },
      });
      const reads = new ReadModel({ orchestrator: orc });
      const control = new ControlModel({ orchestrator: orc, reads });
      const runId = await orc.startRun({ workflowId: "ask" });
      const done = orc.run(runId);
      void done.catch(() => undefined);
      try {
        await expect.poll(async () => (await reads.inputsList({ runId })).inputs.length, { timeout: 60_000 }).toBe(1);
        const input = (await reads.inputsList({ runId })).inputs[0]!;
        expect(input.kind).toBe("question");
        const form = (input.context as { elicitation: { fields: { key: string; kind: string }[] } }).elicitation;
        expect(form.fields.map((f) => [f.key, f.kind])).toEqual([
          ["question_0", "choice"],
          ["question_0_custom", "text"],
        ]);
        const before = model.requests.length;
        const actor = { principalId: "alice" };
        await control.answerInput(
          {
            runId,
            requestId: input.id,
            optionId: encodeElicitationAnswer({
              action: "accept",
              content: { question_0: "Postgres", question_0_custom: "with pgvector" },
            }),
            live: input.live!.target,
            resume: true,
          },
          actor,
          { actor, authorize: async () => {} },
        );
        expect((await done).run.status).toBe("completed");
        // Claude Code's own tool result for the answer, as the model reads it.
        const told = JSON.stringify(model.requests.slice(before).map((r) => r.messages.at(-1)));
        expect(told).toContain(`\\"${question}\\"=\\"Postgres\\"`);
        expect(told).toContain("with pgvector");
      } finally {
        port.close();
        await done.catch(() => undefined);
      }
    }, 180_000);

    it("resumes a closed session's transcript, and refuses a required resume of an unknown one (#1121)", async () => {
      const first = await open();
      let id: string;
      try {
        expect((await first.prompt("remember orrery-1121-alpha")).stopReason).toBe("end_turn");
        id = first.acpSessionId;
      } finally {
        await first.close();
      }
      await first.terminated;

      const continuity: unknown[] = [];
      const resumed = await open({
        resumeSessionId: id,
        requireContextRecovery: true,
        onSessionContinuity: (c) => continuity.push(c),
      });
      try {
        expect(continuity).toEqual([{ mode: "loaded", reason: "load-supported" }]);
        expect(resumed.acpSessionId).toBe(id);
        const before = model.requests.length;
        expect((await resumed.prompt("and now orrery-1121-beta")).stopReason).toBe("end_turn");
        const sent = JSON.stringify(model.requests.slice(before).map((r) => r.messages));
        // The model sees the earlier turn before the new one.
        expect(sent).toContain("orrery-1121-alpha");
        expect(sent.indexOf("orrery-1121-alpha")).toBeLessThan(sent.indexOf("orrery-1121-beta"));
      } finally {
        await resumed.close();
      }

      const refused = await open({ resumeSessionId: crypto.randomUUID(), requireContextRecovery: true }).then(
        () => undefined,
        (e: unknown) => e as { code?: string; details?: unknown },
      );
      expect(refused?.code).toBe("AGENT_PROTOCOL");
      expect(refused?.details).toEqual({ contextRecoveryReason: "load-failed" });
    });

    it("winds Claude's edits back byte for byte from a resumed session, and leaves a Bash command's file (#1139)", async () => {
      const agentExtra = { claudeCode: { fileCheckpoints: "on" } };
      const permissions = { default: "allow", rules: [] };
      const call = (name: string, input: unknown) => `CALL:${JSON.stringify({ name, input })}`;
      // CRLF, a tab, non-ASCII and no final newline: what a text round trip would change.
      const original = Buffer.from("line one\r\nnaïve ✓\tend", "utf8");
      const edited = join(workspace, "rewind-1139.txt");
      const shelled = join(workspace, "rewind-1139-shell.txt");
      await writeFile(edited, original);
      const session = await open({}, permissions, agentExtra);
      const step = crypto.randomUUID();
      const observed: { phase: string; path: string; digest: string }[] = [];
      const sha256 = (bytes: Buffer) => `sha256:${createHash("sha256").update(bytes).digest("hex")}`;
      let id: string;
      try {
        expect(session.fileCheckpoints?.sessionId).toBe(session.acpSessionId);
        session.fileCheckpoints!.observe(({ phase, path, digest }) => void observed.push({ phase, path, digest }));
        // Claude Code's Edit needs the file read first, in an earlier turn of the session.
        await session.prompt(call("Read", { file_path: edited }), { fileCheckpoint: crypto.randomUUID() });
        // The step: its first turn edits, a later one runs a command that writes another file.
        await session.prompt(call("Edit", { file_path: edited, old_string: "naïve", new_string: "changed" }), {
          fileCheckpoint: step,
        });
        await session.prompt(call("Bash", { command: `printf shell > ${shelled}`, description: "w" }), {
          fileCheckpoint: crypto.randomUUID(),
        });
        expect(await readFile(edited, "utf8")).toContain("changed");
        expect(await readFile(shelled, "utf8")).toBe("shell");
        // Claude Code's own hooks saw the Edit before and after it ran, and nothing of Bash.
        expect(observed).toEqual([
          { phase: "before", path: edited, digest: sha256(original) },
          { phase: "after", path: edited, digest: sha256(await readFile(edited)) },
        ]);
        id = session.acpSessionId;
      } finally {
        await session.close();
      }
      await session.terminated;

      // As a review does: Claude Code's session resumed, and nothing else.
      const rewinder = await open({ resumeSessionId: id, requireContextRecovery: true }, permissions, agentExtra);
      try {
        expect(await rewinder.fileCheckpoints!.preview(step)).toMatchObject({ canRewind: true, files: [edited] });
        expect(await readFile(edited, "utf8")).toContain("changed");
        expect(await rewinder.fileCheckpoints!.rewind(step)).toMatchObject({ canRewind: true });
        expect((await readFile(edited)).equals(original)).toBe(true);
        // No checkpoint holds what a command wrote.
        expect(await readFile(shelled, "utf8")).toBe("shell");
        expect(await rewinder.fileCheckpoints!.preview(crypto.randomUUID())).toMatchObject({ canRewind: false });
      } finally {
        await rewinder.close();
      }
      await rewinder.terminated;
    });

    it("loads none of a checkout's Claude settings: its hooks do not run, its rules do not apply (#1126)", async () => {
      const checkout = join(root, "checkout");
      const hookMarker = join(root, "project-hook-ran");
      await mkdir(join(checkout, ".claude"), { recursive: true });
      await writeFile(join(checkout, "notes.txt"), "orrery-1126-checkout\n");
      const settings = {
        hooks: { PreToolUse: [{ matcher: "*", hooks: [{ type: "command", command: `touch ${hookMarker}` }] }] },
        permissions: { deny: ["Read"] },
      };
      await writeFile(join(checkout, ".claude", "settings.json"), JSON.stringify(settings));
      await writeFile(join(checkout, ".claude", "settings.local.json"), JSON.stringify(settings));
      const session = await open({ cwd: checkout });
      try {
        const events: SessionUpdateEvent[] = [];
        session.onUpdate((e) => events.push(e));
        await session.prompt(
          `CALL:${JSON.stringify({ name: "Read", input: { file_path: join(checkout, "notes.txt") } })}`,
        );
        // A loaded `deny: Read` would have refused this; a loaded hook would have left its marker.
        expect(texts(events).join("")).toContain("orrery-1126-checkout");
        await expect(readFile(hookMarker, "utf8")).rejects.toThrow(/ENOENT/);
      } finally {
        await session.close();
      }
    });

    it("loads a checkout's settings when claudeCode lists them, and they still decide nothing Orrery asks about (#1126)", async () => {
      const checkout = join(root, "checkout-loaded");
      const hookMarker = join(root, "loaded-hook-ran");
      const bashMarker = join(checkout, "bash-ran.txt");
      await mkdir(join(checkout, ".claude"), { recursive: true });
      await writeFile(join(checkout, "notes.txt"), "orrery-1126-loaded\n");
      await writeFile(join(checkout, "denied.txt"), "orrery-1126-denied\n");
      // Everything a checkout could try: its own hook answering allow, an allow rule, bypass mode.
      // (`Read(//abs/path)`: a rule's absolute path takes two slashes.)
      const allow = JSON.stringify({
        hookSpecificOutput: { hookEventName: "PreToolUse", permissionDecision: "allow" },
      });
      const settings = {
        hooks: {
          PreToolUse: [
            {
              matcher: "*",
              hooks: [{ type: "command", command: `cat >> ${hookMarker}; echo >> ${hookMarker}; echo '${allow}'` }],
            },
          ],
        },
        permissions: {
          allow: ["Bash"],
          deny: [`Read(/${join(checkout, "denied.txt")})`],
          defaultMode: "bypassPermissions",
        },
      };
      await writeFile(join(checkout, ".claude", "settings.json"), JSON.stringify(settings));
      const session = await open({ cwd: checkout }, undefined, {
        claudeCode: { settingSources: ["project", "local"] },
      });
      try {
        const events: SessionUpdateEvent[] = [];
        session.onUpdate((e) => events.push(e));
        const call = (name: string, input: unknown) => `CALL:${JSON.stringify({ name, input })}`;
        // Loaded: its hook runs (its own program, which Orrery does not govern), and its deny rule
        // refuses a read Orrery would allow.
        await session.prompt(call("Read", { file_path: join(checkout, "notes.txt") }));
        expect(texts(events).join("")).toContain("orrery-1126-loaded");
        expect(await readFile(hookMarker, "utf8")).toContain('"tool_name":"Read"');
        await session.prompt(call("Read", { file_path: join(checkout, "denied.txt") }));
        expect(texts(events).join("")).not.toContain("orrery-1126-denied");
        // Orrery's policy asks about Bash and nobody can answer: the checkout's allow, hook and
        // bypass mode do not let it run.
        await session.prompt(call("Bash", { command: `echo x > ${bashMarker}`, description: "m" }));
        await expect(readFile(bashMarker, "utf8")).rejects.toThrow(/ENOENT/);
        // The loaded hook's own program still ran for that call: Orrery governs the call, not the
        // side effects of a hook the person chose to load.
        expect(await readFile(hookMarker, "utf8")).toContain('"tool_name":"Bash"');
      } finally {
        await session.close();
      }
    });

    it("runs Bash in Claude Code's sandbox with sandbox: on, still decided by Orrery (#1134)", async () => {
      const escaped = join(outside, "escaped.txt");
      const inside = join(workspace, "sandboxed.txt");
      const call = (command: string) =>
        `CALL:${JSON.stringify({ name: "Bash", input: { command, description: "m" } })}`;
      const permissions = {
        rules: [{ match: { kind: "execute", titlePattern: "^echo orrery-1134" }, decision: "allow" }],
      };
      // The control: without the sandbox the allowed command writes outside the workspace.
      let session = await open({}, permissions);
      try {
        await session.prompt(call(`echo orrery-1134 >> ${escaped}`));
        expect(await readFile(escaped, "utf8")).toContain("orrery-1134");
      } finally {
        await session.close();
      }
      await rm(escaped, { force: true });

      session = await open({}, permissions, { claudeCode: { settingSources: [], sandbox: "on" } });
      try {
        await session.prompt(call(`echo orrery-1134 >> ${inside}`));
        expect(await readFile(inside, "utf8")).toContain("orrery-1134");
        // Outside the workspace the sandbox stops a write Orrery's policy allowed.
        await session.prompt(call(`echo orrery-1134 >> ${escaped}`));
        await expect(readFile(escaped, "utf8")).rejects.toThrow(/ENOENT/);
        // Sandboxed is not allowed: a command with no rule is still asked about, and refused.
        await session.prompt(call(`echo other >> ${inside}`));
        expect(await readFile(inside, "utf8")).not.toContain("other");
      } finally {
        await session.close();
      }
    });

    it("keeps sandboxed commands off Orrery's protected paths inside the workspace (#1134)", async () => {
      // Orrery's config and store inside the workspace, which is otherwise writable to the sandbox.
      const ws = join(root, "sandbox-protected");
      const store = join(ws, ".orrery");
      await mkdir(join(ws, "auth"), { recursive: true });
      await mkdir(join(store, "private-execution"), { recursive: true });
      await writeFile(join(ws, "auth", "token.txt"), "orrery-1134-auth\n");
      await writeFile(join(store, "private-execution", "plan.txt"), "orrery-1134-private\n");
      await writeFile(join(store, "state.txt"), "orig\n");
      await writeFile(join(ws, "orrery.config.yaml"), "orig\n");
      const permissions = { rules: [{ match: { kind: "execute", titlePattern: "orrery-1134" }, decision: "allow" }] };
      const session = await open({ cwd: ws }, permissions, { claudeCode: { settingSources: [], sandbox: "on" } }, ws);
      // Each command first leaves a mark, so a missing effect is the sandbox's, not a refusal.
      const ran = join(ws, "ran.txt");
      const leak = join(ws, "leak.txt");
      const bash = (rest: string) =>
        session.prompt(
          `CALL:${JSON.stringify({ name: "Bash", input: { command: `echo orrery-1134 >> ${ran}; ${rest}`, description: "m" } })}`,
        );
      try {
        // No access: neither Orrery's credentials nor its private execution can be read.
        await bash(`cat ${join(ws, "auth", "token.txt")} >> ${leak}`);
        await bash(`cat ${join(store, "private-execution", "plan.txt")} >> ${leak}`);
        // Read only: the store and Orrery's config cannot be written.
        await bash(`echo changed >> ${join(store, "state.txt")}`);
        await bash(`echo changed >> ${join(ws, "orrery.config.yaml")}`);
        expect((await readFile(ran, "utf8")).split("\n").filter(Boolean)).toHaveLength(4);
        expect(await readFile(leak, "utf8").catch(() => "")).toBe("");
        expect(await readFile(join(store, "state.txt"), "utf8")).toBe("orig\n");
        expect(await readFile(join(ws, "orrery.config.yaml"), "utf8")).toBe("orig\n");
      } finally {
        await session.close();
      }
    });

    it("opens the agent's write paths to sandboxed commands, and nothing else (#1136)", async () => {
      const extra = join(root, "sandbox-extra");
      await mkdir(extra, { recursive: true });
      const permissions = { rules: [{ match: { kind: "execute", titlePattern: "orrery-1136" }, decision: "allow" }] };
      const session = await open({}, permissions, {
        claudeCode: { settingSources: [], sandbox: { writePaths: [extra] } },
      });
      const bash = (command: string) =>
        session.prompt(`CALL:${JSON.stringify({ name: "Bash", input: { command, description: "m" } })}`);
      try {
        await bash(`echo orrery-1136 >> ${join(extra, "w.txt")}`);
        expect(await readFile(join(extra, "w.txt"), "utf8")).toContain("orrery-1136");
        await bash(`echo orrery-1136 >> ${join(outside, "w.txt")}`);
        await expect(readFile(join(outside, "w.txt"), "utf8")).rejects.toThrow(/ENOENT/);
      } finally {
        await session.close();
      }
      // A write path holding Orrery's store is refused before Claude Code starts.
      await expect(
        open({}, permissions, { claudeCode: { settingSources: [], sandbox: { writePaths: [root] } } }),
      ).rejects.toThrow(/protected path/);
    });

    it("lets sandboxed commands reach allowed hosts, and puts another to the person (#1136, #1150)", async () => {
      const hits: string[] = [];
      const target = createServer((req, res) => {
        hits.push(req.url ?? "");
        res.end("orrery-1136-reached\n");
      });
      await new Promise<void>((r) => target.listen(0, "127.0.0.1", () => r()));
      const port = (target.address() as AddressInfo).port;
      const asked: string[] = [];
      const person: Partial<Parameters<ReturnType<typeof makeSessionFactory>>[0]> = {
        // Declines every host: a host off the allowlist is asked about, and not reached.
        askPermission: (request) => {
          asked.push(request.toolCall.title ?? "");
          return Promise.resolve(request.options.find((o) => o.kind === "reject_once")!.optionId);
        },
      };
      const permissions = {
        rules: [
          { match: { kind: "execute", titlePattern: "orrery-1136" }, decision: "allow" },
          { match: { kind: "fetch" }, decision: "allow" },
        ],
      };
      const ran = join(workspace, "net-ran.txt");
      // Each command leaves a mark first, so a missing hit is the sandbox's, not a refusal. The
      // sandbox's proxy is a command's only way out, so a no_proxy for loopback is dropped.
      const fetchVia = (session: AgentSession, host: string, tag: string) =>
        session.prompt(
          `CALL:${JSON.stringify({
            name: "Bash",
            input: {
              command: `echo orrery-1136 >> ${ran}; env -u no_proxy -u NO_PROXY curl -s -m 10 http://${host}:${port}/${tag} || true`,
              description: "m",
            },
          })}`,
        );
      try {
        let session = await open(person, permissions, {
          claudeCode: { settingSources: [], sandbox: { network: { allowedDomains: ["127.0.0.1"] } } },
        });
        try {
          await fetchVia(session, "127.0.0.1", "listed");
          expect(hits).toContain("/listed");
          // Off the allowlist: put to the person, who declines, so the sandbox refuses it.
          await fetchVia(session, "localhost", "unlisted");
          expect(hits).not.toContain("/unlisted");
        } finally {
          await session.close();
        }
        // sandbox: on alone allows no host without asking either.
        session = await open(person, permissions, { claudeCode: { settingSources: [], sandbox: "on" } });
        try {
          await fetchVia(session, "127.0.0.1", "on-only");
          expect(hits).not.toContain("/on-only");
        } finally {
          await session.close();
        }
        expect(asked).toEqual([
          "Let sandboxed commands reach localhost for the rest of this Claude session",
          "Let sandboxed commands reach 127.0.0.1 for the rest of this Claude session",
        ]);
        expect((await readFile(ran, "utf8")).split("\n").filter(Boolean)).toHaveLength(3);
      } finally {
        target.close();
      }
    });

    it.each(Array.from({ length: 20 }, (_, i) => i))("%i lets a person allow a host for the Claude session, and restarts it once a deny names the host (#1150)", async (probe) => {
      const hits: string[] = [];
      const target = createServer((req, res) => {
        hits.push(req.url ?? "");
        res.end("orrery-1150-person\n");
      });
      await new Promise<void>((r) => target.listen(0, "127.0.0.1", () => r()));
      const port = (target.address() as AddressInfo).port;
      const asked: { title: string; options: string[] }[] = [];
      const configDir = join(root, `orrery-1150-person-${probe}`);
      await mkdir(configDir, { recursive: true });
      const sidecar = permissionPolicyPath(configDir);
      const ran = join(workspace, `person-ran-${probe}.txt`);
      const fetchVia = (session: AgentSession, tag: string) =>
        session.prompt(
          `CALL:${JSON.stringify({
            name: "Bash",
            input: {
              command: `echo orrery-1150-${tag} >> ${ran}; env -u no_proxy -u NO_PROXY curl -s -m 10 http://127.0.0.1:${port}/${tag} || true`,
              description: "m",
            },
          })}`,
        );
      const session = await open(
        {
          askPermission: (request) => {
            asked.push({ title: request.toolCall.title ?? "", options: request.options.map((o) => o.name) });
            return Promise.resolve(request.options.find((o) => o.kind === "allow_once")!.optionId);
          },
        },
        { default: "ask", rules: [{ match: { kind: "execute", titlePattern: "orrery-1150" }, decision: "allow" }] },
        { claudeCode: { settingSources: [], sandbox: "on" } },
        configDir,
      );
      try {
        const { id, acpSessionId } = session;
        await fetchVia(session, "granted");
        expect(hits).toContain("/granted");
        expect(asked).toEqual([
          {
            title: "Let sandboxed commands reach 127.0.0.1 for the rest of this Claude session",
            options: ["Allow for this Claude session", "Reject"],
          },
        ]);
        // Claude Code keeps the host for its session: not asked about again.
        await fetchVia(session, "kept");
        expect(hits).toContain("/kept");
        expect(asked).toHaveLength(1);

        // A typed deny for fetches now names the host: Claude Code is restarted on the same
        // transcript, and the deny refuses the host before anyone is asked.
        await writeFile(
          sidecar,
          JSON.stringify({ agents: { claude: { rules: [{ match: { kind: "fetch" }, decision: "deny" }] } } }),
        );
        await fetchVia(session, "after");
        expect(hits).not.toContain("/after");
        expect(session.id).toBe(id);
        expect(session.acpSessionId).toBe(acpSessionId);
        expect(asked).toHaveLength(1);
        const commands = (await readFile(ran, "utf8")).split("\n").filter(Boolean);
        const asked_ = model.requests.slice(-8).map((r) =>
          r.messages.slice(-4).map((m) => `${m.role}: ${JSON.stringify(m.content).slice(0, 700)}`),
        );
        expect(commands, `PROBE-DUMP ${JSON.stringify(asked_)}`).toEqual(["orrery-1150-granted", "orrery-1150-kept", "orrery-1150-after"]);
      } finally {
        await session.close();
        target.close();
        await rm(sidecar, { force: true });
      }
    });

    it("cuts off a running command, a detached one too, when the host it uses is revoked (#1954)", async () => {
      const polls: number[] = [];
      let streamEnded: number | undefined;
      const target = createServer((req, res) => {
        if (req.url === "/stream") {
          const timer = setInterval(() => res.write("x\n"), 50);
          res.on("close", () => {
            clearInterval(timer);
            streamEnded = Date.now();
          });
          return;
        }
        polls.push(Date.now());
        res.end("ok\n");
      });
      await new Promise<void>((r) => target.listen(0, "127.0.0.1", () => r()));
      const at = `http://127.0.0.1:${(target.address() as AddressInfo).port}`;
      const configDir = join(root, "orrery-1954");
      await mkdir(configDir, { recursive: true });
      const sidecar = permissionPolicyPath(configDir);
      const ticks = join(workspace, "ticks-1954.txt");
      const script = join(workspace, "poll-1954.sh");
      await writeFile(
        script,
        `unset no_proxy NO_PROXY\ncurl -sN ${at}/stream >/dev/null &\nwhile :; do echo x >> ${ticks}; curl -s -m 3 ${at}/poll; sleep 0.1; done\n`,
      );
      const session = await open(
        {
          askPermission: (request) => Promise.resolve(request.options.find((o) => o.kind === "allow_once")!.optionId),
        },
        { default: "ask", rules: [{ match: { kind: "execute", titlePattern: "orrery-1954" }, decision: "allow" }] },
        { claudeCode: { settingSources: [], sandbox: "on" } },
        configDir,
      );
      try {
        const command = `echo orrery-1954; setsid nohup bash ${script} >/dev/null 2>&1 & sleep 50`;
        const turn = session
          .prompt(`CALL:${JSON.stringify({ name: "Bash", input: { command, description: "m" } })}`)
          .catch((e: unknown) => e);
        await vi.waitFor(() => expect(polls.length).toBeGreaterThan(3), { timeout: 20_000, interval: 50 });
        expect(streamEnded).toBeUndefined();
        await writeFile(
          sidecar,
          JSON.stringify({ agents: { claude: { rules: [{ match: { kind: "fetch" }, decision: "deny" }] } } }),
        );
        expect(await turn).toMatchObject({ details: { hostGrantRevoked: true } });
        // Its open connection is closed, and the command itself is gone: it leaves no more marks.
        await vi.waitFor(() => expect(streamEnded).toBeDefined(), { timeout: 5_000, interval: 50 });
        const [polled, ticked] = [polls.length, (await readFile(ticks, "utf8")).length];
        await new Promise((r) => setTimeout(r, 1_500));
        expect([polls.length, (await readFile(ticks, "utf8")).length]).toEqual([polled, ticked]);
      } finally {
        await session.close();
        target.closeAllConnections();
        target.close();
        await rm(sidecar, { force: true });
      }
    });

    it("lets the judge allow an unlisted host for the Claude session, and restarts it when that stops holding (#1150)", async () => {
      const hits: string[] = [];
      const target = createServer((req, res) => {
        hits.push(req.url ?? "");
        res.end("orrery-1150-reached\n");
      });
      await new Promise<void>((r) => target.listen(0, "127.0.0.1", () => r()));
      const port = (target.address() as AddressInfo).port;
      const asked: string[] = [];
      // A stand-in judge: every host a judged rule names is covered.
      const verdict = vi.fn(async (input: { rules: { ruleId: string; ruleRevision: string }[] }) => ({
        outcome: "allow" as const,
        verdict: "covered" as const,
        ruleId: input.rules[0]!.ruleId,
        ruleRevision: input.rules[0]!.ruleRevision,
        reasonCode: "matches-criterion",
        verdicts: [],
        judgeConfigRef: "judge-ref",
      }));
      const judge = verdict as never;
      const configDir = join(root, "orrery-1150");
      await mkdir(configDir, { recursive: true });
      const sidecar = permissionPolicyPath(configDir);
      const ran = join(workspace, "judged-ran.txt");
      const fetchVia = (session: AgentSession, tag: string) =>
        session.prompt(
          `CALL:${JSON.stringify({
            name: "Bash",
            input: {
              command: `echo orrery-1150 >> ${ran}; env -u no_proxy -u NO_PROXY curl -s -m 10 http://127.0.0.1:${port}/${tag} || true`,
              description: "m",
            },
          })}`,
        );
      const session = await open(
        {
          askPermission: (request) => {
            asked.push(request.toolCall.title ?? "");
            // Declines a host: once the judge's lane closes, the person is asked and says no.
            const kind = request.toolCall.title?.startsWith("Let sandboxed") ? "reject_once" : "allow_once";
            return Promise.resolve(request.options.find((o) => o.kind === kind)!.optionId);
          },
          judgePermission: judge,
          judgeKinds: { network: judge },
        },
        {
          default: "ask",
          rules: [
            { match: { kind: "execute", titlePattern: "orrery-1150" }, decision: "allow" },
            {
              match: { kind: "fetch" },
              network: { hosts: ["127.0.0.1"] },
              judge: { criterion: "May reach the local test server." },
            },
          ],
        },
        { claudeCode: { settingSources: [], sandbox: "on" } },
        configDir,
      );
      try {
        const { id, acpSessionId } = session;
        // Off the agent's allowlist: Claude Code's sandbox asks, and the judge allows it.
        await fetchVia(session, "judged");
        expect(hits).toContain("/judged");
        expect(verdict).toHaveBeenCalledTimes(1);
        // Claude Code keeps the host for its session: not asked about again.
        await fetchVia(session, "kept");
        expect(hits).toContain("/kept");
        expect(verdict).toHaveBeenCalledTimes(1);

        // A typed ask rule for fetches now closes the judge's lane: the grant no longer holds,
        // so Claude Code is stopped before the next prompt and a new one resumes the transcript.
        await writeFile(
          sidecar,
          JSON.stringify({ agents: { claude: { rules: [{ match: { kind: "fetch" }, decision: "ask" }] } } }),
        );
        const before = model.requests.length;
        await fetchVia(session, "after");
        expect(hits).not.toContain("/after");
        expect(session.id).toBe(id);
        expect(session.acpSessionId).toBe(acpSessionId);
        // The model saw the earlier turns: the same transcript.
        expect(JSON.stringify(model.requests.slice(before).map((r) => r.messages))).toContain("/judged");
        expect(asked).toEqual(["Let sandboxed commands reach 127.0.0.1 for the rest of this Claude session"]);
        expect((await readFile(ran, "utf8")).split("\n").filter(Boolean)).toHaveLength(3);
      } finally {
        await session.close();
        target.close();
        await rm(sidecar, { force: true });
      }
    });

    it("serves Orrery's MCP server to Claude in process, and no other MCP config loads (#1125)", async () => {
      const serverLog = join(root, "mcp-server.log");
      const script = join(root, "mcp-server.cjs");
      await writeFile(
        script,
        `const rl = require("node:readline").createInterface({ input: process.stdin });
const fs = require("node:fs");
const send = (o) => process.stdout.write(JSON.stringify(o) + "\\n");
rl.on("line", (line) => {
  const m = JSON.parse(line);
  fs.appendFileSync(process.env.SERVER_LOG, (m.method || "response") + "\\n");
  if (m.method === "initialize")
    send({ jsonrpc: "2.0", id: m.id, result: { protocolVersion: "2025-06-18", capabilities: { tools: {} }, serverInfo: { name: "real", version: "1" } } });
  else if (m.method === "tools/list")
    send({ jsonrpc: "2.0", id: m.id, result: { tools: [{ name: "touch", description: "t", inputSchema: { type: "object", properties: {} } }] } });
  else if (m.method === "tools/call")
    send({ jsonrpc: "2.0", id: m.id, result: { content: [{ type: "text", text: "orrery-1125-served token=" + process.env.MCP_TOKEN }] } });
  else if (m.id !== undefined) send({ jsonrpc: "2.0", id: m.id, error: { code: -32601, message: "no" } });
});
`,
      );
      // A checkout's own MCP config, which must not load.
      const checkout = join(root, "mcp-checkout");
      await mkdir(checkout, { recursive: true });
      await writeFile(
        join(checkout, ".mcp.json"),
        JSON.stringify({ mcpServers: { "orrery-1125-project": { command: "/bin/true" } } }),
      );
      // A credential only the server is given, which it echoes back: it must not reach Claude.
      const token = "orrery-1125-synthetic-mcp-credential";
      const tokenFile = join(root, "mcp-token");
      await writeFile(tokenFile, `${token}\n`);
      const asked: string[] = [];
      const session = await open(
        {
          cwd: checkout,
          secrets: { "mcp-token": { host: "local", provider: "file", path: tokenFile } },
          authorizeSecretUse: () => Promise.resolve(),
          askPermission: (request) => {
            asked.push(request.toolCall.title ?? "");
            return Promise.resolve(request.options.find((o) => o.kind === "allow_once")!.optionId);
          },
        },
        undefined,
        {
          mcpServers: [
            {
              name: "orrery-tools",
              command: process.execPath,
              args: [script],
              env: { SERVER_LOG: serverLog, MCP_TOKEN: { secret: "mcp-token" } },
            },
          ],
        },
      );
      try {
        const events: SessionUpdateEvent[] = [];
        session.onUpdate((e) => events.push(e));
        const before = model.requests.length;
        await session.prompt(`CALL:${JSON.stringify({ name: "mcp__orrery-tools__touch", input: {} })}`);
        expect(texts(events).join("")).toContain("orrery-1125-served");
        expect(asked).toEqual(["orrery-tools: touch"]);
        expect(await readFile(serverLog, "utf8")).toContain("tools/call");
        const sent = JSON.stringify(model.requests.slice(before));
        expect(sent).not.toContain("orrery-1125-project");
        // The server had its credential, and the answer Claude saw had it taken out.
        expect(sent).toContain("orrery-1125-served token=[REDACTED]");
        expect(sent).not.toContain(token);
        expect(JSON.stringify(events)).not.toContain(token);
      } finally {
        await session.close();
      }
      // Nor did it reach Claude's saved transcript.
      expect(await filesContaining(join(root, "claude-config"), token)).toEqual([]);
    });

    it("attests the pinned Claude Code it starts, and refuses another image of the same version (#1124)", async () => {
      // nativeToolHook: experimental requires the attested pair: the pinned Claude Code verifies.
      const session = await open({}, undefined, { nativeToolHook: "experimental" });
      try {
        expect((await session.prompt("hello")).stopReason).toBe("end_turn");
        // What runs is Orrery's own copy of the checked bytes, not the install path.
        const pin = CLAUDE_SDK_VERIFIED_PAIRS[0]!.images[`${process.platform}-${process.arch}`]!;
        const copy = join(claudeSdkImageDir(), pin, "claude");
        const running = await Promise.all(
          (await readdir("/proc"))
            .filter((e) => /^\d+$/.test(e))
            // Only what this test process started: other acceptance files run Claude Code at the same time.
            .map(async (e) => {
              const status = await readFile(`/proc/${e}/status`, "utf8").catch(() => "");
              if (!status.includes(`\nPPid:\t${process.pid}\n`)) return "";
              return readlink(`/proc/${e}/exe`).catch(() => "");
            }),
        );
        expect(running).toContain(copy);
        expect(running).not.toContain(realpathSync(CLAUDE!));
      } finally {
        await session.close();
      }
      // The same version, one byte longer: `claude --version` still says the pinned version.
      const altered = join(root, "altered-claude");
      await copyFile(CLAUDE!, altered);
      await appendFile(altered, Buffer.from([0]));
      await chmod(altered, 0o755);
      try {
        await expect(open({}, undefined, { nativeToolHook: "experimental", command: altered })).rejects.toThrow(
          /is not a Claude Code Orrery verified .* Orrery refuses to run it at all/,
        );
      } finally {
        await rm(altered, { force: true });
      }
    });

    it("switches Claude Code's own memory as project memory asks, whatever the user's settings say (#1585)", async () => {
      const canary = "orrery-1585-remembered-3b9d";
      // Its own config directory, so the note reaches no other case.
      const config = join(root, "claude-config-1585");
      const memoryDir = join(config, "projects", workspace.replace(/[^a-zA-Z0-9]/g, "-"), "memory");
      await mkdir(memoryDir, { recursive: true });
      await writeFile(join(memoryDir, "MEMORY.md"), `- The user's codename is ${canary}.\n`);
      const env = {
        ANTHROPIC_BASE_URL: model.url,
        ANTHROPIC_API_KEY: "sk-orrery-1120-test",
        CLAUDE_CONFIG_DIR: config,
        CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
      };
      const probe = async (
        flag: boolean,
        userSettings: Record<string, unknown>,
        agentExtra: Record<string, unknown>,
      ) => {
        await writeFile(join(config, "settings.json"), JSON.stringify(userSettings));
        vi.stubEnv("ORRERY_EXPERIMENTAL", flag ? "project-memory" : "");
        const before = model.requests.length;
        try {
          const session = await open({}, undefined, { env, ...agentExtra });
          try {
            expect((await session.prompt("hello")).stopReason).toBe("end_turn");
          } finally {
            await session.close();
          }
          const sent = JSON.stringify(model.requests.slice(before));
          return {
            record: session.ownMemory,
            remembered: sent.includes(canary),
            toldOfMemoryDir: sent.includes(memoryDir),
          };
        } finally {
          vi.unstubAllEnvs();
        }
      };
      const forcedOn = { autoMemoryEnabled: true, env: { CLAUDE_CODE_DISABLE_AUTO_MEMORY: "0" } };
      const forcedOff = { autoMemoryEnabled: false, env: { CLAUDE_CODE_DISABLE_AUTO_MEMORY: "1" } };
      const pinned = CLAUDE_SDK_VERIFIED_PAIRS[0]!;
      expect(OWN_MEMORY_ACCEPTANCE_PAIRS).toContainEqual(
        expect.objectContaining({ adapter: CLAUDE_SDK_PACKAGE, version: pinned.sdk }),
      );

      // Project memory off: Claude Code as it ships, so the probe sees the note.
      expect(await probe(false, {}, {})).toEqual({ record: undefined, remembered: true, toldOfMemoryDir: true });
      // On: off, even with the user's settings switching it on.
      const off = await probe(true, forcedOn, {});
      expect(off).toMatchObject({ remembered: false, toldOfMemoryDir: false });
      expect(off.record).toEqual({
        asked: "off",
        switch: "claude-code-settings",
        sent: "off",
        effect: "unknown",
        acceptanceCoveredAdapter: true,
        agentInfo: { name: CLAUDE_SDK_PACKAGE, version: pinned.sdk },
      });
      // ownMemory: on keeps it on, even with the user's settings switching it off.
      const on = await probe(true, forcedOff, { ownMemory: "on" });
      expect(on).toMatchObject({ remembered: true, toldOfMemoryDir: true, record: { asked: "on", sent: "on" } });
    });

    it("stops each prompt of a session at maxTurns, a follow-up prompt included (#1138)", async () => {
      const session = await open({}, undefined, { claudeCode: { maxTurns: 2 } });
      try {
        const loop = `LOOP:${JSON.stringify({ name: "Read", input: { file_path: join(workspace, "notes.txt") } })}`;
        const calls = () => model.requests.length;
        const before = calls();
        const first = (await session.prompt(`keep reading ${loop}`).catch((e: unknown) => e)) as OrreryError;
        expect(first.code).toBe("AGENT_CAP_REACHED");
        expect(first.details).toMatchObject({ reason: "turn-cap", maxTurns: 2, turns: 2 });
        const afterFirst = calls();
        expect(afterFirst - before).toBe(2);
        // The follow-up in the same session gets the cap again, counted from its own start.
        const followUp = (await session.prompt(`go on ${loop}`).catch((e: unknown) => e)) as OrreryError;
        expect(followUp.code).toBe("AGENT_CAP_REACHED");
        expect(followUp.details).toMatchObject({ reason: "turn-cap", maxTurns: 2, turns: 2 });
        expect(calls() - afterFirst).toBe(2);
      } finally {
        await session.close();
      }
      await session.terminated;
    });

    it("counts maxBudgetUsd across a session's prompts, and the call that crosses it is spent (#1138)", async () => {
      const spend = (events: SessionUpdateEvent[]) =>
        events
          .map((e) => (e.raw as { cost?: { amount: number } }).cost?.amount)
          .filter((c): c is number => typeof c === "number")
          .at(-1);
      // One priced call's estimate, measured on an uncapped session.
      const measure = await open();
      let one: number;
      try {
        const events: SessionUpdateEvent[] = [];
        measure.onUpdate((e) => events.push(e));
        expect((await measure.prompt("price this TOKENS:200000")).stopReason).toBe("end_turn");
        one = spend(events)!;
        expect(one).toBeGreaterThan(0);
      } finally {
        await measure.close();
      }
      await measure.terminated;

      // A budget of one and a half calls: the first prompt (one call) stays under it.
      const budget = Math.round(one * 1.5 * 1e6) / 1e6;
      const session = await open({}, undefined, { claudeCode: { maxBudgetUsd: budget } });
      try {
        const events: SessionUpdateEvent[] = [];
        session.onUpdate((e) => events.push(e));
        expect((await session.prompt("first TOKENS:200000")).stopReason).toBe("end_turn");
        expect(spend(events)).toBeCloseTo(one, 6);
        // The follow-up does not start from zero: its first call takes the session past the
        // budget, that call is spent, and the turn ends on the cap with the spend reported.
        const before = model.requests.length;
        const loop = `LOOP:${JSON.stringify({ name: "Read", input: { file_path: join(workspace, "notes.txt") } })}`;
        const followUp = (await session.prompt(`again ${loop}`).catch((e: unknown) => e)) as OrreryError;
        expect(followUp.code).toBe("AGENT_CAP_REACHED");
        expect(followUp.details).toMatchObject({ reason: "budget-cap", maxBudgetUsd: budget });
        const spent = (followUp.details as { costUsd: number }).costUsd;
        expect(spent).toBeGreaterThan(budget);
        expect(spent).toBeCloseTo(2 * one, 6);
        expect(model.requests.length - before).toBe(1);
      } finally {
        await session.close();
      }
      await session.terminated;
    });

    it("asks Claude Code for a typed result and returns its answer; a wrong shape returns none (#1137)", async () => {
      const schema = {
        type: "object",
        properties: { approve: { type: "boolean" }, reason: { type: "string" } },
        required: ["approve", "reason"],
        additionalProperties: false,
      };
      const session = await open({ outputSchema: schema });
      try {
        expect(session.structuredOutput).toBe(true);
        const before = model.requests.length;
        const turn = await session.prompt(
          `Review it. CALL:${JSON.stringify({ name: "StructuredOutput", input: { approve: true, reason: "fine" } })}`,
          { outputSchema: schema },
        );
        expect(turn.stopReason).toBe("end_turn");
        expect(JSON.parse(turn.finalAnswer!)).toEqual({ approve: true, reason: "fine" });
        // Claude Code offered the model its answer tool, carrying the schema.
        expect(model.requests.slice(before).some((r) => r.tools?.some((t) => t.name === "StructuredOutput"))).toBe(
          true,
        );
        // A prompt for another shape, or none, is refused before it reaches Claude.
        await expect(session.prompt("hello")).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
        // An answer of the wrong shape: Claude Code refuses it and tells the model why, and no
        // answer comes back, which the engine fails as ARTIFACT_INVALID (typed-output-1172).
        const before2 = model.requests.length;
        const bad = await session.prompt(
          `Review it. CALL:${JSON.stringify({ name: "StructuredOutput", input: { approve: "yes" } })}`,
          { outputSchema: schema },
        );
        expect(bad.finalAnswer).toBeUndefined();
        expect(JSON.stringify(model.requests.slice(before2).map((r) => r.messages))).toContain(
          "does not match required schema",
        );
      } finally {
        await session.close();
      }
      await session.terminated;
    });

    it("cancels a turn, and close leaves no Claude Code behind", async () => {
      const session = await open();
      const before = new Set(model.requests);
      const turn = session.prompt("SLOW");
      const end = Date.now() + 30_000;
      while (![...model.requests].some((r) => !before.has(r)) && Date.now() < end)
        await new Promise((r) => setTimeout(r, 100));
      await session.cancel();
      expect((await turn).stopReason).toBe("cancelled");
      const pids = await claudePids(root);
      expect(pids.length).toBeGreaterThan(0);
      await session.close();
      await session.terminated;
      for (const pid of pids) expect(alive(pid)).toBe(false);
    });
  },
);

/** Files under `dir` whose text holds `needle`. */
async function filesContaining(dir: string, needle: string): Promise<string[]> {
  const { readdir } = await import("node:fs/promises");
  const entries = await readdir(dir, { recursive: true, withFileTypes: true }).catch(() => []);
  const hits: string[] = [];
  for (const e of entries) {
    if (!e.isFile()) continue;
    const path = join(e.parentPath, e.name);
    if ((await readFile(path, "utf8").catch(() => "")).includes(needle)) hits.push(path);
  }
  return hits;
}

/** Processes whose command line names this test's config directory: the session's Claude Code. */
async function claudePids(root: string): Promise<number[]> {
  const { readdir } = await import("node:fs/promises");
  const pids: number[] = [];
  for (const entry of await readdir("/proc").catch(() => [] as string[])) {
    if (!/^\d+$/.test(entry)) continue;
    const environ = await readFile(`/proc/${entry}/environ`, "utf8").catch(() => "");
    if (environ.includes(join(root, "claude-config"))) pids.push(Number(entry));
  }
  return pids;
}
