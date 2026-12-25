/**
 * The evidence of one peer collaboration check beside the five-agent proof (#2368): the mailbox
 * under load, and two clients converging after they reconnect. A check records its size, the limits
 * it ran with and each invariant it checked; `tools/peer-evidence-report.js` renders it with the
 * five-agent and live evidence as one report. The figures state the test's size, never a latency.
 */
import { writeFile } from "node:fs/promises";

export type PeerCheckName = "load" | "reconnect";

export interface PeerCheckEvidence {
  readonly kind: "orrery.peer-check.evidence";
  readonly version: 1;
  readonly check: PeerCheckName;
  /** What ran, in one or two sentences: which service, journal and transport. */
  readonly setup: string;
  /** The test's size, by what each number counts. */
  readonly size: Readonly<Record<string, number>>;
  /** The limits the check ran against, by name. */
  readonly limits: Readonly<Record<string, number>>;
  readonly invariants: readonly { readonly name: string; readonly held: boolean; readonly detail?: string }[];
}

/** Gathers a check's invariants while it runs, so a broken one is recorded and not only thrown. */
export function peerCheck(check: PeerCheckName, setup: string) {
  const invariants: { name: string; held: boolean; detail?: string }[] = [];
  return {
    invariants,
    /** Record one invariant; `detail` is kept only when it broke. */
    holds(name: string, held: boolean, detail?: string): void {
      invariants.push({ name, held, ...(held || detail === undefined ? {} : { detail }) });
    },
    evidence(size: Record<string, number>, limits: Record<string, number>): PeerCheckEvidence {
      return { kind: "orrery.peer-check.evidence", version: 1, check, setup, size, limits, invariants };
    },
  };
}

/** Write a check's evidence to `path`, or nowhere when the caller was given none. */
export async function writePeerCheckEvidence(path: string | undefined, evidence: PeerCheckEvidence): Promise<void> {
  if (path) await writeFile(path, `${JSON.stringify(evidence, null, 2)}\n`, "utf8");
}
