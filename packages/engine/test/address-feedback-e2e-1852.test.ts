/**
 * The `address-feedback` run alone, end to end (#1852, #453): an owned root worktree of a pull
 * request's branch, allowed for this run only and pinned to the batch's head; the binding's
 * prepare and verify vectors as command steps; a stand-in agent that edits; and the trusted
 * candidate commit. Real git, a real bare upstream, nothing pushed. No trigger or lane; the last
 * part hands the run's own artifacts to publication (C6b), which holds the provisional candidate.
 */
import { execFile, execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtemp, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { promisify } from "node:util";
import { afterEach, describe, expect, it } from "vitest";
import { z } from "zod";
import { AgentRegistry, LocalHost, type AgentSession } from "@orrery/agents";
import {
  AgentSpecSchema,
  FeedbackBatchSchema,
  FeedbackBindingSchema,
  loadTemplates,
  parseDeliverablesBlock,
  parseWorkflow,
  silentLogger,
  WorkflowRegistry,
  type FeedbackBatch,
  type FeedbackBinding,
} from "@orrery/core";
import { EffectOutbox, FeedbackEffectRecordSchema, InMemoryDurableInbox, memoryStores } from "@orrery/store";
import {
  ADDRESS_FEEDBACK_WORKFLOW,
  bindAddressFeedback,
  bindAddressFeedbackCandidate,
  FEEDBACK_CANDIDATE_KIND,
  FEEDBACK_COMMIT_IDENTITY,
  feedbackCandidateExecutor,
  feedbackCandidateRef,
  FEEDBACK_REPORT_KIND,
  feedbackPayloadDigest,
  GitWorktreeProvider,
  Orchestrator,
  type AddressFeedbackItem,
  type AddressFeedbackSource,
  type FeedbackCandidate,
  type FeedbackReport,
  type FeedbackVerifyIsolation,
  systemFeedbackVerifyIsolation,
} from "../src/index.js";
import { completed } from "../src/executors/types.js";
import {
  checkFeedbackPublicationGates,
  FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE,
  feedbackEffectIds,
  FeedbackPublication,
  feedbackRunEvidence,
  type FeedbackCommentPort,
  type FeedbackPushIntent,
} from "../src/triggers/publish/index.js";
import type { FeedbackPullRequestFacts } from "../src/triggers/router.js";

const ROOT = resolve(__dirname, "../../..");
const digest = (c: string) => `sha256:${c.repeat(64)}`;
const at = "2026-12-10T12:00:00.000Z";
const PRINCIPAL = "feedback-trigger:fb_1";
const PR_REF = "refs/heads/feature/login";
const node = process.execPath;
const VERIFY = [node, "-e", "process.exit(require('fs').readFileSync('src.txt','utf8').includes('parseArgs')?0:3)"];
const PREPARE = [
  node,
  "-e",
  "require('fs').mkdirSync('.cache',{recursive:true});require('fs').writeFileSync('.cache/deps','')",
];

const git = (cwd: string, ...args: string[]) =>
  execFileSync("git", ["-c", "user.name=test", "-c", "user.email=test@example.invalid", ...args], {
    cwd,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
  }).trim();

const sameArgv = (a: readonly string[], b: readonly string[]) =>
  a.length === b.length && a.every((word, i) => word === b[i]);
/** The shipped workflow, optionally with a stand-in step between verify and report. */
async function workflowYaml(afterVerify: boolean): Promise<string> {
  const yaml = await readFile(join(ROOT, "workflows/address-feedback.yaml"), "utf8");
  return afterVerify
    ? yaml
        .replace(
          "  - { from: verify, to: report }",
          "  - { from: verify, to: tamper }\n  - { from: tamper, to: report }",
        )
        .replace("  report:\n", '  tamper:\n    type: "custom:test-after-verify"\n\n  report:\n')
    : yaml;
}

const dirs: string[] = [];
afterEach(async () => {
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});

type Agent = (cwd: string, prompt: string) => Promise<void>;
const answerAll = async (prompt: string, status = "addressed") => {
  const path = parseDeliverablesBlock(prompt)[0]!.path;
  await mkdir(dirname(path), { recursive: true });
  await writeFile(
    path,
    `---\n${JSON.stringify({ items: [{ id: "fev_1", status, note: "Renamed helper to parseArgs." }] })}\n---\nDone.\n`,
  );
};
const edits: Agent = async (cwd, prompt) => {
  await writeFile(join(cwd, "src.txt"), "parseArgs()\n");
  await answerAll(prompt);
};

/** The npm that comes with the Node running the tests, so it is in the toolchain. */
const NPM = join(dirname(dirname(node)), "lib/node_modules/npm/bin/npm-cli.js");

/**
 * A project locked to one dependency, and an npm cache that holds it: filled from a registry on
 * loopback, which is gone when this returns. The cache is outside the system's temporary
 * directory, which a verify command's namespace covers.
 */
async function dependencyProject(): Promise<{ cache: string; files: Record<string, string> }> {
  const cache = await mkdtemp("/var/tmp/orrery-feedback-npm-cache-");
  const dir = await mkdtemp(join(tmpdir(), "orrery-feedback-npm-"));
  dirs.push(cache, dir);
  await mkdir(join(dir, "package"));
  await writeFile(join(dir, "package/package.json"), JSON.stringify({ name: "dep", version: "1.0.0" }));
  await writeFile(join(dir, "package/index.js"), 'module.exports = "parseArgs";\n');
  execFileSync("tar", ["-czf", "dep.tgz", "package"], { cwd: dir });
  const tarball = await readFile(join(dir, "dep.tgz"));
  const integrity = `sha512-${createHash("sha512").update(tarball).digest("base64")}`;
  const registry = createServer((request, response) => {
    if (request.url === "/dep.tgz") return void response.end(tarball);
    const dist = { tarball: `http://${request.headers.host}/dep.tgz`, integrity };
    response.setHeader("content-type", "application/json");
    response.end(
      JSON.stringify({
        name: "dep",
        "dist-tags": { latest: "1.0.0" },
        versions: { "1.0.0": { name: "dep", version: "1.0.0", dist } },
      }),
    );
  });
  await new Promise<void>((done) => registry.listen(0, "127.0.0.1", done));
  try {
    const project = join(dir, "project");
    await mkdir(project);
    const manifest = JSON.stringify({ name: "project", private: true, dependencies: { dep: "1.0.0" } });
    await writeFile(join(project, "package.json"), manifest);
    const { port } = registry.address() as AddressInfo;
    await promisify(execFile)(
      node,
      [NPM, "install", "--no-audit", "--no-fund", "--cache", cache, `--registry=http://127.0.0.1:${port}/`],
      { cwd: project },
    );
    const lock = await readFile(join(project, "package-lock.json"), "utf8");
    return {
      cache,
      files: { "package.json": manifest, "package-lock.json": lock, ".gitignore": ".cache/\nnode_modules/\n" },
    };
  } finally {
    registry.closeAllConnections();
    registry.close();
  }
}

async function fixture(
  options: {
    agent?: Agent;
    denied?: boolean;
    /** Runs in the checkout the verify command ran in, right after it, inside the verify step. */
    duringVerify?: (cwd: string) => Promise<void>;
    /** Runs in the run's own checkout around the verify command: before it, and after it with `after`. */
    aroundVerify?: (runCheckout: string, after: boolean) => Promise<void>;
    /** A stand-in step between verify and report, given the checkout and the run. */
    afterVerify?: (cwd: string, runId: string) => Promise<void>;
    /** The binding is revised just before a command's grant is checked. */
    revisedBeforeGrant?: boolean;
    /** The candidate node's first attempt stops after its commit and ref, before its record. */
    interruptCandidate?: boolean;
    /** The candidate node sees the run's verify receipts without their `assurance` (an earlier receipt shape). */
    unmarkedReceipts?: boolean;
    /** The host's offer to bind verify inputs (#2150), given to the trusted nodes' source. */
    isolation?: FeedbackVerifyIsolation;
    /** The session runs a granted command itself even when its grant carries a runner. */
    ignoreRunner?: boolean;
    /** The binding's prepare and verify vectors, in place of `PREPARE` and `[VERIFY]`. */
    prepare?: string[];
    verify?: string[][];
    /** Files committed with the base, over the fixture's own. */
    files?: Record<string, string>;
  } = {},
) {
  const base = await mkdtemp(join(tmpdir(), "orrery-feedback-e2e-"));
  dirs.push(base);
  const repo = join(base, "repo");
  const upstream = join(base, "upstream.git");
  await mkdir(repo);
  git(repo, "init", "-q", "-b", "main");
  await writeFile(join(repo, "src.txt"), "helper()\n");
  await writeFile(join(repo, ".gitignore"), ".cache/\n");
  for (const [path, text] of Object.entries(options.files ?? {})) await writeFile(join(repo, path), text);
  git(repo, "add", ".");
  git(repo, "commit", "-qm", "base");
  git(base, "clone", "-q", "--bare", repo, upstream);
  git(repo, "remote", "add", "origin", upstream);
  git(repo, "switch", "-q", "-c", "feature/login");
  await writeFile(join(repo, "README.md"), "login\n");
  git(repo, "add", "README.md");
  git(repo, "commit", "-qm", "the pull request's change");
  git(repo, "push", "-q", "origin", `HEAD:${PR_REF}`);
  git(repo, "switch", "-q", "main");
  const head = git(upstream, "rev-parse", PR_REF);

  let binding: FeedbackBinding = FeedbackBindingSchema.parse({
    v: 1,
    bindingId: "fb_1",
    revision: 1,
    provider: "github",
    repositoryId: 7001,
    repositoryName: "owner/repo",
    workspaceId: "ws_1",
    state: "enabled",
    reviewers: [{ id: 5001, login: "reviewer" }],
    tokenAccountId: 5002,
    sourceSecret: "feedback-read",
    publishSecret: "feedback-publish",
    workflowId: ADDRESS_FEEDBACK_WORKFLOW,
    agentId: "codex",
    prepare: options.prepare ?? PREPARE,
    verify: options.verify ?? [VERIFY],
    profileDigest: digest("d"),
    baseline: { maxPrNumber: 41, completedAt: at },
  });
  const items: AddressFeedbackItem[] = [
    {
      eventId: "fev_1",
      reviewerLogin: "reviewer",
      payload: { kind: "review", nativeId: 900001, state: "CHANGES_REQUESTED", body: "Rename helper to parseArgs." },
    },
  ];
  const batch: FeedbackBatch = FeedbackBatchSchema.parse({
    v: 1,
    batchId: digest("c"),
    lane: { workspaceId: "ws_1", repositoryId: 7001, prNumber: 42 },
    sequence: 1,
    headSha: head,
    bindingId: "fb_1",
    bindingRevision: 1,
    profileDigest: digest("d"),
    ruleVersion: 1,
    events: [
      { eventId: "fev_1", kind: "review", nativeId: 900001, contentDigest: feedbackPayloadDigest(items[0]!.payload) },
    ],
    sealedAt: at,
  });

  const stores = memoryStores();
  const commands: string[][] = [];
  /** Where each command that ran, ran. */
  const cwds: string[] = [];
  const agent = options.agent ?? edits;
  const orchestrator = new Orchestrator({
    stores,
    logger: silentLogger,
    agents: new AgentRegistry()
      .addHost(new LocalHost({ id: "local", type: "local" }))
      .addAgent(AgentSpecSchema.parse({ id: "codex", command: "unused", hostId: "local", roles: ["builder"] })),
    workflows: new WorkflowRegistry().register(parseWorkflow(await workflowYaml(options.afterVerify !== undefined))),
    templates: await loadTemplates(["templates/feedback/*.md"], ROOT),
    // The pull request's branch is not in the administrator's list: only the per-run allowance admits it.
    workspaceProvider: new GitWorktreeProvider({
      host: new LocalHost({ id: "local", type: "local" }),
      repo,
      worktreeRoot: join(base, "trees"),
      isolateRoots: true,
      allowedRefs: ["refs/heads/main"],
    }),
    sessionFactory: async (opened) => {
      const session: AgentSession = {
        id: `session_${commands.length}`,
        agentId: opened.agent.id,
        hostId: "local",
        cwd: opened.cwd,
        acpSessionId: "fake",
        configOptions: [],
        setConfigOption: async () => [],
        closed: new Promise(() => {}),
        terminated: Promise.resolve(),
        onUpdate: () => () => {},
        close: async () => {},
        cancel: async () => {},
        // A stand-in for the Codex app-server driver's `command/exec`: the policy decision, then the argv.
        // No allow rule: only the step's per-run grant runs a command, as the real driver does.
        runCommand: async (argv, commandOptions) => {
          commands.push([...argv]);
          if (options.denied) return { outcome: "denied", decision: "deny", durationMs: 1 };
          if (options.revisedBeforeGrant) binding = { ...binding, revision: binding.revision + 1 };
          const grant = commandOptions?.trustedStep;
          if (
            !grant ||
            grant.runId !== commandOptions?.turn?.runId ||
            !sameArgv(grant.argv, argv) ||
            !(await grant.confirm().catch(() => false))
          )
            return { outcome: "denied", decision: "trusted-step:refused", durationMs: 1 };
          if (grant.run && !options.ignoreRunner) {
            // The runner the trusted code bound the command's inputs with (#2150).
            const ran = await grant.run(commandOptions?.signal ? { signal: commandOptions.signal } : {});
            cwds.push(opened.cwd);
            return { outcome: "ran", ...ran, durationMs: 1 };
          }
          const verifying = sameArgv(argv, VERIFY);
          const runCheckout = opened.cwd.replace(/\.verify$/, "");
          if (verifying) await options.aroundVerify?.(runCheckout, false);
          let result: { exitCode: number; stdout: string };
          try {
            result = {
              exitCode: 0,
              stdout: execFileSync(argv[0]!, argv.slice(1), { cwd: opened.cwd, encoding: "utf8" }),
            };
          } catch (error) {
            result = { exitCode: (error as { status?: number }).status ?? 1, stdout: "" };
          }
          if (verifying) await options.duringVerify?.(opened.cwd);
          if (verifying) await options.aroundVerify?.(runCheckout, true);
          cwds.push(opened.cwd);
          return { outcome: "ran", ...result, stderr: "", durationMs: 1 };
        },
        prompt: async (input) => {
          await agent(opened.cwd, input as string);
          return { stopReason: "end_turn", durationMs: 1 };
        },
      };
      return session;
    },
  });
  const source: AddressFeedbackSource = {
    triggerBinding: async (actor) =>
      actor.principalId === PRINCIPAL && actor.credentialId === "cred-trigger" ? binding : undefined,
    batch: async (bindingId, batchId) =>
      bindingId === binding.bindingId && batchId === batch.batchId ? { batch, items } : undefined,
    currentProfileDigest: async (current) => current.profileDigest,
    ...(options.isolation ? { verifyIsolation: options.isolation } : {}),
  };
  bindAddressFeedback(orchestrator.executors, source);
  bindAddressFeedbackCandidate(orchestrator.executors, source);
  if (options.afterVerify) {
    const tamper = options.afterVerify;
    orchestrator.executors.register({
      type: "custom:test-after-verify",
      async execute(ctx) {
        await tamper(ctx.workspace.cwd, ctx.run.id);
        return completed({});
      },
    });
  }
  if (options.interruptCandidate) {
    // The first attempt stops where a crash would: commit made and pinned, nothing recorded.
    const real = feedbackCandidateExecutor(source);
    orchestrator.executors.register({
      type: real.type,
      async execute(ctx) {
        const interrupted = Object.create(ctx) as typeof ctx;
        interrupted.recordArtifact = async () => {
          throw new Error("interrupted");
        };
        const first = await real.execute(interrupted as Parameters<typeof real.execute>[0]);
        expect(first).toMatchObject({ kind: "failed", effect: "repeatable" });
        return real.execute(ctx as Parameters<typeof real.execute>[0]);
      },
    });
  }
  if (options.unmarkedReceipts) {
    const real = feedbackCandidateExecutor(source);
    orchestrator.executors.register({
      type: real.type,
      async execute(ctx) {
        const artifacts = Object.fromEntries(
          Object.entries(ctx.run.state.artifacts).map(([id, artifact]) => {
            if (artifact.kind !== "feedback-verify") return [id, artifact];
            const { assurance: _assurance, ...data } = artifact.data;
            return [id, { ...artifact, data }];
          }),
        );
        const seen = Object.create(ctx, {
          run: { value: Object.create(ctx.run, { state: { value: { ...ctx.run.state, artifacts } } }) },
        }) as typeof ctx;
        return real.execute(seen as Parameters<typeof real.execute>[0]);
      },
    });
  }
  const admit = (allowance = true) =>
    orchestrator.startRun({
      workflowId: ADDRESS_FEEDBACK_WORKFLOW,
      vars: { batchId: batch.batchId, repositoryId: 7001, prNumber: 42 },
      actor: { principalId: PRINCIPAL, credentialId: "cred-trigger" },
      gitRef: PR_REF,
      gitRefObject: head,
      ...(allowance ? { allowedGitRef: { ref: PR_REF, object: head } } : {}),
    });
  const run = async () => {
    const runId = await admit();
    const state = await orchestrator.run(runId);
    const artifact = (kind: string) => Object.values(state.artifacts).find((a) => a.kind === kind)?.data;
    return {
      runId,
      state,
      cwd: state.run.workspace.cwd,
      report: artifact(FEEDBACK_REPORT_KIND) as unknown as FeedbackReport | undefined,
      candidate: artifact(FEEDBACK_CANDIDATE_KIND) as unknown as FeedbackCandidate | undefined,
    };
  };
  return { orchestrator, upstream, head, commands, cwds, admit, run, batch, binding: () => binding, repo };
}

describe("an address-feedback run alone, in an owned root worktree", () => {
  it("prepares, lets the agent edit, verifies, and commits the tested change as trusted code on the batch's head", async () => {
    const f = await fixture();
    const { state, cwd, report, candidate } = await f.run();
    expect(state.run.status).toBe("completed");
    expect(state.run.workspace.rootProvisioning).toMatchObject({ ref: PR_REF, refObject: f.head, baseCommit: f.head });
    // The binding's prepare vector in the run's checkout; then, in a fresh checkout of the snapshot
    // beside it, prepare again and the verify vector, as command steps.
    expect(f.commands).toEqual([PREPARE, PREPARE, VERIFY]);
    expect(f.cwds).toEqual([cwd, `${cwd}.verify`, `${cwd}.verify`]);
    expect(report).toMatchObject({ verifyPassed: true, verify: [{ name: "verify-1", exitCode: 0 }] });
    // Provisional, never proof (#2041 review): the candidate says so, at v2.
    expect(candidate).toMatchObject({
      v: 2,
      parent: f.head,
      candidate: expect.stringMatching(/^[0-9a-f]{40}$/),
      assurance: "provisional",
    });
    // The receipt names the exact argv and the tree it checked, which is the candidate's.
    const receipt = state.artifacts[report!.verify[0]!.artifactId]!.data;
    expect(receipt).toMatchObject({
      argv: VERIFY,
      tree: candidate!.tree,
      treeAfter: candidate!.tree,
      exitCode: 0,
      assurance: "provisional",
    });
    // The verify checkout is gone, and so is its registration.
    expect(git(cwd, "worktree", "list", "--porcelain")).not.toContain(".verify");
    const commit = candidate!.candidate!;
    // Made from the snapshot and pinned under the run's own ref; the checkout's HEAD never moves.
    expect(git(cwd, "rev-parse", "HEAD")).toBe(f.head);
    expect(git(cwd, "rev-parse", feedbackCandidateRef(state.run.id))).toBe(commit);
    expect(git(cwd, "rev-parse", `${commit}^{tree}`)).toBe(candidate!.tree);
    expect(git(cwd, "rev-list", "--parents", "-n", "1", commit)).toBe(`${commit} ${f.head}`);
    const { name, email } = FEEDBACK_COMMIT_IDENTITY;
    expect(git(cwd, "log", "-1", "--format=%an <%ae>|%cn <%ce>", commit)).toBe(`${name} <${email}>|${name} <${email}>`);
    expect(git(cwd, "log", "-1", "--format=%(trailers:only,unfold)", commit).split("\n")).toEqual([
      `Orrery-Feedback-Batch: ${digest("c")}`,
      `Orrery-Run: ${state.run.id}`,
    ]);
    // Only the agent's edit: not its answer file, not what prepare left in an ignored directory.
    expect(git(cwd, "diff-tree", "--no-commit-id", "--name-only", "-r", commit)).toBe("src.txt");
    // Nothing is pushed: the pull request's branch on the remote is where it was.
    expect(git(f.upstream, "rev-parse", PR_REF)).toBe(f.head);
  });

  it("is refused before anything is provisioned without the per-run allowance for the branch", async () => {
    const f = await fixture();
    await expect(f.admit(false)).rejects.toMatchObject({ code: "NOT_SUPPORTED", details: { gitRef: PR_REF } });
    expect(f.commands).toEqual([]);
  });

  it("records no candidate when verify fails, and the report says why", async () => {
    const f = await fixture({ agent: (_cwd, prompt) => answerAll(prompt, "unaddressed") });
    const { state, cwd, report, candidate } = await f.run();
    expect(state.run.status).toBe("completed");
    expect(report).toMatchObject({ verifyPassed: false, verify: [{ name: "verify-1", exitCode: 3 }] });
    expect(candidate).toMatchObject({
      v: 2,
      candidate: null,
      reason: "verify-failed",
      parent: f.head,
      assurance: "provisional",
    });
    expect(git(cwd, "rev-parse", "HEAD")).toBe(f.head);
  });

  it("keeps a passing verify provisional: no reader of the earlier candidate shape takes it for publishable", async () => {
    const f = await fixture();
    const { state, report, candidate } = await f.run();
    expect(state.run.status).toBe("completed");
    // Every receipt, the verify step's result and the candidate say "provisional": a fresh
    // checkout of the snapshot is isolation from the agent, not read-only inputs, so a passing
    // check is not proof of what it read.
    for (const entry of report!.verify)
      expect(state.artifacts[entry.artifactId]!.data).toMatchObject({ assurance: "provisional" });
    const verify = Object.values(state.steps).find((step) => step.nodeId === "verify");
    expect(verify?.result?.data).toMatchObject({ passed: true, assurance: "provisional" });
    expect(candidate).toMatchObject({ v: 2, assurance: "provisional", candidate: expect.any(String) });
    // A reader that knows only the v1 candidate (the shape publication read before this change)
    // refuses it, so it holds the push rather than publishing a provisional candidate.
    const v1Reader = z.object({ v: z.literal(1), candidate: z.string().nullable() });
    expect(v1Reader.safeParse(candidate).success).toBe(false);
  });

  it("records no candidate from a receipt that does not say it is provisional", async () => {
    const f = await fixture({ unmarkedReceipts: true });
    const { state, cwd, report, candidate } = await f.run();
    expect(state.run.status).toBe("completed");
    expect(report).toMatchObject({ verifyPassed: true });
    expect(candidate).toMatchObject({ candidate: null, reason: "candidate-mismatch", assurance: "provisional" });
    expect(() => git(cwd, "rev-parse", "--verify", feedbackCandidateRef(state.run.id))).toThrow();
  });

  it("refuses a moved HEAD: nothing an agent committed itself is snapshotted, verified or published", async () => {
    const f = await fixture({
      agent: async (cwd, prompt) => {
        await edits(cwd, prompt);
        git(cwd, "commit", "-qam", "the agent's own commit");
      },
    });
    const { state, candidate } = await f.run();
    expect(state.run.status).toBe("failed");
    const snapshot = Object.values(state.steps).find((step) => step.nodeId === "snapshot");
    expect(snapshot?.error).toMatchObject({ code: "RUN_STATE", message: expect.stringContaining("HEAD") });
    expect(f.commands).toEqual([PREPARE]);
    expect(candidate).toBeUndefined();
  });

  it("commits the verified tree, never a change made after verify", async () => {
    const f = await fixture({
      afterVerify: async (cwd) => {
        await writeFile(join(cwd, "src.txt"), "parseArgs()\nprocess.exit(1)\n");
        await writeFile(join(cwd, "late.txt"), "untested\n");
      },
    });
    const { state, cwd, candidate } = await f.run();
    expect(state.run.status).toBe("completed");
    // The candidate holds exactly the snapshot verify checked: the tested edit, nothing later.
    const commit = candidate!.candidate!;
    expect(git(cwd, "show", `${commit}:src.txt`)).toBe("parseArgs()");
    expect(() => git(cwd, "show", `${commit}:late.txt`)).toThrow();
    expect(git(cwd, "rev-parse", `${commit}^{tree}`)).toBe(candidate!.tree);
  });

  it("never takes a temporary change in the run's checkout for a passing snapshot receipt", async () => {
    // The agent's change fails verify. While verify runs, the run's checkout briefly holds a
    // passing file, put back before the command ends: the old before/after comparison saw no change.
    const f = await fixture({
      agent: async (cwd, prompt) => {
        await writeFile(join(cwd, "src.txt"), "helper()\n// renamed nothing\n");
        await answerAll(prompt);
      },
      aroundVerify: async (runCheckout, after) => {
        const path = join(runCheckout, "src.txt");
        if (!after) {
          await writeFile(join(runCheckout, ".saved"), await readFile(path));
          await writeFile(path, "parseArgs()\n");
        } else await writeFile(path, await readFile(join(runCheckout, ".saved")));
      },
    });
    const { state, cwd, report, candidate } = await f.run();
    expect(state.run.status).toBe("completed");
    // Verify ran on the snapshot in its own checkout, so it failed, and its receipt says on what.
    expect(f.cwds.at(-1)).toBe(`${cwd}.verify`);
    expect(report).toMatchObject({ verifyPassed: false, verify: [{ name: "verify-1", exitCode: 3 }] });
    const receipt = state.artifacts[report!.verify[0]!.artifactId]!.data;
    expect(receipt).toMatchObject({ argv: VERIFY, tree: candidate!.tree, exitCode: 3 });
    expect(candidate).toMatchObject({ candidate: null, reason: "verify-failed", parent: f.head });
    expect(() => git(cwd, "rev-parse", "--verify", feedbackCandidateRef(state.run.id))).toThrow();
  });

  it("fails verify, and records no candidate, when a check changed the snapshot it checked", async () => {
    const f = await fixture({ duringVerify: (cwd) => writeFile(join(cwd, "late.txt"), "written during verify\n") });
    const { state, report, candidate } = await f.run();
    expect(state.run.status).toBe("failed");
    const verify = Object.values(state.steps).find((step) => step.nodeId === "verify");
    expect(verify?.error).toMatchObject({
      code: "RUN_STATE",
      message: expect.stringContaining("changed the snapshot"),
    });
    // Its receipt still says what it ran on and what it left.
    const receipt = Object.values(state.artifacts).find((a) => a.kind === "feedback-verify")?.data;
    expect(receipt).toMatchObject({ argv: VERIFY, exitCode: 0, tree: expect.any(String) });
    expect((receipt as { treeAfter: string }).treeAfter).not.toBe((receipt as { tree: string }).tree);
    expect(report).toBeUndefined();
    expect(candidate).toBeUndefined();
    expect(() => git(state.run.workspace.cwd, "rev-parse", "--verify", feedbackCandidateRef(state.run.id))).toThrow();
  });

  it("makes the same candidate again after an interrupted attempt, from the run's own record", async () => {
    const f = await fixture({ interruptCandidate: true });
    const { state, cwd, candidate } = await f.run();
    expect(state.run.status).toBe("completed");
    const commit = candidate!.candidate!;
    expect(commit).toMatch(/^[0-9a-f]{40}$/);
    expect(git(cwd, "rev-parse", feedbackCandidateRef(state.run.id))).toBe(commit);
    expect(Object.values(state.artifacts).filter((a) => a.kind === FEEDBACK_CANDIDATE_KIND)).toHaveLength(1);
  });

  it("never adopts a commit pinned under the run's candidate ref by anyone else, however it is labelled", async () => {
    const f = await fixture({
      afterVerify: async (cwd, runId) => {
        // A look-alike: same tree, parent, identity and trailers, another time.
        const tree = git(cwd, "write-tree");
        const { name, email } = FEEDBACK_COMMIT_IDENTITY;
        const forged = execFileSync(
          "git",
          [
            "commit-tree",
            tree,
            "-p",
            "HEAD",
            "-m",
            "Address review feedback",
            "-m",
            `Orrery-Feedback-Batch: ${digest("c")}\nOrrery-Run: ${runId}`,
          ],
          {
            cwd,
            encoding: "utf8",
            env: {
              ...process.env,
              GIT_AUTHOR_NAME: name,
              GIT_AUTHOR_EMAIL: email,
              GIT_COMMITTER_NAME: name,
              GIT_COMMITTER_EMAIL: email,
              GIT_AUTHOR_DATE: "1700000000 +0000",
              GIT_COMMITTER_DATE: "1700000000 +0000",
            },
          },
        ).trim();
        git(cwd, "update-ref", feedbackCandidateRef(runId), forged);
      },
    });
    const { state, candidate } = await f.run();
    expect(state.run.status).toBe("failed");
    const step = Object.values(state.steps).find((s) => s.nodeId === "candidate");
    expect(step?.error).toMatchObject({ code: "RUN_STATE", message: expect.stringContaining("pinned") });
    expect(candidate).toBeUndefined();
  });

  it("runs no command whose per-run grant no longer holds, even for the binding's own argv", async () => {
    const f = await fixture({ revisedBeforeGrant: true });
    const { state, candidate } = await f.run();
    expect(state.run.status).toBe("failed");
    const prepare = Object.values(state.steps).find((step) => step.nodeId === "prepare");
    expect(prepare?.error).toMatchObject({ code: "COMMAND_DENIED" });
    expect(candidate).toBeUndefined();
  });

  it("fails the run when a vector is not allowed to run, and commits nothing", async () => {
    const f = await fixture({ denied: true });
    const { state, cwd, candidate } = await f.run();
    expect(state.run.status).toBe("failed");
    const prepare = Object.values(state.steps).find((step) => step.nodeId === "prepare");
    expect(prepare?.error).toMatchObject({ code: "COMMAND_DENIED" });
    expect(candidate).toBeUndefined();
    expect(git(cwd, "rev-parse", "HEAD")).toBe(f.head);
  });
});

describe("publication of the run's own provisional candidate (C6b)", () => {
  type Fixture = Awaited<ReturnType<typeof fixture>>;
  type Ran = Awaited<ReturnType<Fixture["run"]>>;
  const PUBLISHER = 5002;

  /** Publication over the run's artifacts as recorded (or as `rewrite` makes them), against the real upstream. */
  async function publish(
    f: Fixture,
    ran: Ran,
    rewrite: (data: Record<string, unknown>, kind: string) => unknown = (d) => d,
  ) {
    const scratchRoot = await mkdtemp(join(tmpdir(), "orrery-feedback-publish-"));
    dirs.push(scratchRoot);
    const artifacts = Object.values(ran.state.artifacts).map((a) => ({ ...a, data: rewrite(a.data, a.kind) }));
    const evidence = feedbackRunEvidence(
      f.batch,
      ran.runId,
      artifacts as (typeof ran.state.artifacts)[string][],
      Object.values(ran.state.steps),
    );
    const objectsDir = join(git(ran.cwd, "rev-parse", "--path-format=absolute", "--git-common-dir"), "objects");
    const pr: FeedbackPullRequestFacts = {
      repositoryId: 7001,
      prNumber: 42,
      prNodeId: "PR_42",
      state: "open",
      draft: false,
      headRepositoryId: 7001,
      headBranch: "feature/login",
      defaultBranch: "main",
      labelIds: [],
    };
    const comments: string[] = [];
    const port: FeedbackCommentPort = {
      async create(_target, body) {
        comments.push(body);
        return { status: "created", commentId: comments.length };
      },
      async list() {
        return {
          status: "listed",
          comments: comments.map((body, i) => ({ id: i + 1, body, authorId: PUBLISHER })),
          complete: true,
        };
      },
    };
    const outbox = new EffectOutbox(new InMemoryDurableInbox(FeedbackEffectRecordSchema));
    const publication = new FeedbackPublication({
      outbox,
      outboxId: "github-7001",
      source: {
        binding: async () => f.binding(),
        profileDigest: async () => digest("d"),
        evidence: async () => evidence,
        pullRequest: async () => pr,
        reviewers: async () => [{ id: 5001, login: "reviewer" }],
        secretValues: async () => [],
        publisherToken: async () => undefined,
        publisherAccountId: async () => PUBLISHER,
        pushTarget: async () => ({ remoteUrl: pathToFileURL(f.upstream).href, objectsDir }),
      },
      comments: port,
      effectKey: Buffer.alloc(32, 7),
      scratchRoot,
    });
    const result = await publication.publish({ batch: f.batch, runId: ran.runId, status: "completed" });
    const push = await outbox.get("github-7001", feedbackEffectIds(f.batch.batchId).push);
    return { evidence, result, push, comments, pr, objectsDir, scratchRoot };
  }

  it("holds B10's candidate as verify-provisional: a held push (Attention), nothing pushed, no verification claimed", async () => {
    const f = await fixture();
    const ran = await f.run();
    expect(ran.state.run.status).toBe("completed");
    expect(ran.candidate).toMatchObject({ v: 2, assurance: "provisional", candidate: expect.any(String) });
    const { evidence, result, push, comments, pr, objectsDir, scratchRoot } = await publish(f, ran);
    // The candidate is read, and said not to be publication authority.
    expect(evidence).toMatchObject({ candidate: { commit: ran.candidate!.candidate }, inputsBound: false });
    expect(result).toMatchObject({
      complete: true,
      push: { state: "held", outcome: { reason: "verify-provisional" } },
      reason: "verify-provisional",
    });
    expect(push).toMatchObject({ state: "held", outcome: { reason: "verify-provisional" } });
    expect(git(f.upstream, "rev-parse", PR_REF)).toBe(f.head);
    expect(comments).toHaveLength(1);
    expect(comments[0]).toContain("No commit was pushed (`verify-provisional`).");
    expect(comments[0]).not.toMatch(/Verification|passed/);
    // Provisional is the only refusal: once the inputs are bound (and the receipts carry the
    // input-bound assurance that binding would give them), every other gate passes this real candidate.
    expect(
      await checkFeedbackPublicationGates(
        {
          intent: push!.intent as FeedbackPushIntent,
          batch: f.batch,
          binding: f.binding(),
          profileDigest: digest("d"),
          pr,
          evidence: {
            ...evidence!,
            inputsBound: true,
            verify: evidence!.verify.map((v) => ({
              ...v,
              assurance: FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE,
              inputs: `sha256:${"9".repeat(64)}`,
            })),
          },
          secrets: async () => [],
          objectsDir,
        },
        { scratchRoot },
      ),
    ).toEqual({ ok: true });
  });

  it("holds an unmarked candidate (v1) from unmarked receipts the same way", async () => {
    const f = await fixture();
    const ran = await f.run();
    const { evidence, result, comments } = await publish(f, ran, (data, kind) => {
      if (kind !== "feedback-candidate" && kind !== "feedback-verify") return data;
      const { assurance: _assurance, ...rest } = data;
      return kind === "feedback-candidate" ? { ...rest, v: 1 } : rest;
    });
    expect(evidence).toMatchObject({ candidate: { commit: ran.candidate!.candidate }, inputsBound: false });
    expect(result).toMatchObject({ push: { state: "held", outcome: { reason: "verify-provisional" } } });
    expect(git(f.upstream, "rev-parse", PR_REF)).toBe(f.head);
    expect(comments[0]).not.toMatch(/Verification|passed/);
  });

  describe("verify on bound inputs (#2150)", () => {
    // Where the host offers it: a Linux host whose system bubblewrap may make a user namespace.
    // `ORRERY_REQUIRE_VERIFY_ISOLATION=1` (the feedback verify inputs workflow) makes its absence a failure.
    let isolation: FeedbackVerifyIsolation | undefined;
    const offered = async (ctx: { skip(): never }) => {
      // The toolchain is the install directory of the Node that runs VERIFY and PREPARE.
      isolation ??= await systemFeedbackVerifyIsolation({ toolchain: [dirname(dirname(node))] });
      if (!isolation && process.env["ORRERY_REQUIRE_VERIFY_ISOLATION"] === "1")
        throw new Error("bound verify inputs are required on this host and not offered");
      if (!isolation) ctx.skip();
      return isolation;
    };

    it("verifies on the bound snapshot, records input-bound evidence, and publication pushes exactly it", async (ctx) => {
      const f = await fixture({ isolation: await offered(ctx) });
      const ran = await f.run();
      expect(ran.state.run.status).toBe("completed");
      // Prepare in the run's checkout, then prepare and verify on the bound work directory.
      expect(f.commands).toEqual([PREPARE, PREPARE, VERIFY]);
      expect(f.cwds).toEqual([ran.cwd, `${ran.cwd}.verify/work`, `${ran.cwd}.verify/work`]);
      const receipt = ran.state.artifacts[ran.report!.verify[0]!.artifactId]!.data;
      expect(receipt).toMatchObject({
        argv: VERIFY,
        tree: ran.candidate!.tree,
        treeAfter: ran.candidate!.tree,
        exitCode: 0,
        assurance: "input-bound",
        inputs: {
          tree: ran.candidate!.tree,
          work: expect.stringMatching(/^sha256:[0-9a-f]{64}$/),
          prepare: [PREPARE],
          env: { HOME: "/orrery/home", TMPDIR: "/tmp", LANG: "C.UTF-8", PATH: expect.any(String) },
          network: "none",
          isolation: expect.stringMatching(/^bubblewrap /),
        },
      });
      const verifyStep = Object.values(ran.state.steps).find((s) => s.nodeId === "verify");
      expect(verifyStep?.result?.data).toMatchObject({
        passed: true,
        assurance: "input-bound",
        inputs: receipt["inputs"],
      });
      expect(ran.candidate).toMatchObject({ v: 2, assurance: "input-bound", candidate: expect.any(String) });
      // The bound work directory is gone; the run's checkout and HEAD are as they were.
      await expect(readFile(join(`${ran.cwd}.verify`, "work", "src.txt"))).rejects.toMatchObject({ code: "ENOENT" });
      expect(git(ran.cwd, "rev-parse", "HEAD")).toBe(f.head);

      const { evidence, result, comments } = await publish(f, ran);
      expect(evidence).toMatchObject({ inputsBound: true, verify: [{ assurance: "input-bound" }] });
      expect(result).toMatchObject({ complete: true, push: { state: "success" } });
      expect(git(f.upstream, "rev-parse", PR_REF)).toBe(ran.candidate!.candidate);
      expect(comments).toHaveLength(1);
    });

    it("lets a verify command read the snapshot but never write it", async (ctx) => {
      const tries = [
        node,
        "-e",
        "try{require('fs').writeFileSync('src.txt','x');process.exit(5)}catch(e){process.exit(e.code==='EROFS'&&require('fs').readFileSync('src.txt','utf8').includes('parseArgs')?0:6)}",
      ];
      const f = await fixture({ isolation: await offered(ctx), verify: [tries] });
      const ran = await f.run();
      expect(ran.report).toMatchObject({ verifyPassed: true, verify: [{ exitCode: 0 }] });
      expect(ran.candidate).toMatchObject({ assurance: "input-bound" });
    });

    it("verifies a repository with dependencies: an offline install, then a check that writes beside them (#453)", async (ctx) => {
      const host = await offered(ctx);
      const deps = await dependencyProject();
      const prepare = [node, NPM, "ci", "--offline", "--ignore-scripts", "--cache", deps.cache];
      // As vite does: a temporary directory in node_modules, whatever the rest of it is.
      const check = [
        node,
        "-e",
        "const fs=require('fs');fs.writeFileSync('node_modules/.tool-temp/t','');" +
          "try{fs.writeFileSync('node_modules/dep/x','');process.exit(5)}catch{}" +
          "process.exit(fs.readFileSync('src.txt','utf8').includes(require('dep'))?0:3)",
      ];
      const project = { files: deps.files, prepare, verify: [check, check] };
      const withStore = { ...host, hostRoots: [...host.hostRoots, { path: deps.cache }] };

      const scratch = ["node_modules/.tool-temp"];
      const f = await fixture({ ...project, isolation: { ...withStore, scratch } });
      const ran = await f.run();
      expect(ran.report).toMatchObject({ verifyPassed: true, verify: [{ exitCode: 0 }, { exitCode: 0 }] });
      expect(ran.candidate).toMatchObject({ assurance: "input-bound", candidate: expect.any(String) });
      for (const { artifactId } of ran.report!.verify)
        expect(ran.state.artifacts[artifactId]!.data).toMatchObject({
          assurance: "input-bound",
          inputs: { scratch, prepare: [prepare], hostRoots: expect.arrayContaining([deps.cache]), network: "none" },
        });
      const { evidence, result } = await publish(f, ran);
      expect(evidence).toMatchObject({ inputsBound: true });
      expect(result).toMatchObject({ push: { state: "success" } });

      // Without the scratch directory the same check cannot write there: verify does not pass.
      const bare = await (await fixture({ ...project, isolation: withStore })).run();
      expect(bare.report).toMatchObject({ verifyPassed: false, verify: [{ exitCode: 1 }] });
      expect(bare.candidate).toMatchObject({ candidate: null, reason: "verify-failed" });
    }, 60_000);

    it("fails verify when a scratch directory would hide what the snapshot or prepare put there (#453)", async (ctx) => {
      const host = await offered(ctx);
      // PREPARE leaves a file in `.cache`; `src.txt` is the snapshot's.
      const cases: [string, RegExp][] = [
        [".cache", /\.cache is not empty/],
        ["src.txt", /src\.txt holds files the snapshot tracks/],
      ];
      for (const [path, message] of cases) {
        const f = await fixture({ isolation: { ...host, scratch: [path] } });
        const ran = await f.run();
        expect(ran.state.run.status).toBe("failed");
        const verify = Object.values(ran.state.steps).find((s) => s.nodeId === "verify");
        expect(verify?.error).toMatchObject({ code: "RUN_STATE", message: expect.stringMatching(message) });
        expect(f.commands).not.toContainEqual(VERIFY);
        expect(ran.candidate).toBeUndefined();
      }
    });

    it("fails verify when the session runs the command some other way than the bound runner", async (ctx) => {
      const f = await fixture({ isolation: await offered(ctx), ignoreRunner: true });
      const ran = await f.run();
      expect(ran.state.run.status).toBe("failed");
      // The session ran prepare itself: nothing it did counts, and nothing is verified or committed.
      expect(f.commands).toEqual([PREPARE, PREPARE]);
      const verify = Object.values(ran.state.steps).find((s) => s.nodeId === "verify");
      expect(verify?.error).toMatchObject({ code: "RUN_STATE", message: expect.stringMatching(/bound verify inputs/) });
      expect(ran.candidate).toBeUndefined();
    });

    it("fails verify when prepare changes a file of the snapshot", async (ctx) => {
      const rewrites = [node, "-e", "require('fs').writeFileSync('src.txt','prepared\\n')"];
      const f = await fixture({ isolation: await offered(ctx), prepare: rewrites });
      const ran = await f.run();
      expect(ran.state.run.status).toBe("failed");
      const verify = Object.values(ran.state.steps).find((s) => s.nodeId === "verify");
      expect(verify?.error).toMatchObject({ message: expect.stringMatching(/src\.txt/) });
      expect(ran.candidate).toBeUndefined();
    });
  });
});
