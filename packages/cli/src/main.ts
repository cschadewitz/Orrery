#!/usr/bin/env node
/** `orrery` command line. */
// First, before any module that reads the environment while it loads.
import { takeOneTimeEnv } from "./start-env.js";
import "./legacy-env.js";
import "./owned-fs-addon-env.js";
import { parseArgs } from "node:util";
import { consoleLogger, describeError, isOrreryError, type Logger } from "@orrery/core";
import { isProtocolFault } from "@orrery/protocol";
import { commands, ORRERY_VERSION } from "./commands/index.js";
import { assertClosedUpdateCommand, enterCommandUpdateBootstrap } from "./update-bootstrap.js";
import { becomeRustDaemon, rustDaemonBinary } from "./rust-daemon.js";
import { dirname, resolve } from "node:path";
import { homedir } from "node:os";

const USAGE = `orrery - orchestration for coding agents

usage: orrery <command> [options]

commands:
${Object.values(commands)
  .map((c) => "  " + c.help)
  .join("\n")}

global options:
  --config <file>    orrery.config.yaml to use (default: nearest one upwards from cwd)
  --cwd <dir>        working directory (default: process cwd)
  --help             show this help
  --version          print the Orrery version and exit
`;

/** Every option any command reads: the parser refuses the rest (`test/declared-options-2602.test.ts`). */
export const OPTIONS = {
  config: { type: "string" },
  endpoint: { type: "string" },
  "token-env": { type: "string" },
  toolset: { type: "string" },
  cwd: { type: "string" },
  var: { type: "string", multiple: true },
  "var-json": { type: "string", multiple: true },
  "workflow-version": { type: "string" },
  "expected-workflow-revision": { type: "string" },
  "trusted-proxy": { type: "string", multiple: true },
  "tailnet-ingress": { type: "string" },
  "tailnet-app-capability": { type: "string" },
  "proxy-socket": { type: "string" },
  "allow-origin": { type: "string", multiple: true },
  "unauthenticated-loopback": { type: "boolean" },
  preset: { type: "string" },
  label: { type: "string" },
  "workflow-scope": { type: "string", multiple: true },
  "plan-scope": { type: "string", multiple: true },
  secret: { type: "string", multiple: true },
  "mcp-server": { type: "string", multiple: true },
  skill: { type: "string", multiple: true },
  "judge-disclosure": { type: "boolean" },
  peers: { type: "boolean" },
  "judge-disclosure-kind": { type: "string", multiple: true },
  "host-key": { type: "string", multiple: true },
  permission: { type: "string", multiple: true },
  "jump-host-key": { type: "string", multiple: true },
  issue: { type: "boolean" },
  /** `remote enroll|unenroll <id> --coordinator` (#1897, incubating). */
  coordinator: { type: "boolean" },
  "runs-scope": { type: "string" },
  "expires-at": { type: "string" },
  agent: { type: "string", multiple: true },
  model: { type: "string", multiple: true },
  "item-workflow": { type: "string" },
  "template-pack": { type: "string" },
  body: { type: "string" },
  "body-file": { type: "string" },
  "idempotency-key": { type: "string" },
  dir: { type: "string" },
  "log-level": { type: "string" },
  note: { type: "string" },
  checkpoint: { type: "string" },
  plan: { type: "string" },
  status: { type: "string" },
  rationale: { type: "string" },
  workflow: { type: "string" },
  run: { type: "string" },
  host: { type: "string" },
  port: { type: "string" },
  "ssh-port": { type: "string" },
  identity: { type: "string" },
  confirm: { type: "string" },
  tailnet: { type: "boolean" },
  "push-bundle": { type: "boolean" },
  pool: { type: "string" },
  "remote-id": { type: "string" },
  join: { type: "boolean" },
  restart: { type: "boolean" },
  repo: { type: "string" },
  name: { type: "string" },
  ref: { type: "string", multiple: true },
  json: { type: "boolean" },
  /** `trackers preview|sync --all` and `trackers sync --full` (#349, incubating). */
  all: { type: "boolean" },
  full: { type: "boolean" },
  kind: { type: "string" },
  why: { type: "string" },
  // `orrery usage` (#345): its window and grouping.
  from: { type: "string" },
  to: { type: "string" },
  by: { type: "string" },
  topic: { type: "string" },
  // `orrery peers messages` (#377): its filters and paging.
  participant: { type: "string" },
  state: { type: "string" },
  limit: { type: "string" },
  cursor: { type: "string" },
  mine: { type: "boolean" },
  place: { type: "string" },
  // `orrery memory digest`.
  since: { type: "string" },
  until: { type: "string" },
  shareable: { type: "boolean" },
  // `orrery eval` (#2473).
  suite: { type: "string" },
  "min-pass-rate": { type: "string" },
  "not-worse": { type: "boolean" },
  // `orrery ui` (#1973).
  view: { type: "string" },
  expected: { type: "string" },
  revision: { type: "string" },
  pinned: { type: "boolean" },
  reason: { type: "string" },
  title: { type: "string" },
  message: { type: "string" },
  yes: { type: "boolean" },
  definition: { type: "string" },
  program: { type: "string" },
  interpreter: { type: "string" },
  event: { type: "string" },
  scope: { type: "string" },
  hook: { type: "string" },
  fixture: { type: "string" },
  "from-run": { type: "string" },
  seq: { type: "string" },
  index: { type: "string" },
  follow: { type: "boolean" },
  // `orrery coordinator export`.
  out: { type: "string" },
  pending: { type: "boolean" },
  local: { type: "boolean" },
  force: { type: "boolean" },
  quiet: { type: "boolean" },
  "eval-trials": { type: "boolean" },
  mermaid: { type: "boolean" },
  keep: { type: "boolean" },
  "run-again": { type: "boolean" },
  abandon: { type: "boolean" },
  // `orrery recovery restore-files` (#1139).
  exclusive: { type: "boolean" },
  "no-resume": { type: "boolean" },
  "read-only": { type: "boolean" },
  dashboard: { type: "boolean" },
  "dashboard-lan": { type: "string" },
  "dashboard-name": { type: "string", multiple: true },
  "dashboard-allow": { type: "string", multiple: true },
  "dashboard-tls-cert": { type: "string" },
  "dashboard-tls-key": { type: "string" },
  reviewer: { type: "string", multiple: true },
  "source-secret": { type: "string" },
  "publish-secret": { type: "string" },
  verify: { type: "string", multiple: true },
  prepare: { type: "string" },
  "protected-branch": { type: "string", multiple: true },
  "opt-out-label": { type: "string" },
  update: { type: "boolean" },
  help: { type: "boolean" },
  version: { type: "boolean" },
} as const;

