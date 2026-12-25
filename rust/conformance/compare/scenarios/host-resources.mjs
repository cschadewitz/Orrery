/** What the daemon says of its machine: which readings there are, their fields and states, and who may ask. */
import { everyFeature } from "../features.mjs";

export const about = "the readings of the daemon's machine, and who may ask for them";
export const env = everyFeature;

const HELLO = { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" };
/** Readings that stay as they are while two daemons are asked one after the other. */
const STEADY = /(capacity|total|logical|cores|limit|size)/i;

/** An answer whose moving numbers, such as the load, are told as what they are. */
function still(value, name = "") {
  if (Array.isArray(value)) return value.map((entry) => still(entry, name));
  if (value !== null && typeof value === "object")
    return Object.fromEntries(Object.entries(value).map(([key, entry]) => [key, still(entry, key)]));
  if (typeof value !== "number" || STEADY.test(name)) return value;
  if (name.endsWith("Bytes")) return Number.isInteger(value) ? "whole bytes" : "a part of a byte";
  return "a number";
}

export async function run(daemon) {
  const { call, must, record } = daemon;
  await call("hello", HELLO);
  const discovered = await must("operator.discover", {});
  const target = discovered.target;
  const ask = async (step) => record(step, still(await call("operator.hostResources", { target }, { quiet: true })));
  await ask("the first reading");
  // The rates need two.
  await new Promise((resolve) => setTimeout(resolve, 6000));
  await ask("the second reading");
  await ask("one asked for too soon");
  await call("operator.hostResources", {});
  await call("operator.hostResources", { target, path: "/" });
  await call("operator.hostResources", { target: { ...target, instanceId: "00000000-0000-4000-8000-000000000000" } });
  await call("operator.hostResources", { target }, { as: null });
  await call("operator.hostResources", { target }, { as: "orca1.x.y" });
}
