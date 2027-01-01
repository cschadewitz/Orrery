/**
 * The recorded run of a real coordinator designing and revising a view (#1974, the last
 * acceptance item: "one recorded run with a real agent, kept with the fixtures of #1975").
 *
 * `packages/cli/test/coordinator-views-live-1974.test.ts` (opt-in, `memory-live-acceptance.yml`
 * with `live_case: coordinator-views`) writes one with `recordingOf`; the workflow keeps it as the
 * run's artifact. It is committed by hand, in its own pull request, under the agent-ui fixtures at
 * `RECORDING_FIXTURE` (listed in their manifest's `recorded`), and from then on
 * `coordinator-views-recorded-1974.test.ts` checks it in every CI run with `recordingProblems`:
 * every spec the model proposed still validates against the current catalog, every `proposed`
 * still parses as `CoordinatorProposedViewSchema`, and still is what the daemon reads from the call.
 *
 * What a recording holds is redacted by construction: the specs, the calls that made them and the
 * daemon's reading of each, the person's three messages (which the test writes), the tool names the
 * model called and how each came out, and the counts the test asserted. No key, no prompt the
 * daemon or Claude Code assembled, no model prose, no path, host or address; the live test also
 * refuses to write one that contains any value it knows to be private (`redactionProblems`).
 */
import { isDeepStrictEqual } from "node:util";
import { fileURLToPath } from "node:url";
import { z } from "zod";
import { CoordinatorProposedViewSchema, UI_SPEC_VERSION, validateUiSpec } from "@orrery/protocol";
import { readProposal } from "../src/coordinator/views.js";

/** Where the recording is kept, under `packages/protocol/fixtures/agent-ui-v1/`. */
export const RECORDING_FIXTURE = "recorded/coordinator-views-1974.json";
/** The same, as a path on disk. */
export const RECORDING_FILE = fileURLToPath(
  new URL(`../../protocol/fixtures/agent-ui-v1/${RECORDING_FIXTURE}`, import.meta.url),
);

const ProposalSchema = z.strictObject({
  /** How it was made: the one card the person approved, or a call that approval covered. */
  via: z.enum(["card", "covered"]),
  /** The revision it saved. */
  revision: z.number().int().positive(),
  /** The proposal as the daemon read it: for a card, the action's arguments without `proposed`. */
  args: z.strictObject({
    viewId: z.string().optional(),
    expectedRevision: z.number().int().positive().optional(),
    spec: z.unknown(),
    note: z.string().optional(),
    addresses: z.array(z.string()).optional(),
  }),
  /**
   * The daemon's reading: the card's `proposed` as it stood; for a covered call (which has no card)
   * `readProposal` of the saved revision, the same pure function the gateway ran on it.
   * Kept loose here and checked against the current `CoordinatorProposedViewSchema` by the test,
   * so a recording made before a schema change fails as a finding, not as an unreadable file.
   */
  proposed: z.unknown(),
});

export const CoordinatorViewsRecordingSchema = z.strictObject({
  issue: z.literal(1974),
  format: z.literal(1),
  /** When the run was made (ISO 8601). */
  recordedAt: z.string(),
  /** The model that ran, as the live case named it. */
  model: z.string(),
  /** The view spec version of the build that ran. */
  specVersion: z.strictObject({ major: z.number().int(), minor: z.number().int() }),
  /** What the person said and did, as the test wrote it. */
  person: z.strictObject({
    ask: z.string(),
    comment: z.strictObject({
      nodeId: z.string().optional(),
      nodeKind: z.string().optional(),
      text: z.string(),
    }),
    revise: z.string(),
  }),
  /** How each turn ended. */
  turns: z.array(z.strictObject({ outcome: z.string(), code: z.string().optional() })),
  /** Every tool the model called, in order, and how the daemon answered it. */
  toolCalls: z.array(
    z.strictObject({
      turn: z.number().int().nonnegative(),
      tool: z.string(),
      outcome: z.string().optional(),
      code: z.string().optional(),
      covered: z.boolean(),
    }),
  ),
  proposals: z.array(ProposalSchema),
  /** What the test checked, as it found it. */
  outcome: z.strictObject({
    cards: z.number().int().nonnegative(),
    views: z.number().int().nonnegative(),
    latestRevision: z.number().int().nonnegative(),
    /** Revision 2 names the person's comment in `addresses`. */
    addressed: z.boolean(),
    /** Every assertion of the live case held. */
    passed: z.boolean(),
  }),
  /** What the capped proxy counted, when the run went through it. */
  usage: z
    .strictObject({
      calls: z.number().int().nonnegative(),
      refused: z.number().int().nonnegative(),
      usd: z.number().nonnegative(),
    })
    .optional(),
});
export type CoordinatorViewsRecording = z.infer<typeof CoordinatorViewsRecordingSchema>;
export type RecordedProposal = z.infer<typeof ProposalSchema>;

