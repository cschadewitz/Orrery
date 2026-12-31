/** The same as `evals-handover`, where the daemon that begins and the one that is killed later are those under comparison. */
import { play } from "./evals-handover.mjs";

export { env, prepare } from "./evals-handover.mjs";
export const about = "an experiment that a daemon begins, the TypeScript one goes on with, and again";
export const session = (tools) => play(tools, [undefined, "node", undefined, "node"]);
