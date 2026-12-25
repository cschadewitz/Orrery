/** The same as `recovery`, where the daemon between the two others is the one under comparison. */
import { play } from "../restarts.mjs";

export { prepare } from "../restarts.mjs";
export const about = "runs that go from the TypeScript daemon to the other and back";
export const session = (tools) => play(tools, ["node", undefined, "node"]);
