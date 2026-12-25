/**
 * `window.orrery.files` - how the page shows a file of a run without ever holding its bytes, its
 * host or a credential (#2533, incubating flag `remote-files`).
 *
 * The page names a file by its `FileRef` and gets an address (`orrery-file:` with a random token)
 * that only the main process can turn back into a daemon and a ref. The address goes in the `src`
 * of an `img`, `audio` or `video`, which the page's content policy allows, and nowhere else: a
 * page cannot `fetch` it. Text is read as before, with `artifacts.get`.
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

export interface FilesBridge {
  /**
   * Describes the file and gives it an address. A daemon that cannot be reached, or a refusal,
   * is a failed `BridgeResult`; asking again is the retry. No bytes are fetched until the page
   * uses the address.
   */
  open(params: { ref: FileRef }): Promise<BridgeResult<FileHandle>>;
  /** The page is done with an address. Fetches nobody else wants stop. An unknown one is ignored. */
  release(params: { url: string }): Promise<BridgeResult<null>>;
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
