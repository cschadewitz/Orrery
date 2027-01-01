/**
 * Hooks (#1935, experimental flag `hooks`; docs/hooks.md): the command hook runner. Nothing calls it
 * yet but tests. The dispatcher (#1937) acts only on a result `requireAcceptedCompletion` passes,
 * which are a pid namespace's shown end and an empty Job Object (#2073), never a cgroup leaf's.
 */
export * from "./command.js";
export * from "./completion.js";
export * from "./containment.js";
export { hookCgroupContainment, ownHookCgroup, probeHookCgroup } from "./cgroup.js";
export { hookJobAddonPath, hookJobObjectContainment, probeHookJobObject, type HookJobAddon } from "./job-object.js";
export { hookPidNamespaceContainment, probeHookPidNamespace } from "./pid-namespace.js";
export { hookProcScanObservation } from "./process-tree.js";
export * from "./command-line.js";
export * from "./environment.js";
export * from "./secret-env.js";
export * from "./pinned-program.js";
export * from "./slots.js";
export * from "./outcome.js";
export * from "./http.js";
export * from "./mcp.js";
export { STDERR_HEAD_BYTES } from "./capture.js";
