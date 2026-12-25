/** The command line as a client of a daemon: what the scenarios of its commands share. */

/** No flagged feature, for one daemon or for one command. */
export const FLAGS_OFF = { ORRERY_INCUBATING: "", ORRERY_EXPERIMENTAL: "" };

/**
 * `command(name)` runs `orrery <name> ...` against `daemon` and answers with what it printed. Arguments are a
 * list, or a line that is split at its spaces. `as` is a token it shows instead of the workspace's own.
 */
export const clientOf =
  ({ cli }, { url }) =>
  (name) =>
  (args, { as, ...env } = {}) =>
    cli([name, ...(typeof args === "string" ? args.split(" ") : args)], {
      ORRERY_DAEMON_URL: url.origin,
      ...(as && { ORRERY_DAEMON_TOKEN: as }),
      ...env,
    });

/** `await lines("list", "list --json")` runs `command` with each of them, one after the other. */
export const inTurn =
  (command) =>
  async (...lines) => {
    for (const line of lines) await command(line);
  };

/** A credential with these permissions and no others, issued by the command line. Answers with its token. */
export async function issue({ cli }, principal, ...permissions) {
  const wanted = permissions.flatMap((permission) => ["--permission", permission]);
  return JSON.parse(await cli(["auth", "issue", principal, "--preset", "operator", ...wanted, "--json"])).token;
}

/** The first id with this prefix in what a command printed. */
export const idIn = (text, prefix) => new RegExp(`\\b${prefix}_\\w+`).exec(text)?.[0] ?? "none";

/**
 * Puts `word` where the command that ran last has something that is new on each run and that nobody could
 * tell by its looks: how long it took, as printed for a person, or the id of a process.
 */
export function blur({ transcript }, pattern, word) {
  transcript.push(JSON.parse(JSON.stringify(transcript.pop()).replaceAll(pattern, word)));
}
export const MILLISECONDS = /\b\d+ms\b/g;

/** Runs each of `lines` ("memory list") against `daemon`, whether it still serves or not. */
export async function each(session, daemon, lines, env) {
  const command = clientOf(session, daemon);
  for (const [name, ...args] of lines.map((line) => line.split(" "))) await command(name)(args, env);
}

/** Runs each of `lines` against a daemon that is started with `options` for them alone. */
export async function ask(session, options, lines) {
  const daemon = await session.start(options);
  try {
    await each(session, daemon, lines);
  } finally {
    await daemon.stop();
  }
  return daemon;
}

/**
 * What `lines` print where a daemon has none of the flagged features, where none answers, and where only
 * the command line has them off. An answer that is the same with a daemon would not have come from it.
 */
export async function askWithout(session, lines) {
  const daemon = await ask(session, { env: FLAGS_OFF }, lines);
  await each(session, daemon, lines);
  await each(session, daemon, lines, FLAGS_OFF);
}
