/** Daemons of both kinds on one workspace, cast by turns, as the session that a scenario works with. */
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { openSession } from "../compare/daemon.mjs";

/**
 * The tools of `openSession` in compare/daemon.mjs, with each daemon that is started played by the next kind
 * of `cast`, `["node", "rust"]`, over and over. Every start has a session of its own, and with it its own
 * proof of which daemon it was: a leg cast as Rust that TypeScript played is an error there. The command line
 * is TypeScript always.
 *
 * All write into one transcript in the order of the story. `legs` says who took part, `{ name, kind, notes,
 * without }`; the name stands before each of a daemon's steps, so that it is known whose answer differs.
 */
export function openCompany({ cast, rust, workspace, home, notes, env }) {
  const transcript = [];
  const legs = [];
  const sessions = [];
  const record = (step, value) => void transcript.push({ step, value: JSON.parse(JSON.stringify(value ?? null)) });
  /** A session of `kind` whose steps go into the common transcript, each after `name`. */
  const open = (kind, name) => {
    const dir = join(notes, name.replaceAll(" ", "-"));
    mkdirSync(dir);
    const without = new Set();
    const impl = kind === "rust" ? rust : "node";
    const session = openSession({ impl, workspace, home, notes: dir, env, without });
    sessions.push(session);
    // `transcript.push` is looked up each time: a scenario may put its own in the way.
    session.transcript.push = ({ step, value }) => transcript.push({ step: `${name}: ${step}`, value });
    return { session, name, kind, notes: dir, without };
  };
  const nextLeg = () => {
    const { session, ...leg } = open(cast[legs.length % cast.length], `leg ${legs.length + 1}`);
    legs.push(leg);
    return session;
  };
  const terminal = open("node", "terminal").session;
  return {
    workspace,
    home,
    transcript,
    record,
    legs,
    start: (options) => nextLeg().start(options),
    attempt: (...args) => nextLeg().attempt(...args),
    cli: terminal.cli,
    close() {
      for (const session of sessions) session.close();
    },
  };
}
