/**
 * `window.orrery.files` - how the page shows a file of a run without ever holding its bytes, its
 * host or a credential (#2533, incubating flag `remote-files`).
 *
 * The page names a file by its `FileRef` and gets an address (`orrery-file:` with a random token)
 * that only the main process can turn back into a daemon and a ref. The address goes in the `src`
 * of an `img`, `audio` or `video`, which the page's content policy allows, and nowhere else: a
 * page cannot `fetch` it. An artifact's text is read as before, with `artifacts.get`; the text of
 * any other file with `text` (#2541).
 */
import type { FileOmittedReason, FileRef, FilesListParams, FilesListResult } from "@orrery/protocol";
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
  /** The app's sign-in may not read files in a workspace, and could not be given that (#2540). Show `detail`. */
  | { state: "not-permitted"; detail: string }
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

/** As much of a text file as the page gets. */
export interface FileText {
  text: string;
  /** How many bytes of the file come before `text`. */
  before: number;
  /** The file goes on after `text`. */
  cut?: true;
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
   * One page of the files of a run or a step (#2544), as the daemon answers it: names and refs. Only
   * for a daemon that lists `files.list` among its methods.
   */
  list(params: FilesListParams): Promise<BridgeResult<FilesListResult>>;
  /**
   * The text of a file with a text type; it fails for another. At most 1 MiB: the end of the file,
   * fetched whole and checked, or with `part` its beginning, which is not checked when the file is
   * longer, since the hash is of all of it.
   */
  text(params: { url: string; part?: "beginning" }): Promise<BridgeResult<FileText>>;
  /** Whether this connection's credential may read files in the workspaces of runs (`files.read`). */
  workspaces(): Promise<BridgeResult<boolean>>;
  /**
   * Asks the daemon whether the file of this address is still what it was, and fetches the new
   * version if it is not. A file that is not there any more is the daemon's refusal
   * (`FILE_NOT_FOUND`). Absent in an app from before #2545.
   */
  newer?(params: { url: string }): Promise<BridgeResult<NewerFile>>;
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
      /** Another file had the name that was asked for, and stays. */
      taken?: true;
    }
  | { state: "copied" }
  /** For `drag`. */
  | { state: "ready"; drag: string }
  | { state: "cancelled" }
  /** One sentence for the person: why it was refused or did not work. */
  | { state: "failed"; detail: string };

/** What came of saving every file of a run or a step (#2544). */
export type SaveAllResult =
  | {
      state: "savedAll";
      /** For `show`. */
      saved: string;
      /** The name of the folder the person chose, not where it is. */
      folder: string;
      /** How many files were saved, and how many of those the system's mark could not be set on. */
      count: number;
      unmarked?: number;
      /** The files that were not saved and why, the first 100 of them. */
      failed: readonly { name: string; detail: string }[];
      /** How many were not saved, those that were not tried included. */
      missing: number;
      /** Why the rest was not tried, in one sentence. */
      stopped?: string;
      /** Why the daemon's own list may lack files, in its words. */
      incomplete?: string;
      withheld?: true;
    }
  /** Before anything was written. */
  | { state: "cancelled" }
  | { state: "failed"; detail: string };

/** An action that has taken a while. The numbers are bytes and files, never an estimate. */
export interface FileProgress {
  /** For `cancel`. */
  id: string;
  action: FileAction | "saveAll";
  /** Absent until the daemon has described the file. */
  file?: { name: string; size: number; received: number };
  /** Of `saveAll`: how many are done, and of how many once they are all listed. */
  files?: { done: number; total?: number };
}

export interface FileActionsBridge {
  /** The main process does all of it: it chooses or asks for every place, and checks every file. */
  run(params: { action: FileAction; file: FileTarget }): Promise<BridgeResult<FileActionResult>>;
  /**
   * Saves every file of a run or a step into a folder the person chooses, in the folders they were in
   * (#2544). It never replaces a file, and asks first when there are many.
   */
  saveAll(params: { runId: string; stepRunId?: string }): Promise<BridgeResult<SaveAllResult>>;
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
