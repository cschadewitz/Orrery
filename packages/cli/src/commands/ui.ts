/**
 * `orrery ui ...` - exercise agent-designed views without an agent (#1973). Incubating: behind the
 * `agent-ui` flag (ADR 0016).
 *
 *   ui catalog [--json]                       what a view may be made of on this daemon
 *   ui validate <file>                        check a spec file; exits 1 with the issue paths
 *   ui list [--status draft|kept] [--pinned] [--json]
 *   ui show <id> [--revision n] [--json]      one revision's spec and the view's history
 *   ui save <file> [--view <id> --expected <n>] [--note text] [--json]
 *   ui delete <id> [--yes]                    delete the view and purge its specs and comments
 *
 * Every command goes through the running daemon (`orrery serve`) over the same `ui.*` methods a
 * client or a tool calls, as the credential this CLI presents. Whose a save is follows that
 * credential, as the daemon verifies it: with the person's own (one that holds `ui.manage`) it is
 * recorded as theirs, and with a proposer's (`ui.read` and `ui.propose` only) as an agent's. No
 * flag says which. Either way it never changes which revision of an existing view they see;
 * `activate` in the app does that. `delete` is the person's own and needs `ui.manage`.
 *
 * Everything printed that somebody else may have written (a title, a note, a spec) is printed
 * inert: one line where a line is expected, and no control, bidirectional or invisible character
 * reaches the terminal as itself.
 */
import { readFile, stat } from "node:fs/promises";
import { resolve } from "node:path";
import readline from "node:readline/promises";
import { featureEnabled, OrreryError, setProcessOptIns } from "@orrery/core";
import { workspaceOptIns } from "../bootstrap.js";
import {
  HELLO_METHOD,
  helloOffer,
  UI_CATALOG_METHOD,
  UI_LIMITS,
  UI_VIEWS_DELETE_METHOD,
  UI_VIEWS_GET_METHOD,
  UI_VIEWS_LIST_METHOD,
  UI_VIEWS_SAVE_METHOD,
  UI_VIEWS_VALIDATE_METHOD,
  UiCatalogResultSchema,
  UiViewsDeleteResultSchema,
  UiViewsGetResultSchema,
  UiViewsListResultSchema,
  UiViewsSaveResultSchema,
  UiViewsValidateResultSchema,
  uiInertText,
  type UiSpecIssueRead,
  type UiViewRevisionInfo,
  type UiViewSummary,
} from "@orrery/protocol";
import { daemonCall } from "../daemon-client.js";
import { ORRERY_VERSION, type CommandContext } from "./index.js";

export const UI_HELP =
  "ui <catalog|validate|list|show|save|delete> ...  Agent-designed views (experimental, flag agent-ui): read the catalog, check and save a view spec, list and delete your views. Through the running daemon.";

export const UI_USAGE = `Experimental: needs "experimental: { agent-ui: true }" in orrery.config.yaml (or
ORRERY_EXPERIMENTAL=agent-ui) here and on the daemon.

  ui catalog [--json]
  ui validate <file>
  ui list [--status draft|kept] [--pinned] [--json]
  ui show <id> [--revision <n>] [--json]
  ui save <file> [--view <id> --expected <n>] [--note <text>] [--json]
  ui delete <id> [--yes]

A spec file is one JSON object: see 'ui catalog --json' for the kinds, the data sources, the
limits and a worked example.
validate and save exit 1 when the spec does not validate, with one line an issue: its path, its
code and what is wrong.
save without --view makes a new view, a draft until you keep it in the app. With --view it adds
a revision: --expected is the view's latest revision as 'ui show' printed it. A save never
changes the revision you see.
delete purges the view's specs, notes and comments from Orrery's store and cannot be undone.
--host/--port or ORRERY_DAEMON_URL choose the daemon (default 127.0.0.1:6722).`;

type Call = (method: string, params: unknown) => Promise<unknown>;

/** A spec file is read whole before the daemon sees it: a few times the spec limit, no more. */
const MAX_FILE_BYTES = 4 * UI_LIMITS.specBytes;

