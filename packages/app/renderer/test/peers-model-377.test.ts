/**
 * The Messages tab's arithmetic (#377): the words a delivery, a queue and a route are said in,
 * which participant a step is, and what a failed read tells a person.
 */
import { describe, expect, it } from "vitest";
import {
  cancelFailure,
  cancellable,
  deliveryReason,
  kindText,
  labeller,
  modeText,
  participantForStep,
  peersServed,
  queueText,
  readFailure,
  routeText,
  rowState,
  stateCounts,
  stateLabel,
  statesText,
} from "../src/peers/peers-model.js";
import { NBSP } from "../src/ui/count.js";
import { ANSWER, BUILDER, PARTICIPANTS, PEER_METHODS, QUESTION, REVIEWER, STRANGER } from "./fixtures-peers.js";

describe("peers model", () => {
  it("is served only when every read is listed and the bridge has them", () => {
    expect(peersServed(PEER_METHODS, {})).toBe(true);
    expect(peersServed(PEER_METHODS, undefined)).toBe(false);
    expect(peersServed(PEER_METHODS.slice(1), {})).toBe(false);
    expect(peersServed([], {})).toBe(false);
  });

  it("says an unseen queue is unknown, never zero", () => {
    expect(queueText(null)).toBe("queue unknown");
    expect(queueText(0)).toBe("queue empty");
    expect(queueText(3)).toBe(`3${NBSP}queued`);
  });

  it("counts deliveries by state in the design's order", () => {
    expect(stateCounts(ANSWER.deliveries)).toEqual([
      { state: "acknowledged", count: 1 },
      { state: "undeliverable", count: 1 },
    ]);
    expect(stateLabel("received")).toBe("received");
    expect(stateLabel("received", 2)).toBe("received 2");
    expect(statesText(QUESTION)).toBe("received");
    expect(statesText(ANSWER)).toBe("acknowledged 1 · undeliverable 1");
  });

  it("marks a row with its least settled delivery, and a failure over receipt", () => {
    expect(rowState(QUESTION)).toBe("received");
    expect(rowState(ANSWER)).toBe("undeliverable");
    const mixed = {
      ...QUESTION,
      deliveries: [
        { ...QUESTION.deliveries[0]!, state: "acknowledged" as const },
        { ...QUESTION.deliveries[0]!, recipient: BUILDER, state: "pending" as const },
      ],
    };
    expect(rowState(mixed)).toBe("pending");
  });

  it("names a participant by label, and one it was not told about by its id's tail", () => {
    const name = labeller(PARTICIPANTS);
    expect(name(BUILDER)).toBe("builder");
    expect(name(STRANGER)).toBe(`peer ${STRANGER.slice(-6)}`);
    expect(routeText(QUESTION, name)).toBe("builder to reviewer");
    expect(routeText(ANSWER, name)).toBe(`reviewer to builder and 1${NBSP}other`);
  });

  it("says the kind and what sets a message apart", () => {
    expect(kindText(QUESTION)).toBe("question · high");
    expect(kindText(ANSWER)).toBe("answer · steer");
    expect(kindText({ ...QUESTION, priority: "normal" })).toBe("question");
  });

  it("explains a delivery's state in words when the state alone does not", () => {
    const base = QUESTION.deliveries[0]!;
    expect(deliveryReason({ ...base, receivedVia: undefined })).toBeUndefined();
    expect(deliveryReason({ ...base, state: "expired", receivedVia: undefined })).toBe(
      "its time to live passed before it was received",
    );
    expect(deliveryReason(base)).toBe("with the next prompt");
    expect(deliveryReason(ANSWER.deliveries[0]!)).toBe("into the running turn");
    expect(deliveryReason(ANSWER.deliveries[1]!)).toBe(`the recipient's step ended first, 3${NBSP}attempts`);
    expect(
      deliveryReason({
        recipient: REVIEWER,
        seq: 1,
        state: "received",
        attempts: 2,
        receivedVia: "tools",
        redelivery: true,
        updatedAt: base.updatedAt,
      }),
    ).toBe(`through the inbox tools, possibly twice, 2${NBSP}attempts`);
    expect(
      deliveryReason({
        ...base,
        state: "undeliverable",
        receivedVia: undefined,
        undeliverableReason: "revoked",
      } as never),
    ).toBe("authority was revoked");
    expect(deliveryReason({ ...base, receivedVia: undefined, undeliverableReason: "bridge-refused" } as never)).toBe(
      "the other daemon refused it",
    );
    expect(deliveryReason({ ...base, receivedVia: undefined, cancelledBy: "operator" } as never)).toBe(
      "by an operator",
    );
    expect(deliveryReason({ ...base, receivedVia: undefined, cancelledBy: "sender" } as never)).toBe("by its sender");
  });

  it("says how a participant takes messages", () => {
    expect(modeText("tools")).toBe("reads with inbox tools");
    expect(modeText("tools", true)).toBe("reads with inbox tools, steerable");
    expect(modeText("checkpoint")).toBe("gets them with its next prompt");
    expect(modeText("pull")).toBe("asks for them");
    expect(modeText("none", true)).toBe("cannot receive");
  });

  it("finds a step's participant by its attempt, else the latest visit of its node", () => {
    expect(
      participantForStep(PARTICIPANTS, { runId: "run-parent", nodeId: "build", stepRunId: "s-build-2" })?.label,
    ).toBe("builder");
    expect(
      participantForStep(PARTICIPANTS, { runId: "run-parent", nodeId: "review", stepRunId: "s-other" })?.participantId,
    ).toBe(REVIEWER);
    const older = { ...PARTICIPANTS[0]!, participantId: "ppt_old", stepRunId: "s-build-1", generation: 1 };
    expect(
      participantForStep([older, PARTICIPANTS[0]!], { runId: "run-parent", nodeId: "build", stepRunId: "s-build-9" })
        ?.participantId,
    ).toBe(BUILDER);
    expect(
      participantForStep(PARTICIPANTS, { runId: "run-parent", nodeId: "deploy", stepRunId: "s-x" }),
    ).toBeUndefined();
  });

  it("answers hidden and missing with one sentence", () => {
    expect(readFailure({ code: "RUN_NOT_FOUND", message: "x" }).body).toBe(
      "The daemon has no such run, or this credential cannot read it.",
    );
    for (const code of ["AUTH_FORBIDDEN", "AUTH_INVALID", "AUTH_REQUIRED"])
      expect(readFailure({ code, message: "x" }).title).toBe("Not allowed to read peer messages");
    expect(readFailure({ code: "PEER_NOT_FOUND", message: "x" }).title).toBe("That message is not there");
    expect(readFailure({ code: "INTERNAL", message: "boom" }).body).toBe("INTERNAL: boom");
  });
});

describe("cancel words", () => {
  it("offers a cancel only while a delivery is not yet received", () => {
    expect(cancellable(QUESTION)).toBe(false);
    expect(cancellable({ ...QUESTION, deliveries: [{ ...QUESTION.deliveries[0]!, state: "claimed" }] })).toBe(true);
  });

  it("says each refusal in words", () => {
    expect(cancelFailure({ code: "PEER_STATE", message: "x" })).toMatch(/^Nothing to cancel/);
    expect(cancelFailure({ code: "AUTH_FORBIDDEN", message: "x" })).toMatch(/^Not allowed to cancel/);
    expect(cancelFailure({ code: "PEER_NOT_FOUND", message: "x" })).toMatch(/not there any more/);
    expect(cancelFailure({ code: "RUN_NOT_FOUND", message: "x" })).toMatch(/not there any more/);
    expect(cancelFailure({ code: "INTERNAL", message: "boom" })).toBe("Could not cancel: INTERNAL: boom");
  });
});
