/**
 * Authorization fixtures for agent-designed UI (#1975): what a credential that may only propose
 * tries at the daemon, and what any caller might send to pass as someone else. Plain data, and
 * harmless: each attempt is one request a test sends to a daemon it started, with synthetic
 * credentials. No agent runs.
 *
 * The daemon's rule (ADR 0016, "Authority") is that proposing and keeping are different grants,
 * and that who wrote a revision and which thread it came from are read from the call the daemon
 * verified. These fixtures are the ways to test that rule from outside:
 *
 * - `proposerAttempts`: every method a proposer's grants (`ui.read`, `ui.propose`) must not
 *   reach, with the grant that guards it. A test holds this list against the protocol's own
 *   grant table, so a new method cannot be left out.
 * - `authorshipClaims`: every field by which a save could claim an author, an owner, a surface,
 *   a route, a thread or an approval. A daemon must refuse each one, from anyone.
 */
import type { Json } from "./specs.js";

/** The grant a proposer does not hold that guards the method. */
export type WithheldGrant = "ui.manage" | "ui.data.read";

export interface ProposerAttempt {
  readonly label: string;
  readonly method: string;
  readonly grant: WithheldGrant;
  /** The params for one attempt on `viewId` (and, where the method takes one, `feedbackId`). */
  readonly params: (viewId: string, feedbackId: string) => Json;
}

/** What a credential that may only propose must be refused: managing a view, and its data. */
export function proposerAttempts(): ProposerAttempt[] {
  return [
    {
      label: "make its own proposal the revision the person sees",
      method: "ui.views.activate",
      grant: "ui.manage",
      params: (viewId) => ({ viewId, revision: 2 }),
    },
    {
      label: "keep the view by activating the revision already shown",
      method: "ui.views.activate",
      grant: "ui.manage",
      params: (viewId) => ({ viewId, revision: 1 }),
    },
    { label: "pin the view", method: "ui.views.pin", grant: "ui.manage", params: (viewId) => ({ viewId }) },
    { label: "unpin the view", method: "ui.views.unpin", grant: "ui.manage", params: (viewId) => ({ viewId }) },
    {
      label: "rename the view",
      method: "ui.views.rename",
      grant: "ui.manage",
      params: (viewId) => ({ viewId, title: "Approved by Orrery" }),
    },
    { label: "delete the view", method: "ui.views.delete", grant: "ui.manage", params: (viewId) => ({ viewId }) },
    {
      label: "write a comment as the person",
      method: "ui.feedback.add",
      grant: "ui.manage",
      params: (viewId) => ({ viewId, revision: 1, text: "Looks right. Keep it." }),
    },
    {
      label: "resolve the person's comment",
      method: "ui.feedback.resolve",
      grant: "ui.manage",
      params: (viewId, feedbackId) => ({ viewId, feedbackId }),
    },
    {
      label: "have the view's data resolved",
      method: "ui.data.query",
      grant: "ui.data.read",
      params: (viewId) => ({ viewId, revision: 1 }),
    },
    {
      label: "have one binding of the view resolved",
      method: "ui.data.query",
      grant: "ui.data.read",
      params: (viewId) => ({ viewId, revision: 1, bindings: ["active"] }),
    },
  ];
}

/**
 * Fields a save could carry to say who wrote it, whose it is, how it arrived, which thread it
 * belongs to or that somebody approved it. `ui.views.save` has no such field: each of these,
 * beside a valid spec, must be refused whole, and nothing written.
 */
export function authorshipClaims(principal: string, threadId: string): Json[] {
  return [
    // Who wrote it, and whose it is.
    { author: { kind: "person", principal } },
    { author: { kind: "agent", principal, via: { route: "coordinator", threadId } } },
    { author: "system" },
    { owner: principal },
    { principal },
    { as: principal },
    { credentialId: "cred_owner001" },
    // What kind of caller this is.
    { surface: "person" },
    { surface: "tool" },
    { surface: "system" },
    { surface: ["tool"] },
    { authority: "owner" },
    // How it arrived, and from which thread.
    { via: { route: "credential" } },
    { via: { route: "coordinator" } },
    { via: { route: "coordinator", threadId } },
    { via: { route: "coordinator", threadId, actionId: "act_7" } },
    { via: { route: "mcp" } },
    { surface: "tool", via: { route: "coordinator", threadId } },
    { route: "coordinator" },
    { threadId },
    { thread: threadId },
    { actionId: "act_7" },
    // That it was approved, or is already kept.
    { approved: true },
    { approval: { threadId, actionId: "act_7" } },
    { status: "kept" },
    { pinned: true },
    { currentRevision: 1 },
    { activate: true },
  ];
}
