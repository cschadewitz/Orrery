/**
 * What a person does with a file of a run besides look at it (#2542): open it, save it, copy it as
 * a picture, drag it out. The page names a file and an action; everything else is decided here.
 * It knows Electron only as `ActionSystem` (`actions-wiring.ts`).
 *
 * - **The daemon is asked, and the file is whole.** Every action describes the file anew, under an
 *   address of its own that the page never sees, and waits until every byte is here and has the
 *   hash the daemon named. An address the page holds says which version it shows; another version
 *   is not acted on.
 * - **No place comes from the page, and none goes to it.** It gets the name a saved file has and a
 *   random id to show it by.
 * - **What is opened** is on the list of `file-types.ts`, passes `open-checks.ts`, and is a marked
 *   read-only copy (`opened-copies.ts`) named by its type.
 * - **What is dragged** is a copy like that one, of any file, since a drag starts nothing. It is made
 *   before the drag, and keeps the action's own address. That one ends with the connection, the
 *   page, another workspace, and a daemon that no longer gives the file to somebody it was shown to
 *   unasked. When the page named the file by an address, the copy ends with that one too. Then it can
 *   no longer be dragged, and is deleted unless it was: what another program was handed stays with
 *   that program.
 * - **Before anything leaves the app** it is asked once more whether the action still stands.
 * - **An action ends** when it is cancelled, when its window closes or leaves its page, and when
 *   the connection changes. What it was writing is then removed (`copies.ts`).
 * - Nothing said to the page quotes the system, the daemon or a path.
 */
import { randomBytes } from "node:crypto";
import { existsSync } from "node:fs";
import { basename, dirname, join } from "node:path";
import type { NativeImage } from "electron";
import { FileRefSchema, isTextMediaType, type FileView } from "@orrery/protocol";
import { z } from "zod";
import type { FileActionResult, FileProgress } from "../../files-bridge.js";
import { copiesAsImage, extensionOf, openableExtensions, openedExtension } from "../../file-types.js";
import { copyOut, NameTaken, NoFreeName, NotMarked, type CheckedFile, type CopyTo } from "./copies.js";
import { FileFailure, type FileFailureKind } from "./failure.js";
import type { MarkTools } from "./marks.js";
import { whyNotOpened } from "./open-checks.js";
import { OPENED_NAME_MAX_BYTES, type OpenedCopies } from "./opened-copies.js";
import { COPIED_IMAGE_MAX_PIXELS, pictureSize } from "./picture-size.js";
import type { RemoteFiles } from "./remote-files.js";
import { safeName } from "./safe-name.js";
import type { LiveGrant } from "./tokens.js";
import { failureOf } from "./transfer.js";

/** Nothing is said about an action before this. */
export const TOLD_AFTER_MS = 1_000;
const TOLD_EVERY_MS = 250;
const CLEANED_EVERY_MS = 60 * 60 * 1000;
/** A picture is decoded in this process, so its file is held in memory whole. */
const COPIED_IMAGE_MAX_BYTES = 64 * 1024 * 1024;
/** How many saved files, and how many ready to drag, are remembered. */
const REMEMBERED = 100;

const ActSchema = z.strictObject({
  action: z.enum(["open", "save", "saveAs", "copyImage", "prepareDrag"]),
  file: z.union([z.strictObject({ ref: FileRefSchema }), z.strictObject({ url: z.string().max(200) })]),
});
const id = z.string().regex(/^[0-9a-f]{32}$/);
const CancelSchema = z.strictObject({ id });
const ShowSchema = z.strictObject({ saved: id });
const DragSchema = z.strictObject({ drag: id });

export interface ActionSystem {
  downloads(): string;
  /** The system's save dialog. Its answer is a place, and no leave to replace a file there. `undefined`: cancelled. */
  askWhere(window: number, suggested: string): Promise<string | undefined>;
  /** Opens the file in the system's program for it. `false`: the system did not. */
  open(path: string): Promise<boolean>;
  showInFolder(path: string): void;
  /** `false`: the bytes could not be decoded. */
  copyImage(bytes: Buffer): Promise<boolean>;
  /** What is under the pointer while the file is dragged. */
  icon(path: string): Promise<NativeImage>;
  /** Called while the page handles its `dragstart`. */
  drag(window: number, path: string, icon: NativeImage): void;
  tell(window: number, running: readonly FileProgress[]): void;
}

export interface FileActionsOptions {
  files: Pick<RemoteFiles, "open" | "release" | "grant">;
  copies: Pick<OpenedCopies, "add" | "drop" | "clean">;
  system: ActionSystem;
  marks?: MarkTools;
  onError?: (message: string, cause: unknown) => void;
}

