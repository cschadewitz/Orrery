/**
 * Hooks (#1935, experimental flag `hooks`; docs/hooks.md "Trust"): the program a command hook runs is
 * the trust store's private pinned copy (#1934), given to the runner with the digest it was trusted
 * with. The runner hashes the copy's bytes before every run and refuses one that differs, so a
 * copy changed after trust never runs. The digest is `sha256:` and 64 lowercase hex digits.
 */
import { createHash } from "node:crypto";
import { createReadStream } from "node:fs";

/** The program a run executes: the pinned copy and the digest its trust record names. */
export interface PinnedHookProgram {
  /** Absolute path of the pinned copy. */
  readonly path: string;
  /** `sha256:<hex>` of its bytes, as trusted. */
  readonly digest: string;
}

const DIGEST = /^sha256:[0-9a-f]{64}$/;

/** `sha256:<hex>` of the file at `path`. */
export async function hookProgramDigest(path: string): Promise<string> {
  const hash = createHash("sha256");
  for await (const chunk of createReadStream(path)) hash.update(chunk as Buffer);
  return `sha256:${hash.digest("hex")}`;
}

/** Whether `program`'s bytes are the ones it was trusted with. A file that cannot be read is not. */
export async function pinnedProgramMatches(program: PinnedHookProgram): Promise<boolean> {
  if (!DIGEST.test(program.digest)) return false;
  try {
    return (await hookProgramDigest(program.path)) === program.digest;
  } catch {
    return false;
  }
}
