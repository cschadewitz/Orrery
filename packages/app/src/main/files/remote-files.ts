/**
 * Files of runs for the page (#2537): the page asks for a file by its `FileRef`, the main process
 * asks the daemon what it is, and gives the page an address only this process can turn back into
 * a daemon and a file. This is where the parts meet: the table of addresses (`tokens.ts`), the
 * lane and transfers of the current connection (`lane.ts`, `transfer.ts`), the cache (`cache.ts`)
 * and what an address answers (`scheme.ts`). It knows nothing of Electron (`window-wiring.ts`).
 *
 * Every `open` asks the daemon, also for a file that is in the cache: whether this connection may
 * still have it is the daemon's to say. Only a daemon that cannot be asked leaves it unasked
 * (#2546): then a file opens if this connection was given that very record before and the file is
 * here, marked with when the daemon last said so. It is asked about as soon as the daemon can be;
 * if the answer is no longer that file, the address ends and the file is deleted. **Until then a
 * permission withdrawn on the daemon is not known here.**
 *
 * A file that is on screen can be asked about again (`newer`, #2545). A picture or a text that has
 * another version is fetched whole and checked before the page hears of it, and gets an address of
 * its own; the page releases the first one when it shows the other. Nothing is asked here unasked:
 * when to ask is the page's to decide, which knows whether anyone can see the file.
 */
import { isDeepStrictEqual } from "node:util";
import {
  FILE_MAX_BYTES,
  FILES_LIST_METHOD,
  FILES_READ_METHOD,
  FILES_STAT_METHOD,
  FilesStatParamsSchema,
  isTextMediaType,
  type FileField,
  type FileOmitted,
  type FileRef,
  type FilesListParams,
  type FilesListResult,
  type FileView,
} from "@orrery/protocol";
import { authenticationCode } from "../../client/auth.js";
import type { FileHandle, FileText, KeptFileChecked, NewerFile } from "../../files-bridge.js";
import type { FileCache } from "./cache.js";
import { FileFailure } from "./failure.js";
import { beginningOfText, endOfText, lineEnds } from "./file-text.js";
import { Lane, type Priority } from "./lane.js";
import { Pace, type PartSize } from "./pace.js";
import { pictureCutOff } from "./picture-end.js";
import { rememberedKey, workspaceDigest } from "./remembered.js";
import { answer, refusal, shownMediaType } from "./scheme.js";
import { TokenTable, type Grant, type LiveGrant } from "./tokens.js";
import { failureOf, FileTransfer, type FilesClient, type TransferStore, type TransferTiming } from "./transfer.js";

/** The connection as it is now. Losing and regaining the same daemon does not change it. */
export interface FilesConnection {
  /** Changes with the target and with the credential. */
  generation: string;
  /** How the cache remembers whose files these are (`holders.ts`). */
  holder: string;
  client: FilesClient;
  /** `hello.methods`, once a hello was answered. */
  methods: readonly string[] | undefined;
  /** `hello.fileFields`. */
  fields?: readonly string[] | undefined;
  /** The daemon cannot be asked just now, as far as the app knows. */
  offline?: boolean;
  /** The workspace the daemon proved to be. Without one nothing it says is remembered. */
  workspaceId?: string | undefined;
}

/** Whether the app's sign-in may read files in a workspace (`workspace-access.ts`). */
export interface WorkspaceRight {
  /** Rises whenever the app has signed in again to get it. */
  readonly signIns: number;
  /** Asked after a refusal. Waits for a sign-in that is under way. `undefined`: it could not be found out. */
  held(): Promise<boolean | undefined>;
}

const NOT_PERMITTED = "This sign-in may not read workspace files: it lacks the files.read permission.";

export interface RemoteFilesOptions {
  /** `undefined` while there is none, as after a refused credential. */
  connection(): FilesConnection | undefined;
  cache: FileCache;
  workspaceRight?: WorkspaceRight | undefined;
  /** A file that was shown unasked has been asked about. */
  onChecked?: (window: number, checked: KeptFileChecked) => void;
  timing?: Partial<TransferTiming>;
  /** For tests: in place of what is measured. */
  pace?: () => PartSize;
}

