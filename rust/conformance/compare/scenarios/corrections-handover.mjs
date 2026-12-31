/** The same as `corrections`, where the daemon that changes the correction is the one under comparison. */
import { play } from "./corrections.mjs";

export { prepare } from "./corrections.mjs";
export const about = "a correction that the TypeScript daemon takes, the other changes and the TypeScript one delivers";
export const session = (tools) => play(tools, ["node", undefined, "node"]);
