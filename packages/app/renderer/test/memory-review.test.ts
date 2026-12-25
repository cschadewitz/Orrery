/** What Attention shows of project memory (#1403): the plain module behind the memory section. */
import { describe, expect, it } from "vitest";
import {
  acceptParams,
  entryEyebrow,
  memoryReviewSupport,
  proposedBy,
  reviewItems,
} from "../src/attention/memory-review.js";

describe("memoryReviewSupport", () => {
  it("reads only with the digest, and answers only with all three answer methods too", () => {
    expect(memoryReviewSupport([])).toMatchObject({ read: false, answer: false });
    expect(memoryReviewSupport(["memory.digest"])).toMatchObject({ read: true, answer: false });
    expect(memoryReviewSupport(["memory.digest", "memory.accept", "memory.reject"])).toMatchObject({
      read: true,
      answer: false,
    });
    expect(memoryReviewSupport(["memory.accept", "memory.reject", "memory.undo"])).toMatchObject({
      read: false,
      answer: false,
    });
    expect(memoryReviewSupport(["memory.digest", "memory.accept", "memory.reject", "memory.undo"])).toMatchObject({
      read: true,
      answer: true,
    });
  });
});

describe("acceptParams", () => {
  const entry = { id: "mem_1", text: "Use pnpm, not npm." };
  it("sends the person's words only when they differ from the note", () => {
    expect(acceptParams(entry)).toEqual({ id: "mem_1" });
    expect(acceptParams(entry, "  Use pnpm, not npm.  ")).toEqual({ id: "mem_1" });
    expect(acceptParams(entry, "   ")).toEqual({ id: "mem_1" });
    expect(acceptParams(entry, " Always use pnpm. ")).toEqual({ id: "mem_1", text: "Always use pnpm." });
  });
});

describe("entryEyebrow and proposedBy", () => {
  it("names the kind, whose, and where", () => {
    expect(
      entryEyebrow({
        kind: "convention",
        owner: { kind: "user", principal: "casey" },
        place: { kind: "repo", repo: "r" },
      }),
    ).toBe("convention · yours · this repository");
    expect(entryEyebrow({ kind: "lesson", owner: { kind: "shared" }, place: { kind: "everywhere" } })).toBe(
      "lesson · shared · everywhere",
    );
    expect(
      entryEyebrow({ kind: "context", owner: { kind: "shared" }, place: { kind: "project", workspace: "w" } }),
    ).toBe("context · shared · this project");
  });

  it("says who proposed it, never why a policy passed it over", () => {
    expect(proposedBy({ origin: { kind: "agent", actor: "keeper" }, trust: "inferred" } as never)).toBe(
      "Learned from a finished request.",
    );
    const from = (kind: string, ref: string) =>
      proposedBy({ origin: { kind: "agent" }, trust: "inferred", sources: [{ kind, ref, at: "" }] } as never);
    expect(from("run", "run_01M4M8A1WDAQMMX98Q6KJH7X8P")).toBe("Learned from a finished request.");
    // As the engine writes it: the coordinator's thread and the call in it.
    expect(from("event", "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB/call_1")).toBe(
      "Proposed by the coordinator in a conversation.",
    );
    expect(proposedBy({ origin: { kind: "agent", actor: "builder" }, trust: "stated" } as never)).toBe(
      "Proposed by an agent.",
    );
    expect(proposedBy({ origin: { kind: "policy", policy: "admission-v1" }, trust: "inferred" } as never)).toBe(
      "Proposed by a policy.",
    );
  });
});

describe("reviewItems", () => {
  it("is empty before the digest is read", () => {
    expect(reviewItems(undefined)).toEqual({ waiting: [], admitted: [] });
  });
});
