/**
 * One git worktree and branch per work item, created on the agent's host via
 * `git worktree add`. Works for remote hosts too because it only uses
 * AgentHost.exec.
 */
import { type AgentHost, shellQuote } from "@orrery/agents";
import { OrreryError, type GitRefAllowance, type Workspace } from "@orrery/core";
import {
  gitRefRefusal,
  type ForkWorkspaceInput,
  type ProvisionInput,
  WORK_ITEM_BRANCH_PREFIX,
  type WorkspaceProvider,
} from "./provider.js";
import { OwnedRootWorktree } from "./owned-root-worktree.js";

export interface GitWorktreeProviderOptions {
  host: AgentHost;
  /** Path of the main checkout on the host. */
  repo: string;
  /** Directory under which worktrees are created. Defaults to `<repo>/../<repo-name>-worktrees`. */
  worktreeRoot?: string;
  baseBranch?: string;
  branchPrefix?: string;
  isolateRoots?: boolean;
  /** The git remote a run's named ref is fetched from (#883). Default `origin`. */
  fetchRemote?: string;
  /**
   * The refs a delegated run may name (#883): fully qualified refs, or prefixes ending in `/*`.
   * Empty or absent, every ref is refused.
   */
  allowedRefs?: readonly string[];
  /** Deadline for each remote Git operation a ref needs. Default 30s to list, 120s to fetch. */
  remoteTimeoutMs?: number;
}

export class GitWorktreeProvider implements WorkspaceProvider {
  readonly name = "git-worktree";
  constructor(private readonly o: GitWorktreeProviderOptions) {}

  /** Only an owned root (`isolateRoots`) takes a named ref: each such run gets its own checkout. */
  async checkRef(ref: string, allowedGitRef?: GitRefAllowance): Promise<string> {
    if (!this.o.isolateRoots)
      throw gitRefRefusal(ref, "the remote's workspace gives runs their own checkout only with isolateRoots");
    return new OwnedRootWorktree(this.o).checkRef(ref, allowedGitRef);
  }

  baseCommit(): Promise<string> {
    return new OwnedRootWorktree(this.o).baseCommit();
  }

  async provision(input: ProvisionInput): Promise<Workspace> {
    const host = this.o.host;
    if (input.gitRef && (input.workItem || input.parent || !this.o.isolateRoots))
      throw gitRefRefusal(input.gitRef, "only a root run of an isolateRoots workspace takes a ref");
    if (!input.workItem && !input.parent && this.o.isolateRoots) return new OwnedRootWorktree(this.o).provision(input);
    // Runs without a work item (e.g. the program run itself) work in the main checkout.
    if (!input.workItem)
      return input.parent ?? { hostId: host.id, cwd: this.o.repo, repo: this.o.repo, provider: this.name };
    const slug = input.workItem.slug;
    const branch = `${this.o.branchPrefix ?? WORK_ITEM_BRANCH_PREFIX}${slug}`;
    const root =
      this.o.worktreeRoot ??
      host.joinPath(this.o.repo, "..", `${this.o.repo.split(/[\\/]/).filter(Boolean).pop() ?? "repo"}-worktrees`);
    const dir = host.joinPath(root, slug);
    if (await host.fs.exists(dir)) return { hostId: host.id, cwd: dir, repo: this.o.repo, branch, provider: this.name };
    await host.fs.mkdirp(root);
    const base = this.o.baseBranch ?? "main";
    const exists = await host.exec(`git rev-parse --verify --quiet refs/heads/${shellQuote(branch)}`, {
      cwd: this.o.repo,
    });
    const cmd =
      exists.code === 0
        ? `git worktree add ${shellQuote(dir)} ${shellQuote(branch)}`
        : `git worktree add -b ${shellQuote(branch)} ${shellQuote(dir)} ${shellQuote(base)}`;
    const r = await host.exec(cmd, { cwd: this.o.repo });
    if (r.code !== 0) throw new OrreryError("INTERNAL", `git worktree add failed: ${r.stderr.trim()}`, { cmd, dir });
    return { hostId: host.id, cwd: dir, repo: this.o.repo, branch, provider: this.name };
  }

  /**
   * A fork step's own worktree (#1140): `<worktreeRoot>/forks/<stepRunId>` on a new branch
   * `<branchPrefix>forks/<stepRunId>`, from the commit the run's workspace has checked out now.
   * Uncommitted changes in the run's workspace are not carried over. An attempt that was
   * interrupted finds its own worktree again; anything else already at that path is refused.
   */
  async forkWorkspace(input: ForkWorkspaceInput): Promise<Workspace> {
    const host = this.o.host;
    const base = input.base;
    if (!/^[A-Za-z0-9_-]{1,128}$/.test(input.stepRunId))
      throw new OrreryError("INTERNAL", "a fork's step run id cannot name a worktree", { stepRunId: input.stepRunId });
    if (base.hostId !== host.id)
      throw new OrreryError("NOT_SUPPORTED", `a fork's worktree is made on host ${host.id}, not ${base.hostId}`, {
        hostId: base.hostId,
      });
    const root =
      this.o.worktreeRoot ??
      host.joinPath(this.o.repo, "..", `${this.o.repo.split(/[\\/]/).filter(Boolean).pop() ?? "repo"}-worktrees`);
    const dir = host.joinPath(root, "forks", input.stepRunId);
    const branch = `${this.o.branchPrefix ?? WORK_ITEM_BRANCH_PREFIX}forks/${input.stepRunId}`;
    const workspace: Workspace = { hostId: host.id, cwd: dir, repo: this.o.repo, branch, provider: this.name };
    if (await host.fs.exists(dir)) {
      const on = await host.exec("git symbolic-ref --short -q HEAD", { cwd: dir });
      if (on.code === 0 && on.stdout.trim() === branch) return workspace;
      throw new OrreryError(
        "RUN_STATE",
        `a fork's worktree path is taken by something Orrery did not make for it: ${dir}`,
        {
          dir,
        },
      );
    }
    const head = await host.exec("git rev-parse --verify HEAD^{commit}", { cwd: base.cwd });
    const commit = head.stdout.trim();
    if (head.code !== 0 || !/^[0-9a-f]{40,64}$/.test(commit))
      throw new OrreryError("RUN_STATE", "the run's workspace has no commit checked out to fork from", {
        cwd: base.cwd,
      });
    await host.fs.mkdirp(host.joinPath(root, "forks"));
    const cmd = `git worktree add -b ${shellQuote(branch)} ${shellQuote(dir)} ${shellQuote(commit)}`;
    const r = await host.exec(cmd, { cwd: this.o.repo });
    if (r.code !== 0) throw new OrreryError("INTERNAL", `git worktree add failed: ${r.stderr.trim()}`, { cmd, dir });
    return workspace;
  }

  async validate(ws: Workspace): Promise<void> {
    if (ws.rootProvisioning) await new OwnedRootWorktree(this.o).validate(ws);
  }

  async release(ws: Workspace): Promise<void> {
    if (ws.rootProvisioning)
      throw new OrreryError(
        "RUN_STATE",
        "Owned root worktrees require explicit reconciliation; automatic removal is refused",
      );
    if (ws.provider !== this.name || !ws.repo) return;
    await this.o.host.exec(`git worktree remove --force ${shellQuote(ws.cwd)}`, { cwd: ws.repo });
  }
}
