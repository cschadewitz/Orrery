/** The same as `principals` with every feature on, so that their methods are asked too. */
import { everyFeature } from "../features.mjs";

export const env = everyFeature;
export { about, prepare, session } from "./principals.mjs";
