/** The same as `refusals` for the methods that only a feature flag turns on. */
import { everyFeature } from "../features.mjs";
import { refuse } from "./refusals.mjs";

export const about = "every method behind a feature flag with parameters it must refuse";
export const env = everyFeature;

const FLAGGED =
  /^(coordinator|dashboard|devices|hooks|memory|peers|triggers|ui)\.|^remotes\.tailnet|^operator\.(live|control)Session$/;

export const run = (daemon) => refuse(daemon, (method) => FLAGGED.test(method));
