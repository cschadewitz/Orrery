/**
 * The `address-feedback` run alone, end to end (#1852, #453): an owned root worktree of a pull
 * request's branch, allowed for this run only and pinned to the batch's head; the binding's
 * prepare and verify vectors as command steps; a stand-in agent that edits; and the trusted
 * candidate commit. Real git, a real bare upstream, nothing pushed. No trigger, lane or publisher.
 */
import { execFileSync } from "node:child_process";
import { mkdtemp, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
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
import { memoryStores } from "@orrery/store";
import {
  ADDRESS_FEEDBACK_WORKFLOW,
  bindAddressFeedback,
  bindAddressFeedbackCandidate,
  FEEDBACK_CANDIDATE_KIND,
  FEEDBACK_COMMIT_IDENTITY,
  FEEDBACK_REPORT_KIND,
  feedbackPayloadDigest,
  GitWorktreeProvider,
  Orchestrator,
  type AddressFeedbackItem,
  type AddressFeedbackSource,
  type FeedbackCandidate,
  type FeedbackReport,
} from "../src/index.js";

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

async function fixture(options: { agent?: Agent; denied?: boolean } = {}) {
  const base = await mkdtemp(join(tmpdir(), "orrery-feedback-e2e-"));
  dirs.push(base);
  const repo = join(base, "repo");
  const upstream = join(base, "upstream.git");
  await mkdir(repo);
  git(repo, "init", "-q", "-b", "main");
  await writeFile(join(repo, "src.txt"), "helper()\n");
  await writeFile(join(repo, ".gitignore"), ".cache/\n");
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

  const binding: FeedbackBinding = FeedbackBindingSchema.parse({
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
    prepare: PREPARE,
    verify: [VERIFY],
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
  const agent = options.agent ?? edits;
  const orchestrator = new Orchestrator({
    stores,
    logger: silentLogger,
    agents: new AgentRegistry()
      .addHost(new LocalHost({ id: "local", type: "local" }))
      .addAgent(AgentSpecSchema.parse({ id: "codex", command: "unused", hostId: "local", roles: ["builder"] })),
    workflows: new WorkflowRegistry().register(
      parseWorkflow(await readFile(join(ROOT, "workflows/address-feedback.yaml"), "utf8")),
    ),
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
        runCommand: async (argv) => {
          commands.push([...argv]);
          if (options.denied) return { outcome: "denied", decision: "ask", durationMs: 1 };
          try {
            const stdout = execFileSync(argv[0]!, argv.slice(1), { cwd: opened.cwd, encoding: "utf8" });
            return { outcome: "ran", exitCode: 0, stdout, stderr: "", durationMs: 1 };
          } catch (error) {
            const status = (error as { status?: number }).status ?? 1;
            return { outcome: "ran", exitCode: status, stdout: "", stderr: "failed", durationMs: 1 };
          }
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
  };
  bindAddressFeedback(orchestrator.executors, source);
  bindAddressFeedbackCandidate(orchestrator.executors, source);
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
  return { orchestrator, upstream, head, commands, admit, run };
}

describe("an address-feedback run alone, in an owned root worktree", () => {
  it("prepares, lets the agent edit, verifies, and commits the tested change as trusted code on the batch's head", async () => {
    const f = await fixture();
    const { state, cwd, report, candidate } = await f.run();
    expect(state.run.status).toBe("completed");
    expect(state.run.workspace.rootProvisioning).toMatchObject({ ref: PR_REF, refObject: f.head, baseCommit: f.head });
    // The binding's prepare vector, then its verify vector, as command steps.
    expect(f.commands).toEqual([PREPARE, VERIFY]);
    expect(report).toMatchObject({ verifyPassed: true, verify: [{ name: "verify-1", exitCode: 0 }] });
    expect(candidate).toMatchObject({ v: 1, parent: f.head, candidate: expect.stringMatching(/^[0-9a-f]{40}$/) });
    const commit = candidate!.candidate!;
    expect(git(cwd, "rev-parse", "HEAD")).toBe(commit);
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
    expect(candidate).toMatchObject({ candidate: null, reason: "verify-failed", parent: f.head });
    expect(git(cwd, "rev-parse", "HEAD")).toBe(f.head);
  });

  it("publishes nothing an agent committed itself", async () => {
    const f = await fixture({
      agent: async (cwd, prompt) => {
        await edits(cwd, prompt);
        git(cwd, "commit", "-qam", "the agent's own commit");
      },
    });
    const { state, candidate } = await f.run();
    expect(state.run.status).toBe("completed");
    expect(candidate).toMatchObject({ candidate: null, reason: "candidate-mismatch", parent: f.head });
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
