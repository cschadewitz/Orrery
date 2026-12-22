/**
 * Help text for features no release turns on. An `incubating` feature is dark in every release
 * build, so a command people do use must not describe it in `--help`; the user docs' command
 * reference is generated from that text and refuses it too.
 */
import { FEATURES, featureEnabled } from "@orrery/core";

/**
 * `text` when help should describe the product feature `flag`: it has left `incubating`, or this
 * process was started with it on. Otherwise "". An unknown name throws.
 */
export function incubatingHelp(flag: string, text: string): string {
  const stage = FEATURES.find((f) => f.name === flag)?.stage;
  return stage !== undefined && stage !== "incubating" ? text : featureEnabled(flag) ? text : "";
}
