/**
 * Why a file of a run could not be shown (#2537), as the few cases the app tells apart. The page
 * sees only that its element failed; the sentence is for the response's body, where a developer
 * looks, and never carries what the daemon said.
 */
export type FileFailureKind = "changed" | "damaged" | "refused" | "unavailable" | "storage" | "closed";

const SENTENCES: Record<FileFailureKind, string> = {
  changed: "The file changed since it was opened. Open it again.",
  damaged: "What arrived is not the file the daemon described, so it is not shown.",
  refused: "The daemon refused to send this file.",
  unavailable: "The daemon could not be reached for this file.",
  storage: "The file could not be kept on this computer while it was fetched.",
  closed: "Nothing waits for this file any more.",
};

export class FileFailure extends Error {
  override readonly name = "FileFailure";
  constructor(
    readonly kind: FileFailureKind,
    cause?: unknown,
    /** Where the kind's own sentence says less than is known. */
    sentence = SENTENCES[kind],
  ) {
    super(sentence, cause === undefined ? undefined : { cause });
  }
}
