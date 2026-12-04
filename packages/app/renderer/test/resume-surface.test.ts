/** The surface a remount for a new connection lands on, when the person asked for it (#1368). */
import { expect, it } from "vitest";
import { resumeOn, takeResumeSurface } from "../src/chrome/resume-surface.js";

it("is read once, and can be withdrawn", () => {
  expect(takeResumeSurface()).toBeUndefined();
  resumeOn("config");
  expect(takeResumeSurface()).toBe("config");
  expect(takeResumeSurface()).toBeUndefined();
  resumeOn("config");
  resumeOn(undefined);
  expect(takeResumeSurface()).toBeUndefined();
});