/** What belongs to one connection and ends with it. */
interface Link {
  generation: string;
  holder: string;
  /** The workspace the daemon proved to be, once it did. Another one is another link. */
  workspaceId: string | undefined;
  client: FilesClient;
  lane: Lane;
  pace: PartSize;
  ended: AbortController;
  transfers: Map<string, { transfer: FileTransfer; users: number; askedAt: number }>;
  /** Questions under way whether a file is still the version they name. */
  asked: Map<string, Promise<Described>>;
}

type Described =
  { file: FileView; omitted?: never; askedAt: number } | { file?: never; omitted: FileOmitted; askedAt: number };

const KNOWN_HASH: FileField = "knownHash";

/** A file on screen that its daemon was not asked about. */
interface Unasked {
  window: number;
  ref: FileRef;
  /** The record it is, by value. */
  key: string;
  /** What is shown, and the workspace it came from (`workspaceDigest`), whatever the cache remembers since. */
  view: FileView;
  workspace: string;
}

/** How long the daemon may take to describe a file. It may have to hash it first. */
const STAT_TIMEOUT_MS = 60_000;

/** How soon a daemon that could not be asked is asked again, while the app holds it to be there. */
const ASK_AGAIN_MS = 5_000;

/** Text that is not a picture too, as the page tells them apart (`file-kind.ts`). */
const isText = ({ mediaType }: FileView) => isTextMediaType(mediaType) && shownMediaType(mediaType) === undefined;

const changed = () =>
  new FileFailure("closed", undefined, "The connection or the page changed before the file was described");

export class RemoteFiles {
  private link: Link | undefined;
  /** The page each window shows, aborted when it is left. Another object is another page. */
  private readonly pages = new Map<number, AbortController>();
  private readonly tokens = new TokenTable((grant) => {
    this.unasked.delete(grant.url);
    this.unuse(grant);
  });
  /** By address. */
  private readonly unasked = new Map<string, Unasked>();
  private asking = false;
  private askAgain: NodeJS.Timeout | undefined;
  /** Aborted when the connection is lost, for a question that has another answer (`openKept`). */
  private lost = new AbortController();
  /** Transfers being closed, so quitting waits for them. */
  private readonly closing = new Set<Promise<void>>();

  constructor(private readonly options: RemoteFilesOptions) {}

  /** `window.orrery.files.open`. Throws when the daemon refuses, or cannot be reached and never gave the file. */
  async open(window: number, params: unknown): Promise<FileHandle> {
    const { ref } = FilesStatParamsSchema.parse(params);
    const link = this.current();
    const connection = this.options.connection();
    if (!link || !connection) throw new Error("Not connected to a daemon");
    const { methods, offline, workspaceId } = connection;
    if (methods && !(methods.includes(FILES_STAT_METHOD) && methods.includes(FILES_READ_METHOD)))
      return { state: "unsupported" };
    const page = this.page(window);
    const assertSame = () => {
      if (this.current() !== link || this.page(window) !== page) throw changed();
    };
    const kept = await this.options.cache.recall(link.holder, ref, workspaceId).catch(() => undefined);
    const openKept = async (): Promise<FileHandle | undefined> => {
      const transfer = kept && (await this.kept(link, kept.view));
      if (!transfer) return undefined;
      try {
        assertSame();
      } catch (error) {
        this.unuse({ transfer });
        throw error;
      }
      // The daemon may have said who it is since, while the file was checked.
      if (link.workspaceId !== undefined && workspaceDigest(link.workspaceId) !== kept.workspace) {
        this.unuse({ transfer });
        return undefined;
      }
      const handle = this.show(window, kept.view, transfer);
      this.unasked.set(handle.url, {
        window,
        ref,
        key: rememberedKey(link.holder, ref),
        view: kept.view,
        workspace: kept.workspace,
      });
      this.ask(ASK_AGAIN_MS);
      return { ...handle, lastChecked: new Date(kept.checkedAt).toISOString() };
    };
    if (offline || !methods) {
      const handle = await openKept();
      if (handle) return handle;
    }
    if (!methods) throw new Error("Not connected to a daemon");
    const { workspaceRight: right } = this.options;
    const signIns = right?.signIns;
    let described: Described;
    try {
      assertSame();
      described = await this.describe(link, ref, "interactive", {
        lost: kept && !offline ? this.lost.signal : undefined,
      });
    } catch (error) {
      const handle = !offline && failureOf(error).kind === "unavailable" ? await openKept() : undefined;
      if (handle) return handle;
      if (ref.kind !== "workspace" || !right || authenticationCode(error) !== "AUTH_FORBIDDEN") throw error;
      if ((await right.held()) === false) return { state: "not-permitted", detail: NOT_PERMITTED };
      if (right.signIns === signIns) throw error;
      // Refused under the sign-in before this one.
      assertSame();
      described = await this.describe(link, ref, "interactive");
    }
    assertSame();
    const { file, omitted, askedAt } = described;
    if (!file) return { state: "omitted", reason: omitted.reason, detail: omitted.detail };
    return this.show(window, file, this.use(link, file, askedAt));
  }

