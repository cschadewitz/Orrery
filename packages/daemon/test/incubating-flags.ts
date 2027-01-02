import { FEATURES, featureEnabled } from "@orrery/core";

/**
 * A value for `ORRERY_INCUBATING` that turns `name` off and leaves every other incubating flag as this
 * run has it. For a suite that says what the daemon does without `name`: the ordinary run has every
 * incubating flag off, and the "Incubating features" workflow has them all on.
 */
export function incubatingWithout(name: string): string {
  return FEATURES.filter((flag) => flag.stage === "incubating" && flag.name !== name && featureEnabled(flag.name))
    .map((flag) => flag.name)
    .join(",");
}
