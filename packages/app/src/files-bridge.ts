/**
 * `window.orrery.files` - how the page shows a file of a run without ever holding its bytes, its
 * host or a credential (#2533, incubating flag `remote-files`).
 *
 * The page names a file by its `FileRef` and gets an address (`orrery-file:` with a random token)
 * that only the main process can turn back into a daemon and a ref. The address goes in the `src`
 * of an `img`, `audio` or `video`, which the page's content policy allows, and nowhere else: a
 * page cannot `fetch` it. An artifact's text is read as before, with `artifacts.get`; another file's
 * with `text`.
 */
import type { FileOmittedReason, FileRef } from "@orrery/protocol";
import type { BridgeResult } from "./bridge.js";

/** A file the page may show now, or why it cannot. */
export type FileHandle =
  | {
      state: "ready";
      /** Good until `release`, the window closes or the connection changes. */
      url: string;
      name: string;
      mediaType: string;
      size: number;
      contentHash: string;
      redacted?: true;
      /**
       * The daemon could not be asked, so this is the file it gave before, and when it last did
       * (ISO 8601, this computer's clock). `KeptFilesBridge.onChecked` says when it has been asked.
       */
      lastChecked?: string;
    }
  /** The daemon has the record and will not send the bytes. Show `detail`. */
  | { state: "omitted"; reason: FileOmittedReason; detail: string }
  /** The daemon has no `files.*` methods: show what the page showed before this feature. */
  | { state: "unsupported" };

/** Whether a file the page has an address for is still that file (#2545). */
export type NewerFile =
  | { state: "same" }
  | {
      state: "newer";
      /**
       * The version there is now. A picture or text is here already, whole and checked against its
       * hash; audio and video are fetched as they are played. The first address stays good.
       */
      file: Extract<FileHandle, { state: "ready" }>;
      /** A picture whose format says that it goes on after its last byte. */
      unfinished?: true;
      /**
       * Text that is the earlier version with more after it, which its hash proved: only that was
       * fetched. `lines` is how many line ends it has.
       */
      added?: { lines: number };
    }
  /** It is being written just now, so there is no version of it to send. */
  | { state: "changing" }
  /** The daemon has it and will not send the bytes any more. */
  | { state: "omitted"; reason: FileOmittedReason; detail: string };

/** The end of a text file, as much of it as the page gets. */
export interface FileText {
  text: string;
  /** How many bytes of the file come before `text`. */
  before: number;
}

export interface FilesBridge {
  /**
   * Describes the file and gives it an address. A daemon that cannot be reached, or a refusal,
   * is a failed `BridgeResult`; asking again is the retry. No bytes are fetched until the page
   * uses the address.
   */
  open(params: { ref: FileRef }): Promise<BridgeResult<FileHandle>>;
  /** The page is done with an address. Fetches nobody else wants stop. An unknown one is ignored. */
  release(params: { url: string }): Promise<BridgeResult<null>>;
  /**
   * Asks the daemon whether the file of this address is still what it was, and fetches the new
   * version if it is not. A file that is not there any more is the daemon's refusal
   * (`FILE_NOT_FOUND`). Absent in an app from before #2545, as `text` is.
   */
  newer?(params: { url: string }): Promise<BridgeResult<NewerFile>>;
  /** The text of a file with a text type, fetched whole and checked, then at most its last 1 MiB. */
  text?(params: { url: string }): Promise<BridgeResult<FileText>>;
  /** Absent in an app from before #2542: the page then offers none of these. */
  actions?: FileActionsBridge;
}

/**
 * What a person can do with a file besides look at it (#2542). `open`: in the system's program for
 * its type. `prepareDrag`: fetch it and lay a copy ready, which `drag` then hands to the system.
 */
export type FileAction = "open" | "save" | "saveAs" | "copyImage" | "prepareDrag";

/** A file: what it is, or an address this page holds, which also says which version of it. */
export type FileTarget = { ref: FileRef } | { url: string };

export type FileActionResult =
  | { state: "opened" }
  | {
      state: "saved";
      /** For `show`. The page never learns where a file is. */
      saved: string;
      /** The name it got, which is another one when the first was taken. */
      name: string;
      /** `chosen`: where the person said in the system's dialog. */
      place: "downloads" | "chosen";
      /** The system has a mark for files from the internet, and it could not be set. */
      unmarked?: true;
    }
  | { state: "copied" }
  /** For `drag`. */
  | { state: "ready"; drag: string }
  | { state: "cancelled" }
  /** One sentence for the person: why it was refused or did not work. */
  | { state: "failed"; detail: string };

/** An action that has taken a while. The numbers are bytes, never an estimate. */
export interface FileProgress {
  /** For `cancel`. */
  id: string;
  action: FileAction;
  /** Absent until the daemon has described the file. */
  file?: { name: string; size: number; received: number };
}

export interface FileActionsBridge {
  /** The main process does all of it: it chooses or asks for every place, and checks every file. */
  run(params: { action: FileAction; file: FileTarget }): Promise<BridgeResult<FileActionResult>>;
  /** Stops an action, which then answers `cancelled`. One that is over is ignored. */
  cancel(params: { id: string }): Promise<BridgeResult<null>>;
  /** Shows a saved file in the system's file manager. `false`: it is not there any more. */
  show(params: { saved: string }): Promise<BridgeResult<boolean>>;
  /** Starts the system's drag of a file that is ready. Only from a `dragstart`. */
  drag(params: { drag: string }): void;
  /** This window's actions that have taken longer than a second, oldest first. */
  onProgress(listener: (running: readonly FileProgress[]) => void): () => void;
}

/** A file that was shown with `lastChecked` has been asked about. */
export interface KeptFileChecked {
  url: string;
  /** `current`: it is still that file. `ended`: it is not, or not this person's any more, and `url` no longer works. */
  state: "current" | "ended";
}

/**
 * `window.orrery.keptFiles` - the files kept on this computer (#2546): the space they take, and
 * which run is worth having ready. Beside `files`, under the same flag.
 */
export interface KeptFilesBridge {
  /** The run this window shows, or `null` for none: its files are fetched ahead when it finishes or asks. */
  showing(runId: string | null): void;
  onChecked(listener: (checked: KeptFileChecked) => void): () => void;
  /** Bytes on disk now. How many there may be is a preference, `files.cacheBytes`. */
  used(): Promise<BridgeResult<number>>;
  /** Deletes them. One that is being shown goes when it is closed. Answers what is left. */
  clear(): Promise<BridgeResult<number>>;
}
