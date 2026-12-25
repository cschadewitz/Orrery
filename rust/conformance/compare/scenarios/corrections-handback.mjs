/** The same as `corrections`, where the daemon that changes the correction is always the TypeScript one. */
import { play } from "./corrections.mjs";

export { prepare } from "./corrections.mjs";
export const about = "a correction that a daemon takes, the TypeScript one changes and the first delivers";
export const session = (tools) => play(tools, [undefined, "node", undefined]);
