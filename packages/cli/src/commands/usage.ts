/**
 * `orrery usage` - what agent turns used in a window, from the usage ledger (#345). Incubating: behind
 * the `usage-ledger` flag. It asks the running daemon, which records what is missing first.
 */
import { OrreryError, USAGE_GROUPS } from "@orrery/core";
import {
  HELLO_METHOD,
  helloOffer,
  USAGE_SUMMARY_METHOD,
  UsageSummaryResultSchema,
  type UsageSummaryParams,
  type UsageSummaryResult,
  type UsageTotalsView,
} from "@orrery/protocol";
import { daemonCall } from "../daemon-client.js";
import { inert } from "../human-input-cli.js";
import { ORRERY_VERSION, type CommandContext } from "./index.js";
import { inertJson } from "./ui.js";

export const USAGE_HELP =
  "usage [--from t] [--to t] [--by group] [--json]  Tokens and cost of agent turns (incubating, flag usage-ledger), through the running daemon.";

export const USAGE_USAGE = `Incubating: needs ORRERY_INCUBATING=usage-ledger here and on the daemon.

  usage [--from <time>] [--to <time>] [--by ${USAGE_GROUPS.join("|")}] [--json]

A turn counts in the window it started in: at or after --from, and before --to. A time is a date, which
is the start of that day here, or an ISO time with its offset. Without them every recorded turn counts.
Costs marked estimated are worked out from token counts and list prices, and are not a bill. A turn
whose figures are not known is in no sum, and is counted on its own. So is one whose use is in the
figure of a later turn of its session, which can be in another window or group.
--host/--port or ORRERY_DAEMON_URL choose the daemon (default 127.0.0.1:6722).`;

const invalid = (message: string) => new OrreryError("CONFIG_INVALID", message);

/** A flag's time: a day as it starts here, or an ISO time that says its offset. */
export function usageTime(flag: string, given: unknown): string | undefined {
  if (given === undefined) return undefined;
  const text = typeof given === "string" ? given : "";
  const day = /^(\d{4})-(\d{2})-(\d{2})$/.exec(text);
  if (day) {
    const [year, month, date] = day.slice(1).map(Number) as [number, number, number];
    const start = new Date(year, month - 1, date);
    if (start.getMonth() === month - 1 && start.getDate() === date) return start.toISOString();
  } else if (/^\d{4}-\d{2}-\d{2}T.*(Z|[+-]\d{2}:\d{2})$/.test(text) && !Number.isNaN(Date.parse(text)))
    return new Date(text).toISOString();
  throw invalid(`--${flag} needs a date like 2026-12-01, or a time like 2026-12-01T09:00:00Z`);
}

export async function usageCommand(ctx: CommandContext, url: string): Promise<number> {
  if (ctx.positionals.length) throw invalid("usage takes no arguments, only --from, --to, --by and --json");
  const { flags } = ctx;
  const by = USAGE_GROUPS.find((group) => group === flags.by);
  if (flags.by !== undefined && !by) throw invalid(`--by is one of ${USAGE_GROUPS.join(", ")}`);
  const from = usageTime("from", flags.from);
  const to = usageTime("to", flags.to);
  if (from && to && from >= to) throw invalid("--to must be later than --from");
  const params: UsageSummaryParams = { ...(from ? { from } : {}), ...(to ? { to } : {}), ...(by ? { by } : {}) };

  const hello = (await daemonCall(ctx, url, HELLO_METHOD, {
    client: `orrery/${ORRERY_VERSION}`,
    ...helloOffer(),
  })) as { methods?: string[] } | undefined;
  if (!hello)
    throw new OrreryError("NOT_SUPPORTED", `no daemon answers at ${url}: start one with 'orrery serve'`, { url });
  if (!hello.methods?.includes(USAGE_SUMMARY_METHOD))
    throw new OrreryError(
      "NOT_SUPPORTED",
      `the daemon at ${url} keeps no usage ledger: start it with ORRERY_INCUBATING=usage-ledger`,
      { url },
    );
  const summary = UsageSummaryResultSchema.parse(await daemonCall(ctx, url, USAGE_SUMMARY_METHOD, params));
  if (flags.json === true) ctx.out(inertJson({ ...params, ...summary }));
  else for (const line of usageLines(summary, by)) ctx.out(line);
  return 0;
}