  /** `window.orrery.files.newer`. Throws when the daemon refuses, or cannot be reached. */
  async newer(window: number, url: string): Promise<NewerFile> {
    const link = this.current();
    const held = this.tokens.find(url, window);
    if (!link || !held) throw new FileFailure("closed");
    const assertSame = () => {
      if (this.current() !== link || held.ended.aborted) throw changed();
    };
    try {
      const { file, omitted, askedAt } = await this.askAbout(link, held.view);
      assertSame();
      if (!file) return { state: "omitted", reason: omitted.reason, detail: omitted.detail };
      if (file.contentHash === held.view.contentHash) return { state: "same" };
      const signal = AbortSignal.any([link.ended.signal, held.ended]);
      const added = await this.addedTo(link, held, file, signal);
      const transfer = this.use(link, file, askedAt);
      try {
        const type = shownMediaType(file.mediaType);
        const picture = type?.startsWith("image/") === true;
        if (picture || isText(file)) await transfer.whole(signal, "refresh");
        const unfinished = picture && (await pictureCutOff(type, transfer));
        await this.options.cache.outdated(link.holder, held.view.contentHash).catch(() => undefined);
        assertSame();
        return {
          state: "newer",
          file: this.show(window, file, transfer),
          ...(unfinished ? { unfinished } : {}),
          ...(added ? { added: { lines: added.lines } } : {}),
        };
      } catch (error) {
        this.unuse({ transfer });
        throw error;
      } finally {
        if (added) this.unuse(added);
      }
    } catch (error) {
      if (held.ended.aborted) throw changed();
      // Between the answer and the last piece it was written again, more often than the daemon keeps versions.
      if (failureOf(error).kind === "changed") return { state: "changing" };
      throw error;
    }
  }

  /** `window.orrery.files.text`. */
  async text(window: number, url: string, part?: "beginning"): Promise<FileText> {
    const held = this.grant(window, url);
    if (!held) throw new FileFailure("closed");
    if (!isText(held.view)) throw new FileFailure("refused", undefined, "This kind of file is not shown as text.");
    if (part === "beginning") return beginningOfText(held);
    await held.transfer.whole(held.ended);
    return endOfText(held.transfer);
  }

  /**
   * Fetches a file nobody has asked for and keeps it (`ahead.ts`), one call at a time and only while
   * nothing else is asked for. Resolves with the bytes that took: none for a file that is here
   * already, is larger than `maxBytes` or is not sent. Throws a `FileFailure`.
   */
  async ahead(ref: FileRef, maxBytes: number): Promise<number> {
    const link = this.current();
    if (!link) throw new FileFailure("closed");
    try {
      const { file, askedAt } = await this.describe(link, ref, "idle");
      if (this.link !== link) throw new FileFailure("closed");
      if (!file || file.size > maxBytes) return 0;
      if (await this.options.cache.holds(file.contentHash, file.size, link.holder)) return 0;
      const transfer = this.use(link, file, askedAt);
      try {
        await transfer.whole(link.ended.signal, "idle");
      } finally {
        this.unuse({ transfer });
      }
      return file.size;
    } catch (error) {
      throw link.ended.signal.aborted ? new FileFailure("closed", error) : failureOf(error);
    }
  }

  /** Another call for a file nobody has asked for yet, in the same one place. */
  idle<T>(work: (signal: AbortSignal) => Promise<T>): Promise<T> {
    const link = this.current();
    if (!link) return Promise.reject(new FileFailure("closed"));
    return link.lane.run("idle", () =>
      work(AbortSignal.any([link.ended.signal, AbortSignal.timeout(STAT_TIMEOUT_MS)])),
    );
  }