/** The daemon at `url`, checked once to keep views. */
async function connect(ctx: CommandContext, url: string): Promise<Call> {
  const hello = (await daemonCall(ctx, url, HELLO_METHOD, {
    client: `orrery/${ORRERY_VERSION}`,
    ...helloOffer(),
  })) as { methods?: string[] } | undefined;
  if (!hello)
    throw new OrreryError("NOT_SUPPORTED", `no daemon answers at ${url}: start one with 'orrery serve'`, { url });
  if (!hello.methods?.includes(UI_CATALOG_METHOD))
    throw new OrreryError(
      "NOT_SUPPORTED",
      `the daemon at ${url} offers no agent-designed views: turn on "experimental: { agent-ui: true }" in its configuration, and use a credential that holds ui.read`,
      { url },
    );
  const methods = new Set(hello.methods);
  return async (method, params) => {
    if (!methods.has(method))
      throw new OrreryError(
        "NOT_SUPPORTED",
        `the daemon at ${url} does not offer '${method}' to this credential (is it --read-only, or without the grant: ui.propose to save, ui.manage to delete?)`,
        { url },
      );
    const result = await daemonCall(ctx, url, method, params);
    if (result === undefined) throw new OrreryError("NOT_SUPPORTED", `the daemon at ${url} stopped answering`, { url });
    return result;
  };
}

const str = (ctx: CommandContext, flag: string): string | undefined =>
  typeof ctx.flags[flag] === "string" ? ctx.flags[flag] : undefined;

function need(value: string | undefined, what: string): string {
  if (!value) throw new OrreryError("CONFIG_INVALID", `ui needs ${what}`);
  return value;
}

function whole(value: string | undefined, flag: string): number | undefined {
  if (value === undefined) return undefined;
  if (!/^[1-9][0-9]{0,8}$/.test(value)) throw new OrreryError("CONFIG_INVALID", `--${flag} is a revision number`);
  return Number(value);
}

/** Characters that draw nothing or steer a terminal: never printed as themselves. */
const UNSAFE = /[\p{Cc}\p{Cf}\p{Co}\p{Cs}\p{Zl}\p{Zp}\p{Default_Ignorable_Code_Point}]/gu;
const escaped = (char: string): string =>
  [...char].map((point) => `\\u{${point.codePointAt(0)!.toString(16)}}`).join("");

/** One line of somebody else's text, inert: what a title, a note or a message is printed as. */
export const inertLine = (text: string, max = 400): string => uiInertText(text, max);

/**
 * `value` as indented JSON with every control, bidirectional and invisible character written as
 * an escape. `JSON.stringify` already escapes the C0 controls; this covers the rest, so a stored
 * spec that no longer validates still prints as plain visible text.
 */
export function inertJson(value: unknown, indent = 2): string {
  return JSON.stringify(value, null, indent)
    .split("\n")
    .map((line) => line.replace(UNSAFE, escaped))
    .join("\n");
}

const issueLine = (issue: UiSpecIssueRead): string =>
  `${issue.path ? inertLine(issue.path) : "(spec)"}: ${issue.code}: ${inertLine(issue.message)}`;

const who = (author: UiViewRevisionInfo["author"]): string => {
  if (author.kind === "system") return "orrery";
  if (author.kind === "person") return "you";
  // The route is the daemon's own record of the call. An outside agent's credential needs no
  // more said; a route this build does not know is printed as written, inert.
  const route = author.via?.route;
  if (route === "coordinator") return "the coordinator";
  return route === undefined || route === "credential" ? "an agent" : `an agent via ${inertLine(route, 40)}`;
};

/** One view on one line: id, state, the revision shown and the latest, open comments, title. */
export function viewLine(view: UiViewSummary): string {
  const revision =
    view.latestRevision === view.currentRevision
      ? `r${view.currentRevision}`
      : `r${view.currentRevision} (r${view.latestRevision} proposed by ${who(view.latest.author)})`;
  const open = view.openFeedback ? `  ${view.openFeedback} open comment${view.openFeedback === 1 ? "" : "s"}` : "";
  return `${view.id}  ${view.status}${view.pinned ? " pinned" : ""}  ${revision}${open}  ${inertLine(view.title, 80)}`;
}

