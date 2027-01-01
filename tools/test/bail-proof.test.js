/** Temporary proof for pull request 2317, never merged: a rescued failure, then a lasting one. */
import { appendFileSync } from "node:fs";
import { expect, it } from "vitest";

let runs = 0;
it("transient: fails once, passes on its retry", () => expect(++runs).toBe(2));
it("the suite went on after the rescued test", async () => {
  await new Promise((done) => setTimeout(done, 90_000));
}, 120_000);
it("lasting: fails on every attempt", () => {
  appendFileSync(`${process.env.RUNNER_TEMP}/lasting-attempts`, "x");
  expect(1).toBe(2);
});
it("after the lasting failure: must not run", () => {
  appendFileSync(`${process.env.RUNNER_TEMP}/ran-after`, "x");
});