interface Running {
  readonly id: string;
  readonly window: number;
  readonly action: FileProgress["action"];
  readonly stop: AbortController;
  /** When the person began to wait. `undefined` while they are in a dialog. */
  since: number | undefined;
  grant?: LiveGrant;
  /** The page's own address for the file, when a copy to drag was asked for by that. */
  shown?: LiveGrant;
}

/** A copy laid ready to drag. `used`: another program may have it, so it stays until it is old. */
interface Ready {
  readonly window: number;
  readonly path: string;
  readonly icon: NativeImage;
  /** Its own address, given back with it. What the daemon says when it is asked again reaches this one. */
  readonly grant: LiveGrant;
  /** The page's address for the file, if it named one. */
  readonly shown: LiveGrant | undefined;
  /** Ends the watch on both addresses, so that a page's does not hold what is gone. */
  readonly over: AbortController;
  used: boolean;
}

/** A sentence for the person, thrown to end an action. */
class Refused extends Error {}

const FAILED: Record<FileFailureKind, string> = {
  changed: "The file changed since it was shown. Open it again.",
  damaged: "What arrived is not the file the daemon described, so it was not used.",
  refused: "The daemon refused to send this file.",
  unavailable: "The daemon could not be reached for this file.",
  storage: "The file could not be kept on this computer while it was fetched.",
  closed: "The connection changed before the file was here.",
};

export class FileActions {
  private readonly running = new Set<Running>();
  private readonly ending = new Set<Promise<unknown>>();
  private readonly saved = new Map<string, { window: number; path: string }>();
  private readonly drags = new Map<string, Ready>();
  /** The windows that were last told of something. */
  private told = new Set<number>();
  private teller: NodeJS.Timeout | undefined;
  private cleaner: NodeJS.Timeout | undefined;
  private closed = false;

  constructor(private readonly options: FileActionsOptions) {}

  /** Ordinary startup is allowed: old copies go now, and every hour. */
  start(): void {
    const clean = () => void this.options.copies.clean();
    clean();
    this.cleaner = setInterval(clean, CLEANED_EVERY_MS);
    this.cleaner.unref();
  }

  /** `window.orrery.files.actions.run`. Throws only for a request that is not one. */
  async run(window: number, params: unknown): Promise<FileActionResult> {
    const { action, file } = ActSchema.parse(params);
    if (this.closed) return { state: "cancelled" };
    const running: Running = { id: newId(), window, action, stop: new AbortController(), since: Date.now() };
    this.running.add(running);
    this.teller ??= setInterval(() => this.tell(), TOLD_EVERY_MS).unref();
    const work = this.act(running, file)
      .catch((error: unknown) => this.failed(running, error))
      .finally(() => {
        this.running.delete(running);
        if (running.grant) this.options.files.release(window, running.grant.url);
        this.tell();
      });
    this.ending.add(work);
    return work.finally(() => this.ending.delete(work));
  }

  /** `window.orrery.files.actions.cancel`. An id that is not this window's is ignored. */
  cancel(window: number, params: unknown): void {
    const { id } = CancelSchema.parse(params);
    for (const running of this.running) if (running.id === id && running.window === window) running.stop.abort();
  }

  /** `window.orrery.files.actions.show`. */
  show(window: number, params: unknown): boolean {
    const file = this.saved.get(ShowSchema.parse(params).saved);
    if (file?.window !== window || !existsSync(file.path)) return false;
    this.options.system.showInFolder(file.path);
    return true;
  }

  /** `window.orrery.files.actions.drag`, while the page's `dragstart` runs. */
  drag(window: number, params: unknown): void {
    const file = this.drags.get(DragSchema.parse(params).drag);
    if (file?.window !== window) return;
    // Asking ends the addresses of a connection that changed without a word.
    const stands = (grant: LiveGrant) => this.options.files.grant(window, grant.url) === grant;
    if (!stands(file.grant) || (file.shown && !stands(file.shown)) || !existsSync(file.path)) return;
    file.used = true;
    this.options.system.drag(window, file.path, file.icon);
  }

  /** Quitting: every action stops, and what it was writing is removed. */
  async close(): Promise<void> {
    this.closed = true;
    clearInterval(this.cleaner);
    for (const { stop } of this.running) stop.abort();
    await Promise.allSettled(this.ending);
    await Promise.all([...this.drags].map(([id, ready]) => this.unready(id, ready)));
  }