/** A proposal's arguments with the daemon's reading taken out, as `readProposal` takes them. */
export function proposalArgs(args: Readonly<Record<string, unknown>>): RecordedProposal["args"] {
  const { viewId, expectedRevision, spec, note, addresses } = args as RecordedProposal["args"];
  return {
    ...(viewId !== undefined ? { viewId } : {}),
    ...(expectedRevision !== undefined ? { expectedRevision } : {}),
    spec,
    ...(note !== undefined ? { note } : {}),
    ...(addresses !== undefined ? { addresses } : {}),
  };
}

/** The daemon's reading of a covered revision, which has no card to carry one. */
export function readCovered(args: RecordedProposal["args"]): unknown {
  const read = readProposal(args);
  return read.ok ? read.proposed : { invalid: read.issues.map((issue) => `${issue.path}: ${issue.code}`) };
}

/**
 * What is wrong with a recording against the current build, or nothing: it parses, it is a run
 * that passed (one card, then a covered revision 2 that addresses the comment), every spec in it
 * validates against the current catalog, and every `proposed` parses as the current
 * `CoordinatorProposedViewSchema` and is what the daemon reads from its call today.
 */
export function recordingProblems(value: unknown): string[] {
  const parsed = CoordinatorViewsRecordingSchema.safeParse(value);
  if (!parsed.success) return parsed.error.issues.map((issue) => `${issue.path.join(".")}: ${issue.message}`);
  const recording = parsed.data;
  const problems: string[] = [];
  if (!recording.outcome.passed) problems.push("the recorded run did not pass");
  const cards = recording.proposals.filter((p) => p.via === "card");
  const covered = recording.proposals.filter((p) => p.via === "covered");
  if (cards.length !== 1) problems.push(`expected exactly one card, found ${cards.length}`);
  if (recording.proposals[0]?.via !== "card") problems.push("the first proposal is not the card");
  if (!covered.some((p) => p.revision === 2 && (p.args.addresses?.length ?? 0) > 0))
    problems.push("no covered revision 2 that addresses a comment");
  recording.proposals.forEach((proposal, index) => {
    const at = `proposals[${index}]`;
    const checked = validateUiSpec(proposal.args.spec);
    if (!checked.ok)
      problems.push(
        `${at}.args.spec no longer validates: ${checked.issues.map((i) => `${i.path}: ${i.code}`).join("; ")}`,
      );
    const proposed = CoordinatorProposedViewSchema.safeParse(proposal.proposed);
    if (!proposed.success) {
      problems.push(`${at}.proposed no longer parses: ${proposed.error.issues.map((i) => i.message).join("; ")}`);
      return;
    }
    const now = readProposal(proposal.args);
    if (!now.ok) return; // Reported above as a spec that no longer validates.
    if (!isDeepStrictEqual(now.proposed, proposed.data))
      problems.push(`${at}.proposed is not what the daemon reads from its call today: ${JSON.stringify(now.proposed)}`);
  });
  return problems;
}

/** The spec version a recording made now names. */
export const recordingSpecVersion = () => ({ major: UI_SPEC_VERSION.major, minor: UI_SPEC_VERSION.minor });

/**
 * Which of `secrets` (the key, the proxy's address, temporary directories, the host's name, the
 * home directory) a serialised recording contains, by label, plus any API-key-shaped text.
 * Empty values are ignored. The live case writes nothing while this finds any.
 */
export function redactionProblems(text: string, secrets: Readonly<Record<string, string | undefined>>): string[] {
  const found = Object.entries(secrets)
    .filter(([, value]) => value !== undefined && value.length >= 4 && text.includes(value))
    .map(([label]) => label);
  if (/sk-ant-[A-Za-z0-9_-]{8,}/.test(text)) found.push("an Anthropic key");
  return found;
}