  /**
   * The connection as it is now, for an action on every file of a run (`save-all.ts`): the list of
   * them, and `ended` for when the connection changes or the page is left. `undefined`: there is no
   * daemon, or it does not list files.
   */
  connected(
    window: number,
  ): { ended: AbortSignal; list: (params: FilesListParams) => Promise<FilesListResult> } | undefined {
    const link = this.current();
    if (!link || !this.options.connection()?.methods?.includes(FILES_LIST_METHOD)) return undefined;
    const ended = AbortSignal.any([link.ended.signal, this.page(window).signal]);
    return {
      ended,
      list: (params) =>
        link.lane.run("interactive", () =>
          link.client.filesList(params, AbortSignal.any([ended, AbortSignal.timeout(STAT_TIMEOUT_MS)])),
        ),
    };
  }

  /** `window.orrery.files.release`. An address that is not this window's is ignored. */
  release(window: number, url: string): void {
    this.tokens.release(url, window);
  }

  /** What an address of this window stands for, for what the app does with the file itself (`file-actions.ts`). */
  grant(window: number, url: string): LiveGrant | undefined {
    this.current();
    return this.tokens.find(url, window);
  }

  /** What the address answers `window`. `undefined`: nobody could say which window asks. */
  async handle(request: Pick<Request, "url" | "method" | "headers">, window: number | undefined): Promise<Response> {
    this.current();
    const grant = window === undefined ? undefined : this.tokens.find(request.url, window);
    return grant ? answer(request, grant) : refusal(404);
  }

  /** The window closed, or left the page it showed. */
  windowGone(window: number): void {
    this.pages.get(window)?.abort();
    this.pages.delete(window);
    this.tokens.endWindow(window);
  }

  /**
   * The target, the credential or whether the daemon can be asked may have changed. Ends every
   * address of an earlier connection, and asks about what was shown unasked.
   */
  connectionChanged(): void {
    this.current();
    if (this.options.connection()?.offline) this.lost.abort();
    else if (this.lost.signal.aborted) this.lost = new AbortController();
    this.ask();
  }

  /** Quitting: ends every address and leaves the cache in order. */
  async close(): Promise<void> {
    await this.options.cache.close(() => {
      this.endLink();
      return Promise.all(this.closing);
    });
  }

  private page(window: number): AbortController {
    const page = this.pages.get(window) ?? new AbortController();
    this.pages.set(window, page);
    return page;
  }

  /** The link of the connection as it is right now. */
  private current(): Link | undefined {
    const now = this.options.connection();
    const { link } = this;
    if (
      link &&
      (link.generation !== now?.generation ||
        link.client !== now.client ||
        (link.workspaceId !== undefined && now.workspaceId !== undefined && link.workspaceId !== now.workspaceId))
    )
      this.endLink();
    if (now && !this.link)
      this.link = {
        generation: now.generation,
        holder: now.holder,
        workspaceId: undefined,
        client: now.client,
        lane: new Lane(),
        pace: this.options.pace?.() ?? new Pace(),
        ended: new AbortController(),
        transfers: new Map(),
        asked: new Map(),
      };
    if (this.link && this.link.workspaceId === undefined && now?.workspaceId !== undefined) {
      this.link.workspaceId = now.workspaceId;
      // Kept from another workspace behind the same address: no answer of this one can speak for it.
      const proved = workspaceDigest(now.workspaceId);
      for (const [url, { workspace }] of [...this.unasked]) if (workspace !== proved) this.end(url);
    }
    return this.link;
  }

  private endLink(): void {
    clearTimeout(this.askAgain);
    const unasked = [...this.unasked];
    this.tokens.endAll();
    this.link?.ended.abort();
    // What is left was fetched for nobody yet.
    for (const { transfer } of this.link?.transfers.values() ?? []) this.finish(transfer);
    this.link = undefined;
    for (const [url, { window }] of unasked) this.options.onChecked?.(window, { url, state: "ended" });
  }

