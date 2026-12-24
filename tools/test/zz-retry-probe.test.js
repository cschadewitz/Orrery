/** TEMPORARY probe for PR 2314: fails on its first attempt only. Reverted before review. */
import { expect, it } from "vitest";
let runs = 0;
it("retry probe fails once", () => expect(++runs, "probe-message-must-not-be-reported").toBe(2));
