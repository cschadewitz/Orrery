/** What long.mjs makes of its readings. */
import { grows } from "../growth/readings.mjs";

const HELD = ["memory", "helpers", "threads", "descriptors", "connections", "children"];

/**
 * What the daemon holds at the end that a new one on the same store does not, and that grew while it worked. A new
 * daemon of TypeScript differs from the next by some megabytes, and a counted thing may be opened late.
 */
export function kept({ readings, again }) {
  const last = readings.at(-1);
  return HELD.filter((key) => {
    const bytes = key === "memory" || key === "helpers";
    const more = last[key] - again[key];
    return grows(key, { readings, rest: last }) && (bytes ? more > Math.max(4_194_304, again[key] * 0.1) : more > 2);
  });
}

/** For so long a daemon warms up: its memory grows, and a new one has less, with no leak. */
const WARM_MINUTES = 60;

export const verdictOf = ({ readings, again, minutes }) =>
  minutes < WARM_MINUTES
    ? { status: "not measured", why: `${minutes} minutes are too short to find a leak` }
    : { status: "completed", kept: kept({ readings, again }) };

const shown = (key, value) => {
  if (value === undefined) return "-";
  return key === "memory" || key === "helpers" ? `${(value / 1_048_576).toFixed(1)} MB` : String(value);
};

export function longMarkdown(results, { minutes }) {
  const rows = [];
  for (const key of [...HELD, "files"])
    for (const [name, { readings, again }] of Object.entries(results))
      rows.push([
        key === "files" ? "files in the store" : key,
        name,
        ...[readings[0], readings[readings.length >> 1], readings.at(-1), again].map((one) => shown(key, one?.[key])),
      ]);
  const head = ["at rest", "", "first", "half-way", "last", "a new daemon on that store"];
  const verdicts = Object.entries(results).map(([name, { status, why, verdict, perHour }]) => {
    if (status !== "completed") return `**${name} did not get to the end, so nothing is said about leaks.** ${why}`;
    if (verdict.status !== "completed") return `${name} got to the end. Leaks were not measured: ${verdict.why}.`;
    const memory = `Its memory changed by ${perHour.toFixed(1)} MB an hour.`;
    return verdict.kept.length > 0
      ? `**${name} keeps ${verdict.kept.join(", ")}.** ${memory}`
      : `No leak was found in ${name} under this work. ${memory}`;
  });
  return [
    `### ${minutes} minutes of steady work`,
    "",
    ...[head, head.map(() => "---"), ...rows].map((row) => `| ${row.join(" | ")} |`),
    "",
    ...verdicts,
    "",
  ].join("\n");
}