async function readSpec(ctx: CommandContext, file: string): Promise<unknown> {
  const path = resolve(ctx.cwd, file);
  let text: string;
  try {
    if ((await stat(path)).size > MAX_FILE_BYTES)
      throw new OrreryError("CONFIG_INVALID", `${file} is larger than a spec may be (${UI_LIMITS.specBytes} bytes)`);
    text = await readFile(path, "utf8");
  } catch (error) {
    if (error instanceof OrreryError) throw error;
    throw new OrreryError("CONFIG_INVALID", `cannot read ${file}`);
  }
  try {
    return JSON.parse(text) as unknown;
  } catch {
    throw new OrreryError("CONFIG_INVALID", `${file} is not JSON: a view spec is one JSON object`);
  }
}

/** The daemon's own verdict on `spec`. Prints the issues and answers false when it has any. */
async function validates(ctx: CommandContext, call: Call, spec: unknown, file: string): Promise<boolean> {
  const result = UiViewsValidateResultSchema.parse(await call(UI_VIEWS_VALIDATE_METHOD, { spec }));
  if (result.valid) {
    for (const warning of result.warnings) ctx.err(`advice: ${issueLine(warning)}`);
    return true;
  }
  ctx.err(`${file} does not validate: ${result.issues.length} issue${result.issues.length === 1 ? "" : "s"}`);
  for (const issue of result.issues) ctx.err(`  ${issueLine(issue)}`);
  return false;
}

async function confirmDelete(ctx: CommandContext, id: string): Promise<boolean> {
  if (ctx.flags.yes) return true;
  if (!process.stdin.isTTY)
    throw new OrreryError("CONFIG_INVALID", "ui delete asks first: pass --yes to delete without asking");
  const rl = readline.createInterface({ input: process.stdin, output: process.stdout });
  try {
    const answer = await rl.question(
      `Delete ${id} and purge its specs, notes and comments from Orrery's store? This cannot be undone. [y/N] `,
    );
    return /^y(es)?$/i.test(answer.trim());
  } finally {
    rl.close();
  }
}