  /**
   * What the daemon says the file is. Its answer is also the answer for every showing of that
   * record it was not asked about, and for what is remembered of it. A showing is compared with
   * the answer itself: what the cache remembers may have been cleared or replaced since.
   */
  private async describe(
    link: Link,
    ref: FileRef,
    priority: Priority,
    { lost, known }: { lost?: AbortSignal | undefined; known?: FileView } = {},
  ): Promise<Described> {
    const askedAt = Date.now();
    const { cache } = this.options;
    const knownHash = known && this.options.connection()?.fields?.includes(KNOWN_HASH) ? known.contentHash : undefined;
    const signals = [link.ended.signal, AbortSignal.timeout(STAT_TIMEOUT_MS), ...(lost ? [lost] : [])];
    try {
      // Through the lane too: describing files takes no more of the daemon's connections than reading.
      const { unchanged, contentHash, omitted, ...described } = await link.lane.run(priority, async () => {
        const asked = performance.now();
        const answer = await link.client.filesStat(
          { ref, ...(knownHash === undefined ? {} : { knownHash }) },
          AbortSignal.any(signals),
        );
        link.pace.answered(performance.now() - asked);
        return answer;
      });
      const file = unchanged && contentHash === knownHash ? known : described.file;
      if (this.link !== link) throw changed();
      if (omitted) {
        await this.withdraw(link, ref);
        return { omitted, askedAt };
      }
      if (!file || !isDeepStrictEqual(file.ref, ref) || file.size > FILE_MAX_BYTES)
        throw new FileFailure("damaged", undefined, "The daemon described another file than the one asked for");
      const before = await cache.recall(link.holder, ref, undefined).catch(() => undefined);
      if (this.link !== link) throw changed();
      const proved = link.workspaceId === undefined ? undefined : workspaceDigest(link.workspaceId);
      for (const [url, { view, workspace }] of this.showing(link, ref))
        if (workspace !== proved || view.contentHash !== file.contentHash || view.size !== file.size) this.end(url);
      if (before && before.view.contentHash !== file.contentHash) await this.withdraw(link, ref);
      this.remember(link, file, askedAt);
      for (const [url, { window }] of this.showing(link, ref)) {
        this.unasked.delete(url);
        this.options.onChecked?.(window, { url, state: "current" });
      }
      return { file, askedAt };
    } catch (error) {
      if (this.link === link && failureOf(error).kind === "refused") await this.withdraw(link, ref);
      throw error;
    }
  }

  /** Whether the file is still `known`. One question for everyone who asks that at the same time. */
  private askAbout(link: Link, known: FileView): Promise<Described> {
    const key = JSON.stringify([known.ref, known.contentHash]);
    const asked =
      link.asked.get(key) ??
      this.describe(link, known.ref, "refresh", { known }).finally(() => {
        link.asked.delete(key);
      });
    link.asked.set(key, asked);
    return asked;
  }

  /**
   * Fetches what `file` has more than the text at `held`, if it is that text with something after
   * it, and says how many lines that is. The whole is in the cache under its own hash while the
   * transfer is in use. `undefined`: it is another text, or the earlier one is not all here.
   */
  private async addedTo(
    link: Link,
    held: LiveGrant,
    file: FileView,
    signal: AbortSignal,
  ): Promise<{ transfer: FileTransfer; lines: number } | undefined> {
    const earlier = held.transfer;
    if (!isText(file) || !isText(held.view) || !earlier.complete || earlier.failure || file.size <= earlier.size)
      return undefined;
    const key = JSON.stringify(["added", held.view.contentHash, file.contentHash, file.size, file.ref]);
    const { transfer } = this.join(link, key, file, this.options.cache, earlier);
    try {
      await transfer.whole(signal, "refresh");
      return { transfer, lines: await lineEnds(transfer, earlier.size) };
    } catch (error) {
      this.unuse({ transfer });
      if (transfer.failure?.kind === "damaged") return undefined;
      throw error;
    }
  }

  /** The addresses that show this record unasked. */
  private showing(link: Link, ref: FileRef): [string, Unasked][] {
    const key = rememberedKey(link.holder, ref);
    return [...this.unasked].filter(([, file]) => file.key === key);
  }

  /**
   * The daemon's answer is not the file it gave before: whatever shows that one unasked ends, and
   * the file is deleted. One that was described when it was opened keeps its address, as before.
   */
  private async withdraw(link: Link, ref: FileRef): Promise<void> {
    for (const [url] of this.showing(link, ref)) this.end(url);
    await Promise.all(this.closing);
    await this.options.cache.disown(link.holder, ref);
  }

