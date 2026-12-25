/**
 * The dashboard-v1 fixtures (packages/protocol/fixtures/dashboard-v1/) for the dashboard's tests,
 * and the cases applied to their base packets as the fixtures README says. The page's own
 * playback (`src/fixture-client.ts`) uses the same `applyCase`.
 */
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { applyCase, type FixtureCase } from "../src/fixture-client.js";

// A path join, not `new URL(…, import.meta.url)`: under happy-dom `URL` is the DOM's.
const dir = join(dirname(fileURLToPath(import.meta.url)), "../../protocol/fixtures/dashboard-v1");
const read = (name: string): unknown => JSON.parse(readFileSync(join(dir, name), "utf8"));

export const FIXTURES = { "packets.json": read("packets.json"), "cases.json": read("cases.json") };
export const PACKETS = FIXTURES["packets.json"] as Record<
  "session" | "overview" | "runs" | "run" | "attention" | "agents" | "fleet" | "files",
  Record<string, unknown>
>;
export const CASES = FIXTURES["cases.json"] as FixtureCase[];

/** The packet a case describes. */
export function casePacket(id: string): unknown {
  const found = CASES.find((c) => c.id === id);
  if (!found) throw new Error(`no fixture case ${id}`);
  return applyCase(PACKETS, found);
}