/**
 * `orrery auth rotate|revoke <id>` with an id that starts with `-` (ids issued before
 * 0.8.0 could): the parser would read it as an unknown option, so move it behind a `--`.
 * The walk follows the parser: declared options are skipped with their values, and only
 * when the first two positionals are `auth` and `rotate`/`revoke` is the next token that
 * is not a declared option, and has the exact credential-id shape, moved. Anything else,
 * and argv that already has a `--`, is left alone. An old id that is itself a declared
 * option name (such as `--expires-at`) still needs the explicit `orrery auth revoke -- <id>`.
 */
export function credentialIdLast(argv: string[]): string[] {
  if (argv.includes("--")) return argv;
  const positionals: string[] = [];
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i]!;
    if (arg.startsWith("--")) {
      const [name, inline] = [arg.slice(2).split("=")[0]!, arg.includes("=")];
      const declared = (OPTIONS as Record<string, { type: string }>)[name];
      if (declared) {
        if (declared.type === "string" && !inline) i++; // its value, whatever it looks like
        continue;
      }
    }
    if (!arg.startsWith("-")) {
      positionals.push(arg);
      if (positionals.length > 2) return argv;
      continue;
    }
    // Not a declared option: the id we are looking for, or something the parser will refuse.
    const command = positionals[0] === "auth" && (positionals[1] === "rotate" || positionals[1] === "revoke");
    if (!command || positionals.length !== 2 || !/^-[A-Za-z0-9_-]{11}$/.test(arg)) return argv;
    return [...argv.slice(0, i), ...argv.slice(i + 1), "--", arg];
  }
  return argv;
}

export interface MainOptions {
  /**
   * This process is the `orrery` command and nothing else, so `serve` may put the Rust daemon in its
   * place (`becomeRustDaemon`). Never set by code that calls `main` as a function.
   */
  program?: boolean;
}

/**
 * What a terminal acts on rather than shows: control characters, and the overrides that reorder a
 * line. Line breaks and tabs stay. In JSON the escape below means the same character.
 */
// eslint-disable-next-line no-control-regex -- matching control characters is the point here
const ACTED_ON = /\r(?!\n)|[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\u202a-\u202e\u2066-\u2069]/g;

/**
 * Write to `stream`. Much of what commands print was written by agents, by the programs they ran or
 * by other daemons, and no command sends a control sequence of its own, so on a terminal each
 * control character is shown as `\uXXXX`. A file or another program gets the text as it is.
 */
export function printTo(stream: Pick<NodeJS.WriteStream, "write"> & { isTTY?: boolean }, text: string): void {
  stream.write(
    stream.isTTY ? text.replace(ACTED_ON, (c) => `\\u${c.charCodeAt(0).toString(16).padStart(4, "0")}`) : text,
  );
}

