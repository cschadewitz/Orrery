/**
 * Hooks (#1935, incubating flag `hooks`; docs/hooks.md): the command hook runner. Nothing calls it
 * yet but tests. The dispatcher (#1937) acts only on a result `requireVerifiedCompletion` passes,
 * and no result is `verified` until #2073.
 */
export * from "./command.js";
export * from "./completion.js";
export * from "./command-line.js";
export * from "./environment.js";
export * from "./secret-env.js";
export * from "./pinned-program.js";
export * from "./slots.js";
export * from "./outcome.js";
export { STDERR_HEAD_BYTES } from "./capture.js";
