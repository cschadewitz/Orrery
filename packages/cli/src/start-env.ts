/**
 * The environment this process was started with, for the Rust daemon that takes its place
 * (`rust-daemon.ts`). Imported first by `main.ts`: other modules take one-time variables, such as
 * the desktop app's launch tokens, out of `process.env` while they load. Kept only when
 * `ORRERY_DAEMON_IMPL` asks for another daemon, so no such value stays in memory otherwise.
 */
export const startEnv: NodeJS.ProcessEnv | undefined = process.env.ORRERY_DAEMON_IMPL ? { ...process.env } : undefined;
