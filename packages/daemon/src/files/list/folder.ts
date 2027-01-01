/**
 * One page of the files in one folder of a run (#2544), in the order of their paths.
 *
 * The names come from two places: the paths the run's own file tools wrote, and what git calls
 * changed since the commit the run began at. A page takes the next names of both together, and only
 * those are looked at on the host, in one batch or two. The host decides which of them are files that
 * may be served, by the rules of a `workspace` ref; the rest are left out without a word. It is asked
 * first, and also about no names: git is not run in a folder from which no file would be served.
 *
 * git is asked again for each page and gives every name, but no more than a page of them is kept, so
 * the number of changed files costs time on the host and no memory here.
 */
import type { WorkspaceEntry, WorkspaceReads } from "@orrery/agents";
import { WORKSPACE_PATH_MAX } from "@orrery/protocol";
import type { Folder } from "../workspace.js";
import type { Gap } from "./gaps.js";

export interface FolderFiles {
  folder: Folder;
  /** The paths the run's file tools wrote, relative to the folder where that is known, and by which step. */
  written: ReadonlyMap<string, string>;
  /** The commit git compares with; absent where none is recorded. */
  base?: string | undefined;
  /** Left out: what is on the list already, or is another step's. */
  without: ReadonlySet<string>;
}

export interface FolderPage {
  files: { entry: WorkspaceEntry; stepRunId?: string | undefined }[];
  /** The last name looked at; absent when there are no more. */
  next?: string | undefined;
  gaps: Gap[];
}

export async function pageOfFolder(
  reads: Pick<WorkspaceReads, "look" | "changes">,
  { folder, written, base, without }: FolderFiles,
  ask: { after: string; count: number; refuse: readonly string[]; isProtected: (name: string) => boolean },
): Promise<FolderPage> {
  const { after, count, refuse, isProtected } = ask;
  const { look, changes } = reads;
  if (!look) return { files: [], gaps: ["unsupported"] };
  const gaps = new Set<Gap>();
  /** Whether a name may be on the list, as far as the name goes. */
  const isListed = (name: string | undefined): name is string => {
    if (name !== undefined && isNameable(name) && !isProtected(name)) return true;
    gaps.add("names");
    return false;
  };
  const seen = async (paths: readonly string[]): Promise<Map<string, WorkspaceEntry> | Gap> => {
    const answer = await look({ root: folder.cwd, rootMayBeLink: folder.chosen, paths, refuse });
    if (answer.outcome !== "looked") return answer.outcome;
    return new Map(paths.flatMap((path, n) => (answer.files[n] ? [[path, answer.files[n]] as const] : [])));
  };

  // One more than the page holds says whether there is another.
  const names = new Smallest(count + 1);
  for (const name of written.keys()) if (isListed(name) && name > after && !without.has(name)) names.add(name);
  const fromTools = names.sorted();
  // Also when there are none: whether the host serves files of this folder at all.
  const byTools = await seen(fromTools);
  if (typeof byTools === "string") return { files: [], gaps: [byTools] };

  /** Where a tool's path leads when it is not the file's own: that place may be on the list by itself. */
  const elsewhere = new Set([...byTools].flatMap(([name, { path }]) => (path === name ? [] : [path])));
  const listedByGit = new Set<string>();
  if (base !== undefined) {
    if (!changes) return { files: [], gaps: ["unsupported"] };
    const answer = await changes({ root: folder.cwd, rootMayBeLink: folder.chosen, base }, (name) => {
      if (!isListed(name) || without.has(name)) return;
      if (elsewhere.has(name)) listedByGit.add(name);
      if (name > after && !written.has(name)) names.add(name);
    });
    if (answer.outcome === "gone") return { files: [], gaps: ["gone"] };
    if (answer.outcome === "listed")
      for (const gap of answer.gaps) gaps.add(gap === "time" || gap === "size" ? "limit" : gap);
    else gaps.add("changed");
  }

  const candidates = names.sorted();
  const page = candidates.slice(0, count);
  const unwritten = page.filter((name) => !written.has(name));
  const byGit = unwritten.length > 0 ? await seen(unwritten) : new Map<string, WorkspaceEntry>();
  if (typeof byGit === "string") return { files: [], gaps: [byGit] };
  const files: FolderPage["files"] = [];
  const given = new Set<string>();
  for (const name of page) {
    const entry = byTools.get(name) ?? byGit.get(name);
    if (!entry || given.has(entry.path)) continue;
    const { path } = entry;
    if (path !== name) {
      // A changed link is not a file of its own; a file reached through one is listed once, as itself.
      if (!byTools.has(name) || written.has(path) || listedByGit.has(path) || without.has(path)) continue;
      if (!isListed(path)) continue;
    }
    given.add(path);
    files.push({ entry, stepRunId: written.get(name) });
  }
  return { files, gaps: [...gaps], ...(candidates.length > count ? { next: page.at(-1) } : {}) };
}

/** Whether a `workspace` ref can carry the path. */
const isNameable = (path: string): boolean => path.length <= WORKSPACE_PATH_MAX && !/[\p{Cc}\p{Cs}]/u.test(path);

/** Keeps the first few of any number of names, in their order, each once. */
class Smallest {
  private names: string[] = [];
  private last: string | undefined;
  constructor(private readonly count: number) {}

  add(name: string): void {
    if (this.last !== undefined && name >= this.last) return;
    this.names.push(name);
    if (this.names.length >= 2 * this.count) this.sorted();
  }

  sorted(): string[] {
    this.names = [...new Set(this.names)].sort(byCode).slice(0, this.count);
    if (this.names.length === this.count) this.last = this.names.at(-1);
    return this.names.slice();
  }
}

/** The order of `<`, which the cursor compares by. */
const byCode = (a: string, b: string): number => (a < b ? -1 : a > b ? 1 : 0);