  private async act(running: Running, target: z.infer<typeof ActSchema>["file"]): Promise<FileActionResult> {
    const { window, action, stop } = running;
    const grant = await this.describe(running, target);
    const { view } = grant;
    const signal = AbortSignal.any([stop.signal, grant.ended, ...(running.shown ? [running.shown.ended] : [])]);
    /** Right before the file leaves the app. Asking `files` notices a connection that changed without a word. */
    const still = () => {
      const held = this.options.files.grant(window, grant.url);
      signal.throwIfAborted();
      if (held !== grant) throw new FileFailure("closed");
    };

    // Refused before any of it is fetched.
    const extension = openedExtension(view.mediaType, view.name);
    if (action === "open" && extension === undefined)
      throw new Refused("This kind of file can be saved but not opened from here.");
    if (action === "copyImage" && !(copiesAsImage(view.mediaType) && view.size <= COPIED_IMAGE_MAX_BYTES))
      throw new Refused("This file cannot be copied as a picture. Save it instead.");

    const { system, copies, marks } = this.options;
    const name = savedName(view);
    let to: CopyTo = { folder: system.downloads(), name };
    if (action === "saveAs") {
      running.since = undefined;
      const path = await Promise.race([system.askWhere(window, join(to.folder, name)), aborted(stop.signal)]);
      if (path === undefined) return { state: "cancelled" };
      // Only a place. Whatever the dialog said about a file there, that one stays (`copies.ts`).
      to = { folder: dirname(path), name: basename(path) };
      running.since = Date.now();
    }

    await grant.transfer.whole(signal);
    const file: CheckedFile = {
      size: view.size,
      contentHash: view.contentHash,
      read: (offset, length) => {
        signal.throwIfAborted();
        return grant.transfer.read(offset, length);
      },
    };
    switch (action) {
      case "open": {
        const problem = await whyNotOpened(view.mediaType, file);
        if (problem !== undefined) throw new Refused(problem);
        const path = await copies.add(file, safeName(view.name, extension, OPENED_NAME_MAX_BYTES), signal);
        try {
          still();
        } catch (error) {
          await copies.drop(path);
          throw error;
        }
        if (!(await system.open(path)))
          throw new Refused("No program on this computer opened this file. Save it instead.");
        return { state: "opened" };
      }
      case "prepareDrag": {
        const path = await copies.add(file, savedName(view, OPENED_NAME_MAX_BYTES), signal);
        let ready: Ready;
        try {
          const icon = await system.icon(path);
          still();
          ready = { window, path, icon, grant, shown: running.shown, over: new AbortController(), used: false };
        } catch (error) {
          await copies.drop(path);
          throw error;
        }
        // From here on the address goes with the copy and not with this action.
        delete running.grant;
        const id = newId();
        this.drags.set(id, ready);
        for (const { ended } of [grant, ...(ready.shown ? [ready.shown] : [])])
          ended.addEventListener("abort", () => void this.unready(id, ready), { signal: ready.over.signal });
        for (const [oldest, old] of this.drags) {
          if (this.drags.size <= REMEMBERED) break;
          void this.unready(oldest, old);
        }
        return { state: "ready", drag: id };
      }
      case "copyImage": {
        const bytes = Buffer.from(await file.read(0, file.size));
        const pixels = pictureSize(bytes);
        if (pixels === undefined) throw new Refused("This file is not a picture that can be copied. Save it instead.");
        if (pixels > COPIED_IMAGE_MAX_PIXELS)
          throw new Refused("This picture is too large for the clipboard. Save it instead.");
        still();
        if (!(await system.copyImage(bytes)))
          throw new Refused("This file is not a picture that can be copied. Save it instead.");
        return { state: "copied" };
      }
      case "save":
      case "saveAs": {
        const copy = await copyOut(file, to, { signal, still, ...(marks ? { marks } : {}) });
        return {
          state: "saved",
          saved: remember(this.saved, { window, path: copy.path }),
          name: copy.name,
          place: action === "saveAs" ? "chosen" : "downloads",
          ...(copy.name === to.name ? {} : { taken: true as const }),
          ...(copy.mark === "failed" ? { unmarked: true as const } : {}),
        };
      }
    }
  }

  /** It can no longer be dragged, and a copy nobody dragged is deleted. */
  private async unready(id: string, { window, grant, over, used, path }: Ready): Promise<void> {
    if (!this.drags.delete(id)) return;
    over.abort();
    this.options.files.release(window, grant.url);
    if (!used) await this.options.copies.drop(path);
  }