  /**
   * Asks about every file shown unasked, after `delay`. While the app holds the daemon to be away
   * nothing is asked: its coming back leads here again. One that could not be asked although the
   * daemon should be there is asked again a little later.
   */
  private ask(delay = 0): void {
    clearTimeout(this.askAgain);
    if (this.unasked.size === 0 || this.asking) return;
    this.askAgain = setTimeout(() => void this.askNow(), delay).unref();
  }

  private async askNow(): Promise<void> {
    const link = this.current();
    const connection = this.options.connection();
    if (!link || !connection?.methods || connection.offline || this.asking) return;
    this.asking = true;
    for (const [url, { ref }] of [...this.unasked]) {
      if (!this.unasked.has(url)) continue;
      try {
        await this.describe(link, ref, "interactive", { lost: this.lost.signal });
      } catch (error) {
        if (failureOf(error).kind === "unavailable") break;
        // Answered, and with nothing that can be read as this file.
        this.end(url);
      }
    }
    this.asking = false;
    this.ask(ASK_AGAIN_MS);
  }

  private end(url: string): void {
    const file = this.unasked.get(url);
    if (!file) return;
    this.tokens.release(url, file.window);
    this.options.onChecked?.(file.window, { url, state: "ended" });
  }

  private remember(link: Link, view: FileView, askedAt: number): void {
    const workspaceId = this.options.connection()?.workspaceId;
    if (this.link !== link || workspaceId === undefined) return;
    // Not remembering costs only the offline copy.
    this.options.cache.remember(link.holder, workspaceId, view, askedAt).catch(() => undefined);
  }

  private show(window: number, view: FileView, transfer: FileTransfer): Extract<FileHandle, { state: "ready" }> {
    const { url } = this.tokens.issue({ window, view, transfer });
    const { name, mediaType, size, contentHash, redacted } = view;
    return { state: "ready", url, name, mediaType, size, contentHash, ...(redacted ? { redacted } : {}) };
  }

  /** One transfer for everyone who shows the same version of the same file. */
  private use(link: Link, view: FileView, askedAt: number): FileTransfer {
    const entry = this.join(link, JSON.stringify([view.contentHash, view.size, view.ref]), view, this.options.cache);
    entry.askedAt = askedAt;
    return entry.transfer;
  }

  /** The file as the cache has it, all of it checked now, and never fetched. `undefined`: it is not there. */
  private async kept(link: Link, view: FileView): Promise<FileTransfer | undefined> {
    const { cache } = this.options;
    const store: TransferStore = {
      open: (...file) => cache.open(...file),
      stage: () => Promise.reject(new Error("The file is not on this computer")),
    };
    const { transfer } = this.join(link, JSON.stringify(["kept", view.contentHash, view.size, view.ref]), view, store);
    try {
      await transfer.whole(link.ended.signal);
      return transfer;
    } catch {
      this.unuse({ transfer });
      return undefined;
    }
  }

  private join(link: Link, key: string, view: FileView, store: TransferStore, startsAs?: FileTransfer) {
    let entry = link.transfers.get(key);
    if (!entry || entry.transfer.failure) {
      const { client, lane, pace, holder } = link;
      const { timing } = this.options;
      const added = {
        transfer: new FileTransfer({
          view,
          client,
          lane,
          pace,
          store,
          holder,
          onWhole: () => {
            if (added.askedAt > 0) this.remember(link, view, added.askedAt);
          },
          ...(timing ? { timing } : {}),
          ...(startsAs ? { startsAs } : {}),
        }),
        users: 0,
        askedAt: 0,
      };
      entry = added;
      link.transfers.set(key, entry);
    }
    entry.users += 1;
    return entry;
  }

  private unuse({ transfer }: Pick<Grant, "transfer">): void {
    // Its connection ended, and ended it.
    const transfers = this.link?.transfers ?? new Map<string, never>();
    for (const [key, entry] of transfers) {
      if (entry.transfer !== transfer) continue;
      entry.users -= 1;
      if (entry.users > 0) return;
      transfers.delete(key);
    }
    this.finish(transfer);
  }

  private finish(transfer: FileTransfer): void {
    const closed = transfer.close().finally(() => this.closing.delete(closed));
    this.closing.add(closed);
  }
}