export async function uiCommand(ctx: CommandContext, url: string): Promise<number> {
  // Experimental (#1978): on where this workspace's configuration opts in
  // (`experimental: { agent-ui: true }`), or `ORRERY_EXPERIMENTAL` names it.
  setProcessOptIns(await workspaceOptIns(ctx.cwd, ctx.configPath));
  if (!featureEnabled("agent-ui"))
    throw new OrreryError(
      "NOT_SUPPORTED",
      "agent-designed views are off: they are experimental; opt in with `experimental: { agent-ui: true }` in orrery.config.yaml (or ORRERY_EXPERIMENTAL=agent-ui)",
    );
  const [sub, ...args] = ctx.positionals;
  const json = ctx.flags.json === true;
  switch (sub) {
    case "catalog": {
      const catalog = UiCatalogResultSchema.parse(await (await connect(ctx, url))(UI_CATALOG_METHOD, {}));
      if (json) {
        ctx.out(inertJson(catalog));
        return 0;
      }
      ctx.out(`view spec ${catalog.spec.major}.${catalog.spec.minor}`);
      ctx.out(`components (${catalog.components.length}):`);
      for (const component of catalog.components)
        ctx.out(`  ${inertLine(component.kind, 40).padEnd(18)} ${inertLine(component.summary)}`);
      ctx.out(`data sources (${catalog.sources.length}):`);
      for (const source of catalog.sources)
        ctx.out(
          `  ${inertLine(source.id, 80).padEnd(22)} ${inertLine(source.summary)} (needs ${inertLine(source.permission, 80)})`,
        );
      ctx.out("The props, params, fields, limits and a worked example: orrery ui catalog --json");
      return 0;
    }
    case "validate": {
      const file = need(args[0], "a spec file");
      const spec = await readSpec(ctx, file);
      if (!(await validates(ctx, await connect(ctx, url), spec, file))) return 1;
      ctx.out(`${file} validates`);
      return 0;
    }
    case undefined:
    case "list": {
      const status = str(ctx, "status");
      if (status !== undefined && status !== "draft" && status !== "kept")
        throw new OrreryError("CONFIG_INVALID", "--status is draft or kept");
      const { views } = UiViewsListResultSchema.parse(
        await (
          await connect(ctx, url)
        )(UI_VIEWS_LIST_METHOD, {
          ...(status ? { status } : {}),
          ...(ctx.flags.pinned === true ? { pinned: true } : {}),
        }),
      );
      if (json) ctx.out(inertJson(views));
      else if (!views.length) ctx.out("no views");
      else for (const view of views) ctx.out(viewLine(view));
      return 0;
    }
    case "show": {
      const viewId = need(args[0], "a view id");
      const revision = whole(str(ctx, "revision"), "revision");
      const got = UiViewsGetResultSchema.parse(
        await (
          await connect(ctx, url)
        )(UI_VIEWS_GET_METHOD, { viewId, ...(revision ? { revision } : {}) }),
      );
      if (json) {
        ctx.out(inertJson(got));
        return 0;
      }
      ctx.out(viewLine(got.view));
      ctx.out("revisions:");
      for (const entry of got.history)
        ctx.out(
          `  r${entry.number}${entry.number === got.view.currentRevision ? " (current)" : ""}  ${inertLine(entry.at, 40)}  by ${who(entry.author)}${entry.note ? `  ${inertLine(entry.note)}` : ""}`,
        );
      if (got.revision.issues?.length) {
        ctx.out(`revision ${got.revision.number} no longer validates on this daemon:`);
        for (const issue of got.revision.issues) ctx.out(`  ${issueLine(issue)}`);
      }
      ctx.out(`spec of revision ${got.revision.number}:`);
      ctx.out(inertJson(got.revision.spec));
      return 0;
    }
    case "save": {
      const file = need(args[0], "a spec file");
      const viewId = str(ctx, "view");
      const expected = whole(str(ctx, "expected"), "expected");
      if ((viewId === undefined) !== (expected === undefined))
        throw new OrreryError(
          "CONFIG_INVALID",
          "give --view and --expected together to add a revision, or neither to make a new view",
        );
      const note = str(ctx, "note");
      const spec = await readSpec(ctx, file);
      const call = await connect(ctx, url);
      // Asked first, so a spec that does not validate is answered with its issues and nothing is written.
      if (!(await validates(ctx, call, spec, file))) return 1;
      const saved = UiViewsSaveResultSchema.parse(
        await call(UI_VIEWS_SAVE_METHOD, {
          spec,
          ...(viewId ? { viewId, expectedRevision: expected } : {}),
          ...(note ? { note } : {}),
        }),
      );
      if (json) {
        ctx.out(inertJson(saved));
        return 0;
      }
      ctx.out(`${saved.created ? "saved a new view" : `saved revision ${saved.revision}`}: ${viewLine(saved.view)}`);
      if (!saved.created && saved.view.currentRevision !== saved.revision)
        ctx.out(
          `revision ${saved.view.currentRevision} is still the one shown; choose revision ${saved.revision} in the app to use it`,
        );
      return 0;
    }
    case "delete": {
      const viewId = need(args[0], "a view id");
      // Connect first, so a refused or absent daemon is said before the question is asked.
      const call = await connect(ctx, url);
      if (!(await confirmDelete(ctx, viewId))) {
        ctx.out("nothing deleted");
        return 1;
      }
      const result = UiViewsDeleteResultSchema.parse(await call(UI_VIEWS_DELETE_METHOD, { viewId }));
      if (json) {
        ctx.out(inertJson(result));
        return 0;
      }
      ctx.out(
        `deleted ${viewId}; purged its text from ${result.purged} journal event${result.purged === 1 ? "" : "s"}`,
      );
      if (result.remains.length) ctx.out(`Copies may remain where Orrery cannot reach: ${result.remains.join(", ")}`);
      return 0;
    }
    default:
      throw new OrreryError("CONFIG_INVALID", `unknown ui command '${inertLine(sub, 40)}'; see orrery ui --help`);
  }
}