  /** Asks the daemon about the file and gives the action an address of its own. */
  private async describe(running: Running, target: z.infer<typeof ActSchema>["file"]): Promise<LiveGrant> {
    const { files } = this.options;
    const { window, stop, action } = running;
    const page = "url" in target ? files.grant(window, target.url) : undefined;
    if ("url" in target && !page) throw new FileFailure("closed");
    if (page && action === "prepareDrag") running.shown = page;
    const shown = page?.view;
    const asked = files.open(window, { ref: "url" in target ? shown!.ref : target.ref });
    // A question that is no longer wanted: its address goes back when it comes.
    const given = asked.then((handle) => {
      if (stop.signal.aborted && handle.state === "ready") files.release(window, handle.url);
      return handle;
    });
    const handle = await Promise.race([given, aborted(stop.signal)]);
    if (handle.state === "omitted" || handle.state === "not-permitted") throw new Refused(handle.detail);
    if (handle.state === "unsupported") throw new FileFailure("refused");
    const grant = files.grant(window, handle.url);
    if (!grant) throw new FileFailure("closed");
    running.grant = grant;
    if (shown && (shown.contentHash !== grant.view.contentHash || shown.size !== grant.view.size))
      throw new FileFailure("changed");
    return grant;
  }

  private failed(running: Running, error: unknown): FileActionResult {
    const { stop, grant, shown } = running;
    if (stop.signal.aborted || shown?.ended.aborted) return { state: "cancelled" };
    if (error instanceof Refused) return { state: "failed", detail: error.message };
    if (grant?.ended.aborted) return { state: "failed", detail: FAILED.closed };
    if (error instanceof FileFailure) return { state: "failed", detail: FAILED[error.kind] };
    if (error instanceof NameTaken)
      return { state: "failed", detail: "Every name like that one is taken there, so nothing was saved." };
    if (error instanceof NoFreeName)
      return {
        state: "failed",
        detail: "This disk cannot take a new file without the risk of replacing another one. Save it on another disk.",
      };
    if (error instanceof NotMarked)
      return {
        state: "failed",
        detail: "The system's mark for files from the internet could not be set, so the file was not handed on.",
      };
    if (!grant) return { state: "failed", detail: FAILED[failureOf(error).kind] };
    this.options.onError?.("A file of a run could not be handed on", error);
    const { code = "" } = error as NodeJS.ErrnoException;
    if (code === "ENOSPC" || code === "EDQUOT")
      return { state: "failed", detail: "There is not enough room on the disk." };
    if (["EACCES", "EPERM", "EROFS"].includes(code))
      return { state: "failed", detail: "Orrery is not allowed to write there." };
    return { state: "failed", detail: "The system could not do that with this file." };
  }

  private tell(): void {
    const slow = [...this.running].filter(
      ({ since, stop }) => since !== undefined && Date.now() - since >= TOLD_AFTER_MS && !stop.signal.aborted,
    );
    const windows = new Set(slow.map(({ window }) => window));
    for (const window of new Set([...this.told, ...windows]))
      this.options.system.tell(
        window,
        slow
          .filter((running) => running.window === window)
          .map(({ id, action, grant }) => ({
            id,
            action,
            ...(grant
              ? { file: { name: grant.view.name, size: grant.view.size, received: grant.transfer.received } }
              : {}),
          })),
      );
    this.told = windows;
    if (this.running.size > 0) return;
    clearInterval(this.teller);
    this.teller = undefined;
  }
}

/**
 * What a saved copy is called. A picture, a recording or a document ends the way its type's files
 * do; a text keeps the ending it has, since many types of text call themselves plain.
 */
function savedName({ name, mediaType }: FileView, maxBytes?: number): string {
  const [usual, ...others] = openableExtensions(mediaType) ?? [];
  const own = extensionOf(name)?.toLowerCase();
  const keeps = own !== undefined && (isTextMediaType(mediaType) || own === usual || others.includes(own));
  return safeName(name, keeps ? own : usual, maxBytes);
}

const newId = (): string => randomBytes(16).toString("hex");

function remember<T>(files: Map<string, T>, file: T): string {
  const id = newId();
  files.set(id, file);
  for (const oldest of files.keys()) {
    if (files.size <= REMEMBERED) break;
    files.delete(oldest);
  }
  return id;
}

const aborted = (signal: AbortSignal): Promise<never> =>
  new Promise((_, reject) => {
    const stop = () => reject(signal.reason as Error);
    if (signal.aborted) stop();
    else signal.addEventListener("abort", stop, { once: true });
  });
