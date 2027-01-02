/** The real OpenCode, which `ORRERY_OPENCODE_BIN` names as it does for the TypeScript suites: see ../acp-code.mjs. */
import { scenarioOf } from "../acp-code.mjs";

export const about = "the real OpenCode over ACP, from its turns to a restart";
export const inFiles = "its stand-in model reads a run's log with grep";
export const { needs, asides, prepare, session } = scenarioOf("opencode");
/**
 * It sends its list of commands while a step begins to listen to its session, so two plays may differ in that for good.
 * They are told as such, and only after `provenBy` has shown that both daemons hear such a list where it comes in time:
 * see `onlyOpenings` in ../asides.mjs.
 */
export const openings = { agents: ["opencode", "opencode-pooled", "opencode-lax"], provenBy: "acp-openings" };
