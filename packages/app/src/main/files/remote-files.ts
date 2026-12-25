/**
 * Files of runs for the page (#2537): the page asks for a file by its `FileRef`, the main process
 * asks the daemon what it is, and gives the page an address only this process can turn back into
 * a daemon and a file. This is where the parts meet: the table of addresses (`tokens.ts`), the
 * lane and transfers of the current connection (`lane.ts`, `transfer.ts`), the cache (`cache.ts`)
 * and what an address answers (`scheme.ts`). It knows nothing of Electron (`window-wiring.ts`).
 *
 * Every `open` asks the daemon, also for a file that is in the cache: whether this connection may
 * still have it is the daemon's to say.
 */
import { isDeepStrictEqual } from "node:util";
import { FILE_MAX_BYTES, FILES_READ_METHOD, FILES_STAT_METHOD, FilesStatParamsSchema } from "@orrery/protocol";
import type { FileHandle } from "../../files-bridge.js";
import type { FileCache } from "./cache.js";
import { Lane } from "./lane.js";
import { answer, refusal } from "./scheme.js";
import { TokenTable, type Grant, type LiveGrant } from "./tokens.js";
import { FileTransfer, type FilesClient, type TransferTiming } from "./transfer.js";

/** The connection as it is now. Losing and regaining the same daemon does not change it. */
export interface FilesConnection {
  /** Changes with the target and with the credential. */
  generation: string;
  /** How the cache remembers whose files these are (`holders.ts`). */
  holder: string;
  client: FilesClient;
  /** `hello.methods`, once a hello was answered. */
  methods: readonly string[] | undefined;
}

export interface RemoteFilesOptions {
  /** `undefined` while there is none, as after a refused credential. */
  connection(): FilesConnection | undefined;
  cache: FileCache;
  timing?: Partial<TransferTiming>;
}

/** What belongs to one connection and ends with it. */
interface Link {
  generation: string;
  holder: string;
  client: FilesClient;
  lane: Lane;
  ended: AbortController;
  transfers: Map<string, { transfer: FileTransfer; users: number }>;
}

/** How long the daemon may take to describe a file. It may have to hash it first. */
const STAT_TIMEOUT_MS = 60_000;

export class RemoteFiles {
  private link: Link | undefined;
  /** The page each window shows. Another object is another page. */
  private readonly pages = new Map<number, object>();
  private readonly tokens = new TokenTable((grant) => this.unuse(grant));
  /** Transfers being closed, so quitting waits for them. */
  private readonly closing = new Set<Promise<void>>();

  constructor(private readonly options: RemoteFilesOptions) {}

  /** `window.orrery.files.open`. Throws when the daemon refuses or cannot be reached. */
  async open(window: number, params: unknown): Promise<FileHandle> {
    const { ref } = FilesStatParamsSchema.parse(params);
    const link = this.current();
    const methods = this.options.connection()?.methods;
    if (!link || !methods) throw new Error("Not connected to a daemon");
    if (!methods.includes(FILES_STAT_METHOD) || !methods.includes(FILES_READ_METHOD)) return { state: "unsupported" };
    const page = this.page(window);
    // Through the lane too: describing files takes no more of the daemon's connections than reading.
    const { file, omitted } = await link.lane.run("interactive", () =>
      link.client.filesStat({ ref }, AbortSignal.any([link.ended.signal, AbortSignal.timeout(STAT_TIMEOUT_MS)])),
    );
    if (this.current() !== link || this.page(window) !== page)
      throw new Error("The connection or the page changed before the file was described");
    if (omitted) return { state: "omitted", reason: omitted.reason, detail: omitted.detail };
    if (!file || !isDeepStrictEqual(file.ref, ref) || file.size > FILE_MAX_BYTES)
      throw new Error("The daemon described another file than the one asked for");
    const { url } = this.tokens.issue({ window, view: file, transfer: this.use(link, file) });
    return {
      state: "ready",
      url,
      name: file.name,
      mediaType: file.mediaType,
      size: file.size,
      contentHash: file.contentHash,
      ...(file.redacted ? { redacted: true as const } : {}),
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
    this.pages.delete(window);
    this.tokens.endWindow(window);
  }

  /** The target or the credential may have changed. Ends every address of an earlier one. */
  connectionChanged(): void {
    this.current();
  }

  /** Quitting: ends every address and leaves the cache in order. */
  async close(): Promise<void> {
    await this.options.cache.close(() => {
      this.endLink();
      return Promise.all(this.closing);
    });
  }

  private page(window: number): object {
    const page = this.pages.get(window) ?? {};
    this.pages.set(window, page);
    return page;
  }

  /** The link of the connection as it is right now. */
  private current(): Link | undefined {
    const now = this.options.connection();
    if (this.link && (this.link.generation !== now?.generation || this.link.client !== now.client)) this.endLink();
    if (now && !this.link)
      this.link = {
        generation: now.generation,
        holder: now.holder,
        client: now.client,
        lane: new Lane(),
        ended: new AbortController(),
        transfers: new Map(),
      };
    return this.link;
  }

  private endLink(): void {
    this.tokens.endAll();
    this.link?.ended.abort();
    this.link = undefined;
  }

  /** One transfer for everyone who shows the same version of the same file. */
  private use(link: Link, view: Grant["view"]): FileTransfer {
    const key = JSON.stringify([view.contentHash, view.size, view.ref]);
    let entry = link.transfers.get(key);
    if (!entry || entry.transfer.failure) {
      const { client, lane, holder } = link;
      const { cache: store, timing } = this.options;
      const transfer = new FileTransfer({ view, client, lane, store, holder, ...(timing ? { timing } : {}) });
      entry = { transfer, users: 0 };
      link.transfers.set(key, entry);
    }
    entry.users += 1;
    return entry.transfer;
  }

  private unuse({ transfer }: Grant): void {
    const { transfers } = this.link!;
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
