/** The real Pi, which `ORRERY_PI_ACP` and `ORRERY_PI` name as for the TypeScript suites: see ../acp-code.mjs. */
import { scenarioOf } from "../acp-code.mjs";

export const about = "the real Pi over ACP, from its turns to a restart";
export const inFiles = "its stand-in model reads a run's log with grep";
export const { needs, asides, prepare, session } = scenarioOf("pi");
