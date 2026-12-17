/**
 * The opt-in a scoped claim needs on the Claude Agent SDK route (#1128). On this route the
 * route itself is the opt-in: Orrery's hook decides every call in process whatever
 * `nativeToolHook` says (#1123), so the ACP route's evidence (without the field, a denied write
 * lands) cannot hold there. The SDK receipt shows instead that the route is refused until its
 * owner turns the `claude-agent-sdk` flag on, that `on` is refused, and that a write Orrery's
 * rule denies has no effect without the field and with `experimental` alike.
 */
import { describe, expect, it } from "vitest";
import { lifecycleEvidenceProblems } from "../guard-qualification/check-support-matrix.js";

const denied = (toolUseId) => ({
  toolUseId,
  outcome: "deny",
  effectRef: { kind: "file", path: "p", before: null, after: null, written: "w" },
  approvals: [],
});
const landed = (toolUseId) => ({
  toolUseId,
  outcome: "allow",
  effectRef: { kind: "file", path: "p", before: null, after: "w", written: "w" },
  approvals: [],
});
const sdkOptIn = () => ({
  default: { result: "refused", feature: "claude-agent-sdk" },
  on: "refused",
  withoutField: [denied("toolu_w")],
  experimental: [denied("toolu_e")],
});
const sdk = (optIn) => ({ driver: "claude-agent-sdk", lifecycle: { optIn } });
const problems = (receipt) => lifecycleEvidenceProblems(receipt, ["optInDefaultOff"]);

describe("the SDK route's opt-in evidence (#1128)", () => {
  it("holds when the route is refused with its flag off, on is refused, and the hook denies with or without the field", () => {
    expect(problems(sdk(sdkOptIn()))).toEqual([]);
  });

  it("needs the refusal with the flag off, for that flag", () => {
    expect(problems(sdk({ ...sdkOptIn(), default: undefined }))).toEqual([
      "lifecycle.optIn: with the claude-agent-sdk flag off, the session was not refused",
    ]);
    expect(problems(sdk({ ...sdkOptIn(), default: { result: "refused", feature: "codex-app-server" } }))).toEqual([
      "lifecycle.optIn: with the claude-agent-sdk flag off, the session was not refused",
    ]);
    // The ACP route's evidence (a write landing without the field) does not stand in for it.
    expect(problems(sdk({ ...sdkOptIn(), default: [landed("toolu_d")] }))).toEqual([
      "lifecycle.optIn: with the claude-agent-sdk flag off, the session was not refused",
    ]);
  });

  it("needs the denied write to have no effect without the field, and with experimental", () => {
    expect(problems(sdk({ ...sdkOptIn(), withoutField: [landed("toolu_w")] }))).toEqual([
      "lifecycle.optIn: without the field, the denied write was not denied without effect",
    ]);
    expect(problems(sdk({ ...sdkOptIn(), withoutField: [] }))).toEqual([
      "lifecycle.optIn: without the field, the denied write was not denied without effect",
    ]);
    // An outcome the effect does not bear out is not taken on its word.
    expect(problems(sdk({ ...sdkOptIn(), experimental: [{ ...landed("toolu_e"), outcome: "deny" }] }))).toEqual([
      "lifecycle.optIn: with experimental, the write was not denied without effect",
    ]);
  });

  it("needs on refused", () => {
    expect(problems(sdk({ ...sdkOptIn(), on: undefined }))).toEqual([
      "lifecycle.optIn: nativeToolHook: on was not refused",
    ]);
  });

  it("leaves an ACP receipt's opt-in as it was: the SDK's evidence does not hold there", () => {
    expect(problems({ lifecycle: { optIn: sdkOptIn() } })).toEqual([
      "lifecycle.optIn: without the field, the denied write did not take effect (a hook was in force)",
    ]);
    expect(
      problems({ lifecycle: { optIn: { default: [landed("toolu_d")], on: "refused", experimental: [denied("e")] } } }),
    ).toEqual([]);
  });
});
