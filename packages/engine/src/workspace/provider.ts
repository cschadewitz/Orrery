/**
 * WorkspaceProvider - decides *where* a run's agents work.
 *
 * The provider is asked once per run (child runs inherit the parent's workspace
 * unless a work item asks for its own). Implementations: local directory,
 * git worktree per work item (below), Kepler task worktrees, T3 Code threads
 * (see @orrery/integrations).
 */
import { execFile } from "node:child_process";
import { promisify } from "node:util";
import { OrreryError, type GitRefAllowance, type Request, type WorkItem, type Workspace } from "@orrery/core";

const execFileAsync = promisify(execFile);

export interface ProvisionInput {
  runId: string;
  workflowId: string;
  request?: Request | undefined;
  workItem?: WorkItem | undefined;
  parent?: Workspace | undefined;
  /**
   * A fully qualified branch or tag (`refs/heads/…`, `refs/tags/…`) the run works from (#883):
   * the provider fetches it from its fetch remote and gives the run its own checkout of it.
   * Only a provider with `checkRef` takes one, and only a ref its administrator allowed.
   */
  gitRef?: string | undefined;
  /**
   * The object `checkRef` saw `gitRef` name (a commit, or an annotated tag's tag object). The
   * provider fetches the ref and refuses when it now names anything else: the ref moved since
   * it was checked, and the caller must check it again.
   */
  gitRefObject?: string | undefined;
  /**
   * `gitRef` and the object it must name, when trusted composition allows it for this one run
   * beyond the administrator's `allowedRefs` (#1852, `DirectAdmissionAuthority.gitRefAllowance`).
   * Exact, never a pattern, and only together with `gitRefObject` equal to its `object`.
   */
  allowedGitRef?: GitRefAllowance | undefined;
  /**
   * The commit a run without a `gitRef` starts from (#2471), as `baseCommit()` named it earlier,
   * instead of what the base branch names now. Only a provider with `baseCommit` honours it.
   */
  baseCommit?: string | undefined;
}

/**
 * A git ref a run may name: a fully qualified branch or tag (`refs/heads/…`, `refs/tags/…`),
 * so Git's implicit short-name matching never picks between a branch and a tag. Never a
 * commit id (a commit the repository happens to hold has no provenance from the remote), an
 * option, a revision expression (`a..b`, `@{1}`, `^`, `~`, `:`), or a path a ref cannot be.
 * The provider still checks it with `git check-ref-format`.
 */