const number = (n: number) => n.toLocaleString("en-US");
const turns = (n: number) => `${number(n)} turn${n === 1 ? "" : "s"}`;
const money = (costs: UsageTotalsView["cost"]["actual"]) =>
  costs.map(({ currency, amount }) => `${amount.toFixed(4)} ${inert(currency)}`).join(" + ");

function costText({ cost }: UsageTotalsView): string {
  const parts = [
    ...(cost.actual.length ? [`${money(cost.actual)} charged`] : []),
    ...(cost.estimated.length ? [`${money(cost.estimated)} estimated`] : []),
  ];
  return parts.join(", ") || (cost.carried && !cost.unknown ? "with a later turn" : "not known");
}

const nameOf = ({ key }: { key?: string | undefined }) => (key === undefined ? "(not said)" : inert(key));

/** What the sums leave out, for tokens and for cost: one can be missing of a turn whose other is there. */
function gapsOf({ tokens, cost }: UsageTotalsView): string[] {
  const of = (figure: string, parts: [number, string][]) => {
    const said = parts.filter(([n]) => n > 0).map(([n, what]) => `${turns(n)} ${what}`);
    return said.length ? [`${figure} ${said.join(", ")}`] : [];
  };
  return [
    ...of("tokens", [
      [tokens.unknown, "not known"],
      [tokens.carried, "counted with a later turn"],
      [tokens.partial, "a lower bound"],
    ]),
    ...of("cost", [
      [cost.unknown, "not known"],
      [cost.carried, "counted with a later turn"],
    ]),
  ];
}

export function usageLines(summary: UsageSummaryResult, by?: UsageSummaryParams["by"]): string[] {
  const { total, groups, sources, missingRuns } = summary;
  const lines: string[] = [];
  if (!total.turns) lines.push("No agent turns in this window.");
  else {
    const row = (name: string, t: UsageTotalsView) => {
      const tokens = (n: number) => (t.tokens.reported ? number(n) : "-");
      const { input, cachedInput, output } = t.tokens;
      return [name, number(t.turns), tokens(input), tokens(cachedInput), tokens(output), costText(t)];
    };
    const rows = [
      [by ?? "", "turns", "input", "of it cached", "output", "cost"],
      ...groups.map((group) => row(nameOf(group), group)),
      row("total", total),
    ];
    const widths = rows[0]!.map((_, i) => Math.max(...rows.map((r) => r[i]!.length)));
    for (const r of rows)
      lines.push(
        r
          .map((cell, i) => (i === 0 || i === r.length - 1 ? cell.padEnd(widths[i]!) : cell.padStart(widths[i]!)))
          .join("  ")
          .trimEnd(),
      );
    const gaps = [...groups.map((g) => [nameOf(g), g] as const), ["total", total] as const].flatMap(([name, t]) =>
      gapsOf(t).map((gap) => `  ${name}: ${gap}`),
    );
    if (gaps.length) lines.push("Not all of it is in these sums:", ...gaps);
    if (total.tokens.carried || total.cost.carried)
      lines.push("A later turn can be past this window, or in another group.");
    const never = (kind: "tokens" | "cost") =>
      sources.filter((source) => source[kind] === "unavailable").map((source) => inert(source.agentId));
    for (const kind of ["tokens", "cost"] as const)
      if (never(kind).length) lines.push(`As set up now, Orrery cannot learn ${kind} from: ${never(kind).join(", ")}.`);
  }
  if (missingRuns)
    lines.push(
      `${number(missingRuns)} run${missingRuns === 1 ? "" : "s"} may have used more: not recorded yet, or the log cannot be read or was replaced.`,
    );
  return lines;
}
