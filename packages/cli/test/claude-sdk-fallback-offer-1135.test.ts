/**
 * The per-agent retry-offer setting on the Claude Agent SDK route (#1135): the agent's
 * `claudeCode.modelFallbackOffer` wins when set; left out, it is off and a person is asked once,
 * and their answer is remembered in the store, per agent, for every later session.
 */
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { FALLBACK_OFFER_FILE, claudeSdkFallbackOfferSetting } from "../src/claude-sdk-fallback-offer.js";

let storeDir: string;
beforeEach(async () => {
  storeDir = await mkdtemp(join(tmpdir(), "orca-fallback-offer-"));
});
afterEach(async () => {
  await rm(storeDir, { recursive: true, force: true });
});

const setting = (agentId: string, configured?: "off" | "on") =>
  claudeSdkFallbackOfferSetting({ agentId, configured, storeDir, now: () => new Date("2026-12-03T04:00:00Z") });

describe("the retry-offer setting (#1135)", () => {
  it("asks first by default, then remembers a person's answer per agent, for later sessions too", async () => {
    expect(await setting("a").state()).toBe("ask-first");
    await setting("a").answered(true);
    expect(await setting("a").state()).toBe("on");
    expect(await setting("b").state()).toBe("ask-first");
    await setting("b").answered(false);
    expect(await setting("b").state()).toBe("off");
    expect(JSON.parse(await readFile(join(storeDir, FALLBACK_OFFER_FILE), "utf8"))).toEqual({
      version: 1,
      agents: {
        a: { asked: true, enabled: true, at: "2026-12-03T04:00:00.000Z" },
        b: { asked: true, enabled: false, at: "2026-12-03T04:00:00.000Z" },
      },
    });
  });

  it("lets the agent's config win over a remembered answer", async () => {
    await setting("a").answered(true);
    expect(await setting("a", "off").state()).toBe("off");
    await setting("b").answered(false);
    expect(await setting("b", "on").state()).toBe("on");
  });

  it("fails closed on a file it did not write, rather than read it as no answer", async () => {
    await writeFile(join(storeDir, FALLBACK_OFFER_FILE), "not json");
    await expect(setting("a").state()).rejects.toThrow();
    await writeFile(join(storeDir, FALLBACK_OFFER_FILE), JSON.stringify({ version: 2, agents: {} }));
    await expect(setting("a").state()).rejects.toThrow(/not a retry-offer settings file/);
  });
});
