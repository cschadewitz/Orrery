/** The table of speed.mjs: the medians of both daemons beside each other, and what was cut short or left out. */
const median = (values) => {
  const sorted = values.toSorted((a, b) => a - b);
  const middle = sorted.length >> 1;
  return sorted.length % 2 ? sorted[middle] : (sorted[middle - 1] + sorted[middle]) / 2;
};
const shown = (value) => (value >= 100 ? value.toFixed(0) : value >= 10 ? value.toFixed(1) : value.toFixed(2));
const all = (readings, status) => readings.every((reading) => reading?.status === status);

/** What one daemon's readings of one figure, one for each round, come to: text, and a number if all completed. */
function cell(readings, unit) {
  if (all(readings, "completed")) {
    const values = readings.map(({ values }) => values[unit]);
    if (values.includes(undefined)) return { text: "-" };
    return { value: median(values), text: shown(median(values)) };
  }
  if (all(readings, "timeout")) {
    if (readings.every(({ values }) => values?.[unit] !== undefined)) {
      const value = shown(median(readings.map(({ values }) => values[unit])));
      if (readings.some(({ expected }) => expected === undefined)) return { text: `${value} (cut short)` };
      const done = readings.map(({ done }) => done);
      const [least, most] = [Math.min(...done), Math.max(...done)];
      return { text: `${value} (${least === most ? least : `${least} to ${most}`} of ${readings[0].expected})` };
    }
    const bounds = readings.map(({ atLeast }) => atLeast?.[unit]);
    return { text: bounds.includes(undefined) ? "cut short" : `>${shown(Math.min(...bounds))}` };
  }
  if (readings.every((reading) => !reading || reading.status === "not measured")) return { text: "-" };
  const completed = readings.filter((reading) => reading?.status === "completed").length;
  return { text: `completed in ${completed} of ${readings.length} rounds` };
}

/**
 * The rows for `taken`, which has each daemon's rounds: `{ TypeScript: [round…], Rust: [round…] }`, a round being a
 * reading (reads.mjs) for each figure. There is a ratio only where every round of both daemons completed.
 */
export function rowsOf({ TypeScript, Rust }) {
  const rounds = [...TypeScript, ...Rust];
  const rows = [];
  for (const what of new Set(rounds.flatMap((round) => Object.keys(round)))) {
    const readings = rounds.map((round) => round[what]).filter(Boolean);
    const units = new Set(readings.flatMap(({ values, atLeast }) => Object.keys({ ...values, ...atLeast })));
    for (const unit of units.size > 0 ? units : [undefined]) {
      const [typescript, rust] = [TypeScript, Rust].map((own) =>
        cell(
          own.map((round) => round[what]),
          unit,
        ),
      );
      const paired = TypeScript.length === Rust.length && typescript.value > 0 && rust.value !== undefined;
      const ratio = paired ? shown(rust.value / typescript.value) : "-";
      rows.push([unit ? `${what}, ${unit}` : what, typescript.text, rust.text, ratio]);
    }
  }
  return rows;
}

const HEAD = ["", "TypeScript", "Rust", "Rust / TypeScript"];

export function plain(rows) {
  const table = [HEAD, ...rows];
  const widths = HEAD.map((_, column) => Math.max(...table.map((row) => row[column].length)));
  return table
    .map((row) => row.map((text, at) => (at ? text.padStart(widths[at]) : text.padEnd(widths[at]))).join("  "))
    .join("\n");
}

export const markdown = (rows) =>
  [HEAD, ["---", "--:", "--:", "--:"], ...rows].map((row) => `| ${row.join(" | ")} |`).join("\n");
