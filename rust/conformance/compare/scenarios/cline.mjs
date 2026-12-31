/** The real Cline, which `ORRERY_CLINE_BIN` names as it does for the TypeScript suites: see ../acp-code.mjs. */
import { scenarioOf } from "../acp-code.mjs";

export const about = "the real Cline over ACP, from its turns to a restart";
export const inFiles = "its stand-in model reads a run's log with grep";
export const { needs, asides, prepare, session } = scenarioOf("cline");
