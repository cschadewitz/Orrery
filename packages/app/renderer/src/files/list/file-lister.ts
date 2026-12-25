/**
 * The files of one run or step, read page by page through the bridge (#2544), with no React in it.
 *
 * - **One listing at a time.** The next page, a fresh look at a run that went on, and a try after a
 *   failure wait for the one under way.
 * - **Only while somebody looks.** Nothing is asked for while `active` is false. A listing that is
 *   under way then still answers, and nothing follows it.
 * - **It follows the run.** After `changed` the pages that are held are read again from the start
 *   and take the place of the old ones together, so the list never shrinks while it is read. A look
 *   waits a while after the one before, longer when that one took long.
 */
import type { FileEntry, FilesListParams, FilesListResult } from "@orrery/protocol";
import type { FilesBridge } from "../../../../src/files-bridge.js";

const FIRST_PAGE = 100;
const PAGE = 200;
/** The least time between two looks at a run that goes on, and how much longer than the last one took. */
export const FOLLOW_EVERY_MS = 5_000;
const REST = 10;

export interface ListedFile {
  /** For this list: the same for one ref however often it is read. */
  id: string;
  entry: FileEntry;
}

export interface FileListState {
  /** In the daemon's order. Absent until the first answer. */
  files?: readonly ListedFile[];
  /** There are further pages. */
  more: boolean;
  reading: boolean;
  /** The last listing was not answered. Nothing is asked for until `retry`, or until it is active again. */
  failed: boolean;
  /** The daemon's words for why files may be missing. */
  incomplete?: string | undefined;
  /** Files in the folder are left out, because this app may not read them. */
  withheld: boolean;
}

type Read = "first" | "next" | "again";

export class FileLister {
  private state: FileListState = { more: false, reading: false, failed: false, withheld: false };
  /** What is held, by the ref as text: one file is held once. */
  private held = new Map<string, ListedFile>();
  private readonly ids = new Map<string, string>();
  private cursor: string | undefined;
  private active = false;
  private wanted = false;
  private stale = false;
  private notBefore = 0;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private readonly listeners = new Set<() => void>();

  constructor(
    private readonly list: FilesBridge["list"],
    private readonly asked: Pick<FilesListParams, "runId" | "stepRunId">,
  ) {}

  read = (): FileListState => this.state;

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => void this.listeners.delete(listener);
  };

  /** Whether the list is on screen and the daemon can be asked. */
  setActive(active: boolean): void {
    if (active && !this.active) this.tell({ failed: false });
    this.active = active;
    this.go();
  }

  /** The run went on, so there may be other files. */
  changed(): void {
    this.stale = true;
    this.go();
  }

  /** The end of what is held is near. */
  readMore = (): void => {
    this.wanted = true;
    this.go();
  };

  retry = (): void => {
    this.tell({ failed: false });
    this.go();
  };

  private go(): void {
    clearTimeout(this.timer);
    const { files, reading, failed } = this.state;
    if (reading || failed || !this.active) return;
    if (files === undefined) void this.answer("first");
    else if (this.wanted && this.cursor !== undefined) void this.answer("next");
    else if (this.stale) {
      const wait = this.notBefore - Date.now();
      if (wait > 0) this.timer = setTimeout(() => this.go(), wait);
      else void this.answer("again");
    }
  }

  private async answer(read: Read): Promise<void> {
    const began = Date.now();
    this.tell({ reading: true });
    const failed = !(await this.pages(read));
    this.notBefore = Date.now() + Math.max(FOLLOW_EVERY_MS, REST * (Date.now() - began));
    this.tell({ reading: false, failed });
    this.go();
  }

  /** Whether the daemon answered. What is held changes once, at the end. */
  private async pages(read: Read): Promise<boolean> {
    const found = new Map(read === "next" ? this.held : []);
    const enough = read === "again" ? this.held.size : found.size + 1;
    let cursor = read === "next" ? this.cursor : undefined;
    if (read === "next") this.wanted = false;
    else this.stale = false;
    let page: FilesListResult;
    // A page may be empty and not be the last.
    do {
      const answer = await this.list({
        ...this.asked,
        limit: found.size === 0 ? FIRST_PAGE : PAGE,
        ...(cursor === undefined ? {} : { cursor }),
      });
      if (!answer.ok) {
        // The daemon started again and does not know the place any more.
        if (read === "next" && answer.error.code === "PROTOCOL_MESSAGE") return this.pages("again");
        this.wanted ||= read === "next";
        this.stale ||= read === "again";
        return false;
      }
      page = answer.result;
      for (const entry of page.entries) {
        const ref = JSON.stringify(entry.ref);
        const id = this.ids.get(ref) ?? `file-${this.ids.size}`;
        this.ids.set(ref, id);
        found.set(ref, { id, entry });
      }
      cursor = page.nextCursor;
      if (cursor !== undefined && found.size < enough && !this.active) {
        // Nobody looks any more. What was held stays, and is looked at again when somebody does.
        this.wanted ||= read === "next";
        this.stale ||= read === "again";
        return true;
      }
    } while (cursor !== undefined && found.size < enough);
    this.cursor = cursor;
    this.held = found;
    this.tell({
      files: [...found.values()],
      more: cursor !== undefined,
      incomplete: page.incomplete,
      withheld: page.withheld === true,
    });
    return true;
  }

  private tell(change: Partial<FileListState>): void {
    this.state = { ...this.state, ...change };
    for (const listener of [...this.listeners]) listener();
  }
}