export const GIT_REF =
  /^refs\/(?:heads|tags)\/(?![-/.])(?!.*(?:\.\.|\/\/|@\{|\.lock(?:\/|$)|\/\.|\.$|\/$))[A-Za-z0-9._/+@-]{1,190}$/;

/** A full git object id, lowercase hex: SHA-1 or SHA-256. Never abbreviated. */
export const GIT_OBJECT = /^[a-f0-9]{40,64}$/;

/** Whether a per-run ref allowance (#1852) is well formed: a fully qualified ref and a full object id. */
export function gitRefAllowanceValid(allowance: GitRefAllowance): boolean {
  return (
    typeof allowance.ref === "string" &&
    typeof allowance.object === "string" &&
    GIT_REF.test(allowance.ref) &&
    GIT_OBJECT.test(allowance.object)
  );
}

/**
 * Whether the workspace administrator's `allowedRefs` (#883) admit `ref`: a pattern is a fully
 * qualified ref, matched exactly, or a prefix ending in `/*`, matching every ref under it.
 * No patterns admit nothing, so a `runs.admit` grant alone never selects a ref.
 *
 * `allowance` (#1852) also admits its own ref, exactly, never as a pattern. It names an object
 * too: whoever provisions from it must also require that object (`ProvisionInput.allowedGitRef`).
 */
export function refAllowed(ref: string, patterns: readonly string[] | undefined, allowance?: GitRefAllowance): boolean {
  if (allowance !== undefined && gitRefAllowanceValid(allowance) && ref === allowance.ref) return true;
  return (patterns ?? []).some((p) => (p.endsWith("/*") ? ref.startsWith(p.slice(0, -1)) : ref === p));
}
export function gitRefRefusal(ref: string, why: string): OrreryError {
  return new OrreryError("NOT_SUPPORTED", `git ref '${ref.slice(0, 200)}' cannot be used: ${why}`, {
    gitRef: ref.slice(0, 200),
  });
}
/**
 * The refusal for a ref that no longer names the object it was admitted with (#956): a
 * `gitRefRefusal` marked `moved`, so an admission can report it as final (`GIT_REF_MOVED`)
 * rather than as an incomplete admission to reconcile.
 */
export function gitRefMoved(ref: string, why: string): OrreryError {
  const refusal = gitRefRefusal(ref, why);
  return new OrreryError(refusal.code, refusal.message, { ...refusal.details, moved: true });
}
export function isGitRefMoved(error: unknown): error is OrreryError {
  return error instanceof OrreryError && error.code === "NOT_SUPPORTED" && error.details?.moved === true;
}

/** The refusal where the workspace's base branch names no commit in its repository (#2673). */
export function baseBranchMissing(branch: string): OrreryError {
  const name = branch.slice(0, 200);
  return new OrreryError(
    "CONFIG_INVALID",
    `The workspace's base branch '${name}' was not found in its repository, so no run can get a checkout. ` +
      "Set workspace.baseBranch to a branch the repository has.",
    { path: "workspace.baseBranch", baseBranch: name },
  );
}
export function isBaseBranchMissing(error: unknown): error is OrreryError {
  return error instanceof OrreryError && error.code === "CONFIG_INVALID" && error.details?.baseBranch !== undefined;
}

/** What a fork step's own checkout is made from (#1140). */
export interface ForkWorkspaceInput {
  /** The run's workspace, which the fork's checkout starts from (its committed state). */
  base: Workspace;
  runId: string;
  /** The fork step: its checkout and branch are named after it, one per attempt. */
  stepRunId: string;
}

export interface WorkspaceProvider {
  readonly name: string;
  provision(input: ProvisionInput): Promise<Workspace>;
  /**
   * Side-effect-free check, before a run naming `ref` is admitted, that this provider can give
   * it a checkout of that ref (#883). Resolves to the object the ref names now, which
   * provisioning is then bound to (`ProvisionInput.gitRefObject`). Absent: every ref is refused.
   * `allowedGitRef` is `ProvisionInput.allowedGitRef`: `ref` is allowed when it is exactly its
   * ref. The check only looks the ref up; the object it resolves to is the caller's to compare
   * with the allowance's, and provisioning refuses the allowance with any other pin.
   */
  checkRef?(ref: string, allowedGitRef?: GitRefAllowance): Promise<string>;
  /**
   * The commit a root run's own checkout would start from now (#2471), without changing anything.
   * Refuses when root runs get no checkout of their own, and with `baseBranchMissing` when the
   * base branch is not there (#2673), which a launch is then refused with. Absent: they never do.
   */
  baseCommit?(): Promise<string>;
  /**
   * A checkout of its own for a step that forks an earlier step's agent session (#1140), made
   * from `base` as it is now, so the fork and the session it branched never write the same files.
   * Absent: a fork step is refused with `NOT_SUPPORTED`.
   */
  forkWorkspace?(input: ForkWorkspaceInput): Promise<Workspace>;
  /** Recheck owned registration before attaching execution; never repairs or cleans up. */
  validate?(workspace: Workspace): Promise<void>;
  /** Optional cleanup hook (e.g. remove worktree) - never called automatically. */
  release?(workspace: Workspace): Promise<void>;
}

/** Branch prefix shared with GitWorktreeProvider, so a work item's branch has one name whichever provider made it. */
export const WORK_ITEM_BRANCH_PREFIX = "orrery/";

async function git(cwd: string, args: string[]): Promise<{ ok: boolean; out: string; err: string }> {
  try {
    const { stdout, stderr } = await execFileAsync("git", args, { cwd });
    return { ok: true, out: stdout.trim(), err: stderr.trim() };
  } catch (e) {
    const x = e as { stdout?: string; stderr?: string; message?: string };
    return { ok: false, out: (x.stdout ?? "").trim(), err: (x.stderr ?? x.message ?? "").trim() };
  }
}

/**
 * Runs work in one shared directory. When that directory is a git checkout and the run
 * is for a work item, the provider checks out `orrery/<slug>` (creating it from the current
 * HEAD if needed) so the branch an agent commits to is Orrery's choice, not a side effect of
 * the previous run, and records the branch it replaced as `previousBranch` (#139). The
 * previous branch is not restored: `release()` is never called by the orchestrator.
 */
export class LocalWorkspaceProvider implements WorkspaceProvider {
  readonly name = "local";
  constructor(
    private readonly cwd: string,
    private readonly hostId = "local",
  ) {}
  async provision(input: ProvisionInput): Promise<Workspace> {
    const base: Workspace = input.parent ?? { hostId: this.hostId, cwd: this.cwd, provider: this.name };
    if (!input.workItem) return base;
    const cwd = base.cwd;
    if (!(await git(cwd, ["rev-parse", "--is-inside-work-tree"])).ok) return base;
    const branch = `${WORK_ITEM_BRANCH_PREFIX}${input.workItem.slug}`;
    const head = await git(cwd, ["symbolic-ref", "--short", "-q", "HEAD"]);
    // A detached HEAD is recorded as the commit it points at.
    const current = head.ok && head.out ? head.out : (await git(cwd, ["rev-parse", "HEAD"])).out;
    if (current === branch) return { ...base, branch };
    const exists = (await git(cwd, ["rev-parse", "--verify", "--quiet", `refs/heads/${branch}`])).ok;
    const args = exists ? ["checkout", branch] : ["checkout", "-b", branch];
    const r = await git(cwd, args);
    if (!r.ok)
      throw new OrreryError("INTERNAL", `git checkout of ${branch} failed: ${r.err}`, {
        cwd,
        cmd: `git ${args.join(" ")}`,
      });
    return { ...base, branch, ...(current ? { previousBranch: current } : {}) };
  }
}