export async function main(argv: string[] = process.argv.slice(2), options: MainOptions = {}): Promise<number> {
  try {
    const { values, positionals } = parseArgs({
      args: credentialIdLast(argv),
      allowPositionals: true,
      strict: true,
      options: OPTIONS,
    });
    const [name, ...rest] = positionals;
    // Before the command lookup and before `--help`: `orrery --version` is a question about the
    // installation, not about a command, and it was answered with the usage text and exit 1
    // until now — `strict: false` made an undeclared `--version` a flag nobody read (#229).
    // Only bare, though: with a command named, the flag is that command's to interpret.
    if (values.version && !name) {
      process.stdout.write(ORRERY_VERSION + "\n");
      return 0;
    }
    if (values.help) {
      if (name && !commands[name]) {
        process.stderr.write(`unknown command '${name}'\n\n${USAGE}`);
        return 1;
      }
      process.stdout.write(
        name
          ? `usage: orrery ${commands[name]!.help}\n\n${commands[name]!.usage ?? ""}\nGlobal options: --config <file>, --cwd <dir>, --help\n`
          : USAGE,
      );
      return 0;
    }
    if (!name) {
      process.stderr.write(USAGE);
      return 1;
    }
    const command = commands[name];
    if (!command) {
      process.stderr.write(`unknown command '${name}'\n\n${USAGE}`);
      return 1;
    }
    // Before the update fence: the daemon that serves is the one that takes part in it.
    const rust = name === "serve" ? rustDaemonBinary() : undefined;
    if (rust && options.program) return await becomeRustDaemon(rust, argv);
    // Nothing else has a use for them.
    takeOneTimeEnv();
    if (!rust) {
      assertClosedUpdateCommand(name, values);
      await enterCommandUpdateBootstrap([
        values.cwd ?? process.cwd(),
        ...(values.config ? [dirname(resolve(values.config))] : []),
        ...(values.dir ? [resolve(values.dir)] : []),
        resolve(homedir(), ".orrery"),
      ]);
    }
    return await command.run({
      cwd: values.cwd ?? process.cwd(),
      configPath: values.config,
      flags: values,
      positionals: rest,
      out: (l) => printTo(process.stdout, l + "\n"),
      err: (l) => printTo(process.stderr, l + "\n"),
    });
  } catch (e) {
    if (isOrreryError(e) || isProtocolFault(e)) {
      printTo(process.stderr, `error [${e.code}]: ${e.message}\n`);
      if (e.details) printTo(process.stderr, JSON.stringify(e.details, null, 2) + "\n");
    } else printTo(process.stderr, `error: ${e instanceof Error ? e.message : String(e)}\n\n${USAGE}`);
    return 1;
  }
}

/**
 * Catch what escapes a command: a rejection nobody observed, or a throw off a callback.
 * Node's default for either is to kill the process, which for `orrery serve` means one run's
 * failed append lapses the lease of every other run it drives (#268). So the daemon logs and
 * keeps serving, while a one-shot command logs and exits non-zero, its result no longer
 * being something to trust. Installed once, by the entry point, for every command alike.
 */
export function installProcessErrorHandlers(options: {
  /** True for `orrery serve`: log and carry on rather than exiting. */
  keepRunning: boolean;
  logger?: Logger;
  exit?: (code: number) => void;
}): void {
  const logger = options.logger ?? consoleLogger("info", { component: "cli" });
  const exit = options.exit ?? ((code: number) => process.exit(code));
  const report = (what: string, e: unknown): void => {
    logger.error(what, { error: describeError(e), ...(options.keepRunning ? { serving: true } : {}) });
    if (!options.keepRunning) exit(1);
  };
  process.on("unhandledRejection", (reason: unknown) => report("unhandled rejection", reason));
  process.on("uncaughtException", (e: unknown) => report("uncaught exception", e));
}

/** How long a finished command may take to exit on its own before it is ended (`exitWhenDone`). */
export const EXIT_GRACE_MS = 2_000;

/**
 * End the process with `code` once a command has returned: by letting it exit on its own, and only
 * if something still holds the event loop open after `graceMs`, with `process.exit` (#2107).
 *
 * Not `process.exit` straight away. That path (Node 24) shuts the V8 platform down and joins its
 * worker threads before the heap is torn down, so a background job that is waiting for the main
 * thread to collect garbage, such as a concurrent baseline compile that ran out of space, is never
 * released, and the process hangs in the join for good. It was seen on hosted CI runners: a remote
 * `orrery auth issue` run over ssh reached its exit and never left it, and the ssh exec waiting for
 * it timed out after 60 s. A natural exit tears the heap down first, which wakes such a job. The
 * forced exit after `graceMs` remains only for a command that still holds a handle open; none of
 * the commands the CLI's own tests run needed it.
 */
export function exitWhenDone(
  code: number,
  graceMs = EXIT_GRACE_MS,
  exit: (code: number) => void = (c) => process.exit(c),
): void {
  process.exitCode = code;
  setTimeout(() => exit(code), graceMs).unref();
}

const invokedDirectly = process.argv[1] && /main\.(ts|js)$/.test(process.argv[1]);
if (invokedDirectly) {
  // Before the parse, because a handler installed after the thing it would have caught is
  // no handler at all. `serve` anywhere in the arguments is the daemon: mistaking a flag's
  // value for it only means logging and carrying on, which is the safer way to be wrong.
  installProcessErrorHandlers({ keepRunning: process.argv.slice(2).includes("serve") });
  void main(process.argv.slice(2), { program: true }).then((code) => exitWhenDone(code));
}
