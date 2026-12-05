import { describe, expect, it } from "vitest";
import {
  hostSetupDone,
  markHostSetupStep,
  newHostSetupJournal,
  resumeHostSetup,
  type HostSetupBinding,
} from "../src/host-setup.js";

const binding: HostSetupBinding = {
  node: "nBuild1",
  account: "dev",
  root: "/home/dev/.local/share/orrery-server",
  fingerprints: ["SHA256:b", "SHA256:a"],
};

describe("the zero-touch setup journal (#1233)", () => {
  it("starts fresh without a journal, and resumes one confirmed with the same details", () => {
    expect(resumeHostSetup(undefined, binding)).toEqual({ kind: "fresh" });
    const journal = markHostSetupStep(newHostSetupJournal(binding, "build-1.example.ts.net"), "install", "t1");
    expect(journal.binding.fingerprints).toEqual(["SHA256:a", "SHA256:b"]);
    const again = resumeHostSetup(JSON.parse(JSON.stringify(journal)), {
      ...binding,
      fingerprints: ["SHA256:a", "SHA256:b", "SHA256:a"],
    });
    expect(again).toEqual({ kind: "resume", journal });
    expect(hostSetupDone(journal, "install")).toBe(true);
    expect(hostSetupDone(journal, "join")).toBe(false);
    expect(hostSetupDone(undefined, "install")).toBe(false);
  });

  it.each([
    ["host keys", { fingerprints: ["SHA256:c"] }, /the host keys \(were SHA256:a, SHA256:b, now SHA256:c\)/],
    ["account", { account: "root" }, /the account \(was dev, now root\)/],
    ["directory", { root: "/srv/orrery" }, /the directory/],
    ["node", { node: "nOther" }, /another tailnet machine/],
  ])("never resumes on other %s", (_, change, reason) => {
    const journal = markHostSetupStep(newHostSetupJournal(binding, "build-1"), "install", "t1");
    const result = resumeHostSetup(journal, { ...binding, ...change });
    expect(result.kind).toBe("refused");
    expect(result.kind === "refused" && result.reason).toMatch(reason);
  });

  it("refuses a journal it cannot read, and steps it does not know", () => {
    expect(resumeHostSetup("{not json", binding).kind).toBe("refused");
    expect(resumeHostSetup({ version: 2 }, binding).kind).toBe("refused");
    expect(resumeHostSetup({ ...newHostSetupJournal(binding, "x"), done: { "rm -rf": "t" } }, binding).kind).toBe(
      "refused",
    );
    expect(() => markHostSetupStep(newHostSetupJournal(binding, "x"), "nope" as "join", "t")).toThrow();
    expect(markHostSetupStep(newHostSetupJournal(binding, "x"), "agent:codex", "t").done).toEqual({
      "agent:codex": "t",
    });
  });
});
