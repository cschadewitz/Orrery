/**
 * The zero-touch host setup's journal (#1233): what a run of "add a machine from the tailnet"
 * has confirmed and finished, so an interrupted run resumes from the last finished step and
 * never redoes one on another machine.
 *
 * A journal is bound to what the person confirmed: the tailnet node, the account and directory
 * the server reported, and the server's host-key fingerprints. A later run reads the server
 * again and resumes only when all of those are the same; anything else is a different machine
 * (or one rebuilt), and the journal is refused, never reused. Node-free: the desktop app's
 * wizard and the CLI keep the same record; each stores it its own way.
 */
import { z } from "zod";

/**
 * The steps after the confirmation, in order. Picking the machine, the Tailscale SSH login and
 * the confirmation itself are redone on every run: they are reads, and the confirmation is what
 * the journal is checked against.
 * - `install`: the signed server bundle installed, its user service started (#881, #1234).
 * - `join`: this workspace's `remotes[]` entry, and pool membership, written (#1229, #1237).
 * - `enroll`: enrolled as a delegation worker with the advertised host keys (#1229).
 * - `repo`: a repository pushed to it (#1235).
 * - `agent:<id>`: an agent installed there (#1236); `signin:<id>` signed in.
 */
export const HOST_SETUP_STEP = /^(install|join|enroll|repo|(agent|signin):[a-z0-9-]{1,32})$/;
export type HostSetupStep = "install" | "join" | "enroll" | "repo" | `agent:${string}` | `signin:${string}`;

export const HostSetupBindingSchema = z
  .object({
    /** The tailnet's stable node ID. */
    node: z.string().min(1).max(200),
    /** The account the server reported, and the directory it installs in. */
    account: z.string().min(1).max(200),
    root: z.string().min(1).max(4096),
    /** The server's host-key fingerprints (`SHA256:…`), sorted. */
    fingerprints: z.array(z.string().min(1).max(200)).min(1).max(32),
  })
  .strict();
export type HostSetupBinding = z.infer<typeof HostSetupBindingSchema>;

export const HostSetupJournalSchema = z
  .object({
    version: z.literal(1),
    binding: HostSetupBindingSchema,
    /** The machine's MagicDNS name when it was confirmed: display only. */
    name: z.string().max(300),
    /** The `remotes[].id` it joins this workspace as, once `join` chose it. */
    remoteId: z
      .string()
      .regex(/^[a-z0-9][a-z0-9-]{0,62}$/)
      .optional(),
    /** Each finished step, when it finished (ISO 8601). */
    done: z.record(z.string().regex(HOST_SETUP_STEP), z.string().max(64)),
  })
  .strict();
export type HostSetupJournal = z.infer<typeof HostSetupJournalSchema>;

/** A binding with its fingerprints in one order, so two readings of one server compare equal. */
export function hostSetupBinding(binding: HostSetupBinding): HostSetupBinding {
  return { ...binding, fingerprints: [...new Set(binding.fingerprints)].sort() };
}

export type HostSetupResume =
  { kind: "fresh" } | { kind: "resume"; journal: HostSetupJournal } | { kind: "refused"; reason: string };

/**
 * Whether a run may continue `journal` against the server as it presents itself now. No
 * journal (or an unreadable one) starts fresh; a journal for this node with any other account,
 * directory or host key is refused, with what changed, and nothing it recorded is reused.
 */
export function resumeHostSetup(stored: unknown, now: HostSetupBinding): HostSetupResume {
  if (stored === undefined) return { kind: "fresh" };
  const parsed = HostSetupJournalSchema.safeParse(stored);
  if (!parsed.success)
    return { kind: "refused", reason: "The record of an earlier setup of this machine is not readable." };
  const journal = parsed.data;
  const was = hostSetupBinding(journal.binding);
  const is = hostSetupBinding(now);
  if (was.node !== is.node)
    return { kind: "refused", reason: "The record of an earlier setup is for another tailnet machine." };
  const changed = [
    was.account !== is.account ? `the account (was ${was.account}, now ${is.account})` : undefined,
    was.root !== is.root ? `the directory (was ${was.root}, now ${is.root})` : undefined,
    was.fingerprints.join() !== is.fingerprints.join()
      ? `the host keys (were ${was.fingerprints.join(", ")}, now ${is.fingerprints.join(", ")})`
      : undefined,
  ].filter((item): item is string => item !== undefined);
  if (changed.length)
    return {
      kind: "refused",
      reason: `An earlier setup of ${journal.name} was confirmed with other details: ${changed.join("; ")}. Nothing it recorded is used on this machine.`,
    };
  return { kind: "resume", journal };
}

/** A new journal for a confirmed binding. */
export function newHostSetupJournal(binding: HostSetupBinding, name: string): HostSetupJournal {
  return { version: 1, binding: hostSetupBinding(binding), name, done: {} };
}

/** The journal with `step` finished at `at`. */
export function markHostSetupStep(journal: HostSetupJournal, step: HostSetupStep, at: string): HostSetupJournal {
  if (!HOST_SETUP_STEP.test(step)) throw new Error(`not a setup step: ${step}`);
  return { ...journal, done: { ...journal.done, [step]: at } };
}

export function hostSetupDone(journal: HostSetupJournal | undefined, step: HostSetupStep): boolean {
  return journal !== undefined && Object.hasOwn(journal.done, step);
}
