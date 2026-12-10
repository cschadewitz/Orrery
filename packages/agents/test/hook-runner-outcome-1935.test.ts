/**
 * What a finished command hook's exit and output mean (#1935, docs/hooks.md "The `command`
 * handler's contract"), without a process.
 */
import { describe, expect, it } from "vitest";
import { HOOK_LIMITS } from "@orrery/core";
import { hookExitOutcome } from "../src/hook-runner/index.js";

const bytes = (text: string) => new TextEncoder().encode(text);
const ok = { code: 0, signal: null };

describe("hookExitOutcome", () => {
  it.each([
    ["empty", ""],
    ["only whitespace", " \n\t"],
    ["an empty object", "{}"],
    ["continue", '{"decision":"continue"}'],
  ])("exit 0 with %s is continue", (_name, stdout) => {
    expect(hookExitOutcome("tool.pre", ok, bytes(stdout), "")).toEqual({
      ok: true,
      decision: stdout.includes("continue") ? { decision: "continue" } : {},
    });
  });

  it.each([
    ["text", "hello", "stdout-invalid"],
    ["two objects", '{"decision":"deny"}\n{"decision":"deny"}', "stdout-invalid"],
    ["an array", "[{}]", "stdout-invalid"],
    ["null", "null", "stdout-invalid"],
    ["a string", '"deny"', "stdout-invalid"],
    ["allow", '{"decision":"allow"}', "decision-invalid"],
    ["an unknown field", '{"extra":1}', "decision-invalid"],
    ["context on tool.pre", '{"context":"x"}', "decision-invalid"],
  ])("exit 0 with %s fails", (_name, stdout, failure) => {
    expect(hookExitOutcome("tool.pre", ok, bytes(stdout), "")).toMatchObject({ ok: false, failure });
  });

  it("exit 0 with invalid UTF-8 fails", () => {
    expect(hookExitOutcome("tool.pre", ok, Uint8Array.of(0x7b, 0xff, 0x7d), "")).toMatchObject({
      ok: false,
      failure: "stdout-invalid",
    });
  });

  it("exit 0 over the bound fails", () => {
    const stdout = bytes("{}".padEnd(HOOK_LIMITS.stdoutBytes + 1, " "));
    expect(hookExitOutcome("tool.pre", ok, stdout, "")).toMatchObject({ ok: false, failure: "stdout-over-bound" });
  });

  it("a retry needs a reason", () => {
    expect(hookExitOutcome("step.completing", ok, bytes('{"decision":"retry"}'), "")).toMatchObject({
      ok: false,
      failure: "decision-invalid",
    });
  });

  it.each([
    ["tool.pre", "deny"],
    ["permission.request", "deny"],
    ["run.admit", "block"],
    ["step.completing", "fail"],
    ["memory.admitting", "hold"],
  ] as const)("exit 2 at %s is %s, with stderr as the reason and stdout unread", (event, decision) => {
    const exit = { code: 2, signal: null };
    expect(hookExitOutcome(event, exit, bytes("not json"), "why")).toEqual({
      ok: true,
      decision: { decision, reason: "why" },
    });
    expect(hookExitOutcome(event, exit, bytes(""), "")).toEqual({ ok: true, decision: { decision } });
  });

  it("exit 2 on an observe event fails", () => {
    expect(hookExitOutcome("run.finished", { code: 2, signal: null }, bytes(""), "x")).toMatchObject({
      ok: false,
      failure: "exit-code",
    });
  });

  it.each([1, 3, 127, 255])("exit %i fails", (code) => {
    expect(hookExitOutcome("tool.pre", { code, signal: null }, bytes("{}"), "")).toMatchObject({
      ok: false,
      failure: "exit-code",
    });
  });

  it("a signal fails, even with a decision on stdout", () => {
    expect(hookExitOutcome("tool.pre", { code: null, signal: "SIGTERM" }, bytes("{}"), "")).toMatchObject({
      ok: false,
      failure: "signal",
    });
  });
});
