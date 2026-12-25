/**
 * Where a file of a run is opened from anywhere in the app. A stand-in for the docked file panel of
 * #2541, which replaces this file: until then nothing opens.
 */
import type { FileRef } from "@orrery/protocol";

// eslint-disable-next-line @typescript-eslint/no-unused-vars -- the panel of #2541 uses it.
export function openFile(target: { ref: FileRef; name?: string; line?: number }): void {}
